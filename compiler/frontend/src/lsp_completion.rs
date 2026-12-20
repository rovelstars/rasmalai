use crate::ast as A;
use crate::lsp_nav::{position_to_offset, render_params, render_type};
use diagnostics::escape_json_into;
use std::borrow::Cow;
use std::collections::HashSet;
use std::fmt::Write as _;
use std::sync::{Arc, OnceLock};

#[derive(Clone)]
pub struct CompletionItem {
    pub label: Arc<str>,
    pub kind: u32,
    pub detail: String,
    pub insert_text: Arc<str>,
}

fn item(label: &str, kind: u32, detail: &str) -> CompletionItem {
    let label: Arc<str> = Arc::from(label);
    CompletionItem {
        insert_text: label.clone(),
        label,
        kind,
        detail: detail.to_string(),
    }
}

fn item_arc_label(label: Arc<str>, kind: u32, detail: &str) -> CompletionItem {
    CompletionItem {
        insert_text: label.clone(),
        label,
        kind,
        detail: detail.to_string(),
    }
}

fn item_arc_owned_detail(label: Arc<str>, kind: u32, detail: String) -> CompletionItem {
    CompletionItem {
        insert_text: label.clone(),
        label,
        kind,
        detail,
    }
}

fn receiver_before_dot(line: &str, col: usize) -> Option<&str> {
    let bytes = line.as_bytes();
    if col == 0 || col > bytes.len() || bytes[col - 1] != b'.' {
        return None;
    }
    let mut s = col - 1;
    while s > 0 && (bytes[s - 1].is_ascii_alphanumeric() || bytes[s - 1] == b'_') {
        s -= 1;
    }
    if s == col - 1 {
        return None;
    }
    Some(&line[s..col - 1])
}

fn enclosing_fn<'m>(module: &'m A::Module, offset: u32) -> Option<&'m A::FnDecl> {
    for decl in module.decls.iter() {
        match &decl.node {
            A::Decl::Fn(f) => {
                if decl.span.start <= offset && offset <= decl.span.end {
                    return Some(f);
                }
            }
            A::Decl::Class { members, .. } | A::Decl::Struct { members, .. } => {
                if let Some(func) = method_at(members, offset) {
                    return Some(func);
                }
            }
            A::Decl::Trait { members, .. } => {
                if let Some(func) = method_at(members, offset) {
                    return Some(func);
                }
            }
            _ => {}
        }
    }
    None
}

fn type_members<'m>(module: &'m A::Module, name: &str) -> Vec<&'m A::Spanned<A::ClassMember>> {
    let mut out = Vec::new();
    for decl in module.decls.iter() {
        match &decl.node {
            A::Decl::Class { name: n, members, .. } | A::Decl::Struct { name: n, members, .. } => {
                if &**n == name {
                    out.extend(members.iter());
                }
            }
            _ => {}
        }
    }
    out
}

fn method_at<'m>(members: &'m [A::Spanned<A::ClassMember>], offset: u32) -> Option<&'m A::FnDecl> {
    for member in members {
        if outside(member.span, offset) {
            continue;
        }
        if let A::ClassMember::Method(func) = &member.node {
            return Some(func);
        }
    }
    None
}

fn outside(span: diagnostics::Span, offset: u32) -> bool {
    offset < span.start || offset > span.end
}

fn collect_vars<'m>(block: &'m A::Block, cutoff: u32, out: &mut Vec<(Arc<str>, Option<Cow<'m, str>>)>) {
    for stmt in &block.stmts {
        collect_stmt_vars(stmt, cutoff, out);
    }
}

fn collect_stmt_vars<'m>(stmt: &'m A::Spanned<A::Stmt>, cutoff: u32, out: &mut Vec<(Arc<str>, Option<Cow<'m, str>>)>) {
    if stmt.span.start >= cutoff {
        return;
    }
    match &stmt.node {
        A::Stmt::Var { name, ty, value, .. } => {
            let _ = (ty, value);
            out.push((name.clone(), var_ty(stmt)));
        }
        A::Stmt::If { then, otherwise, .. } => {
            collect_vars(then, cutoff, out);
            if let Some(A::Else::Block(block)) = otherwise {
                collect_vars(block, cutoff, out);
            }
        }
        A::Stmt::For { body, .. } | A::Stmt::While { body, .. } | A::Stmt::DoWhile { body, .. } => {
            collect_vars(body, cutoff, out)
        }
        A::Stmt::Switch { cases, default, .. } => {
            for case in cases {
                for inner in &case.body {
                    collect_stmt_vars(inner, cutoff, out);
                }
            }
            if let Some(stmts) = default {
                for inner in stmts {
                    collect_stmt_vars(inner, cutoff, out);
                }
            }
        }
        A::Stmt::Defer(block) | A::Stmt::UnsafeBlock(block) | A::Stmt::ArenaBlock { body: block, .. } => collect_vars(block, cutoff, out),
        A::Stmt::Try { body, catch, finally } => {
            collect_vars(body, cutoff, out);
            if let Some((_, block)) = catch {
                collect_vars(block, cutoff, out);
            }
            if let Some(block) = finally {
                collect_vars(block, cutoff, out);
            }
        }
        _ => {}
    }
}

fn type_path(ty: &A::Type) -> Cow<'_, str> {
    match ty.path.as_slice() {
        [only] => Cow::Borrowed(only),
        _ => Cow::Owned(ty.path.join(".")),
    }
}

fn var_ty(stmt: &A::Spanned<A::Stmt>) -> Option<Cow<'_, str>> {
    match &stmt.node {
        A::Stmt::Var { ty, value, .. } => ty.as_ref().map(type_path).or_else(|| match &value.node {
            A::Expr::Array(_) | A::Expr::Bytes(_) => Some(Cow::Borrowed("Array")),
            A::Expr::Int(_) => Some(Cow::Borrowed("Int")),
            A::Expr::UInt(_) => Some(Cow::Borrowed("UInt")),
            A::Expr::Float(_) => Some(Cow::Borrowed("Float")),
            A::Expr::Bool(_) => Some(Cow::Borrowed("Bool")),
            A::Expr::Interp(_) => Some(Cow::Borrowed("String")),
            _ => None,
        }),
        _ => None,
    }
}

fn find_var<'m>(block: &'m A::Block, cutoff: u32, name: &str) -> Option<Option<Cow<'m, str>>> {
    for stmt in &block.stmts {
        if let Some(found) = find_var_stmt(stmt, cutoff, name) {
            return Some(found);
        }
    }
    None
}

fn find_var_stmt<'m>(stmt: &'m A::Spanned<A::Stmt>, cutoff: u32, name: &str) -> Option<Option<Cow<'m, str>>> {
    if stmt.span.start >= cutoff {
        return None;
    }
    match &stmt.node {
        A::Stmt::Var { name: var_name, .. } => {
            (&**var_name == name).then(|| var_ty(stmt))
        }
        A::Stmt::If { then, otherwise, .. } => {
            if let Some(found) = find_var(then, cutoff, name) {
                return Some(found);
            }
            match otherwise {
                Some(A::Else::Block(block)) => find_var(block, cutoff, name),
                _ => None,
            }
        }
        A::Stmt::For { body, .. } | A::Stmt::While { body, .. } | A::Stmt::DoWhile { body, .. } => {
            find_var(body, cutoff, name)
        }
        A::Stmt::Switch { cases, default, .. } => {
            for case in cases {
                for inner in &case.body {
                    if let Some(found) = find_var_stmt(inner, cutoff, name) {
                        return Some(found);
                    }
                }
            }
            match default {
                Some(stmts) => {
                    for inner in stmts {
                        if let Some(found) = find_var_stmt(inner, cutoff, name) {
                            return Some(found);
                        }
                    }
                    None
                }
                None => None,
            }
        }
        A::Stmt::Defer(block) | A::Stmt::UnsafeBlock(block) | A::Stmt::ArenaBlock { body: block, .. } => find_var(block, cutoff, name),
        A::Stmt::Try { body, catch, finally } => {
            if let Some(found) = find_var(body, cutoff, name) {
                return Some(found);
            }
            if let Some((_, block)) = catch
                && let Some(found) = find_var(block, cutoff, name)
            {
                return Some(found);
            }
            match finally {
                Some(block) => find_var(block, cutoff, name),
                None => None,
            }
        }
        _ => None,
    }
}

fn receiver_type<'m>(func: &'m A::FnDecl, cutoff: u32, name: &str) -> Option<Cow<'m, str>> {
    for param in &func.params {
        if &*param.name == name {
            return param.ty.as_ref().map(type_path);
        }
    }
    if let A::FnBody::Block(block) = &func.body {
        return find_var(block, cutoff, name).flatten();
    }
    None
}

fn vec4f_items() -> &'static [CompletionItem] {
    static ITEMS: OnceLock<Vec<CompletionItem>> = OnceLock::new();
    ITEMS
        .get_or_init(|| ["x", "y", "z", "w"].iter().map(|f| item(f, 5, "Float")).collect())
        .as_slice()
}

fn vec4i_items() -> &'static [CompletionItem] {
    static ITEMS: OnceLock<Vec<CompletionItem>> = OnceLock::new();
    ITEMS
        .get_or_init(|| ["x", "y", "z", "w"].iter().map(|f| item(f, 5, "Int")).collect())
        .as_slice()
}

fn array_items() -> &'static [CompletionItem] {
    static ITEMS: OnceLock<Vec<CompletionItem>> = OnceLock::new();
    ITEMS
        .get_or_init(|| {
            vec![
                item("push", 2, "push(value)"),
                item("pop", 2, "pop()"),
                item("len", 10, "Int"),
            ]
        })
        .as_slice()
}

fn member_items(
    module: &A::Module,
    func: Option<&A::FnDecl>,
    cutoff: u32,
    receiver: &str,
) -> Vec<CompletionItem> {
    let func = match func {
        Some(func) => func,
        None => return Vec::new(),
    };
    let ty = match receiver_type(func, cutoff, receiver) {
        Some(ty) => ty,
        None => return Vec::new(),
    };
    match &*ty {
        "Vec4f" => vec4f_items().to_vec(),
        "Vec4i" => vec4i_items().to_vec(),
        "Array" => array_items().to_vec(),
        other => {
            let mut out = Vec::new();
            for member in type_members(module, other) {
                match &member.node {
                    A::ClassMember::Field(field) => {
                        let detail = field.ty.as_ref().map(render_type);
                        out.push(item_arc_label(field.name.clone(), 5, detail.as_deref().unwrap_or("")));
                    }
                    A::ClassMember::Method(func) => {
                        out.push(item_arc_owned_detail(func.name.clone(), 2, format!("fn {}({})", func.name, render_params(&func.params))));
                    }
                    _ => {}
                }
            }
            out
        }
    }
}

fn keyword_items() -> &'static [CompletionItem] {
    static ITEMS: OnceLock<Vec<CompletionItem>> = OnceLock::new();
    ITEMS
        .get_or_init(|| {
            [
                "fn", "pub", "export", "let", "const", "if", "else", "while", "for", "in", "return", "break",
                "continue", "class", "struct", "trait", "enum", "import", "from", "test", "bench",
                "switch", "case", "default", "try", "catch", "throw", "defer", "async", "await",
            ]
            .iter()
            .map(|k| item(k, 14, "keyword"))
            .collect()
        })
        .as_slice()
}

fn builtin_type_items() -> &'static [CompletionItem] {
    static ITEMS: OnceLock<Vec<CompletionItem>> = OnceLock::new();
    ITEMS
        .get_or_init(|| {
            ["Int", "Float", "Bool", "Void", "String", "Vec4f", "Vec4i", "Array"]
                .iter()
                .map(|t| item(t, 7, "type"))
                .collect()
        })
        .as_slice()
}

fn push_unique(out: &mut Vec<CompletionItem>, seen: &mut HashSet<Arc<str>>, it: CompletionItem) {
    if seen.insert(it.label.clone()) {
        out.push(it);
    }
}

fn bare_items(module: &A::Module, func: Option<&A::FnDecl>, cutoff: u32) -> Vec<CompletionItem> {
    let mut out = Vec::new();
    let mut seen: HashSet<Arc<str>> = HashSet::new();
    if let Some(func) = func {
        for param in &func.params {
            let detail = param.ty.as_ref().map_or_else(|| Cow::Borrowed("parameter"), |ty| Cow::Owned(render_type(ty)));
            push_unique(&mut out, &mut seen, item_arc_owned_detail(param.name.clone(), 6, detail.into_owned()));
        }
        let mut vars = Vec::new();
        if let A::FnBody::Block(block) = &func.body {
            collect_vars(block, cutoff, &mut vars);
        }
        for (name, ty) in vars {
            push_unique(&mut out, &mut seen, item_arc_label(name, 6, ty.as_deref().unwrap_or("variable")));
        }
    }
    for decl in module.decls.iter() {
        let it = match &decl.node {
            A::Decl::Fn(func) => item_arc_owned_detail(
                func.name.clone(),
                3,
                format!("fn {}({})", func.name, render_params(&func.params)),
            ),
            A::Decl::Class { name, .. } => item_arc_label(name.clone(), 7, "class"),
            A::Decl::Struct { name, .. } => item_arc_label(name.clone(), 22, "struct"),
            A::Decl::Trait { name, .. } => item_arc_label(name.clone(), 8, "trait"),
            A::Decl::Enum { name, .. } => item_arc_label(name.clone(), 13, "enum"),
            A::Decl::Const { name, .. } => item_arc_label(name.clone(), 21, "const"),
            _ => continue,
        };
        push_unique(&mut out, &mut seen, it);
    }
    for it in keyword_items().iter().cloned() {
        push_unique(&mut out, &mut seen, it);
    }
    for it in builtin_type_items().iter().cloned() {
        push_unique(&mut out, &mut seen, it);
    }
    out
}

pub fn get_completions(
    module: &A::Module,
    src: &str,
    line_text: &str,
    line: usize,
    col: usize,
) -> Vec<CompletionItem> {
    let offset = position_to_offset(src, line, col).unwrap_or(src.len());
    let cutoff = offset as u32;
    let func = enclosing_fn(module, cutoff);
    if let Some(receiver) = receiver_before_dot(line_text, col) {
        return member_items(module, func, cutoff, receiver);
    }
    bare_items(module, func, cutoff)
}

pub fn completions_json(items: &[CompletionItem]) -> String {
    let mut out = String::from("{\"isIncomplete\":false,\"items\":[");
    for (i, item) in items.iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        out.push_str("{\"label\":\"");
        escape_json_into(&mut out, &item.label);
        let _ = write!(out, "\",\"kind\":{},\"detail\":\"", item.kind);
        escape_json_into(&mut out, &item.detail);
        out.push_str("\",\"insertText\":\"");
        escape_json_into(&mut out, &item.insert_text);
        out.push_str("\"}");
    }
    out.push_str("]}");
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn labels_at(src: &str, line: usize, col: usize) -> Vec<String> {
        let module = crate::parser::Parser::parse_module(src).unwrap();
        let line_text = src.split('\n').nth(line).unwrap_or("");
        get_completions(&module, src, line_text, line, col)
            .into_iter()
            .map(|i| i.label.to_string())
            .collect()
    }

    #[test]
    fn vars_after_cursor_are_not_suggested() {
        let src = "fn demo(): Int {\n    let before = 1;\n    let mid = before;\n    let after = 2;\n    return mid;\n}\n";
        let line = 2usize;
        let col = src.split('\n').nth(line).unwrap().chars().count();
        let labels = labels_at(src, line, col);
        assert!(labels.contains(&"before".to_string()), "{labels:?}");
        assert!(!labels.contains(&"after".to_string()), "{labels:?}");
    }

    #[test]
    fn member_items_come_from_named_type_index() {
        let src = "class Widget {\n    let size: Int;\n    fn grow(): Void {}\n}\nfn demo(w: Widget): Void {\n    w.grow();\n}\n";
        let labels = labels_at(src, 5, 6);
        assert!(labels.contains(&"size".to_string()), "{labels:?}");
        assert!(labels.contains(&"grow".to_string()), "{labels:?}");
    }

    #[test]
    fn duplicate_type_names_concatenate_members() {
        let src = "class Widget {\n    let alpha_field: Int;\n}\nclass Widget {\n    let beta_field: Int;\n}\nfn demo(w: Widget): Void {\n    w.alpha_field;\n}\n";
        let labels = labels_at(src, 7, 6);
        assert!(labels.contains(&"alpha_field".to_string()), "{labels:?}");
        assert!(labels.contains(&"beta_field".to_string()), "{labels:?}");
    }

    #[test]
    fn bare_completion_dedup_keeps_first_item() {
        let src = "fn helper(): Int { return 1; }\nfn demo(): Int {\n    let helper = 1;\n    return helper;\n}\n";
        let line = 3usize;
        let col = src.split('\n').nth(line).unwrap().chars().count();
        let module = crate::parser::Parser::parse_module(src).unwrap();
        let line_text = src.split('\n').nth(line).unwrap();
        let items = get_completions(&module, src, line_text, line, col);
        let helpers: Vec<&CompletionItem> = items.iter().filter(|i| &*i.label == "helper").collect();
        assert_eq!(helpers.len(), 1, "{:?}", items.iter().map(|i| i.label.as_ref()).collect::<Vec<_>>());
        assert_eq!(helpers[0].detail, "Int");
    }

    #[test]
    fn receiver_declared_after_cursor_has_no_members() {
        let src = "fn demo(): Void {\n    late.foo();\n    let late: Int = 1;\n}\n";
        let labels = labels_at(src, 1, 9);
        assert!(labels.is_empty(), "{labels:?}");
    }
}
