use super::*;

pub(super) fn infer_closure_ret(
    body: &A::FnBody,
    params: &[A::Param],
    hints: &[LirType],
    resolve: &dyn Fn(&str) -> Option<LirType>,
) -> Option<LirType> {
    match body {
        A::FnBody::Block(_) => None,
        A::FnBody::Expr(e) => infer_simple(&e.node, params, hints, resolve),
    }
}

pub(super) fn infer_simple(
    e: &A::Expr,
    params: &[A::Param],
    hints: &[LirType],
    resolve: &dyn Fn(&str) -> Option<LirType>,
) -> Option<LirType> {
    match e {
        A::Expr::Int(_) => Some(LirType::I64),
        A::Expr::UInt(_) => Some(LirType::U64),
        A::Expr::Float(_) => Some(LirType::F64(FloatKind::Strict)),
        A::Expr::Bool(_) => Some(LirType::Bool),
        A::Expr::Interp(_) => Some(LirType::Str),
        A::Expr::Null => None,
        A::Expr::Array(_) | A::Expr::Bytes(_) => Some(LirType::Array(Arc::new(LirType::Any))),
        A::Expr::Ident(n) => params
            .iter()
            .position(|p| &p.name == n)
            .and_then(|i| {
                params[i]
                    .ty
                    .as_ref()
                    .map(|t| map_ty(t))
                    .or_else(|| hints.get(i).cloned())
            })
            .filter(|t| *t != LirType::Any)
            .or_else(|| resolve(n)),
        A::Expr::Binary { op, lhs, rhs } => match op {
            A::BinOp::Eq
            | A::BinOp::NotEq
            | A::BinOp::Lt
            | A::BinOp::LtEq
            | A::BinOp::Gt
            | A::BinOp::GtEq
            | A::BinOp::And
            | A::BinOp::Or => Some(LirType::Bool),
            _ => match (
                infer_simple(&lhs.node, params, hints, resolve),
                infer_simple(&rhs.node, params, hints, resolve),
            ) {
                (Some(LirType::F32(_)), Some(LirType::F32(_))) => {
                    Some(LirType::F32(FloatKind::Strict))
                }
                (Some(LirType::F64(_)), _) | (_, Some(LirType::F64(_))) => {
                    Some(LirType::F64(FloatKind::Strict))
                }
                (Some(LirType::I64), Some(LirType::I64)) => Some(LirType::I64),
                (Some(LirType::Bool), Some(LirType::Bool)) => Some(LirType::Bool),
                (Some(LirType::Str), Some(LirType::Str)) => Some(LirType::Str),
                _ => None,
            },
        },
        A::Expr::Unary { rhs, .. } => infer_simple(&rhs.node, params, hints, resolve),
        A::Expr::Postfix { expr, .. } => infer_simple(&expr.node, params, hints, resolve),
        A::Expr::Ternary { then, .. } => infer_simple(&then.node, params, hints, resolve),
        A::Expr::Cast { ty, .. } => Some(map_ty(ty)),
        A::Expr::Call { callee, .. } => match &callee.node {
            A::Expr::Member { base, field } => {
                let base_ty = infer_simple(&base.node, params, hints, resolve)?;
                if matches!(base_ty, LirType::I64 | LirType::F64(_) | LirType::F32(_) | LirType::Bool)
                    && &**field == "toString"
                {
                    return Some(LirType::Str);
                }
                let want = match base_ty {
                    LirType::Str => "String",
                    LirType::Array(_) => "Array",
                    _ => return None,
                };
                match (want, &**field) {
                    ("String", "length")
                    | ("String", "len")
                    | ("String", "indexOf")
                    | ("String", "charCodeAt") => Some(LirType::I64),
                    ("String", "trim") | ("String", "concat") | ("String", "slice") => {
                        Some(LirType::Str)
                    }
                    ("Array", "length") | ("Array", "len") => Some(LirType::I64),
                    _ => None,
                }
            }
            _ => None,
        },
        _ => None,
    }
}

pub(super) fn closure_free_vars(body: &A::FnBody, params: &[A::Param]) -> BTreeSet<String> {
    let mut bound: BTreeSet<String> = params.iter().map(|p| p.name.to_string()).collect();
    let mut used = BTreeSet::new();
    let mut journal: Vec<String> = Vec::new();
    for p in params {
        if let Some(d) = p.default.as_ref() {
            free_expr(&d.node, &mut bound, &mut journal, &mut used);
        }
    }
    match body {
        A::FnBody::Block(b) => free_block(b, &mut bound, &mut journal, &mut used),
        A::FnBody::Expr(e) => free_expr(&e.node, &mut bound, &mut journal, &mut used),
    }
    for p in params {
        used.remove(&*p.name);
    }
    used
}

fn bind(bound: &mut BTreeSet<String>, journal: &mut Vec<String>, name: String) {
    if !bound.contains(&name) {
        bound.insert(name.clone());
        journal.push(name);
    }
}

fn drain_from(bound: &mut BTreeSet<String>, journal: &mut Vec<String>, mark: usize) {
    for n in journal.drain(mark..) {
        bound.remove(&n);
    }
}

fn scoped_block(
    b: &A::Block,
    bound: &mut BTreeSet<String>,
    journal: &mut Vec<String>,
    used: &mut BTreeSet<String>,
) {
    let mark = journal.len();
    free_block(b, bound, journal, used);
    drain_from(bound, journal, mark);
}

pub(super) fn free_block(
    b: &A::Block,
    bound: &mut BTreeSet<String>,
    journal: &mut Vec<String>,
    used: &mut BTreeSet<String>,
) {
    for s in &b.stmts {
        free_stmt(&s.node, bound, journal, used);
    }
}

pub(super) fn free_else(
    e: &A::Else,
    bound: &mut BTreeSet<String>,
    journal: &mut Vec<String>,
    used: &mut BTreeSet<String>,
) {
    match e {
        A::Else::Block(b) => scoped_block(b, bound, journal, used),
        A::Else::If(s) => free_stmt(&s.node, bound, journal, used),
    }
}

pub(super) fn free_pattern_binds(pat: &A::Pattern, out: &mut Vec<String>) {
    match pat {
        A::Pattern::Literal(e) => {
            if let A::Expr::Ident(n) = &e.node {
                out.push(n.to_string());
            }
        }
        A::Pattern::Range { .. } => {}
        A::Pattern::Is(_) | A::Pattern::Wildcard => {}
        A::Pattern::Enum { args, .. } => {
            for a in args {
                free_pattern_binds(a, out);
            }
        }
    }
}

pub(super) fn free_pattern_uses(
    pat: &A::Pattern,
    bound: &mut BTreeSet<String>,
    journal: &mut Vec<String>,
    used: &mut BTreeSet<String>,
) {
    match pat {
        A::Pattern::Literal(e) => {
            if !matches!(&e.node, A::Expr::Ident(_)) {
                free_expr(&e.node, bound, journal, used);
            }
        }
        A::Pattern::Range { lo, hi, .. } => {
            free_expr(&lo.node, bound, journal, used);
            free_expr(&hi.node, bound, journal, used);
        }
        A::Pattern::Enum { args, .. } => {
            for a in args {
                free_pattern_uses(a, bound, journal, used);
            }
        }
        A::Pattern::Is(_) | A::Pattern::Wildcard => {}
    }
}

pub(super) fn free_stmt(
    s: &A::Stmt,
    bound: &mut BTreeSet<String>,
    journal: &mut Vec<String>,
    used: &mut BTreeSet<String>,
) {
    match s {
        A::Stmt::Var { name, value, .. } => {
            free_expr(&value.node, bound, journal, used);
            bind(bound, journal, name.to_string());
        }
        A::Stmt::DestructureTuple { names, value, .. } => {
            free_expr(&value.node, bound, journal, used);
            for n in names {
                bind(bound, journal, n.to_string());
            }
        }
        A::Stmt::DestructureRecord {
            fields,
            rest,
            value,
            ..
        } => {
            free_expr(&value.node, bound, journal, used);
            for (_, local) in fields {
                bind(bound, journal, local.to_string());
            }
            if let Some(r) = rest {
                bind(bound, journal, r.to_string());
            }
        }
        A::Stmt::DestructureArray {
            names, rest, value, ..
        } => {
            free_expr(&value.node, bound, journal, used);
            for n in names.iter().chain(rest.iter()) {
                bind(bound, journal, n.to_string());
            }
        }
        A::Stmt::Assign { target, value, .. } => {
            free_expr(&target.node, bound, journal, used);
            free_expr(&value.node, bound, journal, used);
        }
        A::Stmt::Expr(e) | A::Stmt::Assert(e) => free_expr(&e.node, bound, journal, used),
        A::Stmt::If {
            cond,
            then,
            otherwise,
        } => {
            match cond {
                A::IfCond::Expr(e) => free_expr(&e.node, bound, journal, used),
                A::IfCond::Let { name, value } => {
                    free_expr(&value.node, bound, journal, used);
                    let mark = journal.len();
                    bind(bound, journal, name.to_string());
                    free_block(then, bound, journal, used);
                    drain_from(bound, journal, mark);
                    if let Some(el) = otherwise {
                        free_else(el, bound, journal, used);
                    }
                    return;
                }
            }
            scoped_block(then, bound, journal, used);
            if let Some(el) = otherwise {
                free_else(el, bound, journal, used);
            }
        }
        A::Stmt::For {
            binding,
            iter,
            body,
        } => {
            free_expr(&iter.node, bound, journal, used);
            let mark = journal.len();
            match binding {
                A::ForBinding::One(n) => bind(bound, journal, n.to_string()),
                A::ForBinding::Many(ns) => {
                    for n in ns {
                        bind(bound, journal, n.to_string());
                    }
                }
            }
            free_block(body, bound, journal, used);
            drain_from(bound, journal, mark);
        }
        A::Stmt::While { cond, body } => {
            free_expr(&cond.node, bound, journal, used);
            scoped_block(body, bound, journal, used);
        }
        A::Stmt::DoWhile { body, cond } => {
            scoped_block(body, bound, journal, used);
            free_expr(&cond.node, bound, journal, used);
        }
        A::Stmt::Switch {
            scrutinee,
            cases,
            default,
        } => {
            free_expr(&scrutinee.node, bound, journal, used);
            for c in cases {
                let mut binds = Vec::new();
                free_pattern_binds(&c.pattern, &mut binds);
                free_pattern_uses(&c.pattern, bound, journal, used);
                let mark = journal.len();
                for b in binds {
                    bind(bound, journal, b);
                }
                if let Some(g) = c.guard.as_ref() {
                    free_expr(&g.node, bound, journal, used);
                }
                for st in &c.body {
                    free_stmt(&st.node, bound, journal, used);
                }
                drain_from(bound, journal, mark);
            }
            if let Some(stmts) = default {
                let mark = journal.len();
                for st in stmts {
                    free_stmt(&st.node, bound, journal, used);
                }
                drain_from(bound, journal, mark);
            }
        }
        A::Stmt::Return(e) => {
            if let Some(e) = e {
                free_expr(&e.node, bound, journal, used);
            }
        }
        A::Stmt::Defer(b) | A::Stmt::UnsafeBlock(b) => scoped_block(b, bound, journal, used),
        A::Stmt::ArenaBlock { arena, body } => {
            free_expr(&arena.node, bound, journal, used);
            scoped_block(body, bound, journal, used);
        }
        A::Stmt::Guard {
            name,
            value,
            otherwise,
        } => {
            free_expr(&value.node, bound, journal, used);
            let mark = journal.len();
            bind(bound, journal, name.to_string());
            free_block(otherwise, bound, journal, used);
            drain_from(bound, journal, mark);
            bind(bound, journal, name.to_string());
        }
        A::Stmt::Try {
            body,
            catch,
            finally,
        } => {
            scoped_block(body, bound, journal, used);
            if let Some((name, block)) = catch {
                let mark = journal.len();
                bind(bound, journal, name.to_string());
                free_block(block, bound, journal, used);
                drain_from(bound, journal, mark);
            }
            if let Some(b) = finally {
                scoped_block(b, bound, journal, used);
            }
        }
        A::Stmt::Throw(e) => {
            if let Some(e) = e {
                free_expr(&e.node, bound, journal, used);
            }
        }
        A::Stmt::Slot { body, .. } => free_block(body, bound, journal, used),
        A::Stmt::Spread { value, .. } => free_expr(&value.node, bound, journal, used),
        A::Stmt::Break
        | A::Stmt::Continue
        | A::Stmt::Fallthrough
        | A::Stmt::Pass
        | A::Stmt::Empty => {}
    }
}

pub(super) fn free_expr(
    e: &A::Expr,
    bound: &mut BTreeSet<String>,
    journal: &mut Vec<String>,
    used: &mut BTreeSet<String>,
) {
    match e {
        A::Expr::Is { base, .. } => {
            free_expr(&base.node, bound, journal, used);
            return;
        }
        A::Expr::Ident(n) => {
            if !bound.contains(&**n) {
                used.insert(n.to_string());
            }
        }
        A::Expr::This => {}
        A::Expr::Super => {}
        A::Expr::Bool(_) | A::Expr::Null | A::Expr::Int(_) | A::Expr::UInt(_) | A::Expr::Float(_) | A::Expr::RegexLit { .. } => {}
        A::Expr::Markup(m) => {
            if let Some(callee) = &m.callee {
                free_expr(&callee.node, bound, journal, used);
            }
            for attr in &m.attrs {
                if let Some(v) = &attr.value {
                    free_expr(&v.node, bound, journal, used);
                }
            }
            for child in &m.children {
                match child {
                    A::MarkupChild::Expr(x) | A::MarkupChild::Element(x) => {
                        free_expr(&x.node, bound, journal, used)
                    }
                    A::MarkupChild::Text { .. } => {}
                }
            }
        }
        A::Expr::Interp(parts) => {
            for p in parts {
                if let A::InterpPart::Expr(inner) = p {
                    free_expr(&inner.node, bound, journal, used);
                }
            }
        }
        A::Expr::Bytes(_) => {}
        A::Expr::Array(items) => {
            for it in items {
                free_expr(&it.expr.node, bound, journal, used);
            }
        }
        A::Expr::Record(fields) => {
            for e in fields {
                free_expr(&e.value().node, bound, journal, used);
            }
        }
        A::Expr::MapLiteral(entries) => {
            for e in entries {
                free_expr(&e.value().node, bound, journal, used);
            }
        }
        A::Expr::Binary { lhs, rhs, .. } => {
            free_expr(&lhs.node, bound, journal, used);
            free_expr(&rhs.node, bound, journal, used);
        }
        A::Expr::Unary { rhs, .. } => free_expr(&rhs.node, bound, journal, used),
        A::Expr::Postfix { expr, .. } => free_expr(&expr.node, bound, journal, used),
        A::Expr::Await(inner) => free_expr(&inner.node, bound, journal, used),
        A::Expr::Propagate(inner) => free_expr(&inner.node, bound, journal, used),
        A::Expr::Tuple(items) => {
            for it in items {
                free_expr(&it.node, bound, journal, used);
            }
        }
        A::Expr::TupleGet { base, .. } => free_expr(&base.node, bound, journal, used),
        A::Expr::Switch {
            scrutinee,
            cases,
            default,
        } => {
            free_expr(&scrutinee.node, bound, journal, used);
            for c in cases {
                if let Some(g) = &c.guard {
                    free_expr(&g.node, bound, journal, used);
                }
                match &c.body {
                    A::SwitchExprBody::Expr(e) => free_expr(&e.node, bound, journal, used),
                    A::SwitchExprBody::Block(b) => scoped_block(b, bound, journal, used),
                }
            }
            if let Some(d) = default {
                match d {
                    A::SwitchExprBody::Expr(e) => free_expr(&e.node, bound, journal, used),
                    A::SwitchExprBody::Block(b) => scoped_block(b, bound, journal, used),
                }
            }
        }
        A::Expr::Ternary {
            cond,
            then,
            otherwise,
        } => {
            free_expr(&cond.node, bound, journal, used);
            free_expr(&then.node, bound, journal, used);
            free_expr(&otherwise.node, bound, journal, used);
        }
        A::Expr::Range { lo, hi, .. } => {
            free_expr(&lo.node, bound, journal, used);
            free_expr(&hi.node, bound, journal, used);
        }
        A::Expr::Call {
            callee,
            args,
            trailing,
            ..
        } => {
            free_expr(&callee.node, bound, journal, used);
            for a in args {
                free_expr(&a.value.node, bound, journal, used);
            }
            if let Some(b) = trailing {
                scoped_block(b, bound, journal, used);
            }
        }
        A::Expr::New { args, .. } => {
            for a in args {
                free_expr(&a.value.node, bound, journal, used);
            }
        }
        A::Expr::Index { base, index } => {
            free_expr(&base.node, bound, journal, used);
            free_expr(&index.node, bound, journal, used);
        }
        A::Expr::Member { base, .. } => free_expr(&base.node, bound, journal, used),
        A::Expr::Coalesce { lhs, rhs } => {
            free_expr(&lhs.node, bound, journal, used);
            free_expr(&rhs.node, bound, journal, used);
        }
        A::Expr::OptChain { base, .. } => free_expr(&base.node, bound, journal, used),
        A::Expr::OptCall { base, args, .. } => {
            free_expr(&base.node, bound, journal, used);
            for a in args {
                free_expr(&a.value.node, bound, journal, used);
            }
        }
        A::Expr::Macro { args, .. } => {
            for a in args {
                free_expr(&a.node, bound, journal, used);
            }
        }
        A::Expr::Closure { params, body, .. } => {
            let mark = journal.len();
            for p in params {
                if let Some(d) = p.default.as_ref() {
                    free_expr(&d.node, bound, journal, used);
                }
            }
            for p in params {
                bind(bound, journal, p.name.to_string());
            }
            match body {
                A::FnBody::Block(b) => free_block(b, bound, journal, used),
                A::FnBody::Expr(x) => free_expr(&x.node, bound, journal, used),
            }
            drain_from(bound, journal, mark);
        }
        A::Expr::UnsafeBlock(b) => scoped_block(b, bound, journal, used),
        A::Expr::Cast { expr, .. } => free_expr(&expr.node, bound, journal, used),
        A::Expr::ImplicitMember(_) => {}
    }
}

pub(super) fn body_uses_this(body: &A::FnBody) -> bool {
    match body {
        A::FnBody::Block(b) => b.stmts.iter().any(|s| stmt_uses_this(&s.node)),
        A::FnBody::Expr(e) => expr_uses_this(&e.node),
    }
}

pub(super) fn stmt_uses_this(s: &A::Stmt) -> bool {
    match s {
        A::Stmt::Pass | A::Stmt::Empty => false,
        A::Stmt::Var { value, .. } => expr_uses_this(&value.node),
        A::Stmt::DestructureTuple { value, .. }
        | A::Stmt::DestructureRecord { value, .. }
        | A::Stmt::DestructureArray { value, .. } => expr_uses_this(&value.node),
        A::Stmt::Assign { target, value, .. } => {
            expr_uses_this(&target.node) || expr_uses_this(&value.node)
        }
        A::Stmt::Expr(e) | A::Stmt::Assert(e) => expr_uses_this(&e.node),
        A::Stmt::Return(Some(e)) | A::Stmt::Throw(Some(e)) => expr_uses_this(&e.node),
        A::Stmt::Return(None)
        | A::Stmt::Throw(None)
        | A::Stmt::Break
        | A::Stmt::Continue
        | A::Stmt::Fallthrough => false,
        A::Stmt::If { cond, then, .. } => {
            let c = match cond {
                A::IfCond::Expr(e) | A::IfCond::Let { value: e, .. } => expr_uses_this(&e.node),
            };
            c || then.stmts.iter().any(|x| stmt_uses_this(&x.node))
        }
        A::Stmt::While { cond, body } => {
            expr_uses_this(&cond.node) || body.stmts.iter().any(|x| stmt_uses_this(&x.node))
        }
        A::Stmt::DoWhile { body, cond } => {
            body.stmts.iter().any(|x| stmt_uses_this(&x.node)) || expr_uses_this(&cond.node)
        }
        A::Stmt::For { iter, body, .. } => {
            expr_uses_this(&iter.node) || body.stmts.iter().any(|x| stmt_uses_this(&x.node))
        }
        A::Stmt::Switch { scrutinee, .. } => expr_uses_this(&scrutinee.node),
        A::Stmt::ArenaBlock { arena, body } => {
            expr_uses_this(&arena.node) || body.stmts.iter().any(|x| stmt_uses_this(&x.node))
        }
        A::Stmt::Defer(b) | A::Stmt::UnsafeBlock(b) | A::Stmt::Guard { otherwise: b, .. } => {
            b.stmts.iter().any(|x| stmt_uses_this(&x.node))
        }
        A::Stmt::Try { body, .. } => body.stmts.iter().any(|x| stmt_uses_this(&x.node)),
        A::Stmt::Slot { body, .. } => body.stmts.iter().any(|x| stmt_uses_this(&x.node)),
        A::Stmt::Spread { value, .. } => expr_uses_this(&value.node),
    }
}

pub(super) fn block_uses_super(b: &A::Block) -> bool {
    b.stmts.iter().any(|s| stmt_uses_super(&s.node))
}

pub(super) fn stmt_uses_super(s: &A::Stmt) -> bool {
    match s {
        A::Stmt::Pass | A::Stmt::Empty => false,
        A::Stmt::Var { value, .. } => expr_uses_super(&value.node),
        A::Stmt::DestructureTuple { value, .. }
        | A::Stmt::DestructureRecord { value, .. }
        | A::Stmt::DestructureArray { value, .. } => expr_uses_super(&value.node),
        A::Stmt::Assign { target, value, .. } => {
            expr_uses_super(&target.node) || expr_uses_super(&value.node)
        }
        A::Stmt::Expr(e) | A::Stmt::Assert(e) => expr_uses_super(&e.node),
        A::Stmt::Return(Some(e)) | A::Stmt::Throw(Some(e)) => expr_uses_super(&e.node),
        A::Stmt::Return(None)
        | A::Stmt::Throw(None)
        | A::Stmt::Break
        | A::Stmt::Continue
        | A::Stmt::Fallthrough => false,
        A::Stmt::If { cond, then, .. } => {
            let c = match cond {
                A::IfCond::Expr(e) | A::IfCond::Let { value: e, .. } => expr_uses_super(&e.node),
            };
            c || then.stmts.iter().any(|x| stmt_uses_super(&x.node))
        }
        A::Stmt::While { cond, body } => {
            expr_uses_super(&cond.node) || body.stmts.iter().any(|x| stmt_uses_super(&x.node))
        }
        A::Stmt::DoWhile { body, cond } => {
            body.stmts.iter().any(|x| stmt_uses_super(&x.node)) || expr_uses_super(&cond.node)
        }
        A::Stmt::For { iter, body, .. } => {
            expr_uses_super(&iter.node) || body.stmts.iter().any(|x| stmt_uses_super(&x.node))
        }
        A::Stmt::Switch { scrutinee, .. } => expr_uses_super(&scrutinee.node),
        A::Stmt::ArenaBlock { arena, body } => {
            expr_uses_super(&arena.node) || body.stmts.iter().any(|x| stmt_uses_super(&x.node))
        }
        A::Stmt::Defer(b) | A::Stmt::UnsafeBlock(b) | A::Stmt::Guard { otherwise: b, .. } => {
            b.stmts.iter().any(|x| stmt_uses_super(&x.node))
        }
        A::Stmt::Try { body, .. } => body.stmts.iter().any(|x| stmt_uses_super(&x.node)),
        A::Stmt::Slot { body, .. } => body.stmts.iter().any(|x| stmt_uses_super(&x.node)),
        A::Stmt::Spread { value, .. } => expr_uses_super(&value.node),
    }
}

pub(super) fn expr_uses_super(e: &A::Expr) -> bool {
    match e {
        A::Expr::Super => true,
        A::Expr::Binary { lhs, rhs, .. } => {
            expr_uses_super(&lhs.node) || expr_uses_super(&rhs.node)
        }
        A::Expr::Unary { rhs, .. } => expr_uses_super(&rhs.node),
        A::Expr::Postfix { expr, .. } => expr_uses_super(&expr.node),
        A::Expr::Await(e) => expr_uses_super(&e.node),
        A::Expr::Tuple(items) => items.iter().any(|i| expr_uses_super(&i.node)),
        A::Expr::TupleGet { base, .. } => expr_uses_super(&base.node),
        A::Expr::Switch {
            scrutinee,
            cases,
            default,
        } => {
            let mut out = expr_uses_super(&scrutinee.node);
            for c in cases {
                if let Some(g) = &c.guard {
                    out = out || expr_uses_super(&g.node);
                }
                out = out
                    || match &c.body {
                        A::SwitchExprBody::Expr(e) => expr_uses_super(&e.node),
                        A::SwitchExprBody::Block(b) => {
                            b.stmts.iter().any(|s| stmt_uses_super(&s.node))
                        }
                    };
            }
            if let Some(d) = default {
                out = out
                    || match d {
                        A::SwitchExprBody::Expr(e) => expr_uses_super(&e.node),
                        A::SwitchExprBody::Block(b) => {
                            b.stmts.iter().any(|s| stmt_uses_super(&s.node))
                        }
                    };
            }
            out
        }
        A::Expr::Ternary {
            cond,
            then,
            otherwise,
        } => {
            expr_uses_super(&cond.node)
                || expr_uses_super(&then.node)
                || expr_uses_super(&otherwise.node)
        }
        A::Expr::Range { lo, hi, .. } => expr_uses_super(&lo.node) || expr_uses_super(&hi.node),
        A::Expr::Call { callee, args, .. } => {
            expr_uses_super(&callee.node) || args.iter().any(|a| expr_uses_super(&a.value.node))
        }
        A::Expr::Index { base, index } => {
            expr_uses_super(&base.node) || expr_uses_super(&index.node)
        }
        A::Expr::Member { base, .. } => expr_uses_super(&base.node),
        A::Expr::Cast { expr, .. } => expr_uses_super(&expr.node),
        A::Expr::Interp(parts) => parts.iter().any(|p| match p {
            A::InterpPart::Expr(x) => expr_uses_super(&x.node),
            _ => false,
        }),
        A::Expr::Bytes(_) => false,
        A::Expr::Array(items) => items.iter().any(|i| expr_uses_super(&i.expr.node)),
        A::Expr::Record(fields) => fields.iter().any(|e| expr_uses_super(&e.value().node)),
        A::Expr::MapLiteral(entries) => entries.iter().any(|e| expr_uses_super(&e.value().node)),
        A::Expr::Macro { args, .. } => args.iter().any(|a| expr_uses_super(&a.node)),
        _ => false,
    }
}

pub(super) fn expr_uses_this(e: &A::Expr) -> bool {
    match e {
        A::Expr::This => true,
        A::Expr::Binary { lhs, rhs, .. } => expr_uses_this(&lhs.node) || expr_uses_this(&rhs.node),
        A::Expr::Unary { rhs, .. } => expr_uses_this(&rhs.node),
        A::Expr::Postfix { expr, .. } => expr_uses_this(&expr.node),
        A::Expr::Await(e) => expr_uses_this(&e.node),
        A::Expr::Tuple(items) => items.iter().any(|i| expr_uses_this(&i.node)),
        A::Expr::TupleGet { base, .. } => expr_uses_this(&base.node),
        A::Expr::Switch {
            scrutinee,
            cases,
            default,
        } => {
            let mut out = expr_uses_this(&scrutinee.node);
            for c in cases {
                if let Some(g) = &c.guard {
                    out = out || expr_uses_this(&g.node);
                }
                out = out
                    || match &c.body {
                        A::SwitchExprBody::Expr(e) => expr_uses_this(&e.node),
                        A::SwitchExprBody::Block(b) => {
                            b.stmts.iter().any(|s| stmt_uses_this(&s.node))
                        }
                    };
            }
            if let Some(d) = default {
                out = out
                    || match d {
                        A::SwitchExprBody::Expr(e) => expr_uses_this(&e.node),
                        A::SwitchExprBody::Block(b) => {
                            b.stmts.iter().any(|s| stmt_uses_this(&s.node))
                        }
                    };
            }
            out
        }
        A::Expr::Ternary {
            cond,
            then,
            otherwise,
        } => {
            expr_uses_this(&cond.node)
                || expr_uses_this(&then.node)
                || expr_uses_this(&otherwise.node)
        }
        A::Expr::Range { lo, hi, .. } => expr_uses_this(&lo.node) || expr_uses_this(&hi.node),
        A::Expr::Call { callee, args, .. } => {
            expr_uses_this(&callee.node) || args.iter().any(|a| expr_uses_this(&a.value.node))
        }
        A::Expr::Index { base, index } => expr_uses_this(&base.node) || expr_uses_this(&index.node),
        A::Expr::Member { base, .. } => expr_uses_this(&base.node),
        A::Expr::Cast { expr, .. } => expr_uses_this(&expr.node),
        A::Expr::Interp(parts) => parts.iter().any(|p| match p {
            A::InterpPart::Expr(x) => expr_uses_this(&x.node),
            _ => false,
        }),
        A::Expr::Bytes(_) => false,
        A::Expr::Array(items) => items.iter().any(|i| expr_uses_this(&i.expr.node)),
        A::Expr::Record(fields) => fields.iter().any(|e| expr_uses_this(&e.value().node)),
        A::Expr::MapLiteral(entries) => entries.iter().any(|e| expr_uses_this(&e.value().node)),
        A::Expr::Macro { args, .. } => args.iter().any(|a| expr_uses_this(&a.node)),
        _ => false,
    }
}
