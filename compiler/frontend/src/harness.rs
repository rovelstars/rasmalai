use crate::ast as A;
use crate::ast::sp;
use diagnostics::{Code, Diagnostic, Span};

const Z: Span = Span { start: 0, end: 0 };

pub fn strip_benches(module: &mut A::Module) {
    let mut decls = module.decls.to_vec();
    decls.retain(|d| !matches!(&d.node, A::Decl::Fn(f) if f.is_bench));
    module.decls = std::sync::Arc::from(decls);
}

pub fn collect_benches(
    module: &A::Module,
    filter: Option<&str>,
) -> Result<Vec<(String, String)>, Diagnostic> {
    let mut out = Vec::new();
    for decl in module.decls.iter() {
        if let A::Decl::Fn(f) = &decl.node {
            if !f.is_bench {
                continue;
            }
            let display = f
                .name
                .rsplit('.')
                .next()
                .unwrap_or(&f.name)
                .strip_prefix("__rnx_bench_")
                .unwrap_or(&f.name)
                .to_string();
            if let Some(sub) = filter
                && !display.contains(sub)
            {
                continue;
            }
            if out.iter().any(|(d, _)| d == &display) {
                return Err(Diagnostic::new(
                    Code::E108,
                    format!("duplicate bench `{display}`"),
                )
                .with_span(decl.span));
            }
            out.push((display, f.name.to_string()));
        }
    }
    out.sort();
    Ok(out)
}

pub fn strip_tests(module: &mut A::Module) {
    let mut decls = module.decls.to_vec();
    decls.retain(|d| {
        !matches!(&d.node, A::Decl::Fn(f) if f.is_test || HOOK_KINDS.iter().any(|kind| attr_of(f, kind).is_some()))
    });
    module.decls = std::sync::Arc::from(decls);
}

pub const HOOK_KINDS: [&str; 4] = ["BeforeAll", "BeforeEach", "AfterEach", "AfterAll"];

#[derive(Clone, Debug, PartialEq)]
pub struct TestInfo {
    pub name: String,
    pub ignored: Option<String>,
    pub serial: bool,
    pub concurrent: bool,
    pub should_throw: Option<Option<String>>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct FileHooks {
    pub before_all: Option<String>,
    pub before_each: Option<String>,
    pub after_each: Option<String>,
    pub after_all: Option<String>,
}

impl FileHooks {
    pub fn any(&self) -> bool {
        self.before_all.is_some()
            || self.before_each.is_some()
            || self.after_each.is_some()
            || self.after_all.is_some()
    }

    fn set(&mut self, kind: &str, name: String) {
        match kind {
            "BeforeAll" => self.before_all = Some(name),
            "BeforeEach" => self.before_each = Some(name),
            "AfterEach" => self.after_each = Some(name),
            _ => self.after_all = Some(name),
        }
    }
}

fn attr_of<'a>(f: &'a A::FnDecl, name: &str) -> Option<&'a A::Attr> {
    f.attrs.iter().find(|a| &*a.name == name)
}

fn literal_string(expr: &A::Spanned<A::Expr>) -> Option<String> {
    if let A::Expr::Interp(parts) = &expr.node {
        let mut out = String::new();
        for part in parts.iter() {
            match part {
                A::InterpPart::Text(text) => out.push_str(text),
                _ => return None,
            }
        }
        return Some(out);
    }
    None
}

fn attr_string_arg(attr: &A::Attr, rendered: &str) -> Result<Option<String>, Diagnostic> {
    match attr.args.len() {
        0 => Ok(None),
        1 => match literal_string(&attr.args[0]) {
            Some(text) => Ok(Some(text)),
            None => Err(Diagnostic::new(
                Code::E108,
                format!("`{rendered}` argument must be a string literal"),
            )
            .with_span(attr.span)),
        },
        _ => Err(Diagnostic::new(
            Code::E108,
            format!("`{rendered}` takes at most one argument"),
        )
        .with_span(attr.span)),
    }
}

fn attr_no_args(attr: &A::Attr, rendered: &str) -> Result<(), Diagnostic> {
    if attr.args.is_empty() {
        Ok(())
    } else {
        Err(Diagnostic::new(
            Code::E108,
            format!("`{rendered}` takes no arguments"),
        )
        .with_span(attr.span))
    }
}

fn parent_prefix(name: &str) -> &str {
    match name.rfind('.') {
        Some(i) => &name[..i],
        None => "",
    }
}

fn validate_hooks(
    module: &A::Module,
) -> Result<std::collections::BTreeMap<(String, String), String>, Diagnostic> {
    let mut seen: std::collections::BTreeMap<(String, String), String> = Default::default();
    for decl in module.decls.iter() {
        if let A::Decl::Fn(f) = &decl.node {
            for kind in HOOK_KINDS {
                if let Some(attr) = attr_of(f, kind) {
                    let rendered = format!("#[{kind}]");
                    if f.is_test {
                        return Err(Diagnostic::new(
                            Code::E108,
                            format!("`{rendered}` must be on a plain function, not a test function"),
                        )
                        .with_span(decl.span));
                    }
                    attr_no_args(attr, &rendered)?;
                    if !f.params.is_empty() {
                        return Err(Diagnostic::new(
                            Code::E108,
                            format!("hook function `{}` must take no parameters", f.name),
                        )
                        .with_span(decl.span));
                    }
                    let key = (parent_prefix(&f.name).to_string(), kind.to_string());
                    if let Some(prev) = seen.get(&key) {
                        return Err(Diagnostic::new(
                            Code::E108,
                            format!(
                                "duplicate `{rendered}` hook in one file: `{prev}` and `{}`",
                                f.name
                            ),
                        )
                        .with_span(decl.span));
                    }
                    seen.insert(key, f.name.to_string());
                }
            }
        }
    }
    Ok(seen)
}

fn parse_test_info(f: &A::FnDecl, span: Span) -> Result<TestInfo, Diagnostic> {
    let mut info = TestInfo {
        name: f.name.to_string(),
        ignored: None,
        serial: false,
        concurrent: false,
        should_throw: None,
    };
    if let Some(attr) = attr_of(f, "Ignore") {
        info.ignored = Some(attr_string_arg(attr, "#[Ignore]")?.unwrap_or_default());
    }
    if let Some(attr) = attr_of(f, "ShouldThrow") {
        info.should_throw = Some(attr_string_arg(attr, "#[ShouldThrow]")?);
    }
    if let Some(attr) = attr_of(f, "Serial") {
        attr_no_args(attr, "#[Serial]")?;
        info.serial = true;
    }
    if let Some(attr) = attr_of(f, "Concurrent") {
        attr_no_args(attr, "#[Concurrent]")?;
        info.concurrent = true;
    }
    let _ = span;
    Ok(info)
}

pub fn collect_tests_detailed(
    module: &A::Module,
    filter: Option<&str>,
    exact: bool,
) -> Result<Vec<TestInfo>, Diagnostic> {
    validate_hooks(module)?;
    let mut out: Vec<TestInfo> = Vec::new();
    for decl in module.decls.iter() {
        if let A::Decl::Fn(f) = &decl.node {
            if !f.is_test {
                continue;
            }
            if !f.params.is_empty() {
                return Err(Diagnostic::new(
                    Code::E108,
                    format!("test function `{}` must take no parameters", f.name),
                )
                .with_span(decl.span));
            }
            let info = parse_test_info(f, decl.span)?;
            if let Some(sub) = filter
                && !(if exact {
                    &*f.name == sub || short_of(&f.name) == sub
                } else {
                    f.name.contains(sub)
                })
            {
                continue;
            }
            out.push(info);
        }
    }
    out.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(out)
}

pub fn collect_tests(
    module: &A::Module,
    filter: Option<&str>,
    exact: bool,
) -> Result<Vec<String>, Diagnostic> {
    Ok(collect_tests_detailed(module, filter, exact)?
        .into_iter()
        .map(|info| info.name)
        .collect())
}

pub fn collect_hooks(
    module: &A::Module,
    files: &[(String, String)],
) -> std::collections::BTreeMap<String, FileHooks> {
    let mut out: std::collections::BTreeMap<String, FileHooks> = Default::default();
    for decl in module.decls.iter() {
        if let A::Decl::Fn(f) = &decl.node {
            if f.is_test {
                continue;
            }
            for kind in HOOK_KINDS {
                if attr_of(f, kind).is_some() {
                    let display = display_for(files, &f.name);
                    out.entry(display).or_default().set(kind, f.name.to_string());
                }
            }
        }
    }
    out
}

pub fn find_setup_fn(module: &A::Module, files: &[(String, String)]) -> Option<String> {
    let mut found: Vec<String> = Vec::new();
    for decl in module.decls.iter() {
        if let A::Decl::Fn(f) = &decl.node {
            if f.is_test || short_of(&f.name) != "setup" {
                continue;
            }
            if display_for(files, &f.name) == "tests/setup.rnx" {
                found.push(f.name.to_string());
            }
        }
    }
    found.sort();
    found.into_iter().next()
}

const INLINE_MISSING_SENTINEL: &str = "\u{0001}__rnx_missing_inline_snapshot__";

fn rewrite_inline_snapshots(module: &mut A::Module, files: &[(String, String)]) {
    let checked_name = module.decls.iter().find_map(|d| match &d.node {
        A::Decl::Fn(f) if f.name.ends_with(".assertInlineSnapshotChecked") => {
            Some(f.name.to_string())
        }
        _ => None,
    });
    let Some(checked_name) = checked_name else {
        return;
    };
    for idx in 0..module.decls.len() {
        let display = match &module.decls[idx].node {
            A::Decl::Fn(f) => Some(display_for(files, &f.name)),
            A::Decl::Class { name, .. } => Some(name.to_string()),
            _ => None,
        };
        let Some(display) = display else { continue };
        let decl = module.decl_at_mut(idx);
        match &mut decl.node {
            A::Decl::Fn(f) => walk_fn_body(&mut f.body, &display, &checked_name),
            A::Decl::Class { members, .. } => {
                for member in members.iter_mut() {
                    if let A::ClassMember::Method(f) = &mut member.node {
                        walk_fn_body(&mut f.body, &display, &checked_name);
                    }
                }
            }
            _ => {}
        }
    }
}

fn walk_fn_body(body: &mut A::FnBody, display: &str, checked: &str) {
    match body {
        A::FnBody::Block(block) => walk_block(block, display, checked),
        A::FnBody::Expr(expr) => walk_expr(expr, display, checked),
    }
}

fn walk_block(block: &mut A::Block, display: &str, checked: &str) {
    for stmt in block.stmts.iter_mut() {
        walk_stmt(stmt, display, checked);
    }
}

fn walk_stmt(stmt: &mut A::Spanned<A::Stmt>, display: &str, checked: &str) {
    match &mut stmt.node {
        A::Stmt::Var { value, .. }
        | A::Stmt::DestructureTuple { value, .. }
        | A::Stmt::DestructureRecord { value, .. }
        | A::Stmt::DestructureArray { value, .. } => walk_expr(value, display, checked),
        A::Stmt::Assign { target, value, .. } => {
            walk_expr(target, display, checked);
            walk_expr(value, display, checked);
        }
        A::Stmt::Expr(expr) => walk_expr(expr, display, checked),
        A::Stmt::If { cond, then, otherwise } => {
            match cond {
                A::IfCond::Expr(expr) => walk_expr(expr, display, checked),
                A::IfCond::Let { value, .. } => walk_expr(value, display, checked),
            }
            walk_block(then, display, checked);
            match otherwise {
                Some(A::Else::Block(block)) => walk_block(block, display, checked),
                Some(A::Else::If(inner)) => walk_stmt(inner, display, checked),
                None => {}
            }
        }
        A::Stmt::For { iter, body, .. } => {
            walk_expr(iter, display, checked);
            walk_block(body, display, checked);
        }
        A::Stmt::While { cond, body } => {
            walk_expr(cond, display, checked);
            walk_block(body, display, checked);
        }
        A::Stmt::DoWhile { body, cond } => {
            walk_block(body, display, checked);
            walk_expr(cond, display, checked);
        }
        A::Stmt::Switch { scrutinee, cases, default } => {
            walk_expr(scrutinee, display, checked);
            for case in cases.iter_mut() {
                if let Some(guard) = case.guard.as_mut() {
                    walk_expr(guard, display, checked);
                }
                for stmt in case.body.iter_mut() {
                    walk_stmt(stmt, display, checked);
                }
            }
            if let Some(stmts) = default.as_mut() {
                for stmt in stmts.iter_mut() {
                    walk_stmt(stmt, display, checked);
                }
            }
        }
        A::Stmt::Return(Some(expr)) | A::Stmt::Throw(Some(expr)) | A::Stmt::Assert(expr) => {
            walk_expr(expr, display, checked)
        }
        A::Stmt::Defer(block) | A::Stmt::UnsafeBlock(block) | A::Stmt::ArenaBlock { body: block, .. } | A::Stmt::Slot { body: block, .. } => {
            walk_block(block, display, checked)
        }
        A::Stmt::Guard { value, otherwise, .. } => {
            walk_expr(value, display, checked);
            walk_block(otherwise, display, checked);
        }
        A::Stmt::Try { body, catch, finally } => {
            walk_block(body, display, checked);
            if let Some((_, block)) = catch.as_mut() {
                walk_block(block, display, checked);
            }
            if let Some(block) = finally.as_mut() {
                walk_block(block, display, checked);
            }
        }
        A::Stmt::Spread { value } => walk_expr(value, display, checked),
        _ => {}
    }
}

fn walk_expr(expr: &mut A::Spanned<A::Expr>, display: &str, checked: &str) {
    if let A::Expr::Call { callee, args, .. } = &mut expr.node {
        let is_inline = matches!(&callee.node, A::Expr::Ident(name) if name.rsplit('.').next() == Some("assertInlineSnapshot"));
        if is_inline && args.len() == 1 {
            let value = args[0].value.clone();
            let key = format!("{display}#{}#{}", value.span.start, value.span.end);
            let expected = if literal_string(&value).is_some() {
                value.clone()
            } else {
                strlit(INLINE_MISSING_SENTINEL)
            };
            **callee = sp(A::Expr::Ident(checked.into()), callee.span);
            *args = vec![
                A::CallArg { name: None, value: strlit(&key) },
                A::CallArg { name: None, value: expected },
                A::CallArg { name: None, value },
            ];
            return;
        }
    }
    match &mut expr.node {
        A::Expr::Binary { lhs, rhs, .. } => {
            walk_expr(lhs, display, checked);
            walk_expr(rhs, display, checked);
        }
        A::Expr::Unary { rhs, .. } | A::Expr::Postfix { expr: rhs, .. } => walk_expr(rhs, display, checked),
        A::Expr::Call { callee, args, trailing, .. } => {
            walk_expr(callee, display, checked);
            for arg in args.iter_mut() {
                walk_expr(&mut arg.value, display, checked);
            }
            if let Some(block) = trailing.as_mut() {
                walk_block(block, display, checked);
            }
        }
        A::Expr::Member { base, .. } | A::Expr::OptChain { base, .. } => walk_expr(base, display, checked),
        A::Expr::OptCall { base, args, .. } => {
            walk_expr(base, display, checked);
            for arg in args.iter_mut() {
                walk_expr(&mut arg.value, display, checked);
            }
        }
        A::Expr::Index { base, index } => {
            walk_expr(base, display, checked);
            walk_expr(index, display, checked);
        }
        A::Expr::Interp(parts) => {
            for part in parts.iter_mut() {
                if let A::InterpPart::Expr(inner) = part {
                    walk_expr(inner, display, checked);
                }
            }
        }
        A::Expr::Array(elems) => {
            for elem in elems.iter_mut() {
                walk_expr(&mut elem.expr, display, checked);
            }
        }
        A::Expr::Record(entries) => {
            for entry in entries.iter_mut() {
                walk_expr(entry.value_mut(), display, checked);
            }
        }
        A::Expr::MapLiteral(entries) => {
            for entry in entries.iter_mut() {
                walk_expr(entry.value_mut(), display, checked);
            }
        }
        A::Expr::Closure { body, .. } => walk_fn_body(body, display, checked),
        A::Expr::Ternary { cond, then, otherwise } => {
            walk_expr(cond, display, checked);
            walk_expr(then, display, checked);
            walk_expr(otherwise, display, checked);
        }
        A::Expr::Coalesce { lhs, rhs } => {
            walk_expr(lhs, display, checked);
            walk_expr(rhs, display, checked);
        }
        A::Expr::Switch { scrutinee, cases, default } => {
            walk_expr(scrutinee, display, checked);
            for case in cases.iter_mut() {
                if let Some(guard) = case.guard.as_mut() {
                    walk_expr(guard, display, checked);
                }
                match &mut case.body {
                    A::SwitchExprBody::Expr(inner) => walk_expr(inner, display, checked),
                    A::SwitchExprBody::Block(block) => walk_block(block, display, checked),
                }
            }
            if let Some(body) = default.as_mut() {
                match body {
                    A::SwitchExprBody::Expr(inner) => walk_expr(inner, display, checked),
                    A::SwitchExprBody::Block(block) => walk_block(block, display, checked),
                }
            }
        }
        A::Expr::Cast { expr: inner, .. } | A::Expr::Is { base: inner, .. } => walk_expr(inner, display, checked),
        A::Expr::Await(inner) | A::Expr::Propagate(inner) => walk_expr(inner, display, checked),
        A::Expr::Tuple(elems) => {
            for elem in elems.iter_mut() {
                walk_expr(elem, display, checked);
            }
        }
        A::Expr::TupleGet { base, .. } => walk_expr(base, display, checked),
        A::Expr::Macro { args, .. } => {
            for arg in args.iter_mut() {
                walk_expr(arg, display, checked);
            }
        }
        A::Expr::New { args, .. } => {
            for arg in args.iter_mut() {
                walk_expr(&mut arg.value, display, checked);
            }
        }
        A::Expr::Markup(m) => {
            for attr in m.attrs.iter_mut() {
                if let Some(v) = &mut attr.value {
                    walk_expr(v, display, checked);
                }
            }
            for child in m.children.iter_mut() {
                match child {
                    A::MarkupChild::Expr(x) | A::MarkupChild::Element(x) => walk_expr(x, display, checked),
                    A::MarkupChild::Text { .. } => {}
                }
            }
        }
        A::Expr::UnsafeBlock(block) => walk_block(block, display, checked),
        _ => {}
    }
}

pub fn display_for(files: &[(String, String)], name: &str) -> String {
    let mut best: Option<&String> = None;
    let mut best_len = 0usize;
    for (prefix, display) in files {
        if (name == prefix || name.starts_with(&format!("{prefix}."))) && prefix.len() > best_len
        {
            best = Some(display);
            best_len = prefix.len();
        }
    }
    match best {
        Some(display) => display.clone(),
        None => match name.rfind('.') {
            Some(i) => name[..i].to_string(),
            None => "root".to_string(),
        },
    }
}

pub const COVERAGE_ENV: &str = "RNX_TEST_COVERAGE";

pub const SUPPRESS_SETUP_ENV: &str = "RNX_TEST_SUPPRESS_SETUP";

pub fn coverage_enabled() -> bool {
    std::env::var(COVERAGE_ENV).is_ok_and(|value| value == "1")
}

type CoveragePoint = (String, String, i64);

fn coverage_stmt(display: &str, fn_name: &str, offset: i64, span: Span) -> A::Spanned<A::Stmt> {
    sp(
        A::Stmt::Expr(call(
            "__rnx_test_event",
            vec![
                strlit("coverage_hit"),
                strlit(display),
                strlit(fn_name),
                intlit(offset),
                strlit(""),
            ],
        )),
        span,
    )
}

fn instrument_block(
    block: &mut A::Block,
    display: &str,
    fn_name: &str,
    points: &mut std::collections::BTreeSet<CoveragePoint>,
) {
    let old = std::mem::take(&mut block.stmts);
    let mut next: Vec<A::Spanned<A::Stmt>> = Vec::with_capacity(old.len() * 2);
    for mut stmt in old {
        instrument_stmt(&mut stmt, display, fn_name, points);
        let offset = stmt.span.start as i64;
        points.insert((display.to_string(), fn_name.to_string(), offset));
        next.push(coverage_stmt(display, fn_name, offset, stmt.span));
        next.push(stmt);
    }
    block.stmts = next;
}

fn instrument_fn_body(
    body: &mut A::FnBody,
    display: &str,
    fn_name: &str,
    points: &mut std::collections::BTreeSet<CoveragePoint>,
) {
    if let A::FnBody::Block(block) = body {
        instrument_block(block, display, fn_name, points);
    }
}

fn instrument_stmt(
    stmt: &mut A::Spanned<A::Stmt>,
    display: &str,
    fn_name: &str,
    points: &mut std::collections::BTreeSet<CoveragePoint>,
) {
    match &mut stmt.node {
        A::Stmt::Var { value, .. }
        | A::Stmt::DestructureTuple { value, .. }
        | A::Stmt::DestructureRecord { value, .. }
        | A::Stmt::DestructureArray { value, .. } => instrument_expr(value, display, fn_name, points),
        A::Stmt::Assign { target, value, .. } => {
            instrument_expr(target, display, fn_name, points);
            instrument_expr(value, display, fn_name, points);
        }
        A::Stmt::Expr(expr) => instrument_expr(expr, display, fn_name, points),
        A::Stmt::If { cond, then, otherwise } => {
            match cond {
                A::IfCond::Expr(expr) => instrument_expr(expr, display, fn_name, points),
                A::IfCond::Let { value, .. } => instrument_expr(value, display, fn_name, points),
            }
            instrument_block(then, display, fn_name, points);
            match otherwise {
                Some(A::Else::Block(block)) => instrument_block(block, display, fn_name, points),
                Some(A::Else::If(inner)) => instrument_stmt(inner, display, fn_name, points),
                None => {}
            }
        }
        A::Stmt::For { iter, body, .. } => {
            instrument_expr(iter, display, fn_name, points);
            instrument_block(body, display, fn_name, points);
        }
        A::Stmt::While { cond, body } => {
            instrument_expr(cond, display, fn_name, points);
            instrument_block(body, display, fn_name, points);
        }
        A::Stmt::DoWhile { body, cond } => {
            instrument_block(body, display, fn_name, points);
            instrument_expr(cond, display, fn_name, points);
        }
        A::Stmt::Switch { scrutinee, cases, default } => {
            instrument_expr(scrutinee, display, fn_name, points);
            for case in cases.iter_mut() {
                if let Some(guard) = case.guard.as_mut() {
                    instrument_expr(guard, display, fn_name, points);
                }
                for inner in case.body.iter_mut() {
                    instrument_stmt(inner, display, fn_name, points);
                }
            }
            if let Some(stmts) = default.as_mut() {
                for inner in stmts.iter_mut() {
                    instrument_stmt(inner, display, fn_name, points);
                }
            }
        }
        A::Stmt::Return(Some(expr)) | A::Stmt::Throw(Some(expr)) | A::Stmt::Assert(expr) => {
            instrument_expr(expr, display, fn_name, points)
        }
        A::Stmt::Defer(block) | A::Stmt::UnsafeBlock(block) | A::Stmt::ArenaBlock { body: block, .. } | A::Stmt::Slot { body: block, .. } => {
            instrument_block(block, display, fn_name, points)
        }
        A::Stmt::Guard { value, otherwise, .. } => {
            instrument_expr(value, display, fn_name, points);
            instrument_block(otherwise, display, fn_name, points);
        }
        A::Stmt::Try { body, catch, finally } => {
            instrument_block(body, display, fn_name, points);
            if let Some((_, block)) = catch.as_mut() {
                instrument_block(block, display, fn_name, points);
            }
            if let Some(block) = finally.as_mut() {
                instrument_block(block, display, fn_name, points);
            }
        }
        A::Stmt::Spread { value } => instrument_expr(value, display, fn_name, points),
        _ => {}
    }
}

fn instrument_expr(
    expr: &mut A::Spanned<A::Expr>,
    display: &str,
    fn_name: &str,
    points: &mut std::collections::BTreeSet<CoveragePoint>,
) {
    match &mut expr.node {
        A::Expr::Binary { lhs, rhs, .. } => {
            instrument_expr(lhs, display, fn_name, points);
            instrument_expr(rhs, display, fn_name, points);
        }
        A::Expr::Unary { rhs, .. } | A::Expr::Postfix { expr: rhs, .. } => {
            instrument_expr(rhs, display, fn_name, points)
        }
        A::Expr::Call { callee, args, trailing, .. } => {
            instrument_expr(callee, display, fn_name, points);
            for arg in args.iter_mut() {
                instrument_expr(&mut arg.value, display, fn_name, points);
            }
            if let Some(block) = trailing.as_mut() {
                instrument_block(block, display, fn_name, points);
            }
        }
        A::Expr::Member { base, .. } | A::Expr::OptChain { base, .. } => {
            instrument_expr(base, display, fn_name, points)
        }
        A::Expr::OptCall { base, args, .. } => {
            instrument_expr(base, display, fn_name, points);
            for arg in args.iter_mut() {
                instrument_expr(&mut arg.value, display, fn_name, points);
            }
        }
        A::Expr::Index { base, index } => {
            instrument_expr(base, display, fn_name, points);
            instrument_expr(index, display, fn_name, points);
        }
        A::Expr::Interp(parts) => {
            for part in parts.iter_mut() {
                if let A::InterpPart::Expr(inner) = part {
                    instrument_expr(inner, display, fn_name, points);
                }
            }
        }
        A::Expr::Array(elems) => {
            for elem in elems.iter_mut() {
                instrument_expr(&mut elem.expr, display, fn_name, points);
            }
        }
        A::Expr::Record(entries) => {
            for entry in entries.iter_mut() {
                instrument_expr(entry.value_mut(), display, fn_name, points);
            }
        }
        A::Expr::MapLiteral(entries) => {
            for entry in entries.iter_mut() {
                instrument_expr(entry.value_mut(), display, fn_name, points);
            }
        }
        A::Expr::Closure { body, .. } => instrument_fn_body(body, display, fn_name, points),
        A::Expr::Ternary { cond, then, otherwise } => {
            instrument_expr(cond, display, fn_name, points);
            instrument_expr(then, display, fn_name, points);
            instrument_expr(otherwise, display, fn_name, points);
        }
        A::Expr::Coalesce { lhs, rhs } => {
            instrument_expr(lhs, display, fn_name, points);
            instrument_expr(rhs, display, fn_name, points);
        }
        A::Expr::Switch { scrutinee, cases, default } => {
            instrument_expr(scrutinee, display, fn_name, points);
            for case in cases.iter_mut() {
                if let Some(guard) = case.guard.as_mut() {
                    instrument_expr(guard, display, fn_name, points);
                }
                match &mut case.body {
                    A::SwitchExprBody::Expr(inner) => instrument_expr(inner, display, fn_name, points),
                    A::SwitchExprBody::Block(block) => instrument_block(block, display, fn_name, points),
                }
            }
            if let Some(body) = default.as_mut() {
                match body {
                    A::SwitchExprBody::Expr(inner) => instrument_expr(inner, display, fn_name, points),
                    A::SwitchExprBody::Block(block) => instrument_block(block, display, fn_name, points),
                }
            }
        }
        A::Expr::Cast { expr: inner, .. } | A::Expr::Is { base: inner, .. } => {
            instrument_expr(inner, display, fn_name, points)
        }
        A::Expr::Await(inner) | A::Expr::Propagate(inner) => instrument_expr(inner, display, fn_name, points),
        A::Expr::Tuple(elems) => {
            for elem in elems.iter_mut() {
                instrument_expr(elem, display, fn_name, points);
            }
        }
        A::Expr::TupleGet { base, .. } => instrument_expr(base, display, fn_name, points),
        A::Expr::Macro { args, .. } => {
            for arg in args.iter_mut() {
                instrument_expr(arg, display, fn_name, points);
            }
        }
        A::Expr::Markup(m) => {
            for attr in m.attrs.iter_mut() {
                if let Some(v) = &mut attr.value {
                    instrument_expr(v, display, fn_name, points);
                }
            }
            for child in m.children.iter_mut() {
                match child {
                    A::MarkupChild::Expr(x) | A::MarkupChild::Element(x) => {
                        instrument_expr(x, display, fn_name, points)
                    }
                    A::MarkupChild::Text { .. } => {}
                }
            }
        }
        A::Expr::New { args, .. } => {
            for arg in args.iter_mut() {
                instrument_expr(&mut arg.value, display, fn_name, points);
            }
        }
        A::Expr::UnsafeBlock(block) => instrument_block(block, display, fn_name, points),
        _ => {}
    }
}

fn instrument_member(
    member: &mut A::Spanned<A::ClassMember>,
    display: &str,
    owner: &str,
    points: &mut std::collections::BTreeSet<CoveragePoint>,
) {
    match &mut member.node {
        A::ClassMember::Method(f) => {
            let fn_name = f.name.to_string();
            instrument_fn_body(&mut f.body, display, &fn_name, points);
        }
        A::ClassMember::Init { body, .. } => {
            instrument_block(body, display, &format!("{owner}.init"), points)
        }
        A::ClassMember::Deinit(body) => {
            instrument_block(body, display, &format!("{owner}.deinit"), points)
        }
        A::ClassMember::OnReload { body, .. } => {
            instrument_block(body, display, &format!("{owner}.onReload"), points)
        }
        A::ClassMember::Field(field) => {
            if let Some(value) = field.value.as_mut() {
                instrument_expr(value, display, owner, points);
            }
        }
    }
}

fn instrument_module(
    module: &mut A::Module,
    files: &[(String, String)],
) -> std::collections::BTreeSet<CoveragePoint> {
    let mut points: std::collections::BTreeSet<CoveragePoint> = Default::default();
    for idx in 0..module.decls.len() {
        let display = match &module.decls[idx].node {
            A::Decl::Fn(f) => Some(display_for(files, &f.name)),
            A::Decl::Class { name, .. }
            | A::Decl::Struct { name, .. }
            | A::Decl::Trait { name, .. }
            | A::Decl::Interface { name, .. } => Some(display_for(files, name)),
            A::Decl::Extension { target, .. } => {
                Some(display_for(files, &target.path.join(".")))
            }
            _ => None,
        };
        let Some(display) = display else { continue };
        let decl = module.decl_at_mut(idx);
        match &mut decl.node {
            A::Decl::Fn(f) => {
                // The harness replaces Main; its body never runs in a
                // test process, so it is not a coverable line.
                if short_of(&f.name) != "Main" {
                    let fn_name = f.name.to_string();
                    instrument_fn_body(&mut f.body, &display, &fn_name, &mut points);
                }
            }
            A::Decl::Class { name, members, .. }
            | A::Decl::Struct { name, members, .. }
            | A::Decl::Trait { name, members, .. }
            | A::Decl::Interface { name, members, .. } => {
                let owner = name.to_string();
                for member in members.iter_mut() {
                    instrument_member(member, &display, &owner, &mut points);
                }
            }
            A::Decl::Extension { target, members, .. } => {
                let owner = target.path.join(".");
                for member in members.iter_mut() {
                    instrument_member(member, &display, &owner, &mut points);
                }
            }
            _ => {}
        }
    }
    points
}

fn synthesize_coverage_index(
    name: &str,
    points: &std::collections::BTreeSet<CoveragePoint>,
) -> A::Spanned<A::Decl> {
    let mut stmts: Vec<A::Spanned<A::Stmt>> = Vec::with_capacity(points.len() + 1);
    for (file, fn_name, offset) in points {
        stmts.push(event_stmt("coverage_index", file, fn_name, intlit(*offset), strlit("")));
    }
    stmts.push(stmt(A::Stmt::Return(Some(intlit(0)))));
    sp(
        A::Decl::Fn(A::FnDecl {
            docs: A::empty_docs(),
            access: A::Access::Internal,
            name: name.into(),
            type_params: Vec::new(),
            params: Vec::new(),
            ret: Some(A::Type::named("Int")),
            throws: false,
            is_unsafe: false,
            is_async: false,
            is_static: false,
            is_test: false,
            is_bench: false,
            is_macro: false,
            body: A::FnBody::Block(A::Block { attrs: Vec::new(), stmts }),
            attrs: Vec::new(),
        }),
        Z,
    )
}

pub fn generate_test_harness(
    module: &mut A::Module,
    filter: Option<&str>,
    exact: bool,
    files: &[(String, String)],
) -> Result<Vec<String>, Diagnostic> {
    generate_test_harness_ordered(module, filter, exact, files, None, None)
}

pub fn generate_test_harness_ordered(
    module: &mut A::Module,
    filter: Option<&str>,
    exact: bool,
    files: &[(String, String)],
    order: Option<&[String]>,
    only_file: Option<&str>,
) -> Result<Vec<String>, Diagnostic> {
    let mut infos = collect_tests_detailed(module, filter, exact)?;
    if let Some(only) = only_file {
        infos.retain(|info| display_for(files, &info.name) == only);
    }
    if let Some(order) = order
        && !order.is_empty()
    {
        let mut ranked: Vec<TestInfo> = Vec::with_capacity(infos.len());
        for want in order {
            for info in infos.iter() {
                if (info.name == *want || short_of(&info.name) == want.as_str())
                    && !ranked.iter().any(|r| r.name == info.name)
                {
                    ranked.push(info.clone());
                }
            }
        }
        infos = ranked;
    }
    let hooks = collect_hooks(module, files);
    let setup_fn = if std::env::var(SUPPRESS_SETUP_ENV).is_ok_and(|v| v == "1") {
        None
    } else {
        find_setup_fn(module, files)
    };
    rewrite_inline_snapshots(module, files);
    for idx in 0..module.decls.len() {
        let mark = match &module.decls[idx].node {
            A::Decl::Fn(f) => {
                (f.is_test && attr_of(f, "ShouldThrow").is_some())
                    || HOOK_KINDS.iter().any(|kind| attr_of(f, kind).is_some())
                    || setup_fn.as_deref() == Some(&*f.name)
            }
            _ => false,
        };
        if mark {
            if let A::Decl::Fn(f) = &mut module.decl_at_mut(idx).node {
                f.throws = true;
            }
        }
    }
    let names: Vec<String> = infos.iter().map(|info| info.name.clone()).collect();
    let uses_hooks = !names.is_empty()
        && (setup_fn.is_some()
            || infos.iter().any(|info| {
                hooks
                    .get(&display_for(files, &info.name))
                    .is_some_and(|h| h.any())
            }));
    let cov_points = if coverage_enabled() {
        instrument_module(module, files)
    } else {
        std::collections::BTreeSet::new()
    };
    let mut decls = module.decls.to_vec();
    decls.retain(|d| !matches!(&d.node, A::Decl::Fn(f) if &*f.name == "Main"));
    decls.retain(|d| !matches!(&d.node, A::Decl::Stmt(_)));
    let prefix = wrapper_prefix(&decls);
    for wrapper in synthesize_wrappers(&infos, files, &hooks, &prefix) {
        decls.push(std::sync::Arc::new(wrapper));
    }
    let cov_index_name = if cov_points.is_empty() {
        None
    } else {
        let name = format!("{prefix}cov_index");
        decls.push(std::sync::Arc::new(synthesize_coverage_index(&name, &cov_points)));
        Some(name)
    };
    let main = if uses_hooks {
        synthesize_main_hooks(&infos, files, &hooks, setup_fn.as_deref(), &prefix, cov_index_name.as_deref())
    } else {
        synthesize_main_inner_cov(&names, &prefix, cov_index_name.as_deref())
    };
    decls.push(std::sync::Arc::new(main));
    module.decls = std::sync::Arc::from(decls);
    crate::runtime::ensure_import(module, "__rnx_clock_mono");
    crate::runtime::ensure_import(module, "__rnx_test_event");
    Ok(names)
}

fn wrapper_prefix(decls: &[std::sync::Arc<A::Spanned<A::Decl>>]) -> String {
    let mut prefix = "__rnx_test_wrap_".to_string();
    while decls.iter().any(|d| {
        matches!(&d.node, A::Decl::Fn(f) if f.name.starts_with(prefix.as_str()))
    }) {
        prefix.push('_');
    }
    prefix
}

fn ident(name: &str) -> A::Spanned<A::Expr> {
    sp(A::Expr::Ident(name.into()), Z)
}

fn strlit(text: &str) -> A::Spanned<A::Expr> {
    sp(A::Expr::Interp(vec![A::InterpPart::Text(text.to_string())]), Z)
}

fn intlit(n: i64) -> A::Spanned<A::Expr> {
    sp(A::Expr::Int(n), Z)
}

fn call(name: &str, args: Vec<A::Spanned<A::Expr>>) -> A::Spanned<A::Expr> {
    sp(
        A::Expr::Call {
            callee: Box::new(ident(name)),
            type_args: Vec::new(),
            args: args
                .into_iter()
                .map(|value| A::CallArg { name: None, value })
                .collect(),
            trailing: None,
        },
        Z,
    )
}

fn stmt(node: A::Stmt) -> A::Spanned<A::Stmt> {
    sp(node, Z)
}

fn counter(name: &str) -> A::Spanned<A::Stmt> {
    stmt(A::Stmt::Var {
        mutable: true,
        is_static: false,
        is_threadlocal: false,
        name: name.into(),
        ty: Some(A::Type::named("Int")),
        value: intlit(0),
    })
}

fn binop(op: A::BinOp, lhs: A::Spanned<A::Expr>, rhs: A::Spanned<A::Expr>) -> A::Spanned<A::Expr> {
    sp(
        A::Expr::Binary {
            op,
            lhs: Box::new(lhs),
            rhs: Box::new(rhs),
        },
        Z,
    )
}

fn concat(parts: Vec<A::Spanned<A::Expr>>) -> A::Spanned<A::Expr> {
    let mut iter = parts.into_iter();
    let first = iter.next().expect("concat needs at least one part");
    iter.fold(first, |acc, part| binop(A::BinOp::Add, acc, part))
}

fn var_str(name: &str) -> A::Spanned<A::Stmt> {
    stmt(A::Stmt::Var {
        mutable: true,
        is_static: false,
        is_threadlocal: false,
        name: name.into(),
        ty: Some(A::Type::named("String")),
        value: strlit(""),
    })
}

fn if_else(
    cond: A::Spanned<A::Expr>,
    then: Vec<A::Spanned<A::Stmt>>,
    otherwise: Vec<A::Spanned<A::Stmt>>,
) -> A::Spanned<A::Stmt> {
    stmt(A::Stmt::If {
        cond: A::IfCond::Expr(cond),
        then: A::Block { attrs: Vec::new(), stmts: then },
        otherwise: Some(A::Else::Block(A::Block { attrs: Vec::new(), stmts: otherwise })),
    })
}

fn short_of(name: &str) -> &str {
    match name.rfind('.') {
        Some(i) => &name[i + 1..],
        None => name,
    }
}

fn fn_int_type() -> A::Type {
    A::Type {
        path: vec!["fn".into()],
        args: Vec::new(),
        nullable: false,
        fn_sig: Some(A::FnType {
            params: Vec::new(),
            ret: Some(Box::new(A::Type::named("Int"))),
        }),
        tuple: Vec::new(),
        union: Vec::new(),
    }
}

fn wrapper_name(prefix: &str, idx: usize) -> String {
    format!("{prefix}{idx}")
}

fn event_stmt(
    kind: &str,
    file: &str,
    name: &str,
    ns: A::Spanned<A::Expr>,
    message: A::Spanned<A::Expr>,
) -> A::Spanned<A::Stmt> {
    stmt(A::Stmt::Expr(call(
        "__rnx_test_event",
        vec![strlit(kind), strlit(file), strlit(name), ns, message],
    )))
}

fn var_bool(name: &str, value: A::Spanned<A::Expr>) -> A::Spanned<A::Stmt> {
    stmt(A::Stmt::Var {
        mutable: true,
        is_static: false,
        is_threadlocal: false,
        name: name.into(),
        ty: Some(A::Type::named("Bool")),
        value,
    })
}

fn bool_lit(value: bool) -> A::Spanned<A::Expr> {
    sp(A::Expr::Bool(value), Z)
}

fn not_expr(inner: A::Spanned<A::Expr>) -> A::Spanned<A::Expr> {
    sp(A::Expr::Unary { op: A::UnOp::Not, rhs: Box::new(inner) }, Z)
}

fn assign(name: &str, op: A::AssignOp, value: A::Spanned<A::Expr>) -> A::Spanned<A::Stmt> {
    stmt(A::Stmt::Assign { target: ident(name), op, value })
}

fn segment_stmts(seg: &str, call_name: &str, label: &str) -> Vec<A::Spanned<A::Stmt>> {
    let msg_var = format!("{seg}msg");
    let threw_var = format!("{seg}threw");
    let bad_var = format!("{seg}bad");
    vec![
        stmt(A::Stmt::Expr(call("__testCheck", Vec::new()))),
        stmt(A::Stmt::Var {
            mutable: true,
            is_static: false,
            is_threadlocal: false,
            name: msg_var.clone().into(),
            ty: Some(A::Type::named("String")),
            value: strlit(label),
        }),
        var_bool(&threw_var, bool_lit(false)),
        stmt(A::Stmt::Try {
            body: A::Block {
                attrs: Vec::new(),
                stmts: vec![stmt(A::Stmt::Expr(call(call_name, Vec::new())))],
            },
            catch: Some((
                "e".into(),
                A::Block {
                    attrs: Vec::new(),
                    stmts: vec![
                        assign(&threw_var, A::AssignOp::Eq, bool_lit(true)),
                        assign(
                            &msg_var,
                            A::AssignOp::Eq,
                            concat(vec![
                                strlit(label),
                                sp(A::Expr::Interp(vec![A::InterpPart::Expr(ident("e"))]), Z),
                            ]),
                        ),
                    ],
                },
            )),
            finally: None,
        }),
        var_bool(
            &bad_var,
            binop(A::BinOp::Or, ident(&threw_var), call("__testCheck", Vec::new())),
        ),
    ]
}

fn fold_segment_stmts(seg: &str, bad_var: &str, msg_var: &str) -> A::Spanned<A::Stmt> {
    let seg_msg = format!("{seg}msg");
    if_else(
        ident(&format!("{seg}bad")),
        vec![
            assign(bad_var, A::AssignOp::Eq, bool_lit(true)),
            if_else(
                binop(A::BinOp::Eq, ident(msg_var), strlit("")),
                vec![assign(msg_var, A::AssignOp::Eq, ident(&seg_msg))],
                vec![assign(
                    msg_var,
                    A::AssignOp::Eq,
                    concat(vec![ident(msg_var), strlit("; "), ident(&seg_msg)]),
                )],
            ),
        ],
        Vec::new(),
    )
}

fn compare_count_stmts(result_var: &str) -> Vec<A::Spanned<A::Stmt>> {
    vec![
        if_else(
            binop(A::BinOp::Eq, ident(result_var), intlit(1)),
            vec![assign("failed", A::AssignOp::PlusEq, intlit(1))],
            vec![if_else(
                binop(A::BinOp::Eq, ident(result_var), intlit(2)),
                vec![assign("skipped", A::AssignOp::PlusEq, intlit(1))],
                vec![assign("passed", A::AssignOp::PlusEq, intlit(1))],
            )],
        ),
    ]
}

fn synthesize_wrapper(
    idx: usize,
    info: &TestInfo,
    display: &str,
    hooks: Option<&FileHooks>,
    prefix: &str,
) -> A::Spanned<A::Decl> {
    let short = short_of(&info.name);
    let name = &info.name;
    let mut stmts = Vec::new();
    stmts.push(event_stmt("test_start", display, short, intlit(0), strlit("")));
    if let Some(reason) = &info.ignored {
        stmts.push(event_stmt("test_skip", display, short, intlit(0), strlit(reason)));
        stmts.push(stmt(A::Stmt::Return(Some(intlit(2)))));
    } else {
        stmts.push(stmt(A::Stmt::Var {
            mutable: true,
            is_static: false,
            is_threadlocal: false,
            name: "t0".into(),
            ty: Some(A::Type::named("Int")),
            value: call("__rnx_clock_mono", Vec::new()),
        }));
        stmts.push(var_str("msg"));
        stmts.push(var_bool("bad", bool_lit(false)));
        let has_before = hooks.is_some_and(|h| h.before_each.is_some());
        if let Some(be) = hooks.and_then(|h| h.before_each.as_deref()) {
            stmts.extend(segment_stmts("be", be, "BeforeEach failed: "));
            stmts.push(fold_segment_stmts("be", "bad", "msg"));
        }
        let mut body_stmts = segment_stmts("body", name, "");
        match &info.should_throw {
            None => {
                body_stmts.push(fold_segment_stmts("body", "bad", "msg"));
            }
            Some(needle) => {
                let needle_text = needle.clone().unwrap_or_default();
                let on_throw = if_else(
                    binop(
                        A::BinOp::Or,
                        binop(A::BinOp::Eq, strlit(&needle_text), strlit("")),
                        sp(
                            A::Expr::Call {
                                callee: Box::new(sp(
                                    A::Expr::Member {
                                        base: Box::new(ident("bodymsg")),
                                        field: "contains".into(),
                                    },
                                    Z,
                                )),
                                type_args: Vec::new(),
                                args: vec![A::CallArg { name: None, value: strlit(&needle_text) }],
                                trailing: None,
                            },
                            Z,
                        ),
                    ),
                    vec![assign("bad", A::AssignOp::Eq, bool_lit(false))],
                    vec![
                        assign("bad", A::AssignOp::Eq, bool_lit(true)),
                        assign(
                            "msg",
                            A::AssignOp::Eq,
                            concat(vec![
                                strlit("expected thrown message to contain \""),
                                strlit(&needle_text),
                                strlit("\": "),
                                ident("bodymsg"),
                            ]),
                        ),
                    ],
                );
                let on_assert = if_else(
                    binop(A::BinOp::Eq, strlit(&needle_text), strlit("")),
                    vec![assign("bad", A::AssignOp::Eq, bool_lit(false))],
                    vec![
                        assign("bad", A::AssignOp::Eq, bool_lit(true)),
                        assign(
                            "msg",
                            A::AssignOp::Eq,
                            strlit("expected a throw matching the needle but the test failed by assert"),
                        ),
                    ],
                );
                body_stmts.push(if_else(
                    ident("bodythrew"),
                    vec![on_throw],
                    vec![
                        if_else(
                            ident("bodybad"),
                            vec![on_assert],
                            vec![
                                assign("bad", A::AssignOp::Eq, bool_lit(true)),
                                assign(
                                    "msg",
                                    A::AssignOp::Eq,
                                    strlit("expected test to throw but it completed"),
                                ),
                            ],
                        ),
                    ],
                ));
            }
        }
        if has_before {
            stmts.push(if_else(not_expr(ident("bad")), body_stmts, Vec::new()));
        } else {
            stmts.extend(body_stmts);
        }
        if let Some(ae) = hooks.and_then(|h| h.after_each.as_deref()) {
            stmts.extend(segment_stmts("ae", ae, "AfterEach failed: "));
            stmts.push(fold_segment_stmts("ae", "bad", "msg"));
        }
        stmts.push(stmt(A::Stmt::Var {
            mutable: true,
            is_static: false,
            is_threadlocal: false,
            name: "dt".into(),
            ty: Some(A::Type::named("Int")),
            value: binop(
                A::BinOp::Sub,
                call("__rnx_clock_mono", Vec::new()),
                ident("t0"),
            ),
        }));
        stmts.push(if_else(
            ident("bad"),
            vec![
                event_stmt("test_fail", display, short, ident("dt"), ident("msg")),
                stmt(A::Stmt::Return(Some(intlit(1)))),
            ],
            vec![
                event_stmt("test_pass", display, short, ident("dt"), strlit("")),
                stmt(A::Stmt::Return(Some(intlit(0)))),
            ],
        ));
    }
    sp(
        A::Decl::Fn(A::FnDecl {
            docs: A::empty_docs(),
            access: A::Access::Internal,
            name: wrapper_name(prefix, idx).into(),
            type_params: Vec::new(),
            params: Vec::new(),
            ret: Some(A::Type::named("Int")),
            throws: false,
            is_unsafe: false,
            is_async: false,
            is_static: false,
            is_test: false,
            is_bench: false,
            is_macro: false,
            body: A::FnBody::Block(A::Block { attrs: Vec::new(), stmts }),
            attrs: Vec::new(),
        }),
        Z,
    )
}

fn synthesize_wrappers(
    infos: &[TestInfo],
    files: &[(String, String)],
    hooks: &std::collections::BTreeMap<String, FileHooks>,
    prefix: &str,
) -> Vec<A::Spanned<A::Decl>> {
    let mut out = Vec::with_capacity(infos.len());
    for (idx, info) in infos.iter().enumerate() {
        let display = display_for(files, &info.name);
        out.push(synthesize_wrapper(idx, info, &display, hooks.get(&display), prefix));
    }
    out
}

fn wrapper_ref(prefix: &str, idx: usize) -> A::Spanned<A::Expr> {
    let target = wrapper_name(prefix, idx);
    sp(
        A::Expr::Closure {
            decay: false,
            is_async: false,
            params: Vec::new(),
            ret: Some(Box::new(A::Type::named("Int"))),
            throws: false,
            body: A::FnBody::Expr(Box::new(call(&target, Vec::new()))),
        },
        Z,
    )
}

pub fn synthesize_main(names: &[String], files: &[(String, String)]) -> A::Spanned<A::Decl> {
    let _ = files;
    synthesize_main_inner(names, "__rnx_test_wrap_")
}

fn synthesize_main_inner(names: &[String], prefix: &str) -> A::Spanned<A::Decl> {
    synthesize_main_inner_cov(names, prefix, None)
}

fn synthesize_main_inner_cov(
    names: &[String],
    prefix: &str,
    cov_index_name: Option<&str>,
) -> A::Spanned<A::Decl> {
    let total = names.len() as i64;
    let descriptor_ty = A::Type {
        path: vec!["Array".into()],
        args: vec![fn_int_type()],
        nullable: false,
        fn_sig: None,
        tuple: Vec::new(),
        union: Vec::new(),
    };
    let table = sp(
        A::Expr::Array(
            (0..names.len())
                .map(|idx| A::ArrayElem {
                    spread: false,
                    expr: wrapper_ref(prefix, idx),
                })
                .collect(),
        ),
        Z,
    );
    let run_at = sp(
        A::Expr::Call {
            callee: Box::new(sp(
                A::Expr::Index {
                    base: Box::new(ident("tests")),
                    index: Box::new(ident("i")),
                },
                Z,
            )),
            type_args: Vec::new(),
            args: Vec::new(),
            trailing: None,
        },
        Z,
    );
    let mut stmts = vec![
        stmt(A::Stmt::Var {
            mutable: true,
            is_static: false,
            is_threadlocal: false,
            name: "t_all".into(),
            ty: Some(A::Type::named("Int")),
            value: call("__rnx_clock_mono", Vec::new()),
        }),
        counter("passed"),
        counter("failed"),
        counter("skipped"),
    ];
    if let Some(cov) = cov_index_name {
        stmts.push(stmt(A::Stmt::Expr(call(cov, Vec::new()))));
    }
    stmts.push(stmt(A::Stmt::Var {
        mutable: true,
        is_static: false,
        is_threadlocal: false,
        name: "tests".into(),
        ty: Some(descriptor_ty),
        value: table,
    }));
    stmts.push(counter("i"));
    stmts.push(
        stmt(A::Stmt::While {
            cond: binop(A::BinOp::Lt, ident("i"), intlit(total)),
            body: A::Block {
                attrs: Vec::new(),
                stmts: vec![
                    stmt(A::Stmt::Var {
                        mutable: true,
                        is_static: false,
                        is_threadlocal: false,
                        name: "r".into(),
                        ty: Some(A::Type::named("Int")),
                        value: run_at,
                    }),
                    if_else(
                        binop(A::BinOp::Eq, ident("r"), intlit(1)),
                        vec![assign("failed", A::AssignOp::PlusEq, intlit(1))],
                        vec![if_else(
                            binop(A::BinOp::Eq, ident("r"), intlit(2)),
                            vec![assign("skipped", A::AssignOp::PlusEq, intlit(1))],
                            vec![assign("passed", A::AssignOp::PlusEq, intlit(1))],
                        )],
                    ),
                    stmt(A::Stmt::Assign {
                        target: ident("i"),
                        op: A::AssignOp::PlusEq,
                        value: intlit(1),
                    }),
                ],
            },
        }));
    stmts.push(stmt(A::Stmt::Var {
        mutable: true,
        is_static: false,
        is_threadlocal: false,
        name: "dt_all".into(),
        ty: Some(A::Type::named("Int")),
        value: binop(
            A::BinOp::Sub,
            call("__rnx_clock_mono", Vec::new()),
            ident("t_all"),
        ),
    }));
    let counts = concat(vec![
        ident("passed"),
        strlit(","),
        ident("failed"),
        strlit(","),
        ident("skipped"),
    ]);
    stmts.push(event_stmt("file_done", "", "", ident("dt_all"), counts.clone()));
    stmts.push(event_stmt("summary", "", "", ident("dt_all"), counts));
    stmts.push(stmt(A::Stmt::Return(Some(ident("failed")))));
    sp(
        A::Decl::Fn(A::FnDecl {
            docs: A::empty_docs(),
            access: A::Access::Internal,
            name: "Main".into(),
            type_params: Vec::new(),
            params: Vec::new(),
            ret: Some(A::Type::named("Int")),
            throws: false,
            is_unsafe: false,
            is_async: false,
            is_static: false,
            is_test: false,
            is_bench: false,
            is_macro: false,
            body: A::FnBody::Block(A::Block { attrs: Vec::new(), stmts }),
            attrs: Vec::new(),
        }),
        Z,
    )
}

fn synthesize_main_hooks(
    infos: &[TestInfo],
    files: &[(String, String)],
    hooks: &std::collections::BTreeMap<String, FileHooks>,
    setup_fn: Option<&str>,
    prefix: &str,
    cov_index_name: Option<&str>,
) -> A::Spanned<A::Decl> {
    let mut file_list: Vec<String> = Vec::new();
    for info in infos {
        let display = display_for(files, &info.name);
        if !file_list.contains(&display) {
            file_list.push(display);
        }
    }
    let file_index = |display: &str| file_list.iter().position(|f| f == display).unwrap();
    let mut stmts = vec![
        stmt(A::Stmt::Var {
            mutable: true,
            is_static: false,
            is_threadlocal: false,
            name: "t_all".into(),
            ty: Some(A::Type::named("Int")),
            value: call("__rnx_clock_mono", Vec::new()),
        }),
        counter("passed"),
        counter("failed"),
        counter("skipped"),
    ];
    if let Some(cov) = cov_index_name {
        stmts.push(stmt(A::Stmt::Expr(call(cov, Vec::new()))));
    }
    for fi in 0..file_list.len() {
        stmts.push(var_bool(&format!("ba_bad_{fi}"), bool_lit(false)));
        stmts.push(var_str(&format!("ba_msg_{fi}")));
    }
    let last_of = |idx: usize, display: &str| {
        infos
            .iter()
            .enumerate()
            .filter(|(_, info)| display_for(files, &info.name) == display)
            .map(|(i, _)| i)
            .last()
            == Some(idx)
    };
    for (idx, info) in infos.iter().enumerate() {
        let display = display_for(files, &info.name);
        let fi = file_index(&display);
        let file_hooks = hooks.get(&display);
        let has_ba = setup_fn.is_some()
            || file_hooks.is_some_and(|h| h.before_all.is_some());
        let first_of_file = infos[..idx]
            .iter()
            .all(|prev| display_for(files, &prev.name) != display);
        if first_of_file {
            if let Some(setup) = setup_fn {
                let seg = format!("su{fi}_");
                stmts.extend(segment_stmts(&seg, setup, "setup failed: "));
                stmts.push(fold_segment_stmts(
                    &seg,
                    &format!("ba_bad_{fi}"),
                    &format!("ba_msg_{fi}"),
                ));
            }
            if let Some(ba) = file_hooks.and_then(|h| h.before_all.as_deref()) {
                let seg = format!("ba{fi}_");
                let mut inner = segment_stmts(&seg, ba, "BeforeAll failed: ");
                inner.push(fold_segment_stmts(
                    &seg,
                    &format!("ba_bad_{fi}"),
                    &format!("ba_msg_{fi}"),
                ));
                stmts.push(if_else(
                    not_expr(ident(&format!("ba_bad_{fi}"))),
                    inner,
                    Vec::new(),
                ));
            }
        }
        let short = short_of(&info.name).to_string();
        let run_stmts = vec![
            stmt(A::Stmt::Var {
                mutable: true,
                is_static: false,
                is_threadlocal: false,
                name: "r".into(),
                ty: Some(A::Type::named("Int")),
                value: call(&wrapper_name(prefix, idx), Vec::new()),
            }),
            compare_count_stmts("r").remove(0),
        ];
        if has_ba && info.ignored.is_none() {
            stmts.push(if_else(
                ident(&format!("ba_bad_{fi}")),
                vec![
                    event_stmt("test_start", &display, &short, intlit(0), strlit("")),
                    event_stmt(
                        "test_fail",
                        &display,
                        &short,
                        intlit(0),
                        ident(&format!("ba_msg_{fi}")),
                    ),
                    assign("failed", A::AssignOp::PlusEq, intlit(1)),
                ],
                run_stmts,
            ));
        } else {
            stmts.extend(run_stmts);
        }
        if last_of(idx, &display) {
            if let Some(aa) = file_hooks.and_then(|h| h.after_all.as_deref()) {
                let seg = format!("aa{fi}_");
                stmts.extend(segment_stmts(&seg, aa, "AfterAll failed: "));
                let hook_short = short_of(aa).to_string();
                stmts.push(if_else(
                    ident(&format!("{seg}bad")),
                    vec![
                        event_stmt("test_start", &display, &hook_short, intlit(0), strlit("")),
                        event_stmt(
                            "test_fail",
                            &display,
                            &hook_short,
                            intlit(0),
                            ident(&format!("{seg}msg")),
                        ),
                        assign("failed", A::AssignOp::PlusEq, intlit(1)),
                    ],
                    Vec::new(),
                ));
            }
        }
    }
    stmts.push(stmt(A::Stmt::Var {
        mutable: true,
        is_static: false,
        is_threadlocal: false,
        name: "dt_all".into(),
        ty: Some(A::Type::named("Int")),
        value: binop(
            A::BinOp::Sub,
            call("__rnx_clock_mono", Vec::new()),
            ident("t_all"),
        ),
    }));
    let counts = concat(vec![
        ident("passed"),
        strlit(","),
        ident("failed"),
        strlit(","),
        ident("skipped"),
    ]);
    stmts.push(event_stmt("file_done", "", "", ident("dt_all"), counts.clone()));
    stmts.push(event_stmt("summary", "", "", ident("dt_all"), counts));
    stmts.push(stmt(A::Stmt::Return(Some(ident("failed")))));
    sp(
        A::Decl::Fn(A::FnDecl {
            docs: A::empty_docs(),
            access: A::Access::Internal,
            name: "Main".into(),
            type_params: Vec::new(),
            params: Vec::new(),
            ret: Some(A::Type::named("Int")),
            throws: false,
            is_unsafe: false,
            is_async: false,
            is_static: false,
            is_test: false,
            is_bench: false,
            is_macro: false,
            body: A::FnBody::Block(A::Block { attrs: Vec::new(), stmts }),
            attrs: Vec::new(),
        }),
        Z,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn module_of(src: &str) -> A::Module {
        crate::parser::Parser::parse_module(src).unwrap()
    }

    #[test]
    fn collects_sorts_and_filters_tests() {
        let m = module_of(
            "test fn test_zebra() { return; }\nfn helper(): Int { return 1; }\ntest fn test_alpha() { return; }\n",
        );
        let names = collect_tests(&m, None, false).unwrap();
        assert_eq!(names, vec!["test_alpha".to_string(), "test_zebra".to_string()]);
        let names = collect_tests(&m, Some("alpha"), false).unwrap();
        assert_eq!(names, vec!["test_alpha".to_string()]);
    }

    #[test]
    fn rejects_test_with_params() {
        let m = module_of("test fn bad(x: Int) { return; }\n");
        let e = collect_tests(&m, None, false).unwrap_err();
        assert_eq!(e.code, Code::E108);
    }

    #[test]
    fn strip_removes_only_tests_and_harness_replaces_main() {
        let mut stripped = module_of(
            "fn Main(): Int { return 0; }\ntest fn test_one() { return; }\nfn keep(): Int { return 1; }\n",
        );
        strip_tests(&mut stripped);
        assert_eq!(stripped.decls.len(), 2);
        let mut m = module_of(
            "fn Main(): Int { return 0; }\ntest fn test_one() { return; }\nfn keep(): Int { return 1; }\n",
        );
        let names = generate_test_harness(&mut m, None, false, &[]).unwrap();
        assert_eq!(names, vec!["test_one".to_string()]);
        let mains: Vec<_> = m
            .decls
            .iter()
            .filter(|d| matches!(&d.node, A::Decl::Fn(f) if &*f.name == "Main"))
            .collect();
        assert_eq!(mains.len(), 1);
    }

    #[test]
    fn harness_emits_one_wrapper_per_test_in_sorted_order() {
        let mut m = module_of(
            "test fn test_zebra() { return; }\ntest fn test_alpha() { return; }\ntest fn test_mid() { return; }\n",
        );
        let names = generate_test_harness(&mut m, None, false, &[]).unwrap();
        assert_eq!(
            names,
            vec![
                "test_alpha".to_string(),
                "test_mid".to_string(),
                "test_zebra".to_string()
            ]
        );
        let fn_names: Vec<String> = m
            .decls
            .iter()
            .filter_map(|d| match &d.node {
                A::Decl::Fn(f) => Some(f.name.to_string()),
                _ => None,
            })
            .collect();
        assert_eq!(
            fn_names,
            vec![
                "test_zebra".to_string(),
                "test_alpha".to_string(),
                "test_mid".to_string(),
                "__rnx_test_wrap_0".to_string(),
                "__rnx_test_wrap_1".to_string(),
                "__rnx_test_wrap_2".to_string(),
                "Main".to_string(),
            ]
        );
        let main = m
            .decls
            .iter()
            .find(|d| matches!(&d.node, A::Decl::Fn(f) if &*f.name == "Main"))
            .unwrap();
        let A::Decl::Fn(f) = &main.node else {
            panic!("Main is not a fn decl");
        };
        let A::FnBody::Block(body) = &f.body else {
            panic!("Main body is not a block");
        };
        assert!(
            body.stmts
                .iter()
                .any(|s| matches!(&s.node, A::Stmt::While { .. })),
            "Main must dispatch through a loop over the descriptor table"
        );
        let table_len = body.stmts.iter().find_map(|s| match &s.node {
            A::Stmt::Var { name, value, .. } if &**name == "tests" => match &value.node {
                A::Expr::Array(elems) => Some(elems.len()),
                _ => None,
            },
            _ => None,
        });
        assert_eq!(table_len, Some(3));
    }

    #[test]
    fn harness_wrapper_prefix_avoids_existing_names() {
        let mut m = module_of(
            "fn __rnx_test_wrap_0(): Int { return 9; }\ntest fn test_one() { return; }\n",
        );
        let names = generate_test_harness(&mut m, None, false, &[]).unwrap();
        assert_eq!(names, vec!["test_one".to_string()]);
        assert!(m.decls.iter().any(|d| matches!(
            &d.node,
            A::Decl::Fn(f) if &*f.name == "__rnx_test_wrap__0"
        )));
    }

    #[test]
    fn detailed_collection_reads_lifecycle_attrs() {
        let m = module_of(
            "#[Ignore(\"needs hardware\")]\ntest fn test_skipped() { return; }\n#[ShouldThrow(\"empty\")]\ntest fn test_throws() { return; }\n#[ShouldThrow]\ntest fn test_throws_any() { return; }\n#[Serial]\ntest fn test_serial() { return; }\n#[Concurrent]\ntest fn test_concurrent() { return; }\n",
        );
        let infos = collect_tests_detailed(&m, None, false).unwrap();
        let by_name: std::collections::BTreeMap<&str, &TestInfo> =
            infos.iter().map(|i| (i.name.as_str(), i)).collect();
        assert_eq!(
            by_name["test_skipped"].ignored,
            Some("needs hardware".to_string())
        );
        assert_eq!(
            by_name["test_throws"].should_throw,
            Some(Some("empty".to_string()))
        );
        assert_eq!(by_name["test_throws_any"].should_throw, Some(None));
        assert!(by_name["test_serial"].serial);
        assert!(!by_name["test_serial"].concurrent);
        assert!(!by_name["test_concurrent"].serial);
        assert!(by_name["test_concurrent"].concurrent);
        assert_eq!(by_name["test_concurrent"].ignored, None);
    }

    #[test]
    fn lifecycle_attr_shape_errors_are_e108() {
        for src in [
            "#[Ignore(42)]\ntest fn test_x() { return; }\n",
            "#[ShouldThrow(\"a\", \"b\")]\ntest fn test_x() { return; }\n",
            "#[Serial(1)]\ntest fn test_x() { return; }\n",
            "#[Concurrent(1)]\ntest fn test_x() { return; }\n",
            "#[BeforeEach]\nfn hook(x: Int) { return; }\ntest fn test_x() { return; }\n",
            "#[BeforeEach]\ntest fn test_x() { return; }\n",
            "#[BeforeEach]\nfn hook_a() { return; }\n#[BeforeEach]\nfn hook_b() { return; }\ntest fn test_x() { return; }\n",
        ] {
            let m = module_of(src);
            let e = collect_tests(&m, None, false).unwrap_err();
            assert_eq!(e.code, Code::E108, "src: {src}");
        }
    }

    #[test]
    fn hooks_strip_with_tests_and_generate_hook_wrappers() {
        let mut stripped = module_of(
            "#[BeforeEach]\nfn seed() { return; }\n#[Ignore(\"later\")]\ntest fn test_one() { return; }\nfn keep(): Int { return 1; }\n",
        );
        strip_tests(&mut stripped);
        assert_eq!(stripped.decls.len(), 1);

        let mut m = module_of(
            "#[BeforeAll]\nfn boot() { return; }\n#[BeforeEach]\nfn seed() { return; }\n#[AfterEach]\nfn sweep() { return; }\n#[AfterAll]\nfn teardown() { return; }\n#[Ignore(\"later\")]\ntest fn test_skipped() { return; }\ntest fn test_one() { return; }\n",
        );
        let names = generate_test_harness(&mut m, None, false, &[]).unwrap();
        assert_eq!(names, vec!["test_one".to_string(), "test_skipped".to_string()]);
        let debug = format!("{:?}", m.decls);
        assert!(debug.contains("test_skip"), "{debug}");
        assert!(debug.contains("seed"), "{debug}");
        assert!(debug.contains("boot"), "{debug}");
        assert!(debug.contains("teardown"), "{debug}");
    }

    #[test]
    fn harness_drops_top_level_statements() {
        let mut m = module_of(
            "let x = 1;\nprint(x);\ntest fn test_one() { return; }\n",
        );
        let names = generate_test_harness(&mut m, None, false, &[]).unwrap();
        assert_eq!(names, vec!["test_one".to_string()]);
        assert!(!m.decls.iter().any(|d| matches!(&d.node, A::Decl::Stmt(_))));
    }
}

#[cfg(test)]
mod display_tests {
    use super::display_for;

    #[test]
    fn display_prefers_longest_key_prefix() {
        let files = vec![
            ("tests".to_string(), "tests.rnx".to_string()),
            ("tests.math".to_string(), "tests/math.rnx".to_string()),
        ];
        assert_eq!(display_for(&files, "tests.math.test_add"), "tests/math.rnx");
        assert_eq!(display_for(&files, "tests.other.test_x"), "tests.rnx");
    }

    #[test]
    fn display_falls_back_without_files() {
        let files: Vec<(String, String)> = Vec::new();
        assert_eq!(display_for(&files, "tests.math.test_add"), "tests.math");
        assert_eq!(display_for(&files, "test_solo"), "root");
    }
}
