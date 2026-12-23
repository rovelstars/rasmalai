use crate::ast::*;
use diagnostics::{decl_file, tag_new, Code, DeclFiles, Diagnostic, Span};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

const Z: Span = Span { start: 0, end: 0 };

fn ty_int() -> Type {
    Type { path: vec!["std.prelude.Int".into()], args: Vec::new(), nullable: false, fn_sig: None, tuple: Vec::new(), union: Vec::new() }
}


fn ex(e: Expr) -> Spanned<Expr> {
    sp(e, Z)
}

fn mk_stmt(s: Stmt) -> Spanned<Stmt> {
    sp(s, Z)
}

fn ident(name: &str) -> Spanned<Expr> {
    ex(Expr::Ident(name.into()))
}

fn int_lit(v: i64) -> Spanned<Expr> {
    ex(Expr::Int(v))
}

fn call(callee: Spanned<Expr>, args: Vec<Spanned<Expr>>) -> Spanned<Expr> {
    ex(Expr::Call {
        callee: Box::new(callee),
        type_args: Vec::new(),
        args: args.into_iter().map(|v| CallArg { name: None, value: v }).collect(),
        trailing: None,
    })
}


fn expr_has_await(e: &Expr) -> bool {
    match e {
        Expr::Await(_) => true,
        Expr::Markup(m) => {
            m.attrs.iter().any(|a| a.value.as_ref().is_some_and(|v| expr_has_await(&v.node)))
                || m.children.iter().any(|c| match c {
                    MarkupChild::Text { .. } => false,
                    MarkupChild::Expr(x) => expr_has_await(&x.node),
                    MarkupChild::Element(x) => expr_has_await(&x.node),
                })
        }
        Expr::Binary { lhs, rhs, .. } => expr_has_await(&lhs.node) || expr_has_await(&rhs.node),
        Expr::Is { base, .. } => expr_has_await(&base.node),
        Expr::Unary { rhs, .. } => expr_has_await(&rhs.node),
        Expr::Postfix { expr, .. } => expr_has_await(&expr.node),
        Expr::Ternary { cond, then, otherwise } => {
            expr_has_await(&cond.node) || expr_has_await(&then.node) || expr_has_await(&otherwise.node)
        }        Expr::Coalesce { lhs, rhs } => {
            expr_has_await(&lhs.node) || expr_has_await(&rhs.node)
        }
        Expr::OptChain { base, .. } => expr_has_await(&base.node),
        Expr::OptCall { base, args, .. } => {
            expr_has_await(&base.node) || args.iter().any(|a| expr_has_await(&a.value.node))
        }
        Expr::Range { lo, hi, .. } => expr_has_await(&lo.node) || expr_has_await(&hi.node),
        Expr::Call { callee, args, trailing, .. } => {
            expr_has_await(&callee.node)
                || args.iter().any(|a| expr_has_await(&a.value.node))
                || trailing.as_ref().map(block_has_await).unwrap_or(false)
        }
        Expr::Index { base, index } => expr_has_await(&base.node) || expr_has_await(&index.node),
        Expr::Member { base, .. } => expr_has_await(&base.node),
        Expr::Interp(parts) => parts.iter().any(|p| match p {
            InterpPart::Expr(x) => expr_has_await(&x.node),
            _ => false,
        }),
        Expr::Bytes(_) => false,
        Expr::Array(items) => items.iter().any(|i| expr_has_await(&i.expr.node)),
        Expr::Record(fields) => fields.iter().any(|e| expr_has_await(&e.value().node)),
        Expr::MapLiteral(entries) => entries.iter().any(|e| expr_has_await(&e.value().node)),
        Expr::Macro { args, .. } => args.iter().any(|a| expr_has_await(&a.node)),
        Expr::Closure { is_async: true, .. } => false,
        Expr::Closure { body, .. } => match body {
            FnBody::Block(b) => block_has_await(b),
            FnBody::Expr(x) => expr_has_await(&x.node),
        },
        Expr::UnsafeBlock(b) => block_has_await(b),
        _ => false,
    }
}

fn block_has_await(b: &Block) -> bool {
    b.stmts.iter().any(|s| stmt_has_await(&s.node))
}

fn stmt_has_await(s: &Stmt) -> bool {
    match s {
        Stmt::Var { value, .. } => expr_has_await(&value.node),
        Stmt::Assign { target, value, .. } => {
            expr_has_await(&target.node) || expr_has_await(&value.node)
        }
        Stmt::Expr(e) | Stmt::Assert(e) | Stmt::Return(Some(e)) | Stmt::Throw(Some(e)) => {
            expr_has_await(&e.node)
        }
        Stmt::If { cond, then, otherwise } => {
            let c = match cond {
                IfCond::Expr(e) => expr_has_await(&e.node),
                IfCond::Let { value, .. } => expr_has_await(&value.node),
            };
            c || block_has_await(then)
                || otherwise.as_ref().map(else_has_await).unwrap_or(false)
        }
        Stmt::While { cond, body } | Stmt::DoWhile { cond, body } => {
            expr_has_await(&cond.node) || block_has_await(body)
        }
        Stmt::For { iter, body, .. } => expr_has_await(&iter.node) || block_has_await(body),
        Stmt::Switch { scrutinee, cases, default } => {
            expr_has_await(&scrutinee.node)
                || cases.iter().any(|c| {
                    c.guard.as_ref().map(|g| expr_has_await(&g.node)).unwrap_or(false)
                        || c.body.iter().any(|x| stmt_has_await(&x.node))
                })
                || default.as_ref().map(|d| d.iter().any(|x| stmt_has_await(&x.node))).unwrap_or(false)
        }
        Stmt::Defer(b) | Stmt::UnsafeBlock(b) | Stmt::ArenaBlock { body: b, .. } => block_has_await(b),
        Stmt::Guard { value, otherwise, .. } => {
            expr_has_await(&value.node) || block_has_await(otherwise)
        }
        Stmt::Try { body, catch, finally } => {
            block_has_await(body)
                || catch.as_ref().map(|(_, b)| block_has_await(b)).unwrap_or(false)
                || finally.as_ref().map(block_has_await).unwrap_or(false)
        }
        _ => false,
    }
}

fn else_has_await(e: &Else) -> bool {
    match e {
        Else::Block(b) => block_has_await(b),
        Else::If(s) => stmt_has_await(&s.node),
    }
}

fn await_position_error(span: Span) -> Diagnostic {
    Diagnostic::new(
        Code::E108,
        "await is only supported in `let`, expression, `return`, or `throw` position; loop and branch bodies may suspend, but conditions, assignment targets, assertions, and destructuring cannot",
    )
    .with_span(span)
}

fn check_await_positions_block(body: &Block, diags: &mut Vec<Diagnostic>) -> bool {
    check_await_positions_vec(&body.stmts, diags)
}

fn check_await_positions_vec(stmts: &[Spanned<Stmt>], diags: &mut Vec<Diagnostic>) -> bool {
    for s in stmts {
        if !check_await_positions_stmt(s, diags) {
            return false;
        }
    }
    true
}

fn check_await_positions_stmt(s: &Spanned<Stmt>, diags: &mut Vec<Diagnostic>) -> bool {
    match &s.node {
        Stmt::Var { .. } | Stmt::Expr(_) | Stmt::Return(_) | Stmt::Throw(_) => true,
        Stmt::Assign { target, .. } => {
            if expr_has_await(&target.node) {
                diags.push(await_position_error(s.span));
                return false;
            }
            true
        }
        Stmt::If { cond, then, otherwise } => {
            let cond_ok = match cond {
                IfCond::Expr(e) => !expr_has_await(&e.node),
                IfCond::Let { value, .. } => !expr_has_await(&value.node),
            };
            if !cond_ok {
                diags.push(await_position_error(s.span));
                return false;
            }
            check_await_positions_block(then, diags)
                && match otherwise {
                    None => true,
                    Some(Else::Block(b)) => check_await_positions_block(b, diags),
                    Some(Else::If(inner)) => check_await_positions_stmt(inner, diags),
                }
        }
        Stmt::While { cond, body } | Stmt::DoWhile { body, cond } => {
            if expr_has_await(&cond.node) {
                diags.push(await_position_error(s.span));
                return false;
            }
            check_await_positions_block(body, diags)
        }
        Stmt::For { iter, body, .. } => {
            if expr_has_await(&iter.node) {
                diags.push(await_position_error(s.span));
                return false;
            }
            check_await_positions_block(body, diags)
        }
        Stmt::Switch { scrutinee, cases, default } => {
            if expr_has_await(&scrutinee.node) {
                diags.push(await_position_error(s.span));
                return false;
            }
            for c in cases {
                if let Some(g) = &c.guard {
                    if expr_has_await(&g.node) {
                        diags.push(await_position_error(g.span));
                        return false;
                    }
                }
                if !check_await_positions_vec(&c.body, diags) {
                    return false;
                }
            }
            if let Some(d) = default {
                if !check_await_positions_vec(d, diags) {
                    return false;
                }
            }
            true
        }
        Stmt::Try { body, catch, finally } => {
            check_await_positions_block(body, diags)
                && catch.as_ref().map(|(_, b)| check_await_positions_block(b, diags)).unwrap_or(true)
                && finally.as_ref().map(|b| check_await_positions_block(b, diags)).unwrap_or(true)
        }
        Stmt::Defer(b) | Stmt::UnsafeBlock(b) | Stmt::ArenaBlock { body: b, .. } => check_await_positions_block(b, diags),
        Stmt::Guard { value, otherwise, .. } => {
            if expr_has_await(&value.node) {
                diags.push(await_position_error(s.span));
                return false;
            }
            check_await_positions_block(otherwise, diags)
        }
        _ => {
            if stmt_has_await(&s.node) {
                diags.push(await_position_error(s.span));
                return false;
            }
            true
        }
    }
}

fn direct_awaits(e: &Expr, out: &mut Vec<Spanned<Expr>>) {
    match e {
        Expr::Await(inner) => out.push((**inner).clone()),
        Expr::Markup(m) => {
            for attr in &m.attrs {
                if let Some(v) = &attr.value {
                    direct_awaits(&v.node, out);
                }
            }
            for child in &m.children {
                match child {
                    MarkupChild::Expr(x) | MarkupChild::Element(x) => direct_awaits(&x.node, out),
                    MarkupChild::Text { .. } => {}
                }
            }
        }
        Expr::Binary { lhs, rhs, .. } => {
            direct_awaits(&lhs.node, out);
            direct_awaits(&rhs.node, out);
        }
        Expr::Is { base, .. } => direct_awaits(&base.node, out),
        Expr::Unary { rhs, .. } => direct_awaits(&rhs.node, out),
        Expr::Postfix { expr, .. } => direct_awaits(&expr.node, out),
        Expr::Ternary { cond, then, otherwise } => {
            direct_awaits(&cond.node, out);
            direct_awaits(&then.node, out);
            direct_awaits(&otherwise.node, out);
        }        Expr::Coalesce { lhs, rhs } => {
            direct_awaits(&lhs.node, out);
            direct_awaits(&rhs.node, out);
        }
        Expr::OptChain { base, .. } => direct_awaits(&base.node, out),
        Expr::OptCall { base, args, .. } => {
            direct_awaits(&base.node, out);
            for a in args {
                direct_awaits(&a.value.node, out);
            }
        }
        Expr::Range { lo, hi, .. } => {
            direct_awaits(&lo.node, out);
            direct_awaits(&hi.node, out);
        }
        Expr::Call { callee, args, .. } => {
            direct_awaits(&callee.node, out);
            for a in args {
                direct_awaits(&a.value.node, out);
            }
        }
        Expr::Index { base, index } => {
            direct_awaits(&base.node, out);
            direct_awaits(&index.node, out);
        }
        Expr::Member { base, .. } => direct_awaits(&base.node, out),
        Expr::Bytes(_) => {}
        Expr::Array(items) => {
            for i in items {
                direct_awaits(&i.expr.node, out);
            }
        }
        Expr::Record(fields) => {
            for e in fields {
                direct_awaits(&e.value().node, out);
            }
        }
        Expr::MapLiteral(entries) => {
            for e in entries {
                direct_awaits(&e.value().node, out);
            }
        }
        Expr::Macro { args, .. } => {
            for a in args {
                direct_awaits(&a.node, out);
            }
        }
        Expr::Interp(parts) => {
            for p in parts {
                if let InterpPart::Expr(x) = p {
                    direct_awaits(&x.node, out);
                }
            }
        }
        _ => {}
    }
}

fn subst_direct_awaits(e: Spanned<Expr>, tmps: &mut Vec<String>) -> Spanned<Expr> {
    let span = e.span;
    match e.node {
        Expr::Await(_) => {
            let t = format!("__aw{}", tmps.len());
            tmps.push(t.clone());
            sp(Expr::Ident(t.into()), span)
        }
        Expr::Markup(mut m) => {
            for attr in m.attrs.iter_mut() {
                if let Some(v) = &mut attr.value {
                    let span = v.span;
                    let v2 = subst_direct_awaits(std::mem::replace(v, sp(Expr::Null, span)), tmps);
                    *v = v2;
                }
            }
            for child in m.children.iter_mut() {
                match child {
                    MarkupChild::Expr(x) | MarkupChild::Element(x) => {
                        let span = x.span;
                        let x2 = subst_direct_awaits(std::mem::replace(x, sp(Expr::Null, span)), tmps);
                        *x = x2;
                    }
                    MarkupChild::Text { .. } => {}
                }
            }
            sp(Expr::Markup(m), span)
        }
        Expr::Binary { op, lhs, rhs } => {
            let lhs = subst_direct_awaits(*lhs, tmps);
            let rhs = subst_direct_awaits(*rhs, tmps);
            sp(Expr::Binary { op, lhs: Box::new(lhs), rhs: Box::new(rhs) }, span)
        }
        Expr::Is { base, target } => {
            let base = subst_direct_awaits(*base, tmps);
            sp(Expr::Is { base: Box::new(base), target }, span)
        }
        Expr::Unary { op, rhs } => {
            let rhs = subst_direct_awaits(*rhs, tmps);
            sp(Expr::Unary { op, rhs: Box::new(rhs) }, span)
        }
        Expr::Postfix { op, expr } => {
            let expr = subst_direct_awaits(*expr, tmps);
            sp(Expr::Postfix { op, expr: Box::new(expr) }, span)
        }
        Expr::Ternary { cond, then, otherwise } => {
            let cond = subst_direct_awaits(*cond, tmps);
            let then = subst_direct_awaits(*then, tmps);
            let otherwise = subst_direct_awaits(*otherwise, tmps);
            sp(
                Expr::Ternary {
                    cond: Box::new(cond),
                    then: Box::new(then),
                    otherwise: Box::new(otherwise),
                },
                span,
            )
        }        Expr::Coalesce { lhs, rhs } => {
            let lhs = subst_direct_awaits(*lhs, tmps);
            let rhs = subst_direct_awaits(*rhs, tmps);
            sp(
                Expr::Coalesce {
                    lhs: Box::new(lhs),
                    rhs: Box::new(rhs),
                },
                span,
            )
        }
        Expr::OptChain { base, field } => {
            let base = subst_direct_awaits(*base, tmps);
            sp(Expr::OptChain { base: Box::new(base), field }, span)
        }
        Expr::OptCall { base, field, args } => {
            let base = subst_direct_awaits(*base, tmps);
            let args = args
                .into_iter()
                .map(|mut a| {
                    a.value = subst_direct_awaits(a.value, tmps);
                    a
                })
                .collect();
            sp(
                Expr::OptCall {
                    base: Box::new(base),
                    field,
                    args,
                },
                span,
            )
        }
        Expr::Range { lo, hi, inclusive } => {
            let lo = subst_direct_awaits(*lo, tmps);
            let hi = subst_direct_awaits(*hi, tmps);
            sp(Expr::Range { lo: Box::new(lo), hi: Box::new(hi), inclusive }, span)
        }
        Expr::Call { callee, type_args, args, trailing } => {
            let callee = subst_direct_awaits(*callee, tmps);
            let mut nargs = Vec::with_capacity(args.len());
            for a in args {
                nargs.push(CallArg { name: a.name, value: subst_direct_awaits(a.value, tmps) });
            }
            sp(Expr::Call { callee: Box::new(callee), type_args, args: nargs, trailing }, span)
        }
        Expr::Index { base, index } => {
            let base = subst_direct_awaits(*base, tmps);
            let index = subst_direct_awaits(*index, tmps);
            sp(Expr::Index { base: Box::new(base), index: Box::new(index) }, span)
        }
        Expr::Member { base, field } => {
            let base = subst_direct_awaits(*base, tmps);
            sp(Expr::Member { base: Box::new(base), field }, span)
        }
        Expr::Bytes(b) => sp(Expr::Bytes(b), span),
        Expr::Array(items) => {
            sp(
                Expr::Array(
                    items
                        .into_iter()
                        .map(|mut i| {
                            i.expr = subst_direct_awaits(i.expr, tmps);
                            i
                        })
                        .collect(),
                ),
                span,
            )
        }
        Expr::Record(fields) => {
            sp(
                Expr::Record(
                    fields.into_iter().map(|e| e.map_value(|v| subst_direct_awaits(v, tmps))).collect(),
                ),
                span,
            )
        }
        Expr::MapLiteral(entries) => {
            sp(
                Expr::MapLiteral(
                    entries.into_iter().map(|e| e.map_value(|v| subst_direct_awaits(v, tmps))).collect(),
                ),
                span,
            )
        }
        Expr::Macro { name, args, bracket } => {
            sp(
                Expr::Macro {
                    name,
                    args: args.into_iter().map(|a| subst_direct_awaits(a, tmps)).collect(),
                    bracket,
                },
                span,
            )
        }
        Expr::Interp(parts) => {
            sp(
                Expr::Interp(
                    parts
                        .into_iter()
                        .map(|p| match p {
                            InterpPart::Text(t) => InterpPart::Text(t),
                            InterpPart::Expr(x) => InterpPart::Expr(subst_direct_awaits(x, tmps)),
                        })
                        .collect(),
                ),
                span,
            )
        }
        other => sp(other, span),
    }
}

struct NameAllocator {
    next: usize,
}

impl NameAllocator {
    fn new() -> Self {
        Self { next: 0 }
    }

    fn fresh(&mut self, kind: &str) -> String {
        let name = format!("__rnx_async_{}_{}", kind, self.next);
        self.next += 1;
        name
    }
}

pub fn expand_async(module: &mut Module, diags: &mut Vec<Diagnostic>) {
    let needs_promise = module
        .decls
        .iter()
        .any(|d| matches!(&d.node, Decl::Fn(f) if f.is_async));
    if needs_promise
        && let Some((spec, _)) = crate::modules::selected_prelude()
        && !crate::prelude::provides("Promise")
    {
        diags.push(
            Diagnostic::new(
                Code::E108,
                format!(
                    "prelude package `{spec}` does not provide `Promise`; async lowering needs it"
                ),
            )
            .with_hint("declare `Promise` in the selected prelude or choose a prelude that provides it"),
        );
        return;
    }
    lift_async_closures(module);
    let mut any_async = false;
    let globals = module_names(module);
    let mut fn_sigs: FnSignatures = module
        .decls
        .iter()
        .filter_map(|d| match &d.node {
            Decl::Fn(f) => Some((
                f.name.clone(),
                (f.ret.clone().unwrap_or_else(ty_int), f.is_async),
            )),
            _ => None,
        })
        .collect();
    for decl in module.decls.iter() {
        if let Decl::Class { name, members, .. } = &decl.node {
            for member in members {
                if let crate::ast::ClassMember::Method(f) = &member.node {
                    let short = name.rsplit('.').next().unwrap_or(name);
                    let qualified = format!("{short}.{}", f.name);
                    fn_sigs.entry(Arc::from(qualified)).or_insert((
                        f.ret.clone().unwrap_or_else(ty_int),
                        f.is_async,
                    ));
                }
            }
        }
    }
    let mut alloc = NameAllocator::new();
    let mut i = 0;
    while i < module.decls.len() {
        let (out_name, is_entry) = match &module.decls[i].node {
            Decl::Fn(f) if f.is_async => {
                let is_entry = &*f.name == "Main" || &*f.name == "main";
                (is_entry.then(|| format!("__{}_async", f.name)), is_entry)
            }
            _ => {
                i += 1;
                continue;
            }
        };
        any_async = true;
        i = expand_promise_fn(
            module,
            i,
            out_name.as_deref(),
            !is_entry,
            diags,
            &mut alloc,
            &globals,
            &fn_sigs,
        );
    }
    for entry in ["Main", "main"] {
        expand_entry_driver(module, entry);
    }
    if any_async {
        crate::runtime::ensure_import(module, "__rnx_any_box");
        crate::runtime::ensure_import(module, "__rnx_any_unbox");
        crate::runtime::ensure_import(module, "__rnx_sched_drain");
        crate::runtime::ensure_import(module, "__rnx_sched_wait_activity");
    }
}

const LIFT_BUILTINS: &[&str] = &[
    "assert",
    "typeOf",
    "IO",
    "Thread",
    "ThreadPool",
    "Pointer",
    "Address",
];

fn ty_promise(inner: Type) -> Type {
    Type { path: vec![promise_path().into()], args: vec![inner], nullable: false, fn_sig: None, tuple: Vec::new(), union: Vec::new() }
}

fn ty_array(inner: Type) -> Type {
    Type {
        path: vec!["Array".into()],
        args: vec![inner],
        nullable: false,
        fn_sig: None,
        tuple: Vec::new(),
        union: Vec::new(),    }
}

pub(crate) fn promise_path() -> String {
    if crate::modules::selected_prelude().is_some() {
        crate::prelude::canonical_path("Promise")
            .unwrap_or_else(|| "std.prelude.Promise".to_string())
    } else {
        "std.prelude.Promise".to_string()
    }
}

// An async fn may spell its return type either bare (`T`) or already wrapped
// (`Promise<T>`), including the synthesized `async fn Main(): Promise<Int>`.
// Both describe the same single promise; wrapping the wrapped form again would
// declare `Promise<Promise<T>>` and make `await` yield an extra `Promise`.
fn resolved_async_ret(t: &Type) -> Type {
    let is_promise = t.fn_sig.is_none()
        && t.tuple.is_empty()
        && t.args.len() == 1
        && t.path.last().is_some_and(|s| s.rsplit('.').next() == Some("Promise"));
    if is_promise { t.args[0].clone() } else { t.clone() }
}

fn is_void_ret(ret: &Option<Type>) -> bool {
    match ret {
        Some(t) => {
            t.fn_sig.is_none()
                && t.tuple.is_empty()
                && t.args.is_empty()
                && t.path.last().map(|s| &**s == "Void").unwrap_or(false)
        }
        None => false,
    }
}

fn box_tag_for_promise(ret: &Type) -> Option<i64> {
    let inner = ret.args.first()?;
    let short = inner.path.last().map(|s| s.rsplit('.').next().unwrap_or(&**s))?;
    match short {
        "Int" | "Int64" | "Int32" | "Int16" | "Int8" | "UInt" | "UInt64" | "UInt32" | "UInt16" | "UInt8" | "Byte" | "Short" => Some(0),
        "Bool" => Some(1),
        "Float" | "Float32" | "FastFloat" | "FastFloat32" => Some(2),
        "String" | "Char" => Some(3),
        _ => None,
    }
}

fn is_scalar_exit_payload(t: &Type) -> bool {
    let short = t.path.last().map(|s| s.rsplit('.').next().unwrap_or(&**s)).unwrap_or("");
    matches!(
        short,
        "Int" | "Int64" | "Int32" | "Int16" | "Int8" | "UInt" | "UInt64" | "UInt32" | "UInt16"
            | "UInt8" | "Byte" | "Short" | "Bool"
    )
}

fn box_value(tag: Option<i64>, value: Spanned<Expr>) -> Spanned<Expr> {
    match tag {
        Some(t) => call(ident("__rnx_any_box"), vec![int_lit(t), value]),
        None => value,
    }
}

fn fulfill_call(wr: &str, value: Spanned<Expr>, box_tag: Option<i64>, direct: bool) -> Vec<Spanned<Stmt>> {
    if direct {
        let promise = || ex(Expr::Member { base: Box::new(ident(wr)), field: "promise".into() });
        return vec![
            mk_stmt(Stmt::Assign {
                target: ex(Expr::Member { base: Box::new(promise()), field: "_value".into() }),
                op: AssignOp::Eq,
                value,
            }),
            mk_stmt(Stmt::Assign {
                target: ex(Expr::Member { base: Box::new(promise()), field: "_state".into() }),
                op: AssignOp::Eq,
                value: int_lit(1),
            }),
        ];
    }
    vec![mk_stmt(Stmt::Expr(call(
        ex(Expr::Member { base: Box::new(ident(wr)), field: "resolve".into() }),
        vec![box_value(box_tag, value)],
    )))]
}

fn reject_call(wr: &str, reason: Spanned<Expr>) -> Spanned<Stmt> {
    mk_stmt(Stmt::Expr(call(
        ex(Expr::Member { base: Box::new(ident(wr)), field: "reject".into() }),
        vec![reason],
    )))
}

fn wait_call(target: Spanned<Expr>) -> Spanned<Expr> {
    let span = target.span;
    sp(
        Expr::Call {
            callee: Box::new(sp(
                Expr::Member {
                    base: Box::new(target),
                    field: "wait".into(),
                },
                span,
            )),
            type_args: Vec::new(),
            args: Vec::new(),
            trailing: None,
        },
        span,
    )
}

fn unwrap_call(target: Spanned<Expr>) -> Spanned<Expr> {
    let span = target.span;
    sp(
        Expr::Call {
            callee: Box::new(sp(
                Expr::Member { base: Box::new(target), field: "unwrap".into() },
                span,
            )),
            type_args: Vec::new(),
            args: Vec::new(),
            trailing: None,
        },
        span,
    )
}

fn rewrite_awaits_in_expr(e: Spanned<Expr>, prefix: &mut Vec<Spanned<Stmt>>) -> Spanned<Expr> {
    let mut kids = Vec::new();
    direct_awaits(&e.node, &mut kids);
    if kids.is_empty() {
        return e;
    }
    let mut tmps = Vec::new();
    let rewritten = subst_direct_awaits(e, &mut tmps);
    let rewritten = await_tmps_to_unwrap(rewritten, &tmps);
    for (tmp, child) in tmps.into_iter().zip(kids) {
        let span = child.span;
        prefix.push(sp(
            Stmt::Var {
                mutable: false,
                is_static: false,
                is_threadlocal: false,
                name: tmp.into(),
                ty: None,
                value: wait_call(child),
            },
            span,
        ));
    }
    rewritten
}

fn await_tmps_to_unwrap(e: Spanned<Expr>, tmps: &[String]) -> Spanned<Expr> {
    let span = e.span;
    match e.node {
        Expr::Ident(n) if tmps.iter().any(|t| t.as_str() == &*n) => unwrap_call(ex(Expr::Ident(n))),
        Expr::Markup(mut m) => {
            for attr in m.attrs.iter_mut() {
                if let Some(v) = &mut attr.value {
                    let span = v.span;
                    let v2 = await_tmps_to_unwrap(std::mem::replace(v, sp(Expr::Null, span)), tmps);
                    *v = v2;
                }
            }
            for child in m.children.iter_mut() {
                match child {
                    MarkupChild::Expr(x) | MarkupChild::Element(x) => {
                        let span = x.span;
                        let x2 = await_tmps_to_unwrap(std::mem::replace(x, sp(Expr::Null, span)), tmps);
                        *x = x2;
                    }
                    MarkupChild::Text { .. } => {}
                }
            }
            sp(Expr::Markup(m), span)
        }
        Expr::Binary { op, lhs, rhs } => {
            let lhs = Box::new(await_tmps_to_unwrap(*lhs, tmps));
            let rhs = Box::new(await_tmps_to_unwrap(*rhs, tmps));
            sp(Expr::Binary { op, lhs, rhs }, span)
        }
        Expr::Is { base, target } => {
            sp(Expr::Is { base: Box::new(await_tmps_to_unwrap(*base, tmps)), target }, span)
        }
        Expr::Unary { op, rhs } => {
            sp(Expr::Unary { op, rhs: Box::new(await_tmps_to_unwrap(*rhs, tmps)) }, span)
        }
        Expr::Postfix { op, expr } => {
            sp(Expr::Postfix { op, expr: Box::new(await_tmps_to_unwrap(*expr, tmps)) }, span)
        }
        Expr::Ternary { cond, then, otherwise } => sp(
            Expr::Ternary {
                cond: Box::new(await_tmps_to_unwrap(*cond, tmps)),
                then: Box::new(await_tmps_to_unwrap(*then, tmps)),
                otherwise: Box::new(await_tmps_to_unwrap(*otherwise, tmps)),
            },
            span,
        ),
        Expr::Coalesce { lhs, rhs } => sp(
            Expr::Coalesce {
                lhs: Box::new(await_tmps_to_unwrap(*lhs, tmps)),
                rhs: Box::new(await_tmps_to_unwrap(*rhs, tmps)),
            },
            span,
        ),
        Expr::OptChain { base, field } => {
            sp(Expr::OptChain { base: Box::new(await_tmps_to_unwrap(*base, tmps)), field }, span)
        }
        Expr::OptCall { base, field, args } => sp(
            Expr::OptCall {
                base: Box::new(await_tmps_to_unwrap(*base, tmps)),
                field,
                args: args
                    .into_iter()
                    .map(|mut a| {
                        a.value = await_tmps_to_unwrap(a.value, tmps);
                        a
                    })
                    .collect(),
            },
            span,
        ),
        Expr::Range { lo, hi, inclusive } => sp(
            Expr::Range {
                lo: Box::new(await_tmps_to_unwrap(*lo, tmps)),
                hi: Box::new(await_tmps_to_unwrap(*hi, tmps)),
                inclusive,
            },
            span,
        ),
        Expr::Call { callee, type_args, args, trailing } => sp(
            Expr::Call {
                callee: Box::new(await_tmps_to_unwrap(*callee, tmps)),
                type_args,
                args: args
                    .into_iter()
                    .map(|mut a| {
                        a.value = await_tmps_to_unwrap(a.value, tmps);
                        a
                    })
                    .collect(),
                trailing,
            },
            span,
        ),
        Expr::Index { base, index } => sp(
            Expr::Index {
                base: Box::new(await_tmps_to_unwrap(*base, tmps)),
                index: Box::new(await_tmps_to_unwrap(*index, tmps)),
            },
            span,
        ),
        Expr::Member { base, field } => {
            sp(Expr::Member { base: Box::new(await_tmps_to_unwrap(*base, tmps)), field }, span)
        }
        Expr::Bytes(b) => sp(Expr::Bytes(b), span),
        Expr::Array(items) => sp(
            Expr::Array(
                items
                    .into_iter()
                    .map(|mut i| {
                        i.expr = await_tmps_to_unwrap(i.expr, tmps);
                        i
                    })
                    .collect(),
            ),
            span,
        ),
        Expr::Record(fields) => sp(
            Expr::Record(
                fields.into_iter().map(|e| e.map_value(|v| await_tmps_to_unwrap(v, tmps))).collect(),
            ),
            span,
        ),
        Expr::MapLiteral(entries) => sp(
            Expr::MapLiteral(
                entries.into_iter().map(|e| e.map_value(|v| await_tmps_to_unwrap(v, tmps))).collect(),
            ),
            span,
        ),
        Expr::Macro { name, args, bracket } => sp(
            Expr::Macro {
                name,
                args: args.into_iter().map(|a| await_tmps_to_unwrap(a, tmps)).collect(),
                bracket,
            },
            span,
        ),
        Expr::Interp(parts) => sp(
            Expr::Interp(
                parts
                    .into_iter()
                    .map(|p| match p {
                        InterpPart::Expr(x) => InterpPart::Expr(await_tmps_to_unwrap(x, tmps)),
                        other => other,
                    })
                    .collect(),
            ),
            span,
        ),
        other => sp(other, span),
    }
}


fn settle_return(wr: &str, inline: bool) -> Spanned<Stmt> {
    if inline {
        mk_stmt(Stmt::Return(Some(ex(Expr::Member {
            base: Box::new(ident(wr)),
            field: "promise".into(),
        }))))
    } else {
        mk_stmt(Stmt::Return(None))
    }
}

fn convert_returns_vec(
    stmts: &mut Vec<Spanned<Stmt>>,
    wr: &str,
    inline: bool,
    box_tag: Option<i64>,
    diags: &mut Vec<Diagnostic>,
) -> bool {
    convert_returns_vec_in(stmts, wr, inline, box_tag, false, diags)
}

fn convert_returns_vec_in(
    stmts: &mut Vec<Spanned<Stmt>>,
    wr: &str,
    inline: bool,
    box_tag: Option<i64>,
    in_try: bool,
    diags: &mut Vec<Diagnostic>,
) -> bool {
    let mut out = Vec::with_capacity(stmts.len());
    for s in std::mem::take(stmts) {
        let span = s.span;
        match s.node {
            Stmt::Return(None) => {
                diags.push(
                    Diagnostic::new(
                        Code::E108,
                        "async fn must return a value; bare `return` cannot settle its Promise",
                    )
                    .with_span(span),
                );
                return false;
            }
            Stmt::Return(Some(e)) => {
                let mut prefix = Vec::new();
                let rewritten = rewrite_awaits_in_expr(e, &mut prefix);
                out.extend(prefix);
                out.extend(fulfill_call(wr, rewritten, box_tag, inline));
                out.push(settle_return(wr, inline));
            }
            Stmt::Throw(None) => out.push(sp(Stmt::Throw(None), span)),
            Stmt::Throw(Some(e)) => {
                let mut prefix = Vec::new();
                let rewritten = rewrite_awaits_in_expr(e, &mut prefix);
                out.extend(prefix);
                if in_try {
                    out.push(sp(Stmt::Throw(Some(rewritten)), span));
                } else {
                    out.push(reject_call(wr, rewritten));
                    out.push(settle_return(wr, inline));
                }
            }
            Stmt::Var { mutable, is_static, is_threadlocal, name, ty, value } => {
                let mut prefix = Vec::new();
                let rewritten = rewrite_awaits_in_expr(value, &mut prefix);
                out.extend(prefix);
                out.push(sp(Stmt::Var { mutable, is_static, is_threadlocal, name, ty, value: rewritten }, span));
            }
            Stmt::Expr(e) => {
                let mut prefix = Vec::new();
                let rewritten = rewrite_awaits_in_expr(e, &mut prefix);
                out.extend(prefix);
                out.push(sp(Stmt::Expr(rewritten), span));
            }
            Stmt::Assign { target, op, value } => {
                let mut prefix = Vec::new();
                let rewritten = rewrite_awaits_in_expr(value, &mut prefix);
                out.extend(prefix);
                out.push(sp(Stmt::Assign { target, op, value: rewritten }, span));
            }
            Stmt::If { cond, mut then, otherwise } => {
                if !convert_returns_block_in(&mut then, wr, inline, box_tag, in_try, diags) {
                    return false;
                }
                let otherwise = match otherwise {
                    None => None,
                    Some(Else::Block(mut b)) => {
                        if !convert_returns_block_in(&mut b, wr, inline, box_tag, in_try, diags) {
                            return false;
                        }
                        Some(Else::Block(b))
                    }
                    Some(Else::If(inner)) => {
                        let mut tmp = vec![*inner];
                        if !convert_returns_vec_in(&mut tmp, wr, inline, box_tag, in_try, diags) {
                            return false;
                        }
                        Some(Else::Block(Block { attrs: Vec::new(), stmts: tmp }))
                    }
                };
                out.push(sp(Stmt::If { cond, then, otherwise }, span));
            }
            Stmt::While { cond, mut body } => {
                if !convert_returns_block_in(&mut body, wr, inline, box_tag, in_try, diags) {
                    return false;
                }
                out.push(sp(Stmt::While { cond, body }, span));
            }
            Stmt::DoWhile { mut body, cond } => {
                if !convert_returns_block_in(&mut body, wr, inline, box_tag, in_try, diags) {
                    return false;
                }
                out.push(sp(Stmt::DoWhile { body, cond }, span));
            }
            Stmt::For { binding, iter, mut body } => {
                if !convert_returns_block_in(&mut body, wr, inline, box_tag, in_try, diags) {
                    return false;
                }
                out.push(sp(Stmt::For { binding, iter, body }, span));
            }
            Stmt::Switch { scrutinee, mut cases, default } => {
                for c in cases.iter_mut() {
                    if !convert_returns_vec_in(&mut c.body, wr, inline, box_tag, in_try, diags) {
                        return false;
                    }
                }
                let mut default = default;
                if let Some(d) = default.as_mut() {
                    if !convert_returns_vec_in(d, wr, inline, box_tag, in_try, diags) {
                        return false;
                    }
                }
                out.push(sp(Stmt::Switch { scrutinee, cases, default }, span));
            }
            Stmt::Try { mut body, catch, finally } => {
                if !convert_returns_block_in(&mut body, wr, inline, box_tag, true, diags) {
                    return false;
                }
                let catch = match catch {
                    None => None,
                    Some((name, mut b)) => {
                        if !convert_returns_block_in(&mut b, wr, inline, box_tag, true, diags) {
                            return false;
                        }
                        Some((name, b))
                    }
                };
                let finally = match finally {
                    None => None,
                    Some(mut b) => {
                        if !convert_returns_block_in(&mut b, wr, inline, box_tag, true, diags) {
                            return false;
                        }
                        Some(b)
                    }
                };
                out.push(sp(Stmt::Try { body, catch, finally }, span));
            }
            Stmt::Defer(mut b) => {
                if !convert_returns_block_in(&mut b, wr, inline, box_tag, in_try, diags) {
                    return false;
                }
                out.push(sp(Stmt::Defer(b), span));
            }
            Stmt::UnsafeBlock(mut b) => {
                if !convert_returns_block_in(&mut b, wr, inline, box_tag, in_try, diags) {
                    return false;
                }
                out.push(sp(Stmt::UnsafeBlock(b), span));
            }
            Stmt::ArenaBlock { arena, mut body } => {
                let mut prefix = Vec::new();
                let arena = rewrite_awaits_in_expr(arena, &mut prefix);
                out.extend(prefix);
                if !convert_returns_block_in(&mut body, wr, inline, box_tag, in_try, diags) {
                    return false;
                }
                out.push(sp(Stmt::ArenaBlock { arena, body }, span));
            }
            Stmt::Guard { name, value, mut otherwise } => {
                if !convert_returns_block_in(&mut otherwise, wr, inline, box_tag, in_try, diags) {
                    return false;
                }
                out.push(sp(Stmt::Guard { name, value, otherwise }, span));
            }
            other => out.push(sp(other, span)),
        }
    }
    *stmts = out;
    true
}

fn convert_returns_block_in(
    b: &mut Block,
    wr: &str,
    inline: bool,
    box_tag: Option<i64>,
    in_try: bool,
    diags: &mut Vec<Diagnostic>,
) -> bool {
    convert_returns_vec_in(&mut b.stmts, wr, inline, box_tag, in_try, diags)
}

fn block_diverges(b: &Block) -> bool {
    stmts_diverge(&b.stmts)
}

fn stmts_diverge(stmts: &[Spanned<Stmt>]) -> bool {
    stmts.last().map(|s| stmt_diverges(&s.node)).unwrap_or(false)
}

fn stmt_diverges(s: &Stmt) -> bool {
    match s {
        Stmt::Return(_) | Stmt::Throw(_) => true,
        Stmt::If { then, otherwise, .. } => {
            let t = block_diverges(then);
            let e = match otherwise {
                None => false,
                Some(Else::Block(b)) => block_diverges(b),
                Some(Else::If(x)) => stmt_diverges(&x.node),
            };
            t && e
        }
        Stmt::Switch { cases, default, .. } => {
            !cases.is_empty()
                && cases
                    .iter()
                    .all(|c| c.body.last().map(|x| stmt_diverges(&x.node)).unwrap_or(false))
                && default
                    .as_ref()
                    .map(|d| d.last().map(|x| stmt_diverges(&x.node)).unwrap_or(false))
                    .unwrap_or(false)
        }
        Stmt::While { cond, body } => is_true_lit(cond) && block_diverges(body),
        Stmt::DoWhile { body, .. } => block_diverges(body),
        Stmt::Try { body, catch, .. } => {
            block_diverges(body)
                && catch.as_ref().map(|(_, b)| block_diverges(b)).unwrap_or(true)
        }
        Stmt::UnsafeBlock(b) => block_diverges(b),
        Stmt::ArenaBlock { body, .. } => block_diverges(body),
        _ => false,
    }
}

fn is_true_lit(e: &Spanned<Expr>) -> bool {
    matches!(e.node, Expr::Bool(true))
}

type TypeMap = BTreeMap<Arc<str>, Option<Type>>;
type FnSignatures = BTreeMap<Arc<str>, (Type, bool)>;

fn promise_inner(t: &Type) -> Option<Type> {
    if t.fn_sig.is_none()
        && t.tuple.is_empty()
        && t.args.len() == 1
        && t.path.last().is_some_and(|s| s.rsplit('.').next() == Some("Promise"))
    {
        Some(t.args[0].clone())
    } else {
        None
    }
}

fn infer_expr_type(e: &Expr, locals: &TypeMap, fns: &FnSignatures) -> Option<Type> {
    match e {
        Expr::Int(_) => Some(Type::named("Int")),
        Expr::UInt(_) => Some(Type::named("UInt")),
        Expr::Float(_) => Some(Type::named("Float")),
        Expr::Bool(_) => Some(Type::named("Bool")),
        Expr::Interp(_) => Some(Type::named("String")),
        Expr::Null => None,
        Expr::Ident(n) => locals.get(&**n).cloned().flatten(),
        Expr::Cast { ty, .. } => Some((**ty).clone()),
        Expr::Await(inner) => infer_expr_type(&inner.node, locals, fns).and_then(|t| promise_inner(&t)),
        Expr::Call { callee, args, .. } => match &callee.node {
            Expr::Ident(n) => fns.get(&**n).map(|(ret, is_async)| {
                if *is_async {
                    ty_promise(resolved_async_ret(ret))
                } else {
                    ret.clone()
                }
            }),
            Expr::Member { base, field } => {
                if matches!(&base.node, Expr::Ident(n) if n.rsplit('.').next() == Some("Promise"))
                    && matches!(&**field, "resolve" | "reject")
                {
                    let inner = args.first().and_then(|a| infer_expr_type(&a.value.node, locals, fns))?;
                    Some(ty_promise(inner))
                } else {
                    let owner = infer_expr_type(&base.node, locals, fns)
                        .and_then(|t| t.path.last().map(|s| s.rsplit('.').next().unwrap_or(s).to_string()))
                        .or_else(|| match &base.node {
                            Expr::Ident(n) => Some(n.rsplit('.').next().unwrap_or(n).to_string()),
                            _ => None,
                        });
                    owner
                        .and_then(|o| fns.get(format!("{o}.{field}").as_str()))
                        .map(|(ret, is_async)| {
                            if *is_async { ty_promise(resolved_async_ret(ret)) } else { ret.clone() }
                        })
                }
            }
            _ => None,
        },
        Expr::Markup(m) => {
            let callee = m.callee.as_ref()?;
            match &callee.node {
                Expr::Ident(n) => fns.get(&**n).or_else(|| {
                    let short = n.rsplit('.').next().unwrap_or(n);
                    fns.get(short)
                }).map(|(ret, is_async)| {
                    if *is_async { ty_promise(resolved_async_ret(ret)) } else { ret.clone() }
                }),
                Expr::Member { base, field } => {
                    let root = match &base.node {
                        Expr::Ident(n) => Some(n.rsplit('.').next().unwrap_or(n).to_string()),
                        _ => None,
                    }?;
                    fns.get(format!("{root}.{field}").as_str()).map(|(ret, is_async)| {
                        if *is_async { ty_promise(resolved_async_ret(ret)) } else { ret.clone() }
                    })
                }
                _ => None,
            }
        }
        Expr::Binary { op, lhs, .. } => {
            if matches!(op, BinOp::Eq | BinOp::NotEq | BinOp::Lt | BinOp::LtEq | BinOp::Gt | BinOp::GtEq | BinOp::And | BinOp::Or) {
                Some(Type::named("Bool"))
            } else {
                infer_expr_type(&lhs.node, locals, fns)
            }
        }
        Expr::Unary { op, rhs } => {
            if matches!(op, UnOp::Not) {
                Some(Type::named("Bool"))
            } else {
                infer_expr_type(&rhs.node, locals, fns)
            }
        }
        Expr::Postfix { expr, .. } => infer_expr_type(&expr.node, locals, fns),
        Expr::Ternary { then, .. } => infer_expr_type(&then.node, locals, fns),
        Expr::Coalesce { lhs, rhs } => infer_expr_type(&lhs.node, locals, fns)
            .or_else(|| infer_expr_type(&rhs.node, locals, fns)),
        _ => None,
    }
}

fn ty_void() -> Type {
    Type::named("std.prelude.Void")
}

fn ty_any() -> Type {
    Type::named("std.prelude.Any")
}

fn member(base: Spanned<Expr>, field: &str) -> Spanned<Expr> {
    ex(Expr::Member { base: Box::new(base), field: field.into() })
}

fn assign(target: Spanned<Expr>, value: Spanned<Expr>) -> Spanned<Stmt> {
    mk_stmt(Stmt::Assign { target, op: AssignOp::Eq, value })
}

fn ret_stmt() -> Spanned<Stmt> {
    mk_stmt(Stmt::Return(None))
}

fn resolvers_path() -> String {
    match promise_path().rsplit_once('.') {
        Some((base, _)) => format!("{base}.PromiseWithResolvers"),
        None => "PromiseWithResolvers".to_string(),
    }
}

fn ty_resolvers(t: &Type) -> Type {
    Type {
        path: vec![resolvers_path().into()],
        args: vec![t.clone()],
        nullable: false,
        fn_sig: None,
        tuple: Vec::new(),
        union: Vec::new(),    }
}

fn frame_wr(frame: &str) -> Spanned<Expr> {
    member(ident(frame), "wr")
}

fn frame_fulfill(frame: &str, value: Spanned<Expr>, box_tag: Option<i64>) -> Spanned<Expr> {
    call(member(frame_wr(frame), "resolve"), vec![box_value(box_tag, value)])
}

fn frame_reject(frame: &str, reason: Spanned<Expr>) -> Spanned<Expr> {
    call(member(frame_wr(frame), "reject"), vec![reason])
}

struct AwaitPlacement<'a> {
    unsupported: bool,
    types: &'a TypeMap,
    fns: &'a FnSignatures,
}

impl<'a> AwaitPlacement<'a> {
    fn block(&mut self, b: &Block) {
        self.stmts(&b.stmts);
    }

    fn stmts(&mut self, stmts: &[Spanned<Stmt>]) {
        for s in stmts {
            self.stmt(&s.node);
        }
    }

    fn stmt(&mut self, s: &Stmt) {
        match s {
            Stmt::Var { value, .. }
            | Stmt::Assign { value, .. }
            | Stmt::Expr(value)
            | Stmt::Assert(value)
            | Stmt::Return(Some(value))
            | Stmt::Throw(Some(value)) => self.expr(&value.node),
            Stmt::If { cond, then, otherwise } => {
                match cond {
                    IfCond::Expr(e) | IfCond::Let { value: e, .. } => self.expr(&e.node),
                }
                self.block(then);
                if let Some(e) = otherwise {
                    match e {
                        Else::Block(b) => self.block(b),
                        Else::If(x) => self.stmt(&x.node),
                    }
                }
            }
            Stmt::While { cond, body } | Stmt::DoWhile { cond, body } => {
                self.expr(&cond.node);
                self.block(body);
            }
            Stmt::For { binding, iter, body } => {
                self.expr(&iter.node);
                if block_has_await(body)
                    && (!for_iter_supported(&iter.node, self.types, self.fns)
                        || matches!(binding, ForBinding::Many(_)))
                {
                    self.unsupported = true;
                }
                self.block(body);
            }
            Stmt::Switch { scrutinee, cases, default } => {
                self.expr(&scrutinee.node);
                for c in cases {
                    if let Some(g) = &c.guard {
                        self.expr(&g.node);
                    }
                    self.stmts(&c.body);
                }
                if let Some(d) = default {
                    self.stmts(d);
                }
            }
            Stmt::Try { body, catch, finally } => {
                self.block(body);
                if let Some((_, b)) = catch {
                    self.block(b);
                }
                if let Some(b) = finally {
                    self.block(b);
                }
            }
            Stmt::Defer(b) | Stmt::UnsafeBlock(b) | Stmt::ArenaBlock { body: b, .. } => {
                if block_has_await(b) {
                    self.unsupported = true;
                }
                self.block(b);
            }
            Stmt::Slot { body, .. } => {
                if block_has_await(body) {
                    self.unsupported = true;
                }
                self.block(body);
            }
            Stmt::Guard { value, otherwise, .. } => {
                self.expr(&value.node);
                if block_has_await(otherwise) {
                    self.unsupported = true;
                }
                self.block(otherwise);
            }
            _ => {}
        }
    }

    fn expr(&mut self, e: &Expr) {
        match e {
            Expr::Await(inner) => self.expr(&inner.node),
            Expr::Markup(m) => {
                for attr in &m.attrs {
                    if let Some(v) = &attr.value {
                        self.expr(&v.node);
                    }
                }
                for child in &m.children {
                    match child {
                        MarkupChild::Expr(x) | MarkupChild::Element(x) => self.expr(&x.node),
                        MarkupChild::Text { .. } => {}
                    }
                }
            }
            Expr::Binary { op, lhs, rhs } => {
                if matches!(op, BinOp::And | BinOp::Or)
                    && (expr_has_await(&lhs.node) || expr_has_await(&rhs.node))
                {
                    self.unsupported = true;
                }
                self.expr(&lhs.node);
                self.expr(&rhs.node);
            }
            Expr::Ternary { cond, then, otherwise } => {
                if expr_has_await(&cond.node)
                    || expr_has_await(&then.node)
                    || expr_has_await(&otherwise.node)
                {
                    self.unsupported = true;
                }
                self.expr(&cond.node);
                self.expr(&then.node);
                self.expr(&otherwise.node);
            }
            Expr::Coalesce { lhs, rhs } => {
                if expr_has_await(&lhs.node) || expr_has_await(&rhs.node) {
                    self.unsupported = true;
                }
                self.expr(&lhs.node);
                self.expr(&rhs.node);
            }
            Expr::OptChain { base, .. } => {
                if expr_has_await(&base.node) {
                    self.unsupported = true;
                }
                self.expr(&base.node);
            }
            Expr::OptCall { base, args, .. } => {
                if expr_has_await(&base.node)
                    || args.iter().any(|a| expr_has_await(&a.value.node))
                {
                    self.unsupported = true;
                }
                self.expr(&base.node);
                for a in args {
                    self.expr(&a.value.node);
                }
            }
            Expr::Closure { is_async: false, body, .. } => {
                if matches!(body, FnBody::Block(b) if block_has_await(b))
                    || matches!(body, FnBody::Expr(x) if expr_has_await(&x.node))
                {
                    self.unsupported = true;
                }
            }
            Expr::Call { callee, args, trailing, .. } => {
                self.expr(&callee.node);
                for a in args {
                    self.expr(&a.value.node);
                }
                if let Some(b) = trailing {
                    self.block(b);
                }
            }
            Expr::Unary { rhs, .. } | Expr::Is { base: rhs, .. } | Expr::Member { base: rhs, .. } => {
                self.expr(&rhs.node)
            }
            Expr::Postfix { expr, .. } => self.expr(&expr.node),
            Expr::Index { base, index } => {
                self.expr(&base.node);
                self.expr(&index.node);
            }
            Expr::Range { lo, hi, .. } => {
                self.expr(&lo.node);
                self.expr(&hi.node);
            }
            Expr::Interp(parts) => {
                for p in parts {
                    if let InterpPart::Expr(x) = p {
                        self.expr(&x.node);
                    }
                }
            }
            Expr::Bytes(_) => {}
            Expr::Array(items) => {
                for i in items {
                    self.expr(&i.expr.node);
                }
            }
            Expr::Tuple(items) => {
                for i in items {
                    self.expr(&i.node);
                }
            }
            Expr::TupleGet { base, .. } => self.expr(&base.node),
            Expr::Record(fields) => {
                for f in fields {
                    self.expr(&f.value().node);
                }
            }
            Expr::MapLiteral(entries) => {
                for e in entries {
                    self.expr(&e.value().node);
                }
            }
            Expr::Macro { args, .. } => {
                for a in args {
                    self.expr(&a.node);
                }
            }
            Expr::UnsafeBlock(b) => self.block(b),
            Expr::Switch { scrutinee, cases, default } => {
                self.expr(&scrutinee.node);
                for c in cases {
                    if let Some(g) = &c.guard {
                        self.expr(&g.node);
                    }
                    match &c.body {
                        SwitchExprBody::Expr(x) => self.expr(&x.node),
                        SwitchExprBody::Block(b) => self.block(b),
                    }
                }
                if let Some(d) = default {
                    match d {
                        SwitchExprBody::Expr(x) => self.expr(&x.node),
                        SwitchExprBody::Block(b) => self.block(b),
                    }
                }
            }
            _ => {}
        }
    }
}

fn collect_types_vec(stmts: &[Spanned<Stmt>], types: &mut TypeMap, fns: &FnSignatures) {
    for s in stmts {
        collect_types_stmt(&s.node, types, fns);
    }
}

fn collect_types_block(b: &Block, types: &mut TypeMap, fns: &FnSignatures) {
    collect_types_vec(&b.stmts, types, fns);
}

fn collect_types_stmt(s: &Stmt, types: &mut TypeMap, fns: &FnSignatures) {
    match s {
        Stmt::Var { name, ty, value, .. } => {
            let inferred = ty.clone().or_else(|| infer_expr_type(&value.node, types, fns));
            types.insert(name.clone(), inferred);
        }
        Stmt::If { then, otherwise, .. } => {
            collect_types_block(then, types, fns);
            match otherwise {
                Some(Else::Block(b)) => collect_types_block(b, types, fns),
                Some(Else::If(x)) => collect_types_stmt(&x.node, types, fns),
                None => {}
            }
        }
        Stmt::While { body, .. } | Stmt::DoWhile { body, .. } | Stmt::For { body, .. }
        | Stmt::Defer(body) | Stmt::UnsafeBlock(body) | Stmt::ArenaBlock { body, .. } => collect_types_block(body, types, fns),
        Stmt::Switch { cases, default, .. } => {
            for c in cases {
                collect_types_vec(&c.body, types, fns);
            }
            if let Some(d) = default {
                collect_types_vec(d, types, fns);
            }
        }
        Stmt::Try { body, catch, finally } => {
            collect_types_block(body, types, fns);
            if let Some((_, b)) = catch {
                collect_types_block(b, types, fns);
            }
            if let Some(b) = finally {
                collect_types_block(b, types, fns);
            }
        }
        Stmt::Guard { name, value, otherwise } => {
            types.insert(name.clone(), infer_expr_type(&value.node, types, fns));
            collect_types_block(otherwise, types, fns);
        }
        _ => {}
    }
}

fn is_array_type(t: &Type) -> bool {
    t.fn_sig.is_none()
        && t.tuple.is_empty()
        && t.path.last().is_some_and(|s| s.rsplit('.').next() == Some("Array"))
}

fn for_iter_supported(iter: &Expr, types: &TypeMap, fns: &FnSignatures) -> bool {
    match iter {
        Expr::Array(_) | Expr::Bytes(_) => true,
        Expr::Ident(n) => types.get(&**n).and_then(|t| t.as_ref()).is_some_and(is_array_type),
        _ => infer_expr_type(iter, types, fns).is_some_and(|t| is_array_type(&t)),
    }
}

fn v2_eligible(body: &Block, types: &TypeMap, fns: &FnSignatures) -> bool {
    if !block_has_await(body) {
        return false;
    }
    let mut scan = AwaitPlacement { unsupported: false, types, fns };
    scan.block(body);
    !scan.unsupported
}

fn pattern_names(p: &Pattern, out: &mut Vec<String>) {
    match p {
        Pattern::Literal(e) => {
            if let Expr::Ident(n) = &e.node
                && n.chars().next().is_some_and(|c| c.is_lowercase())
            {
                out.push(n.to_string());
            }
        }
        Pattern::Enum { args, .. } => {
            for a in args {
                pattern_names(a, out);
            }
        }
        _ => {}
    }
}

struct Suspension {
    promise: Spanned<Expr>,
    held: String,
    params: Vec<String>,
    next: usize,
    fast_gated: bool,
}

#[derive(Clone)]
struct ReturnVia {
    target: String,
    args: Vec<String>,
}

struct Segment {
    name: String,
    stmts: Vec<Spanned<Stmt>>,
    suspension: Option<Suspension>,
    held: Option<String>,
    held_ty: Option<Type>,
    result: Option<String>,
    result_ty: Option<Type>,
    params: Vec<String>,
    param_tys: Vec<Option<Type>>,
    forked: bool,
    handler: Option<Handler>,
    return_via: Option<ReturnVia>,
}

#[derive(Clone)]
struct Handler {
    catch: usize,
    args: Vec<String>,
    ex_name: String,
}

#[derive(Clone)]
struct LoopCtx {
    after: usize,
    cont: usize,
    args: Vec<String>,
}

enum LoopPlan {
    While { cond: Spanned<Expr> },
    DoWhile { cond: Spanned<Expr> },
    For { binding: ForBinding, iter: Spanned<Expr> },
}

struct FrameContext<'a> {
    alloc: &'a mut NameAllocator,
    frame: String,
    box_tag: Option<i64>,
    segments: Vec<Segment>,
    current: usize,
    live: Vec<String>,
    types: &'a mut TypeMap,
    fns: &'a FnSignatures,
    await_seq: usize,
    handlers: Vec<Handler>,
    loops: Vec<LoopCtx>,
    return_via: Option<ReturnVia>,
}

impl<'a> FrameContext<'a> {
    fn new(
        alloc: &'a mut NameAllocator,
        frame: String,
        box_tag: Option<i64>,
        params: &[Param],
        types: &'a mut TypeMap,
        fns: &'a FnSignatures,
    ) -> Self {
        let name = alloc.fresh("resume");
        let names: Vec<String> = params.iter().map(|p| p.name.to_string()).collect();
        let param_tys: Vec<Option<Type>> = params.iter().map(|p| p.ty.clone()).collect();
        for (p, t) in params.iter().zip(param_tys.iter()) {
            types.insert(p.name.clone(), t.clone());
        }
        Self {
            alloc,
            frame,
            box_tag,
            segments: vec![Segment {
                name,
                stmts: Vec::new(),
                suspension: None,
                held: None,
                held_ty: None,
                result: None,
                result_ty: None,
                params: names.clone(),
                param_tys,
                forked: false,
                handler: None,
                return_via: None,
            }],
            current: 0,
            live: names,
            types,
            fns,
            await_seq: 0,
            handlers: Vec::new(),
            loops: Vec::new(),
            return_via: None,
        }
    }

    fn push(&mut self, s: Spanned<Stmt>) {
        self.segments[self.current].stmts.push(s);
    }

    fn fresh_local(&mut self, kind: &str) -> String {
        self.alloc.fresh(kind)
    }

    fn call_segment(&self, idx: usize, args: &[String]) -> Spanned<Stmt> {
        let refs: Vec<&str> = args.iter().map(String::as_str).collect();
        self.call_segment_refs(idx, &refs)
    }

    fn call_segment_refs(&self, idx: usize, args: &[&str]) -> Spanned<Stmt> {
        let mut call_args = vec![ident(&self.frame)];
        call_args.extend(args.iter().map(|n| ident(n)));
        mk_stmt(Stmt::Expr(call(ident(&self.segments[idx].name), call_args)))
    }

    fn emit_into(&mut self, idx: usize, stmts: Vec<Spanned<Stmt>>) {
        let saved = self.current;
        self.current = idx;
        self.emit_statements(stmts);
        self.current = saved;
    }

    fn param_types(&self) -> Vec<Option<Type>> {
        self.live
            .iter()
            .map(|n| self.types.get(n.as_str()).cloned().flatten())
            .collect()
    }

    fn fresh_segment(
        &mut self,
        params: Vec<String>,
        param_tys: Vec<Option<Type>>,
        held: Option<String>,
        held_ty: Option<Type>,
        result: Option<String>,
        result_ty: Option<Type>,
    ) -> usize {
        let name = self.alloc.fresh("resume");
        let handler = self.handlers.last().cloned();
        self.segments.push(Segment {
            name,
            stmts: Vec::new(),
            suspension: None,
            held,
            held_ty,
            result,
            result_ty,
            params,
            param_tys,
            forked: false,
            handler,
            return_via: self.return_via.clone(),
        });
        self.segments.len() - 1
    }

    fn fresh_named_segment(
        &mut self,
        kind: &str,
        params: Vec<String>,
        param_tys: Vec<Option<Type>>,
    ) -> usize {
        let name = self.alloc.fresh(kind);
        let handler = self.handlers.last().cloned();
        self.segments.push(Segment {
            name,
            stmts: Vec::new(),
            suspension: None,
            held: None,
            held_ty: None,
            result: None,
            result_ty: None,
            params,
            param_tys,
            forked: true,
            handler,
            return_via: None,
        });
        self.segments.len() - 1
    }

    fn suspend(&mut self, held: String, result: String, promise_ty: Option<Type>) -> usize {
        let params = self.live.clone();
        let param_tys = self.param_types();
        let result_ty = promise_ty.as_ref().and_then(promise_inner);
        let next = self.segments.len();
        let idx = self.fresh_segment(params.clone(), param_tys, Some(held.clone()), promise_ty.clone(), Some(result.clone()), result_ty.clone());
        let next_name = self.segments[idx].name.clone();
        let fast = result_ty.is_some();
        if fast {
            let state1 = ex(Expr::Binary {
                op: BinOp::Eq,
                lhs: Box::new(member(ident(&held), "_state")),
                rhs: Box::new(int_lit(1)),
            });
            let mut args = vec![ident(&self.frame), ident(&held)];
            args.extend(params.iter().map(|n| ident(n)));
            args.push(member(ident(&held), "_value"));
            let call_next = mk_stmt(Stmt::Expr(call(ident(&next_name), args)));
            let state2 = ex(Expr::Binary {
                op: BinOp::Eq,
                lhs: Box::new(member(ident(&held), "_state")),
                rhs: Box::new(int_lit(2)),
            });
            let reject_call = call(
                member(member(ident(&self.frame), "wr"), "reject"),
                vec![member(ident(&held), "_reason")],
            );
            let suspend_assigns = Block {
                attrs: Vec::new(),
                stmts: vec![
                    assign(member(ident(&self.frame), "held"), ident(&held)),
                    assign(member(ident(&self.frame), "pc"), int_lit(next as i64)),
                ],
            };
            let inner = Stmt::If {
                cond: IfCond::Expr(state2),
                then: Block { attrs: Vec::new(), stmts: vec![mk_stmt(Stmt::Expr(reject_call))] },
                otherwise: Some(Else::Block(suspend_assigns)),
            };
            let outer = Stmt::If {
                cond: IfCond::Expr(state1),
                then: Block { attrs: Vec::new(), stmts: vec![call_next] },
                otherwise: Some(Else::If(Box::new(sp(inner, Z)))),
            };
            self.push(mk_stmt(outer));
        } else {
            self.push(assign(member(ident(&self.frame), "held"), ident(&held)));
            self.push(assign(member(ident(&self.frame), "pc"), int_lit(next as i64)));
        }
        self.segments[self.current].suspension = Some(Suspension {
            promise: ident(&held),
            held: held.clone(),
            params,
            next,
            fast_gated: fast,
        });
        self.current = idx;
        self.live.push(result.clone());
        self.types.insert(Arc::from(result), result_ty);
        idx
    }

    fn call_resume(&self, idx: usize) -> Spanned<Stmt> {
        self.call_resume_with(idx, &[])
    }

    fn call_resume_with(&self, idx: usize, extra: &[String]) -> Spanned<Stmt> {
        let refs: Vec<&str> = self.live.iter().chain(extra.iter()).map(String::as_str).collect();
        self.call_segment_refs(idx, &refs)
    }

    fn start_branch(
        &mut self,
        stmts: Vec<Spanned<Stmt>>,
        params: Vec<String>,
        param_tys: Vec<Option<Type>>,
    ) -> usize {
        let saved = self.current;
        let idx = self.fresh_segment(params, param_tys, None, None, None, None);
        self.current = idx;
        self.emit_statements(stmts);
        self.current = saved;
        idx
    }

    fn fork_if(&mut self, cond: IfCond, then: Block, otherwise: Option<Else>, tail: Vec<Spanned<Stmt>>) {
        let base = self.live.len();
        let mut tail = Some(tail);
        let mut then_params = self.live.clone();
        if let IfCond::Let { name, .. } = &cond {
            then_params.push(name.to_string());
        }
        let mut then_tys = self.param_types();
        if let IfCond::Let { .. } = cond {
            then_tys.push(None);
        }
        let else_params = self.live.clone();
        let else_tys = self.param_types();
        let mut then_stmts = then.stmts;
        if let Some(t) = &tail {
            then_stmts.extend(t.iter().cloned());
        }
        let else_stmts = match otherwise {
            Some(Else::Block(b)) => {
                let mut v = b.stmts;
                v.extend(tail.take().into_iter().flatten());
                Some(v)
            }
            Some(Else::If(s)) => {
                let mut v = vec![*s];
                v.extend(tail.take().into_iter().flatten());
                Some(v)
            }
            None => Some(tail.take().into_iter().flatten().collect()),
        };
        let base_live = self.live.clone();
        let then_idx = self.start_branch(then_stmts, then_params, then_tys);
        self.live = base_live.clone();
        let else_idx = else_stmts.map(|v| self.start_branch(v, else_params, else_tys));
        self.live = base_live;
        self.live.truncate(base);
        let then_local: String = match &cond {
            IfCond::Let { name, .. } => name.to_string(),
            IfCond::Expr(_) => String::new(),
        };
        let then_extra: &[String] = if matches!(cond, IfCond::Let { .. }) {
            std::slice::from_ref(&then_local)
        } else {
            &[]
        };
        let then_block = Block { attrs: Vec::new(), stmts: vec![self.call_resume_with(then_idx, then_extra)] };
        let otherwise = else_idx.map(|idx| Else::Block(Block { attrs: Vec::new(), stmts: vec![self.call_resume(idx)] }));
        self.push(sp(Stmt::If { cond, then: then_block, otherwise }, Z));
        self.segments[self.current].forked = true;
    }

    fn fork_switch(
        &mut self,
        scrutinee: Spanned<Expr>,
        cases: Vec<SwitchCase>,
        default: Option<Vec<Spanned<Stmt>>>,
        tail: Vec<Spanned<Stmt>>,
    ) {
        let base = self.live.len();
        let params = self.live.clone();
        let param_tys = self.param_types();
        let mut generated = Vec::with_capacity(cases.len());
        for c in cases {
            let mut extra = Vec::new();
            pattern_names(&c.pattern, &mut extra);
            let mut case_params = params.clone();
            case_params.extend(extra.iter().cloned());
            let mut case_tys = param_tys.clone();
            case_tys.extend(extra.iter().map(|_| None));
            let mut body = c.body;
            body.extend(tail.iter().cloned());
            let idx = self.start_branch(body, case_params, case_tys);
            self.live = params.clone();
            generated.push(SwitchCase {
                pattern: c.pattern,
                guard: c.guard,
                body: vec![self.call_resume_with(idx, &extra)],
            });
        }
        let mut default_body = default.unwrap_or_default();
        default_body.extend(tail);
        let default_idx = self.start_branch(default_body, params.clone(), param_tys);
        self.live = params;
        self.live.truncate(base);
        self.push(sp(
            Stmt::Switch {
                scrutinee,
                cases: generated,
                default: Some(vec![self.call_resume(default_idx)]),
            },
            Z,
        ));
        self.segments[self.current].forked = true;
    }

    fn fork_loop(&mut self, plan: LoopPlan, body: Block, tail: Vec<Spanned<Stmt>>) {
        let saved = self.current;
        let base = self.live.len();
        let mut head_cond: Option<Spanned<Expr>> = None;
        let mut tail_cond: Option<Spanned<Expr>> = None;
        let mut binding_names: Vec<String> = Vec::new();
        let mut iter_local: Option<String> = None;
        let mut index_local: Option<String> = None;
        let mut prelude: Vec<Spanned<Stmt>> = Vec::new();
        match plan {
            LoopPlan::While { cond } => head_cond = Some(cond),
            LoopPlan::DoWhile { cond } => tail_cond = Some(cond),
            LoopPlan::For { binding, iter } => {
                let value = lower_expr_for_frame(iter, self);
                let it = self.fresh_local("it");
                let ix = self.fresh_local("idx");
                let it_ty = infer_expr_type(&value.node, self.types, self.fns).or_else(|| {
                    if let Expr::Array(items) = &value.node {
                        let inner = items
                            .first()
                            .and_then(|i| infer_expr_type(&i.expr.node, self.types, self.fns))
                            .unwrap_or_else(ty_any);
                        Some(ty_array(inner))
                    } else {
                        None
                    }
                });
                prelude.push(mk_stmt(Stmt::Var {
                    mutable: false,
                    is_static: false,
                    is_threadlocal: false,
                    name: it.clone().into(),
                    ty: it_ty.clone(),
                    value,
                }));
                prelude.push(mk_stmt(Stmt::Var {
                    mutable: true,
                    is_static: false,
                    is_threadlocal: false,
                    name: ix.clone().into(),
                    ty: Some(ty_int()),
                    value: int_lit(0),
                }));
                self.types.insert(Arc::from(it.clone()), it_ty);
                self.types.insert(Arc::from(ix.clone()), Some(ty_int()));
                self.live.push(it.clone());
                self.live.push(ix.clone());
                binding_names = match binding {
                    ForBinding::One(n) => vec![n.to_string()],
                    ForBinding::Many(ns) => ns.into_iter().map(|n| n.to_string()).collect(),
                };
                iter_local = Some(it.clone());
                index_local = Some(ix.clone());
                head_cond = Some(ex(Expr::Binary {
                    op: BinOp::Lt,
                    lhs: Box::new(ident(&ix)),
                    rhs: Box::new(call(member(ident(&it), "length"), Vec::new())),
                }));
            }
        }
        for s in prelude {
            self.push(s);
        }
        let params = self.live.clone();
        let param_tys = self.param_types();
        let head = self.fresh_named_segment("loop", params.clone(), param_tys.clone());
        let body_seg = self.fresh_named_segment("body", params.clone(), param_tys.clone());
        let after = self.fresh_named_segment("after", params.clone(), param_tys.clone());
        let cond_seg = tail_cond.as_ref().map(|_| {
            self.fresh_named_segment("loop", params.clone(), param_tys.clone())
        });
        let next_seg = iter_local.as_ref().map(|_| {
            self.fresh_named_segment("body", params.clone(), param_tys.clone())
        });
        let head_call = self.call_segment(head, &params);
        let body_call = self.call_segment(body_seg, &params);
        let after_call = self.call_segment(after, &params);
        let cond_call = cond_seg.map(|i| self.call_segment(i, &params));
        let next_call = next_seg.map(|i| self.call_segment(i, &params));
        let cont_call = cond_call.or(next_call).unwrap_or_else(|| head_call.clone());
        let cont = cond_seg.or(next_seg).unwrap_or(head);
        self.loops.push(LoopCtx { after, cont, args: params });
        self.current = head;
        match head_cond {
            Some(c) => self.push(sp(
                Stmt::If {
                    cond: IfCond::Expr(c),
                    then: Block { attrs: Vec::new(), stmts: vec![body_call] },
                    otherwise: Some(Else::Block(Block { attrs: Vec::new(), stmts: vec![after_call.clone()] })),
                },
                Z,
            )),
            None => self.push(body_call),
        }
        let mut body_stmts = body.stmts;
        if let (Some(it), Some(ix)) = (iter_local, index_local.as_ref()) {
            let mut bound: Vec<Spanned<Stmt>> = binding_names
                .into_iter()
                .map(|n| {
                    mk_stmt(Stmt::Var {
                        mutable: false,
                        is_static: false,
                        is_threadlocal: false,
                        name: n.into(),
                        ty: None,
                        value: ex(Expr::Index {
                            base: Box::new(ident(&it)),
                            index: Box::new(ident(ix)),
                        }),
                    })
                })
                .collect();
            bound.append(&mut body_stmts);
            body_stmts = bound;
        }
        for s in &mut body_stmts {
            rewrite_loop_control(s, &cont_call, &after_call);
        }
        body_stmts.push(cont_call);
        self.current = body_seg;
        self.emit_statements(body_stmts);
        if let (Some(i), Some(c)) = (cond_seg, tail_cond) {
            self.current = i;
            self.push(sp(
                Stmt::If {
                    cond: IfCond::Expr(c),
                    then: Block { attrs: Vec::new(), stmts: vec![head_call.clone()] },
                    otherwise: Some(Else::Block(Block { attrs: Vec::new(), stmts: vec![after_call.clone()] })),
                },
                Z,
            ));
        }
        if let (Some(i), Some(ix)) = (next_seg, index_local) {
            self.current = i;
            self.push(mk_stmt(Stmt::Assign {
                target: ident(&ix),
                op: AssignOp::PlusEq,
                value: int_lit(1),
            }));
            self.push(head_call.clone());
        }
        self.live.truncate(base);
        self.loops.pop();
        self.current = after;
        self.emit_statements(tail);
        self.current = saved;
        self.push(head_call);
        self.segments[saved].forked = true;
    }

    fn fork_try(
        &mut self,
        body: Block,
        catch: Option<(std::sync::Arc<str>, Block)>,
        finally: Option<Block>,
        tail: Vec<Spanned<Stmt>>,
    ) {
        let params = self.live.clone();
        let param_tys = self.param_types();
        let after = self.fresh_named_segment("after", params.clone(), param_tys.clone());
        let final_seg = finally
            .as_ref()
            .map(|_| self.fresh_named_segment("finally", params.clone(), param_tys.clone()));
        let final_return = finally.as_ref().map(|_| {
            let mut ret_params = params.clone();
            ret_params.push("__rnx_ret".to_string());
            let mut ret_tys = param_tys.clone();
            ret_tys.push(None);
            let idx = self.fresh_named_segment("final_return", ret_params, ret_tys);
            let mut ret_stmts = finally.as_ref().map(|b| b.stmts.clone()).unwrap_or_default();
            ret_stmts.push(mk_stmt(Stmt::Expr(frame_fulfill(
                &self.frame,
                ident("__rnx_ret"),
                self.box_tag,
            ))));
            self.emit_into(idx, ret_stmts);
            idx
        });
        let return_via = final_return.map(|i| ReturnVia {
            target: self.segments[i].name.clone(),
            args: params.clone(),
        });
        let after_call = self.call_segment(after, &params);
        let final_call = final_seg.map(|i| self.call_segment(i, &params));
        let handler_idx = self.handlers.len();
        let ex_name = format!("__rnx_catch_ex_{handler_idx}");
        let has_catch = catch.is_some();
        let catch_param = catch.as_ref().map(|(n, _)| n.to_string()).unwrap_or_else(|| ex_name.clone());
        let mut catch_params = params.clone();
        catch_params.push(catch_param);
        let mut catch_tys = param_tys.clone();
        catch_tys.push(None);
        let catch_rv_args = return_via.as_ref().map(|_| catch_params.clone());
        let catch_seg = self.fresh_named_segment("catch", catch_params, catch_tys);
        if let (Some(rv), Some(args)) = (&return_via, catch_rv_args) {
            self.segments[catch_seg].return_via = Some(ReturnVia {
                target: rv.target.clone(),
                args,
            });
        }
        let mut catch_stmts = match catch {
            Some((_, b)) => b.stmts,
            None => Vec::new(),
        };
        catch_stmts.push(final_call.clone().unwrap_or_else(|| after_call.clone()));
        if !has_catch {
            catch_stmts.push(sp(Stmt::Throw(Some(ident(&ex_name))), Z));
        }
        let saved_return_via = self.return_via.clone();
        self.return_via = self.segments[catch_seg].return_via.clone();
        self.emit_into(catch_seg, catch_stmts);
        self.return_via = saved_return_via.clone();
        if let (Some(i), Some(b)) = (final_seg, finally) {
            let mut finally_stmts = b.stmts;
            finally_stmts.push(after_call.clone());
            self.emit_into(i, finally_stmts);
        }
        self.emit_into(after, tail);
        let handler = Handler {
            catch: catch_seg,
            args: params.clone(),
            ex_name: ex_name.clone(),
        };
        let try_body = self.fresh_named_segment("resume", params.clone(), param_tys);
        self.segments[try_body].handler = Some(handler.clone());
        if let Some(rv) = &return_via {
            self.segments[try_body].return_via = Some(ReturnVia {
                target: rv.target.clone(),
                args: params.clone(),
            });
        }
        self.handlers.push(handler);
        let mut try_stmts = body.stmts;
        if !stmts_diverge(&try_stmts) {
            try_stmts.push(final_call.clone().unwrap_or_else(|| after_call.clone()));
        }
        self.return_via = self.segments[try_body].return_via.clone();
        self.emit_into(try_body, try_stmts);
        self.return_via = saved_return_via;
        self.handlers.pop();
        let try_body_call = self.call_segment(try_body, &params);
        let mut catch_args = params;
        catch_args.push(ex_name.clone());
        let catch_call = self.call_segment(catch_seg, &catch_args);
        self.push(sp(
            Stmt::Try {
                body: Block { attrs: Vec::new(), stmts: vec![try_body_call] },
                catch: Some((ex_name.into(), Block { attrs: Vec::new(), stmts: vec![catch_call] })),
                finally: None,
            },
            Z,
        ));
        self.segments[self.current].forked = true;
    }

    fn emit_statements(&mut self, stmts: Vec<Spanned<Stmt>>) {
        let mut rest = stmts.into_iter();
        for s in &mut rest {
            let span = s.span;
            match s.node {
                Stmt::Var { mutable, is_static, is_threadlocal, name, ty, value } => {
                    let inferred = ty.clone().or_else(|| infer_expr_type(&value.node, self.types, self.fns));
                    let value = lower_expr_for_frame(value, self);
                    self.types.insert(name.clone(), inferred);
                    self.live.push(name.to_string());
                    self.push(sp(Stmt::Var { mutable, is_static, is_threadlocal, name, ty, value }, span));
                }
                Stmt::Assign { target, op, value } => {
                    let value = lower_expr_for_frame(value, self);
                    self.push(sp(Stmt::Assign { target, op, value }, span));
                }
                Stmt::Expr(e) => {
                    let e = lower_expr_for_frame(e, self);
                    self.push(sp(Stmt::Expr(e), span));
                }
                Stmt::Assert(e) => {
                    let e = lower_expr_for_frame(e, self);
                    self.push(sp(Stmt::Assert(e), span));
                }
                Stmt::Return(Some(e)) => {
                    let e = lower_expr_for_frame(e, self);
                    self.push(sp(Stmt::Return(Some(e)), span));
                }
                Stmt::Throw(Some(e)) => {
                    let e = lower_expr_for_frame(e, self);
                    self.push(sp(Stmt::Throw(Some(e)), span));
                }
                Stmt::If { cond, then, otherwise }
                    if block_has_await(&then)
                        || otherwise.as_ref().map(else_has_await).unwrap_or(false) =>
                {
                    let tail: Vec<Spanned<Stmt>> = rest.by_ref().collect();
                    self.fork_if(cond, then, otherwise, tail);
                    return;
                }
                Stmt::Switch { scrutinee, cases, default }
                    if cases.iter().any(|c| c.body.iter().any(|x| stmt_has_await(&x.node)))
                        || default.as_ref().map(|d| d.iter().any(|x| stmt_has_await(&x.node))).unwrap_or(false) =>
                {
                    let tail: Vec<Spanned<Stmt>> = rest.by_ref().collect();
                    self.fork_switch(scrutinee, cases, default, tail);
                    return;
                }
                Stmt::While { cond, body } if block_has_await(&body) => {
                    let tail: Vec<Spanned<Stmt>> = rest.by_ref().collect();
                    self.fork_loop(LoopPlan::While { cond }, body, tail);
                    return;
                }
                Stmt::DoWhile { body, cond } if block_has_await(&body) => {
                    let tail: Vec<Spanned<Stmt>> = rest.by_ref().collect();
                    self.fork_loop(LoopPlan::DoWhile { cond }, body, tail);
                    return;
                }
                Stmt::For { binding, iter, body } if block_has_await(&body) => {
                    let tail: Vec<Spanned<Stmt>> = rest.by_ref().collect();
                    self.fork_loop(LoopPlan::For { binding, iter }, body, tail);
                    return;
                }
                Stmt::Try { body, catch, finally }
                    if block_has_await(&body)
                        || catch.as_ref().map(|(_, b)| block_has_await(b)).unwrap_or(false)
                        || finally.as_ref().map(block_has_await).unwrap_or(false) =>
                {
                    let tail: Vec<Spanned<Stmt>> = rest.by_ref().collect();
                    self.fork_try(body, catch, finally, tail);
                    return;
                }
                Stmt::Break => {
                    let call = self.loops.last().map(|l| self.call_segment(l.after, &l.args));
                    match call {
                        Some(call) => self.push(sp(
                            Stmt::UnsafeBlock(Block { attrs: Vec::new(), stmts: vec![call, ret_stmt()] }),
                            Z,
                        )),
                        None => self.push(sp(Stmt::Break, span)),
                    }
                }
                Stmt::Continue => {
                    let call = self.loops.last().map(|l| self.call_segment(l.cont, &l.args));
                    match call {
                        Some(call) => self.push(sp(
                            Stmt::UnsafeBlock(Block { attrs: Vec::new(), stmts: vec![call, ret_stmt()] }),
                            Z,
                        )),
                        None => self.push(sp(Stmt::Continue, span)),
                    }
                }
                other => self.push(sp(other, span)),
            }
        }
    }
}

fn rewrite_loop_control(s: &mut Spanned<Stmt>, cont: &Spanned<Stmt>, after: &Spanned<Stmt>) {
    match &mut s.node {
        Stmt::Break => {
            s.node = Stmt::UnsafeBlock(Block { attrs: Vec::new(), stmts: vec![after.clone(), ret_stmt()] });
            s.span = Z;
        }
        Stmt::Continue => {
            s.node = Stmt::UnsafeBlock(Block { attrs: Vec::new(), stmts: vec![cont.clone(), ret_stmt()] });
            s.span = Z;
        }
        Stmt::If { then, otherwise, .. } => {
            for x in &mut then.stmts {
                rewrite_loop_control(x, cont, after);
            }
            match otherwise {
                Some(Else::Block(b)) => {
                    for x in &mut b.stmts {
                        rewrite_loop_control(x, cont, after);
                    }
                }
                Some(Else::If(x)) => rewrite_loop_control(x, cont, after),
                None => {}
            }
        }
        Stmt::Switch { cases, default, .. } => {
            for c in cases {
                for x in &mut c.body {
                    rewrite_loop_control(x, cont, after);
                }
            }
            if let Some(d) = default {
                for x in d {
                    rewrite_loop_control(x, cont, after);
                }
            }
        }
        Stmt::Try { body, catch, finally } => {
            for x in &mut body.stmts {
                rewrite_loop_control(x, cont, after);
            }
            if let Some((_, b)) = catch {
                for x in &mut b.stmts {
                    rewrite_loop_control(x, cont, after);
                }
            }
            if let Some(b) = finally {
                for x in &mut b.stmts {
                    rewrite_loop_control(x, cont, after);
                }
            }
        }
        Stmt::Defer(b) | Stmt::UnsafeBlock(b) | Stmt::ArenaBlock { body: b, .. } => {
            for x in &mut b.stmts {
                rewrite_loop_control(x, cont, after);
            }
        }
        Stmt::Guard { otherwise, .. } => {
            for x in &mut otherwise.stmts {
                rewrite_loop_control(x, cont, after);
            }
        }
        Stmt::While { .. } | Stmt::DoWhile { .. } | Stmt::For { .. } => {}
        _ => {}
    }
}

fn lower_expr_for_frame(e: Spanned<Expr>, ctx: &mut FrameContext) -> Spanned<Expr> {
    let span = e.span;
    match e.node {
        Expr::Await(inner) => {
            let value = lower_expr_for_frame(*inner, ctx);
            let promise_ty = infer_expr_type(&value.node, ctx.types, ctx.fns);
            let held = format!("__p{}", ctx.await_seq);
            let result = format!("__aw{}", ctx.await_seq);
            ctx.await_seq += 1;
            ctx.push(mk_stmt(Stmt::Var {
                mutable: false,
                is_static: false,
                is_threadlocal: false,
                name: held.as_str().into(),
                ty: promise_ty.clone(),
                value,
            }));
            ctx.suspend(held, result.clone(), promise_ty);
            ex(Expr::Ident(result.into()))
        }
        Expr::Binary { op, lhs, rhs } => {
            let lhs = lower_expr_for_frame(*lhs, ctx);
            let rhs = lower_expr_for_frame(*rhs, ctx);
            sp(Expr::Binary { op, lhs: Box::new(lhs), rhs: Box::new(rhs) }, span)
        }
        Expr::Is { base, target } => {
            let base = lower_expr_for_frame(*base, ctx);
            sp(Expr::Is { base: Box::new(base), target }, span)
        }
        Expr::Unary { op, rhs } => {
            let rhs = lower_expr_for_frame(*rhs, ctx);
            sp(Expr::Unary { op, rhs: Box::new(rhs) }, span)
        }
        Expr::Postfix { op, expr } => {
            let expr = lower_expr_for_frame(*expr, ctx);
            sp(Expr::Postfix { op, expr: Box::new(expr) }, span)
        }
        Expr::Ternary { cond, then, otherwise } => {
            let cond = lower_expr_for_frame(*cond, ctx);
            let then = lower_expr_for_frame(*then, ctx);
            let otherwise = lower_expr_for_frame(*otherwise, ctx);
            sp(
                Expr::Ternary {
                    cond: Box::new(cond),
                    then: Box::new(then),
                    otherwise: Box::new(otherwise),
                },
                span,
            )
        }
        Expr::Coalesce { lhs, rhs } => {
            let lhs = lower_expr_for_frame(*lhs, ctx);
            let rhs = lower_expr_for_frame(*rhs, ctx);
            sp(Expr::Coalesce { lhs: Box::new(lhs), rhs: Box::new(rhs) }, span)
        }
        Expr::OptChain { base, field } => {
            let base = lower_expr_for_frame(*base, ctx);
            sp(Expr::OptChain { base: Box::new(base), field }, span)
        }
        Expr::OptCall { base, field, args } => {
            let base = lower_expr_for_frame(*base, ctx);
            let args = args
                .into_iter()
                .map(|mut a| {
                    a.value = lower_expr_for_frame(a.value, ctx);
                    a
                })
                .collect();
            sp(Expr::OptCall { base: Box::new(base), field, args }, span)
        }
        Expr::Range { lo, hi, inclusive } => {
            let lo = lower_expr_for_frame(*lo, ctx);
            let hi = lower_expr_for_frame(*hi, ctx);
            sp(Expr::Range { lo: Box::new(lo), hi: Box::new(hi), inclusive }, span)
        }
        Expr::Call { callee, type_args, args, trailing } => {
            let callee = lower_expr_for_frame(*callee, ctx);
            let args = args
                .into_iter()
                .map(|mut a| {
                    a.value = lower_expr_for_frame(a.value, ctx);
                    a
                })
                .collect();
            sp(Expr::Call { callee: Box::new(callee), type_args, args, trailing }, span)
        }
        Expr::Index { base, index } => {
            let base = lower_expr_for_frame(*base, ctx);
            let index = lower_expr_for_frame(*index, ctx);
            sp(Expr::Index { base: Box::new(base), index: Box::new(index) }, span)
        }
        Expr::Member { base, field } => {
            let base = lower_expr_for_frame(*base, ctx);
            sp(Expr::Member { base: Box::new(base), field }, span)
        }
        Expr::Bytes(b) => sp(Expr::Bytes(b), span),
        Expr::Array(items) => {
            let items = items
                .into_iter()
                .map(|mut i| {
                    i.expr = lower_expr_for_frame(i.expr, ctx);
                    i
                })
                .collect();
            sp(Expr::Array(items), span)
        }
        Expr::Tuple(items) => {
            let items = items.into_iter().map(|i| lower_expr_for_frame(i, ctx)).collect();
            sp(Expr::Tuple(items), span)
        }
        Expr::TupleGet { base, index } => {
            let base = lower_expr_for_frame(*base, ctx);
            sp(Expr::TupleGet { base: Box::new(base), index }, span)
        }
        Expr::Record(fields) => {
            let fields = fields
                .into_iter()
                .map(|e| e.map_value(|v| lower_expr_for_frame(v, ctx)))
                .collect();
            sp(Expr::Record(fields), span)
        }
        Expr::MapLiteral(entries) => {
            let entries = entries
                .into_iter()
                .map(|e| e.map_value(|v| lower_expr_for_frame(v, ctx)))
                .collect();
            sp(Expr::MapLiteral(entries), span)
        }
        Expr::Macro { name, args, bracket } => {
            let args = args.into_iter().map(|a| lower_expr_for_frame(a, ctx)).collect();
            sp(Expr::Macro { name, args, bracket }, span)
        }
        Expr::Interp(parts) => {
            let parts = parts
                .into_iter()
                .map(|p| match p {
                    InterpPart::Expr(x) => InterpPart::Expr(lower_expr_for_frame(x, ctx)),
                    other => other,
                })
                .collect();
            sp(Expr::Interp(parts), span)
        }
        other => sp(other, span),
    }
}

fn settle_segment_returns(
    stmts: &mut Vec<Spanned<Stmt>>,
    frame: &str,
    box_tag: Option<i64>,
    in_try: bool,
    return_via: Option<&ReturnVia>,
    diags: &mut Vec<Diagnostic>,
) -> bool {
    let mut out = Vec::with_capacity(stmts.len());
    for s in std::mem::take(stmts) {
        let span = s.span;
        match s.node {
            Stmt::Return(None) => {
                diags.push(
                    Diagnostic::new(
                        Code::E108,
                        "async fn must return a value; bare `return` cannot settle its Promise",
                    )
                    .with_span(span),
                );
                return false;
            }
            Stmt::Return(Some(e)) => {
                if let Some(rv) = return_via {
                    let mut args: Vec<Spanned<Expr>> = vec![ident(frame)];
                    args.extend(rv.args.iter().map(|n| ident(n)));
                    args.push(e);
                    out.push(mk_stmt(Stmt::Expr(call(ident(&rv.target), args))));
                } else {
                    out.push(mk_stmt(Stmt::Expr(frame_fulfill(frame, e, box_tag))));
                }
                out.push(ret_stmt());
            }
            Stmt::Throw(None) => out.push(sp(Stmt::Throw(None), span)),
            Stmt::Throw(Some(e)) => {
                if in_try {
                    out.push(sp(Stmt::Throw(Some(e)), span));
                } else {
                    out.push(mk_stmt(Stmt::Expr(frame_reject(frame, e))));
                    out.push(ret_stmt());
                }
            }
            Stmt::If { cond, mut then, otherwise } => {
                if !settle_segment_returns(&mut then.stmts, frame, box_tag, in_try, return_via, diags) {
                    return false;
                }
                let otherwise = match otherwise {
                    None => None,
                    Some(Else::Block(mut b)) => {
                        if !settle_segment_returns(&mut b.stmts, frame, box_tag, in_try, return_via, diags) {
                            return false;
                        }
                        Some(Else::Block(b))
                    }
                    Some(Else::If(inner)) => {
                        let mut v = vec![*inner];
                        if !settle_segment_returns(&mut v, frame, box_tag, in_try, return_via, diags) {
                            return false;
                        }
                        Some(Else::Block(Block { attrs: Vec::new(), stmts: v }))
                    }
                };
                out.push(sp(Stmt::If { cond, then, otherwise }, span));
            }
            Stmt::While { cond, mut body } => {
                if !settle_segment_returns(&mut body.stmts, frame, box_tag, in_try, return_via, diags) {
                    return false;
                }
                out.push(sp(Stmt::While { cond, body }, span));
            }
            Stmt::DoWhile { mut body, cond } => {
                if !settle_segment_returns(&mut body.stmts, frame, box_tag, in_try, return_via, diags) {
                    return false;
                }
                out.push(sp(Stmt::DoWhile { body, cond }, span));
            }
            Stmt::For { binding, iter, mut body } => {
                if !settle_segment_returns(&mut body.stmts, frame, box_tag, in_try, return_via, diags) {
                    return false;
                }
                out.push(sp(Stmt::For { binding, iter, body }, span));
            }
            Stmt::Switch { scrutinee, mut cases, default } => {
                for c in cases.iter_mut() {
                    if !settle_segment_returns(&mut c.body, frame, box_tag, in_try, return_via, diags) {
                        return false;
                    }
                }
                let mut default = default;
                if let Some(d) = default.as_mut() {
                    if !settle_segment_returns(d, frame, box_tag, in_try, return_via, diags) {
                        return false;
                    }
                }
                out.push(sp(Stmt::Switch { scrutinee, cases, default }, span));
            }
            Stmt::Try { mut body, catch, finally } => {
                if !settle_segment_returns(&mut body.stmts, frame, box_tag, true, return_via, diags) {
                    return false;
                }
                let catch = match catch {
                    None => None,
                    Some((name, mut b)) => {
                        if !settle_segment_returns(&mut b.stmts, frame, box_tag, true, return_via, diags) {
                            return false;
                        }
                        Some((name, b))
                    }
                };
                let finally = match finally {
                    None => None,
                    Some(mut b) => {
                        if !settle_segment_returns(&mut b.stmts, frame, box_tag, true, None, diags) {
                            return false;
                        }
                        Some(b)
                    }
                };
                out.push(sp(Stmt::Try { body, catch, finally }, span));
            }
            Stmt::Defer(mut b) => {
                if !settle_segment_returns(&mut b.stmts, frame, box_tag, in_try, return_via, diags) {
                    return false;
                }
                out.push(sp(Stmt::Defer(b), span));
            }
            Stmt::UnsafeBlock(mut b)
                if matches!(b.stmts.last().map(|s| &s.node), Some(Stmt::Return(None))) =>
            {
                if let Some(last) = b.stmts.pop() {
                    if !settle_segment_returns(&mut b.stmts, frame, box_tag, in_try, return_via, diags) {
                        return false;
                    }
                    b.stmts.push(last);
                }
                out.push(sp(Stmt::UnsafeBlock(b), span));
            }
            Stmt::UnsafeBlock(mut b) => {
                if !settle_segment_returns(&mut b.stmts, frame, box_tag, in_try, return_via, diags) {
                    return false;
                }
                out.push(sp(Stmt::UnsafeBlock(b), span));
            }
            Stmt::ArenaBlock { arena, mut body } => {
                if !settle_segment_returns(&mut body.stmts, frame, box_tag, in_try, return_via, diags) {
                    return false;
                }
                out.push(sp(Stmt::ArenaBlock { arena, body }, span));
            }
            Stmt::Guard { name, value, mut otherwise } => {
                if !settle_segment_returns(&mut otherwise.stmts, frame, box_tag, in_try, return_via, diags) {
                    return false;
                }
                out.push(sp(Stmt::Guard { name, value, otherwise }, span));
            }
            other => out.push(sp(other, span)),
        }
    }
    *stmts = out;
    true
}

fn trim_after_returns(stmts: &mut Vec<Spanned<Stmt>>) {
    if let Some(pos) = stmts.iter().position(|s| matches!(s.node, Stmt::Return(_) | Stmt::Throw(_))) {
        stmts.truncate(pos + 1);
        return;
    }
    for s in stmts.iter_mut() {
        match &mut s.node {
            Stmt::If { then, otherwise, .. } => {
                trim_after_returns(&mut then.stmts);
                match otherwise {
                    Some(Else::Block(b)) => trim_after_returns(&mut b.stmts),
                    Some(Else::If(_)) => {}
                    None => {}
                }
            }
            Stmt::While { body, .. } | Stmt::DoWhile { body, .. } | Stmt::For { body, .. } => {
                trim_after_returns(&mut body.stmts);
            }
            Stmt::Switch { cases, default, .. } => {
                for c in cases.iter_mut() {
                    trim_after_returns(&mut c.body);
                }
                if let Some(d) = default {
                    trim_after_returns(d);
                }
            }
            Stmt::Try { body, catch, finally } => {
                trim_after_returns(&mut body.stmts);
                if let Some((_, b)) = catch {
                    trim_after_returns(&mut b.stmts);
                }
                if let Some(b) = finally {
                    trim_after_returns(&mut b.stmts);
                }
            }
            Stmt::Defer(b) | Stmt::UnsafeBlock(b) | Stmt::ArenaBlock { body: b, .. } | Stmt::Slot { body: b, .. } => {
                trim_after_returns(&mut b.stmts);
            }
            Stmt::Guard { otherwise, .. } => trim_after_returns(&mut otherwise.stmts),
            _ => {}
        }
    }
}

fn build_frame_class(name: &str, t: &Type) -> Spanned<Decl> {
    let wr_ty = ty_resolvers(t);
    let field = |field_name: &str, ty: Type| sp(
        ClassMember::Field(FieldDecl {
            access: Access::Internal,
            mutable: true,
            name: field_name.into(),
            ty: Some(ty),
            value: None,
            attrs: Vec::new(),
            docs: empty_docs(),
        }),
        Z,
    );
    let init = sp(
        ClassMember::Init {
            params: vec![Param {
                name: "wr".into(),
                span: Z,
                ty: Some(wr_ty.clone()),
                default: None,
                promote: false,
                by_ref: false,
                by_mut: false,
            }],
            body: Block {
                attrs: Vec::new(),
                stmts: vec![
                    assign(member(ex(Expr::This), "wr"), ident("wr")),
                    assign(member(ex(Expr::This), "pc"), int_lit(0)),
                    assign(member(ex(Expr::This), "held"), ex(Expr::Null)),
                ],
            },
        },
        Z,
    );
    sp(
        Decl::Class {
            access: Access::Internal,
            name: name.into(),
            type_params: Vec::new(),
            extends: None,
            with: Vec::new(),
            members: vec![field("wr", wr_ty), field("pc", ty_int()), field("held", ty_any()), init],
            attrs: Vec::new(),
            docs: empty_docs(),
        },
        Z,
    )
}

fn build_starter(f: FnDecl, frame: &str, t: &Type, first: &Segment) -> Spanned<Decl> {
    let FnDecl {
        docs,
        access,
        name,
        type_params,
        params,
        throws,
        is_unsafe,
        is_static,
        is_test,
        is_bench,
        is_macro,
        attrs,
        ..
    } = f;
    let with_resolvers = ex(Expr::Call {
        callee: Box::new(member(ident(&promise_path()), "withResolvers")),
        type_args: vec![t.clone()],
        args: Vec::new(),
        trailing: None,
    });
    let mut resume_args = vec![ident(frame)];
    resume_args.extend(first.params.iter().map(|n| ident(n)));
    let body = Block {
        attrs: Vec::new(),
        stmts: vec![
            mk_stmt(Stmt::Var {
                mutable: false,
                is_static: false,
                is_threadlocal: false,
                name: frame.into(),
                ty: None,
                value: ex(Expr::New {
                    target: frame.into(),
                    type_args: Vec::new(),
                    args: vec![CallArg { name: None, value: with_resolvers }],
                }),
            }),
            mk_stmt(Stmt::Expr(call(ident(&first.name), resume_args))),
            mk_stmt(Stmt::Return(Some(member(frame_wr(frame), "promise")))),
        ],
    };
    sp(
        Decl::Fn(FnDecl {
            docs,
            access,
            name,
            type_params,
            params,
            ret: Some(ty_promise(t.clone())),
            throws,
            is_unsafe,
            is_async: false,
            is_static,
            is_test,
            is_bench,
            is_macro,
            body: FnBody::Block(body),
            attrs,
        }),
        Z,
    )
}

fn build_attach(
    frame: &str,
    suspension: &Suspension,
    next: &Segment,
) -> Vec<Spanned<Stmt>> {
    let mut args = vec![ident(frame), ident(&suspension.held)];
    args.extend(suspension.params.iter().map(|n| ident(n)));
    args.push(ident("v"));
    let ok = ex(Expr::Closure {
        decay: false,
        is_async: false,
        params: vec![Param {
            name: "v".into(),
            span: Z,
            ty: None,
            default: None,
            promote: false,
            by_ref: false,
            by_mut: false,
        }],
        ret: Some(Box::new(ty_void())),
        throws: false,
        body: FnBody::Block(Block {
            attrs: Vec::new(),
            stmts: vec![mk_stmt(Stmt::Expr(call(ident(&next.name), args)))],
        }),
    });
    let err = ex(Expr::Closure {
        decay: false,
        is_async: false,
        params: vec![Param {
            name: "e".into(),
            span: Z,
            ty: None,
            default: None,
            promote: false,
            by_ref: false,
            by_mut: false,
        }],
        ret: Some(Box::new(ty_void())),
        throws: false,
        body: FnBody::Block(Block {
            attrs: Vec::new(),
            stmts: vec![mk_stmt(Stmt::Expr(frame_reject(frame, ident("e"))))],
        }),
    });
    vec![mk_stmt(Stmt::Expr(call(member(suspension.promise.clone(), "attach"), vec![ok, err])))]
}

fn build_resume(frame: &str, seg: Segment) -> Spanned<Decl> {
    let Segment {
        name: seg_name,
        stmts,
        held,
        held_ty,
        result,
        result_ty,
        params: seg_params,
        param_tys,
        ..
    } = seg;
    let mut params = vec![Param {
        name: frame.into(),
        span: Z,
        ty: Some(Type::named(frame)),
        default: None,
        promote: false,
        by_ref: false,
        by_mut: false,
    }];
    if let Some(held) = held {
        params.push(Param { name: held.into(), span: Z, ty: held_ty, default: None, promote: false, by_ref: false, by_mut: false });
    }
    for (n, t) in seg_params.into_iter().zip(param_tys.into_iter()) {
        params.push(Param { name: n.into(), span: Z, ty: t, default: None, promote: false, by_ref: false, by_mut: false });
    }
    if let Some(result) = result {
        params.push(Param { name: result.into(), span: Z, ty: result_ty, default: None, promote: false, by_ref: false, by_mut: false });
    }
    sp(
        Decl::Fn(FnDecl {
            docs: empty_docs(),
            access: Access::Internal,
            name: seg_name.into(),
            type_params: Vec::new(),
            params,
            ret: Some(ty_void()),
            throws: false,
            is_unsafe: false,
            is_async: false,
            is_static: false,
            is_test: false,
            is_bench: false,
            is_macro: false,
            body: FnBody::Block(Block { attrs: Vec::new(), stmts }),
            attrs: Vec::new(),
        }),
        Z,
    )
}

fn expand_v2(
    module: &mut Module,
    pos: usize,
    f: FnDecl,
    t: &Type,
    box_tag: Option<i64>,
    body: Block,
    implicit_int: bool,
    diags: &mut Vec<Diagnostic>,
    alloc: &mut NameAllocator,
    fns: &FnSignatures,
) -> Result<usize, FnDecl> {
    let frame = alloc.fresh("Frame");
    let mut types = TypeMap::new();
    for p in &f.params {
        types.insert(p.name.clone(), p.ty.clone());
    }
    collect_types_block(&body, &mut types, fns);
    let mut ctx = FrameContext::new(alloc, frame.clone(), box_tag, &f.params, &mut types, fns);
    ctx.emit_statements(body.stmts);
    let mut attaches: Vec<Vec<Spanned<Stmt>>> = ctx
        .segments
        .iter()
        .map(|seg| {
            seg.suspension
                .as_ref()
                .and_then(|susp| {
                    let stmts = ctx
                        .segments
                        .get(susp.next)
                        .map(|next| build_attach(&frame, susp, next))?;
                    if susp.fast_gated {
                        let cond = ex(Expr::Binary {
                            op: BinOp::Eq,
                            lhs: Box::new(member(susp.promise.clone(), "_state")),
                            rhs: Box::new(int_lit(0)),
                        });
                        Some(vec![mk_stmt(Stmt::If {
                            cond: IfCond::Expr(cond),
                            then: Block { attrs: Vec::new(), stmts },
                            otherwise: None,
                        })])
                    } else {
                        Some(stmts)
                    }
                })
                .unwrap_or_default()
        })
        .collect();
    let mut wraps: Vec<Option<(String, Spanned<Stmt>)>> = ctx
        .segments
        .iter()
        .map(|s| {
            s.handler.as_ref().map(|h| {
                let mut args: Vec<&str> = h.args.iter().map(String::as_str).collect();
                args.push(&h.ex_name);
                let call = ctx.call_segment_refs(h.catch, &args);
                (h.ex_name.clone(), call)
            })
        })
        .collect();
    for (i, seg) in ctx.segments.iter_mut().enumerate() {
        let in_try = seg.handler.is_some();
        if !settle_segment_returns(&mut seg.stmts, &frame, box_tag, in_try, seg.return_via.as_ref(), diags) {
            return Err(f);
        }
        if seg.suspension.is_none() && !seg.forked && implicit_int {
            if !stmts_diverge(&seg.stmts) {
                seg.stmts.push(mk_stmt(Stmt::Expr(frame_fulfill(&frame, int_lit(0), box_tag))));
            }
        }
        seg.stmts.extend(std::mem::take(&mut attaches[i]));
        if let Some((ex_name, catch_call)) = wraps[i].take() {
            let body = Block { attrs: Vec::new(), stmts: std::mem::take(&mut seg.stmts) };
            seg.stmts = vec![mk_stmt(Stmt::Try {
                body,
                catch: Some((ex_name.into(), Block { attrs: Vec::new(), stmts: vec![catch_call] })),
                finally: None,
            })];
        }
        trim_after_returns(&mut seg.stmts);
    }
    let mut decls = Vec::with_capacity(ctx.segments.len() + 2);
    decls.push(build_frame_class(&frame, t));
    decls.push(build_starter(f, &frame, t, &ctx.segments[0]));
    for seg in ctx.segments {
        decls.push(build_resume(&frame, seg));
    }
    let count = decls.len();
    let span = module.decls[pos].span;
    let mut all = module.decls.to_vec();
    all.splice(pos..pos + 1, decls.into_iter().map(std::sync::Arc::new));
    std::sync::Arc::make_mut(&mut all[pos + 1]).span = span;
    module.decls = std::sync::Arc::from(all);
    Ok(count)
}

fn empty_fn_decl() -> FnDecl {
    FnDecl {
        docs: empty_docs(),
        access: Access::Internal,
        name: String::new().into(),
        type_params: Vec::new(),
        params: Vec::new(),
        ret: None,
        throws: false,
        is_unsafe: false,
        is_async: true,
        is_static: false,
        is_test: false,
        is_bench: false,
        is_macro: false,
        body: FnBody::Block(Block { attrs: Vec::new(), stmts: Vec::new() }),
        attrs: Vec::new(),
    }
}

fn expand_promise_fn(
    module: &mut Module,
    pos: usize,
    out_name: Option<&str>,
    spawn: bool,
    diags: &mut Vec<Diagnostic>,
    alloc: &mut NameAllocator,
    _globals: &BTreeSet<Arc<str>>,
    fns: &FnSignatures,
) -> usize {
    let next = pos + 1;
    let span = module.decls[pos].span;
    let mut pre_types = TypeMap::new();
    if let Decl::Fn(fd) = &module.decls[pos].node {
        for p in &fd.params {
            pre_types.insert(p.name.clone(), p.ty.clone());
        }
    }
    let (fname, ret_opt, mut body) = match &mut module.decl_at_mut(pos).node {
        Decl::Fn(fd) => {
            let taken = std::mem::replace(
                &mut fd.body,
                FnBody::Block(Block { attrs: Vec::new(), stmts: Vec::new() }),
            );
            let body = match taken {
                FnBody::Block(b) => b,
                FnBody::Expr(e) => Block {
                    attrs: Vec::new(),
                    stmts: vec![mk_stmt(Stmt::Return(Some(*e)))],
                },
            };
            (fd.name.clone(), fd.ret.clone(), body)
        }
        _ => return next,
    };
    let restore_body = |module: &mut Module, body: Block| {
        if let Decl::Fn(fd) = &mut module.decl_at_mut(pos).node {
            fd.body = FnBody::Block(body);
        }
    };
    if is_void_ret(&ret_opt) {
        diags.push(
            Diagnostic::new(
                Code::E108,
                format!(
                    "async fn `{}` cannot return Void; declare a value type T (use Int for status codes)",
                    fname
                ),
            )
            .with_span(span),
        );
        restore_body(module, body);
        return next;
    }
    let implicit_int = ret_opt.is_none();
    let declared = ret_opt.unwrap_or_else(ty_int);
    let t = resolved_async_ret(&declared);
    hoist_await_returns(&mut body);
    if !check_await_positions_block(&body, diags) {
        restore_body(module, body);
        return next;
    }
    if !implicit_int && !block_diverges(&body) {
        diags.push(
            Diagnostic::new(
                Code::E108,
                format!(
                    "async fn `{}` may complete without returning a value, leaving its Promise unsettled; add a `return` on all paths",
                    fname
                ),
            )
            .with_span(span),
        );
        restore_body(module, body);
        return next;
    }
    let wr = "__wr";
    let box_tag = box_tag_for_promise(&declared);
    let entry_scalar = !spawn && is_scalar_exit_payload(&t);
    let box_tag = if entry_scalar { None } else { box_tag };
    collect_types_block(&body, &mut pre_types, fns);
    if spawn && v2_eligible(&body, &pre_types, fns) {
        let header = match std::mem::replace(
            &mut module.decl_at_mut(pos).node,
            Decl::Fn(empty_fn_decl()),
        ) {
            Decl::Fn(fd) => fd,
            _ => return next,
        };
        return match expand_v2(
            module,
            pos,
            header,
            &t,
            box_tag,
            body,
            implicit_int,
            diags,
            alloc,
            fns,
        ) {
            Ok(count) => pos + count,
            Err(header) => {
                module.decl_at_mut(pos).node = Decl::Fn(header);
                next
            }
        };
    }
    if !convert_returns_vec(&mut body.stmts, wr, !spawn, box_tag, diags) {
        restore_body(module, body);
        return next;
    }
    if implicit_int && !block_diverges(&body) {
        body.stmts.extend(fulfill_call(wr, int_lit(0), if entry_scalar { None } else { Some(0) }, !spawn));
    }
    let try_stmt = mk_stmt(Stmt::Try {
        body,
        catch: Some((
            "__er".into(),
            Block { attrs: Vec::new(), stmts: vec![reject_call(wr, ident("__er"))] },
        )),
        finally: None,
    });
    if !spawn {
        // Entry bodies run inline on the caller's thread so their prints
        // land in the caller's output buffer; the promise is settled
        // before `__wr.promise` is returned.
        inline_entry_body(module, pos, &fname, t, try_stmt, wr);
        return next;
    }
    let worker = ex(Expr::Closure {
        decay: false,
        is_async: false,
        params: Vec::new(),
        ret: Some(Box::new(Type {
            path: vec!["std.prelude.Void".into()],
            args: Vec::new(),
            nullable: false,
            fn_sig: None,
            tuple: Vec::new(),
            union: Vec::new(),        })),
        throws: false,
        body: FnBody::Block(Block { attrs: Vec::new(), stmts: vec![try_stmt] }),
    });
    let tok = "__tok";
    let spawn_call = call(
        ex(Expr::Member { base: Box::new(ident("Thread")), field: "spawn".into() }),
        vec![worker],
    );
    let spawn = mk_stmt(Stmt::Var {
        mutable: false,
        is_static: false,
        is_threadlocal: false,
        name: tok.into(),
        ty: None,
        value: spawn_call,
    });
    let guard = mk_stmt(Stmt::If {
        cond: IfCond::Expr(ex(Expr::Binary {
            op: BinOp::Lt,
            lhs: Box::new(ident(tok)),
            rhs: Box::new(int_lit(0)),
        })),
        then: Block {
            attrs: Vec::new(),
            stmts: vec![reject_call(
                wr,
                ex(Expr::Interp(vec![InterpPart::Text(
                    "async worker thread failed to spawn".to_string(),
                )])),
            )],
        },
        otherwise: None,
    });
    let with_resolvers = ex(Expr::Call {
        callee: Box::new(ex(Expr::Member {
            base: Box::new(ident(&promise_path())),
            field: "withResolvers".into(),
        })),
        type_args: vec![t.clone()],
        args: Vec::new(),
        trailing: None,
    });
    let outer = vec![
        mk_stmt(Stmt::Var {
            mutable: false,
            is_static: false,
            is_threadlocal: false,
            name: wr.into(),
            ty: None,
            value: with_resolvers,
        }),
        spawn,
        guard,
        mk_stmt(Stmt::Return(Some(ex(Expr::Member {
            base: Box::new(ident(wr)),
            field: "promise".into(),
        })))),
    ];
    let name = out_name.unwrap_or(&fname).to_string();
    if let Decl::Fn(fd) = &mut module.decl_at_mut(pos).node {
        fd.name = name.into();
        fd.is_async = false;
        fd.ret = Some(ty_promise(t));
        fd.body = FnBody::Block(Block { attrs: Vec::new(), stmts: outer });
    }
    next
}

fn inline_entry_body(
    module: &mut Module,
    pos: usize,
    fname: &str,
    t: Type,
    try_stmt: Spanned<Stmt>,
    wr: &str,
) {
    let with_resolvers = ex(Expr::Call {
        callee: Box::new(ex(Expr::Member {
            base: Box::new(ident(&promise_path())),
            field: "withResolvers".into(),
        })),
        type_args: vec![t.clone()],
        args: Vec::new(),
        trailing: None,
    });
    let outer = vec![
        mk_stmt(Stmt::Var {
            mutable: false,
            is_static: false,
            is_threadlocal: false,
            name: wr.into(),
            ty: None,
            value: with_resolvers,
        }),
        try_stmt,
        mk_stmt(Stmt::Return(Some(ex(Expr::Member {
            base: Box::new(ident(wr)),
            field: "promise".into(),
        })))),
    ];
    let name = format!("__{}_async", fname);
    if let Decl::Fn(fd) = &mut module.decl_at_mut(pos).node {
        fd.name = name.into();
        fd.is_async = false;
        fd.ret = Some(ty_promise(t));
        fd.body = FnBody::Block(Block { attrs: Vec::new(), stmts: outer });
    }
}

fn expand_entry_driver(module: &mut Module, entry: &str) {
    let inner = format!("__{entry}_async");
    if module.decls.iter().any(|d| match &d.node {
        Decl::Fn(f) if &*f.name == entry && !f.is_async => true,
        _ => false,
    }) {
        return;
    }
    let pos = match module.decls.iter().position(|d| match &d.node {
        Decl::Fn(f) if &*f.name == inner && !f.is_async => true,
        _ => false,
    }) {
        Some(i) => i,
        None => return,
    };
    let span = module.decls[pos].span;
    let scalar_exit = match &module.decls[pos].node {
        Decl::Fn(f) => f.ret.as_ref().and_then(promise_inner).is_some_and(|t| is_scalar_exit_payload(&t)),
        _ => false,
    };
    let pump = mk_stmt(Stmt::While {
        cond: ex(Expr::Unary {
            op: UnOp::Not,
            rhs: Box::new(ex(Expr::Call {
                callee: Box::new(ex(Expr::Member {
                    base: Box::new(ident("__p")),
                    field: "settled".into(),
                })),
                type_args: Vec::new(),
                args: Vec::new(),
                trailing: None,
            })),
        }),
        body: Block {
            attrs: Vec::new(),
            stmts: vec![
                mk_stmt(Stmt::Expr(call(
                    ident("__rnx_sched_drain"),
                    vec![int_lit(64)],
                ))),
                mk_stmt(Stmt::Expr(call(
                    ident("__rnx_sched_wait_activity"),
                    vec![int_lit(10)],
                ))),
            ],
        },
    });
    let rejected = mk_stmt(Stmt::If {
        cond: IfCond::Expr(ex(Expr::Binary {
            op: BinOp::Eq,
            lhs: Box::new(ex(Expr::Member { base: Box::new(ident("__p")), field: "_state".into() })),
            rhs: Box::new(int_lit(2)),
        })),
        then: Block {
            attrs: Vec::new(),
            stmts: vec![mk_stmt(Stmt::Return(Some(call(
                ident("std.async.reportUnhandled"),
                vec![
                    ex(Expr::Member { base: Box::new(ident("__p")), field: "_reason".into() }),
                    call(
                        ex(Expr::Member { base: Box::new(ident("__p")), field: "foreignHandle".into() }),
                        Vec::new(),
                    ),
                ],
            ))))],
        },
        otherwise: None,
    });
    let outcome = if scalar_exit {
        call(ident("__rnx_any_unbox"), vec![ex(Expr::Member { base: Box::new(ident("__p")), field: "_value".into() })])
    } else {
        int_lit(0)
    };
    let driver = Decl::Fn(FnDecl {
        docs: empty_docs(),
        access: Access::Internal,
        name: entry.into(),
        type_params: Vec::new(),
        params: Vec::new(),
        ret: Some(ty_int()),
        throws: false,
        is_unsafe: false,
        is_async: false,
        is_static: false,
        is_test: false,
        is_bench: false,
        is_macro: false,
        body: FnBody::Block(Block {
            attrs: Vec::new(),
            stmts: vec![
                mk_stmt(Stmt::Var {
                    mutable: false,
                    is_static: false,
                    is_threadlocal: false,
                    name: "__p".into(),
                    ty: None,
                    value: call(ident(&inner), Vec::new()),
                }),
                pump,
                rejected,
                mk_stmt(Stmt::Return(Some(outcome))),
            ],
        }),
        attrs: Vec::new(),
    });
    let mut decls = module.decls.to_vec();
    decls.insert(pos + 1, std::sync::Arc::new(sp(driver, span)));
    module.decls = std::sync::Arc::from(decls);
}

pub fn check_async_ret_types(module: &Module, files: &DeclFiles) -> Vec<Diagnostic> {
    let mut out = Vec::new();
    for decl in module.decls.iter() {
        let from = out.len();
        let file = decl_file(files, decl.span);
        if let Decl::Fn(f) = &decl.node {
            if !f.is_async {
                tag_new(&mut out, from, file);
                continue;
            }
            if is_void_ret(&f.ret) {
                out.push(
                    Diagnostic::new(
                        Code::E108,
                        format!(
                            "async fn `{}` cannot return Void; declare a value type T (use Int for status codes)",
                            f.name
                        ),
                    )
                    .with_span(decl.span),
                );
            }
        }
        tag_new(&mut out, from, file);
    }
    out
}

pub fn check_no_poll_decls(module: &Module, files: &DeclFiles) -> Vec<Diagnostic> {
    let mut out = Vec::new();
    for decl in module.decls.iter() {
        let from = out.len();
        let file = decl_file(files, decl.span);
        let name = match &decl.node {
            Decl::Enum { name, .. }
            | Decl::Class { name, .. }
            | Decl::Struct { name, .. }
            | Decl::Record { name, .. }
            | Decl::Interface { name, .. }
            | Decl::Trait { name, .. } => Some(name),
            _ => None,
        };
        if name.map(|n| &**n == "Poll").unwrap_or(false) {
            out.push(
                Diagnostic::new(
                    Code::E111,
                    "`Poll` was retired with the polling model; use `Promise` with `await` or `.wait()` instead",
                )
                .with_span(decl.span),
            );
        }
        tag_new(&mut out, from, file);
    }
    out
}

fn module_names(module: &Module) -> BTreeSet<Arc<str>> {
    let mut out = BTreeSet::new();
    for decl in module.decls.iter() {
        match &decl.node {
            Decl::Fn(f) => {
                out.insert(f.name.clone());
            }
            Decl::Class { name, .. }
            | Decl::Struct { name, .. }
            | Decl::Record { name, .. }
            | Decl::Enum { name, .. }
            | Decl::Trait { name, .. }
            | Decl::Interface { name, .. } => {
                out.insert(name.clone());
            }
            Decl::Const { name, .. } => {
                out.insert(name.clone());
            }
            _ => {}
        }
    }
    out
}

struct FreeVars {
    scopes: Vec<BTreeSet<Arc<str>>>,
    used: BTreeSet<Arc<str>>,
}

impl FreeVars {
    fn bound(&self, name: &str) -> bool {
        self.scopes.iter().any(|s| s.contains(name))
    }

    fn walk_fnbody(&mut self, body: &FnBody) {
        match body {
            FnBody::Block(b) => self.walk_block(b),
            FnBody::Expr(e) => self.walk_expr(&e.node),
        }
    }

    fn walk_block(&mut self, block: &Block) {
        self.scopes.push(BTreeSet::new());
        for s in &block.stmts {
            self.walk_stmt(&s.node);
        }
        self.scopes.pop();
    }

    fn walk_stmts_scoped(&mut self, stmts: &[Spanned<Stmt>]) {
        self.scopes.push(BTreeSet::new());
        for s in stmts {
            self.walk_stmt(&s.node);
        }
        self.scopes.pop();
    }

    fn walk_stmt(&mut self, s: &Stmt) {
        match s {
            Stmt::Var { name, value, .. } => {
                self.walk_expr(&value.node);
                if let Some(scope) = self.scopes.last_mut() {
                    scope.insert(name.clone());
                }
            }
            Stmt::DestructureTuple { names, value, .. }
            | Stmt::DestructureArray { names, value, .. } => {
                self.walk_expr(&value.node);
                if let Some(scope) = self.scopes.last_mut() {
                    scope.extend(names.iter().map(|n| n.clone()));
                }
            }
            Stmt::DestructureRecord { fields, rest, value, .. } => {
                self.walk_expr(&value.node);
                if let Some(scope) = self.scopes.last_mut() {
                    scope.extend(fields.iter().map(|(_, alias)| alias.clone()));
                    scope.extend(rest.iter().map(|r| r.clone()));
                }
            }
            Stmt::Assign { target, value, .. } => {
                self.walk_expr(&target.node);
                self.walk_expr(&value.node);
            }
            Stmt::Expr(e) | Stmt::Assert(e) | Stmt::Return(Some(e)) | Stmt::Throw(Some(e)) => {
                self.walk_expr(&e.node);
            }
            Stmt::If { cond, then, otherwise } => {
                match cond {
                    IfCond::Expr(e) | IfCond::Let { value: e, .. } => self.walk_expr(&e.node),
                }
                if let IfCond::Let { name, .. } = cond
                    && let Some(scope) = self.scopes.last_mut()
                {
                    scope.insert(name.clone());
                }
                self.walk_block(then);
                if let Some(otherwise) = otherwise {
                    match otherwise {
                        Else::Block(b) => self.walk_block(b),
                        Else::If(s) => self.walk_stmt(&s.node),
                    }
                }
            }
            Stmt::For { binding, iter, body } => {
                self.walk_expr(&iter.node);
                self.scopes.push(BTreeSet::new());
                match binding {
                    ForBinding::One(n) => {
                        if let Some(scope) = self.scopes.last_mut() {
                            scope.insert(n.clone());
                        }
                    }
                    ForBinding::Many(ns) => {
                        if let Some(scope) = self.scopes.last_mut() {
                            scope.extend(ns.iter().map(|n| n.clone()));
                        }
                    }
                }
                for st in &body.stmts {
                    self.walk_stmt(&st.node);
                }
                self.scopes.pop();
            }
            Stmt::While { cond, body } => {
                self.walk_expr(&cond.node);
                self.walk_block(body);
            }
            Stmt::DoWhile { body, cond } => {
                self.walk_block(body);
                self.walk_expr(&cond.node);
            }
            Stmt::Switch { scrutinee, cases, default } => {
                self.walk_expr(&scrutinee.node);
                for c in cases {
                    self.scopes.push(BTreeSet::new());
                    self.walk_pattern(&c.pattern);
                    if let Some(g) = &c.guard {
                        self.walk_expr(&g.node);
                    }
                    for st in &c.body {
                        self.walk_stmt(&st.node);
                    }
                    self.scopes.pop();
                }
                if let Some(d) = default {
                    self.walk_stmts_scoped(d);
                }
            }
            Stmt::Defer(b) | Stmt::UnsafeBlock(b) | Stmt::ArenaBlock { body: b, .. } => self.walk_block(b),
            Stmt::Guard { name, value, otherwise } => {
                self.walk_expr(&value.node);
                if let Some(scope) = self.scopes.last_mut() {
                    scope.insert(name.clone());
                }
                self.walk_block(otherwise);
            }
            Stmt::Try { body, catch, finally } => {
                self.walk_block(body);
                if let Some((name, b)) = catch {
                    self.scopes.push(BTreeSet::new());
                    if let Some(scope) = self.scopes.last_mut() {
                        scope.insert(name.clone());
                    }
                    for st in &b.stmts {
                        self.walk_stmt(&st.node);
                    }
                    self.scopes.pop();
                }
                if let Some(b) = finally {
                    self.walk_block(b);
                }
            }
            _ => {}
        }
    }

    fn walk_pattern(&mut self, pat: &Pattern) {
        match pat {
            Pattern::Literal(e) => match &e.node {
                Expr::Ident(_) => {}
                other => self.walk_expr(other),
            },
            Pattern::Range { lo, hi, .. } => {
                self.walk_expr(&lo.node);
                self.walk_expr(&hi.node);
            }
            Pattern::Enum { args, .. } => {
                for a in args {
                    self.walk_pattern(a);
                }
            }
            Pattern::Wildcard => {}
            Pattern::Is(_) => {}
        }
    }

    fn walk_expr(&mut self, e: &Expr) {
        match e {
            Expr::Ident(name) => {
                if !self.bound(name) {
                    self.used.insert(name.clone());
                }
            }
            Expr::Markup(m) => {
                if let Some(callee) = &m.callee {
                    self.walk_expr(&callee.node);
                }
                for attr in &m.attrs {
                    if let Some(v) = &attr.value {
                        self.walk_expr(&v.node);
                    }
                }
                for child in &m.children {
                    match child {
                        MarkupChild::Expr(x) | MarkupChild::Element(x) => self.walk_expr(&x.node),
                        MarkupChild::Text { .. } => {}
                    }
                }
            }
            Expr::Binary { lhs, rhs, .. } => {
                self.walk_expr(&lhs.node);
                self.walk_expr(&rhs.node);
            }
            Expr::Is { base, .. } => self.walk_expr(&base.node),
            Expr::Unary { rhs, .. } => self.walk_expr(&rhs.node),
            Expr::Postfix { expr, .. } => self.walk_expr(&expr.node),
            Expr::Ternary { cond, then, otherwise } => {
                self.walk_expr(&cond.node);
                self.walk_expr(&then.node);
                self.walk_expr(&otherwise.node);
            }
            Expr::Coalesce { lhs, rhs } => {
                self.walk_expr(&lhs.node);
                self.walk_expr(&rhs.node);
            }
            Expr::OptChain { base, .. } => self.walk_expr(&base.node),
            Expr::OptCall { base, args, .. } => {
                self.walk_expr(&base.node);
                for a in args {
                    self.walk_expr(&a.value.node);
                }
            }
            Expr::Range { lo, hi, .. } => {
                self.walk_expr(&lo.node);
                self.walk_expr(&hi.node);
            }
            Expr::Call { callee, args, trailing, .. } => {
                self.walk_expr(&callee.node);
                for a in args {
                    self.walk_expr(&a.value.node);
                }
                if let Some(b) = trailing {
                    self.walk_block(b);
                }
            }
            Expr::Index { base, index } => {
                self.walk_expr(&base.node);
                self.walk_expr(&index.node);
            }
            Expr::Member { base, .. } => self.walk_expr(&base.node),
            Expr::Interp(parts) => {
                for p in parts {
                    if let InterpPart::Expr(x) = p {
                        self.walk_expr(&x.node);
                    }
                }
            }
            Expr::Bytes(_) => {}
            Expr::Array(items) => {
                for i in items {
                    self.walk_expr(&i.expr.node);
                }
            }
            Expr::Tuple(items) => {
                for i in items {
                    self.walk_expr(&i.node);
                }
            }
            Expr::TupleGet { base, .. } => self.walk_expr(&base.node),
            Expr::Record(fields) => {
                for e in fields {
                    self.walk_expr(&e.value().node);
                }
            }
            Expr::MapLiteral(entries) => {
                for e in entries {
                    self.walk_expr(&e.value().node);
                }
            }
            Expr::Macro { args, .. } => {
                for a in args {
                    self.walk_expr(&a.node);
                }
            }
            Expr::Await(inner) | Expr::Propagate(inner) => self.walk_expr(&inner.node),
            Expr::Closure { params, body, .. } => {
                self.scopes.push(BTreeSet::new());
                if let Some(scope) = self.scopes.last_mut() {
                    scope.extend(params.iter().map(|p| p.name.clone()));
                }
                self.walk_fnbody(body);
                self.scopes.pop();
            }
            Expr::Switch { scrutinee, cases, default } => {
                self.walk_expr(&scrutinee.node);
                for c in cases {
                    self.scopes.push(BTreeSet::new());
                    self.walk_pattern(&c.pattern);
                    if let Some(g) = &c.guard {
                        self.walk_expr(&g.node);
                    }
                    match &c.body {
                        SwitchExprBody::Expr(x) => self.walk_expr(&x.node),
                        SwitchExprBody::Block(b) => {
                            for st in &b.stmts {
                                self.walk_stmt(&st.node);
                            }
                        }
                    }
                    self.scopes.pop();
                }
                if let Some(d) = default {
                    match d {
                        SwitchExprBody::Expr(x) => self.walk_expr(&x.node),
                        SwitchExprBody::Block(b) => {
                            self.scopes.push(BTreeSet::new());
                            for st in &b.stmts {
                                self.walk_stmt(&st.node);
                            }
                            self.scopes.pop();
                        }
                    }
                }
            }
            Expr::UnsafeBlock(b) => self.walk_block(b),
            _ => {}
        }
    }
}

struct ClosureLifter {
    counter: usize,
    lifted: usize,
    new_decls: Vec<std::sync::Arc<Spanned<Decl>>>,
    globals: BTreeSet<Arc<str>>,
}

impl ClosureLifter {
    fn lift_module(&mut self, module: &mut Module) {
        fn expr_hit_c(e: &Expr) -> bool {
            if matches!(e, Expr::Closure { is_async: true, .. }) {
                return true;
            }
            match e {
                Expr::Binary { lhs, rhs, .. } => expr_hit_c(&lhs.node) || expr_hit_c(&rhs.node),
                Expr::Is { base, .. } => expr_hit_c(&base.node),
                Expr::Unary { rhs, .. } => expr_hit_c(&rhs.node),
                Expr::Postfix { expr, .. } => expr_hit_c(&expr.node),
                Expr::Ternary { cond, then, otherwise } => {
                    expr_hit_c(&cond.node) || expr_hit_c(&then.node) || expr_hit_c(&otherwise.node)
                }
                Expr::Coalesce { lhs, rhs } => expr_hit_c(&lhs.node) || expr_hit_c(&rhs.node),
                Expr::OptChain { base, .. } => expr_hit_c(&base.node),
                Expr::OptCall { base, args, .. } => {
                    expr_hit_c(&base.node) || args.iter().any(|a| expr_hit_c(&a.value.node))
                }
                Expr::Range { lo, hi, .. } => expr_hit_c(&lo.node) || expr_hit_c(&hi.node),
                Expr::Call { callee, args, trailing, .. } => {
                    expr_hit_c(&callee.node)
                        || args.iter().any(|a| expr_hit_c(&a.value.node))
                        || trailing.as_ref().is_some_and(block_hit_c)
                }
                Expr::Index { base, index } => expr_hit_c(&base.node) || expr_hit_c(&index.node),
                Expr::Member { base, .. } => expr_hit_c(&base.node),
                Expr::Markup(m) => {
                    m.attrs.iter().any(|a| a.value.as_ref().is_some_and(|v| expr_hit_c(&v.node)))
                        || m.children.iter().any(|c| match c {
                            MarkupChild::Text { .. } => false,
                            MarkupChild::Expr(x) => expr_hit_c(&x.node),
                            MarkupChild::Element(x) => expr_hit_c(&x.node),
                        })
                }
                Expr::Interp(parts) => parts.iter().any(|p| match p {
                    InterpPart::Expr(x) => expr_hit_c(&x.node),
                    InterpPart::Text(_) => false,
                }),
                Expr::Array(items) => items.iter().any(|i| expr_hit_c(&i.expr.node)),
                Expr::Tuple(items) => items.iter().any(|i| expr_hit_c(&i.node)),
                Expr::TupleGet { base, .. } => expr_hit_c(&base.node),
                Expr::Record(fields) => fields.iter().any(|en| expr_hit_c(&en.value().node)),
                Expr::MapLiteral(entries) => entries.iter().any(|en| expr_hit_c(&en.value().node)),
                Expr::Macro { args, .. } => args.iter().any(|a| expr_hit_c(&a.node)),
                Expr::Await(inner) | Expr::Propagate(inner) => expr_hit_c(&inner.node),
                Expr::Closure { body, .. } => match body {
                    FnBody::Block(b) => block_hit_c(b),
                    FnBody::Expr(x) => expr_hit_c(&x.node),
                },
                Expr::Switch { scrutinee, cases, default } => {
                    expr_hit_c(&scrutinee.node)
                        || cases.iter().any(|c| {
                            c.guard.as_ref().is_some_and(|g| expr_hit_c(&g.node))
                                || match &c.body {
                                    SwitchExprBody::Expr(x) => expr_hit_c(&x.node),
                                    SwitchExprBody::Block(b) => block_hit_c(b),
                                }
                        })
                        || default.as_ref().is_some_and(|d| match d {
                            SwitchExprBody::Expr(x) => expr_hit_c(&x.node),
                            SwitchExprBody::Block(b) => block_hit_c(b),
                        })
                }
                Expr::UnsafeBlock(b) => block_hit_c(b),
                _ => false,
            }
        }
        fn block_hit_c(b: &Block) -> bool {
            b.stmts.iter().any(|s| stmt_hit_c(&s.node))
        }
        fn stmt_hit_c(s: &Stmt) -> bool {
            match s {
                Stmt::Var { value, .. } => expr_hit_c(&value.node),
                Stmt::DestructureTuple { value, .. }
                | Stmt::DestructureArray { value, .. }
                | Stmt::DestructureRecord { value, .. } => expr_hit_c(&value.node),
                Stmt::Assign { target, value, .. } => {
                    expr_hit_c(&target.node) || expr_hit_c(&value.node)
                }
                Stmt::Expr(x) | Stmt::Assert(x) => expr_hit_c(&x.node),
                Stmt::Return(Some(x)) | Stmt::Throw(Some(x)) => expr_hit_c(&x.node),
                Stmt::If { cond, then, otherwise } => {
                    let c = match cond {
                        IfCond::Expr(x) | IfCond::Let { value: x, .. } => expr_hit_c(&x.node),
                    };
                    c || block_hit_c(then)
                        || match otherwise {
                            Some(Else::Block(b)) => block_hit_c(b),
                            Some(Else::If(st)) => stmt_hit_c(&st.node),
                            None => false,
                        }
                }
                Stmt::For { iter, body, .. } => expr_hit_c(&iter.node) || block_hit_c(body),
                Stmt::While { cond, body } => expr_hit_c(&cond.node) || block_hit_c(body),
                Stmt::DoWhile { body, cond } => block_hit_c(body) || expr_hit_c(&cond.node),
                Stmt::Switch { scrutinee, cases, default } => {
                    expr_hit_c(&scrutinee.node)
                        || cases.iter().any(|c| {
                            c.guard.as_ref().is_some_and(|g| expr_hit_c(&g.node))
                                || c.body.iter().any(|st| stmt_hit_c(&st.node))
                        })
                        || default.as_ref().is_some_and(|d| d.iter().any(|st| stmt_hit_c(&st.node)))
                }
                Stmt::Defer(b) | Stmt::UnsafeBlock(b) | Stmt::ArenaBlock { body: b, .. } => block_hit_c(b),
                Stmt::Guard { value, otherwise, .. } => {
                    expr_hit_c(&value.node) || block_hit_c(otherwise)
                }
                Stmt::Try { body, catch, finally } => {
                    block_hit_c(body)
                        || catch.as_ref().is_some_and(|(_, b)| block_hit_c(b))
                        || finally.as_ref().is_some_and(block_hit_c)
                }
                _ => false,
            }
        }
        fn fnbody_hit_c(b: &FnBody) -> bool {
            match b {
                FnBody::Block(x) => block_hit_c(x),
                FnBody::Expr(x) => expr_hit_c(&x.node),
            }
        }
        fn decl_hit_c(d: &Decl) -> bool {
            match d {
                Decl::Fn(f) => fnbody_hit_c(&f.body),
                Decl::Const { value, .. } => expr_hit_c(&value.node),
                Decl::Class { members, .. }
                | Decl::Struct { members, .. }
                | Decl::Trait { members, .. }
                | Decl::Interface { members, .. }
                | Decl::Extension { members, .. } => members.iter().any(|m| match &m.node {
                    ClassMember::Method(f) => fnbody_hit_c(&f.body),
                    ClassMember::Init { body, .. } | ClassMember::Deinit(body) => block_hit_c(body),
                    _ => false,
                }),
                _ => false,
            }
        }
        for decl in std::sync::Arc::make_mut(&mut module.decls).iter_mut() {
            if matches!(
                &decl.node,
                Decl::Fn(_)
                    | Decl::Const { .. }
                    | Decl::Class { .. }
                    | Decl::Struct { .. }
                    | Decl::Trait { .. }
                    | Decl::Interface { .. }
                    | Decl::Extension { .. }
            ) {
                if std::sync::Arc::strong_count(decl) == 1 || decl_hit_c(&decl.node) {
                    self.lift_decl(std::sync::Arc::make_mut(decl));
                }
            }
        }
    }

    fn lift_decl(&mut self, decl: &mut Spanned<Decl>) {
        match &mut decl.node {
            Decl::Fn(f) => self.lift_fnbody(&mut f.body),
            Decl::Const { value, .. } => self.lift_expr(&mut value.node),
            Decl::Class { members, .. }
            | Decl::Struct { members, .. }
            | Decl::Trait { members, .. }
            | Decl::Interface { members, .. }
            | Decl::Extension { members, .. } => {
                for m in members {
                    self.lift_member(&mut m.node);
                }
            }
            _ => {}
        }
    }

    fn lift_member(&mut self, m: &mut ClassMember) {
        match m {
            ClassMember::Method(f) => self.lift_fnbody(&mut f.body),
            ClassMember::Init { body, .. } | ClassMember::Deinit(body) => self.lift_block(body),
            _ => {}
        }
    }

    fn lift_fnbody(&mut self, body: &mut FnBody) {
        match body {
            FnBody::Block(b) => self.lift_block(b),
            FnBody::Expr(e) => self.lift_expr(&mut e.node),
        }
    }

    fn lift_block(&mut self, block: &mut Block) {
        for s in &mut block.stmts {
            self.lift_stmt(&mut s.node);
        }
    }

    fn lift_stmt(&mut self, s: &mut Stmt) {
        match s {
            Stmt::Var { value, .. } => self.lift_expr(&mut value.node),
            Stmt::DestructureTuple { value, .. }
            | Stmt::DestructureArray { value, .. }
            | Stmt::DestructureRecord { value, .. } => self.lift_expr(&mut value.node),
            Stmt::Assign { target, value, .. } => {
                self.lift_expr(&mut target.node);
                self.lift_expr(&mut value.node);
            }
            Stmt::Expr(e) | Stmt::Assert(e) | Stmt::Return(Some(e)) | Stmt::Throw(Some(e)) => {
                self.lift_expr(&mut e.node);
            }
            Stmt::If { cond, then, otherwise } => {
                match cond {
                    IfCond::Expr(e) | IfCond::Let { value: e, .. } => self.lift_expr(&mut e.node),
                }
                self.lift_block(then);
                if let Some(otherwise) = otherwise {
                    match otherwise {
                        Else::Block(b) => self.lift_block(b),
                        Else::If(st) => self.lift_stmt(&mut st.node),
                    }
                }
            }
            Stmt::For { iter, body, .. } => {
                self.lift_expr(&mut iter.node);
                self.lift_block(body);
            }
            Stmt::While { cond, body } => {
                self.lift_expr(&mut cond.node);
                self.lift_block(body);
            }
            Stmt::DoWhile { body, cond } => {
                self.lift_block(body);
                self.lift_expr(&mut cond.node);
            }
            Stmt::Switch { scrutinee, cases, default } => {
                self.lift_expr(&mut scrutinee.node);
                for c in cases {
                    if let Some(g) = &mut c.guard {
                        self.lift_expr(&mut g.node);
                    }
                    for st in &mut c.body {
                        self.lift_stmt(&mut st.node);
                    }
                }
                if let Some(d) = default {
                    for st in d.iter_mut() {
                        self.lift_stmt(&mut st.node);
                    }
                }
            }
            Stmt::Defer(b) | Stmt::UnsafeBlock(b) | Stmt::ArenaBlock { body: b, .. } => self.lift_block(b),
            Stmt::Guard { value, otherwise, .. } => {
                self.lift_expr(&mut value.node);
                self.lift_block(otherwise);
            }
            Stmt::Try { body, catch, finally } => {
                self.lift_block(body);
                if let Some((_, b)) = catch {
                    self.lift_block(b);
                }
                if let Some(b) = finally {
                    self.lift_block(b);
                }
            }
            _ => {}
        }
    }

    fn lift_expr(&mut self, e: &mut Expr) {
        if matches!(e, Expr::Closure { is_async: true, .. }) {
            self.lift_one(e);
            return;
        }
        match e {
            Expr::Markup(m) => {
                if let Some(callee) = &mut m.callee {
                    self.lift_expr(&mut callee.node);
                }
                for attr in m.attrs.iter_mut() {
                    if let Some(v) = &mut attr.value {
                        self.lift_expr(&mut v.node);
                    }
                }
                for child in m.children.iter_mut() {
                    match child {
                        MarkupChild::Expr(x) | MarkupChild::Element(x) => self.lift_expr(&mut x.node),
                        MarkupChild::Text { .. } => {}
                    }
                }
            }
            Expr::Binary { lhs, rhs, .. } => {
                self.lift_expr(&mut lhs.node);
                self.lift_expr(&mut rhs.node);
            }
            Expr::Is { base, .. } => self.lift_expr(&mut base.node),
            Expr::Unary { rhs, .. } => self.lift_expr(&mut rhs.node),
            Expr::Postfix { expr, .. } => self.lift_expr(&mut expr.node),
            Expr::Ternary { cond, then, otherwise } => {
                self.lift_expr(&mut cond.node);
                self.lift_expr(&mut then.node);
                self.lift_expr(&mut otherwise.node);
            }
            Expr::Coalesce { lhs, rhs } => {
                self.lift_expr(&mut lhs.node);
                self.lift_expr(&mut rhs.node);
            }
            Expr::OptChain { base, .. } => self.lift_expr(&mut base.node),
            Expr::OptCall { base, args, .. } => {
                self.lift_expr(&mut base.node);
                for a in args {
                    self.lift_expr(&mut a.value.node);
                }
            }
            Expr::Range { lo, hi, .. } => {
                self.lift_expr(&mut lo.node);
                self.lift_expr(&mut hi.node);
            }
            Expr::Call { callee, args, trailing, .. } => {
                self.lift_expr(&mut callee.node);
                for a in args {
                    self.lift_expr(&mut a.value.node);
                }
                if let Some(b) = trailing {
                    self.lift_block(b);
                }
            }
            Expr::Index { base, index } => {
                self.lift_expr(&mut base.node);
                self.lift_expr(&mut index.node);
            }
            Expr::Member { base, .. } => self.lift_expr(&mut base.node),
            Expr::Interp(parts) => {
                for p in parts {
                    if let InterpPart::Expr(x) = p {
                        self.lift_expr(&mut x.node);
                    }
                }
            }
            Expr::Bytes(_) => {}
            Expr::Array(items) => {
                for i in items {
                    self.lift_expr(&mut i.expr.node);
                }
            }
            Expr::Tuple(items) => {
                for i in items {
                    self.lift_expr(&mut i.node);
                }
            }
            Expr::TupleGet { base, .. } => self.lift_expr(&mut base.node),
            Expr::Record(fields) => {
                for e in fields {
                    self.lift_expr(&mut e.value_mut().node);
                }
            }
            Expr::MapLiteral(entries) => {
                for e in entries {
                    self.lift_expr(&mut e.value_mut().node);
                }
            }
            Expr::Macro { args, .. } => {
                for a in args {
                    self.lift_expr(&mut a.node);
                }
            }
            Expr::Await(inner) | Expr::Propagate(inner) => self.lift_expr(&mut inner.node),
            Expr::Closure { body, .. } => match body {
                FnBody::Block(b) => self.lift_block(b),
                FnBody::Expr(x) => self.lift_expr(&mut x.node),
            },
            Expr::Switch { scrutinee, cases, default } => {
                self.lift_expr(&mut scrutinee.node);
                for c in cases {
                    if let Some(g) = &mut c.guard {
                        self.lift_expr(&mut g.node);
                    }
                    match &mut c.body {
                        SwitchExprBody::Expr(x) => self.lift_expr(&mut x.node),
                        SwitchExprBody::Block(b) => {
                            for st in &mut b.stmts {
                                self.lift_stmt(&mut st.node);
                            }
                        }
                    }
                }
                if let Some(d) = default {
                    match d {
                        SwitchExprBody::Expr(x) => self.lift_expr(&mut x.node),
                        SwitchExprBody::Block(b) => {
                            for st in &mut b.stmts {
                                self.lift_stmt(&mut st.node);
                            }
                        }
                    }
                }
            }
            Expr::UnsafeBlock(b) => self.lift_block(b),
            _ => {}
        }
    }

    fn lift_one(&mut self, slot: &mut Expr) {
        let (params, ret, body) = match std::mem::replace(slot, Expr::Null) {
            Expr::Closure { params, ret, body, .. } => (params, ret, body),
            other => {
                *slot = other;
                return;
            }
        };
        let mut fv = FreeVars { scopes: vec![BTreeSet::new()], used: BTreeSet::new() };
        if let Some(scope) = fv.scopes.last_mut() {
            scope.extend(params.iter().map(|p| p.name.clone()));
        }
        fv.walk_fnbody(&body);
        let caps: Vec<Arc<str>> = fv
            .used
            .into_iter()
            .filter(|n| {
                !self.globals.contains(n)
                    && !LIFT_BUILTINS.contains(&&**n)
                    && !crate::prelude::provides(n)
            })
            .collect();
        let name = format!("__rnx_async_lam_{}", self.counter);
        self.counter += 1;
        let mut lam_params = params.clone();
        for c in &caps {
            lam_params.push(Param {
                name: (&**c).into(),
                span: Z,
                ty: None,
                default: None,
                promote: false,
                by_ref: false,
                by_mut: false,
            });
        }
        let fwd: Vec<Spanned<Expr>> = params
            .iter()
            .map(|p| ident(&p.name))
            .chain(caps.iter().map(|c| ident(c)))
            .collect();
        *slot = Expr::Closure {
            decay: false,
            is_async: false,
            params,
            ret: None,
            throws: false,
            body: FnBody::Expr(Box::new(call(ident(&name), fwd))),
        };
        self.new_decls.push(std::sync::Arc::new(sp(
            Decl::Fn(FnDecl {
                docs: empty_docs(),
                access: Access::Internal,
                name: name.into(),
                type_params: Vec::new(),
                params: lam_params,
                ret: ret.map(|t| *t),
                throws: false,
                is_unsafe: false,
                is_async: true,
                is_static: false,
                is_test: false,
                is_bench: false,
                is_macro: false,
                body,
                attrs: Vec::new(),
            }),
            Z,
        )));
        self.lifted += 1;
    }
}

fn lift_async_closures(module: &mut Module) {
    let mut lifter = ClosureLifter {
        counter: 0,
        lifted: 0,
        new_decls: Vec::new(),
        globals: module_names(module),
    };
    lifter.lift_module(module);
    loop {
        if lifter.new_decls.is_empty() {
            break;
        }
        let mut batch = std::mem::take(&mut lifter.new_decls);
        for decl in &batch {
            if let Decl::Fn(f) = &decl.node {
                lifter.globals.insert(f.name.clone());
            }
        }
        for decl in &mut batch {
            lifter.lift_decl(std::sync::Arc::make_mut(decl));
        }
        let mut decls = module.decls.to_vec();
        decls.append(&mut batch);
        module.decls = std::sync::Arc::from(decls);
    }
}

fn hoist_await_returns(body: &mut Block) {
    let mut out: Vec<Spanned<Stmt>> = Vec::with_capacity(body.stmts.len());
    let mut n = 0usize;
    for s in std::mem::take(&mut body.stmts) {
        match s.node {
            Stmt::Return(Some(e)) if expr_has_await(&e.node) => {
                let name = format!("__ret{n}");
                n += 1;
                out.push(mk_stmt(Stmt::Var {
                    mutable: true,
                    is_static: false,
                    is_threadlocal: false,
                    name: name.clone().into(),
                    ty: None,
                    value: e,
                }));
                out.push(mk_stmt(Stmt::Return(Some(ident(&name)))));
            }
            other => out.push(sp(other, s.span)),
        }
    }
    body.stmts = out;
}

pub fn check_await_outside_async(module: &Module, files: &DeclFiles) -> Vec<Diagnostic> {
    let mut out = Vec::new();
    for decl in module.decls.iter() {
        let from = out.len();
        let file = decl_file(files, decl.span);
        match &decl.node {
            Decl::Fn(f) if !f.is_async => {
                let mut found = Vec::new();
                match &f.body {
                    FnBody::Block(b) => {
                        if block_has_await(b) {
                            found.push(decl.span);
                        }
                    }
                    FnBody::Expr(e) => {
                        if expr_has_await(&e.node) {
                            found.push(e.span);
                        }
                    }
                }
                for span in found {
                    out.push(
                        Diagnostic::new(Code::E109, "await is only valid inside async functions")
                            .with_span(span),
                    );
                }
            }
            Decl::Class { members, .. }
            | Decl::Struct { members, .. }
            | Decl::Trait { members, .. } => {
                for m in members {
                    match &m.node {
                        ClassMember::Method(f) if !f.is_async => {
                            let hit = match &f.body {
                                FnBody::Block(b) => block_has_await(b),
                                FnBody::Expr(e) => expr_has_await(&e.node),
                            };
                            if hit {
                                out.push(
                                    Diagnostic::new(
                                        Code::E109,
                                        "await is only valid inside async functions",
                                    )
                                    .with_span(m.span),
                                );
                            }
                        }
                        ClassMember::Init { body, .. } | ClassMember::Deinit(body) => {
                            if block_has_await(body) {
                                out.push(
                                    Diagnostic::new(
                                        Code::E109,
                                        "await is only valid inside async functions",
                                    )
                                    .with_span(m.span),
                                );
                            }
                        }
                        _ => {}
                    }
                }
            }
            _ => {}
        }
        tag_new(&mut out, from, file);
    }
    out
}

fn expr_has_sync_wait(e: &Expr) -> bool {
    match e {
        Expr::Markup(m) => {
            m.attrs.iter().any(|a| a.value.as_ref().is_some_and(|v| expr_has_sync_wait(&v.node)))
                || m.children.iter().any(|c| match c {
                    MarkupChild::Text { .. } => false,
                    MarkupChild::Expr(x) => expr_has_sync_wait(&x.node),
                    MarkupChild::Element(x) => expr_has_sync_wait(&x.node),
                })
        }
        Expr::Call { callee, args, trailing, .. } => {
            if args.is_empty() && trailing.is_none() {
                if let Expr::Member { field, .. } = &callee.node {
                    if &**field == "wait" {
                        return true;
                    }
                }
            }
            expr_has_sync_wait(&callee.node)
                || args.iter().any(|a| expr_has_sync_wait(&a.value.node))
                || trailing.as_ref().map(block_has_sync_wait).unwrap_or(false)
        }
        Expr::Closure { is_async: false, .. } => false,
        Expr::Closure { body, .. } => match body {
            FnBody::Block(b) => block_has_sync_wait(b),
            FnBody::Expr(x) => expr_has_sync_wait(&x.node),
        },
        Expr::Binary { lhs, rhs, .. } => {
            expr_has_sync_wait(&lhs.node) || expr_has_sync_wait(&rhs.node)
        }
        Expr::Is { base, .. } => expr_has_sync_wait(&base.node),
        Expr::Unary { rhs, .. } => expr_has_sync_wait(&rhs.node),
        Expr::Postfix { expr, .. } => expr_has_sync_wait(&expr.node),
        Expr::Ternary { cond, then, otherwise } => {
            expr_has_sync_wait(&cond.node)
                || expr_has_sync_wait(&then.node)
                || expr_has_sync_wait(&otherwise.node)
        }
        Expr::Coalesce { lhs, rhs } => {
            expr_has_sync_wait(&lhs.node) || expr_has_sync_wait(&rhs.node)
        }
        Expr::OptChain { base, .. } => expr_has_sync_wait(&base.node),
        Expr::OptCall { base, args, .. } => {
            expr_has_sync_wait(&base.node)
                || args.iter().any(|a| expr_has_sync_wait(&a.value.node))
        }
        Expr::Range { lo, hi, .. } => {
            expr_has_sync_wait(&lo.node) || expr_has_sync_wait(&hi.node)
        }
        Expr::Index { base, index } => {
            expr_has_sync_wait(&base.node) || expr_has_sync_wait(&index.node)
        }
        Expr::Member { base, .. } => expr_has_sync_wait(&base.node),
        Expr::Interp(parts) => parts.iter().any(|x| match x {
            InterpPart::Expr(x) => expr_has_sync_wait(&x.node),
            _ => false,
        }),
        Expr::Bytes(_) => false,
        Expr::Array(items) => items.iter().any(|i| expr_has_sync_wait(&i.expr.node)),
        Expr::Record(fields) => fields.iter().any(|e| expr_has_sync_wait(&e.value().node)),
        Expr::MapLiteral(entries) => entries.iter().any(|e| expr_has_sync_wait(&e.value().node)),
        Expr::Macro { args, .. } => args.iter().any(|a| expr_has_sync_wait(&a.node)),
        Expr::UnsafeBlock(b) => block_has_sync_wait(b),
        Expr::Await(inner) | Expr::Propagate(inner) => expr_has_sync_wait(&inner.node),
        Expr::Tuple(items) => items.iter().any(|i| expr_has_sync_wait(&i.node)),
        Expr::TupleGet { base, .. } => expr_has_sync_wait(&base.node),
        Expr::Switch { scrutinee, cases, default } => {
            expr_has_sync_wait(&scrutinee.node)
                || cases.iter().any(|c| {
                    c.guard.as_ref().map(|g| expr_has_sync_wait(&g.node)).unwrap_or(false)
                        || match &c.body {
                            SwitchExprBody::Expr(e) => expr_has_sync_wait(&e.node),
                            SwitchExprBody::Block(b) => block_has_sync_wait(b),
                        }
                })
                || default.as_ref().map(|d| match d {
                    SwitchExprBody::Expr(e) => expr_has_sync_wait(&e.node),
                    SwitchExprBody::Block(b) => block_has_sync_wait(b),
                }).unwrap_or(false)
        }
        _ => false,
    }
}

fn block_has_sync_wait(b: &Block) -> bool {
    b.stmts.iter().any(|s| stmt_has_sync_wait(&s.node))
}

fn stmt_has_sync_wait(s: &Stmt) -> bool {
    match s {
        Stmt::Var { value, .. } => expr_has_sync_wait(&value.node),
        Stmt::Assign { target, value, .. } => {
            expr_has_sync_wait(&target.node) || expr_has_sync_wait(&value.node)
        }
        Stmt::Expr(e) | Stmt::Assert(e) | Stmt::Return(Some(e)) | Stmt::Throw(Some(e)) => {
            expr_has_sync_wait(&e.node)
        }
        Stmt::If { cond, then, otherwise } => {
            let c = match cond {
                IfCond::Expr(e) => expr_has_sync_wait(&e.node),
                IfCond::Let { value, .. } => expr_has_sync_wait(&value.node),
            };
            c || block_has_sync_wait(then)
                || otherwise.as_ref().map(else_has_sync_wait).unwrap_or(false)
        }
        Stmt::While { cond, body } | Stmt::DoWhile { cond, body } => {
            expr_has_sync_wait(&cond.node) || block_has_sync_wait(body)
        }
        Stmt::For { iter, body, .. } => {
            expr_has_sync_wait(&iter.node) || block_has_sync_wait(body)
        }
        Stmt::Switch { scrutinee, cases, default } => {
            expr_has_sync_wait(&scrutinee.node)
                || cases.iter().any(|c| {
                    c.guard.as_ref().map(|g| expr_has_sync_wait(&g.node)).unwrap_or(false)
                        || c.body.iter().any(|x| stmt_has_sync_wait(&x.node))
                })
                || default.as_ref().map(|d| d.iter().any(|x| stmt_has_sync_wait(&x.node))).unwrap_or(false)
        }
        Stmt::Defer(b) | Stmt::UnsafeBlock(b) | Stmt::ArenaBlock { body: b, .. } => block_has_sync_wait(b),
        Stmt::Slot { body, .. } => block_has_sync_wait(body),
        Stmt::Spread { value, .. } => expr_has_sync_wait(&value.node),
        Stmt::Guard { value, otherwise, .. } => {
            expr_has_sync_wait(&value.node) || block_has_sync_wait(otherwise)
        }
        Stmt::Try { body, catch, finally } => {
            block_has_sync_wait(body)
                || catch.as_ref().map(|(_, b)| block_has_sync_wait(b)).unwrap_or(false)
                || finally.as_ref().map(block_has_sync_wait).unwrap_or(false)
        }
        _ => false,
    }
}

fn else_has_sync_wait(e: &Else) -> bool {
    match e {
        Else::Block(b) => block_has_sync_wait(b),
        Else::If(s) => stmt_has_sync_wait(&s.node),
    }
}

fn body_has_sync_wait(body: &FnBody) -> bool {
    match body {
        FnBody::Block(b) => block_has_sync_wait(b),
        FnBody::Expr(e) => expr_has_sync_wait(&e.node),
    }
}

pub fn check_wait_inside_async(module: &Module, files: &DeclFiles) -> Vec<Diagnostic> {
    let mut out = Vec::new();
    let hit = |span: Span, current: &Option<std::path::PathBuf>, out: &mut Vec<Diagnostic>| {
        let mut d = Diagnostic::new(
            Code::E108,
            "Synchronous wait() cannot be invoked from an async function; use 'await' instead",
        )
        .with_span(span);
        if let Some(f) = current.clone()
            && d.file.is_none()
        {
            d.file = Some(f);
        }
        out.push(d);
    };
    for decl in module.decls.iter() {
        let current = decl_file(files, decl.span);
        match &decl.node {
            Decl::Fn(f) if f.is_async => {
                if body_has_sync_wait(&f.body) {
                    hit(decl.span, &current, &mut out);
                }
            }
            Decl::Class { members, .. }
            | Decl::Struct { members, .. }
            | Decl::Trait { members, .. } => {
                for m in members {
                    match &m.node {
                        ClassMember::Method(f) if f.is_async => {
                            if body_has_sync_wait(&f.body) {
                                hit(m.span, &current, &mut out);
                            }
                        }
                        _ => {}
                    }
                }
            }
            _ => {}
        }
    }
    out
}

