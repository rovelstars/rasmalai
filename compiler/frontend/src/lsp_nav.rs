use crate::ast as A;
use diagnostics::Span;
use std::collections::HashSet;
use std::sync::Arc;

pub struct SymbolTarget {
    pub span: Span,
    pub signature: String,
    pub docs: Arc<str>,
}

pub fn position_to_offset(source: &str, line: usize, character: usize) -> Option<usize> {
    let mut start = 0usize;
    for (idx, text) in source.split('\n').enumerate() {
        if idx == line {
            if character > text.chars().count() {
                return None;
            }
            let mut offset = start;
            for (count, ch) in text.chars().enumerate() {
                if count >= character {
                    break;
                }
                offset += ch.len_utf8();
            }
            return Some(offset);
        }
        start += text.len() + 1;
    }
    None
}

pub fn offset_to_position(source: &str, offset: usize) -> (usize, usize) {
    offset_to_position_indexed(&diagnostics::LineIndex::new(source), source, offset)
}

pub fn offset_to_position_indexed(
    index: &diagnostics::LineIndex,
    source: &str,
    offset: usize,
) -> (usize, usize) {
    let (line, col) = index.line_col(source, offset.min(source.len()) as u32);
    (line.saturating_sub(1), col.saturating_sub(1))
}

pub(crate) fn is_word_char(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_'
}

fn find_ident(src: &str, from: usize, name: &str, skip: &[&str]) -> Option<Span> {
    let bytes = src.as_bytes();
    let mut i = from.min(bytes.len());
    while i < bytes.len() {
        if bytes[i].is_ascii_alphabetic() || bytes[i] == b'_' {
            let s = i;
            while i < bytes.len() && is_word_char(bytes[i]) {
                i += 1;
            }
            let word = &src[s..i];
            if word == name {
                return Span::new(s as u32, i as u32);
            }
            if !skip.contains(&word) {
                return None;
            }
        } else {
            i += 1;
        }
    }
    None
}

pub(crate) fn decl_name_span(src: &str, decl_start: usize, name: &str) -> Option<Span> {
    find_ident(src, decl_start, name, &["pub", "public", "export", "private", "static", "fn", "async", "unsafe", "class", "struct", "trait", "interface", "enum", "record", "const", "let", "test", "bench"])
}

fn push_type(out: &mut String, ty: &A::Type) {
    for (i, seg) in ty.path.iter().enumerate() {
        if i > 0 {
            out.push('.');
        }
        out.push_str(seg);
    }
    if !ty.args.is_empty() {
        out.push('<');
        for (i, arg) in ty.args.iter().enumerate() {
            if i > 0 {
                out.push_str(", ");
            }
            push_type(out, arg);
        }
        out.push('>');
    }
    if ty.nullable {
        out.push('?');
    }
}

pub(crate) fn render_type(ty: &A::Type) -> String {
    let mut out = String::new();
    push_type(&mut out, ty);
    out
}

fn push_params(out: &mut String, params: &[A::Param]) {
    for (i, p) in params.iter().enumerate() {
        if i > 0 {
            out.push_str(", ");
        }
        out.push_str(&p.name);
        if let Some(ty) = &p.ty {
            out.push_str(": ");
            push_type(out, ty);
        }
    }
}

pub(crate) fn render_params(params: &[A::Param]) -> String {
    let mut out = String::new();
    push_params(&mut out, params);
    out
}

pub(crate) fn fn_signature(func: &A::FnDecl) -> String {
    let mut out = String::from("fn ");
    out.push_str(&func.name);
    out.push('(');
    push_params(&mut out, &func.params);
    out.push(')');
    if let Some(ret) = &func.ret {
        out.push_str(": ");
        push_type(&mut out, ret);
    }
    out
}

fn infer_literal(expr: &A::Expr) -> Option<&'static str> {
    match expr {
        A::Expr::Int(_) => Some("Int"),
        A::Expr::UInt(_) => Some("UInt"),
        A::Expr::Float(_) => Some("Float"),
        A::Expr::Bool(_) => Some("Bool"),
        A::Expr::Null => Some("null"),
        A::Expr::Array(_) | A::Expr::Bytes(_) => Some("Array"),
        A::Expr::Interp(_) => Some("String"),
        _ => None,
    }
}

struct Def {
    name: Arc<str>,
    span: Span,
    signature: String,
    docs: Arc<str>,
    scope: usize,
    kind: DefKind,
    class_idx: Option<usize>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum DefKind {
    Var,
    Param,
    Fn,
    Method,
    Field,
    Type,
    Const,
}

struct Use {
    name: Arc<str>,
    span: Span,
    scope: usize,
}

struct MemberUse {
    field: Arc<str>,
    span: Span,
    class_ctx: Option<usize>,
}

struct ThisUse {
    span: Span,
    class_ctx: Option<usize>,
}

struct ClassInfo {
    name: Arc<str>,
    docs: Arc<str>,
}

struct Collector<'a> {
    src: &'a str,
    defs: Vec<Def>,
    def_spans: HashSet<(u32, u32)>,
    def_containers: Vec<Span>,
    uses: Vec<Use>,
    member_uses: Vec<MemberUse>,
    this_uses: Vec<ThisUse>,
    classes: Vec<ClassInfo>,
    class_stack: Vec<usize>,
    parents: Vec<Option<usize>>,
    stack: Vec<usize>,
    cursor: usize,
}

impl<'a> Collector<'a> {
    fn push_scope(&mut self) -> usize {
        let parent = self.stack.last().copied();
        let id = self.parents.len();
        self.parents.push(parent);
        self.stack.push(id);
        id
    }

    fn pop_scope(&mut self) {
        self.stack.pop();
    }

    fn current(&self) -> usize {
        self.stack.last().copied().unwrap_or(0)
    }

    fn push_def(&mut self, def: Def) {
        if def.span.end.saturating_sub(def.span.start) as usize == def.name.len() {
            self.def_spans.insert((def.span.start, def.span.end));
        } else {
            self.def_containers.push(def.span);
        }
        self.defs.push(def);
    }

    fn inside_def(&self, span: Span) -> bool {
        self.def_spans.contains(&(span.start, span.end))
            || self
                .def_containers
                .iter()
                .any(|d| d.start <= span.start && span.end <= d.end)
    }

    fn add_def(&mut self, name: Arc<str>, span: Span, signature: String, docs: Arc<str>) {
        self.add_def_full(name, span, signature, docs, DefKind::Var, None);
    }

    fn add_def_full(
        &mut self,
        name: Arc<str>,
        span: Span,
        signature: String,
        docs: Arc<str>,
        kind: DefKind,
        class_idx: Option<usize>,
    ) {
        self.push_def(Def {
            name,
            span,
            signature,
            docs,
            scope: self.current(),
            kind,
            class_idx,
        });
    }

    fn add_use(&mut self, name: &Arc<str>) {
        let mut from = self.cursor;
        let mut found = None;
        while let Some((word, span)) = next_ident_ref(self.src, from) {
            from = span.end as usize;
            if word != &**name {
                continue;
            }
            let inside_def = self.inside_def(span);
            let preceded_by_dot = match span.start as usize {
                0 => false,
                s => {
                    let bytes = self.src.as_bytes();
                    let mut j = s - 1;
                    while j > 0 && (bytes[j] == b' ' || bytes[j] == b'\t') {
                        j -= 1;
                    }
                    bytes[j] == b'.'
                }
            };
            if inside_def || preceded_by_dot {
                continue;
            }
            found = Some(span);
            break;
        }
        let span = found.unwrap_or(Span { start: 0, end: 0 });
        if span.end > 0 {
            self.cursor = span.end as usize;
        }
        self.uses.push(Use {
            name: name.clone(),
            span,
            scope: self.current(),
        });
    }

    fn scan_dotted(&mut self, name: &str) -> Span {
        let mut from = self.cursor;
        let mut found = Span { start: 0, end: 0 };
        while let Some((word, span)) = next_ident_ref(self.src, from) {
            from = span.end as usize;
            if word != name {
                continue;
            }
            if self.preceded_by_dot(span) {
                found = span;
                break;
            }
        }
        if found.end > 0 {
            self.cursor = found.end as usize;
        }
        found
    }

    fn preceded_by_dot(&self, span: Span) -> bool {
        match span.start as usize {
            0 => false,
            s => {
                let bytes = self.src.as_bytes();
                let mut j = s - 1;
                while j > 0 && (bytes[j] == b' ' || bytes[j] == b'\t') {
                    j -= 1;
                }
                bytes[j] == b'.'
            }
        }
    }

    fn scan_this(&mut self) -> Span {
        let mut from = self.cursor;
        let mut found = Span { start: 0, end: 0 };
        while let Some((word, span)) = next_ident_ref(self.src, from) {
            from = span.end as usize;
            if word != "this" {
                continue;
            }
            if self.inside_def(span) {
                continue;
            }
            found = span;
            break;
        }
        if found.end > 0 {
            self.cursor = found.end as usize;
        }
        found
    }

    fn scan_names_in_order(&self, names: &[&str], region_start: usize, region_end: usize) -> Vec<Span> {
        let mut spans = Vec::new();
        let mut next = 0usize;
        let mut from = region_start.min(self.src.len());
        let end = region_end.min(self.src.len());
        while next < names.len() {
            match next_ident_ref(self.src, from) {
                Some((word, span)) if (span.end as usize) <= end => {
                    from = span.end as usize;
                    if names[next] == word {
                        next += 1;
                        spans.push(span);
                    }
                }
                _ => break,
            }
        }
        spans
    }

    fn collect_expr(&mut self, expr: &A::Spanned<A::Expr>) {
        match &expr.node {
            A::Expr::Markup(m) => {
                if let Some(callee) = &m.callee {
                    self.collect_expr(callee);
                }
                for attr in &m.attrs {
                    if let Some(v) = &attr.value {
                        self.collect_expr(v);
                    }
                }
                for child in &m.children {
                    match child {
                        A::MarkupChild::Expr(x) | A::MarkupChild::Element(x) => {
                            self.collect_expr(x)
                        }
                        A::MarkupChild::Text { .. } => {}
                    }
                }
            }
            A::Expr::Ident(name) => self.add_use(name),
            A::Expr::Interp(parts) => {
                for part in parts {
                    if let A::InterpPart::Expr(inner) = part {
                        self.collect_expr(inner);
                    }
                }
            }
            A::Expr::Bytes(_) => {}
            A::Expr::Array(items) => {
                for item in items {
                    self.collect_expr(&item.expr);
                }
            }
            A::Expr::Record(fields) => {
                let present: Vec<&str> = fields
                    .iter()
                    .filter_map(|e| match e {
                        A::RecordEntry::Field(name, _) => Some(&**name),
                        A::RecordEntry::Spread(_) => None,
                    })
                    .collect();
                let spans = self.scan_names_in_order(
                    &present,
                    expr.span.start as usize,
                    expr.span.end as usize,
                );
                let mut si = 0usize;
                for (i, e) in fields.iter().enumerate() {
                    let (field, value) = match e {
                        A::RecordEntry::Field(n, v) => (n, v),
                        A::RecordEntry::Spread(v) => {
                            self.collect_expr(v);
                            continue;
                        }
                    };
                    if let Some(span) = spans.get(si) {
                        let signature = match infer_literal(&fields[i].value().node) {
                            Some(inferred) => format!("{field}: {inferred}"),
                            None => field.to_string(),
                        };
                        self.push_def(Def {
                            name: field.clone(),
                            span: *span,
                            signature,
                            docs: A::empty_docs(),
                            scope: self.current(),
                            kind: DefKind::Field,
                            class_idx: None,
                        });
                    }
                    si += 1;
                    self.collect_expr(value);
                }
            }
            A::Expr::MapLiteral(entries) => {
                for e in entries {
                    self.collect_expr(e.value());
                }
            }
            A::Expr::Binary { lhs, rhs, .. } | A::Expr::Range { lo: lhs, hi: rhs, .. } => {
                self.collect_expr(lhs);
                self.collect_expr(rhs);
            }
            A::Expr::Unary { rhs, .. } | A::Expr::Postfix { expr: rhs, .. } | A::Expr::Await(rhs) | A::Expr::Cast { expr: rhs, .. } => {
                self.collect_expr(rhs);
            }
            A::Expr::Is { base, .. } => {
                self.collect_expr(base);
            }
            A::Expr::Ternary { cond, then, otherwise } => {
                self.collect_expr(cond);
                self.collect_expr(then);
                self.collect_expr(otherwise);
            }
            A::Expr::Coalesce { lhs, rhs } => {
                self.collect_expr(lhs);
                self.collect_expr(rhs);
            }
            A::Expr::OptChain { base, .. } => {
                self.collect_expr(base);
            }
            A::Expr::OptCall { base, args, .. } => {
                self.collect_expr(base);
                for arg in args {
                    self.collect_expr(&arg.value);
                }
            }
            A::Expr::Call { callee, args, trailing, .. } => {
                self.collect_expr(callee);
                for arg in args {
                    self.collect_expr(&arg.value);
                }
                if let Some(block) = trailing {
                    self.collect_block(block);
                }
            }
            A::Expr::Index { base, index } => {
                self.collect_expr(base);
                self.collect_expr(index);
            }
            A::Expr::Member { base, field } => {
                if matches!(base.node, A::Expr::This) {
                    let span = self.scan_this();
                    if span.end > 0 {
                        self.this_uses.push(ThisUse {
                            span,
                            class_ctx: self.class_stack.last().copied(),
                        });
                        let field_span = self.scan_dotted(field);
                        if field_span.end > 0 {
                            self.member_uses.push(MemberUse {
                                field: field.clone(),
                                span: field_span,
                                class_ctx: self.class_stack.last().copied(),
                            });
                        }
                    }
                } else {
                    self.collect_expr(base);
                    let field_span = self.scan_dotted(field);
                    if field_span.end > 0 {
                        self.member_uses.push(MemberUse {
                            field: field.clone(),
                            span: field_span,
                            class_ctx: None,
                        });
                    }
                }
            }
            A::Expr::Macro { args, .. } => {
                for arg in args {
                    self.collect_expr(arg);
                }
            }
            A::Expr::Closure { params, body, .. } => {
                let scope = self.push_scope();
                self.collect_params(params, expr.span, scope);
                match body {
                    A::FnBody::Block(block) => self.collect_block(block),
                    A::FnBody::Expr(inner) => self.collect_expr(inner),
                }
                self.pop_scope();
            }
            A::Expr::UnsafeBlock(block) => self.collect_block(block),
            A::Expr::This => {
                let span = self.scan_this();
                if span.end > 0 {
                    self.this_uses.push(ThisUse {
                        span,
                        class_ctx: self.class_stack.last().copied(),
                    });
                }
            }
            _ => {}
        }
    }

    fn collect_params(&mut self, params: &[A::Param], fn_span: Span, scope: usize) {
        let param_spans = split_params(self.src, fn_span);
        for (i, param) in params.iter().enumerate() {
            let span = param_spans.get(i).copied().unwrap_or(fn_span);
            let mut signature = String::from(&*param.name);
            if let Some(ty) = &param.ty {
                signature.push_str(": ");
                push_type(&mut signature, ty);
            }
            self.push_def(Def {
                name: param.name.clone(),
                span,
                signature,
                docs: A::empty_docs(),
                scope,
                kind: DefKind::Param,
                class_idx: None,
            });
            if let Some(default) = &param.default {
                self.collect_expr(default);
            }
        }
    }

    fn collect_block(&mut self, block: &A::Block) {
        for stmt in &block.stmts {
            self.collect_stmt(stmt);
        }
    }

    fn collect_stmt(&mut self, stmt: &A::Spanned<A::Stmt>) {
        match &stmt.node {
            A::Stmt::Var { name, value, ty, .. } => {
                self.collect_expr(value);
                if let Some(span) = decl_name_span(self.src, stmt.span.start as usize, name) {
                    let mut signature = format!("let {name}");
                    if let Some(ty) = ty {
                        signature.push_str(": ");
                        push_type(&mut signature, ty);
                    } else if let Some(inferred) = infer_literal(&value.node) {
                        signature.push_str(": ");
                        signature.push_str(inferred);
                    }
                    self.add_def(name.clone(), span, signature, A::empty_docs());
                }
            }
            A::Stmt::DestructureTuple { names, value, .. } => {
                self.collect_expr(value);
                for n in names {
                    if let Some(span) = decl_name_span(self.src, stmt.span.start as usize, n) {
                        self.add_def(n.clone(), span, format!("let {n}"), A::empty_docs());
                    }
                }
            }
            A::Stmt::DestructureRecord { fields, rest, value, .. } => {
                self.collect_expr(value);
                for local in fields.iter().map(|(_, l)| l).chain(rest.iter()) {
                    if let Some(span) = decl_name_span(self.src, stmt.span.start as usize, local) {
                        self.add_def(local.clone(), span, format!("let {local}"), A::empty_docs());
                    }
                }
            }
            A::Stmt::DestructureArray { names, rest, value, .. } => {
                self.collect_expr(value);
                for n in names.iter().chain(rest.iter()) {
                    if let Some(span) = decl_name_span(self.src, stmt.span.start as usize, n) {
                        self.add_def(n.clone(), span, format!("let {n}"), A::empty_docs());
                    }
                }
            }
            A::Stmt::Assign { target, value, .. } => {
                self.collect_expr(target);
                self.collect_expr(value);
            }
            A::Stmt::Expr(expr) | A::Stmt::Assert(expr) => self.collect_expr(expr),
            A::Stmt::If { cond, then, otherwise } => {
                match cond {
                    A::IfCond::Expr(expr) => self.collect_expr(expr),
                    A::IfCond::Let { value, .. } => self.collect_expr(value),
                }
                self.collect_block(then);
                match otherwise {
                    Some(A::Else::Block(block)) => self.collect_block(block),
                    Some(A::Else::If(inner)) => self.collect_stmt(inner),
                    None => {}
                }
            }
            A::Stmt::For { iter, body, .. } => {
                self.collect_expr(iter);
                self.collect_block(body);
            }
            A::Stmt::While { cond, body } | A::Stmt::DoWhile { cond, body } => {
                self.collect_expr(cond);
                self.collect_block(body);
            }
            A::Stmt::Switch { scrutinee, cases, default } => {
                self.collect_expr(scrutinee);
                for case in cases {
                    match &case.pattern {
                        A::Pattern::Literal(expr) => self.collect_expr(expr),
                        A::Pattern::Range { lo, hi, .. } => {
                            self.collect_expr(lo);
                            self.collect_expr(hi);
                        }
                        _ => {}
                    }
                    if let Some(guard) = &case.guard {
                        self.collect_expr(guard);
                    }
                    for inner in &case.body {
                        self.collect_stmt(inner);
                    }
                }
                if let Some(stmts) = default {
                    for inner in stmts {
                        self.collect_stmt(inner);
                    }
                }
            }
            A::Stmt::Return(expr) | A::Stmt::Throw(expr) => {
                if let Some(expr) = expr {
                    self.collect_expr(expr);
                }
            }
            A::Stmt::Defer(block) | A::Stmt::UnsafeBlock(block) => self.collect_block(block),
            A::Stmt::ArenaBlock { arena, body } => {
                self.collect_expr(arena);
                self.collect_block(body);
            }
            A::Stmt::Guard { value, otherwise, .. } => {
                self.collect_expr(value);
                self.collect_block(otherwise);
            }
            A::Stmt::Try { body, catch, finally } => {
                self.collect_block(body);
                if let Some((_, block)) = catch {
                    self.collect_block(block);
                }
                if let Some(block) = finally {
                    self.collect_block(block);
                }
            }
            A::Stmt::Slot { body, .. } => self.collect_block(body),
            A::Stmt::Spread { value, .. } => self.collect_expr(value),
            A::Stmt::Break | A::Stmt::Continue | A::Stmt::Fallthrough | A::Stmt::Pass | A::Stmt::Empty => {}
        }
    }

    fn collect_fn(&mut self, func: &A::FnDecl, span: Span) {
        self.collect_fn_in(func, span, None);
    }

    fn collect_fn_in(&mut self, func: &A::FnDecl, span: Span, class_idx: Option<usize>) {
        if let Some(name_span) = decl_name_span(self.src, span.start as usize, &func.name) {
            self.push_def(Def {
                name: func.name.clone(),
                span: name_span,
                signature: fn_signature(func),
                docs: func.docs.clone(),
                scope: 0,
                kind: if class_idx.is_some() {
                    DefKind::Method
                } else {
                    DefKind::Fn
                },
                class_idx,
            });
        }
        let body_scope = self.push_scope();
        self.collect_params(&func.params, span, body_scope);
        match &func.body {
            A::FnBody::Block(block) => self.collect_block(block),
            A::FnBody::Expr(expr) => self.collect_expr(expr),
        }
        self.pop_scope();
    }

    fn collect_member(&mut self, member: &A::Spanned<A::ClassMember>, class_idx: Option<usize>) {
        match &member.node {
            A::ClassMember::Method(func) => {
                self.collect_fn_in(func, member.span, class_idx);
            }
            A::ClassMember::Init { params, body } => {
                if let Some(name_span) = decl_name_span(self.src, member.span.start as usize, "init") {
                    let mut signature = String::from("init(");
                    push_params(&mut signature, params);
                    signature.push(')');
                    self.push_def(Def {
                        name: Arc::from("init"),
                        span: name_span,
                        signature,
                        docs: A::empty_docs(),
                        scope: self.current(),
                        kind: DefKind::Method,
                        class_idx,
                    });
                }
                let scope = self.push_scope();
                self.collect_params(params, member.span, scope);
                self.collect_block(body);
                self.pop_scope();
            }
            A::ClassMember::OnReload { params, body } => {
                if let Some(name_span) = decl_name_span(self.src, member.span.start as usize, "onReload") {
                    let mut signature = String::from("onReload(");
                    push_params(&mut signature, params);
                    signature.push(')');
                    self.push_def(Def {
                        name: Arc::from("onReload"),
                        span: name_span,
                        signature,
                        docs: A::empty_docs(),
                        scope: self.current(),
                        kind: DefKind::Method,
                        class_idx,
                    });
                }
                let scope = self.push_scope();
                self.collect_params(params, member.span, scope);
                self.collect_block(body);
                self.pop_scope();
            }
            A::ClassMember::Deinit(body) => {
                if let Some(name_span) = decl_name_span(self.src, member.span.start as usize, "deinit") {
                    self.push_def(Def {
                        name: Arc::from("deinit"),
                        span: name_span,
                        signature: "deinit".to_string(),
                        docs: A::empty_docs(),
                        scope: self.current(),
                        kind: DefKind::Method,
                        class_idx,
                    });
                }
                self.collect_block(body);
            }
            A::ClassMember::Field(field) => {
                if let Some(name_span) = decl_name_span(self.src, member.span.start as usize, &field.name) {
                    let mut signature = format!("let {}", field.name);
                    if let Some(ty) = &field.ty {
                        signature.push_str(": ");
                        push_type(&mut signature, ty);
                    }
                    self.push_def(Def {
                        name: field.name.clone(),
                        span: name_span,
                        signature,
                        docs: field.docs.clone(),
                        scope: self.current(),
                        kind: DefKind::Field,
                        class_idx,
                    });
                }
                if let Some(value) = &field.value {
                    self.collect_expr(value);
                }
            }
        }
    }

    fn collect_module(&mut self, module: &A::Module) {
        for decl in module.decls.iter() {
            match &decl.node {
                A::Decl::Fn(func) => self.collect_fn(func, decl.span),
                A::Decl::Class { name, members, docs, .. } => {
                    self.add_type_def(name, "class", docs, decl.span);
                    let class_idx = self.classes.len();
                    self.classes.push(ClassInfo {
                        name: name.clone(),
                        docs: docs.clone(),
                    });
                    self.class_stack.push(class_idx);
                    for member in members {
                        self.collect_member(member, Some(class_idx));
                    }
                    self.class_stack.pop();
                }
                A::Decl::Struct { name, members, docs, .. } => {
                    self.add_type_def(name, "struct", docs, decl.span);
                    let class_idx = self.classes.len();
                    self.classes.push(ClassInfo {
                        name: name.clone(),
                        docs: docs.clone(),
                    });
                    self.class_stack.push(class_idx);
                    for member in members {
                        self.collect_member(member, Some(class_idx));
                    }
                    self.class_stack.pop();
                }
                A::Decl::Trait { name, members, docs, .. } => {
                    self.add_type_def(name, "trait", docs, decl.span);
                    for member in members {
                        self.collect_member(member, None);
                    }
                }
                A::Decl::Interface { name, members, docs, .. } => {
                    self.add_type_def(name, "interface", docs, decl.span);
                    for member in members {
                        self.collect_member(member, None);
                    }
                }
                A::Decl::Extension { members, .. } => {
                    for member in members {
                        self.collect_member(member, None);
                    }
                }
                A::Decl::Enum { name, docs, members, .. } => {
                    self.add_type_def(name, "enum", docs, decl.span);
                    let variant_names: Vec<&str> =
                        members.iter().map(|m| &*m.name).collect();
                    let spans = self.scan_names_in_order(
                        &variant_names,
                        decl.span.start as usize,
                        decl.span.end as usize,
                    );
                    for (member, span) in members.iter().zip(spans.iter()) {
                        let mut signature = String::from(&*member.name);
                        if !member.payload.is_empty() {
                            signature.push('(');
                            for (i, ty) in member.payload.iter().enumerate() {
                                if i > 0 {
                                    signature.push_str(", ");
                                }
                                push_type(&mut signature, ty);
                            }
                            signature.push(')');
                        }
                        self.push_def(Def {
                            name: member.name.clone(),
                            span: *span,
                            signature,
                            docs: member.docs.clone(),
                            scope: 0,
                            kind: DefKind::Field,
                            class_idx: None,
                        });
                    }
                }
                A::Decl::Const { name, ty, value, docs, .. } => {
                    self.collect_expr(value);
                    if let Some(span) = decl_name_span(self.src, decl.span.start as usize, name) {
                        let mut signature = format!("const {name}");
                        if let Some(ty) = ty {
                            signature.push_str(": ");
                            push_type(&mut signature, ty);
                        }
                        self.push_def(Def {
                            name: name.clone(),
                            span,
                            signature,
                            docs: docs.clone(),
                            scope: 0,
                            kind: DefKind::Const,
                            class_idx: None,
                        });
                    }
                }
                A::Decl::Record { .. }
                | A::Decl::Import(..)
                | A::Decl::ExportFrom(..)
                | A::Decl::ExportList(..)
                | A::Decl::ExportDefault(..) => {}
                A::Decl::Stmt(s) => {
                    self.collect_stmt(s);
                }
            }
        }
    }

    fn add_type_def(&mut self, name: &Arc<str>, kind: &str, docs: &Arc<str>, span: Span) {
        if let Some(name_span) = decl_name_span(self.src, span.start as usize, name) {
            self.push_def(Def {
                name: name.clone(),
                span: name_span,
                signature: format!("{kind} {name}"),
                docs: docs.clone(),
                scope: 0,
                kind: DefKind::Type,
                class_idx: None,
            });
        }
    }
}

fn split_params(src: &str, fn_span: Span) -> Vec<Span> {
    let bytes = src.as_bytes();
    let mut i = fn_span.start as usize;
    while i < bytes.len() && bytes[i] != b'(' {
        i += 1;
    }
    if i >= bytes.len() {
        return Vec::new();
    }
    i += 1;
    let mut spans = Vec::new();
    let mut depth = 0usize;
    let mut seg_start = i;
    let mut closed = false;
    while i < bytes.len() {
        match bytes[i] {
            b'(' | b'[' | b'{' => depth += 1,
            b')' if depth == 0 => {
                push_param(src, seg_start, i, &mut spans);
                closed = true;
                break;
            }
            b')' | b']' | b'}' => depth = depth.saturating_sub(1),
            b',' if depth == 0 => {
                push_param(src, seg_start, i, &mut spans);
                seg_start = i + 1;
            }
            _ => {}
        }
        i += 1;
    }
    if !closed {
        return Vec::new();
    }
    spans
}

fn push_param(src: &str, start: usize, end: usize, spans: &mut Vec<Span>) {
    let bytes = src.as_bytes();
    let mut i = start.min(bytes.len());
    let end = end.min(bytes.len());
    while i < end {
        if bytes[i].is_ascii_alphabetic() || bytes[i] == b'_' {
            let s = i;
            while i < end && is_word_char(bytes[i]) {
                i += 1;
            }
            if let Some(span) = Span::new(s as u32, i as u32) {
                spans.push(span);
            }
            return;
        }
        i += 1;
    }
}

fn skip_trivia_text(bytes: &[u8], i: &mut usize) -> bool {
    if *i >= bytes.len() {
        return false;
    }
    if bytes[*i] == b'"' {
        *i += 1;
        while *i < bytes.len() {
            if bytes[*i] == b'\\' {
                *i += 2;
            } else if bytes[*i] == b'"' {
                *i += 1;
                return true;
            } else {
                *i += 1;
            }
        }
        return true;
    }
    if bytes[*i] == b'/' && bytes.get(*i + 1) == Some(&b'/') {
        while *i < bytes.len() && bytes[*i] != b'\n' {
            *i += 1;
        }
        return true;
    }
    if bytes[*i] == b'/' && bytes.get(*i + 1) == Some(&b'*') {
        *i += 2;
        let mut depth = 1usize;
        while *i < bytes.len() && depth > 0 {
            if bytes[*i] == b'/' && bytes.get(*i + 1) == Some(&b'*') {
                depth += 1;
                *i += 2;
            } else if bytes[*i] == b'*' && bytes.get(*i + 1) == Some(&b'/') {
                depth -= 1;
                *i += 2;
            } else {
                *i += 1;
            }
        }
        return true;
    }
    false
}

pub(crate) fn next_ident_ref(src: &str, from: usize) -> Option<(&str, Span)> {
    let bytes = src.as_bytes();
    let mut i = from.min(bytes.len());
    while i < bytes.len() {
        if skip_trivia_text(bytes, &mut i) {
            continue;
        }
        if bytes[i].is_ascii_alphabetic() || bytes[i] == b'_' {
            let s = i;
            while i < bytes.len() && is_word_char(bytes[i]) {
                i += 1;
            }
            let span = Span::new(s as u32, i as u32)?;
            return Some((&src[s..i], span));
        }
        i += 1;
    }
    None
}

pub(crate) fn next_ident(src: &str, from: usize) -> Option<(String, Span)> {
    next_ident_ref(src, from).map(|(word, span)| (word.to_string(), span))
}

fn word_at<'s>(src: &'s str, offset: usize) -> Option<(&'s str, Span)> {
    let bytes = src.as_bytes();
    if offset >= bytes.len() || !is_word_char(bytes[offset]) {
        return None;
    }
    let mut s = offset;
    while s > 0 && is_word_char(bytes[s - 1]) {
        s -= 1;
    }
    let mut e = offset;
    while e < bytes.len() && is_word_char(bytes[e]) {
        e += 1;
    }
    Span::new(s as u32, e as u32).map(|span| (&src[s..e], span))
}

pub struct NavIndex {
    src: Arc<str>,
    defs: Vec<Def>,
    uses: Vec<Use>,
    member_uses: Vec<MemberUse>,
    this_uses: Vec<ThisUse>,
    classes: Vec<ClassInfo>,
    parents: Vec<Option<usize>>,
    def_order: Vec<usize>,
    seg_max_end: Vec<u32>,
    seg_base: usize,
    vis_order: Vec<usize>,
    member_order: Vec<usize>,
    uses_sorted: bool,
    member_uses_sorted: bool,
    this_uses_sorted: bool,
}

fn spans_sorted_disjoint(spans: impl Iterator<Item = Span>) -> bool {
    let mut prev: Option<Span> = None;
    for span in spans {
        if let Some(p) = prev
            && p.end > span.start
        {
            return false;
        }
        prev = Some(span);
    }
    true
}

fn containing_idx<T>(items: &[T], sorted: bool, offset: u32, span_of: impl Fn(&T) -> Span) -> Option<usize> {
    if sorted {
        let idx = items.partition_point(|it| span_of(it).start <= offset);
        if idx == 0 {
            return None;
        }
        let ix = idx - 1;
        let span = span_of(&items[ix]);
        (span.start <= offset && offset < span.end).then_some(ix)
    } else {
        items.iter().position(|it| {
            let span = span_of(it);
            span.start <= offset && offset < span.end
        })
    }
}

impl NavIndex {
    pub fn new(module: &A::Module, src: &str) -> NavIndex {
        Self::new_with_src_arc(module, Arc::from(src))
    }

    pub fn new_with_src_arc(module: &A::Module, src: Arc<str>) -> NavIndex {
        let mut collector = Collector {
            src: &src,
            defs: Vec::new(),
            def_spans: HashSet::new(),
            def_containers: Vec::new(),
            uses: Vec::new(),
            member_uses: Vec::new(),
            this_uses: Vec::new(),
            classes: Vec::new(),
            class_stack: Vec::new(),
            parents: vec![None],
            stack: vec![0],
            cursor: 0,
        };
        collector.collect_module(module);
        let mut def_order: Vec<usize> = (0..collector.defs.len()).collect();
        def_order.sort_by_key(|&ix| {
            let span = collector.defs[ix].span;
            (span.start, span.end, ix)
        });
        let seg_base = def_order.len().next_power_of_two().max(1);
        let mut seg_max_end = vec![0u32; seg_base * 2];
        for (pos, &ix) in def_order.iter().enumerate() {
            seg_max_end[seg_base + pos] = collector.defs[ix].span.end;
        }
        for node in (1..seg_base).rev() {
            seg_max_end[node] = seg_max_end[node * 2].max(seg_max_end[node * 2 + 1]);
        }
        let uses_sorted = spans_sorted_disjoint(collector.uses.iter().map(|u| u.span));
        let member_uses_sorted = spans_sorted_disjoint(collector.member_uses.iter().map(|u| u.span));
        let this_uses_sorted = spans_sorted_disjoint(collector.this_uses.iter().map(|u| u.span));
        let mut vis_order: Vec<usize> = collector
            .defs
            .iter()
            .enumerate()
            .filter(|(_, d)| !matches!(d.kind, DefKind::Field | DefKind::Method))
            .map(|(ix, _)| ix)
            .collect();
        vis_order.sort_by(|&a, &b| {
            let da = &collector.defs[a];
            let db = &collector.defs[b];
            (da.scope, &*da.name, a).cmp(&(db.scope, &*db.name, b))
        });
        let mut member_order: Vec<usize> = collector
            .defs
            .iter()
            .enumerate()
            .filter(|(_, d)| {
                matches!(d.kind, DefKind::Field | DefKind::Method) && d.class_idx.is_some()
            })
            .map(|(ix, _)| ix)
            .collect();
        member_order.sort_by(|&a, &b| {
            let da = &collector.defs[a];
            let db = &collector.defs[b];
            (&*da.name, da.class_idx.unwrap_or(usize::MAX), a)
                .cmp(&(&*db.name, db.class_idx.unwrap_or(usize::MAX), b))
        });
        let Collector {
            defs,
            uses,
            member_uses,
            this_uses,
            classes,
            parents,
            ..
        } = collector;
        NavIndex {
            src,
            defs,
            uses,
            member_uses,
            this_uses,
            classes,
            parents,
            def_order,
            seg_max_end,
            seg_base,
            vis_order,
            member_order,
            uses_sorted,
            member_uses_sorted,
            this_uses_sorted,
        }
    }

    fn def_at(&self, offset: u32) -> Option<&Def> {
        fn visit(
            index: &NavIndex,
            node: usize,
            lo: usize,
            hi: usize,
            upper: usize,
            offset: u32,
            best: &mut Option<usize>,
        ) {
            if lo >= upper || index.seg_max_end[node] <= offset {
                return;
            }
            if hi - lo == 1 {
                if lo < index.def_order.len() {
                    let ix = index.def_order[lo];
                    let def = &index.defs[ix];
                    if def.span.start <= offset && offset < def.span.end {
                        let replace = match *best {
                            None => true,
                            Some(cur) => {
                                let cur_def = &index.defs[cur];
                                let len = def.span.end - def.span.start;
                                let cur_len = cur_def.span.end - cur_def.span.start;
                                len < cur_len
                                    || (len == cur_len && def.scope > cur_def.scope)
                                    || (len == cur_len
                                        && def.scope == cur_def.scope
                                        && ix < cur)
                            }
                        };
                        if replace {
                            *best = Some(ix);
                        }
                    }
                }
                return;
            }
            let mid = (lo + hi) / 2;
            visit(index, node * 2, lo, mid, upper, offset, best);
            visit(index, node * 2 + 1, mid, hi, upper, offset, best);
        }
        let upper = self
            .def_order
            .partition_point(|&ix| self.defs[ix].span.start <= offset);
        let mut best = None;
        visit(self, 1, 0, self.seg_base, upper, offset, &mut best);
        best.map(|ix| &self.defs[ix])
    }

    fn vis_range(&self, scope: usize, name: &str) -> (usize, usize) {
        let lo = self.vis_order.partition_point(|&ix| {
            let d = &self.defs[ix];
            d.scope < scope || (d.scope == scope && &*d.name < name)
        });
        let hi = self.vis_order.partition_point(|&ix| {
            let d = &self.defs[ix];
            d.scope < scope || (d.scope == scope && &*d.name <= name)
        });
        (lo, hi)
    }

    fn member_name_range(&self, name: &str) -> (usize, usize) {
        let lo = self
            .member_order
            .partition_point(|&ix| &*self.defs[ix].name < name);
        let hi = self
            .member_order
            .partition_point(|&ix| &*self.defs[ix].name <= name);
        (lo, hi)
    }

    fn member_class_range(&self, name: &str, class: usize) -> (usize, usize) {
        let lo = self.member_order.partition_point(|&ix| {
            let d = &self.defs[ix];
            &*d.name < name || (&*d.name == name && d.class_idx.unwrap_or(usize::MAX) < class)
        });
        let hi = self.member_order.partition_point(|&ix| {
            let d = &self.defs[ix];
            &*d.name < name || (&*d.name == name && d.class_idx.unwrap_or(usize::MAX) <= class)
        });
        (lo, hi)
    }

    fn visible(&self, name: &str, scope: usize) -> Option<&Def> {
        let mut scope = Some(scope);
        while let Some(id) = scope {
            let (lo, hi) = self.vis_range(id, name);
            if lo < hi {
                return Some(&self.defs[self.vis_order[hi - 1]]);
            }
            scope = self.parents.get(id).copied().flatten();
        }
        None
    }

    fn find_member(&self, field: &str, class_ctx: Option<usize>) -> Option<&Def> {
        match class_ctx {
            Some(class) => {
                let (lo, hi) = self.member_class_range(field, class);
                (lo < hi).then(|| &self.defs[self.member_order[hi - 1]])
            }
            None => {
                let (lo, hi) = self.member_name_range(field);
                (hi - lo == 1).then(|| &self.defs[self.member_order[lo]])
            }
        }
    }

    pub fn find_symbol_at(&self, offset: usize) -> Option<SymbolTarget> {
        let offset = offset as u32;
        if let Some(def) = self.def_at(offset) {
            return Some(SymbolTarget {
                span: def.span,
                signature: def.signature.clone(),
                docs: def.docs.clone(),
            });
        }
        if let Some(ix) = containing_idx(&self.uses, self.uses_sorted, offset, |u| u.span) {
            let use_node = &self.uses[ix];
            if let Some(def) = self.visible(&*use_node.name, use_node.scope) {
                return Some(SymbolTarget {
                    span: def.span,
                    signature: def.signature.clone(),
                    docs: def.docs.clone(),
                });
            }
        }
        if let Some(ix) = containing_idx(&self.member_uses, self.member_uses_sorted, offset, |u| u.span)
            && let Some(def) = self.find_member(&*self.member_uses[ix].field, self.member_uses[ix].class_ctx)
        {
            return Some(SymbolTarget {
                span: def.span,
                signature: def.signature.clone(),
                docs: def.docs.clone(),
            });
        }
        if let Some(ix) = containing_idx(&self.this_uses, self.this_uses_sorted, offset, |u| u.span) {
            let tu = &self.this_uses[ix];
            if let Some(ci) = tu.class_ctx
                && let Some(info) = self.classes.get(ci)
            {
                let (lo, hi) = self.vis_range(0, &info.name);
                let target = self.vis_order[lo..hi]
                    .iter()
                    .rev()
                    .find_map(|&dx| {
                        let d = &self.defs[dx];
                        (d.kind == DefKind::Type).then_some(d)
                    });
                let (span, signature, docs) = match target {
                    Some(def) => (def.span, def.signature.clone(), def.docs.clone()),
                    None => (
                        Span { start: tu.span.start, end: tu.span.end },
                        format!("class {}", info.name),
                        info.docs.clone(),
                    ),
                };
                return Some(SymbolTarget {
                    span,
                    signature,
                    docs,
                });
            }
        }
        let (word, _) = word_at(&self.src, offset as usize)?;
        self.visible(word, 0)
            .map(|def| SymbolTarget {
                span: def.span,
                signature: def.signature.clone(),
                docs: def.docs.clone(),
            })
    }
}

pub fn find_symbol_at(module: &A::Module, src: &str, offset: usize) -> Option<SymbolTarget> {
    NavIndex::new(module, src).find_symbol_at(offset)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn later_def_in_same_scope_wins_for_use() {
        let src = "fn demo(): String {\n    let x: Int = 1;\n    let x: String = \"a\";\n    return x;\n}\n";
        let off = src.rfind("return x").unwrap() + "return ".len();
        let module = crate::parser::Parser::parse_module(src).unwrap();
        let index = NavIndex::new(&module, src);
        let hit = index.find_symbol_at(off).expect("use resolves");
        assert_eq!(hit.signature, "let x: String");
    }

    fn target_at_offset(src: &str, offset: usize) -> Option<SymbolTarget> {
        let module = crate::parser::Parser::parse_module(src).unwrap();
        let index = NavIndex::new(&module, src);
        index.find_symbol_at(offset)
    }

    #[test]
    fn member_use_resolves_only_when_unique_outside_class() {
        let unique = "class Only {\n    let v: Int;\n}\nfn demo(o: Only): Int { return o.v; }\n";
        let off = unique.rfind("o.v").unwrap() + 2;
        let hit = target_at_offset(unique, off).expect("unique member resolves");
        assert_eq!(hit.signature, "let v: Int");
        let ambiguous = "class A {\n    let v: Int;\n}\nclass B {\n    let v: String;\n}\nfn demo(a: A): Int { return a.v; }\n";
        let off = ambiguous.rfind("a.v").unwrap() + 2;
        assert!(target_at_offset(ambiguous, off).is_none());
    }

    #[test]
    fn this_member_resolves_within_own_class() {
        let src = "class A {\n    let v: Int;\n    fn get(): Int { return this.v; }\n}\nclass B {\n    let v: String;\n}\n";
        let off = src.rfind("this.v").unwrap() + 5;
        let hit = target_at_offset(src, off).expect("this member resolves");
        assert_eq!(hit.signature, "let v: Int");
    }

    #[test]
    fn type_name_in_param_annotation_resolves_via_word() {
        let src = "class Widget {\n    let size: Int;\n}\nfn demo(w: Widget): Int { return w.size; }\n";
        let off = src.rfind("Widget").unwrap();
        let module = crate::parser::Parser::parse_module(src).unwrap();
        let index = NavIndex::new(&module, src);
        let hit = index.find_symbol_at(off).expect("type name resolves");
        assert_eq!(hit.signature, "class Widget");
    }

    #[test]
    fn fn_name_use_inside_body_still_resolves() {
        let src = "fn fact(n: Int): Int { return fact(n); }\n";
        let module = crate::parser::Parser::parse_module(src).unwrap();
        let index = NavIndex::new(&module, src);
        let off = src.rfind("fact(n)").unwrap();
        let hit = index.find_symbol_at(off).expect("recursive call resolves");
        assert!(hit.signature.starts_with("fn fact("), "{}", hit.signature);
    }
}
