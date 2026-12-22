use crate::ast::*;
use diagnostics::{decl_file, tag_new, Code, DeclFiles, Diagnostic, Span};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

pub fn desugar(module: &mut Module) -> Vec<Diagnostic> {
    desugar_with_files(module, &DeclFiles::new())
}

pub fn desugar_with_files(module: &mut Module, files: &DeclFiles) -> Vec<Diagnostic> {
    let mut diags = Vec::new();
    rewrite_regex_lits(module, &mut diags);
    rewrite_unions(module, &mut diags);
    synthesize_entry_main(module, &mut diags, files);
    diags.extend(crate::async_expand::check_await_outside_async(module, files));
    diags.extend(crate::async_expand::check_async_ret_types(module, files));
    diags.extend(crate::async_expand::check_no_poll_decls(module, files));
    diags.extend(crate::async_expand::check_wait_inside_async(module, files));
    crate::async_expand::expand_async(module, &mut diags);
    lift_static_methods(module, &mut diags, files);
    fn expr_hit_d(e: &Expr) -> bool {
        match e {
            Expr::Markup(m) => {
                m.attrs.iter().any(|a| a.value.as_ref().is_some_and(|v| expr_hit_d(&v.node)))
                    || m.children.iter().any(|c| match c {
                        MarkupChild::Text { .. } => false,
                        MarkupChild::Expr(x) => expr_hit_d(&x.node),
                        MarkupChild::Element(x) => expr_hit_d(&x.node),
                    })
            }
            Expr::RegexLit { .. } => true,
            Expr::Binary { lhs, rhs, .. } => expr_hit_d(&lhs.node) || expr_hit_d(&rhs.node),
            Expr::Is { base, .. } => expr_hit_d(&base.node),
            Expr::Unary { rhs, .. } => expr_hit_d(&rhs.node),
            Expr::Postfix { expr, .. } => expr_hit_d(&expr.node),
            Expr::Ternary {
                cond,
                then,
                otherwise,
            } => expr_hit_d(&cond.node) || expr_hit_d(&then.node) || expr_hit_d(&otherwise.node),
            Expr::Range { lo, hi, .. } => expr_hit_d(&lo.node) || expr_hit_d(&hi.node),
            Expr::Call {
                callee,
                args,
                trailing,
                ..
            } => {
                expr_hit_d(&callee.node)
                    || args.iter().any(|a| expr_hit_d(&a.value.node))
                    || trailing.as_ref().is_some_and(block_hit_d)
            }
            Expr::Index { base, index } => expr_hit_d(&base.node) || expr_hit_d(&index.node),
            Expr::Member { base, .. } => expr_hit_d(&base.node),
            Expr::Coalesce { lhs, rhs } => expr_hit_d(&lhs.node) || expr_hit_d(&rhs.node),
            Expr::OptChain { base, .. } => expr_hit_d(&base.node),
            Expr::OptCall { base, args, .. } => {
                expr_hit_d(&base.node) || args.iter().any(|a| expr_hit_d(&a.value.node))
            }
            Expr::Interp(parts) => parts.iter().any(|p| match p {
                InterpPart::Expr(x) => expr_hit_d(&x.node),
                InterpPart::Text(_) => false,
            }),
            Expr::Array(items) => items.iter().any(|i| expr_hit_d(&i.expr.node)),
            Expr::Record(fields) => fields.iter().any(|en| expr_hit_d(&en.value().node)),
            Expr::MapLiteral(entries) => entries.iter().any(|en| expr_hit_d(&en.value().node)),
            Expr::Macro { args, .. } => args.iter().any(|a| expr_hit_d(&a.node)),
            Expr::Closure { body, .. } => fnbody_hit_d(body),
            Expr::UnsafeBlock(b) => block_hit_d(b),
            _ => false,
        }
    }
    fn block_hit_d(b: &Block) -> bool {
        b.stmts.iter().any(|s| {
            matches!(&s.node, Stmt::Try { finally: Some(_), .. }) || stmt_hit_d(&s.node)
        })
    }
    fn stmt_hit_d(s: &Stmt) -> bool {
        match s {
            Stmt::Var { value, .. } => expr_hit_d(&value.node),
            Stmt::Assign { target, value, .. } => {
                expr_hit_d(&target.node) || expr_hit_d(&value.node)
            }
            Stmt::Expr(x) | Stmt::Assert(x) | Stmt::Return(Some(x)) | Stmt::Throw(Some(x)) => {
                expr_hit_d(&x.node)
            }
            Stmt::If {
                cond,
                then,
                otherwise,
            } => {
                let c = match cond {
                    IfCond::Expr(x) | IfCond::Let { value: x, .. } => expr_hit_d(&x.node),
                };
                c || block_hit_d(then)
                    || match otherwise {
                        Some(Else::Block(b)) => block_hit_d(b),
                        _ => false,
                    }
            }
            Stmt::For { iter, body, .. } => expr_hit_d(&iter.node) || block_hit_d(body),
            Stmt::While { cond, body } => expr_hit_d(&cond.node) || block_hit_d(body),
            Stmt::DoWhile { body, cond } => block_hit_d(body) || expr_hit_d(&cond.node),
            Stmt::Switch { .. } => true,
            Stmt::Defer(b) | Stmt::UnsafeBlock(b) | Stmt::ArenaBlock { body: b, .. } => block_hit_d(b),
            Stmt::Guard {
                value, otherwise, ..
            } => expr_hit_d(&value.node) || block_hit_d(otherwise),
            Stmt::Try { body, catch, .. } => {
                block_hit_d(body)
                    || catch.as_ref().is_some_and(|(_, b)| block_hit_d(b))
            }
            _ => false,
        }
    }
    fn fnbody_hit_d(b: &FnBody) -> bool {
        match b {
            FnBody::Block(x) => block_hit_d(x),
            FnBody::Expr(x) => expr_hit_d(&x.node),
        }
    }
    fn decl_hit_d(d: &Decl) -> bool {
        match d {
            Decl::Fn(f) => fnbody_hit_d(&f.body),
            Decl::Class { members, .. }
            | Decl::Struct { members, .. }
            | Decl::Trait { members, .. }
            | Decl::Interface { members, .. }
            | Decl::Extension { members, .. } => members.iter().any(|m| match &m.node {
                ClassMember::Method(f) => fnbody_hit_d(&f.body),
                ClassMember::Init { body, .. }
                | ClassMember::Deinit(body)
                | ClassMember::OnReload { body, .. } => block_hit_d(body),
                ClassMember::Field(f) => {
                    f.value.as_ref().is_some_and(|v| expr_hit_d(&v.node))
                }
            }),
            _ => false,
        }
    }
    for decl in Arc::make_mut(&mut module.decls).iter_mut() {
        let from = diags.len();
        let file = decl_file(files, decl.span);
        if matches!(
            &decl.node,
            Decl::Class { .. }
                | Decl::Struct { .. }
                | Decl::Trait { .. }
                | Decl::Interface { .. }
                | Decl::Extension { .. }
                | Decl::Fn(_)
        ) && (Arc::strong_count(decl) == 1 || decl_hit_d(&decl.node))
        {
            let decl = Arc::make_mut(decl);
            match &mut decl.node {
                Decl::Class { members, .. }
                | Decl::Struct { members, .. }
                | Decl::Trait { members, .. }
                | Decl::Interface { members, .. }
                | Decl::Extension { members, .. } => {
                    for m in members {
                        desugar_member(&mut m.node, &mut diags);
                    }
                }
                Decl::Fn(f) => desugar_body(&mut f.body, &mut diags),
                _ => {}
            }
        }
        tag_new(&mut diags, from, file);
    }
    diags.extend(resolve_implicit_members(module));
    let mut decls = module.decls.to_vec();
    crate::monomorph::expand(&mut decls, &mut diags);
    module.decls = Arc::from(decls);
    diags
}

#[derive(Clone, Copy)]
struct UnionCtx {
    in_generic_decl: bool,
}

struct UnionRewrite {
    shapes: Vec<(String, String, Vec<Type>, Span)>,
    index: std::collections::BTreeMap<String, String>,
    taken: std::collections::BTreeSet<String>,
    counter: usize,
    owner: Option<String>,
}

fn union_ty_key(t: &Type) -> String {
    if !t.union.is_empty() {
        let mut flat = Vec::new();
        flatten_union_refs(t, &mut flat);
        return flat.iter().map(|m| union_ty_key(m)).collect::<Vec<_>>().join("|");
    }
    if !t.tuple.is_empty() {
        return format!(
            "({})",
            t.tuple.iter().map(union_ty_key).collect::<Vec<_>>().join(",")
        );
    }
    if let Some(sig) = &t.fn_sig {
        let ret = sig.ret.as_ref().map(|r| union_ty_key(r)).unwrap_or_default();
        return format!(
            "fn({}):{}",
            sig.params.iter().map(union_ty_key).collect::<Vec<_>>().join(","),
            ret
        );
    }
    let mut key = t.path.join(".");
    if !t.args.is_empty() {
        key.push_str(&format!(
            "<{}>",
            t.args.iter().map(union_ty_key).collect::<Vec<_>>().join(",")
        ));
    }
    if t.nullable {
        key.push('?');
    }
    key
}

fn flatten_union_refs<'a>(t: &'a Type, out: &mut Vec<&'a Type>) {
    if t.union.is_empty() {
        out.push(t);
        return;
    }
    for m in &t.union {
        flatten_union_refs(m, out);
    }
}

fn flatten_union(t: &Type, out: &mut Vec<Type>) {
    let mut refs = Vec::new();
    flatten_union_refs(t, &mut refs);
    out.extend(refs.into_iter().cloned());
}

fn union_short_name(t: &Type) -> String {
    t.path
        .last()
        .map(|p| p.rsplit('.').next().unwrap_or(p).to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "Value".to_string())
}

impl UnionRewrite {
    fn intern(&mut self, key: &str, members: Vec<Type>, span: Span) -> String {
        if let Some(name) = self.index.get(key) {
            return name.clone();
        }
        let name = loop {
            let candidate = format!("__rnx_union_{}", self.counter);
            self.counter += 1;
            if !self.taken.contains(&candidate) {
                break candidate;
            }
        };
        self.taken.insert(name.clone());
        self.index.insert(key.to_string(), name.clone());
        self.shapes.push((name.clone(), key.to_string(), members, span));
        name
    }
}

fn rewrite_unions(module: &mut Module, diags: &mut Vec<Diagnostic>) {
    fn ty_has_union(t: &Type) -> bool {
        if !t.union.is_empty() {
            return true;
        }
        if let Some(sig) = &t.fn_sig {
            if sig.params.iter().any(ty_has_union) {
                return true;
            }
            if let Some(r) = &sig.ret {
                if ty_has_union(r) {
                    return true;
                }
            }
        }
        t.tuple.iter().any(ty_has_union) || t.args.iter().any(ty_has_union)
    }
    fn param_has_union(p: &Param) -> bool {
        p.ty.as_ref().is_some_and(ty_has_union)
            || p.default.as_ref().is_some_and(|v| expr_has_union(&v.node))
    }
    fn fn_has_union(f: &FnDecl) -> bool {
        f.params.iter().any(param_has_union)
            || f.ret.as_ref().is_some_and(ty_has_union)
            || match &f.body {
                FnBody::Block(b) => block_has_union(b),
                FnBody::Expr(e) => expr_has_union(&e.node),
            }
    }
    fn body_has_union(b: &FnBody) -> bool {
        match b {
            FnBody::Block(block) => block_has_union(block),
            FnBody::Expr(e) => expr_has_union(&e.node),
        }
    }
    fn block_has_union(b: &Block) -> bool {
        b.stmts.iter().any(|s| stmt_has_union(&s.node))
    }
    fn member_has_union(m: &ClassMember) -> bool {
        match m {
            ClassMember::Field(f) => {
                f.ty.as_ref().is_some_and(ty_has_union)
                    || f.value.as_ref().is_some_and(|v| expr_has_union(&v.node))
            }
            ClassMember::Method(f) => fn_has_union(f),
            ClassMember::Init { params, body } => {
                params.iter().any(param_has_union) || block_has_union(body)
            }
            ClassMember::Deinit(b) => block_has_union(b),
            ClassMember::OnReload { params, body } => {
                params.iter().any(param_has_union) || block_has_union(body)
            }
        }
    }
    fn stmt_has_union(s: &Stmt) -> bool {
        match s {
            Stmt::Var { ty, value, .. } => {
                ty.as_ref().is_some_and(ty_has_union) || expr_has_union(&value.node)
            }
            Stmt::DestructureTuple { ty, value, .. } => {
                ty.as_ref().is_some_and(ty_has_union) || expr_has_union(&value.node)
            }
            Stmt::DestructureRecord { value, .. } | Stmt::DestructureArray { value, .. } => {
                expr_has_union(&value.node)
            }
            Stmt::Assign { target, value, .. } => {
                expr_has_union(&target.node) || expr_has_union(&value.node)
            }
            Stmt::Expr(e) | Stmt::Assert(e) | Stmt::Spread { value: e } => expr_has_union(&e.node),
            Stmt::Return(Some(e)) | Stmt::Throw(Some(e)) => expr_has_union(&e.node),
            Stmt::If { cond, then, otherwise } => {
                let c = match cond {
                    IfCond::Expr(e) => expr_has_union(&e.node),
                    IfCond::Let { value, .. } => expr_has_union(&value.node),
                };
                c || block_has_union(then)
                    || match otherwise {
                        Some(Else::Block(b)) => block_has_union(b),
                        Some(Else::If(st)) => stmt_has_union(&st.node),
                        None => false,
                    }
            }
            Stmt::For { iter, body, .. } => expr_has_union(&iter.node) || block_has_union(body),
            Stmt::While { cond, body } | Stmt::DoWhile { body, cond } => {
                expr_has_union(&cond.node) || block_has_union(body)
            }
            Stmt::Switch { scrutinee, cases, default } => {
                expr_has_union(&scrutinee.node)
                    || cases.iter().any(|c| {
                        pattern_has_union(&c.pattern)
                            || c.guard.as_ref().is_some_and(|g| expr_has_union(&g.node))
                            || c.body.iter().any(|st| stmt_has_union(&st.node))
                    })
                    || default.as_ref().is_some_and(|d| d.iter().any(|st| stmt_has_union(&st.node)))
            }
            Stmt::Guard { value, otherwise, .. } => {
                expr_has_union(&value.node) || block_has_union(otherwise)
            }
            Stmt::Try { body, catch, finally } => {
                block_has_union(body)
                    || catch.as_ref().is_some_and(|(_, b)| block_has_union(b))
                    || finally.as_ref().is_some_and(block_has_union)
            }
            Stmt::Defer(b) | Stmt::UnsafeBlock(b) | Stmt::ArenaBlock { body: b, .. } | Stmt::Slot { body: b, .. } => block_has_union(b),
            _ => false,
        }
    }
    fn pattern_has_union(p: &Pattern) -> bool {
        match p {
            Pattern::Literal(e) => expr_has_union(&e.node),
            Pattern::Range { lo, hi, .. } => expr_has_union(&lo.node) || expr_has_union(&hi.node),
            Pattern::Is(t) => ty_has_union(t),
            Pattern::Enum { args, .. } => args.iter().any(pattern_has_union),
            Pattern::Wildcard => false,
        }
    }
    fn expr_has_union(e: &Expr) -> bool {
        match e {
            Expr::Binary { lhs, rhs, .. } => expr_has_union(&lhs.node) || expr_has_union(&rhs.node),
            Expr::Unary { rhs, .. } => expr_has_union(&rhs.node),
            Expr::Postfix { expr, .. } => expr_has_union(&expr.node),
            Expr::Ternary { cond, then, otherwise } => {
                expr_has_union(&cond.node)
                    || expr_has_union(&then.node)
                    || expr_has_union(&otherwise.node)
            }
            Expr::Coalesce { lhs, rhs } => expr_has_union(&lhs.node) || expr_has_union(&rhs.node),
            Expr::OptChain { base, .. } => expr_has_union(&base.node),
            Expr::OptCall { base, args, .. } => {
                expr_has_union(&base.node)
                    || args.iter().any(|a| expr_has_union(&a.value.node))
            }
            Expr::Range { lo, hi, .. } => expr_has_union(&lo.node) || expr_has_union(&hi.node),
            Expr::Call { callee, type_args, args, trailing } => {
                type_args.iter().any(ty_has_union)
                    || expr_has_union(&callee.node)
                    || args.iter().any(|a| expr_has_union(&a.value.node))
                    || trailing.as_ref().is_some_and(block_has_union)
            }
            Expr::New { type_args, args, .. } => {
                type_args.iter().any(ty_has_union)
                    || args.iter().any(|a| expr_has_union(&a.value.node))
            }
            Expr::Index { base, index } => expr_has_union(&base.node) || expr_has_union(&index.node),
            Expr::Member { base, .. } => expr_has_union(&base.node),
            Expr::Cast { expr, ty } => expr_has_union(&expr.node) || ty_has_union(ty),
            Expr::Is { base, target } => expr_has_union(&base.node) || ty_has_union(target),
            Expr::Interp(parts) => parts.iter().any(|p| match p {
                InterpPart::Expr(inner) => expr_has_union(&inner.node),
                InterpPart::Text(_) => false,
            }),
            Expr::Array(items) => items.iter().any(|i| expr_has_union(&i.expr.node)),
            Expr::Record(fields) => fields.iter().any(|en| expr_has_union(&en.value().node)),
            Expr::MapLiteral(entries) => {
                entries.iter().any(|en| expr_has_union(&en.value().node))
            }
            Expr::Markup(m) => {
                m.attrs.iter().any(|a| a.value.as_ref().is_some_and(|v| expr_has_union(&v.node)))
                    || m.children.iter().any(|c| match c {
                        MarkupChild::Text { .. } => false,
                        MarkupChild::Expr(x) => expr_has_union(&x.node),
                        MarkupChild::Element(x) => expr_has_union(&x.node),
                    })
            }
            Expr::Macro { args, .. } => args.iter().any(|a| expr_has_union(&a.node)),
            Expr::Closure { params, ret, body, .. } => {
                params.iter().any(param_has_union)
                    || ret.as_ref().is_some_and(|t| ty_has_union(t))
                    || body_has_union(body)
            }
            Expr::UnsafeBlock(b) => block_has_union(b),
            Expr::Await(inner) | Expr::Propagate(inner) => expr_has_union(&inner.node),
            Expr::Tuple(items) => items.iter().any(|i| expr_has_union(&i.node)),
            Expr::TupleGet { base, .. } => expr_has_union(&base.node),
            Expr::Switch { scrutinee, cases, default } => {
                expr_has_union(&scrutinee.node)
                    || cases.iter().any(|c| {
                        pattern_has_union(&c.pattern)
                            || c.guard.as_ref().is_some_and(|g| expr_has_union(&g.node))
                            || match &c.body {
                                SwitchExprBody::Expr(x) => expr_has_union(&x.node),
                                SwitchExprBody::Block(b) => block_has_union(b),
                            }
                    })
                    || default.as_ref().is_some_and(|d| match d {
                        SwitchExprBody::Expr(x) => expr_has_union(&x.node),
                        SwitchExprBody::Block(b) => block_has_union(b),
                    })
            }
            _ => false,
        }
    }
    fn decl_has_union(decl: &Decl) -> bool {
        match decl {
            Decl::Class { extends, with, members, .. } => {
                extends.as_ref().is_some_and(ty_has_union)
                    || with.iter().any(ty_has_union)
                    || members.iter().any(|m| member_has_union(&m.node))
            }
            Decl::Struct { members, .. } => members.iter().any(|m| member_has_union(&m.node)),
            Decl::Trait { members, .. } | Decl::Interface { members, .. } => {
                members.iter().any(|m| member_has_union(&m.node))
            }
            Decl::Extension { target, members, .. } => {
                ty_has_union(target) || members.iter().any(|m| member_has_union(&m.node))
            }
            Decl::Enum { members, .. } => {
                members.iter().any(|m| m.payload.iter().any(ty_has_union))
            }
            Decl::Record { fields, .. } => fields.iter().any(|f| ty_has_union(&f.ty)),
            Decl::Fn(f) => fn_has_union(f),
            Decl::Const { ty, value, .. } => {
                ty.as_ref().is_some_and(ty_has_union) || expr_has_union(&value.node)
            }
            Decl::Stmt(s) => stmt_has_union(&s.node),
            _ => false,
        }
    }
    let mut rw = UnionRewrite {
        shapes: Vec::new(),
        index: std::collections::BTreeMap::new(),
        taken: std::collections::BTreeSet::new(),
        counter: 0,
        owner: None,
    };
    for decl in module.decls.iter() {
        match &decl.node {
            Decl::Class { name, .. }
            | Decl::Struct { name, .. }
            | Decl::Trait { name, .. }
            | Decl::Interface { name, .. }
            | Decl::Enum { name, .. }
            | Decl::Record { name, .. } => {
                rw.taken.insert(name.to_string());
            }
            Decl::Fn(f) => {
                rw.taken.insert(f.name.to_string());
            }
            _ => {}
        }
    }
    for decl in Arc::make_mut(&mut module.decls).iter_mut() {
        if matches!(
            &decl.node,
            Decl::Class { .. }
                | Decl::Struct { .. }
                | Decl::Trait { .. }
                | Decl::Interface { .. }
                | Decl::Extension { .. }
                | Decl::Enum { .. }
                | Decl::Record { .. }
                | Decl::Fn(_)
                | Decl::Const { .. }
                | Decl::Stmt(_)
        ) {
            if Arc::strong_count(decl) == 1 || decl_has_union(&decl.node) {
                let span = decl.span;
                union_decl(&mut rw, &mut Arc::make_mut(decl).node, span, diags);
            }
        }
    }
    let shapes = std::mem::take(&mut rw.shapes);
    let mut decls = module.decls.to_vec();
    for (name, _key, members, span) in shapes {
        let mut used: Vec<String> = Vec::new();
        let mut enum_members = Vec::with_capacity(members.len());
        for m in members {
            let base = union_short_name(&m);
            let mut vname = base.clone();
            let mut suffix = 2usize;
            while used.contains(&vname) {
                vname = format!("{base}_{suffix}");
                suffix += 1;
            }
            used.push(vname.clone());
            enum_members.push(EnumMember {
                name: vname.into(),
                payload: vec![m],
                docs: empty_docs(),
            });
        }
        decls.push(Arc::new(sp(
            Decl::Enum {
                access: Visibility::Internal,
                name: name.into(),
                type_params: Vec::new(),
                members: enum_members,
                attrs: Vec::new(),
                docs: empty_docs(),
            },
            span,
        )));
    }
    module.decls = Arc::from(decls);
}

fn union_decl(rw: &mut UnionRewrite, decl: &mut Decl, span: Span, diags: &mut Vec<Diagnostic>) {
    match decl {
        Decl::Class {
            name,
            type_params,
            extends,
            with,
            members,
            ..
        } => {
            let ctx = UnionCtx {
                in_generic_decl: !type_params.is_empty(),
            };
            if let Some(t) = extends {
                union_ty(rw, t, span, ctx, false, diags);
            }
            for t in with.iter_mut() {
                union_ty(rw, t, span, ctx, false, diags);
            }
            rw.owner = Some(name.to_string());
            for m in members {
                union_member(rw, &mut m.node, m.span, ctx, diags);
            }
            rw.owner = None;
        }
        Decl::Struct {
            name,
            type_params,
            members,
            ..
        } => {
            let ctx = UnionCtx {
                in_generic_decl: !type_params.is_empty(),
            };
            rw.owner = Some(name.to_string());
            for m in members {
                union_member(rw, &mut m.node, m.span, ctx, diags);
            }
            rw.owner = None;
        }
        Decl::Trait { members, .. } | Decl::Interface { members, .. } => {
            let ctx = UnionCtx {
                in_generic_decl: false,
            };
            for m in members {
                union_member(rw, &mut m.node, m.span, ctx, diags);
            }
        }
        Decl::Extension { target, members, .. } => {
            let ctx = UnionCtx {
                in_generic_decl: false,
            };
            union_ty(rw, target, span, ctx, false, diags);
            for m in members {
                union_member(rw, &mut m.node, m.span, ctx, diags);
            }
        }
        Decl::Enum {
            name,
            type_params,
            members,
            ..
        } => {
            let ctx = UnionCtx {
                in_generic_decl: !type_params.is_empty(),
            };
            rw.owner = Some(name.to_string());
            for m in members.iter_mut() {
                for p in &mut m.payload {
                    union_ty(rw, p, span, ctx, true, diags);
                }
            }
            rw.owner = None;
        }
        Decl::Record {
            name,
            type_params,
            fields,
            ..
        } => {
            let ctx = UnionCtx {
                in_generic_decl: !type_params.is_empty(),
            };
            rw.owner = Some(name.to_string());
            for f in fields.iter_mut() {
                union_ty(rw, &mut f.ty, span, ctx, true, diags);
            }
            rw.owner = None;
        }
        Decl::Fn(f) => union_fn(rw, f, span, diags, false),
        Decl::Const { ty, value, .. } => {
            let ctx = UnionCtx {
                in_generic_decl: false,
            };
            if let Some(t) = ty {
                union_ty(rw, t, span, ctx, true, diags);
            }
            union_expr(rw, &mut value.node, value.span, ctx, diags);
        }
        Decl::Stmt(s) => union_stmt(rw, &mut s.node, s.span, diags),
        _ => {}
    }
}

fn union_member(
    rw: &mut UnionRewrite,
    m: &mut ClassMember,
    span: Span,
    ctx: UnionCtx,
    diags: &mut Vec<Diagnostic>,
) {
    match m {
        ClassMember::Field(f) => {
            if let Some(t) = &mut f.ty {
                union_ty(rw, t, span, ctx, true, diags);
            }
            if let Some(v) = &mut f.value {
                union_expr(rw, &mut v.node, v.span, ctx, diags);
            }
        }
        ClassMember::Method(f) => union_fn(rw, f, span, diags, ctx.in_generic_decl),
        ClassMember::Init { params, body } => {
            for p in params.iter_mut() {
                union_param(rw, p, ctx, diags);
            }
            union_block(rw, body, span, ctx, diags);
        }
        ClassMember::Deinit(b) => union_block(rw, b, span, ctx, diags),
        ClassMember::OnReload { params, body } => {
            for p in params.iter_mut() {
                union_param(rw, p, ctx, diags);
            }
            union_block(rw, body, span, ctx, diags);
        }
    }
}

fn union_param(rw: &mut UnionRewrite, p: &mut Param, ctx: UnionCtx, diags: &mut Vec<Diagnostic>) {
    if let Some(t) = &mut p.ty {
        union_ty(rw, t, p.span, ctx, true, diags);
    }
    if let Some(v) = &mut p.default {
        union_expr(rw, &mut v.node, v.span, ctx, diags);
    }
}

fn union_fn(
    rw: &mut UnionRewrite,
    f: &mut FnDecl,
    span: Span,
    diags: &mut Vec<Diagnostic>,
    class_generic: bool,
) {
    let ctx = UnionCtx {
        in_generic_decl: class_generic || !f.type_params.is_empty(),
    };
    for p in f.params.iter_mut() {
        union_param(rw, p, ctx, diags);
    }
    if let Some(t) = &mut f.ret {
        union_ty(rw, t, span, ctx, true, diags);
    }
    union_body(rw, &mut f.body, span, ctx, diags);
}

fn union_body(rw: &mut UnionRewrite, b: &mut FnBody, span: Span, ctx: UnionCtx, diags: &mut Vec<Diagnostic>) {
    match b {
        FnBody::Block(block) => union_block(rw, block, span, ctx, diags),
        FnBody::Expr(e) => union_expr(rw, &mut e.node, e.span, ctx, diags),
    }
}

fn union_block(rw: &mut UnionRewrite, b: &mut Block, span: Span, ctx: UnionCtx, diags: &mut Vec<Diagnostic>) {
    for s in b.stmts.iter_mut() {
        union_stmt_ctx(rw, &mut s.node, s.span, ctx, diags);
    }
    let _ = span;
}

fn union_stmt(rw: &mut UnionRewrite, s: &mut Stmt, span: Span, diags: &mut Vec<Diagnostic>) {
    union_stmt_ctx(
        rw,
        s,
        span,
        UnionCtx {
            in_generic_decl: false,
        },
        diags,
    );
}

fn union_stmt_ctx(
    rw: &mut UnionRewrite,
    s: &mut Stmt,
    span: Span,
    ctx: UnionCtx,
    diags: &mut Vec<Diagnostic>,
) {
    match s {
        Stmt::Var { ty, value, .. } => {
            if let Some(t) = ty {
                union_ty(rw, t, span, ctx, true, diags);
            }
            union_expr(rw, &mut value.node, value.span, ctx, diags);
        }
        Stmt::DestructureTuple { ty, value, .. } => {
            if let Some(t) = ty {
                union_ty(rw, t, span, ctx, true, diags);
            }
            union_expr(rw, &mut value.node, value.span, ctx, diags);
        }
        Stmt::DestructureRecord { value, .. } | Stmt::DestructureArray { value, .. } => {
            union_expr(rw, &mut value.node, value.span, ctx, diags);
        }
        Stmt::Assign { target, value, .. } => {
            union_expr(rw, &mut target.node, target.span, ctx, diags);
            union_expr(rw, &mut value.node, value.span, ctx, diags);
        }
        Stmt::Expr(e) | Stmt::Assert(e) | Stmt::Spread { value: e } => {
            union_expr(rw, &mut e.node, e.span, ctx, diags);
        }
        Stmt::Return(Some(e)) | Stmt::Throw(Some(e)) => {
            union_expr(rw, &mut e.node, e.span, ctx, diags);
        }
        Stmt::If {
            cond,
            then,
            otherwise,
        } => {
            match cond {
                IfCond::Expr(e) => union_expr(rw, &mut e.node, e.span, ctx, diags),
                IfCond::Let { value, .. } => union_expr(rw, &mut value.node, value.span, ctx, diags),
            }
            union_block(rw, then, span, ctx, diags);
            match otherwise {
                Some(Else::Block(b)) => union_block(rw, b, span, ctx, diags),
                Some(Else::If(s)) => union_stmt_ctx(rw, &mut s.node, s.span, ctx, diags),
                None => {}
            }
        }
        Stmt::For { iter, body, .. } => {
            union_expr(rw, &mut iter.node, iter.span, ctx, diags);
            union_block(rw, body, span, ctx, diags);
        }
        Stmt::While { cond, body } | Stmt::DoWhile { body, cond } => {
            union_expr(rw, &mut cond.node, cond.span, ctx, diags);
            union_block(rw, body, span, ctx, diags);
        }
        Stmt::Switch {
            scrutinee,
            cases,
            default,
        } => {
            union_expr(rw, &mut scrutinee.node, scrutinee.span, ctx, diags);
            for c in cases.iter_mut() {
                union_pattern(rw, &mut c.pattern, ctx, diags);
                if let Some(g) = &mut c.guard {
                    union_expr(rw, &mut g.node, g.span, ctx, diags);
                }
                for st in c.body.iter_mut() {
                    union_stmt_ctx(rw, &mut st.node, st.span, ctx, diags);
                }
            }
            if let Some(d) = default {
                for st in d.iter_mut() {
                    union_stmt_ctx(rw, &mut st.node, st.span, ctx, diags);
                }
            }
        }
        Stmt::Guard {
            value, otherwise, ..
        } => {
            union_expr(rw, &mut value.node, value.span, ctx, diags);
            union_block(rw, otherwise, span, ctx, diags);
        }
        Stmt::Try {
            body,
            catch,
            finally,
        } => {
            union_block(rw, body, span, ctx, diags);
            if let Some((_, b)) = catch {
                union_block(rw, b, span, ctx, diags);
            }
            if let Some(b) = finally {
                union_block(rw, b, span, ctx, diags);
            }
        }
        Stmt::Defer(b) | Stmt::UnsafeBlock(b) | Stmt::ArenaBlock { body: b, .. } | Stmt::Slot { body: b, .. } => {
            union_block(rw, b, span, ctx, diags);
        }
        _ => {}
    }
}

fn union_pattern(rw: &mut UnionRewrite, p: &mut Pattern, ctx: UnionCtx, diags: &mut Vec<Diagnostic>) {
    match p {
        Pattern::Literal(e) => union_expr(rw, &mut e.node, e.span, ctx, diags),
        Pattern::Range { lo, hi, .. } => {
            union_expr(rw, &mut lo.node, lo.span, ctx, diags);
            union_expr(rw, &mut hi.node, hi.span, ctx, diags);
        }
        Pattern::Is(t) => union_ty(rw, t, Span { start: 0, end: 0 }, ctx, true, diags),
        Pattern::Enum { args, .. } => {
            for a in args.iter_mut() {
                union_pattern(rw, a, ctx, diags);
            }
        }
        Pattern::Wildcard => {}
    }
}

fn union_expr(rw: &mut UnionRewrite, e: &mut Expr, span: Span, ctx: UnionCtx, diags: &mut Vec<Diagnostic>) {
    match e {
        Expr::Markup(m) => {
            for attr in m.attrs.iter_mut() {
                if let Some(v) = &mut attr.value {
                    union_expr(rw, &mut v.node, v.span, ctx, diags);
                }
            }
            for child in m.children.iter_mut() {
                match child {
                    MarkupChild::Expr(x) | MarkupChild::Element(x) => {
                        union_expr(rw, &mut x.node, x.span, ctx, diags)
                    }
                    MarkupChild::Text { .. } => {}
                }
            }
        }
        Expr::Binary { lhs, rhs, .. } => {
            union_expr(rw, &mut lhs.node, lhs.span, ctx, diags);
            union_expr(rw, &mut rhs.node, rhs.span, ctx, diags);
        }
        Expr::Unary { rhs, .. } => union_expr(rw, &mut rhs.node, rhs.span, ctx, diags),
        Expr::Postfix { expr, .. } => union_expr(rw, &mut expr.node, expr.span, ctx, diags),
        Expr::Ternary {
            cond,
            then,
            otherwise,
        } => {
            union_expr(rw, &mut cond.node, cond.span, ctx, diags);
            union_expr(rw, &mut then.node, then.span, ctx, diags);
            union_expr(rw, &mut otherwise.node, otherwise.span, ctx, diags);
        }
        Expr::Coalesce { lhs, rhs } => {
            union_expr(rw, &mut lhs.node, lhs.span, ctx, diags);
            union_expr(rw, &mut rhs.node, rhs.span, ctx, diags);
        }
        Expr::OptChain { base, .. } => union_expr(rw, &mut base.node, base.span, ctx, diags),
        Expr::OptCall { base, args, .. } => {
            union_expr(rw, &mut base.node, base.span, ctx, diags);
            for a in args.iter_mut() {
                union_expr(rw, &mut a.value.node, a.value.span, ctx, diags);
            }
        }
        Expr::Range { lo, hi, .. } => {
            union_expr(rw, &mut lo.node, lo.span, ctx, diags);
            union_expr(rw, &mut hi.node, hi.span, ctx, diags);
        }
        Expr::Call {
            callee,
            type_args,
            args,
            trailing,
        } => {
            for t in type_args.iter_mut() {
                union_ty(rw, t, span, ctx, false, diags);
            }
            union_expr(rw, &mut callee.node, callee.span, ctx, diags);
            for a in args.iter_mut() {
                union_expr(rw, &mut a.value.node, a.value.span, ctx, diags);
            }
            if let Some(b) = trailing {
                union_block(rw, b, span, ctx, diags);
            }
        }
        Expr::New { type_args, args, .. } => {
            for t in type_args.iter_mut() {
                union_ty(rw, t, span, ctx, false, diags);
            }
            for a in args.iter_mut() {
                union_expr(rw, &mut a.value.node, a.value.span, ctx, diags);
            }
        }
        Expr::Index { base, index } => {
            union_expr(rw, &mut base.node, base.span, ctx, diags);
            union_expr(rw, &mut index.node, index.span, ctx, diags);
        }
        Expr::Member { base, .. } => union_expr(rw, &mut base.node, base.span, ctx, diags),
        Expr::Cast { expr, ty } => {
            union_expr(rw, &mut expr.node, expr.span, ctx, diags);
            union_ty(rw, ty, span, ctx, true, diags);
        }
        Expr::Is { base, target } => {
            union_expr(rw, &mut base.node, base.span, ctx, diags);
            union_ty(rw, target, span, ctx, true, diags);
        }
        Expr::Interp(parts) => {
            for p in parts.iter_mut() {
                if let InterpPart::Expr(inner) = p {
                    union_expr(rw, &mut inner.node, inner.span, ctx, diags);
                }
            }
        }
        Expr::Array(items) => {
            for i in items.iter_mut() {
                union_expr(rw, &mut i.expr.node, i.expr.span, ctx, diags);
            }
        }
        Expr::Record(fields) => {
            for en in fields.iter_mut() {
                let v = en.value_mut();
                union_expr(rw, &mut v.node, v.span, ctx, diags);
            }
        }
        Expr::MapLiteral(entries) => {
            for en in entries.iter_mut() {
                let v = en.value_mut();
                union_expr(rw, &mut v.node, v.span, ctx, diags);
            }
        }
        Expr::Macro { args, .. } => {
            for a in args.iter_mut() {
                union_expr(rw, &mut a.node, a.span, ctx, diags);
            }
        }
        Expr::Closure {
            params,
            ret,
            body,
            ..
        } => {
            for p in params.iter_mut() {
                union_param(rw, p, ctx, diags);
            }
            if let Some(t) = ret {
                union_ty(rw, t, span, ctx, true, diags);
            }
            union_body(rw, body, span, ctx, diags);
        }
        Expr::UnsafeBlock(b) => union_block(rw, b, span, ctx, diags),
        Expr::Await(inner) | Expr::Propagate(inner) => {
            union_expr(rw, &mut inner.node, inner.span, ctx, diags);
        }
        Expr::Tuple(items) => {
            for i in items.iter_mut() {
                union_expr(rw, &mut i.node, i.span, ctx, diags);
            }
        }
        Expr::TupleGet { base, .. } => union_expr(rw, &mut base.node, base.span, ctx, diags),
        Expr::Switch {
            scrutinee,
            cases,
            default,
        } => {
            union_expr(rw, &mut scrutinee.node, scrutinee.span, ctx, diags);
            for c in cases.iter_mut() {
                union_pattern(rw, &mut c.pattern, ctx, diags);
                if let Some(g) = &mut c.guard {
                    union_expr(rw, &mut g.node, g.span, ctx, diags);
                }
                match &mut c.body {
                    SwitchExprBody::Expr(x) => union_expr(rw, &mut x.node, x.span, ctx, diags),
                    SwitchExprBody::Block(b) => union_block(rw, b, span, ctx, diags),
                }
            }
            match default {
                Some(SwitchExprBody::Expr(x)) => union_expr(rw, &mut x.node, x.span, ctx, diags),
                Some(SwitchExprBody::Block(b)) => union_block(rw, b, span, ctx, diags),
                None => {}
            }
        }
        _ => {}
    }
}

fn union_diag(diags: &mut Vec<Diagnostic>, message: String, span: Span) {
    diags.push(Diagnostic::new(Code::E108, message).with_span(span));
}

fn union_ty(
    rw: &mut UnionRewrite,
    t: &mut Type,
    span: Span,
    ctx: UnionCtx,
    allow: bool,
    diags: &mut Vec<Diagnostic>,
) {
    if t.union.is_empty() {
        if let Some(sig) = &mut t.fn_sig {
            for p in sig.params.iter_mut() {
                union_ty(rw, p, span, ctx, false, diags);
            }
            if let Some(r) = &mut sig.ret {
                union_ty(rw, r, span, ctx, false, diags);
            }
        }
        for item in t.tuple.iter_mut() {
            union_ty(rw, item, span, ctx, true, diags);
        }
        let is_array = t
            .path
            .last()
            .map(|p| p.rsplit('.').next().unwrap_or(p) == "Array")
            .unwrap_or(false);
        for a in t.args.iter_mut() {
            union_ty(rw, a, span, ctx, is_array, diags);
        }
        return;
    }
    if !allow {
        union_diag(
            diags,
            "union types are not allowed inside this type argument; use a union type directly, or `Array<T | U>` for a collection of union values".to_string(),
            span,
        );
    }
    if ctx.in_generic_decl {
        union_diag(
            diags,
            "union types are not allowed in a generic declaration; declare the union in a non-generic function, field, or local instead".to_string(),
            span,
        );
    }
    let mut flat: Vec<Type> = Vec::new();
    flatten_union(t, &mut flat);
    let mut members: Vec<Type> = Vec::new();
    let mut seen: Vec<String> = Vec::new();
    for m in flat {
        let key = union_ty_key(&m);
        if seen.contains(&key) {
            continue;
        }
        seen.push(key);
        members.push(m);
    }
    for m in members.iter_mut() {
        if m.fn_sig.is_some() {
            union_diag(
                diags,
                "a union member cannot be a function type; wrap the function in a class or enum with a named payload instead".to_string(),
                span,
            );
        }
        if !m.tuple.is_empty() {
            union_diag(
                diags,
                "a union member cannot be a tuple type; use a record or class for grouped values instead".to_string(),
                span,
            );
        }
        if m.nullable {
            union_diag(
                diags,
                "a union member cannot be nullable; member types are written without `?`".to_string(),
                span,
            );
        }
        let head = union_short_name(m);
        if head == "Void" || head == "Any" {
            union_diag(
                diags,
                format!("`{head}` cannot be a union member; use the other member types directly"),
                span,
            );
        }
        if let Some(owner) = &rw.owner {
            if &head == owner
                && m.path.len() <= 2
                && m.args.is_empty()
                && m.fn_sig.is_none()
                && m.tuple.is_empty()
                && m.union.is_empty()
            {
                union_diag(
                    diags,
                    format!("recursive union member `{head}` is not supported; unions cannot refer to the type being declared"),
                    span,
                );
            }
        }
    }
    for m in members.iter_mut() {
        union_ty(rw, m, span, ctx, true, diags);
    }
    if members.len() == 1 {
        *t = members.into_iter().next().unwrap();
        return;
    }
    if members.is_empty() {
        union_diag(diags, "empty union type".to_string(), span);
        t.union.clear();
        return;
    }
    let key = members.iter().map(union_ty_key).collect::<Vec<_>>().join("|");
    let name = rw.intern(&key, members, span);
    *t = Type {
        path: vec![name.into()],
        args: Vec::new(),
        nullable: false,
        fn_sig: None,
        tuple: Vec::new(),
        union: Vec::new(),
    };
}

fn top_expr_has_await(e: &Expr) -> bool {
    let ex = |x: &Spanned<Expr>| top_expr_has_await(&x.node);
    match e {
        Expr::Await(_) => true,
        Expr::Closure { .. } => false,
        Expr::Binary { lhs, rhs, .. } => ex(lhs) || ex(rhs),
        Expr::Unary { rhs, .. } => ex(rhs),
        Expr::Postfix { expr, .. } => ex(expr),
        Expr::Ternary { cond, then, otherwise } => ex(cond) || ex(then) || ex(otherwise),
        Expr::Coalesce { lhs, rhs } => ex(lhs) || ex(rhs),
        Expr::OptChain { base, .. } => ex(base),
        Expr::OptCall { base, args, .. } => {
            ex(base) || args.iter().any(|a| ex(&a.value))
        }
        Expr::Range { lo, hi, .. } => ex(lo) || ex(hi),
        Expr::Call { callee, args, trailing, .. } => {
            ex(callee)
                || args.iter().any(|a| ex(&a.value))
                || trailing.as_ref().map(top_block_has_await).unwrap_or(false)
        }
        Expr::New { args, .. } => args.iter().any(|a| ex(&a.value)),
        Expr::Index { base, index } => ex(base) || ex(index),
        Expr::Member { base, .. } => ex(base),
        Expr::Cast { expr, .. } => ex(expr),
        Expr::Is { base, .. } => ex(base),
        Expr::Interp(parts) => parts.iter().any(|p| match p {
            InterpPart::Expr(x) => ex(x),
            _ => false,
        }),
        Expr::Bytes(_) => false,
        Expr::Array(items) => items.iter().any(|i| ex(&i.expr)),
        Expr::Record(fields) => fields.iter().any(|e| ex(e.value())),
        Expr::MapLiteral(entries) => entries.iter().any(|e| ex(e.value())),
        Expr::Macro { args, .. } => args.iter().any(ex),
        Expr::Propagate(inner) => ex(inner),
        Expr::Tuple(items) => items.iter().any(ex),
        Expr::TupleGet { base, .. } => ex(base),
        Expr::Switch { scrutinee, cases, default } => {
            ex(scrutinee)
                || cases.iter().any(|c| {
                    c.guard.as_ref().map(ex).unwrap_or(false)
                        || match &c.body {
                            SwitchExprBody::Expr(x) => ex(x),
                            SwitchExprBody::Block(b) => top_block_has_await(b),
                        }
                })
                || default.as_ref().map(|d| match d {
                    SwitchExprBody::Expr(x) => ex(x),
                    SwitchExprBody::Block(b) => top_block_has_await(b),
                }).unwrap_or(false)
        }
        Expr::UnsafeBlock(b) => top_block_has_await(b),
        _ => false,
    }
}

fn top_block_has_await(b: &Block) -> bool {
    b.stmts.iter().any(|s| top_stmt_has_await(&s.node))
}

fn top_else_has_await(e: &Else) -> bool {
    match e {
        Else::Block(b) => top_block_has_await(b),
        Else::If(s) => top_stmt_has_await(&s.node),
    }
}

fn top_stmt_has_await(s: &Stmt) -> bool {
    let ex = |x: &Spanned<Expr>| top_expr_has_await(&x.node);
    match s {
        Stmt::Var { value, .. }
        | Stmt::DestructureTuple { value, .. }
        | Stmt::DestructureRecord { value, .. }
        | Stmt::DestructureArray { value, .. } => ex(value),
        Stmt::Assign { target, value, .. } => ex(target) || ex(value),
        Stmt::Expr(e) | Stmt::Assert(e) | Stmt::Return(Some(e)) | Stmt::Throw(Some(e)) => ex(e),
        Stmt::If { cond, then, otherwise } => {
            let c = match cond {
                IfCond::Expr(e) => ex(e),
                IfCond::Let { value, .. } => ex(value),
            };
            c || top_block_has_await(then)
                || otherwise.as_ref().map(top_else_has_await).unwrap_or(false)
        }
        Stmt::While { cond, body } | Stmt::DoWhile { cond, body } => {
            ex(cond) || top_block_has_await(body)
        }
        Stmt::For { iter, body, .. } => ex(iter) || top_block_has_await(body),
        Stmt::Switch { scrutinee, cases, default } => {
            ex(scrutinee)
                || cases.iter().any(|c| {
                    c.guard.as_ref().map(ex).unwrap_or(false)
                        || c.body.iter().any(|x| top_stmt_has_await(&x.node))
                })
                || default.as_ref().map(|d| d.iter().any(|x| top_stmt_has_await(&x.node))).unwrap_or(false)
        }
        Stmt::Defer(b) | Stmt::UnsafeBlock(b) | Stmt::ArenaBlock { body: b, .. } => top_block_has_await(b),
        Stmt::Guard { value, otherwise, .. } => ex(value) || top_block_has_await(otherwise),
        Stmt::Try { body, catch, finally } => {
            top_block_has_await(body)
                || catch.as_ref().map(|(_, b)| top_block_has_await(b)).unwrap_or(false)
                || finally.as_ref().map(top_block_has_await).unwrap_or(false)
        }
        _ => false,
    }
}

fn synthesize_entry_main(module: &mut Module, diags: &mut Vec<Diagnostic>, files: &DeclFiles) {
    let lower = module.decls.iter().find(|d| matches!(&d.node, Decl::Fn(f) if &*f.name == "main"));
    let upper = module.decls.iter().find(|d| matches!(&d.node, Decl::Fn(f) if &*f.name == "Main"));
    if let (Some(lo), Some(hi)) = (lower, upper) {
        let mut d = Diagnostic::new(
            Code::E108,
            "Multiple conflicting entry functions ('main' and 'Main') found in entry file; define exactly one entry point",
        )
        .with_span(hi.span);
        if let Some(f) = decl_file(files, lo.span) {
            d.file = Some(f);
        }
        diags.push(d);
        return;
    }
    let has_top = module.decls.iter().any(|d| matches!(&d.node, Decl::Stmt(_)));
    let has_main = module.decls.iter().any(|d| matches!(&d.node, Decl::Fn(f) if &*f.name == "Main" || &*f.name == "main"));
    if !has_top {
        if has_main {
            return;
        }
        let has_const = module.decls.iter().any(|d| matches!(&d.node, Decl::Const { .. }));
        if !has_const {
            return;
        }
        let span = module.decls.iter().find_map(|d| {
            matches!(&d.node, Decl::Const { .. }).then_some(d.span)
        }).unwrap_or(Span { start: 0, end: 0 });
        let int = Type { path: vec!["std.prelude.Int".into()], args: Vec::new(), nullable: false, fn_sig: None, tuple: Vec::new(), union: Vec::new() };
        let entry = Decl::Fn(FnDecl {
            docs: empty_docs(),
            access: Access::Internal,
            name: "Main".into(),
            type_params: Vec::new(),
            params: Vec::new(),
            ret: Some(int),
            throws: false,
            is_unsafe: false,
            is_async: false,
            is_static: false,
            is_test: false,
            is_bench: false,
            is_macro: false,
            body: FnBody::Block(Block { attrs: Vec::new(), stmts: vec![sp(Stmt::Return(Some(sp(Expr::Int(0), span))), span)] }),
            attrs: Vec::new(),
        });
        let mut decls = module.decls.to_vec();
        decls.push(Arc::new(sp(entry, span)));
        module.decls = Arc::from(decls);
        return;
    }
    let decls = std::mem::take(&mut module.decls);
    let mut top: Vec<Spanned<Stmt>> = Vec::new();
    let mut kept: Vec<Arc<Spanned<Decl>>> = Vec::with_capacity(decls.len());
    for d in decls.iter() {
        match &d.node {
            Decl::Stmt(s) => top.push((**s).clone()),
            _ => kept.push(d.clone()),
        }
    }
    module.decls = Arc::from(kept);
    if has_main {
        let mut d = Diagnostic::new(
            Code::E108,
            "top-level statements need an implicit entrypoint; remove the explicit `main`/`Main` or move the statements into it",
        )
        .with_span(top[0].span);
        if let Some(f) = decl_file(files, top[0].span) {
            d.file = Some(f);
        }
        diags.push(d);
        return;
    }
    let span = top[0].span;
    let ends_return = matches!(top.last().map(|s| &s.node), Some(Stmt::Return(_)));
    if !ends_return {
        top.push(sp(Stmt::Return(Some(sp(Expr::Int(0), span))), span));
    }
    let int = Type { path: vec!["std.prelude.Int".into()], args: Vec::new(), nullable: false, fn_sig: None, tuple: Vec::new(), union: Vec::new() };
    // A top-level script without `await` runs synchronously: a plain `Main`
    // keeps `Promise`/`Result` machinery out of the module entirely. Nested
    // fn bodies and closures never leak await outward (see top_*_has_await).
    let needs_async = top.iter().any(|s| top_stmt_has_await(&s.node));
    let (ret, is_async) = if needs_async {
        (Type { path: vec![crate::async_expand::promise_path().into()], args: vec![int], nullable: false, fn_sig: None, tuple: Vec::new(), union: Vec::new() }, true)
    } else {
        (int, false)
    };
    let entry = Decl::Fn(FnDecl {
        docs: empty_docs(),
        access: Access::Internal,
        name: "Main".into(),
        type_params: Vec::new(),
        params: Vec::new(),
        ret: Some(ret),
        throws: false,
        is_unsafe: false,
        is_async,
        is_static: false,
        is_test: false,
        is_bench: false,
        is_macro: false,
        body: FnBody::Block(Block { attrs: Vec::new(), stmts: top }),
        attrs: Vec::new(),
    });
    let mut decls = module.decls.to_vec();
    decls.push(Arc::new(sp(entry, span)));
    module.decls = Arc::from(decls);
}

fn lift_static_methods(module: &mut Module, diags: &mut Vec<Diagnostic>, files: &DeclFiles) {
    let mut lifted: Vec<Arc<Spanned<Decl>>> = Vec::new();
    for decl in Arc::make_mut(&mut module.decls).iter_mut() {
        if !matches!(&decl.node, Decl::Class { .. } | Decl::Struct { .. }) {
            continue;
        }
        let decl = Arc::make_mut(decl);
        let from = diags.len();
        let file = decl_file(files, decl.span);
        let (name, members) = match &mut decl.node {
            Decl::Class { name, members, .. } | Decl::Struct { name, members, .. } => {
                (name, members)
            }
            _ => continue,
        };
        let mut kept: Vec<Spanned<ClassMember>> = Vec::new();
        for m in std::mem::take(members).into_iter() {
            match m.node {
                ClassMember::Method(mut f) if f.is_static => {
                    if f.is_async {
                        diags.push(
                            Diagnostic::new(Code::E108, "async static methods pending")
                                .with_span(m.span),
                        );
                        kept.push(sp(ClassMember::Method(f), m.span));
                        continue;
                    }
                    let q = format!("{name}.{}", f.name);
                    f.is_static = false;
                    f.name = q.into();
                    lifted.push(Arc::new(sp(Decl::Fn(f), m.span)));
                }
                other => kept.push(sp(other, m.span)),
            }
        }
        for m in kept.iter() {
            if let ClassMember::Method(f) = &m.node {
                let q = format!("{name}.{}", f.name);
                if lifted.iter().any(|d| matches!(&d.node, Decl::Fn(g) if &*g.name == q.as_str())) {
                    diags.push(
                        Diagnostic::new(
                            Code::E108,
                            format!("static and instance methods share `{q}`"),
                        )
                        .with_span(m.span),
                    );
                }
            }
        }
        *members = kept;
        tag_new(diags, from, file);
    }
    let mut decls = module.decls.to_vec();
    decls.extend(lifted);
    module.decls = Arc::from(decls);
}

#[derive(Clone)]
struct EnumShape {
    short: String,
    type_params: Vec<String>,
    variants: Vec<(String, Vec<Type>)>,
}

#[derive(Clone)]
struct SigShape {
    params: Vec<(String, Option<Type>)>,
    ret: Option<Type>,
    is_async: bool,
}

#[derive(Default)]
struct ImplicitInfo {
    enums: BTreeMap<String, EnumShape>,
    fns: BTreeMap<String, SigShape>,
    methods: BTreeMap<(String, String), SigShape>,
    ctors: BTreeMap<String, Vec<(String, Option<Type>)>>,
    fields: BTreeMap<String, BTreeMap<String, Type>>,
    records: BTreeMap<String, Vec<(String, Type)>>,
    consts: BTreeMap<String, Option<Type>>,
}

fn impl_short(name: &str) -> String {
    crate::prelude::short_name(name).to_string()
}

fn ty_short(t: &Type) -> Option<String> {
    t.path.last().map(|p| impl_short(p))
}

fn plain_ty(name: &str) -> Type {
    Type::named(name)
}

fn ty_with_args(name: String, args: Vec<Type>) -> Type {
    Type {
        path: vec![name.into()],
        args,
        nullable: false,
        fn_sig: None,
        tuple: Vec::new(),
        union: Vec::new(),
    }
}

fn subst_ty(t: &Type, map: &BTreeMap<String, Type>) -> Type {
    if t.path.len() == 1
        && t.args.is_empty()
        && t.tuple.is_empty()
        && t.union.is_empty()
        && t.fn_sig.is_none()
    {
        if let Some(s) = map.get(&*t.path[0]) {
            return s.clone();
        }
    }
    Type {
        path: t.path.clone(),
        args: t.args.iter().map(|a| subst_ty(a, map)).collect(),
        nullable: t.nullable,
        fn_sig: t.fn_sig.as_ref().map(|s| FnType {
            params: s.params.iter().map(|p| subst_ty(p, map)).collect(),
            ret: s.ret.as_ref().map(|r| Box::new(subst_ty(r, map))),
        }),
        tuple: t.tuple.iter().map(|x| subst_ty(x, map)).collect(),
        union: t.union.iter().map(|x| subst_ty(x, map)).collect(),
    }
}

fn sig_shape(f: &FnDecl) -> SigShape {
    SigShape {
        params: f
            .params
            .iter()
            .map(|p| (p.name.to_string(), p.ty.clone()))
            .collect(),
        ret: f.ret.clone(),
        is_async: f.is_async,
    }
}

fn wrap_async(ret: Option<Type>, is_async: bool) -> Option<Type> {
    if !is_async {
        return ret;
    }
    match ret {
        None => Some(ty_with_args("Promise".into(), vec![plain_ty("Int")])),
        Some(t) if ty_short(&t).as_deref() == Some("Promise") => Some(t),
        Some(t) => Some(ty_with_args("Promise".into(), vec![t])),
    }
}

fn body_ret_type(ret: &Option<Type>, is_async: bool) -> Option<Type> {
    if is_async {
        if let Some(t) = ret {
            if ty_short(t).as_deref() == Some("Promise") {
                return t.args.first().cloned();
            }
        }
    }
    ret.clone()
}

fn collect_implicit_info(module: &Module) -> ImplicitInfo {
    let mut info = ImplicitInfo::default();
    for decl in module.decls.iter() {
        match &decl.node {
            Decl::Enum { name, type_params, members, .. } => {
                let short = impl_short(name);
                info.enums.entry(short.clone()).or_insert(EnumShape {
                    short,
                    type_params: type_params.iter().map(|p| p.to_string()).collect(),
                    variants: members
                        .iter()
                        .map(|m| (m.name.to_string(), m.payload.clone()))
                        .collect(),
                });
            }
            Decl::Record { name, fields, .. } => {
                let short = impl_short(name);
                let list: Vec<(String, Type)> =
                    fields.iter().map(|f| (f.name.to_string(), f.ty.clone())).collect();
                info.fields
                    .entry(short.clone())
                    .or_default()
                    .extend(list.iter().cloned());
                info.records.insert(short, list);
            }
            Decl::Const { name, ty, .. } => {
                info.consts.insert(name.to_string(), ty.clone());
                info.consts.entry(impl_short(name)).or_insert_with(|| ty.clone());
            }
            Decl::Fn(f) => {
                let shape = sig_shape(f);
                info.fns.entry(f.name.to_string()).or_insert_with(|| shape.clone());
                info.fns.entry(impl_short(&f.name)).or_insert_with(|| shape.clone());
                if let Some((class, method)) = f.name.rsplit_once('.') {
                    if f.name.contains('.') {
                        info.methods
                            .entry((impl_short(class), method.to_string()))
                            .or_insert(shape);
                    }
                }
            }
            Decl::Class { name, members, .. }
            | Decl::Struct { name, members, .. }
            | Decl::Trait { name, members, .. }
            | Decl::Interface { name, members, .. } => {
                let short = impl_short(name);
                for m in members {
                    match &m.node {
                        ClassMember::Field(fd) => {
                            if let Some(t) = &fd.ty {
                                info.fields
                                    .entry(short.clone())
                                    .or_default()
                                    .insert(fd.name.to_string(), t.clone());
                            }
                        }
                        ClassMember::Method(f) => {
                            info.methods
                                .entry((short.clone(), f.name.to_string()))
                                .or_insert_with(|| sig_shape(f));
                        }
                        ClassMember::Init { params, .. } => {
                            let sig: Vec<(String, Option<Type>)> = params
                                .iter()
                                .map(|p| (p.name.to_string(), p.ty.clone()))
                                .collect();
                            info.ctors.insert(short.clone(), sig.clone());
                            info.ctors.insert(name.to_string(), sig);
                        }
                        _ => {}
                    }
                }
            }
            Decl::Extension { target, members, .. } => {
                if let Some(short) = ty_short(target) {
                    for m in members {
                        match &m.node {
                            ClassMember::Field(fd) => {
                                if let Some(t) = &fd.ty {
                                    info.fields
                                        .entry(short.clone())
                                        .or_default()
                                        .insert(fd.name.to_string(), t.clone());
                                }
                            }
                            ClassMember::Method(f) => {
                                info.methods
                                    .entry((short.clone(), f.name.to_string()))
                                    .or_insert_with(|| sig_shape(f));
                            }
                            _ => {}
                        }
                    }
                }
            }
            _ => {}
        }
    }
    let unit_variants = |names: &[&str]| -> Vec<(String, Vec<Type>)> {
        names.iter().map(|n| (n.to_string(), Vec::new())).collect()
    };
    if crate::prelude::provides("Result") && !info.enums.contains_key("Result") {
        info.enums.insert(
            "Result".into(),
            EnumShape {
                short: "Result".into(),
                type_params: vec!["T".into(), "E".into()],
                variants: vec![
                    ("Ok".into(), vec![plain_ty("T")]),
                    ("Err".into(), vec![plain_ty("E")]),
                ],
            },
        );
    }
    if crate::prelude::provides("Arch") && !info.enums.contains_key("Arch") {
        info.enums.insert(
            "Arch".into(),
            EnumShape {
                short: "Arch".into(),
                type_params: Vec::new(),
                variants: unit_variants(&["X86_64", "Aarch64", "Wasm32"]),
            },
        );
    }
    if crate::prelude::provides("OS") && !info.enums.contains_key("OS") {
        info.enums.insert(
            "OS".into(),
            EnumShape {
                short: "OS".into(),
                type_params: Vec::new(),
                variants: unit_variants(&["Linux", "Windows", "macOS", "UEFI", "WASI", "FreeBSD", "None"]),
            },
        );
    }
    info
}

fn implicit_arg_hints(
    params: &[(String, Option<Type>)],
    args: &[CallArg],
) -> Vec<Option<Type>> {
    let mut filled = vec![false; params.len()];
    let mut out = Vec::with_capacity(args.len());
    for a in args {
        if let Some(nm) = &a.name {
            match params.iter().position(|(pn, _)| pn == &**nm) {
                Some(i) => {
                    filled[i] = true;
                    out.push(params[i].1.clone());
                }
                None => out.push(None),
            }
        } else {
            match filled.iter().position(|f| !f) {
                Some(i) => {
                    filled[i] = true;
                    out.push(params[i].1.clone());
                }
                None => out.push(None),
            }
        }
    }
    out
}

struct ImplicitResolve<'a> {
    info: &'a ImplicitInfo,
    scopes: Vec<BTreeMap<String, Option<Type>>>,
    ret: Option<Type>,
    class: Option<String>,
    depth: u32,
    diags: Vec<Diagnostic>,
}

impl<'a> ImplicitResolve<'a> {
    fn declare(&mut self, name: &str, ty: Option<Type>) {
        if let Some(s) = self.scopes.last_mut() {
            s.insert(name.to_string(), ty);
        }
    }

    fn lookup(&self, name: &str) -> Option<Option<Type>> {
        for s in self.scopes.iter().rev() {
            if let Some(t) = s.get(name) {
                return Some(t.clone());
            }
        }
        if let Some(t) = self.info.consts.get(name) {
            return Some(t.clone());
        }
        let short = impl_short(name);
        if let Some(t) = self.info.consts.get(&short) {
            return Some(t.clone());
        }
        None
    }

    fn shadowed(&self, name: &str) -> bool {
        self.scopes.iter().rev().any(|s| s.contains_key(name))
    }

    fn enum_shape(&self, t: &Type) -> Option<&'a EnumShape> {
        ty_short(t).and_then(|s| self.info.enums.get(&s))
    }

    fn variant_exists(&self, t: &Type, variant: &str) -> bool {
        self.enum_shape(t)
            .is_some_and(|s| s.variants.iter().any(|(v, _)| v == variant))
    }

    fn payload_hints(&self, exp: &Type, variant: &str) -> Option<Vec<Option<Type>>> {
        let shape = self.enum_shape(exp)?;
        let payload = shape
            .variants
            .iter()
            .find(|(v, _)| v == variant)
            .map(|(_, p)| p.clone())?;
        let mut map = BTreeMap::new();
        for (i, tp) in shape.type_params.iter().enumerate() {
            if let Some(a) = exp.args.get(i) {
                map.insert(tp.clone(), a.clone());
            }
        }
        Some(
            payload
                .iter()
                .map(|p| Some(subst_ty(p, &map)))
                .collect(),
        )
    }

    fn infer(&self, e: &Expr) -> Option<Type> {
        self.infer_d(e, 0)
    }

    fn infer_d(&self, e: &Expr, depth: u32) -> Option<Type> {
        if depth > 64 {
            return None;
        }
        match e {
            Expr::Int(_) => Some(plain_ty("Int")),
            Expr::UInt(_) => Some(plain_ty("UInt")),
            Expr::Float(_) => Some(plain_ty("Float")),
            Expr::Bool(_) => Some(plain_ty("Bool")),
            Expr::Interp(_) => Some(plain_ty("String")),
            Expr::RegexLit { .. } => Some(plain_ty("Pattern")),
            Expr::Markup(m) => {
                let Some(callee) = &m.callee else {
                    return Some(plain_ty("Array"));
                };
                let tag = Self::markup_tag_name(&callee.node)?;
                let short = tag.rsplit('.').next().unwrap_or(&tag);
                let root = tag.split('.').next().unwrap_or(short);
                if self.shadowed(root) {
                    return None;
                }
                let sig = self
                    .info
                    .fns
                    .get(&tag)
                    .or_else(|| self.info.fns.get(short))?;
                wrap_async(sig.ret.clone(), sig.is_async)
            }
            Expr::Bytes(_) => Some(ty_with_args("Array".into(), vec![plain_ty("Byte")])),
            Expr::Null => None,
            Expr::Ident(n) => self.lookup(n).flatten(),
            Expr::This => self.class.as_ref().map(|c| plain_ty(c)),
            Expr::Super => self.class.as_ref().map(|c| plain_ty(c)),
            Expr::Index { base, .. } => {
                let bt = self.infer_d(&base.node, depth + 1)?;
                if ty_short(&bt).as_deref() == Some("Array") {
                    bt.args.first().cloned()
                } else {
                    None
                }
            }
            Expr::Member { base, field } => {
                if let Expr::Ident(root) = &base.node {
                    if !self.shadowed(root) {
                        let rs = impl_short(root);
                        if let Some(shape) = self.info.enums.get(&rs) {
                            if shape.variants.iter().any(|(v, _)| &**v == &**field) {
                                return Some(plain_ty(&rs));
                            }
                        }
                    }
                }
                let bt = self.infer_d(&base.node, depth + 1)?;
                let bs = ty_short(&bt)?;
                self.info
                    .fields
                    .get(&bs)
                    .and_then(|f| f.get(&field[..]))
                    .cloned()
            }
            Expr::TupleGet { base, index } => {
                let bt = self.infer_d(&base.node, depth + 1)?;
                bt.tuple.get(*index as usize).cloned()
            }
            Expr::Tuple(items) => Some(Type {
                path: Vec::new(),
                args: Vec::new(),
                nullable: false,
                fn_sig: None,
                tuple: items
                    .iter()
                    .map(|i| self.infer_d(&i.node, depth + 1).unwrap_or_else(|| plain_ty("Any")))
                    .collect(),
                union: Vec::new(),
            }),
            Expr::Array(items) => {
                for it in items {
                    if it.spread {
                        continue;
                    }
                    if let Some(t) = self.infer_d(&it.expr.node, depth + 1) {
                        return Some(ty_with_args("Array".into(), vec![t]));
                    }
                }
                None
            }
            Expr::Binary { op, lhs, rhs } => match op {
                BinOp::Eq | BinOp::NotEq | BinOp::Lt | BinOp::LtEq | BinOp::Gt | BinOp::GtEq
                | BinOp::And | BinOp::Or => Some(plain_ty("Bool")),
                _ => self
                    .infer_d(&lhs.node, depth + 1)
                    .or_else(|| self.infer_d(&rhs.node, depth + 1)),
            },
            Expr::Unary { op, rhs } => match op {
                UnOp::Not => Some(plain_ty("Bool")),
                _ => self.infer_d(&rhs.node, depth + 1),
            },
            Expr::Postfix { expr, .. } => self.infer_d(&expr.node, depth + 1),
            Expr::Cast { ty, .. } => Some((**ty).clone()),
            Expr::Is { .. } => Some(plain_ty("Bool")),
            Expr::Ternary { then, otherwise, .. } => self
                .infer_d(&then.node, depth + 1)
                .or_else(|| self.infer_d(&otherwise.node, depth + 1)),
            Expr::Coalesce { lhs, .. } => self.infer_d(&lhs.node, depth + 1).map(|mut t| {
                t.nullable = false;
                t
            }),
            Expr::OptChain { base, field } => {
                let bt = self.infer_d(&base.node, depth + 1)?;
                let bs = ty_short(&bt)?;
                self.info
                    .fields
                    .get(&bs)
                    .and_then(|f| f.get(&field[..]))
                    .cloned()
                    .map(|mut t| {
                        t.nullable = false;
                        t
                    })
            }
            Expr::Call { callee, type_args, .. } => match &callee.node {
                Expr::Ident(n) => {
                    if self.shadowed(n) {
                        None
                    } else if let Some(s) = self.info.fns.get(&impl_short(n)) {
                        wrap_async(s.ret.clone(), s.is_async)
                    } else if self.info.records.contains_key(&impl_short(n)) {
                        Some(plain_ty(&impl_short(n)))
                    } else {
                        None
                    }
                }
                Expr::Member { base, field } => {
                    if let Expr::Ident(root) = &base.node {
                        if !self.shadowed(root) {
                            let rs = impl_short(root);
                            if let Some(shape) = self.info.enums.get(&rs) {
                                if shape.variants.iter().any(|(v, _)| &**v == &**field) {
                                    return Some(ty_with_args(rs, type_args.clone()));
                                }
                            }
                        }
                    }
                    if let Some(bt) = self.infer_d(&base.node, depth + 1) {
                        let bs = ty_short(&bt)?;
                        if let Some(s) = self.info.methods.get(&(bs, field.to_string())) {
                            return wrap_async(s.ret.clone(), s.is_async);
                        }
                    }
                    if let Expr::Ident(root) = &base.node {
                        if !self.shadowed(root) {
                            let key = (impl_short(root), field.to_string());
                            if let Some(s) = self.info.methods.get(&key) {
                                return wrap_async(s.ret.clone(), s.is_async);
                            }
                        }
                    }
                    None
                }
                _ => None,
            },
            Expr::New { target, type_args, .. } => {
                Some(ty_with_args(impl_short(target), type_args.clone()))
            }
            Expr::Await(inner) => {
                let t = self.infer_d(&inner.node, depth + 1)?;
                if ty_short(&t).as_deref() == Some("Promise") {
                    t.args.first().cloned()
                } else {
                    None
                }
            }
            Expr::Propagate(inner) => self.infer_d(&inner.node, depth + 1),
            Expr::Closure { ret, is_async, .. } => {
                let r = ret.as_deref().map(|t| t.clone());
                body_ret_type(&r, *is_async)
            }
            Expr::Switch { cases, .. } => {
                for c in cases {
                    if let SwitchExprBody::Expr(e) = &c.body {
                        if let Some(t) = self.infer_d(&e.node, depth + 1) {
                            return Some(t);
                        }
                    }
                }
                None
            }
            Expr::OptCall { base, field, .. } => {
                let bt = self.infer_d(&base.node, depth + 1)?;
                let bs = ty_short(&bt)?;
                self.info
                    .methods
                    .get(&(bs, field.to_string()))
                    .and_then(|s| s.ret.clone())
                    .map(|mut t| {
                        t.nullable = false;
                        t
                    })
            }
            _ => None,
        }
    }

    fn walk_args(&mut self, args: &mut [CallArg], hints: Option<Vec<Option<Type>>>) {
        match hints {
            Some(hints) => {
                for (i, a) in args.iter_mut().enumerate() {
                    let exp = hints.get(i).cloned().unwrap_or(None);
                    self.walk_expr(&mut a.value, exp);
                }
            }
            None => {
                for a in args.iter_mut() {
                    self.walk_expr(&mut a.value, None);
                }
            }
        }
    }

    fn sig_hints(&self, sig: &SigShape, args: &[CallArg]) -> Vec<Option<Type>> {
        implicit_arg_hints(&sig.params, args)
    }

    fn method_hints(&self, bt: &Type, field: &str, args: &[CallArg]) -> Option<Vec<Option<Type>>> {
        let bs = ty_short(bt)?;
        if bs == "Array" && field == "push" {
            return Some(vec![bt.args.first().cloned()]);
        }
        if bs == "Result" && field == "unwrapOr" {
            return Some(vec![bt.args.first().cloned()]);
        }
        self.info
            .methods
            .get(&(bs, field.to_string()))
            .map(|s| self.sig_hints(s, args))
    }

    fn call_param_hints(&self, callee: &Expr, args: &[CallArg]) -> Option<Vec<Option<Type>>> {
        match callee {
            Expr::Ident(n) => {
                if self.shadowed(n) {
                    None
                } else if let Some(s) = self.info.fns.get(&impl_short(n)) {
                    Some(self.sig_hints(s, args))
                } else if let Some(fields) = self.info.records.get(&impl_short(n)) {
                    let params: Vec<(String, Option<Type>)> =
                        fields.iter().map(|(k, v)| (k.clone(), Some(v.clone()))).collect();
                    Some(implicit_arg_hints(&params, args))
                } else {
                    None
                }
            }
            Expr::Member { base, field } => {
                if let Some(bt) = self.infer(&base.node) {
                    if let Some(h) = self.method_hints(&bt, field, args) {
                        return Some(h);
                    }
                }
                if let Expr::Ident(root) = &base.node {
                    if !self.shadowed(root) {
                        let key = (impl_short(root), field.to_string());
                        if let Some(s) = self.info.methods.get(&key) {
                            return Some(self.sig_hints(s, args));
                        }
                    }
                }
                None
            }
            _ => None,
        }
    }

    fn walk_block(&mut self, b: &mut Block) {
        self.scopes.push(BTreeMap::new());
        for st in b.stmts.iter_mut() {
            self.walk_stmt(&mut st.node);
        }
        self.scopes.pop();
    }

    fn walk_stmt(&mut self, s: &mut Stmt) {
        match s {
            Stmt::Var { name, ty, value, .. } => {
                let exp = ty.clone();
                self.walk_expr(value, exp);
                let declared = ty.clone().or_else(|| self.infer(&value.node));
                self.declare(name, declared);
            }
            Stmt::DestructureTuple { names, ty, value, .. } => {
                let exp = ty.clone();
                self.walk_expr(value, exp);
                for (i, n) in names.iter().enumerate() {
                    let t = ty.as_ref().and_then(|t| t.tuple.get(i).cloned());
                    self.declare(n, t);
                }
            }
            Stmt::DestructureRecord { fields, value, .. } => {
                self.walk_expr(value, None);
                for (_, local) in fields.iter() {
                    self.declare(local, None);
                }
            }
            Stmt::DestructureArray { names, rest, value, .. } => {
                self.walk_expr(value, None);
                for n in names.iter().chain(rest.iter()) {
                    self.declare(n, None);
                }
            }
            Stmt::Assign { target, op, value, .. } => {
                if matches!(op, AssignOp::Eq) {
                    let tt = self.infer(&target.node);
                    self.walk_expr(value, tt);
                } else {
                    self.walk_expr(value, None);
                }
                self.walk_expr(target, None);
            }
            Stmt::Expr(e) => self.walk_expr(e, None),
            Stmt::Assert(e) => self.walk_expr(e, None),
            Stmt::Throw(Some(e)) => self.walk_expr(e, None),
            Stmt::Throw(None) => {}
            Stmt::Return(Some(e)) => {
                let exp = self.ret.clone();
                self.walk_expr(e, exp);
            }
            Stmt::Return(None) => {}
            Stmt::If { cond, then, otherwise } => {
                match cond {
                    IfCond::Expr(e) => self.walk_expr(e, None),
                    IfCond::Let { name, value } => {
                        self.walk_expr(value, None);
                        let t = self.infer(&value.node);
                        self.declare(name, t);
                    }
                }
                self.walk_block(then);
                if let Some(el) = otherwise {
                    match el {
                        Else::Block(b) => self.walk_block(b),
                        Else::If(st) => self.walk_stmt(&mut st.node),
                    }
                }
            }
            Stmt::For { binding, iter, body } => {
                self.walk_expr(iter, None);
                let elem = self.infer(&iter.node).and_then(|t| {
                    if ty_short(&t).as_deref() == Some("Array") {
                        t.args.first().cloned()
                    } else if matches!(iter.node, Expr::Range { .. }) {
                        Some(plain_ty("Int"))
                    } else {
                        None
                    }
                });
                match binding {
                    ForBinding::One(n) => self.declare(n, elem),
                    ForBinding::Many(ns) => {
                        for n in ns {
                            self.declare(n, None);
                        }
                    }
                }
                self.walk_block(body);
            }
            Stmt::While { cond, body } => {
                self.walk_expr(cond, None);
                self.walk_block(body);
            }
            Stmt::DoWhile { body, cond } => {
                self.walk_block(body);
                self.walk_expr(cond, None);
            }
            Stmt::Switch { scrutinee, cases, default } => {
                self.walk_expr(scrutinee, None);
                for c in cases.iter_mut() {
                    if let Some(g) = &mut c.guard {
                        self.walk_expr(g, None);
                    }
                    for st in c.body.iter_mut() {
                        self.walk_stmt(&mut st.node);
                    }
                }
                if let Some(stmts) = default {
                    for st in stmts.iter_mut() {
                        self.walk_stmt(&mut st.node);
                    }
                }
            }
            Stmt::Defer(b) => self.walk_block(b),
            Stmt::Guard { name, value, otherwise } => {
                self.walk_expr(value, None);
                let t = self.infer(&value.node);
                self.declare(name, t);
                self.walk_block(otherwise);
            }
            Stmt::Try { body, catch, finally } => {
                self.walk_block(body);
                if let Some((name, block)) = catch {
                    self.declare(name, None);
                    self.walk_block(block);
                }
                if let Some(f) = finally {
                    self.walk_block(f);
                }
            }
            Stmt::UnsafeBlock(b) => self.walk_block(b),
            Stmt::ArenaBlock { arena, body } => {
                self.walk_expr(arena, None);
                self.walk_block(body);
            }
            Stmt::Slot { body, .. } => self.walk_block(body),
            Stmt::Spread { value } => self.walk_expr(value, None),
            Stmt::Break | Stmt::Continue | Stmt::Fallthrough | Stmt::Pass | Stmt::Empty => {}
        }
    }

    fn walk_expr(&mut self, e: &mut Spanned<Expr>, expected: Option<Type>) {
        if self.depth >= 64 {
            return;
        }
        self.depth += 1;
        self.walk_expr_inner(e, expected);
        self.depth -= 1;
    }

    fn markup_tag_name(callee: &Expr) -> Option<String> {
        fn go(e: &Expr, parts: &mut Vec<String>) -> bool {
            match e {
                Expr::Ident(n) => {
                    parts.push(n.to_string());
                    true
                }
                Expr::Member { base, field } => {
                    if go(&base.node, parts) {
                        parts.push(field.to_string());
                        true
                    } else {
                        false
                    }
                }
                _ => false,
            }
        }
        let mut parts = Vec::new();
        if go(callee, &mut parts) {
            Some(parts.join("."))
        } else {
            None
        }
    }

    fn markup_sig(&self, m: &MarkupExpr) -> Option<SigShape> {
        let callee = m.callee.as_ref()?;
        let root = match &callee.node {
            Expr::Ident(n) => Some(n.to_string()),
            Expr::Member { base, .. } => match &base.node {
                Expr::Ident(n) => Some(n.to_string()),
                _ => None,
            },
            _ => None,
        };
        if let Some(root) = &root {
            if self.shadowed(root) {
                return None;
            }
        }
        let tag = Self::markup_tag_name(&callee.node)?;
        let short = tag.rsplit('.').next().unwrap_or(&tag).to_string();
        self.info
            .fns
            .get(&tag)
            .or_else(|| self.info.fns.get(&short))
            .cloned()
    }

    fn rewrite_markup_node(&mut self, node: Expr, span: Span) -> Expr {
        let Expr::Markup(mut m) = node else {
            return node;
        };
        let sig = self.markup_sig(&m);
        let param_ty = |name: &str| -> Option<Type> {
            sig.as_ref().and_then(|s| {
                s.params
                    .iter()
                    .find(|(n, _)| n == name)
                    .and_then(|(_, t)| t.clone())
            })
        };
        let children_ty = param_ty("children");
        let children_elem_ty = children_ty
            .as_ref()
            .filter(|t| ty_short(t).as_deref() == Some("Array"))
            .and_then(|t| t.args.first().cloned());
        for attr in m.attrs.iter_mut() {
            if let Some(v) = &mut attr.value {
                let hint = param_ty(&attr.name);
                self.walk_expr(v, hint);
            }
        }
        for child in m.children.iter_mut() {
            match child {
                MarkupChild::Element(e) => {
                    let hint = children_elem_ty.clone();
                    self.walk_expr(e, hint);
                }
                MarkupChild::Expr(e) => self.walk_expr(e, None),
                MarkupChild::Text { .. } => {}
            }
        }
        let tag_display = m
            .callee
            .as_ref()
            .and_then(|c| Self::markup_tag_name(&c.node))
            .unwrap_or_default();
        let has_text_param = sig
            .as_ref()
            .is_some_and(|s| s.params.iter().any(|(n, _)| n == "text"));
        let has_children_param = sig
            .as_ref()
            .is_some_and(|s| s.params.iter().any(|(n, _)| n == "children"));
        let text_children: Vec<&MarkupChild> = m
            .children
            .iter()
            .filter(|c| matches!(c, MarkupChild::Text { .. }))
            .collect();
        let elem_children: Vec<&MarkupChild> = m
            .children
            .iter()
            .filter(|c| !matches!(c, MarkupChild::Text { .. }))
            .collect();
        if let Some(sig) = &sig {
            let valid_params: Vec<&str> = sig.params.iter().map(|(n, _)| n.as_str()).collect();
            let mut seen: BTreeSet<String> = BTreeSet::new();
            for attr in &m.attrs {
                if !seen.insert(attr.name.to_string()) {
                    self.diags.push(
                        Diagnostic::new(
                            Code::E108,
                            format!("duplicate attribute `{}` on `<{tag_display}>`", attr.name),
                        )
                        .with_span(attr.name_span),
                    );
                } else if !sig.params.iter().any(|(n, _)| n == &*attr.name) {
                    self.diags.push(
                        Diagnostic::new(
                            Code::E108,
                            format!(
                                "unknown attribute `{}` on `<{tag_display}>`; valid attributes are: {}",
                                attr.name,
                                valid_params.join(", ")
                            ),
                        )
                        .with_span(attr.name_span),
                    );
                }
            }
            if !text_children.is_empty() {
                match &text_children[0] {
                    MarkupChild::Text { span: text_span, .. } => {
                        if m.attrs.iter().any(|a| &*a.name == "text") {
                            self.diags.push(
                                Diagnostic::new(
                                    Code::E108,
                                    format!("`text` on `<{tag_display}>` is already set by an attribute; remove the text content or the attribute"),
                                )
                                .with_span(*text_span),
                            );
                        } else if !has_text_param {
                            self.diags.push(
                                Diagnostic::new(
                                    Code::E108,
                                    format!("`<{tag_display}>` has no `text` parameter; wrap the text in <Text>...</Text> or add a `text` parameter"),
                                )
                                .with_span(*text_span),
                            );
                        } else if let Some(tt) = param_ty("text") {
                            if let Some(short) = ty_short(&tt) {
                                if !matches!(short.as_str(), "String" | "Char" | "Any") {
                                    self.diags.push(
                                        Diagnostic::new(
                                            Code::E108,
                                            format!("`text` parameter of `<{tag_display}>` is `{short}`, not `String`"),
                                        )
                                        .with_span(*text_span),
                                    );
                                }
                            }
                        }
                        if text_children.len() > 1 {
                            if let MarkupChild::Text { span: second, .. } = text_children[1] {
                                self.diags.push(
                                    Diagnostic::new(
                                        Code::E108,
                                        format!("duplicate text content in `<{tag_display}>`; wrap a <Text> element around interrupting content"),
                                    )
                                    .with_span(*second),
                                );
                            }
                        }
                        if !elem_children.is_empty() {
                            self.diags.push(
                                Diagnostic::new(
                                    Code::E108,
                                    format!("text content cannot be mixed with element or expression children in `<{tag_display}>`; wrap the text in <Text>...</Text>"),
                                )
                                .with_span(*text_span),
                            );
                        }
                    }
                    _ => {}
                }
            }
            if !elem_children.is_empty() && !has_children_param {
                let child_span = match &elem_children[0] {
                    MarkupChild::Element(e) => e.span,
                    MarkupChild::Expr(e) => e.span,
                    MarkupChild::Text { span, .. } => *span,
                };
                self.diags.push(
                    Diagnostic::new(
                        Code::E108,
                        format!("`<{tag_display}>` has no `children` parameter and cannot contain elements; add a trailing `children` parameter or remove the children"),
                    )
                    .with_span(child_span),
                );
            }
        }
        let first_text: Option<(String, Span)> = text_children.first().and_then(|c| match c {
            MarkupChild::Text { text, span } => Some((text.clone(), *span)),
            _ => None,
        });
        let children_span: Option<Span> = match (elem_children.first(), elem_children.last()) {
            (Some(first), Some(last)) => {
                let start = match first {
                    MarkupChild::Element(e) => e.span.start,
                    MarkupChild::Expr(e) => e.span.start,
                    MarkupChild::Text { span, .. } => span.start,
                };
                let end = match last {
                    MarkupChild::Element(e) => e.span.end,
                    MarkupChild::Expr(e) => e.span.end,
                    MarkupChild::Text { span, .. } => span.end,
                };
                Some(Span { start, end })
            }
            _ => None,
        };
        let is_fragment = m.callee.is_none();
        let mut elems: Vec<ArrayElem> = Vec::new();
        for child in std::mem::take(&mut m.children) {
            match child {
                MarkupChild::Text { text, span } => {
                    if is_fragment {
                        elems.push(ArrayElem {
                            spread: false,
                            expr: sp(Expr::Interp(vec![InterpPart::Text(text)]), span),
                        });
                    }
                }
                MarkupChild::Element(e) => {
                    let spread = matches!(e.node, Expr::Array(_));
                    elems.push(ArrayElem { spread, expr: e });
                }
                MarkupChild::Expr(e) => {
                    let spread = self
                        .infer(&e.node)
                        .is_some_and(|t| ty_short(&t).as_deref() == Some("Array"));
                    elems.push(ArrayElem { spread, expr: e });
                }
            }
        }
        let Some(callee) = m.callee.take() else {
            return Expr::Array(elems);
        };
        let mut args: Vec<CallArg> = Vec::new();
        for attr in &m.attrs {
            let value = match &attr.value {
                Some(v) => v.clone(),
                None => sp(Expr::Bool(true), attr.name_span),
            };
            args.push(CallArg {
                name: Some(attr.name.clone()),
                value,
            });
        }
        if let Some((text, text_span)) = &first_text {
            if !m.attrs.iter().any(|a| &*a.name == "text") {
                args.push(CallArg {
                    name: Some(Arc::from("text")),
                    value: sp(
                        Expr::Interp(vec![InterpPart::Text(text.clone())]),
                        *text_span,
                    ),
                });
            }
        }
        if let Some(cspan) = children_span {
            args.push(CallArg {
                name: Some(Arc::from("children")),
                value: sp(Expr::Array(elems), cspan),
            });
        }
        let _ = span;
        Expr::Call {
            callee,
            type_args: std::mem::take(&mut m.type_args),
            args,
            trailing: None,
        }
    }

    fn walk_expr_inner(&mut self, e: &mut Spanned<Expr>, expected: Option<Type>) {
        if matches!(e.node, Expr::Markup(_)) {
            let span = e.span;
            let node = std::mem::replace(&mut e.node, Expr::Null);
            e.node = self.rewrite_markup_node(node, span);
            return;
        }
        match &mut e.node {
            Expr::Ident(_)
            | Expr::This
            | Expr::Super
            | Expr::Bool(_)
            | Expr::Null
            | Expr::Int(_)
            | Expr::UInt(_)
            | Expr::Float(_)
            | Expr::Bytes(_)
            | Expr::RegexLit { .. } => {}
            Expr::Markup(_) => {
                debug_assert!(false, "markup is rewritten before the match");
            }
            Expr::ImplicitMember(path) => {
                if path.len() == 1 {
                    if let Some(exp) = &expected {
                        let vname = path[0].to_string();
                        if self.variant_exists(exp, &vname) {
                            let short = ty_short(exp).unwrap_or_default();
                            let span = e.span;
                            e.node = Expr::Member {
                                base: Box::new(sp(Expr::Ident(short.into()), span)),
                                field: vname.into(),
                            };
                        }
                    }
                }
            }
            Expr::Interp(parts) => {
                for p in parts.iter_mut() {
                    if let InterpPart::Expr(x) = p {
                        self.walk_expr(x, None);
                    }
                }
            }
            Expr::Array(items) => {
                let mut elem = expected.as_ref().and_then(|t| {
                    if ty_short(t).as_deref() == Some("Array") {
                        t.args.first().cloned()
                    } else {
                        None
                    }
                });
                if elem.is_none() {
                    for it in items.iter() {
                        if !it.spread {
                            elem = self.infer(&it.expr.node);
                            if elem.is_some() {
                                break;
                            }
                        }
                    }
                }
                for it in items.iter_mut() {
                    let exp = if it.spread { None } else { elem.clone() };
                    self.walk_expr(&mut it.expr, exp);
                }
            }
            Expr::Tuple(items) => {
                for (i, it) in items.iter_mut().enumerate() {
                    let exp = expected
                        .as_ref()
                        .and_then(|t| t.tuple.get(i).cloned());
                    self.walk_expr(it, exp);
                }
            }
            Expr::Record(fields) => {
                let rec = expected
                    .as_ref()
                    .and_then(|t| ty_short(t))
                    .and_then(|s| self.info.records.get(&s).cloned());
                for f in fields.iter_mut() {
                    match f {
                        RecordEntry::Field(name, v) => {
                            let exp = rec.as_ref().and_then(|m| {
                                m.iter().find(|(k, _)| k == &**name).map(|(_, t)| t.clone())
                            });
                            self.walk_expr(v, exp);
                        }
                        RecordEntry::Spread(v) => self.walk_expr(v, None),
                    }
                }
            }
            Expr::MapLiteral(entries) => {
                for en in entries.iter_mut() {
                    match en {
                        MapEntry::Field(_, v) | MapEntry::Spread(v) => self.walk_expr(v, None),
                    }
                }
            }
            Expr::Binary { op, lhs, rhs } => {
                if matches!(op, BinOp::Eq | BinOp::NotEq) {
                    let lt = self.infer(&lhs.node);
                    let rt = self.infer(&rhs.node);
                    self.walk_expr(lhs, rt);
                    self.walk_expr(rhs, lt);
                } else {
                    self.walk_expr(lhs, None);
                    self.walk_expr(rhs, None);
                }
            }
            Expr::Unary { rhs, .. } => self.walk_expr(rhs, None),
            Expr::Postfix { expr, .. } => self.walk_expr(expr, expected),
            Expr::Ternary { cond, then, otherwise } => {
                self.walk_expr(cond, None);
                let branch = expected
                    .or_else(|| self.infer(&then.node))
                    .or_else(|| self.infer(&otherwise.node));
                self.walk_expr(then, branch.clone());
                self.walk_expr(otherwise, branch);
            }
            Expr::Coalesce { lhs, rhs } => {
                let lt = self.infer(&lhs.node).map(|mut t| {
                    t.nullable = false;
                    t
                });
                self.walk_expr(lhs, None);
                self.walk_expr(rhs, lt);
            }
            Expr::Range { lo, hi, .. } => {
                self.walk_expr(lo, None);
                self.walk_expr(hi, None);
            }
            Expr::Call { callee, type_args, args, trailing } => {
                let implicit = match &callee.node {
                    Expr::ImplicitMember(p) if p.len() == 1 => Some(p[0].to_string()),
                    _ => None,
                };
                if let Some(vname) = implicit {
                    let hints = expected
                        .as_ref()
                        .and_then(|exp| self.payload_hints(exp, &vname));
                    if let Some(exp) = &expected {
                        if self.variant_exists(exp, &vname) {
                            let short = ty_short(exp).unwrap_or_default();
                            let span = callee.span;
                            callee.node = Expr::Member {
                                base: Box::new(sp(Expr::Ident(short.into()), span)),
                                field: vname.into(),
                            };
                        }
                    }
                    self.walk_args(args, hints);
                } else {
                    let qualified_enum = match &callee.node {
                        Expr::Member { base, field } => match &base.node {
                            Expr::Ident(root) if !self.shadowed(root) => {
                                let rs = impl_short(root);
                                if self
                                    .info
                                    .enums
                                    .get(&rs)
                                    .is_some_and(|s| s.variants.iter().any(|(v, _)| v == &**field))
                                {
                                    Some((rs, field.to_string(), root.to_string()))
                                } else {
                                    None
                                }
                            }
                            _ => None,
                        },
                        _ => None,
                    };
                    if let Some((rs, vname, root_name)) = qualified_enum {
                        let exp_ty = if !type_args.is_empty() {
                            Some(ty_with_args(rs.clone(), type_args.clone()))
                        } else {
                            expected
                                .clone()
                                .filter(|t| ty_short(t).as_deref() == Some(rs.as_str()))
                        };
                        let hints = exp_ty
                            .as_ref()
                            .and_then(|exp| self.payload_hints(exp, &vname));
                        let _ = root_name;
                        self.walk_expr(callee, None);
                        self.walk_args(args, hints);
                    } else {
                        let hints = self.call_param_hints(&callee.node, args);
                        self.walk_expr(callee, None);
                        self.walk_args(args, hints);
                    }
                }
                if let Some(b) = trailing {
                    self.walk_block(b);
                }
            }
            Expr::New { target, args, .. } => {
                let hints = self
                    .info
                    .ctors
                    .get(&**target)
                    .or_else(|| self.info.ctors.get(&impl_short(target)))
                    .map(|params| implicit_arg_hints(params, args));
                self.walk_args(args, hints);
            }
            Expr::Index { base, index } => {
                self.walk_expr(base, None);
                self.walk_expr(index, None);
            }
            Expr::Member { base, .. } => self.walk_expr(base, None),
            Expr::TupleGet { base, .. } => self.walk_expr(base, None),
            Expr::Cast { expr, ty } => {
                let exp = Some((**ty).clone());
                self.walk_expr(expr, exp);
            }
            Expr::Is { base, .. } => self.walk_expr(base, None),
            Expr::OptChain { base, .. } => self.walk_expr(base, None),
            Expr::OptCall { base, field, args } => {
                let hints = self.infer(&base.node).and_then(|bt| {
                    let bs = ty_short(&bt)?;
                    self.info
                        .methods
                        .get(&(bs, field.to_string()))
                        .map(|s| self.sig_hints(s, args))
                });
                self.walk_expr(base, None);
                self.walk_args(args, hints);
            }
            Expr::Macro { args, .. } => {
                for a in args.iter_mut() {
                    self.walk_expr(a, None);
                }
            }
            Expr::Closure { params, ret, is_async, body, .. } => {
                let outer_ret = self.ret.take();
                let closure_ret = ret.as_deref().map(|t| t.clone());
                self.ret = body_ret_type(&closure_ret, *is_async);
                self.scopes.push(BTreeMap::new());
                for p in params.iter() {
                    self.declare(&p.name, p.ty.clone());
                }
                for p in params.iter_mut() {
                    if let Some(d) = &mut p.default {
                        let exp = p.ty.clone();
                        self.walk_expr(d, exp);
                    }
                }
                match body {
                    FnBody::Block(b) => self.walk_block(b),
                    FnBody::Expr(inner) => {
                        let exp = self.ret.clone();
                        self.walk_expr(inner, exp);
                    }
                }
                self.scopes.pop();
                self.ret = outer_ret;
            }
            Expr::UnsafeBlock(b) => self.walk_block(b),
            Expr::Await(inner) => {
                let exp = expected.and_then(|t| {
                    if ty_short(&t).as_deref() == Some("Promise") {
                        t.args.first().cloned()
                    } else {
                        Some(t)
                    }
                });
                self.walk_expr(inner, exp);
            }
            Expr::Propagate(inner) => self.walk_expr(inner, expected),
            Expr::Switch { scrutinee, cases, default } => {
                self.walk_expr(scrutinee, None);
                for c in cases.iter_mut() {
                    if let Some(g) = &mut c.guard {
                        self.walk_expr(g, None);
                    }
                    match &mut c.body {
                        SwitchExprBody::Expr(x) => self.walk_expr(x, expected.clone()),
                        SwitchExprBody::Block(b) => self.walk_block(b),
                    }
                }
                if let Some(d) = default {
                    match d {
                        SwitchExprBody::Expr(x) => self.walk_expr(x, expected.clone()),
                        SwitchExprBody::Block(b) => self.walk_block(b),
                    }
                }
            }
        }
    }

    fn walk_params_defaults(&mut self, params: &mut [Param]) {
        for p in params.iter() {
            self.declare(&p.name, p.ty.clone());
        }
        for p in params.iter_mut() {
            if let Some(d) = &mut p.default {
                let exp = p.ty.clone();
                self.walk_expr(d, exp);
            }
        }
    }

    fn walk_fn(&mut self, f: &mut FnDecl, class: Option<String>) {
        let outer_ret = self.ret.take();
        let outer_class = self.class.take();
        self.class = class;
        self.ret = body_ret_type(&f.ret, f.is_async);
        self.scopes.push(BTreeMap::new());
        self.walk_params_defaults(&mut f.params);
        match &mut f.body {
            FnBody::Block(b) => self.walk_block(b),
            FnBody::Expr(inner) => {
                let exp = self.ret.clone();
                self.walk_expr(inner, exp);
            }
        }
        self.scopes.pop();
        self.ret = outer_ret;
        self.class = outer_class;
    }

    fn walk_init(&mut self, params: &mut [Param], body: &mut Block) {
        let outer_ret = self.ret.take();
        self.ret = None;
        self.scopes.push(BTreeMap::new());
        self.walk_params_defaults(params);
        self.walk_block(body);
        self.scopes.pop();
        self.ret = outer_ret;
    }

    fn walk_members(&mut self, members: &mut [Spanned<ClassMember>], class: Option<String>) {
        for m in members.iter_mut() {
            match &mut m.node {
                ClassMember::Field(fd) => {
                    if let Some(v) = &mut fd.value {
                        let exp = fd.ty.clone();
                        self.walk_expr(v, exp);
                    }
                }
                ClassMember::Method(f) => self.walk_fn(f, class.clone()),
                ClassMember::Init { params, body } => {
                    let outer = self.class.take();
                    self.class = class.clone();
                    self.walk_init(params, body);
                    self.class = outer;
                }
                ClassMember::Deinit(b) => {
                    let outer = self.class.take();
                    self.class = class.clone();
                    self.walk_block(b);
                    self.class = outer;
                }
                ClassMember::OnReload { params, body } => {
                    let outer = self.class.take();
                    self.class = class.clone();
                    self.walk_init(params, body);
                    self.class = outer;
                }
            }
        }
    }

    fn resolve(&mut self, module: &mut Module) {
        for decl in Arc::make_mut(&mut module.decls).iter_mut() {
            let decl = Arc::make_mut(decl);
            match &mut decl.node {
                Decl::Fn(f) => self.walk_fn(f, None),
                Decl::Class { name, members, .. } | Decl::Struct { name, members, .. } => {
                    let short = impl_short(name);
                    self.walk_members(members, Some(short));
                }
                Decl::Trait { name, members, .. } | Decl::Interface { name, members, .. } => {
                    let short = impl_short(name);
                    self.walk_members(members, Some(short));
                }
                Decl::Extension { target, members, .. } => {
                    let short = ty_short(target);
                    self.walk_members(members, short);
                }
                Decl::Const { ty, value, .. } => {
                    let exp = ty.clone();
                    self.walk_expr(value, exp);
                }
                Decl::Stmt(s) => self.walk_stmt(&mut s.node),
                Decl::ExportDefault(d) => self.walk_expr(&mut d.expr, None),
                _ => {}
            }
        }
    }
}

fn resolve_implicit_members(module: &mut Module) -> Vec<Diagnostic> {
    let info = collect_implicit_info(module);
    let mut walker = ImplicitResolve {
        info: &info,
        scopes: vec![BTreeMap::new()],
        ret: None,
        class: None,
        depth: 0,
        diags: Vec::new(),
    };
    walker.resolve(module);
    walker.diags
}

struct RegexNames {
    pattern: String,
    options: String,
    found: bool,
}

fn regex_names(module: &Module) -> RegexNames {
    let has = |want: &str| {
        module.decls.iter().any(|d| {
            matches!(&d.node, Decl::Class { name, .. } if &**name == want)
        })
    };
    if has("std.regex.Pattern") {
        RegexNames {
            pattern: "std.regex.Pattern".to_string(),
            options: "std.regex.RegexOptions".to_string(),
            found: has("std.regex.RegexOptions"),
        }
    } else if has("Pattern") {
        RegexNames {
            pattern: "Pattern".to_string(),
            options: "RegexOptions".to_string(),
            found: has("RegexOptions"),
        }
    } else {
        RegexNames {
            pattern: "std.regex.Pattern".to_string(),
            options: "std.regex.RegexOptions".to_string(),
            found: false,
        }
    }
}

fn regex_compile_call(
    pattern: &str,
    flags: &str,
    span: Span,
    names: &RegexNames,
) -> Expr {
    let mut args = vec![CallArg {
        name: None,
        value: sp(
            Expr::Interp(vec![InterpPart::Text(pattern.to_string())]),
            span,
        ),
    }];
    if !flags.is_empty() {
        let flag_arg = |name: &str| CallArg {
            name: Some(name.into()),
            value: sp(Expr::Bool(true), span),
        };
        let mut opts = Vec::new();
        if flags.contains('i') {
            opts.push(flag_arg("caseInsensitive"));
        }
        if flags.contains('m') {
            opts.push(flag_arg("multiLine"));
        }
        if flags.contains('s') {
            opts.push(flag_arg("dotAll"));
        }
        if flags.contains('x') {
            opts.push(flag_arg("ignoreWhitespace"));
        }
        args.push(CallArg {
            name: None,
            value: sp(
                Expr::New {
                    target: names.options.clone().into(),
                    type_args: Vec::new(),
                    args: opts,
                },
                span,
            ),
        });
    }
    Expr::Call {
        callee: Box::new(sp(
            Expr::Member {
                base: Box::new(sp(Expr::Ident(names.pattern.clone().into()), span)),
                field: "compile".into(),
            },
            span,
        )),
        type_args: Vec::new(),
        args,
        trailing: None,
    }
}

fn expr_has_regexlit(e: &Expr) -> bool {
    match e {
        Expr::Markup(m) => {
            m.attrs
                .iter()
                .any(|a| a.value.as_ref().is_some_and(|v| expr_has_regexlit(&v.node)))
                || m.children.iter().any(|c| match c {
                    MarkupChild::Text { .. } => false,
                    MarkupChild::Expr(x) => expr_has_regexlit(&x.node),
                    MarkupChild::Element(x) => expr_has_regexlit(&x.node),
                })
        }
        Expr::RegexLit { .. } => true,
        Expr::Binary { lhs, rhs, .. } => expr_has_regexlit(&lhs.node) || expr_has_regexlit(&rhs.node),
        Expr::Unary { rhs, .. } => expr_has_regexlit(&rhs.node),
        Expr::Postfix { expr, .. } => expr_has_regexlit(&expr.node),
        Expr::Ternary { cond, then, otherwise } => {
            expr_has_regexlit(&cond.node) || expr_has_regexlit(&then.node) || expr_has_regexlit(&otherwise.node)
        }
        Expr::Coalesce { lhs, rhs } => expr_has_regexlit(&lhs.node) || expr_has_regexlit(&rhs.node),
        Expr::OptChain { base, .. } => expr_has_regexlit(&base.node),
        Expr::OptCall { base, args, .. } => {
            expr_has_regexlit(&base.node) || args.iter().any(|a| expr_has_regexlit(&a.value.node))
        }
        Expr::Range { lo, hi, .. } => expr_has_regexlit(&lo.node) || expr_has_regexlit(&hi.node),
        Expr::Call { callee, args, trailing, .. } => {
            expr_has_regexlit(&callee.node)
                || args.iter().any(|a| expr_has_regexlit(&a.value.node))
                || trailing.as_ref().is_some_and(block_has_regexlit)
        }
        Expr::New { args, .. } => args.iter().any(|a| expr_has_regexlit(&a.value.node)),
        Expr::Index { base, index } => expr_has_regexlit(&base.node) || expr_has_regexlit(&index.node),
        Expr::Member { base, .. } => expr_has_regexlit(&base.node),
        Expr::Cast { expr, .. } => expr_has_regexlit(&expr.node),
        Expr::Is { base, .. } => expr_has_regexlit(&base.node),
        Expr::Interp(parts) => parts.iter().any(|p| matches!(p, InterpPart::Expr(x) if expr_has_regexlit(&x.node))),
        Expr::Array(items) => items.iter().any(|i| expr_has_regexlit(&i.expr.node)),
        Expr::Record(fields) => fields.iter().any(|en| expr_has_regexlit(&en.value().node)),
        Expr::MapLiteral(entries) => entries.iter().any(|en| expr_has_regexlit(&en.value().node)),
        Expr::Macro { args, .. } => args.iter().any(|a| expr_has_regexlit(&a.node)),
        Expr::Closure { params, body, .. } => {
            params.iter().any(|p| p.default.as_ref().is_some_and(|v| expr_has_regexlit(&v.node)))
                || fnbody_has_regexlit(body)
        }
        Expr::UnsafeBlock(b) => block_has_regexlit(b),
        Expr::Await(inner) | Expr::Propagate(inner) => expr_has_regexlit(&inner.node),
        Expr::Tuple(items) => items.iter().any(|i| expr_has_regexlit(&i.node)),
        Expr::TupleGet { base, .. } => expr_has_regexlit(&base.node),
        Expr::Switch { scrutinee, cases, default } => {
            expr_has_regexlit(&scrutinee.node)
                || cases.iter().any(|c| {
                    pattern_has_regexlit(&c.pattern)
                        || c.guard.as_ref().is_some_and(|g| expr_has_regexlit(&g.node))
                        || switch_body_has_regexlit(&c.body)
                })
                || default.as_ref().is_some_and(switch_body_has_regexlit)
        }
        _ => false,
    }
}

fn switch_body_has_regexlit(b: &SwitchExprBody) -> bool {
    match b {
        SwitchExprBody::Expr(x) => expr_has_regexlit(&x.node),
        SwitchExprBody::Block(block) => block_has_regexlit(block),
    }
}

fn pattern_has_regexlit(p: &Pattern) -> bool {
    match p {
        Pattern::Literal(e) => expr_has_regexlit(&e.node),
        Pattern::Range { lo, hi, .. } => expr_has_regexlit(&lo.node) || expr_has_regexlit(&hi.node),
        Pattern::Enum { args, .. } => args.iter().any(pattern_has_regexlit),
        _ => false,
    }
}

fn fnbody_has_regexlit(b: &FnBody) -> bool {
    match b {
        FnBody::Block(block) => block_has_regexlit(block),
        FnBody::Expr(e) => expr_has_regexlit(&e.node),
    }
}

fn block_has_regexlit(b: &Block) -> bool {
    b.stmts.iter().any(|s| stmt_has_regexlit(&s.node))
}

fn stmt_has_regexlit(s: &Stmt) -> bool {
    match s {
        Stmt::Var { value, .. } => expr_has_regexlit(&value.node),
        Stmt::DestructureTuple { value, .. }
        | Stmt::DestructureRecord { value, .. }
        | Stmt::DestructureArray { value, .. } => expr_has_regexlit(&value.node),
        Stmt::Assign { target, value, .. } => {
            expr_has_regexlit(&target.node) || expr_has_regexlit(&value.node)
        }
        Stmt::Expr(e) | Stmt::Assert(e) | Stmt::Return(Some(e)) | Stmt::Throw(Some(e)) => {
            expr_has_regexlit(&e.node)
        }
        Stmt::If { cond, then, otherwise } => {
            let c = match cond {
                IfCond::Expr(e) => expr_has_regexlit(&e.node),
                IfCond::Let { value, .. } => expr_has_regexlit(&value.node),
            };
            c || block_has_regexlit(then)
                || match otherwise {
                    Some(Else::Block(b)) => block_has_regexlit(b),
                    Some(Else::If(st)) => stmt_has_regexlit(&st.node),
                    None => false,
                }
        }
        Stmt::For { iter, body, .. } => expr_has_regexlit(&iter.node) || block_has_regexlit(body),
        Stmt::While { cond, body } | Stmt::DoWhile { body, cond } => {
            expr_has_regexlit(&cond.node) || block_has_regexlit(body)
        }
        Stmt::Switch { scrutinee, cases, default } => {
            expr_has_regexlit(&scrutinee.node)
                || cases.iter().any(|c| {
                    pattern_has_regexlit(&c.pattern)
                        || c.guard.as_ref().is_some_and(|g| expr_has_regexlit(&g.node))
                        || c.body.iter().any(|st| stmt_has_regexlit(&st.node))
                })
                || default.as_ref().is_some_and(|d| d.iter().any(|st| stmt_has_regexlit(&st.node)))
        }
        Stmt::Guard { value, otherwise, .. } => {
            expr_has_regexlit(&value.node) || block_has_regexlit(otherwise)
        }
        Stmt::Try { body, catch, finally } => {
            block_has_regexlit(body)
                || catch.as_ref().is_some_and(|(_, b)| block_has_regexlit(b))
                || finally.as_ref().is_some_and(block_has_regexlit)
        }
        Stmt::Defer(b) | Stmt::UnsafeBlock(b) | Stmt::Slot { body: b, .. } => {
            block_has_regexlit(b)
        }
        Stmt::ArenaBlock { arena, body } => {
            expr_has_regexlit(&arena.node) || block_has_regexlit(body)
        }
        Stmt::Spread { value, .. } => expr_has_regexlit(&value.node),
        _ => false,
    }
}

fn fn_has_regexlit(f: &FnDecl) -> bool {
    f.params
        .iter()
        .any(|p| p.default.as_ref().is_some_and(|v| expr_has_regexlit(&v.node)))
        || fnbody_has_regexlit(&f.body)
}

fn decl_has_regexlit(d: &Decl) -> bool {
    match d {
        Decl::Fn(f) => fn_has_regexlit(f),
        Decl::Class { members, .. }
        | Decl::Struct { members, .. }
        | Decl::Trait { members, .. }
        | Decl::Interface { members, .. }
        | Decl::Extension { members, .. } => members.iter().any(|m| match &m.node {
            ClassMember::Method(f) => fn_has_regexlit(f),
            ClassMember::Init { params, body } => {
                params
                    .iter()
                    .any(|p| p.default.as_ref().is_some_and(|v| expr_has_regexlit(&v.node)))
                    || block_has_regexlit(body)
            }
            ClassMember::Deinit(b) => block_has_regexlit(b),
            ClassMember::OnReload { params, body } => {
                params
                    .iter()
                    .any(|p| p.default.as_ref().is_some_and(|v| expr_has_regexlit(&v.node)))
                    || block_has_regexlit(body)
            }
            ClassMember::Field(f) => {
                f.value.as_ref().is_some_and(|v| expr_has_regexlit(&v.node))
            }
        }),
        Decl::Const { value, .. } => expr_has_regexlit(&value.node),
        Decl::Stmt(s) => stmt_has_regexlit(&s.node),
        _ => false,
    }
}

fn rewrite_regex_lits(module: &mut Module, diags: &mut Vec<Diagnostic>) {
    let names = regex_names(module);
    for decl in Arc::make_mut(&mut module.decls).iter_mut() {
        if decl_has_regexlit(&decl.node) {
            regex_decl(&mut Arc::make_mut(decl).node, &names, diags);
        }
    }
}

fn regex_decl(decl: &mut Decl, names: &RegexNames, diags: &mut Vec<Diagnostic>) {
    match decl {
        Decl::Fn(f) => regex_fn(f, names, diags),
        Decl::Class { members, .. }
        | Decl::Struct { members, .. }
        | Decl::Trait { members, .. }
        | Decl::Interface { members, .. }
        | Decl::Extension { members, .. } => {
            for m in members.iter_mut() {
                regex_member(&mut m.node, names, diags);
            }
        }
        Decl::Const { value, .. } => regex_expr(value, names, diags),
        Decl::Stmt(s) => regex_stmt(&mut s.node, names, diags),
        _ => {}
    }
}

fn regex_member(m: &mut ClassMember, names: &RegexNames, diags: &mut Vec<Diagnostic>) {
    match m {
        ClassMember::Method(f) => regex_fn(f, names, diags),
        ClassMember::Init { params, body } | ClassMember::OnReload { params, body } => {
            for p in params.iter_mut() {
                if let Some(v) = &mut p.default {
                    regex_expr(v, names, diags);
                }
            }
            regex_block(body, names, diags);
        }
        ClassMember::Deinit(b) => regex_block(b, names, diags),
        ClassMember::Field(f) => {
            if let Some(v) = &mut f.value {
                regex_expr(v, names, diags);
            }
        }
    }
}

fn regex_fn(f: &mut FnDecl, names: &RegexNames, diags: &mut Vec<Diagnostic>) {
    for p in f.params.iter_mut() {
        if let Some(v) = &mut p.default {
            regex_expr(v, names, diags);
        }
    }
    regex_body(&mut f.body, names, diags);
}

fn regex_body(b: &mut FnBody, names: &RegexNames, diags: &mut Vec<Diagnostic>) {
    match b {
        FnBody::Block(block) => regex_block(block, names, diags),
        FnBody::Expr(e) => regex_expr(e, names, diags),
    }
}

fn regex_block(b: &mut Block, names: &RegexNames, diags: &mut Vec<Diagnostic>) {
    for s in b.stmts.iter_mut() {
        regex_stmt(&mut s.node, names, diags);
    }
}

fn regex_stmt(s: &mut Stmt, names: &RegexNames, diags: &mut Vec<Diagnostic>) {
    match s {
        Stmt::Var { value, .. } => regex_expr(value, names, diags),
        Stmt::DestructureTuple { value, .. }
        | Stmt::DestructureRecord { value, .. }
        | Stmt::DestructureArray { value, .. } => regex_expr(value, names, diags),
        Stmt::Assign { target, value, .. } => {
            regex_expr(target, names, diags);
            regex_expr(value, names, diags);
        }
        Stmt::Expr(e) | Stmt::Assert(e) | Stmt::Return(Some(e)) | Stmt::Throw(Some(e)) => {
            regex_expr(e, names, diags)
        }
        Stmt::If { cond, then, otherwise } => {
            match cond {
                IfCond::Expr(e) => regex_expr(e, names, diags),
                IfCond::Let { value, .. } => regex_expr(value, names, diags),
            }
            regex_block(then, names, diags);
            match otherwise {
                Some(Else::Block(b)) => regex_block(b, names, diags),
                Some(Else::If(st)) => regex_stmt(&mut st.node, names, diags),
                None => {}
            }
        }
        Stmt::For { iter, body, .. } => {
            regex_expr(iter, names, diags);
            regex_block(body, names, diags);
        }
        Stmt::While { cond, body } | Stmt::DoWhile { body, cond } => {
            regex_expr(cond, names, diags);
            regex_block(body, names, diags);
        }
        Stmt::Switch { scrutinee, cases, default } => {
            regex_expr(scrutinee, names, diags);
            for c in cases.iter_mut() {
                regex_pattern(&mut c.pattern, names, diags);
                if let Some(g) = &mut c.guard {
                    regex_expr(g, names, diags);
                }
                for st in c.body.iter_mut() {
                    regex_stmt(&mut st.node, names, diags);
                }
            }
            if let Some(d) = default {
                for st in d.iter_mut() {
                    regex_stmt(&mut st.node, names, diags);
                }
            }
        }
        Stmt::Guard { value, otherwise, .. } => {
            regex_expr(value, names, diags);
            regex_block(otherwise, names, diags);
        }
        Stmt::Try { body, catch, finally } => {
            regex_block(body, names, diags);
            if let Some((_, b)) = catch {
                regex_block(b, names, diags);
            }
            if let Some(b) = finally {
                regex_block(b, names, diags);
            }
        }
        Stmt::Defer(b) | Stmt::UnsafeBlock(b) | Stmt::Slot { body: b, .. } => {
            regex_block(b, names, diags)
        }
        Stmt::ArenaBlock { arena, body } => {
            regex_expr(arena, names, diags);
            regex_block(body, names, diags);
        }
        Stmt::Spread { value, .. } => regex_expr(value, names, diags),
        _ => {}
    }
}

fn regex_pattern(p: &mut Pattern, names: &RegexNames, diags: &mut Vec<Diagnostic>) {
    match p {
        Pattern::Literal(e) => regex_expr(e, names, diags),
        Pattern::Range { lo, hi, .. } => {
            regex_expr(lo, names, diags);
            regex_expr(hi, names, diags);
        }
        Pattern::Enum { args, .. } => {
            for a in args.iter_mut() {
                regex_pattern(a, names, diags);
            }
        }
        _ => {}
    }
}

fn regex_switch_body(b: &mut SwitchExprBody, names: &RegexNames, diags: &mut Vec<Diagnostic>) {
    match b {
        SwitchExprBody::Expr(x) => regex_expr(x, names, diags),
        SwitchExprBody::Block(block) => regex_block(block, names, diags),
    }
}

fn regex_expr(e: &mut Spanned<Expr>, names: &RegexNames, diags: &mut Vec<Diagnostic>) {
    if let Expr::RegexLit { pattern, flags, span } = &e.node {
        let pattern = pattern.clone();
        let flags = flags.clone();
        let span = *span;
        if !names.found {
            diags.push(
                Diagnostic::new(
                    Code::E108,
                    "regex literal needs `Pattern` from `@std/regex`",
                )
                .with_span(span)
                .with_hint("add `import { Pattern } from \"@std/regex\";` to this file"),
            );
        }
        e.node = regex_compile_call(&pattern, &flags, span, names);
        return;
    }
    match &mut e.node {
        Expr::Markup(m) => {
            for attr in m.attrs.iter_mut() {
                if let Some(v) = &mut attr.value {
                    regex_expr(v, names, diags);
                }
            }
            for child in m.children.iter_mut() {
                match child {
                    MarkupChild::Expr(x) | MarkupChild::Element(x) => regex_expr(x, names, diags),
                    MarkupChild::Text { .. } => {}
                }
            }
        }
        Expr::Binary { lhs, rhs, .. } => {
            regex_expr(lhs, names, diags);
            regex_expr(rhs, names, diags);
        }
        Expr::Unary { rhs, .. } => regex_expr(rhs, names, diags),
        Expr::Postfix { expr, .. } => regex_expr(expr, names, diags),
        Expr::Ternary { cond, then, otherwise } => {
            regex_expr(cond, names, diags);
            regex_expr(then, names, diags);
            regex_expr(otherwise, names, diags);
        }
        Expr::Coalesce { lhs, rhs } => {
            regex_expr(lhs, names, diags);
            regex_expr(rhs, names, diags);
        }
        Expr::OptChain { base, .. } => regex_expr(base, names, diags),
        Expr::OptCall { base, args, .. } => {
            regex_expr(base, names, diags);
            for a in args.iter_mut() {
                regex_expr(&mut a.value, names, diags);
            }
        }
        Expr::Range { lo, hi, .. } => {
            regex_expr(lo, names, diags);
            regex_expr(hi, names, diags);
        }
        Expr::Call { callee, args, trailing, .. } => {
            regex_expr(callee, names, diags);
            for a in args.iter_mut() {
                regex_expr(&mut a.value, names, diags);
            }
            if let Some(b) = trailing {
                regex_block(b, names, diags);
            }
        }
        Expr::New { args, .. } => {
            for a in args.iter_mut() {
                regex_expr(&mut a.value, names, diags);
            }
        }
        Expr::Index { base, index } => {
            regex_expr(base, names, diags);
            regex_expr(index, names, diags);
        }
        Expr::Member { base, .. } => regex_expr(base, names, diags),
        Expr::Cast { expr, .. } => regex_expr(expr, names, diags),
        Expr::Is { base, .. } => regex_expr(base, names, diags),
        Expr::Interp(parts) => {
            for p in parts.iter_mut() {
                if let InterpPart::Expr(x) = p {
                    regex_expr(x, names, diags);
                }
            }
        }
        Expr::Array(items) => {
            for i in items.iter_mut() {
                regex_expr(&mut i.expr, names, diags);
            }
        }
        Expr::Record(fields) => {
            for en in fields.iter_mut() {
                regex_expr(en.value_mut(), names, diags);
            }
        }
        Expr::MapLiteral(entries) => {
            for en in entries.iter_mut() {
                regex_expr(en.value_mut(), names, diags);
            }
        }
        Expr::Macro { args, .. } => {
            for a in args.iter_mut() {
                regex_expr(a, names, diags);
            }
        }
        Expr::Closure { params, body, .. } => {
            for p in params.iter_mut() {
                if let Some(v) = &mut p.default {
                    regex_expr(v, names, diags);
                }
            }
            regex_body(body, names, diags);
        }
        Expr::UnsafeBlock(b) => regex_block(b, names, diags),
        Expr::Await(inner) | Expr::Propagate(inner) => regex_expr(inner, names, diags),
        Expr::Tuple(items) => {
            for i in items.iter_mut() {
                regex_expr(i, names, diags);
            }
        }
        Expr::TupleGet { base, .. } => regex_expr(base, names, diags),
        Expr::Switch { scrutinee, cases, default } => {
            regex_expr(scrutinee, names, diags);
            for c in cases.iter_mut() {
                regex_pattern(&mut c.pattern, names, diags);
                if let Some(g) = &mut c.guard {
                    regex_expr(g, names, diags);
                }
                regex_switch_body(&mut c.body, names, diags);
            }
            if let Some(d) = default {
                regex_switch_body(d, names, diags);
            }
        }
        _ => {}
    }
}

fn desugar_member(m: &mut ClassMember, diags: &mut Vec<Diagnostic>) {
    match m {
        ClassMember::Method(f) => desugar_body(&mut f.body, diags),
        ClassMember::Init { body, .. } => desugar_block(body, diags),
        ClassMember::Deinit(body) => desugar_block(body, diags),
        ClassMember::OnReload { body, .. } => desugar_block(body, diags),
        ClassMember::Field(f) => {
            if let Some(v) = &mut f.value {
                desugar_expr(&mut v.node, diags);
            }
        }
    }
}

fn desugar_body(b: &mut FnBody, diags: &mut Vec<Diagnostic>) {
    match b {
        FnBody::Block(block) => desugar_block(block, diags),
        FnBody::Expr(e) => desugar_expr(&mut e.node, diags),
    }
}

fn desugar_block(block: &mut Block, diags: &mut Vec<Diagnostic>) {
    let mut out: Vec<Spanned<Stmt>> = Vec::with_capacity(block.stmts.len() + 1);
    for mut st in std::mem::take(&mut block.stmts) {
        desugar_stmt(&mut st.node, diags);
        match &mut st.node {
            Stmt::Try { body, catch, finally } => {
                if let Some(mut fin) = finally.take() {
                    desugar_block(&mut fin, diags);
                    let may_complete = !block_terminates(body)
                        || catch.as_ref().is_some_and(|(_, b)| !block_terminates(b));
                    let span = st.span;
                    let helper = finally_helper(&fin, body, catch, may_complete, span);
                    let fin_use = match &helper {
                        Some(name) => FinUse::Helper(name.as_str()),
                        None => FinUse::Inline(&fin),
                    };
                    rewrite_propagates(body, &fin_use);
                    if let Some((_, cbody)) = catch {
                        rewrite_propagates(cbody, &fin_use);
                    }
                    rewrite_exits(body, &fin_use, catch.is_none(), 0);
                    if let Some((_, cbody)) = catch {
                        rewrite_exits(cbody, &fin_use, true, 0);
                    }
                    let fin_empty = fin.stmts.is_empty();
                    let mut then_block = None;
                    if may_complete && !fin_empty {
                        then_block = Some(match &helper {
                            Some(name) => Block { attrs: Vec::new(), stmts: vec![fin_call(name, span)] },
                            None => Block { attrs: Vec::new(), stmts: std::mem::take(&mut fin.stmts) },
                        });
                    }
                    if let Some(name) = helper {
                        out.push(sp(
                            Stmt::Var {
                                mutable: false,
                                is_static: false,
                                is_threadlocal: false,
                                name: name.into(),
                                ty: None,
                                value: sp(
                                    Expr::Closure {
                                        decay: false,
                                        is_async: false,
                                        params: Vec::new(),
                                        ret: Some(Box::new(Type {
                                            path: vec!["std.prelude.Void".into()],
                                            args: Vec::new(),
                                            nullable: false,
                                            fn_sig: None,
                                            tuple: Vec::new(),
                                            union: Vec::new(),
                                        })),
                                        throws: false,
                                        body: FnBody::Block(fin),
                                    },
                                    span,
                                ),
                            },
                            span,
                        ));
                    }
                    out.push(st);
                    if let Some(then) = then_block {
                        // A plain statement list has no scope of its own, so the
                        // one-shot `if true` keeps `finally` locals out of the
                        // enclosing block without adding a block statement.
                        out.push(sp(
                            Stmt::If {
                                cond: IfCond::Expr(sp(Expr::Bool(true), span)),
                                then,
                                otherwise: None,
                            },
                            span,
                        ));
                    }
                    continue;
                }
            }
            Stmt::Switch { cases, default, .. } => {
                check_fallthrough(cases, default.is_some(), diags);
            }
            _ => {}
        }
        out.push(st);
    }
    block.stmts = out;
}

fn block_terminates(block: &Block) -> bool {
    matches!(
        block.stmts.last().map(|s| &s.node),
        Some(Stmt::Return(_) | Stmt::Throw(_) | Stmt::Break | Stmt::Continue | Stmt::Fallthrough)
    )
}

/// Runs `finally` on every path that leaves a `try` statement. The trailing
/// copy is appended by the caller for the fallthrough path; these copies run
/// before `return`, before an escaping `throw`, and before a `break` or
/// `continue` that targets a loop outside the `try`.
enum FinUse<'a> {
    Inline(&'a Block),
    Helper(&'a str),
}

impl FinUse<'_> {
    fn stmts(&self, span: Span) -> Vec<Spanned<Stmt>> {
        match self {
            FinUse::Inline(fin) => fin.stmts.iter().cloned().collect(),
            FinUse::Helper(name) => vec![fin_call(name, span)],
        }
    }
}

fn fin_call(name: &str, span: Span) -> Spanned<Stmt> {
    sp(
        Stmt::Expr(sp(
            Expr::Call {
                callee: Box::new(sp(Expr::Ident(name.into()), span)),
                type_args: Vec::new(),
                args: Vec::new(),
                trailing: None,
            },
            span,
        )),
        span,
    )
}

struct FinAudit {
    scopes: Vec<BTreeSet<String>>,
    bad: bool,
    free: BTreeSet<String>,
    declared: BTreeSet<String>,
    exit_sites: usize,
}

impl FinAudit {
    fn new() -> Self {
        FinAudit {
            scopes: vec![BTreeSet::new()],
            bad: false,
            free: BTreeSet::new(),
            declared: BTreeSet::new(),
            exit_sites: 0,
        }
    }

    fn bind(&mut self, name: &str) {
        self.declared.insert(name.to_string());
        if let Some(scope) = self.scopes.last_mut() {
            scope.insert(name.to_string());
        }
    }

    fn bound(&self, name: &str) -> bool {
        self.scopes.iter().any(|s| s.contains(name))
    }

    fn reference(&mut self, name: &str) {
        if self.bound(name) {
            return;
        }
        self.free.insert(name.to_string());
        if name.chars().next().is_some_and(|c| c.is_ascii_lowercase()) {
            self.bad = true;
        }
    }

    fn block(&mut self, block: &Block, in_closure: bool, loop_depth: usize) {
        self.scopes.push(BTreeSet::new());
        self.stmts(&block.stmts, in_closure, loop_depth);
        self.scopes.pop();
    }

    fn stmts(&mut self, stmts: &[Spanned<Stmt>], in_closure: bool, loop_depth: usize) {
        for st in stmts {
            self.stmt(&st.node, in_closure, loop_depth);
        }
    }

    fn stmt(&mut self, st: &Stmt, in_closure: bool, loop_depth: usize) {
        match st {
            Stmt::Var { name, value, .. } => {
                self.expr(&value.node, in_closure, loop_depth);
                self.bind(name);
            }
            Stmt::DestructureTuple { names, value, .. } => {
                self.expr(&value.node, in_closure, loop_depth);
                for n in names {
                    self.bind(n);
                }
            }
            Stmt::DestructureRecord { fields, rest, value, .. } => {
                self.expr(&value.node, in_closure, loop_depth);
                for (_, n) in fields {
                    self.bind(n);
                }
                if let Some(n) = rest {
                    self.bind(n);
                }
            }
            Stmt::DestructureArray { names, rest, value, .. } => {
                self.expr(&value.node, in_closure, loop_depth);
                for n in names {
                    self.bind(n);
                }
                if let Some(n) = rest {
                    self.bind(n);
                }
            }
            Stmt::Assign { target, value, .. } => {
                match &target.node {
                    Expr::Ident(name) => {
                        if !self.bound(name) {
                            self.free.insert(name.to_string());
                            self.bad = true;
                        }
                    }
                    other => self.expr(other, in_closure, loop_depth),
                }
                self.expr(&value.node, in_closure, loop_depth);
            }
            Stmt::Expr(e) | Stmt::Assert(e) | Stmt::Spread { value: e } => {
                self.expr(&e.node, in_closure, loop_depth)
            }
            Stmt::If { cond, then, otherwise } => {
                match cond {
                    IfCond::Expr(e) => {
                        self.expr(&e.node, in_closure, loop_depth);
                        self.block(then, in_closure, loop_depth);
                    }
                    IfCond::Let { name, value } => {
                        self.expr(&value.node, in_closure, loop_depth);
                        self.scopes.push(BTreeSet::new());
                        self.bind(name);
                        self.stmts(&then.stmts, in_closure, loop_depth);
                        self.scopes.pop();
                    }
                }
                match otherwise {
                    Some(Else::Block(b)) => self.block(b, in_closure, loop_depth),
                    Some(Else::If(inner)) => self.stmt(&inner.node, in_closure, loop_depth),
                    None => {}
                }
            }
            Stmt::For { binding, iter, body } => {
                self.expr(&iter.node, in_closure, loop_depth);
                self.scopes.push(BTreeSet::new());
                match binding {
                    ForBinding::One(n) => self.bind(n),
                    ForBinding::Many(ns) => {
                        for n in ns {
                            self.bind(n);
                        }
                    }
                }
                self.stmts(&body.stmts, in_closure, loop_depth + 1);
                self.scopes.pop();
            }
            Stmt::While { cond, body } => {
                self.expr(&cond.node, in_closure, loop_depth);
                self.block(body, in_closure, loop_depth + 1);
            }
            Stmt::DoWhile { body, cond } => {
                self.block(body, in_closure, loop_depth + 1);
                self.expr(&cond.node, in_closure, loop_depth);
            }
            Stmt::Switch { scrutinee, cases, default } => {
                self.expr(&scrutinee.node, in_closure, loop_depth);
                for c in cases {
                    self.scopes.push(BTreeSet::new());
                    self.pattern(&c.pattern, in_closure, loop_depth);
                    if let Some(g) = &c.guard {
                        self.expr(&g.node, in_closure, loop_depth);
                    }
                    self.stmts(&c.body, in_closure, loop_depth);
                    self.scopes.pop();
                }
                if let Some(d) = default {
                    self.scopes.push(BTreeSet::new());
                    self.stmts(d, in_closure, loop_depth);
                    self.scopes.pop();
                }
            }
            Stmt::Return(value) => {
                if !in_closure {
                    self.bad = true;
                    self.exit_sites += 1;
                }
                if let Some(e) = value {
                    self.expr(&e.node, in_closure, loop_depth);
                }
            }
            Stmt::Throw(value) => {
                if !in_closure {
                    self.bad = true;
                    self.exit_sites += 1;
                }
                if let Some(e) = value {
                    self.expr(&e.node, in_closure, loop_depth);
                }
            }
            Stmt::Break | Stmt::Continue => {
                if loop_depth == 0 {
                    if !in_closure {
                        self.bad = true;
                    }
                    self.exit_sites += 1;
                }
            }
            Stmt::Fallthrough => {
                self.bad = true;
            }
            Stmt::Pass | Stmt::Empty => {}
            Stmt::Defer(b) => {
                if !in_closure {
                    self.bad = true;
                }
                self.block(b, in_closure, loop_depth);
            }
            Stmt::Guard { name, value, otherwise } => {
                self.expr(&value.node, in_closure, loop_depth);
                self.block(otherwise, in_closure, loop_depth);
                self.bind(name);
            }
            Stmt::Try { body, catch, finally } => {
                self.block(body, in_closure, loop_depth);
                if let Some((name, cbody)) = catch {
                    self.scopes.push(BTreeSet::new());
                    self.bind(name);
                    self.stmts(&cbody.stmts, in_closure, loop_depth);
                    self.scopes.pop();
                }
                if let Some(fbody) = finally {
                    self.block(fbody, in_closure, loop_depth);
                }
            }
            Stmt::UnsafeBlock(b) => self.block(b, in_closure, loop_depth),
            Stmt::ArenaBlock { arena, body } => {
                self.expr(&arena.node, in_closure, loop_depth);
                self.block(body, in_closure, loop_depth);
            }
            Stmt::Slot { name, body } => {
                self.scopes.push(BTreeSet::new());
                self.bind(name);
                self.stmts(&body.stmts, in_closure, loop_depth);
                self.scopes.pop();
            }
        }
    }

    fn pattern(&mut self, p: &Pattern, in_closure: bool, loop_depth: usize) {
        match p {
            Pattern::Literal(e) => match &e.node {
                Expr::Ident(name) if name.chars().next().is_some_and(|c| c.is_ascii_lowercase()) => {
                    self.bind(name);
                }
                other => self.expr(other, in_closure, loop_depth),
            },
            Pattern::Range { lo, hi, .. } => {
                self.expr(&lo.node, in_closure, loop_depth);
                self.expr(&hi.node, in_closure, loop_depth);
            }
            Pattern::Is(_) | Pattern::Wildcard => {}
            Pattern::Enum { args, .. } => {
                for a in args {
                    self.pattern(a, in_closure, loop_depth);
                }
            }
        }
    }

    fn expr(&mut self, e: &Expr, in_closure: bool, loop_depth: usize) {
        match e {
            Expr::Ident(name) => self.reference(name),
            Expr::This | Expr::Super => {
                self.bad = true;
            }
            Expr::Bool(_) | Expr::Null | Expr::Int(_) | Expr::UInt(_) | Expr::Float(_) | Expr::Bytes(_) | Expr::RegexLit { .. } => {}
            Expr::Markup(m) => {
                if let Some(callee) = &m.callee {
                    self.expr(&callee.node, in_closure, loop_depth);
                }
                for attr in &m.attrs {
                    if let Some(v) = &attr.value {
                        self.expr(&v.node, in_closure, loop_depth);
                    }
                }
                for child in &m.children {
                    match child {
                        MarkupChild::Expr(x) | MarkupChild::Element(x) => {
                            self.expr(&x.node, in_closure, loop_depth)
                        }
                        MarkupChild::Text { .. } => {}
                    }
                }
            }
            Expr::ImplicitMember(_) => {
                self.bad = true;
            }
            Expr::Interp(parts) => {
                for p in parts {
                    if let InterpPart::Expr(x) = p {
                        self.expr(&x.node, in_closure, loop_depth);
                    }
                }
            }
            Expr::Array(items) => {
                for i in items {
                    self.expr(&i.expr.node, in_closure, loop_depth);
                }
            }
            Expr::Record(fields) => {
                for f in fields {
                    self.expr(&f.value().node, in_closure, loop_depth);
                }
            }
            Expr::MapLiteral(entries) => {
                for f in entries {
                    self.expr(&f.value().node, in_closure, loop_depth);
                }
            }
            Expr::Binary { lhs, rhs, .. } | Expr::Coalesce { lhs, rhs } => {
                self.expr(&lhs.node, in_closure, loop_depth);
                self.expr(&rhs.node, in_closure, loop_depth);
            }
            Expr::Unary { rhs, .. } => self.expr(&rhs.node, in_closure, loop_depth),
            Expr::Await(rhs) => {
                if !in_closure {
                    self.bad = true;
                }
                self.expr(&rhs.node, in_closure, loop_depth);
            }
            Expr::Propagate(inner) => {
                if !in_closure {
                    self.bad = true;
                    self.exit_sites += 1;
                }
                self.expr(&inner.node, in_closure, loop_depth);
            }
            Expr::Postfix { expr, .. }
            | Expr::Member { base: expr, .. }
            | Expr::TupleGet { base: expr, .. }
            | Expr::Cast { expr, .. }
            | Expr::Is { base: expr, .. } => self.expr(&expr.node, in_closure, loop_depth),
            Expr::OptChain { base, .. } => self.expr(&base.node, in_closure, loop_depth),
            Expr::OptCall { base, args, .. } => {
                self.expr(&base.node, in_closure, loop_depth);
                for a in args {
                    self.expr(&a.value.node, in_closure, loop_depth);
                }
            }
            Expr::Ternary { cond, then, otherwise } => {
                self.expr(&cond.node, in_closure, loop_depth);
                self.expr(&then.node, in_closure, loop_depth);
                self.expr(&otherwise.node, in_closure, loop_depth);
            }
            Expr::Range { lo, hi, .. } => {
                self.expr(&lo.node, in_closure, loop_depth);
                self.expr(&hi.node, in_closure, loop_depth);
            }
            Expr::Call { callee, args, trailing, .. } => {
                self.expr(&callee.node, in_closure, loop_depth);
                for a in args {
                    self.expr(&a.value.node, in_closure, loop_depth);
                }
                if let Some(b) = trailing {
                    self.block(b, in_closure, loop_depth);
                }
            }
            Expr::New { args, .. } => {
                for a in args {
                    self.expr(&a.value.node, in_closure, loop_depth);
                }
            }
            Expr::Index { base, index } => {
                self.expr(&base.node, in_closure, loop_depth);
                self.expr(&index.node, in_closure, loop_depth);
            }
            Expr::Macro { args, .. } => {
                self.bad = true;
                for a in args {
                    self.expr(&a.node, in_closure, loop_depth);
                }
            }
            Expr::UnsafeBlock(b) => self.block(b, in_closure, loop_depth),
            Expr::Tuple(items) => {
                for i in items {
                    self.expr(&i.node, in_closure, loop_depth);
                }
            }
            Expr::Switch { scrutinee, cases, default } => {
                self.expr(&scrutinee.node, in_closure, loop_depth);
                for c in cases {
                    self.scopes.push(BTreeSet::new());
                    self.pattern(&c.pattern, in_closure, loop_depth);
                    if let Some(g) = &c.guard {
                        self.expr(&g.node, in_closure, loop_depth);
                    }
                    match &c.body {
                        SwitchExprBody::Expr(x) => {
                            self.expr(&x.node, in_closure, loop_depth)
                        }
                        SwitchExprBody::Block(b) => {
                            self.stmts(&b.stmts, in_closure, loop_depth)
                        }
                    }
                    self.scopes.pop();
                }
                if let Some(d) = default {
                    match d {
                        SwitchExprBody::Expr(x) => {
                            self.expr(&x.node, in_closure, loop_depth)
                        }
                        SwitchExprBody::Block(b) => {
                            self.stmts(&b.stmts, in_closure, loop_depth)
                        }
                    }
                }
            }
            Expr::Closure { params, body, .. } => {
                self.scopes.push(BTreeSet::new());
                for p in params {
                    self.bind(&p.name);
                }
                match body {
                    FnBody::Block(b) => self.stmts(&b.stmts, true, 0),
                    FnBody::Expr(x) => self.expr(&x.node, true, 0),
                }
                self.scopes.pop();
            }
        }
    }
}

fn finally_helper(
    fin: &Block,
    body: &Block,
    catch: &Option<(Arc<str>, Block)>,
    may_complete: bool,
    span: Span,
) -> Option<String> {
    if fin.stmts.is_empty() {
        return None;
    }
    let mut audit = FinAudit::new();
    audit.block(fin, false, 0);
    if audit.bad {
        return None;
    }
    let mut body_audit = FinAudit::new();
    body_audit.block(body, false, 0);
    if let Some((name, cbody)) = catch {
        body_audit.scopes.push(BTreeSet::new());
        body_audit.bind(name);
        body_audit.stmts(&cbody.stmts, false, 0);
        body_audit.scopes.pop();
    }
    if audit.free.iter().any(|n| body_audit.declared.contains(n)) {
        return None;
    }
    let mut copies = body_audit.exit_sites;
    if may_complete {
        copies += 1;
    }
    if copies < 2 {
        return None;
    }
    Some(format!("__rnx_fin{}", span.start))
}

fn rewrite_exits(block: &mut Block, fin: &FinUse, throw_escapes: bool, loop_depth: usize) {
    let mut out = Vec::with_capacity(block.stmts.len());
    for mut st in std::mem::take(&mut block.stmts) {
        out.extend(exit_cleanup(&mut st, fin, throw_escapes, loop_depth));
        descend_exits(&mut st, fin, throw_escapes, loop_depth);
        out.push(st);
    }
    block.stmts = out;
}

fn exit_cleanup(
    st: &mut Spanned<Stmt>,
    fin: &FinUse,
    throw_escapes: bool,
    loop_depth: usize,
) -> Vec<Spanned<Stmt>> {
    let mut pre = Vec::new();
    match &mut st.node {
        Stmt::Return(value) => {
            if let Some(e) = value {
                let span = e.span;
                let name: Arc<str> = format!("__rnx_finally_ret{}", span.start).into();
                let init = std::mem::replace(e, sp(Expr::Ident(name.clone()), span));
                pre.push(sp(
                    Stmt::Var { name, ty: None, value: init, is_static: false, is_threadlocal: false, mutable: false },
                    span,
                ));
            }
            pre.extend(fin.stmts(st.span));
        }
        Stmt::Throw(value) if throw_escapes => {
            if let Some(e) = value {
                let span = e.span;
                let name: Arc<str> = format!("__rnx_finally_err{}", span.start).into();
                let init = std::mem::replace(e, sp(Expr::Ident(name.clone()), span));
                pre.push(sp(
                    Stmt::Var { name, ty: None, value: init, is_static: false, is_threadlocal: false, mutable: false },
                    span,
                ));
            }
            pre.extend(fin.stmts(st.span));
        }
        Stmt::Break | Stmt::Continue if loop_depth == 0 => {
            pre.extend(fin.stmts(st.span));
        }
        _ => {}
    }
    pre
}

fn descend_exits(st: &mut Spanned<Stmt>, fin: &FinUse, throw_escapes: bool, loop_depth: usize) {
    match &mut st.node {
        Stmt::If { then, otherwise, .. } => {
            rewrite_exits(then, fin, throw_escapes, loop_depth);
            match otherwise {
                Some(Else::Block(b)) => rewrite_exits(b, fin, throw_escapes, loop_depth),
                Some(Else::If(inner)) => descend_exits(inner, fin, throw_escapes, loop_depth),
                None => {}
            }
        }
        Stmt::For { body, .. } | Stmt::While { body, .. } | Stmt::DoWhile { body, .. } => {
            rewrite_exits(body, fin, throw_escapes, loop_depth + 1);
        }
        Stmt::Switch { cases, default, .. } => {
            for c in cases {
                let mut b = Block { attrs: Vec::new(), stmts: std::mem::take(&mut c.body) };
                rewrite_exits(&mut b, fin, throw_escapes, loop_depth);
                c.body = b.stmts;
            }
            if let Some(d) = default {
                let mut b = Block { attrs: Vec::new(), stmts: std::mem::take(d) };
                rewrite_exits(&mut b, fin, throw_escapes, loop_depth);
                *d = b.stmts;
            }
        }
        Stmt::Try { body, catch, finally } => {
            let body_throws_escape = catch.is_none() && throw_escapes;
            rewrite_exits(body, fin, body_throws_escape, loop_depth);
            if let Some((_, cbody)) = catch {
                rewrite_exits(cbody, fin, throw_escapes, loop_depth);
            }
            if let Some(fbody) = finally {
                rewrite_exits(fbody, fin, throw_escapes, loop_depth);
            }
        }
        Stmt::UnsafeBlock(b) => rewrite_exits(b, fin, throw_escapes, loop_depth),
        Stmt::ArenaBlock { body, .. } => rewrite_exits(body, fin, throw_escapes, loop_depth),
        Stmt::Guard { otherwise, .. } => {
            rewrite_exits(otherwise, fin, throw_escapes, loop_depth);
        }
        _ => {}
    }
}

/// A postfix `?` returns the error directly, bypassing the statement-level
/// cleanup copies `rewrite_exits` installs. Rebuild it as a switch so the
/// error arm runs the same `finally` body before the `?` propagates.
fn rewrite_propagates(block: &mut Block, fin: &FinUse) {
    for st in &mut block.stmts {
        rewrite_propagates_stmt(&mut st.node, fin);
    }
}

fn rewrite_propagates_stmt(st: &mut Stmt, fin: &FinUse) {
    match st {
        Stmt::Var { value, .. }
        | Stmt::DestructureTuple { value, .. }
        | Stmt::DestructureRecord { value, .. }
        | Stmt::DestructureArray { value, .. } => {
            rewrite_propagates_expr(&mut value.node, fin, value.span)
        }
        Stmt::Assign { target, value, .. } => {
            rewrite_propagates_expr(&mut target.node, fin, target.span);
            rewrite_propagates_expr(&mut value.node, fin, value.span);
        }
        Stmt::Expr(e) | Stmt::Assert(e) | Stmt::Return(Some(e)) | Stmt::Throw(Some(e)) => {
            rewrite_propagates_expr(&mut e.node, fin, e.span)
        }
        Stmt::If { cond, then, otherwise } => {
            match cond {
                IfCond::Expr(e) | IfCond::Let { value: e, .. } => {
                    rewrite_propagates_expr(&mut e.node, fin, e.span)
                }
            }
            rewrite_propagates(then, fin);
            match otherwise {
                Some(Else::Block(b)) => rewrite_propagates(b, fin),
                Some(Else::If(inner)) => {
                    rewrite_propagates_stmt(&mut inner.node, fin)
                }
                None => {}
            }
        }
        Stmt::For { iter, body, .. } => {
            rewrite_propagates_expr(&mut iter.node, fin, iter.span);
            rewrite_propagates(body, fin);
        }
        Stmt::While { cond, body } => {
            rewrite_propagates_expr(&mut cond.node, fin, cond.span);
            rewrite_propagates(body, fin);
        }
        Stmt::DoWhile { body, cond } => {
            rewrite_propagates(body, fin);
            rewrite_propagates_expr(&mut cond.node, fin, cond.span);
        }
        Stmt::Switch { scrutinee, cases, default } => {
            rewrite_propagates_expr(&mut scrutinee.node, fin, scrutinee.span);
            for c in cases {
                if let Some(g) = &mut c.guard {
                    rewrite_propagates_expr(&mut g.node, fin, g.span);
                }
                let mut b = Block { attrs: Vec::new(), stmts: std::mem::take(&mut c.body) };
                rewrite_propagates(&mut b, fin);
                c.body = b.stmts;
            }
            if let Some(d) = default {
                let mut b = Block { attrs: Vec::new(), stmts: std::mem::take(d) };
                rewrite_propagates(&mut b, fin);
                *d = b.stmts;
            }
        }
        Stmt::Guard { value, otherwise, .. } => {
            rewrite_propagates_expr(&mut value.node, fin, value.span);
            rewrite_propagates(otherwise, fin);
        }
        Stmt::Try { body, catch, finally } => {
            rewrite_propagates(body, fin);
            if let Some((_, cbody)) = catch {
                rewrite_propagates(cbody, fin);
            }
            if let Some(fbody) = finally {
                rewrite_propagates(fbody, fin);
            }
        }
        Stmt::UnsafeBlock(b) => rewrite_propagates(b, fin),
        Stmt::ArenaBlock { arena, body } => {
            rewrite_propagates_expr(&mut arena.node, fin, arena.span);
            rewrite_propagates(body, fin);
        }
        Stmt::Slot { body, .. } => rewrite_propagates(body, fin),
        Stmt::Spread { value, .. } => {
            rewrite_propagates_expr(&mut value.node, fin, value.span)
        }
        Stmt::Defer(_) | Stmt::Return(None) | Stmt::Throw(None) | Stmt::Break
        | Stmt::Continue | Stmt::Fallthrough | Stmt::Pass | Stmt::Empty => {}
    }
}

fn rewrite_propagates_expr(e: &mut Expr, fin: &FinUse, span: Span) {
    match e {
        Expr::Markup(m) => {
            for attr in m.attrs.iter_mut() {
                if let Some(v) = &mut attr.value {
                    rewrite_propagates_expr(&mut v.node, fin, v.span);
                }
            }
            for child in m.children.iter_mut() {
                match child {
                    MarkupChild::Expr(x) | MarkupChild::Element(x) => {
                        rewrite_propagates_expr(&mut x.node, fin, x.span)
                    }
                    MarkupChild::Text { .. } => {}
                }
            }
        }
        Expr::Propagate(inner) => {
            rewrite_propagates_expr(&mut inner.node, fin, inner.span);
            let original = std::mem::replace(&mut inner.node, Expr::Null);
            *e = guard_propagate(original, span, fin);
        }
        Expr::Binary { lhs, rhs, .. } | Expr::Coalesce { lhs, rhs } => {
            rewrite_propagates_expr(&mut lhs.node, fin, lhs.span);
            rewrite_propagates_expr(&mut rhs.node, fin, rhs.span);
        }
        Expr::Unary { rhs, .. } | Expr::Await(rhs) => {
            rewrite_propagates_expr(&mut rhs.node, fin, rhs.span)
        }
        Expr::Postfix { expr, .. }
        | Expr::Member { base: expr, .. }
        | Expr::TupleGet { base: expr, .. }
        | Expr::Cast { expr, .. }
        | Expr::Is { base: expr, .. } => rewrite_propagates_expr(&mut expr.node, fin, expr.span),
        Expr::OptChain { base, .. } => rewrite_propagates_expr(&mut base.node, fin, base.span),
        Expr::OptCall { base, args, .. } => {
            rewrite_propagates_expr(&mut base.node, fin, base.span);
            for a in args {
                rewrite_propagates_expr(&mut a.value.node, fin, a.value.span);
            }
        }
        Expr::Ternary { cond, then, otherwise } => {
            rewrite_propagates_expr(&mut cond.node, fin, cond.span);
            rewrite_propagates_expr(&mut then.node, fin, then.span);
            rewrite_propagates_expr(&mut otherwise.node, fin, otherwise.span);
        }
        Expr::Range { lo, hi, .. } => {
            rewrite_propagates_expr(&mut lo.node, fin, lo.span);
            rewrite_propagates_expr(&mut hi.node, fin, hi.span);
        }
        Expr::Call { callee, args, .. } => {
            rewrite_propagates_expr(&mut callee.node, fin, callee.span);
            for a in args {
                rewrite_propagates_expr(&mut a.value.node, fin, a.value.span);
            }
        }
        Expr::New { args, .. } => {
            for a in args {
                rewrite_propagates_expr(&mut a.value.node, fin, a.value.span);
            }
        }
        Expr::Index { base, index } => {
            rewrite_propagates_expr(&mut base.node, fin, base.span);
            rewrite_propagates_expr(&mut index.node, fin, index.span);
        }
        Expr::Interp(parts) => {
            for p in parts {
                if let InterpPart::Expr(x) = p {
                    rewrite_propagates_expr(&mut x.node, fin, x.span);
                }
            }
        }
        Expr::Bytes(_) | Expr::RegexLit { .. } => {}
        Expr::Array(items) => {
            for i in items {
                rewrite_propagates_expr(&mut i.expr.node, fin, i.expr.span);
            }
        }
        Expr::Record(fields) => {
            for f in fields {
                let v = f.value_mut();
                rewrite_propagates_expr(&mut v.node, fin, v.span);
            }
        }
        Expr::MapLiteral(entries) => {
            for f in entries {
                let v = f.value_mut();
                rewrite_propagates_expr(&mut v.node, fin, v.span);
            }
        }
        Expr::Macro { args, .. } => {
            for a in args {
                rewrite_propagates_expr(&mut a.node, fin, a.span);
            }
        }
        Expr::UnsafeBlock(b) => rewrite_propagates(b, fin),
        Expr::Tuple(items) => {
            for i in items {
                rewrite_propagates_expr(&mut i.node, fin, i.span);
            }
        }
        Expr::Switch { scrutinee, cases, default } => {
            rewrite_propagates_expr(&mut scrutinee.node, fin, scrutinee.span);
            for c in cases {
                if let Some(g) = &mut c.guard {
                    rewrite_propagates_expr(&mut g.node, fin, g.span);
                }
                match &mut c.body {
                    SwitchExprBody::Expr(e) => {
                        rewrite_propagates_expr(&mut e.node, fin, e.span)
                    }
                    SwitchExprBody::Block(b) => rewrite_propagates(b, fin),
                }
            }
            if let Some(d) = default {
                match d {
                    SwitchExprBody::Expr(e) => {
                        rewrite_propagates_expr(&mut e.node, fin, e.span)
                    }
                    SwitchExprBody::Block(b) => rewrite_propagates(b, fin),
                }
            }
        }
        Expr::Closure { .. }
        | Expr::Ident(_)
        | Expr::This
        | Expr::Super
        | Expr::Bool(_)
        | Expr::Null
        | Expr::Int(_)
        | Expr::UInt(_)
        | Expr::Float(_)
        | Expr::ImplicitMember(_) => {}
    }
}

fn guard_propagate(inner: Expr, span: Span, fin: &FinUse) -> Expr {
    let ok: Arc<str> = format!("__rnx_q_ok{}", span.start).into();
    let err: Arc<str> = format!("__rnx_q_err{}", span.start).into();
    let ok_pattern = Pattern::Enum {
        path: vec!["Result".into(), "Ok".into()],
        args: vec![Pattern::Literal(sp(Expr::Ident(ok.clone()), span))],
    };
    let err_pattern = Pattern::Enum {
        path: vec!["Result".into(), "Err".into()],
        args: vec![Pattern::Literal(sp(Expr::Ident(err.clone()), span))],
    };
    let variant = |field: &str| {
        Box::new(sp(
            Expr::Member {
                base: Box::new(sp(Expr::Ident("Result".into()), span)),
                field: field.into(),
            },
            span,
        ))
    };
    let ok_call = Expr::Call {
        callee: variant("Ok"),
        type_args: Vec::new(),
        args: vec![CallArg { name: None, value: sp(Expr::Ident(ok), span) }],
        trailing: None,
    };
    let err_call = Expr::Call {
        callee: variant("Err"),
        type_args: Vec::new(),
        args: vec![CallArg { name: None, value: sp(Expr::Ident(err), span) }],
        trailing: None,
    };
    let mut stmts = fin.stmts(span);
    stmts.push(sp(Stmt::Expr(sp(err_call, span)), span));
    Expr::Propagate(Box::new(sp(
        Expr::Switch {
            scrutinee: Box::new(sp(inner, span)),
            cases: vec![
                SwitchExprCase {
                    pattern: ok_pattern,
                    guard: None,
                    body: SwitchExprBody::Expr(Box::new(sp(ok_call, span))),
                },
                SwitchExprCase {
                    pattern: err_pattern,
                    guard: None,
                    body: SwitchExprBody::Block(Block { attrs: Vec::new(), stmts }),
                },
            ],
            default: None,
        },
        span,
    )))
}

fn check_fallthrough(cases: &[SwitchCase], has_default: bool, diags: &mut Vec<Diagnostic>) {
    for (i, case) in cases.iter().enumerate() {
        let falls_into = i + 1 < cases.len() || has_default;
        if !falls_into || case.body.is_empty() && !falls_into {
            continue;
        }
        if case.body.is_empty() {
            diags.push(
                Diagnostic::new(Code::E108, "empty `case` falls through; add a body or `fallthrough;`")
                    .with_hint("each `case` auto-breaks; cross-case flow needs explicit `fallthrough;`"),
            );
            continue;
        }
        let terminates = matches!(
            case.body.last().map(|s| &s.node),
            Some(
                Stmt::Break
                    | Stmt::Continue
                    | Stmt::Return(_)
                    | Stmt::Throw(_)
                    | Stmt::Fallthrough
                    | Stmt::Pass
                    | Stmt::Empty
            )
        );
        if !terminates && fallthrough_has_effect(cases, i, has_default) {
            diags.push(
                Diagnostic::new(
                    Code::E108,
                    "implicit fallthrough; terminate the `case` or add `fallthrough;`",
                )
                .with_hint("each `case` auto-breaks; cross-case flow needs explicit `fallthrough;`"),
            );
        }
    }
}

fn fallthrough_has_effect(cases: &[SwitchCase], i: usize, has_default: bool) -> bool {
    if i + 1 < cases.len() {
        return cases[i + 1].body.iter().any(|s| !matches!(s.node, Stmt::Pass | Stmt::Empty));
    }
    has_default
}

fn desugar_stmt(st: &mut Stmt, diags: &mut Vec<Diagnostic>) {
    match st {
        Stmt::Var { value, .. } => desugar_expr(&mut value.node, diags),
        Stmt::Assign { target, value, .. } => {
            desugar_expr(&mut target.node, diags);
            desugar_expr(&mut value.node, diags);
        }
        Stmt::Expr(e) | Stmt::Assert(e) | Stmt::Return(Some(e)) | Stmt::Throw(Some(e)) => {
            desugar_expr(&mut e.node, diags)
        }
        Stmt::If {
            cond,
            then,
            otherwise,
        } => {
            match cond {
                IfCond::Expr(e) | IfCond::Let { value: e, .. } => desugar_expr(&mut e.node, diags),
            }
            desugar_block(then, diags);
            if let Some(Else::Block(b)) = otherwise {
                desugar_block(b, diags);
            }
        }
        Stmt::For { iter, body, .. } => {
            desugar_expr(&mut iter.node, diags);
            desugar_block(body, diags);
        }
        Stmt::While { cond, body } => {
            desugar_expr(&mut cond.node, diags);
            desugar_block(body, diags);
        }
        Stmt::DoWhile { body, cond } => {
            desugar_block(body, diags);
            desugar_expr(&mut cond.node, diags);
        }
        Stmt::Switch {
            scrutinee,
            cases,
            default,
        } => {
            desugar_expr(&mut scrutinee.node, diags);
            for c in cases {
                if let Some(g) = &mut c.guard {
                    desugar_expr(&mut g.node, diags);
                }
                let mut b = Block {
                    attrs: Vec::new(),
                    stmts: std::mem::take(&mut c.body),
                };
                desugar_block(&mut b, diags);
                c.body = b.stmts;
            }
            if let Some(d) = default {
                let mut b = Block {
                    attrs: Vec::new(),
                    stmts: std::mem::take(d),
                };
                desugar_block(&mut b, diags);
                *d = b.stmts;
            }
        }
        Stmt::Defer(b) => desugar_block(b, diags),
        Stmt::UnsafeBlock(b) => desugar_block(b, diags),
        Stmt::ArenaBlock { arena, body } => {
            desugar_expr(&mut arena.node, diags);
            desugar_block(body, diags);
        }
        Stmt::Guard { value, otherwise, .. } => {
            desugar_expr(&mut value.node, diags);
            desugar_block(otherwise, diags);
        }
        Stmt::Try { body, catch, .. } => {
            desugar_block(body, diags);
            if let Some((_, b)) = catch {
                desugar_block(b, diags);
            }
        }
        _ => {}
    }
}

fn desugar_expr(e: &mut Expr, diags: &mut Vec<Diagnostic>) {
    match e {
        Expr::Markup(m) => {
            for attr in m.attrs.iter_mut() {
                if let Some(v) = &mut attr.value {
                    desugar_expr(&mut v.node, diags);
                }
            }
            for child in m.children.iter_mut() {
                match child {
                    MarkupChild::Expr(x) | MarkupChild::Element(x) => {
                        desugar_expr(&mut x.node, diags)
                    }
                    MarkupChild::Text { .. } => {}
                }
            }
        }
        Expr::Binary { lhs, rhs, .. } => {
            desugar_expr(&mut lhs.node, diags);
            desugar_expr(&mut rhs.node, diags);
        }
        Expr::Is { base, .. } => {
            desugar_expr(&mut base.node, diags);
        }
        Expr::Unary { rhs, .. } => desugar_expr(&mut rhs.node, diags),
        Expr::Postfix { expr, .. } => desugar_expr(&mut expr.node, diags),
        Expr::Ternary {
            cond,
            then,
            otherwise,
        } => {
            desugar_expr(&mut cond.node, diags);
            desugar_expr(&mut then.node, diags);
            desugar_expr(&mut otherwise.node, diags);
        }
        Expr::Range { lo, hi, .. } => {
            desugar_expr(&mut lo.node, diags);
            desugar_expr(&mut hi.node, diags);
        }
        Expr::Call {
            callee,
            args,
            trailing,
            ..
        } => {
            desugar_expr(&mut callee.node, diags);
            for a in args {
                desugar_expr(&mut a.value.node, diags);
            }
            if let Some(b) = trailing {
                desugar_block(b, diags);
            }
        }
        Expr::Index { base, index } => {
            desugar_expr(&mut base.node, diags);
            desugar_expr(&mut index.node, diags);
        }
        Expr::Member { base, .. } => desugar_expr(&mut base.node, diags),
        Expr::Coalesce { lhs, rhs } => {
            desugar_expr(&mut lhs.node, diags);
            desugar_expr(&mut rhs.node, diags);
        }
        Expr::OptChain { base, .. } => desugar_expr(&mut base.node, diags),
        Expr::OptCall { base, args, .. } => {
            desugar_expr(&mut base.node, diags);
            for a in args {
                desugar_expr(&mut a.value.node, diags);
            }
        }
        Expr::Interp(parts) => {
            for p in parts {
                if let InterpPart::Expr(e) = p {
                    desugar_expr(&mut e.node, diags);
                }
            }
        }
        Expr::Bytes(_) => {}
        Expr::Array(items) => {
            for i in items {
                desugar_expr(&mut i.expr.node, diags);
            }
        }
        Expr::Record(fields) => {
            for e in fields {
                desugar_expr(&mut e.value_mut().node, diags);
            }
        }
        Expr::MapLiteral(entries) => {
            for e in entries {
                desugar_expr(&mut e.value_mut().node, diags);
            }
        }
        Expr::Macro { args, .. } => {
            for a in args {
                desugar_expr(&mut a.node, diags);
            }
        }
        Expr::Closure { body, .. } => desugar_body(body, diags),
        Expr::UnsafeBlock(b) => desugar_block(b, diags),
        Expr::RegexLit { .. } => {}
        _ => {}
    }
}
