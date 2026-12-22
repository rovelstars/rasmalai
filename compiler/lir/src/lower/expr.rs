use super::*;
use diagnostics::{Code, Diagnostic, Span};
use frontend::ast as A;
use std::collections::{BTreeMap, BTreeSet};

fn merge_array_elem_ty(cur: LirType, next: LirType) -> LirType {
    if cur == LirType::Any {
        return next;
    }
    if next == LirType::Any {
        return cur;
    }
    if let (LirType::Array(a), LirType::Array(b)) = (&cur, &next) {
        let merged = merge_array_elem_ty((**a).clone(), (**b).clone());
        if merged != **a {
            return LirType::Array(std::sync::Arc::new(merged));
        }
    }
    cur
}

impl<'a, 'ast> Builder<'a, 'ast> {
    pub(super) fn narrow_for_is(
        &mut self,
        base: &'ast A::Expr,
        target: &'ast A::Type,
        span: Span,
    ) -> Result<(), Diagnostic> {
        let A::Expr::Ident(name) = base else {
            return Ok(());
        };
        let Some((l, _, cur)) = self.lookup(name) else {
            return Ok(());
        };
        let tt = resolve_ty(self.module, target);
        match (&cur, &tt) {
            (LirType::Any, t) if *t != LirType::Any => {
                let nl = self.coerce_to_slot(l, t, span);
                self.def(name.to_string(), nl, simple_of(t), t.clone());
                if let LirType::Obj(n) = t {
                    if self.module.interface_index.contains_key(&**n) {
                        self.emit(Instr::Retain { span, obj: nl, local: false, });
                    }
                }
            }
            (LirType::Error, LirType::Obj(_)) => {
                let nl = self.local(tt.clone());
                self.emit(Instr::Call(Box::new(CallData {
                    span,
                    dsts: vec![nl],
                    err: None,
                    target: CallTarget::Builtin("__rnx_error_unbox".into()),
                    args: vec![l],
                })));
                self.emit(Instr::Retain { span, obj: nl, local: false, });
                self.def(name.to_string(), nl, simple_of(&tt), tt.clone());
            }
            (LirType::Obj(_), LirType::Obj(_)) => {
                self.def(name.to_string(), l, simple_of(&tt), tt.clone());
                if let LirType::Obj(n) = &tt {
                    if self.module.interface_index.contains_key(&**n) {
                        self.emit(Instr::Retain { span, obj: l, local: false, });
                    }
                }
            }
            (LirType::Enum(enu), _) => {
                if let Some(variant) = crate::instr::union_variant_for(self.module, *enu, &tt) {
                    let payload_ty = self.module.enums[*enu].variants[variant].payload[0].clone();
                    let nl = self.local(tt.clone());
                    self.emit(Instr::EnumPayload {
                        span,
                        dst: nl,
                        scrut: l,
                        index: 0,
                    });
                    self.def(name.to_string(), nl, simple_of(&payload_ty), tt.clone());
                }
            }
            _ => {}
        }
        Ok(())
    }

    pub(super) fn lower_expr(
        &mut self,
        e: &'ast A::Expr,
        span: Span,
    ) -> Result<(Local, Simple), Diagnostic> {
        match e {
            A::Expr::Ident(n) => self.lower_expr_ident(n, span),
            A::Expr::This => self.lower_expr_this(span),
            A::Expr::Super => self.lower_expr_super(span),
            A::Expr::RegexLit { span: lit_span, .. } => self.fail(self.err(
                Code::E108,
                "regex literal reached lowering without desugaring to `Pattern.compile`",
                *lit_span,
            )),
            A::Expr::Markup(_) => self.fail(self.err(
                Code::E108,
                "markup reached lowering without desugaring to a call",
                span,
            )),
            A::Expr::Bool(v) => self.lower_expr_bool(v, span),
            A::Expr::Null => self.lower_expr_null(span),
            A::Expr::Int(v) => self.lower_expr_int(v, span),
            A::Expr::UInt(v) => self.lower_expr_uint(v, span),
            A::Expr::Float(v) => self.lower_expr_float(v, span),
            A::Expr::Interp(parts) => self.lower_expr_interp(parts, span),
            A::Expr::Array(items) => self.lower_expr_array(items, span),
            A::Expr::Bytes(bytes) => {
                let forced = self.array_elem_hint.take();
                let mut elem_ty = forced.clone().unwrap_or(LirType::Any);
                let mut lowered: Vec<(Option<Local>, Local, Span)> =
                    Vec::with_capacity(bytes.len());
                for b in bytes {
                    let val = i64::from(*b);
                    let (mut v, _) = self.lower_expr_int(&val, span)?;
                    if forced.is_some() && self.records.contains_key(&v) {
                        v = self.record_to_str(v, span);
                    }
                    if forced.is_some()
                        && matches!(self.func.locals.get(v as usize), Some(LirType::Str))
                    {
                        let empty = self.local(LirType::Str);
                        self.emit(Instr::Const {
                            span,
                            dst: empty,
                            lit: Lit::Str(std::sync::Arc::from(String::new())),
                        });
                        let copy = self.local(LirType::Str);
                        self.emit(Instr::Concat {
                            span,
                            dst: copy,
                            lhs: empty,
                            rhs: v,
                        });
                        v = copy;
                    }
                    self.deny_tuple(v, "in an array literal", span)?;
                    let vt = self.func.locals[v as usize].clone();
                    if forced.is_none() && elem_ty == LirType::Any && vt != LirType::Any {
                        elem_ty = vt;
                    }
                    lowered.push((Some(v), v, span));
                }
                self.finish_array(lowered, elem_ty, bytes.is_empty(), span)
            }
            A::Expr::UnsafeBlock(b) => self.lower_expr_unsafe(b, span),
            A::Expr::Record(fields) => self.lower_expr_record(fields),
            A::Expr::MapLiteral(entries) => self.lower_map_literal(entries, span),
            A::Expr::Await(_) => self.lower_expr_await(span),
            A::Expr::Propagate(inner) => {
                if self.collect_sink.is_some() {
                    return self.fail(self.err(
                        Code::E108,
                        "`?` cannot appear in a collection block; hoist the call above the block",
                        span,
                    ));
                }
                self.lower_propagate(inner, span)
            }
            A::Expr::Coalesce { lhs, rhs } => self.lower_coalesce(lhs, rhs, span),
            A::Expr::OptChain { base, field } => {
                self.lower_opt_access(base, field, &[], false, span)
            }
            A::Expr::OptCall { base, field, args } => {
                if self.collect_sink.is_some() && self.method_may_throw(base, field) {
                    return self.fail(self.err(
                        Code::E108,
                        "a throwing call cannot appear in a collection block; hoist it above the block",
                        span,
                    ));
                }
                self.lower_opt_access(base, field, args, true, span)
            }
            A::Expr::Switch {
                scrutinee,
                cases,
                default,
            } => self.lower_expr_switch(scrutinee, cases, default, span),
            A::Expr::Tuple(items) => self.lower_expr_tuple(items, span),
            A::Expr::TupleGet { base, index } => self.lower_expr_tuple_get(base, index, span),
            A::Expr::Binary { op, lhs, rhs } => self.lower_binary(*op, lhs, rhs, span),
            A::Expr::Unary { op, rhs } if matches!(op, A::UnOp::PreInc | A::UnOp::PreDec) => {
                self.lower_expr_preinc(op, rhs, span)
            }
            A::Expr::Postfix { op, expr } => self.lower_expr_postfix(op, expr, span),
            A::Expr::Unary { op, rhs } => self.lower_expr_unary(op, rhs, span),
            A::Expr::Ternary {
                cond,
                then,
                otherwise,
            } => self.lower_expr_ternary(cond, then, otherwise, span),
            A::Expr::Range { lo, hi, inclusive } => self.lower_expr_range(lo, hi, inclusive, span),
            A::Expr::Call {
                callee,
                type_args,
                args,
                trailing,
            } => {
                if self.collect_sink.is_some() && self.call_throws(callee, span)? {
                    return self.fail(self.err(
                        Code::E108,
                        "a throwing call cannot appear in a collection block; hoist it above the block",
                        span,
                    ));
                }
                self.lower_expr_call(callee, type_args, args, trailing, span)
            }
            A::Expr::New {
                target,
                type_args,
                args,
            } => {
                if self.collect_sink.is_some() && self.new_throws(target) {
                    return self.fail(self.err(
                        Code::E108,
                        "a throwing constructor cannot appear in a collection block; hoist it above the block",
                        span,
                    ));
                }
                let specialized = self.specialized_new_target(target, type_args, args);
                let (obj, s) = self.lower_new(&specialized, args, span)?;
                if specialized.as_str() == &**target && !type_args.is_empty() {
                    let targs: Vec<LirType> =
                        type_args.iter().map(|t| self.resolve_here(t)).collect();
                    if !targs.iter().any(|t| {
                        matches!(t, LirType::Obj(n)
                            if !self.module.class_index.contains_key(&**n)
                                && !self.module.interface_index.contains_key(&**n))
                    }) {
                        self.local_targs.insert(obj, targs);
                    }
                }
                Ok((obj, s))
            }
            A::Expr::Index { base, index } => self.lower_expr_index(base, index, span),
            A::Expr::Member { base, field } => self.lower_expr_member(base, field, span),
            A::Expr::ImplicitMember(path) => {
                let vname = path.last().cloned().unwrap_or_default();
                self.fail(self.err(
                    Code::E108,
                    format!("implicit member `.{vname}` needs an enum type context"),
                    span,
                ))
            }
            A::Expr::Cast { expr, ty } => self.lower_expr_cast(expr, ty, span),
            A::Expr::Is { base, target } => self.lower_expr_is(base, target, span),
            A::Expr::Macro { name, args, .. } => self.lower_macro(name, args, span),
            A::Expr::Closure {
                decay,
                is_async,
                params,
                ret,
                throws,
                body,
            } => {
                let out =
                    self.lower_expr_closure(decay, is_async, params, ret, throws, body, span)?;
                self.closure_throws.insert(out.0, *throws);
                Ok(out)
            }
        }
    }

    fn type_hint(&self, e: &'ast A::Expr) -> Option<LirType> {
        match e {
            A::Expr::Int(_) => Some(LirType::I64),
            A::Expr::UInt(_) => Some(LirType::U64),
            A::Expr::Float(_) => Some(LirType::F64(FloatKind::Strict)),
            A::Expr::Bool(_) => Some(LirType::Bool),
            A::Expr::Interp(_) => Some(LirType::Str),
            A::Expr::Ident(n) => self
                .lookup(n)
                .map(|(_, _, ty)| ty)
                .filter(|ty| !matches!(ty, LirType::Any)),
            A::Expr::Cast { ty, .. } => Some(self.resolve_here(ty)),
            A::Expr::New { target, .. } => self
                .module
                .class_index
                .get(&**target)
                .map(|ci| LirType::Obj(self.module.classes[*ci].name.clone().into())),
            _ => None,
        }
    }

    fn infer_new_targs(
        &self,
        ci: usize,
        type_args: &'ast [A::Type],
        args: &'ast [A::CallArg],
    ) -> Option<Vec<LirType>> {
        let tparams = &self.module.classes[ci].type_params;
        if tparams.is_empty() {
            return None;
        }
        if !type_args.is_empty() {
            if type_args.len() != tparams.len() {
                return None;
            }
            return Some(type_args.iter().map(|t| self.resolve_here(t)).collect());
        }
        let cname = &self.module.classes[ci].name;
        let params = self.param_tys.get(&format!("{cname}.init"))?;
        let mut found: Vec<Option<LirType>> = vec![None; tparams.len()];
        for (index, arg) in args.iter().enumerate() {
            let Some((_, declared)) = params.get(index) else {
                continue;
            };
            if declared.path.len() != 1
                || !declared.args.is_empty()
                || !declared.tuple.is_empty()
                || declared.fn_sig.is_some()
            {
                continue;
            }
            let Some(position) = tparams.iter().position(|p| &**p == &*declared.path[0]) else {
                continue;
            };
            let Some(hint) = self.type_hint(&arg.value.node) else {
                continue;
            };
            match &found[position] {
                None => found[position] = Some(hint),
                Some(existing) if *existing == hint => {}
                _ => return None,
            }
        }
        found.into_iter().collect()
    }

    pub(super) fn nominal_targs(&self, targs: &'ast [A::Type]) -> Option<Vec<String>> {
        if targs.is_empty() {
            return None;
        }
        let mut out = Vec::with_capacity(targs.len());
        for t in targs {
            if t.fn_sig.is_some() || !t.tuple.is_empty() || !t.args.is_empty() || t.path.is_empty()
            {
                return None;
            }
            let name = t.path.last().map(|s| &**s).unwrap_or("");
            out.push(frontend::rustdep::docs::canonical_specialization_name(name));
        }
        Some(out)
    }

    fn nominal_of_lir(ty: &LirType) -> Option<String> {
        match ty {
            LirType::I64 => Some("Int64".to_string()),
            LirType::U64 => Some("UInt64".to_string()),
            LirType::I8 => Some("Int8".to_string()),
            LirType::F64(_) => Some("Float".to_string()),
            LirType::Bool => Some("Bool".to_string()),
            LirType::Str => Some("String".to_string()),
            _ => None,
        }
    }

    fn nominal_new_targs(
        &self,
        target: &str,
        ci: usize,
        type_args: &'ast [A::Type],
        args: &'ast [A::CallArg],
    ) -> Option<Vec<std::sync::Arc<str>>> {
        if let Some(names) = self.nominal_targs(type_args) {
            return Some(names.into_iter().map(std::sync::Arc::from).collect());
        }
        if let Some((class, names)) = &self.expected_specialization
            && &**class == target
        {
            return Some(names.clone());
        }
        let targs = self.infer_new_targs(ci, type_args, args)?;
        targs
            .iter()
            .map(|t| Self::nominal_of_lir(t).map(std::sync::Arc::from))
            .collect()
    }

    pub(super) fn specialized_class_for_type(&self, t: &'ast A::Type) -> Option<String> {
        let LirType::Obj(class) = self.resolve_here(t) else {
            return None;
        };
        let key = self.nominal_targs(&t.args)?.join("");
        self.module
            .specializations
            .get(&(class.clone(), std::sync::Arc::from(key)))
            .map(|v| v.to_string())
    }

    fn specialized_new_target(
        &self,
        target: &str,
        type_args: &'ast [A::Type],
        args: &'ast [A::CallArg],
    ) -> String {
        let Some(ci) = self.module.class_index.get(target).copied() else {
            return target.to_string();
        };
        if self.module.classes[ci].type_params.is_empty() {
            return target.to_string();
        }
        let Some(names) = self.nominal_new_targs(target, ci, type_args, args) else {
            return target.to_string();
        };
        let key = names.join("");
        match self
            .module
            .specializations
            .get(&(std::sync::Arc::from(target), std::sync::Arc::from(key)))
        {
            Some(name) => match self.module.class_index.get(&**name).copied() {
                Some(index) if self.module.classes[index].type_params.is_empty() => name.to_string(),
                _ => target.to_string(),
            },
            None => target.to_string(),
        }
    }

    pub(super) fn lower_expr_ident(
        &mut self,
        n: &str,
        span: Span,
    ) -> Result<(Local, Simple), Diagnostic> {
        match self.lookup(n) {
            Some((l, s, _)) => Ok((l, s)),
            None => match self.mod_const_emit(n, span) {
                Some(v) => Ok(v),
                None => match self.variant_of(n) {
                    Some((enu, vi)) => {
                        let arity = self.module.enums[enu].variants[vi].payload.len();
                        if arity != 0 {
                            return self.fail(self.err(
                                Code::E108,
                                format!("variant `{n}` takes {arity} payload args, use `{n}(...)`"),
                                span,
                            ));
                        }
                        let dst = self.local(LirType::Enum(enu));
                        self.emit(Instr::EnumNew {
                            span,
                            dst,
                            enu,
                            variant: vi,
                            payload: Vec::new(),
                        });
                        Ok((dst, Simple::Other))
                    }
                    None => Err(self.unknown_name(n, span)),
                },
            },
        }
    }

    pub(super) fn lower_expr_this(&mut self, span: Span) -> Result<(Local, Simple), Diagnostic> {
        let slf = self.self_local;
        let alias = self.this_alias;
        slf.or(alias)
            .map(|l| (l, Simple::Other))
            .ok_or_else(|| self.err(Code::E108, "`this` outside method", span))
    }

    pub(super) fn lower_expr_super(&mut self, span: Span) -> Result<(Local, Simple), Diagnostic> {
        let slf = self.self_local;
        let alias = self.this_alias;
        slf.or(alias)
            .map(|l| (l, Simple::Other))
            .ok_or_else(|| self.err(Code::E108, "`super` used outside of a class method", span))
    }

    pub(super) fn lower_expr_bool(
        &mut self,
        v: &bool,
        span: Span,
    ) -> Result<(Local, Simple), Diagnostic> {
        let dst = self.local(LirType::Bool);
        self.emit(Instr::Const {
            span,
            dst,
            lit: Lit::Bool(*v),
        });
        Ok((dst, Simple::Other))
    }

    pub(super) fn lower_expr_null(&mut self, span: Span) -> Result<(Local, Simple), Diagnostic> {
        let dst = self.local(LirType::Null);
        self.emit(Instr::Const {
            span,
            dst,
            lit: Lit::Null,
        });
        Ok((dst, Simple::Other))
    }

    pub(super) fn lower_expr_int(
        &mut self,
        v: &i64,
        span: Span,
    ) -> Result<(Local, Simple), Diagnostic> {
        let dst = self.local(LirType::I64);
        self.emit(Instr::Const {
            span,
            dst,
            lit: Lit::Int(*v),
        });
        Ok((dst, Simple::Int))
    }

    pub(super) fn lower_expr_uint(
        &mut self,
        v: &u64,
        span: Span,
    ) -> Result<(Local, Simple), Diagnostic> {
        let dst = self.local(LirType::U64);
        self.emit(Instr::Const {
            span,
            dst,
            lit: Lit::UInt(*v),
        });
        Ok((dst, Simple::UInt))
    }

    pub(super) fn lower_expr_float(
        &mut self,
        v: &f64,
        span: Span,
    ) -> Result<(Local, Simple), Diagnostic> {
        let dst = self.local(LirType::F64(FloatKind::Strict));
        self.emit(Instr::Const {
            span,
            dst,
            lit: Lit::Float(*v, FloatKind::Strict),
        });
        Ok((dst, Simple::Strict))
    }

    pub(super) fn lower_expr_interp(
        &mut self,
        parts: &'ast Vec<A::InterpPart>,
        span: Span,
    ) -> Result<(Local, Simple), Diagnostic> {
        let mut acc: Option<Local> = None;
        for p in parts {
            let s = match p {
                A::InterpPart::Text(t) => {
                    let dst = self.local(LirType::Str);
                    self.emit(Instr::Const {
                        span,
                        dst,
                        lit: Lit::Str(std::sync::Arc::from(t.clone())),
                    });
                    dst
                }
                A::InterpPart::Expr(ex) => {
                    let (v, _) = self.lower_expr(&ex.node, ex.span)?;
                    self.deny_tuple(v, "in string interpolation", ex.span)?;
                    let dst = self.local(LirType::Str);
                    self.emit_to_str(dst, v, span);
                    dst
                }
            };
            acc = Some(match acc {
                None => s,
                Some(a) => {
                    let dst = self.local(LirType::Str);
                    self.emit(Instr::Concat {
                        span,
                        dst,
                        lhs: a,
                        rhs: s,
                    });
                    dst
                }
            });
        }
        let dst = self.local(LirType::Str);
        match acc {
            Some(a) => self.emit_copy(dst, a, span),
            None => self.emit(Instr::Const {
                span,
                dst,
                lit: Lit::Str(std::sync::Arc::from(String::new())),
            }),
        }
        Ok((dst, Simple::Other))
    }

    pub(super) fn lower_expr_array(
        &mut self,
        items: &'ast [A::ArrayElem],
        span: Span,
    ) -> Result<(Local, Simple), Diagnostic> {
        self.lower_array_elems(
            items.iter().map(|i| (i.spread, &i.expr)),
            items.is_empty(),
            span,
        )
    }

    pub(super) fn lower_array_elems(
        &mut self,
        items: impl Iterator<Item = (bool, &'ast A::Spanned<A::Expr>)>,
        empty_items: bool,
        span: Span,
    ) -> Result<(Local, Simple), Diagnostic> {
        let items: Vec<(bool, &'ast A::Spanned<A::Expr>)> = items.collect();
        let forced = self.array_elem_hint.take();
        let mut elem_ty = forced.clone().unwrap_or(LirType::Any);
        let mut lowered: Vec<(Option<Local>, Local, Span)> = Vec::with_capacity(items.len());
        for (spread, e) in items {
            let (mut v, _) = self.lower_expr(&e.node, e.span)?;
            if forced.is_some() && self.records.contains_key(&v) {
                v = self.record_to_str(v, e.span);
            }
            if forced.is_some() && matches!(self.func.locals.get(v as usize), Some(LirType::Str)) {
                let empty = self.local(LirType::Str);
                self.emit(Instr::Const {
                    span: e.span,
                    dst: empty,
                    lit: Lit::Str(std::sync::Arc::from(String::new())),
                });
                let copy = self.local(LirType::Str);
                self.emit(Instr::Concat {
                    span: e.span,
                    dst: copy,
                    lhs: empty,
                    rhs: v,
                });
                v = copy;
            }
            self.deny_tuple(v, "in an array literal", e.span)?;
            if spread {
                match self
                    .func
                    .locals
                    .get(v as usize)
                    .cloned()
                    .unwrap_or(LirType::Any)
                {
                    LirType::Array(inner) => {
                        if forced.is_none() {
                            elem_ty = merge_array_elem_ty(elem_ty, (*inner).clone());
                        }
                        lowered.push((None, v, e.span));
                    }
                    _ => {
                        return self.fail(self.err(
                            Code::E108,
                            "spread `...` needs an Array value",
                            e.span,
                        ));
                    }
                }
            } else {
                let vt = self.func.locals[v as usize].clone();
                if forced.is_none() {
                    elem_ty = merge_array_elem_ty(elem_ty, vt);
                }
                lowered.push((Some(v), v, e.span));
            }
        }
        self.finish_array(lowered, elem_ty, empty_items, span)
    }

    fn finish_array(
        &mut self,
        lowered: Vec<(Option<Local>, Local, Span)>,
        elem_ty: LirType,
        empty_items: bool,
        span: Span,
    ) -> Result<(Local, Simple), Diagnostic> {
        let dst = self.local(LirType::Array(Arc::new(elem_ty.clone())));
        self.fresh_arrays.insert(dst);
        if empty_items {
            self.empty_arrays.insert(dst);
        }
        let es = elem_size(&elem_ty);
        let cap = lowered.iter().filter(|(s, _, _)| s.is_some()).count();
        self.emit(Instr::ArrayNew {
            span,
            dst,
            cap,
            elem_size: es,
        });
        for (slot, v, s) in lowered {
            match slot {
                Some(_) => {
                    let v = self.coerce_to_slot(v, &elem_ty, s);
                    self.emit(Instr::ArrayPush {
                        span,
                        arr: dst,
                        value: v,
                        elem_size: es,
                    });
                }
                None => {
                    let zero = self.const_int(0, s);
                    self.emit_array_extend(dst, v, &elem_ty, zero, s)?;
                }
            }
        }
        Ok((dst, Simple::Other))
    }

    pub(super) fn lower_expr_unsafe(
        &mut self,
        b: &'ast A::Block,
        span: Span,
    ) -> Result<(Local, Simple), Diagnostic> {
        self.unsafe_depth += 1;
        let r = self.lower_block_value(b, span);
        self.unsafe_depth -= 1;
        r
    }

    fn lower_block_value(
        &mut self,
        b: &'ast A::Block,
        span: Span,
    ) -> Result<(Local, Simple), Diagnostic> {
        self.push_scope();
        let (init, last) = b.stmts.split_at(b.stmts.len().saturating_sub(1));
        for st in init {
            if self.terminated {
                return self.fail(self.err(Code::E108, "unreachable statement", st.span));
            }
            self.lower_stmt(&st.node, st.span)?;
            if self.failed {
                match self.diags.last().cloned() {
                    Some(d) => return Err(d),
                    None => {
                        return self.ice("lowering failed with no diagnostic recorded", Some(st.span));
                    }
                }
            }
        }
        let value = match last.first() {
            Some(st) if matches!(st.node, A::Stmt::Expr(_)) && !self.terminated => {
                if let A::Stmt::Expr(e) = &st.node {
                    Some(self.lower_expr(&e.node, e.span)?)
                } else {
                    return self.ice("unsafe block pattern mismatch", Some(span));
                }
            }
            Some(st) => {
                if !self.terminated {
                    self.lower_stmt(&st.node, st.span)?;
                    if self.failed {
                        match self.diags.last().cloned() {
                            Some(d) => return Err(d),
                            None => {
                                return self.ice(
                                    "lowering failed with no diagnostic recorded",
                                    Some(st.span),
                                );
                            }
                        }
                    }
                }
                None
            }
            None => None,
        };
        self.pop_scope();
        match value {
            Some(found) => Ok(found),
            None => {
                let dst = self.local(LirType::Null);
                self.emit(Instr::Const {
                    span,
                    dst,
                    lit: Lit::Null,
                });
                Ok((dst, Simple::Other))
            }
        }
    }

    pub(super) fn lower_expr_record(
        &mut self,
        fields: &'ast Vec<A::RecordEntry>,
    ) -> Result<(Local, Simple), Diagnostic> {
        let mut seen = BTreeSet::new();
        let mut tys = Vec::with_capacity(fields.len());
        let mut named: Vec<(String, Local)> = Vec::with_capacity(fields.len());
        for e in fields {
            let (name, v) = match e {
                A::RecordEntry::Field(n, v) => (n, v),
                A::RecordEntry::Spread(v) => {
                    return self.fail(self.err(
                        Code::E108,
                        "`...spread` in record literals is only supported in Project.config",
                        v.span,
                    ));
                }
            };
            if !seen.insert(name.clone()) {
                return self.fail(self.err(
                    Code::E108,
                    format!("duplicate field `{name}` in record literal"),
                    v.span,
                ));
            }
            let (e, _) = self.lower_expr(&v.node, v.span)?;
            if self.tuples.contains_key(&e) {
                return self.fail(self.err(
                    Code::E108,
                    "tuple value cannot be used in a record literal",
                    v.span,
                ));
            }
            tys.push(self.func.locals[e as usize].clone());
            named.push((name.to_string(), e));
        }
        let marker = self.local(LirType::Tuple(Arc::from(tys)));
        self.records.insert(marker, named);
        Ok((marker, Simple::Other))
    }

    pub(super) fn lower_expr_await(&mut self, span: Span) -> Result<(Local, Simple), Diagnostic> {
        self.fail(self.err(Code::E108, "stray `await` after async expansion", span))
    }

    pub(super) fn lower_expr_switch(
        &mut self,
        scrutinee: &'ast Box<A::Spanned<A::Expr>>,
        cases: &'ast Vec<A::SwitchExprCase>,
        default: &'ast Option<A::SwitchExprBody>,
        span: Span,
    ) -> Result<(Local, Simple), Diagnostic> {
        self.lower_switch_expr(&scrutinee.node, scrutinee.span, cases, default, span)
    }

    pub(super) fn lower_expr_tuple(
        &mut self,
        items: &'ast Vec<A::Spanned<A::Expr>>,
        span: Span,
    ) -> Result<(Local, Simple), Diagnostic> {
        if items.len() < 2 {
            return self.fail(self.err(Code::E108, "tuple needs at least 2 elements", span));
        }
        let mut elems = Vec::with_capacity(items.len());
        let mut tys = Vec::with_capacity(items.len());
        for it in items {
            let (v, _) = self.lower_expr(&it.node, it.span)?;
            self.deny_tuple(v, "tuple element", it.span)?;
            tys.push(self.func.locals[v as usize].clone());
            elems.push(v);
        }
        let marker = self.local(LirType::Tuple(Arc::from(tys)));
        self.tuples.insert(marker, elems);
        Ok((marker, Simple::Other))
    }

    pub(super) fn lower_expr_tuple_get(
        &mut self,
        base: &'ast Box<A::Spanned<A::Expr>>,
        index: &usize,
        span: Span,
    ) -> Result<(Local, Simple), Diagnostic> {
        let (b, _) = self.lower_expr(&base.node, base.span)?;
        let elems = self
            .tuples
            .get(&b)
            .cloned()
            .ok_or_else(|| self.err(Code::E108, "tuple index on non-tuple value", base.span))?;
        let arity = elems.len();
        let elem_ty = match self.func.locals.get(b as usize).cloned() {
            Some(LirType::Tuple(tys)) => tys.get(*index).cloned().unwrap_or(LirType::Any),
            _ => LirType::Any,
        };
        let src = *elems.get(*index).ok_or_else(|| {
            self.err(
                Code::E108,
                format!("tuple index `{index}` out of bounds for {arity}-tuple"),
                base.span,
            )
        })?;
        let dst = self.local(elem_ty);
        self.emit_copy(dst, src, span);
        Ok((dst, Simple::Other))
    }

    pub(super) fn lower_expr_preinc(
        &mut self,
        op: &'ast A::UnOp,
        rhs: &'ast Box<A::Spanned<A::Expr>>,
        span: Span,
    ) -> Result<(Local, Simple), Diagnostic> {
        let delta = if matches!(op, A::UnOp::PreInc) { 1 } else { -1 };
        self.lower_incdec(&rhs.node, rhs.span, delta, false, span)
    }

    pub(super) fn lower_expr_postfix(
        &mut self,
        op: &'ast A::PostfixOp,
        expr: &'ast Box<A::Spanned<A::Expr>>,
        span: Span,
    ) -> Result<(Local, Simple), Diagnostic> {
        let delta = if matches!(op, A::PostfixOp::PostInc) {
            1
        } else {
            -1
        };
        self.lower_incdec(&expr.node, expr.span, delta, true, span)
    }

    pub(super) fn lower_expr_unary(
        &mut self,
        op: &'ast A::UnOp,
        rhs: &'ast Box<A::Spanned<A::Expr>>,
        span: Span,
    ) -> Result<(Local, Simple), Diagnostic> {
        let (v, s) = self.lower_expr(&rhs.node, rhs.span)?;
        self.deny_tuple(v, "in a unary operation", rhs.span)?;
        if op == &A::UnOp::Neg {
            let vty = self.func.locals[v as usize].clone();
            if matches!(vty, LirType::Obj(_)) {
                return self.lower_op_hook(v, "op_neg", "-", &[], &[], span);
            }
        }
        let dst = self.local(self.func.locals[v as usize].clone());
        match op {
            A::UnOp::Neg => {
                let kind = match s {
                    Simple::Int => NumKind::Int,
                    Simple::UInt => NumKind::UInt,
                    Simple::Strict | Simple::Strict32 => NumKind::Float(FloatKind::Strict),
                    Simple::Fast | Simple::Fast32 => NumKind::Float(FloatKind::Fast),
                    Simple::Other => NumKind::Int,
                };
                self.emit(Instr::Neg {
                    span,
                    kind,
                    dst,
                    src: v,
                });
            }
            A::UnOp::Not => self.emit(Instr::Not { span, dst, src: v }),
            A::UnOp::BitNot => {
                let vty = self.func.locals[v as usize].clone();
                if vty != LirType::I64 && vty != LirType::U64 {
                    return self.fail(self.err(
                        Code::E108,
                        "bitwise `~` needs an `Int` operand",
                        span,
                    ));
                }
                let unsigned = vty == LirType::U64;
                let mask = self.local(vty.clone());
                self.emit(Instr::Const {
                    span,
                    dst: mask,
                    lit: if unsigned {
                        Lit::UInt(u64::MAX)
                    } else {
                        Lit::Int(-1)
                    },
                });
                self.emit(Instr::Arith {
                    span,
                    op: ArithOp::BitXor,
                    kind: if unsigned {
                        NumKind::UInt
                    } else {
                        NumKind::Int
                    },
                    dst,
                    lhs: v,
                    rhs: mask,
                });
            }
            A::UnOp::AddrOf => {
                if self.unsafe_depth == 0 {
                    return self.fail(self.err(Code::E202, "address-of needs `unsafe`", span));
                }
                if !matches!(&rhs.node, A::Expr::Ident(_)) {
                    return self.fail(self.err(Code::E108, "address-of needs a local", rhs.span));
                }
                let dst = self.local(LirType::Pointer(Arc::new(LirType::Any)));
                self.emit(Instr::AddrOf { span, dst, src: v });
                return Ok((dst, Simple::Other));
            }
            A::UnOp::Deref => {
                if self.unsafe_depth == 0 {
                    return self.fail(self.err(
                        Code::E202,
                        "pointer dereference requires unsafe block",
                        span,
                    ));
                }
                let pty = self
                    .func
                    .locals
                    .get(v as usize)
                    .cloned()
                    .unwrap_or(LirType::Any);
                let scalar = self.pointer_scalar(&pty, span)?;
                let dst = self.local(scalar.clone());
                self.emit(Instr::PtrLoad {
                    span,
                    dst,
                    ptr: v,
                    volatile: false,
                });
                return Ok((dst, simple_of(&scalar)));
            }
            A::UnOp::PreInc | A::UnOp::PreDec => {
                return self.fail(self.err(Code::E108, "unreachable prefix operator", span));
            }
        }
        Ok((dst, s))
    }

    pub(super) fn lower_expr_ternary(
        &mut self,
        cond: &'ast Box<A::Spanned<A::Expr>>,
        then: &'ast Box<A::Spanned<A::Expr>>,
        otherwise: &'ast Box<A::Spanned<A::Expr>>,
        span: Span,
    ) -> Result<(Local, Simple), Diagnostic> {
        let (c, _) = self.lower_expr(&cond.node, cond.span)?;
        self.deny_tuple(c, "as a ternary condition", cond.span)?;
        let tbb = self.new_block();
        let ebb = self.new_block();
        let merge = self.new_block();
        self.set_term(Terminator::BrIf {
            span,
            cond: c,
            then_bb: tbb,
            else_bb: ebb,
        });
        self.set_current(tbb);
        let (t, _) = self.lower_expr(&then.node, then.span)?;
        self.deny_tuple(t, "as a ternary branch", then.span)?;
        let out_ty = self.func.locals[t as usize].clone();
        let dst = self.local(out_ty);
        self.emit_copy(dst, t, span);
        if !self.terminated {
            self.set_term(Terminator::Br(merge));
        }
        self.set_current(ebb);
        let (el, _) = self.lower_expr(&otherwise.node, otherwise.span)?;
        self.deny_tuple(el, "as a ternary branch", otherwise.span)?;
        self.emit_copy(dst, el, span);
        if !self.terminated {
            self.set_term(Terminator::Br(merge));
        }
        self.set_current(merge);
        Ok((dst, Simple::Other))
    }

    pub(super) fn lower_expr_range(
        &mut self,
        lo: &'ast Box<A::Spanned<A::Expr>>,
        hi: &'ast Box<A::Spanned<A::Expr>>,
        inclusive: &bool,
        span: Span,
    ) -> Result<(Local, Simple), Diagnostic> {
        let (a, _) = self.lower_expr(&lo.node, lo.span)?;
        self.deny_tuple(a, "as a range bound", lo.span)?;
        let (b, _) = self.lower_expr(&hi.node, hi.span)?;
        self.deny_tuple(b, "as a range bound", hi.span)?;
        let ta = self.func.locals[a as usize].clone();
        let tb = self.func.locals[b as usize].clone();
        let ai = match ta {
            LirType::I64 => a,
            LirType::Any => self.unbox_to_int(a, lo.span),
            _ => {
                return self.fail(self.err(Code::E108, "range bounds must be ints", lo.span));
            }
        };
        let bi = match tb {
            LirType::I64 => b,
            LirType::Any => self.unbox_to_int(b, hi.span),
            _ => {
                return self.fail(self.err(Code::E108, "range bounds must be ints", hi.span));
            }
        };
        let incl = self.local(LirType::Bool);
        self.emit(Instr::Const {
            span,
            dst: incl,
            lit: Lit::Bool(*inclusive),
        });
        let step = self.const_int(1, span);
        let marker = self.local(LirType::Range);
        self.ranges.insert(marker, (ai, bi, incl, step));
        Ok((marker, Simple::Other))
    }

    pub(super) fn lower_expr_call(
        &mut self,
        callee: &'ast Box<A::Spanned<A::Expr>>,
        type_args: &'ast [A::Type],
        args: &'ast [A::CallArg],
        trailing: &'ast Option<A::Block>,
        span: Span,
    ) -> Result<(Local, Simple), Diagnostic> {
        if let Some(block) = trailing {
            if let Some((params, param, elem, mut all)) = self.collect_target(callee, args, span)? {
                let (arr, slots) = self.lower_collect_block(block, elem, &param, &params, span)?;
                for (name, local) in slots {
                    self.push_block_arg(&mut all, name, local, span);
                }
                self.push_block_arg(&mut all, param, arr, span);
                return self.lower_call(CalleeRef::Expr(callee), type_args, &all, span);
            }
            let (res, simple) = self.lower_call(CalleeRef::Expr(callee), type_args, &args, span)?;
            self.check_child_receiver(res, span)?;
            let saved = self.child_sink.replace(res);
            let lowered = self.lower_block(block);
            self.child_sink = saved;
            lowered?;
            return Ok((res, simple));
        }
        self.lower_call(CalleeRef::Expr(callee), type_args, &args, span)
    }

    fn push_block_arg(
        &mut self,
        all: &mut Vec<ReadyArg>,
        name: String,
        local: Local,
        span: Span,
    ) {
        let tmp = format!("$block{}", self.synth_seq);
        self.synth_seq += 1;
        let ty = self
            .func
            .locals
            .get(local as usize)
            .cloned()
            .unwrap_or(LirType::Any);
        self.def(tmp.clone(), local, Simple::Other, ty);
        all.push(ReadyArg {
            name: Some(name.into()),
            local,
            simple: Simple::Other,
            span,
            ident_name: Some(tmp.clone().into()),
        });
    }

    fn call_throws(
        &mut self,
        callee: &'ast A::Spanned<A::Expr>,
        span: Span,
    ) -> Result<bool, Diagnostic> {
        let _ = span;
        match &callee.node {
            A::Expr::Ident(n) => {
                if let Some((l, _, _)) = self.lookup(n) {
                    let ty = self
                        .func
                        .locals
                        .get(l as usize)
                        .cloned()
                        .unwrap_or(LirType::Any);
                    if matches!(ty, LirType::Closure) {
                        return Ok(self.closure_throws.get(&l).copied().unwrap_or(true));
                    }
                    return Ok(false);
                }
                let q = if self.module.class_index.contains_key(&**n) {
                    format!("{n}.init")
                } else {
                    n.to_string()
                };
                Ok(self
                    .module
                    .fn_index
                    .get(q.as_str())
                    .map(|id| self.module.functions[*id].throws)
                    .unwrap_or(false))
            }
            A::Expr::Member { base, field } => {
                if matches!(base.node, A::Expr::Super) {
                    return Ok(true);
                }
                if let A::Expr::Ident(root) = &base.node {
                    let q = format!("{root}.{field}");
                    if let Some(id) = self.module.fn_index.get(q.as_str()) {
                        return Ok(self.module.functions[*id].throws);
                    }
                }
                if let Some(class) = self.receiver_class(base) {
                    if let Some(q) = self.class_method_q(&class, field) {
                        if let Some(id) = self.module.fn_index.get(q.as_str()) {
                            return Ok(self.module.functions[*id].throws);
                        }
                    }
                }
                if let Some(ty) = self.base_type(base) {
                    if let Some(eid) = self.find_extension(&ty, field) {
                        return Ok(self.module.functions[eid].throws);
                    }
                }
                Ok(self.method_may_throw(base, field))
            }
            A::Expr::New { target, .. } => Ok(self.new_throws(target)),
            A::Expr::Closure { throws, .. } => Ok(*throws),
            _ => Ok(false),
        }
    }

    fn new_throws(&self, target: &str) -> bool {
        self.module
            .fn_index
            .get(format!("{target}.init").as_str())
            .map(|id| self.module.functions[*id].throws)
            .unwrap_or(false)
    }

    fn method_may_throw(&mut self, base: &'ast A::Spanned<A::Expr>, field: &str) -> bool {
        if let Some(class) = self.receiver_class(base) {
            if let Some(q) = self.class_method_q(&class, field) {
                if let Some(id) = self.module.fn_index.get(q.as_str()) {
                    return self.module.functions[*id].throws;
                }
            }
            let short = class.rsplit('.').next().unwrap_or(&class);
            if let Some(ii) = self
                .module
                .interface_index
                .get(class.as_str())
                .or_else(|| self.module.interface_index.get(short))
                .copied()
            {
                let desc = &self.module.interfaces[ii];
                if let Some(mi) = desc.method_index.get(field) {
                    return desc.methods[*mi].throws;
                }
                return true;
            }
        }
        false
    }

    fn receiver_class(&mut self, base: &'ast A::Spanned<A::Expr>) -> Option<String> {
        let local = match &base.node {
            A::Expr::Ident(n) => match self.lookup(n) {
                Some((l, _, _)) => l,
                None => return None,
            },
            A::Expr::This => self.self_local?,
            _ => return None,
        };
        match self.func.locals.get(local as usize).cloned() {
            Some(LirType::Obj(name)) => Some(name.to_string()),
            _ => None,
        }
    }

    pub(super) fn class_method_q(&self, class: &str, field: &str) -> Option<String> {
        let full = format!("{class}.{field}");
        if self.module.fn_index.contains_key(full.as_str()) {
            return Some(full);
        }
        let short = short_name(class);
        let q = format!("{short}.{field}");
        self.module.fn_index.contains_key(q.as_str()).then_some(q)
    }

    pub(super) fn base_type(&self, base: &'ast A::Spanned<A::Expr>) -> Option<LirType> {
        match &base.node {
            A::Expr::Ident(n) => self
                .lookup(n)
                .and_then(|(l, _, _)| self.func.locals.get(l as usize).cloned()),
            A::Expr::This => self
                .self_local
                .and_then(|l| self.func.locals.get(l as usize).cloned()),
            A::Expr::Interp(_) => Some(LirType::Str),
            A::Expr::Int(_) => Some(LirType::I64),
            A::Expr::UInt(_) => Some(LirType::U64),
            A::Expr::Bool(_) => Some(LirType::Bool),
            A::Expr::Float(_) => Some(LirType::F64(FloatKind::Strict)),
            A::Expr::Array(_) | A::Expr::Bytes(_) => Some(LirType::Array(Arc::new(LirType::Any))),
            _ => None,
        }
    }

    fn collect_target(
        &mut self,
        callee: &'ast A::Spanned<A::Expr>,
        args: &'ast [A::CallArg],
        span: Span,
    ) -> Result<Option<(BTreeMap<String, LirType>, String, LirType, Vec<ReadyArg>)>, Diagnostic>
    {
        let q = match &callee.node {
            A::Expr::Ident(n) => match self.module.fn_index.get(&**n) {
                Some(id) => self.module.functions[*id].name.to_string(),
                None => return Ok(None),
            },
            A::Expr::Member { base, field } => {
                let direct = if let A::Expr::Ident(root) = &base.node {
                    let q = format!("{root}.{field}");
                    self.module.fn_index.contains_key(q.as_str()).then_some(q)
                } else {
                    None
                };
                match direct {
                    Some(q) => q,
                    None => match self.receiver_class(base) {
                        Some(class) => match self.class_method_q(&class, field) {
                            Some(q) => q,
                            None => return Ok(None),
                        },
                        None => return Ok(None),
                    },
                }
            }
            _ => return Ok(None),
        };
        let Some(ptys) = self.param_tys.get(&q) else {
            return Ok(None);
        };
        let mut arrays: BTreeMap<String, LirType> = BTreeMap::new();
        for (name, ty) in ptys {
            if let LirType::Array(inner) = self.resolve_here(ty) {
                arrays.insert(name.clone(), (*inner).clone());
            }
        }
        let Some((pname, _)) = ptys.last() else {
            return Ok(None);
        };
        let Some(final_elem) = arrays.get(pname).cloned() else {
            return Ok(None);
        };
        if self.generic_fns.contains_key(&q) {
            return self.fail(self.err(
                Code::E108,
                "collection blocks do not support generic array parameters yet",
                span,
            ));
        }
        if args
            .iter()
            .any(|a| a.name.as_deref() == Some(pname.as_str()))
        {
            return self.fail(self.err(
                Code::E108,
                format!("`{pname}` is already provided; remove it or the trailing block"),
                span,
            ));
        }
        let mut head = Vec::with_capacity(args.len());
        let mut positional = 0usize;
        for a in args {
            let declared = match &a.name {
                Some(n) => ptys.iter().find(|(pn, _)| *pn == **n).map(|(_, t)| t),
                None => {
                    let d = ptys.get(positional).map(|(_, t)| t);
                    positional += 1;
                    d
                }
            };
            let (v, simple) = self.lower_call_arg(declared, a)?;
            let ty = self
                .func
                .locals
                .get(v as usize)
                .cloned()
                .unwrap_or(LirType::Any);
            let tmp = format!("$head{}", self.synth_seq);
            self.synth_seq += 1;
            self.def(tmp.clone(), v, simple, ty);
            head.push(ReadyArg {
                name: a.name.clone(),
                local: v,
                simple,
                span: a.value.span,
                ident_name: Some(tmp.clone().into()),
            });
        }
        Ok(Some((arrays, pname.clone(), final_elem, head)))
    }

    pub(super) fn lower_expr_index(
        &mut self,
        base: &'ast Box<A::Spanned<A::Expr>>,
        index: &'ast Box<A::Spanned<A::Expr>>,
        span: Span,
    ) -> Result<(Local, Simple), Diagnostic> {
        let (arr, _) = self.lower_expr(&base.node, base.span)?;
        self.deny_tuple(arr, "as an index base", base.span)?;
        let (ix, _) = self.lower_expr(&index.node, index.span)?;
        if self.ranges.get(&ix).is_none() {
            self.deny_tuple(ix, "as an index", index.span)?;
        }
        let base_ty = self
            .func
            .locals
            .get(arr as usize)
            .cloned()
            .unwrap_or(LirType::Any);
        if matches!(base_ty, LirType::Obj(_)) && self.ranges.get(&ix).is_none() {
            return self.lower_op_hook(
                arr,
                "op_index",
                "[]",
                &[&**index],
                &[ix],
                span,
            );
        }
        if let Some((rlo, rhi, rincl, _)) = self.ranges.get(&ix).cloned() {
            let base_ty = self
                .func
                .locals
                .get(arr as usize)
                .cloned()
                .unwrap_or(LirType::Any);
            match base_ty {
                LirType::Array(inner) => {
                    let elem = (*inner).clone();
                    let es = elem_size(&elem);
                    let retain = matches!(
                        elem,
                        LirType::Str
                            | LirType::Obj(_)
                            | LirType::Array(_)
                            | LirType::Enum(_)
                            | LirType::Any
                    ) as i64;
                    let dst = self.local(LirType::Array(Arc::new(elem)));
                    let incl_flag = self.local(LirType::I64);
                    let t_bb = self.new_block();
                    let f_bb = self.new_block();
                    let m_bb = self.new_block();
                    self.set_term(Terminator::BrIf {
                        span,
                        cond: rincl,
                        then_bb: t_bb,
                        else_bb: f_bb,
                    });
                    self.set_current(t_bb);
                    self.emit(Instr::Const {
                        span,
                        dst: incl_flag,
                        lit: Lit::Int(1),
                    });
                    self.set_term(Terminator::Br(m_bb));
                    self.set_current(f_bb);
                    self.emit(Instr::Const {
                        span,
                        dst: incl_flag,
                        lit: Lit::Int(0),
                    });
                    self.set_term(Terminator::Br(m_bb));
                    self.set_current(m_bb);
                    let es_arg = self.const_int(es as i64, span);
                    let retain_arg = self.const_int(retain, span);
                    self.emit(Instr::Call(Box::new(CallData {
                        span,
                        dsts: vec![dst],
                        err: None,
                        target: CallTarget::Builtin("__rnx_array_slice".into()),
                        args: vec![arr, rlo, rhi, incl_flag, es_arg, retain_arg],
                    })));
                    return Ok((dst, Simple::Other));
                }
                LirType::Str => {
                    let end = self.local(LirType::I64);
                    let one = self.const_int(1, span);
                    let end_plus = self.local(LirType::I64);
                    self.emit(Instr::Arith {
                        span,
                        op: ArithOp::Add,
                        kind: NumKind::Int,
                        dst: end_plus,
                        lhs: rhi,
                        rhs: one,
                    });
                    let t_bb = self.new_block();
                    let f_bb = self.new_block();
                    let m_bb = self.new_block();
                    self.set_term(Terminator::BrIf {
                        span,
                        cond: rincl,
                        then_bb: t_bb,
                        else_bb: f_bb,
                    });
                    self.set_current(t_bb);
                    self.emit_copy(end, end_plus, span);
                    self.set_term(Terminator::Br(m_bb));
                    self.set_current(f_bb);
                    self.emit_copy(end, rhi, span);
                    self.set_term(Terminator::Br(m_bb));
                    self.set_current(m_bb);
                    let dst = self.local(LirType::Str);
                    self.emit(Instr::Call(Box::new(CallData {
                        span,
                        dsts: vec![dst],
                        err: None,
                        target: CallTarget::Builtin("__rnx_string_slice".into()),
                        args: vec![arr, rlo, end],
                    })));
                    return Ok((dst, Simple::Other));
                }
                _ => {
                    return self.fail(self.err(
                        Code::E108,
                        "range index needs an Array or String target",
                        base.span,
                    ));
                }
            }
        }
        let es = self.elem_size_of(arr);
        let out_ty = match self.func.locals.get(arr as usize) {
            Some(LirType::Array(inner)) => (**inner).clone(),
            _ => LirType::Any,
        };
        let dst = self.local(out_ty);
        let ix = self.unbox_operand(ix, index.span);
        self.emit(Instr::ArrayGet {
            span,
            dst,
            arr,
            index: ix,
            elem_size: es,
            unchecked: false,
        });
        Ok((dst, Simple::Other))
    }

    pub(super) fn lower_expr_member(
        &mut self,
        base: &'ast Box<A::Spanned<A::Expr>>,
        field: &str,
        span: Span,
    ) -> Result<(Local, Simple), Diagnostic> {
        if let A::Expr::Ident(root) = &base.node {
            if let Some(enu) = self.enum_by_name(root) {
                let vi = *self.module.enums[enu]
                    .variant_index
                    .get(field)
                    .ok_or_else(|| {
                        self.err(
                            Code::E108,
                            format!("unknown variant `{root}.{field}`"),
                            span,
                        )
                    })?;
                let arity = self.module.enums[enu].variants[vi].payload.len();
                if arity != 0 {
                    return self.fail(self.err(
                        Code::E108,
                        format!("variant `{root}.{field}` takes {arity} payload args"),
                        span,
                    ));
                }
                let dst = self.local(LirType::Enum(enu));
                self.emit(Instr::EnumNew {
                    span,
                    dst,
                    enu,
                    variant: vi,
                    payload: Vec::new(),
                });
                return Ok((dst, Simple::Other));
            }
        }
        let (obj, _) = self.lower_expr(&base.node, base.span)?;
        self.lower_member_on(obj, base.span, field, span)
    }

    pub(super) fn lower_member_on(
        &mut self,
        obj: Local,
        base_span: Span,
        field: &str,
        span: Span,
    ) -> Result<(Local, Simple), Diagnostic> {
        if let Some(rec) = self.records.get(&obj).cloned() {
            let src = rec
                .iter()
                .find(|(n, _)| n == field)
                .map(|(_, l)| *l)
                .ok_or_else(|| self.err(Code::E108, format!("unknown field `{field}`"), span))?;
            let ty = self.func.locals[src as usize].clone();
            let dst = self.local(ty);
            self.emit_copy(dst, src, span);
            return Ok((dst, Simple::Other));
        }
        self.deny_tuple(obj, "in member access", base_span)?;
        let ty = self.func.locals[obj as usize].clone();
        if let Some(nskey) = super::ns_key_of_ty(&ty) {
            let mangled = format!("{nskey}.{field}");
            if let Some((lit, lt, s)) = self.mod_consts.get(&mangled).cloned() {
                let dst = self.local(lt);
                self.emit(Instr::Const { span, dst, lit });
                return Ok((dst, s));
            }
            return self.fail(self.err(
                Code::E108,
                format!("cannot read `{field}` from a module namespace as a value"),
                span,
            ));
        }
        if let LirType::Obj(name) = &ty {
            if let Some(ci) = self.module.class_index.get(&**name).copied() {
                if self.module.classes[ci].field_index.contains_key(field) {
                    let fi = self.check_field(ci, field, span)?;
                    let dst = self.local(self.module.classes[ci].fields[fi].ty.clone());
                    self.emit(Instr::GetField {
                        span,
                        dst,
                        obj,
                        field: fi,
                    });
                    let key = format!("{name}.{field}");
                    if let Some(targs) = self.field_targs.get(&key).cloned() {
                        self.local_targs.insert(dst, targs);
                    }
                    if let Some(pt) = self.field_opt.get(&key).cloned() {
                        self.precise.insert(dst, pt);
                    }
                    return Ok((dst, Simple::Other));
                }
            }
        }
        if matches!(ty, LirType::Array(_)) && (field == "length" || field == "len") {
            let dst = self.local(LirType::I64);
            self.emit(Instr::ArrayLen {
                span,
                dst,
                arr: obj,
            });
            return Ok((dst, Simple::Other));
        }
        if matches!(ty, LirType::Str) && (field == "length" || field == "len") {
            let dst = self.local(LirType::I64);
            self.emit(Instr::Call(Box::new(CallData {
                span,
                dsts: vec![dst],
                err: None,
                target: CallTarget::Builtin("__rnx_string_len".into()),
                args: vec![obj],
            })));
            return Ok((dst, Simple::Int));
        }
        let dst = self.local(LirType::Any);
        self.emit(Instr::GetFieldByName {
            span,
            dst,
            obj,
            field: field.clone().into(),
        });
        Ok((dst, Simple::Other))
    }

    pub(super) fn lower_expr_cast(
        &mut self,
        expr: &'ast Box<A::Spanned<A::Expr>>,
        ty: &'ast A::Type,
        span: Span,
    ) -> Result<(Local, Simple), Diagnostic> {
        let (v, _) = self.lower_expr(&expr.node, expr.span)?;
        self.deny_tuple(v, "in a cast", expr.span)?;
        let target = resolve_ty(self.module, ty);
        let owned = |t: &LirType| {
            matches!(
                t,
                LirType::Obj(_) | LirType::Str | LirType::Array(_) | LirType::Enum(_)
            )
        };
        let st = self
            .func
            .locals
            .get(v as usize)
            .cloned()
            .unwrap_or(LirType::Any);
        if owned(&st) && !(owned(&target) || matches!(target, LirType::Any)) {
            return self.fail(self.err(
                Code::E108,
                "`as` cannot cast an object to a plain value type",
                span,
            ));
        }
        let scalar_name = |t: &LirType| match t {
            LirType::I64 => Some("Int"),
            LirType::U64 => Some("UInt"),
            LirType::I8 => Some("Byte"),
            LirType::F64(_) => Some("Float"),
            LirType::Bool => Some("Bool"),
            _ => None,
        };
        let same_scalar = matches!(
            (&st, &target),
            (
                LirType::I64 | LirType::U64 | LirType::I8,
                LirType::I64 | LirType::U64 | LirType::I8
            ) | (LirType::F64(_), LirType::F64(_))
                | (LirType::Bool, LirType::Bool)
        );
        if let (Some(from), Some(to)) = (scalar_name(&st), scalar_name(&target)) {
            if !same_scalar {
                return self.fail(self.err(
                    Code::E108,
                    format!(
                        "`as` does not convert `{from}` to `{to}`; it only moves a value. Use `Int(x)` or `Float(x)` for numeric conversion"
                    ),
                    span,
                ));
            }
        }
        let fresh = matches!(expr.node, A::Expr::Array(_) | A::Expr::Bytes(_));
        self.check_array_view(&st, &target, fresh, expr.span, "cast value")?;
        let dst = self.local(target.clone());
        self.emit_cast(dst, v, span);
        if let Some(width) = unsigned_width(ty) {
            if width < 64 {
                let mask = self.local(LirType::U64);
                self.emit(Instr::Const {
                    span,
                    dst: mask,
                    lit: Lit::UInt((1u64 << width) - 1),
                });
                let masked = self.local(LirType::U64);
                self.emit(Instr::Arith {
                    span,
                    op: ArithOp::BitAnd,
                    kind: NumKind::UInt,
                    dst: masked,
                    lhs: dst,
                    rhs: mask,
                });
                return Ok((masked, Simple::UInt));
            }
        }
        Ok((dst, simple_of(&target)))
    }

    pub(super) fn lower_expr_is(
        &mut self,
        base: &'ast Box<A::Spanned<A::Expr>>,
        target: &'ast A::Type,
        span: Span,
    ) -> Result<(Local, Simple), Diagnostic> {
        let (v, _) = self.lower_expr(&base.node, base.span)?;
        if self.ranges.contains_key(&v) {
            let tt = resolve_ty(self.module, target);
            let dst = self.local(LirType::Bool);
            self.emit_const_bool(dst, tt == LirType::Range, span);
            return Ok((dst, Simple::Other));
        }
        self.deny_tuple(v, "in `is` check", base.span)?;
        let vt = self.func.locals[v as usize].clone();
        let tt = resolve_ty(self.module, target);
        let dst = self.local(LirType::Bool);
        match crate::instr::resolve_is(self.module, &vt, &tt) {
            Ok(crate::instr::IsDecision::Const(b)) => self.emit_const_bool(dst, b, span),
            Ok(crate::instr::IsDecision::Tag(pt)) => self.emit_tag_check(dst, v, pt, span),
            Ok(crate::instr::IsDecision::Class(ci)) => self.emit_class_check(dst, v, ci, span),
            Ok(crate::instr::IsDecision::Iface(ii)) => self.emit_iface_check(dst, v, ii, span),
            Ok(crate::instr::IsDecision::EnumVar { variant, .. }) => {
                let tag = self.local(LirType::I64);
                self.emit(Instr::EnumTag {
                    span,
                    dst: tag,
                    scrut: v,
                });
                let want = self.const_int(variant as i64, span);
                self.emit(Instr::Cmp {
                    span,
                    op: CmpOp::Eq,
                    kind: NumKind::Int,
                    dst,
                    lhs: tag,
                    rhs: want,
                });
            }
            Err(msg) => {
                return self.fail(self.err(Code::E108, msg, base.span));
            }
        }
        Ok((dst, Simple::Other))
    }

    pub(super) fn lower_expr_closure(
        &mut self,
        decay: &bool,
        is_async: &bool,
        params: &'ast Vec<A::Param>,
        ret: &'ast Option<Box<A::Type>>,
        throws: &bool,
        body: &'ast A::FnBody,
        span: Span,
    ) -> Result<(Local, Simple), Diagnostic> {
        if *is_async {
            return self.fail(self.err(
                Code::E108,
                "async closure reached lowering unexpanded",
                span,
            ));
        }
        self.lower_closure(*decay, params, ret.as_ref().map(|t| &**t), *throws, body, span)
    }

    pub(super) fn str_const(&mut self, s: &str, span: Span) -> Local {
        let dst = self.local(LirType::Str);
        self.emit(Instr::Const {
            span,
            dst,
            lit: Lit::Str(std::sync::Arc::from(s.to_string())),
        });
        dst
    }

    pub(super) fn str_concat(&mut self, lhs: Local, rhs: Local, span: Span) -> Local {
        let dst = self.local(LirType::Str);
        self.emit(Instr::Concat {
            span,
            dst,
            lhs,
            rhs,
        });
        dst
    }

    pub(super) fn record_to_str(&mut self, marker: Local, span: Span) -> Local {
        let fields = self.records.get(&marker).cloned().unwrap_or_default();
        let mut out = self.str_const("{ ", span);
        for (i, (name, fl)) in fields.iter().enumerate() {
            if i > 0 {
                let sep = self.str_const(", ", span);
                out = self.str_concat(out, sep, span);
            }
            let label = self.str_const(&format!("{name}: "), span);
            out = self.str_concat(out, label, span);
            let vs = self.record_field_str(*fl, span);
            out = self.str_concat(out, vs, span);
        }
        let close = self.str_const(" }", span);
        out = self.str_concat(out, close, span);
        out
    }

    pub(super) fn record_field_str(&mut self, fl: Local, span: Span) -> Local {
        let ty = self.func.locals[fl as usize].clone();
        match ty {
            LirType::Str => {
                let open = self.str_const("\"", span);
                let inner = self.str_concat(open, fl, span);
                let shut = self.str_const("\"", span);
                self.str_concat(inner, shut, span)
            }
            LirType::Bool | LirType::I64 | LirType::F64(_) => {
                let dst = self.local(LirType::Str);
                self.emit_to_str(dst, fl, span);
                dst
            }
            LirType::Closure => self.str_const("<fn>", span),
            LirType::Null => self.str_const("null", span),
            LirType::Tuple(_) => self.record_to_str(fl, span),
            _ => {
                let av = self.coerce_to_slot(fl, &LirType::Any, span);
                let dst = self.local(LirType::Str);
                self.emit(Instr::ToStr { span, dst, src: av });
                dst
            }
        }
    }

    pub(super) fn emit_to_str(&mut self, dst: Local, src: Local, span: Span) {
        let sty = self.func.locals[src as usize].clone();
        if sty == LirType::Str {
            self.emit_copy(dst, src, span);
            return;
        }
        if sty == LirType::Error {
            self.emit(Instr::Call(Box::new(CallData {
                span,
                dsts: vec![dst],
                err: None,
                target: CallTarget::Builtin("__rnx_error_str".into()),
                args: vec![src],
            })));
            return;
        }
        if sty != LirType::Bool {
            self.emit(Instr::ToStr { span, dst, src });
            return;
        }
        let t_bb = self.new_block();
        let f_bb = self.new_block();
        let merge = self.new_block();
        self.set_term(Terminator::BrIf {
            span,
            cond: src,
            then_bb: t_bb,
            else_bb: f_bb,
        });
        self.set_current(t_bb);
        let t = self.local(LirType::Str);
        self.emit(Instr::Const {
            span,
            dst: t,
            lit: Lit::Str(std::sync::Arc::from("true".to_string())),
        });
        self.emit_copy(dst, t, span);
        self.set_term(Terminator::Br(merge));
        self.set_current(f_bb);
        let f = self.local(LirType::Str);
        self.emit(Instr::Const {
            span,
            dst: f,
            lit: Lit::Str(std::sync::Arc::from("false".to_string())),
        });
        self.emit_copy(dst, f, span);
        self.set_term(Terminator::Br(merge));
        self.set_current(merge);
    }

    pub(super) fn lower_op_hook(
        &mut self,
        obj: Local,
        op_name: &str,
        op_sym: &str,
        arg_exprs: &[&'ast A::Spanned<A::Expr>],
        arg_locals: &[Local],
        span: Span,
    ) -> Result<(Local, Simple), Diagnostic> {
        let ty = self.func.locals[obj as usize].clone();
        let cname = match &ty {
            LirType::Obj(n) => n.clone(),
            other => {
                let disp = match other {
                    LirType::I64 => "Int",
                    LirType::F64(_) => "Float",
                    LirType::Bool => "Bool",
                    LirType::Str => "String",
                    LirType::Array(_) => "Array",
                    LirType::Range => "Range",
                    _ => "value",
                };
                return self.fail(self.err(
                    Code::E108,
                    format!("operator `{op_sym}` is not defined for type `{disp}`"),
                    span,
                ));
            }
        };
        let short = short_name(&cname).to_string();
        let check_arity = |this: &Self, mid: usize| -> Result<(), Diagnostic> {
            let want = arg_locals.len() + 1;
            if this.module.functions[mid].sig_params.len() != want {
                return Err(this.err(
                    Code::E108,
                    format!("operator `{op_sym}` needs {want} parameters"),
                    span,
                ));
            }
            let mname = this.module.functions[mid].name.clone();
            if this
                .param_info
                .get(&*mname)
                .map(|p| p.iter().any(|(_, d)| d.is_some()))
                .unwrap_or(false)
            {
                return Err(this.err(
                    Code::E108,
                    format!("operator `{op_sym}` cannot have default parameters"),
                    span,
                ));
            }
            Ok(())
        };
        if let Some(ci) = self.module.class_index.get(&*cname).copied() {
            if self.module.classes[ci].methods.contains_key(op_name) {
                let mid = self.check_method(ci, op_name, span)?;
                check_arity(self, mid)?;
                let mut full = vec![obj];
                full.extend(arg_locals.iter().copied());
                let slf0 = full.first().copied();
                return self.call_fn_ex(mid, &[], full, &BTreeMap::new(), span, slf0);
            }
        }
        if let Some(eid) = self.find_extension(&ty, op_name) {
            check_arity(self, eid)?;
            return self.lower_ext_call(eid, obj, &arg_exprs, arg_locals, &[], span);
        }
        self.fail(self.err(
            Code::E108,
            format!("operator `{op_sym}` is not defined for type `{short}`"),
            span,
        ))
    }

    pub(super) fn compound_kind(
        &mut self,
        lt: &LirType,
        rt: &LirType,
        span: Span,
    ) -> Result<NumKind, Diagnostic> {
        let unsigned = |t: &LirType| *t == LirType::U64;
        let other_num = |t: &LirType| {
            matches!(t, LirType::I64 | LirType::I8 | LirType::F64(_) | LirType::F32(_))
        };
        if (unsigned(lt) && other_num(rt)) || (unsigned(rt) && other_num(lt)) {
            return self.fail(self.err(
                Code::E306,
                "implicit signed/unsigned or Float/UInt mix in compound assignment",
                span,
            ));
        }
        if unsigned(lt) || unsigned(rt) {
            return Ok(NumKind::UInt);
        }
        let lk = match lt {
            LirType::F64(k) | LirType::F32(k) => Some(*k),
            _ => None,
        };
        let rk = match rt {
            LirType::F64(k) | LirType::F32(k) => Some(*k),
            _ => None,
        };
        match (lk, rk) {
            (Some(FloatKind::Fast), Some(FloatKind::Strict))
            | (Some(FloatKind::Strict), Some(FloatKind::Fast)) => self.fail(self.err(
                Code::E305,
                "implicit Float/FastFloat mix; use `.asFast()`/`.asStrict()`",
                span,
            )),
            (Some(k), _) | (_, Some(k)) => Ok(NumKind::Float(k)),
            _ => Ok(NumKind::Int),
        }
    }

    pub(super) fn incdec_step(
        &mut self,
        cur: Local,
        want: &LirType,
        delta: i64,
        span: Span,
    ) -> Result<(Local, Simple), Diagnostic> {
        let cty = self
            .func
            .locals
            .get(cur as usize)
            .cloned()
            .unwrap_or(LirType::Any);
        let eff = match want {
            LirType::F64(_) | LirType::F32(_) | LirType::I64 | LirType::U64 | LirType::I8 | LirType::Pointer(_) => {
                want.clone()
            }
            _ => cty.clone(),
        };
        let arith = if delta >= 0 {
            ArithOp::Add
        } else {
            ArithOp::Sub
        };
        match &eff {
            LirType::Pointer(inner) => {
                if self.unsafe_depth == 0 {
                    return self.fail(self.err(
                        Code::E202,
                        "pointer arithmetic needs `unsafe`",
                        span,
                    ));
                }
                let curi = self.unbox_operand(cur, span);
                let one = self.const_int(1, span);
                let dst = self.local(LirType::Pointer(inner.clone()));
                self.emit(Instr::Arith {
                    span,
                    op: arith,
                    kind: NumKind::Int,
                    dst,
                    lhs: curi,
                    rhs: one,
                });
                Ok((dst, Simple::Other))
            }
            LirType::F64(k) | LirType::F32(k) => {
                let k = *k;
                let fty = eff.clone();
                let curf = self.local(fty.clone());
                if cty == LirType::Any {
                    self.emit_any_unbox(curf, cur, span);
                } else {
                    self.emit_copy(curf, cur, span);
                }
                let one = self.local(fty.clone());
                self.emit(Instr::Const {
                    span,
                    dst: one,
                    lit: Lit::Float(1.0, k),
                });
                let dst = self.local(fty.clone());
                self.emit(Instr::Arith {
                    span,
                    op: arith,
                    kind: NumKind::Float(k),
                    dst,
                    lhs: curf,
                    rhs: one,
                });
                Ok((dst, simple_of(&fty)))
            }
            LirType::I64 | LirType::I8 | LirType::Any => {
                let curi = self.unbox_operand(cur, span);
                let one = self.const_int(1, span);
                let dst = self.local(LirType::I64);
                self.emit(Instr::Arith {
                    span,
                    op: arith,
                    kind: NumKind::Int,
                    dst,
                    lhs: curi,
                    rhs: one,
                });
                Ok((dst, Simple::Int))
            }
            LirType::U64 => {
                let curu = self.unbox_operand(cur, span);
                let one = self.local(LirType::U64);
                self.emit(Instr::Const {
                    span,
                    dst: one,
                    lit: Lit::UInt(1),
                });
                let dst = self.local(LirType::U64);
                self.emit(Instr::Arith {
                    span,
                    op: arith,
                    kind: NumKind::UInt,
                    dst,
                    lhs: curu,
                    rhs: one,
                });
                Ok((dst, Simple::UInt))
            }
            _ => self.fail(self.err(
                Code::E108,
                "increment/decrement needs an `Int`, `UInt`, `Float`, or `Pointer` operand",
                span,
            )),
        }
    }

    pub(super) fn lower_incdec(
        &mut self,
        target: &'ast A::Expr,
        tsp: Span,
        delta: i64,
        yield_old: bool,
        span: Span,
    ) -> Result<(Local, Simple), Diagnostic> {
        match target {
            A::Expr::Ident(n) => {
                let (dst, _, _) = self
                    .lookup(n)
                    .ok_or_else(|| self.err(Code::E108, format!("unknown `{n}`"), tsp))?;
                let dt = self
                    .func
                    .locals
                    .get(dst as usize)
                    .cloned()
                    .unwrap_or(LirType::Any);
                let (newv, s) = self.incdec_step(dst, &dt, delta, span)?;
                let out = if yield_old {
                    let old = self.local(dt.clone());
                    self.emit_copy(old, dst, span);
                    let nv = self.coerce_to_slot(newv, &dt, span);
                    self.emit_copy(dst, nv, span);
                    old
                } else {
                    let nv = self.coerce_to_slot(newv, &dt, span);
                    self.emit_copy(dst, nv, span);
                    dst
                };
                Ok((out, s))
            }
            A::Expr::Member { base, field } => {
                let (obj, _) = self.lower_expr(&base.node, base.span)?;
                let oty = self
                    .func
                    .locals
                    .get(obj as usize)
                    .cloned()
                    .unwrap_or(LirType::Any);
                let fty = match &oty {
                    LirType::Obj(name) => {
                        let ci = self.module.class_index.get(&**name).copied();
                        ci.and_then(|c| {
                            let fi = self.module.classes[c].field_index.get(&**field).copied();
                            fi.map(|f| self.module.classes[c].fields[f].ty.clone())
                        })
                    }
                    _ => None,
                };
                let want = fty.clone().unwrap_or(LirType::Any);
                let cur = self.local(LirType::Any);
                self.emit(Instr::GetFieldByName {
                    span,
                    dst: cur,
                    obj,
                    field: field.clone().into(),
                });
                let (newv, s) = self.incdec_step(cur, &want, delta, span)?;
                self.emit(Instr::SetFieldByName {
                    span,
                    obj,
                    field: field.clone().into(),
                    value: newv,
                });
                if yield_old {
                    Ok((cur, s))
                } else {
                    Ok((newv, s))
                }
            }
            A::Expr::Index { base, index } => {
                let (arr, _) = self.lower_expr(&base.node, base.span)?;
                let (ix, _) = self.lower_expr(&index.node, index.span)?;
                let arr_ty = self
                    .func
                    .locals
                    .get(arr as usize)
                    .cloned()
                    .unwrap_or(LirType::Any);
                if matches!(arr_ty, LirType::Obj(_)) {
                    return self.fail(self.err(
                        Code::E108,
                        "increment/decrement on an overloaded `[]` target is not supported",
                        span,
                    ));
                }
                let es = self.elem_size_of(arr);
                let slot = match self.func.locals.get(arr as usize) {
                    Some(LirType::Array(inner)) => (**inner).clone(),
                    _ => LirType::Any,
                };
                let ix = self.unbox_operand(ix, index.span);
                let cur = self.local(slot.clone());
                self.emit(Instr::ArrayGet {
                    span,
                    dst: cur,
                    arr,
                    index: ix,
                    elem_size: es,
                    unchecked: false,
                });
                let (newv, s) = self.incdec_step(cur, &slot, delta, span)?;
                let nv = self.coerce_to_slot(newv, &slot, span);
                self.emit(Instr::ArraySet {
                    span,
                    arr,
                    index: ix,
                    value: nv,
                    elem_size: es,
                    unchecked: false,
                });
                if yield_old {
                    Ok((cur, s))
                } else {
                    Ok((newv, s))
                }
            }
            A::Expr::Unary { op, rhs } if matches!(op, A::UnOp::Deref) => {
                if self.unsafe_depth == 0 {
                    return self.fail(self.err(
                        Code::E202,
                        "pointer dereference requires unsafe block",
                        span,
                    ));
                }
                let (p, _) = self.lower_expr(&rhs.node, rhs.span)?;
                let pty = self
                    .func
                    .locals
                    .get(p as usize)
                    .cloned()
                    .unwrap_or(LirType::Any);
                let scalar = self.pointer_scalar(&pty, tsp)?;
                let cur = self.local(scalar.clone());
                self.emit(Instr::PtrLoad {
                    span,
                    dst: cur,
                    ptr: p,
                    volatile: false,
                });
                let (newv, s) = self.incdec_step(cur, &scalar, delta, span)?;
                let nv = self.coerce_to_slot(newv, &scalar, span);
                self.emit(Instr::PtrStore {
                    span,
                    ptr: p,
                    val: nv,
                    volatile: false,
                });
                if yield_old {
                    Ok((cur, s))
                } else {
                    Ok((newv, s))
                }
            }
            _ => self.fail(self.err(
                Code::E108,
                "invalid target for increment/decrement operator",
                tsp,
            )),
        }
    }

    pub(super) fn coerce_literal_uint(
        &mut self,
        v: Local,
        e: &'ast A::Spanned<A::Expr>,
        span: Span,
    ) -> Result<Local, Diagnostic> {
        if self.func.locals.get(v as usize) == Some(&LirType::U64) {
            return Ok(v);
        }
        let lit = match &e.node {
            A::Expr::Int(n) => {
                if *n < 0 {
                    return self.fail(self.err(
                        Code::E306,
                        "integer literal out of range for `UInt`",
                        span,
                    ));
                }
                *n as u64
            }
            A::Expr::UInt(n) => *n,
            _ => return Ok(v),
        };
        let dst = self.local(LirType::U64);
        self.emit(Instr::Const {
            span,
            dst,
            lit: Lit::UInt(lit),
        });
        Ok(dst)
    }

    pub(super) fn lower_binary(
        &mut self,
        op: A::BinOp,
        lhs: &'ast A::Spanned<A::Expr>,
        rhs: &'ast A::Spanned<A::Expr>,
        span: Span,
    ) -> Result<(Local, Simple), Diagnostic> {
        if op == A::BinOp::And || op == A::BinOp::Or {
            return self.lower_binary_logic(op, lhs, rhs, span);
        }
        if matches!(
            op,
            A::BinOp::BitAnd
                | A::BinOp::BitOr
                | A::BinOp::BitXor
                | A::BinOp::Shl
                | A::BinOp::Shr
                | A::BinOp::Zshr
        ) {
            return self.lower_binary_bitwise(op, lhs, rhs, span);
        }
        let (mut l, mut ls) = self.lower_expr(&lhs.node, Self::eff_span(lhs.span, span))?;
        let (mut r, mut rs) = self.lower_expr(&rhs.node, Self::eff_span(rhs.span, span))?;
        let (l_was_uint, r_was_uint) = (ls == Simple::UInt, rs == Simple::UInt);
        if r_was_uint {
            let before = l;
            l = self.coerce_literal_uint(l, lhs, span)?;
            if l != before && self.func.locals.get(l as usize) == Some(&LirType::U64) {
                ls = Simple::UInt;
            }
        }
        if l_was_uint {
            let before = r;
            r = self.coerce_literal_uint(r, rhs, span)?;
            if r != before && self.func.locals.get(r as usize) == Some(&LirType::U64) {
                rs = Simple::UInt;
            }
        }
        self.deny_tuple(l, "in a binary operation", span)?;
        self.deny_tuple(r, "in a binary operation", span)?;
        let mut lty = self.func.locals[l as usize].clone();
        let mut rty = self.func.locals[r as usize].clone();
        let ls = match ls {
            Simple::Other => simple_of(&lty),
            _ => ls,
        };
        let rs = match rs {
            Simple::Other => simple_of(&rty),
            _ => rs,
        };
        if matches!(lty, LirType::Pointer(_)) || matches!(rty, LirType::Pointer(_)) {
            return self.lower_binary_pointer(op, l, r, &lty, &rty, span);
        }
        let is_cmp = !matches!(
            op,
            A::BinOp::Add | A::BinOp::Sub | A::BinOp::Mul | A::BinOp::Div | A::BinOp::Mod
        );
        let lkind = match ls {
            Simple::Strict | Simple::Strict32 => Some(FloatKind::Strict),
            Simple::Fast | Simple::Fast32 => Some(FloatKind::Fast),
            _ => None,
        };
        let rkind = match rs {
            Simple::Strict | Simple::Strict32 => Some(FloatKind::Strict),
            Simple::Fast | Simple::Fast32 => Some(FloatKind::Fast),
            _ => None,
        };
        if lkind.is_some() && rkind.is_some() && lkind != rkind {
            return self.fail(self.err(
                Code::E305,
                "implicit Float/FastFloat mix; use `.asFast()`/`.asStrict()`",
                span,
            ));
        }
        self.deny_tuple(l, "in a binary operation", span)?;
        self.deny_tuple(r, "in a binary operation", span)?;
        if matches!(lty, LirType::Vec4f | LirType::Vec4i)
            || matches!(rty, LirType::Vec4f | LirType::Vec4i)
        {
            return self.lower_binary_vec(op, l, r, &lty, &rty, span);
        }
        if !is_cmp
            && (lty == LirType::Str
                || rty == LirType::Str
                || lty == LirType::Error
                || rty == LirType::Error)
        {
            return self.lower_binary_string(op, l, r, &lty, &rty, span);
        }
        if matches!(lty, LirType::Obj(_)) {
            let op_name = match op {
                A::BinOp::Add => Some(("op_add", "+")),
                A::BinOp::Sub => Some(("op_sub", "-")),
                A::BinOp::Mul => Some(("op_mul", "*")),
                A::BinOp::Div => Some(("op_div", "/")),
                _ => None,
            };
            if let Some((name, sym)) = op_name {
                return self.lower_op_hook(l, name, sym, &[rhs], &[r], span);
            }
        }
        if matches!(
            (ls, rs),
            (Simple::UInt, Simple::Int) | (Simple::Int, Simple::UInt)
        ) {
            return self.fail(self.err(
                Code::E306,
                "implicit Int/UInt mix; convert explicitly with `UInt(x)` or `Int(x)`",
                span,
            ));
        }
        if matches!(
            (ls, rs),
            (Simple::UInt, Simple::Strict | Simple::Fast | Simple::Strict32 | Simple::Fast32)
                | (Simple::Strict | Simple::Fast | Simple::Strict32 | Simple::Fast32, Simple::UInt)
        ) {
            return self.fail(self.err(
                Code::E306,
                "implicit UInt/Float mix; convert explicitly with `Float(x)` or `UInt(x)`",
                span,
            ));
        }
        let kind = if ls == Simple::UInt || rs == Simple::UInt {
            NumKind::UInt
        } else if matches!(ls, Simple::Fast | Simple::Fast32)
            || matches!(rs, Simple::Fast | Simple::Fast32)
        {
            NumKind::Float(FloatKind::Fast)
        } else if matches!(ls, Simple::Strict | Simple::Strict32)
            || matches!(rs, Simple::Strict | Simple::Strict32)
        {
            NumKind::Float(FloatKind::Strict)
        } else {
            NumKind::Int
        };
        if is_cmp
            && (op == A::BinOp::Eq || op == A::BinOp::NotEq)
            && ((lty == LirType::Str && rty == LirType::Any)
                || (lty == LirType::Any && rty == LirType::Str))
        {
            return self.lower_binary_any_str(op, l, r, &lty, span);
        }
        if is_cmp
            && (op == A::BinOp::Eq || op == A::BinOp::NotEq)
            && lty == LirType::Any
            && rty == LirType::Any
        {
            return self.lower_binary_any_any(op, l, r, span);
        }
        let null_cmp = is_cmp
            && (op == A::BinOp::Eq || op == A::BinOp::NotEq)
            && (lty == LirType::Null || rty == LirType::Null);
        let l = if null_cmp {
            l
        } else {
            let u = self.unbox_operand(l, span);
            self.nub_use(u, span)
        };
        let r = if null_cmp {
            r
        } else {
            let u = self.unbox_operand(r, span);
            self.nub_use(u, span)
        };
        let (l, r, new_lty, new_rty) =
            self.promote_float_pair(l, r, &lty, &rty, lhs, rhs, span);
        lty = new_lty;
        rty = new_rty;
        if is_cmp {
            return self.lower_binary_compare(op, l, r, &lty, &rty, kind, span);
        }
        let out_ty = match kind {
            NumKind::Int => LirType::I64,
            NumKind::UInt => LirType::U64,
            NumKind::Float(k) => {
                if matches!(lty, LirType::F32(_)) || matches!(rty, LirType::F32(_)) {
                    LirType::F32(k)
                } else {
                    LirType::F64(k)
                }
            }
        };
        let dst = self.local(out_ty.clone());
        let op = match op {
            A::BinOp::Add => ArithOp::Add,
            A::BinOp::Sub => ArithOp::Sub,
            A::BinOp::Mul => ArithOp::Mul,
            A::BinOp::Div => ArithOp::Div,
            A::BinOp::Mod => ArithOp::Mod,
            _ => {
                return self.ice("unhandled arithmetic operator", Some(span));
            }
        };
        self.emit(Instr::Arith {
            span,
            op,
            kind,
            dst,
            lhs: l,
            rhs: r,
        });
        let s = match kind {
            NumKind::Int => Simple::Int,
            NumKind::UInt => Simple::UInt,
            NumKind::Float(_) => simple_of(&out_ty),
        };
        Ok((dst, s))
    }


    pub(super) fn promote_float_pair(
        &mut self,
        l: Local,
        r: Local,
        lty: &LirType,
        rty: &LirType,
        lhs: &'ast A::Spanned<A::Expr>,
        rhs: &'ast A::Spanned<A::Expr>,
        span: Span,
    ) -> (Local, Local, LirType, LirType) {
        let desc = |t: &LirType| match t {
            LirType::F64(k) => Some((false, *k)),
            LirType::F32(k) => Some((true, *k)),
            _ => None,
        };
        let (Some((l32, lk)), Some((r32, _))) = (desc(lty), desc(rty)) else {
            return (l, r, lty.clone(), rty.clone());
        };
        if l32 == r32 {
            return (l, r, lty.clone(), rty.clone());
        }
        let is_float_lit = |e: &'ast A::Spanned<A::Expr>| matches!(e.node, A::Expr::Float(_));
        let target32 = if is_float_lit(lhs) {
            r32
        } else if is_float_lit(rhs) {
            l32
        } else {
            l32 && r32
        };
        let target = if target32 {
            LirType::F32(lk)
        } else {
            LirType::F64(lk)
        };
        let conv = |this: &mut Self, v: Local, from: &LirType| -> Local {
            if *from == target {
                return v;
            }
            let dst = this.local(target.clone());
            let kind = match (from, &target) {
                (LirType::F32(_), LirType::F64(_)) => ConvertKind::F32ToF64,
                _ => ConvertKind::F64ToF32,
            };
            this.emit(Instr::Convert {
                span,
                dst,
                src: v,
                kind,
            });
            dst
        };
        let l2 = conv(self, l, lty);
        let r2 = conv(self, r, rty);
        (l2, r2, target.clone(), target)
    }
    pub(super) fn lower_binary_compare(
        &mut self,
        op: A::BinOp,
        l: Local,
        r: Local,
        lty: &LirType,
        rty: &LirType,
        kind: NumKind,
        span: Span,
    ) -> Result<(Local, Simple), Diagnostic> {
        if (op == A::BinOp::Eq || op == A::BinOp::NotEq)
            && *lty == LirType::Str
            && *rty == LirType::Str
        {
            let dst = self.local(LirType::Bool);
            self.emit(Instr::Call(Box::new(CallData {
                span,
                dsts: vec![dst],
                err: None,
                target: CallTarget::Builtin("streq".into()),
                args: vec![l, r],
            })));
            if op == A::BinOp::NotEq {
                let tmp = self.local(LirType::Bool);
                self.emit_copy(tmp, dst, span);
                self.emit(Instr::Not {
                    span,
                    dst,
                    src: tmp,
                });
            }
            return Ok((dst, Simple::Other));
        }
        if matches!(
            op,
            A::BinOp::Lt | A::BinOp::LtEq | A::BinOp::Gt | A::BinOp::GtEq
        ) && *lty == LirType::Str
            && *rty == LirType::Str
        {
            let cv = self.local(LirType::I64);
            self.emit(Instr::Call(Box::new(CallData {
                span,
                dsts: vec![cv],
                err: None,
                target: CallTarget::Builtin("strcmp".into()),
                args: vec![l, r],
            })));
            let zero = self.local(LirType::I64);
            self.emit(Instr::Const {
                span,
                dst: zero,
                lit: Lit::Int(0),
            });
            let dst = self.local(LirType::Bool);
            let cop = match op {
                A::BinOp::Lt => CmpOp::Lt,
                A::BinOp::LtEq => CmpOp::LtEq,
                A::BinOp::Gt => CmpOp::Gt,
                A::BinOp::GtEq => CmpOp::GtEq,
                _ => {
                    return self.ice("unhandled string comparison operator", Some(span));
                }
            };
            self.emit(Instr::Cmp {
                span,
                op: cop,
                kind: NumKind::Int,
                dst,
                lhs: cv,
                rhs: zero,
            });
            return Ok((dst, Simple::Other));
        }
        if (op == A::BinOp::Eq || op == A::BinOp::NotEq)
            && matches!(lty, LirType::Enum(_))
            && matches!(rty, LirType::Enum(_))
        {
            let same = lty == rty;
            let dst = self.local(LirType::Bool);
            if same {
                let lt = self.local(LirType::I64);
                let rt = self.local(LirType::I64);
                self.emit(Instr::EnumTag {
                    span,
                    dst: lt,
                    scrut: l,
                });
                self.emit(Instr::EnumTag {
                    span,
                    dst: rt,
                    scrut: r,
                });
                let op = if op == A::BinOp::Eq {
                    CmpOp::Eq
                } else {
                    CmpOp::NotEq
                };
                self.emit(Instr::Cmp {
                    span,
                    op,
                    kind: NumKind::Int,
                    dst,
                    lhs: lt,
                    rhs: rt,
                });
            } else {
                let c = self.local(LirType::Bool);
                self.emit(Instr::Const {
                    span,
                    dst: c,
                    lit: Lit::Bool(false),
                });
                if op == A::BinOp::Eq {
                    self.emit_copy(dst, c, span);
                } else {
                    self.emit(Instr::Not { span, dst, src: c });
                }
            }
            return Ok((dst, Simple::Other));
        }
        let dst = self.local(LirType::Bool);
        let op = match op {
            A::BinOp::Eq => CmpOp::Eq,
            A::BinOp::NotEq => CmpOp::NotEq,
            A::BinOp::Lt => CmpOp::Lt,
            A::BinOp::LtEq => CmpOp::LtEq,
            A::BinOp::Gt => CmpOp::Gt,
            A::BinOp::GtEq => CmpOp::GtEq,
            _ => {
                return self.ice("unhandled comparison operator", Some(span));
            }
        };
        self.emit(Instr::Cmp {
            span,
            op,
            kind,
            dst,
            lhs: l,
            rhs: r,
        });
        return Ok((dst, Simple::Other));
    }

    pub(super) fn lower_binary_any_any(
        &mut self,
        op: A::BinOp,
        l: Local,
        r: Local,
        span: Span,
    ) -> Result<(Local, Simple), Diagnostic> {
        let dst = self.local(LirType::Bool);
        self.emit(Instr::Call(Box::new(CallData {
            span,
            dsts: vec![dst],
            err: None,
            target: CallTarget::Builtin("__rnx_eq_any".into()),
            args: vec![l, r],
        })));
        if op == A::BinOp::NotEq {
            let tmp = self.local(LirType::Bool);
            self.emit_copy(tmp, dst, span);
            self.emit(Instr::Not {
                span,
                dst,
                src: tmp,
            });
        }
        return Ok((dst, Simple::Other));
    }

    pub(super) fn lower_binary_any_str(
        &mut self,
        op: A::BinOp,
        l: Local,
        r: Local,
        lty: &LirType,
        span: Span,
    ) -> Result<(Local, Simple), Diagnostic> {
        let (anyv, strv) = if *lty == LirType::Any { (l, r) } else { (r, l) };
        let dst = self.local(LirType::Bool);
        self.emit(Instr::Call(Box::new(CallData {
            span,
            dsts: vec![dst],
            err: None,
            target: CallTarget::Builtin("__rnx_eq_any_str".into()),
            args: vec![anyv, strv],
        })));
        if op == A::BinOp::NotEq {
            let tmp = self.local(LirType::Bool);
            self.emit_copy(tmp, dst, span);
            self.emit(Instr::Not {
                span,
                dst,
                src: tmp,
            });
        }
        return Ok((dst, Simple::Other));
    }

    pub(super) fn lower_binary_string(
        &mut self,
        op: A::BinOp,
        l: Local,
        r: Local,
        lty: &LirType,
        rty: &LirType,
        span: Span,
    ) -> Result<(Local, Simple), Diagnostic> {
        if op != A::BinOp::Add {
            return self.fail(self.err(Code::E108, "strings support `+` only", span));
        }
        let dst = self.local(LirType::Str);
        let ll = if *lty == LirType::Str {
            l
        } else if *lty == LirType::Error {
            let t = self.local(LirType::Str);
            self.emit(Instr::Call(Box::new(CallData {
                span,
                dsts: vec![t],
                err: None,
                target: CallTarget::Builtin("__rnx_error_str".into()),
                args: vec![l],
            })));
            t
        } else {
            let t = self.local(LirType::Str);
            self.emit_to_str(t, l, span);
            t
        };
        let rr = if *rty == LirType::Str {
            r
        } else if *rty == LirType::Error {
            let t = self.local(LirType::Str);
            self.emit(Instr::Call(Box::new(CallData {
                span,
                dsts: vec![t],
                err: None,
                target: CallTarget::Builtin("__rnx_error_str".into()),
                args: vec![r],
            })));
            t
        } else {
            let t = self.local(LirType::Str);
            self.emit_to_str(t, r, span);
            t
        };
        self.emit(Instr::Concat {
            span,
            dst,
            lhs: ll,
            rhs: rr,
        });
        return Ok((dst, Simple::Other));
    }

    pub(super) fn lower_binary_vec(
        &mut self,
        op: A::BinOp,
        l: Local,
        r: Local,
        lty: &LirType,
        rty: &LirType,
        span: Span,
    ) -> Result<(Local, Simple), Diagnostic> {
        let kind = match (lty, rty) {
            (LirType::Vec4f, LirType::Vec4f) => VecKind::F,
            (LirType::Vec4i, LirType::Vec4i) => VecKind::I,
            _ => {
                return self.fail(self.err(
                    Code::E108,
                    "vector operands must both be Vec4f or both Vec4i",
                    span,
                ));
            }
        };
        let op = match op {
            A::BinOp::Add => VecOp::Add,
            A::BinOp::Sub => VecOp::Sub,
            A::BinOp::Mul => VecOp::Mul,
            A::BinOp::Div => VecOp::Div,
            _ => {
                return self.fail(self.err(
                    Code::E108,
                    "vectors support `+`, `-`, `*`, `/` only",
                    span,
                ));
            }
        };
        let dst = self.local(if kind == VecKind::F {
            LirType::Vec4f
        } else {
            LirType::Vec4i
        });
        self.emit(Instr::VecArith {
            span,
            dst,
            op,
            kind,
            lhs: l,
            rhs: r,
        });
        return Ok((dst, Simple::Other));
    }

    pub(super) fn lower_binary_pointer(
        &mut self,
        op: A::BinOp,
        l: Local,
        r: Local,
        lty: &LirType,
        rty: &LirType,
        span: Span,
    ) -> Result<(Local, Simple), Diagnostic> {
        if self.unsafe_depth == 0 {
            return self.fail(self.err(Code::E202, "pointer arithmetic needs `unsafe`", span));
        }
        let inner = match &lty {
            LirType::Pointer(inner) => inner.as_ref().clone(),
            _ => match &rty {
                LirType::Pointer(inner) => inner.as_ref().clone(),
                _ => LirType::Any,
            },
        };
        let dst = self.local(LirType::Pointer(Arc::new(inner)));
        let li = self.local(LirType::I64);
        let ri = self.local(LirType::I64);
        self.emit_copy(li, l, span);
        self.emit_copy(ri, r, span);
        let arith = match op {
            A::BinOp::Add => ArithOp::Add,
            A::BinOp::Sub => ArithOp::Sub,
            _ => {
                return self.fail(self.err(
                    Code::E108,
                    "pointer arithmetic supports `+` and `-` only",
                    span,
                ));
            }
        };
        self.emit(Instr::Arith {
            span,
            op: arith,
            kind: NumKind::Int,
            dst,
            lhs: li,
            rhs: ri,
        });
        return Ok((dst, Simple::Int));
    }

    pub(super) fn lower_binary_bitwise(
        &mut self,
        op: A::BinOp,
        lhs: &'ast A::Spanned<A::Expr>,
        rhs: &'ast A::Spanned<A::Expr>,
        span: Span,
    ) -> Result<(Local, Simple), Diagnostic> {
        let (mut l, _) = self.lower_expr(&lhs.node, Self::eff_span(lhs.span, span))?;
        let (mut r, _) = self.lower_expr(&rhs.node, Self::eff_span(rhs.span, span))?;
        if self.func.locals[r as usize] == LirType::U64 {
            l = self.coerce_literal_uint(l, lhs, span)?;
        }
        if self.func.locals[l as usize] == LirType::U64 {
            r = self.coerce_literal_uint(r, rhs, span)?;
        }
        self.deny_tuple(l, "in a bitwise operation", span)?;
        self.deny_tuple(r, "in a bitwise operation", span)?;
        let lty = self.func.locals[l as usize].clone();
        let rty = self.func.locals[r as usize].clone();
        let signed = |t: &LirType| matches!(t, LirType::I64 | LirType::I8);
        if !signed(&lty) && lty != LirType::U64 || !signed(&rty) && rty != LirType::U64 {
            return self.fail(self.err(Code::E108, "bitwise operations need `Int` operands", span));
        }
        if (lty == LirType::U64 && signed(&rty)) || (rty == LirType::U64 && signed(&lty)) {
            return self.fail(self.err(
                Code::E306,
                "implicit Int/UInt mix in bitwise operation",
                span,
            ));
        }
        let unsigned = lty == LirType::U64 || rty == LirType::U64;
        let arith = match op {
            A::BinOp::BitAnd => ArithOp::BitAnd,
            A::BinOp::BitOr => ArithOp::BitOr,
            A::BinOp::BitXor => ArithOp::BitXor,
            A::BinOp::Shl => ArithOp::Shl,
            A::BinOp::Shr if unsigned => ArithOp::Zshr,
            A::BinOp::Shr => ArithOp::Shr,
            _ => ArithOp::Zshr,
        };
        let kind = if unsigned {
            NumKind::UInt
        } else {
            NumKind::Int
        };
        let dst = self.local(if unsigned { LirType::U64 } else { LirType::I64 });
        self.emit(Instr::Arith {
            span,
            op: arith,
            kind,
            dst,
            lhs: l,
            rhs: r,
        });
        return Ok((dst, if unsigned { Simple::UInt } else { Simple::Int }));
    }

    pub(super) fn lower_binary_logic(
        &mut self,
        op: A::BinOp,
        lhs: &'ast A::Spanned<A::Expr>,
        rhs: &'ast A::Spanned<A::Expr>,
        span: Span,
    ) -> Result<(Local, Simple), Diagnostic> {
        let (l, _) = self.lower_expr(&lhs.node, Self::eff_span(lhs.span, span))?;
        let l = self.nub_cond(l, Self::eff_span(lhs.span, span));
        let dst = self.local(LirType::Bool);
        let rhs_bb = self.new_block();
        let merge = self.new_block();
        if op == A::BinOp::And {
            let skip = self.new_block();
            self.set_term(Terminator::BrIf {
                span,
                cond: l,
                then_bb: rhs_bb,
                else_bb: skip,
            });
            self.set_current(skip);
            let f = self.local(LirType::Bool);
            self.emit(Instr::Const {
                span,
                dst: f,
                lit: Lit::Bool(false),
            });
            self.emit_copy(dst, f, span);
            self.set_term(Terminator::Br(merge));
        } else {
            let skip = self.new_block();
            self.set_term(Terminator::BrIf {
                span,
                cond: l,
                then_bb: skip,
                else_bb: rhs_bb,
            });
            self.set_current(skip);
            let t = self.local(LirType::Bool);
            self.emit(Instr::Const {
                span,
                dst: t,
                lit: Lit::Bool(true),
            });
            self.emit_copy(dst, t, span);
            self.set_term(Terminator::Br(merge));
        }
        self.set_current(rhs_bb);
        let (r, _) = self.lower_expr(&rhs.node, Self::eff_span(rhs.span, span))?;
        let r = self.nub_use(r, Self::eff_span(rhs.span, span));
        self.emit_copy(dst, r, span);
        if !self.terminated {
            self.set_term(Terminator::Br(merge));
        }
        self.set_current(merge);
        return Ok((dst, Simple::Other));
    }

    pub(super) fn lower_propagate(
        &mut self,
        inner: &'ast A::Spanned<A::Expr>,
        span: Span,
    ) -> Result<(Local, Simple), Diagnostic> {
        let (v, _) = self.lower_expr(&inner.node, inner.span)?;
        let vt = self.func.locals[v as usize].clone();
        let ei = match vt {
            LirType::Enum(ei) => ei,
            _ => {
                let mut d = self.err(Code::E108, "`?` needs a `Result` value", inner.span);
                if matches!(inner.node, A::Expr::Call { .. }) {
                    d = d.with_hint(
                        "a `throws` call propagates to the enclosing `catch` automatically; remove the `?`",
                    );
                }
                return self.fail(d);
            }
        };
        let ename = self.module.enums[ei].name.clone();
        let (ok_name, err_name) = match &*ename {
            "std.prelude.Result" => ("Ok", "Err"),
            _ => {
                return self.fail(self.err(
                    Code::E108,
                    format!("`?` needs `Result`, got `{ename}`"),
                    inner.span,
                ));
            }
        };
        let returns_result = self.func.ret == LirType::Enum(ei) && &*ename == "std.prelude.Result";
        let has_catch = self.catch_stack.iter().any(|c| c.catch_bb.is_some());
        let throws_ok = self.allows_uncaught_throw() || has_catch;
        if !returns_result && !throws_ok {
            return self.fail(self.err(
                Code::E108,
                format!(
                    "`?` on `{ename}` needs an enclosing function returning `{ename}` or declared `throws`"
                ),
                span,
            ));
        }
        let ok_vi = *self.module.enums[ei]
            .variant_index
            .get(ok_name)
            .ok_or_else(|| self.err(Code::E108, format!("missing `{ename}::{ok_name}`"), span))?;
        let err_vi = *self.module.enums[ei]
            .variant_index
            .get(err_name)
            .ok_or_else(|| self.err(Code::E108, format!("missing `{ename}::{err_name}`"), span))?;
        let payload_ty = self.module.enums[ei].variants[ok_vi]
            .payload
            .first()
            .cloned()
            .unwrap_or(LirType::Any);
        let tag = self.local(LirType::I64);
        self.emit(Instr::EnumTag {
            span,
            dst: tag,
            scrut: v,
        });
        let want = self.local(LirType::I64);
        self.emit(Instr::Const {
            span,
            dst: want,
            lit: Lit::Int(ok_vi as i64),
        });
        let is_ok = self.local(LirType::Bool);
        self.emit(Instr::Cmp {
            span,
            op: CmpOp::Eq,
            kind: NumKind::Int,
            dst: is_ok,
            lhs: tag,
            rhs: want,
        });
        let some_bb = self.new_block();
        let none_bb = self.new_block();
        let merge = self.new_block();
        self.set_term(Terminator::BrIf {
            span,
            cond: is_ok,
            then_bb: some_bb,
            else_bb: none_bb,
        });
        let inner_ty = self
            .payload_chain
            .get(&v)
            .and_then(|c| c.first().cloned())
            .filter(|t| !matches!(t, LirType::Any | LirType::Null))
            .or_else(|| self.precise.get(&v).cloned())
            .unwrap_or_else(|| payload_ty.clone());
        let dst = self.local(inner_ty.clone());
        self.set_current(some_bb);
        let boxable = matches!(
            inner_ty,
            LirType::I64 | LirType::Bool | LirType::F64(_) | LirType::Str
        );
        if boxable && inner_ty != payload_ty {
            let tmp = self.local(payload_ty.clone());
            self.emit(Instr::EnumPayload {
                span,
                dst: tmp,
                scrut: v,
                index: 0,
            });
            self.emit_any_unbox(dst, tmp, span);
        } else {
            self.emit(Instr::EnumPayload {
                span,
                dst,
                scrut: v,
                index: 0,
            });
        }
        self.set_term(Terminator::Br(merge));
        self.set_current(none_bb);
        let declared_err_ty = self.module.enums[ei].variants[err_vi]
            .payload
            .first()
            .cloned()
            .unwrap_or(LirType::Any);
        let err_ty = if returns_result {
            declared_err_ty.clone()
        } else {
            self.precise_err
                .get(&v)
                .cloned()
                .filter(|t| !matches!(t, LirType::Any))
                .unwrap_or_else(|| declared_err_ty.clone())
        };
        let e = self.local(err_ty.clone());
        let boxable = matches!(
            err_ty,
            LirType::I64 | LirType::Bool | LirType::F64(_) | LirType::Str
        );
        if !returns_result && boxable && err_ty != declared_err_ty {
            let tmp = self.local(declared_err_ty);
            self.emit(Instr::EnumPayload {
                span,
                dst: tmp,
                scrut: v,
                index: 0,
            });
            self.emit_any_unbox(e, tmp, span);
        } else {
            self.emit(Instr::EnumPayload {
                span,
                dst: e,
                scrut: v,
                index: 0,
            });
        }
        if returns_result {
            let ev = self.local(LirType::Enum(ei));
            self.emit(Instr::EnumNew {
                span,
                dst: ev,
                enu: ei,
                variant: err_vi,
                payload: vec![e],
            });
            self.emit_run_defers(0);
            self.set_term(Terminator::Ret(vec![ev]));
        } else {
            let catch = self
                .catch_stack
                .iter()
                .rev()
                .find_map(|c| c.catch_bb.map(|bb| (bb, c.err_local, c.defer_depth)));
            let depth = self.catch_stack.last().map(|c| c.defer_depth).unwrap_or(0);
            self.emit_run_defers(depth);
            self.set_throw_term(span, e, catch);
        }
        self.set_current(merge);
        let chain = self.shifted_result_chain(v);
        self.note_extracted(dst, inner_ty.clone(), chain);
        Ok((dst, simple_of(&inner_ty)))
    }

    pub(super) fn lower_coalesce(
        &mut self,
        lhs: &'ast A::Spanned<A::Expr>,
        rhs: &'ast A::Spanned<A::Expr>,
        span: Span,
    ) -> Result<(Local, Simple), Diagnostic> {
        let (v, _) = self.lower_expr(&lhs.node, lhs.span)?;
        let vt = self.func.locals[v as usize].clone();
        let null = self.local(LirType::Null);
        self.emit(Instr::Const {
            span,
            dst: null,
            lit: Lit::Null,
        });
        let is_null = self.local(LirType::Bool);
        self.emit(Instr::Cmp {
            span,
            op: CmpOp::Eq,
            kind: NumKind::Int,
            dst: is_null,
            lhs: v,
            rhs: null,
        });
        let keep_bb = self.new_block();
        let else_bb = self.new_block();
        let merge = self.new_block();
        self.set_term(Terminator::BrIf {
            span,
            cond: is_null,
            then_bb: else_bb,
            else_bb: keep_bb,
        });
        self.set_current(else_bb);
        let (r, _) = self.lower_expr(&rhs.node, rhs.span)?;
        self.deny_tuple(r, "as a `??` fallback", rhs.span)?;
        let rt = self.func.locals[r as usize].clone();
        let lt = self.precise.get(&v).cloned().unwrap_or_else(|| vt.clone());
        if !matches!(lt, LirType::Any)
            && !matches!(rt, LirType::Any)
            && !matches!(lt, LirType::Null)
            && !matches!(rt, LirType::Null)
            && rt != lt
        {
            return self.fail(self.err(
                Code::E108,
                "`??` fallback must match the value type",
                rhs.span,
            ));
        }
        let result_ty = if matches!(lt, LirType::Null) {
            rt.clone()
        } else if matches!(lt, LirType::Any) && matches!(rt, LirType::Obj(_)) {
            rt.clone()
        } else {
            lt.clone()
        };
        let dst = self.local(result_ty.clone());
        let v_marked = self.nub_has(v);
        let r_marked = self.nub_has(r);
        let vt_scalar = matches!(vt, LirType::I64 | LirType::Bool | LirType::F64(_));
        let rt_scalar = matches!(rt, LirType::I64 | LirType::Bool | LirType::F64(_));
        if v_marked || r_marked {
            self.nub_mark(dst);
        }
        if r_marked {
            self.nub_store(dst, r, span);
        } else if self.nub_has(dst) && rt_scalar {
            self.nub_box(dst, r, span);
        } else if result_ty == LirType::Any {
            let c = self.coerce_to_slot(r, &LirType::Any, span);
            self.emit_copy(dst, c, span);
        } else {
            self.emit_copy(dst, r, span);
        }
        if !self.terminated {
            self.set_term(Terminator::Br(merge));
        }
        self.set_current(keep_bb);
        if v_marked {
            self.nub_store(dst, v, span);
        } else if vt == LirType::Any && result_ty == LirType::Any {
            self.emit_copy(dst, v, span);
        } else if vt == LirType::Any {
            let ku = self.local(result_ty.clone());
            self.emit_any_unbox(ku, v, span);
            self.emit_copy(dst, ku, span);
        } else if self.nub_has(dst) && vt_scalar {
            self.nub_box(dst, v, span);
        } else {
            self.emit_copy(dst, v, span);
        }
        if let Some(pt) = self.precise.get(&v).cloned() {
            self.precise.insert(dst, pt);
        }
        if !self.terminated {
            self.set_term(Terminator::Br(merge));
        }
        self.set_current(merge);
        Ok((dst, simple_of(&result_ty)))
    }

    pub(super) fn lower_opt_access(
        &mut self,
        base: &'ast A::Spanned<A::Expr>,
        field: &'ast str,
        args: &'ast [A::CallArg],
        is_call: bool,
        span: Span,
    ) -> Result<(Local, Simple), Diagnostic> {
        let (v, _) = self.lower_expr(&base.node, base.span)?;
        let null = self.local(LirType::Null);
        self.emit(Instr::Const {
            span,
            dst: null,
            lit: Lit::Null,
        });
        let is_null = self.local(LirType::Bool);
        self.emit(Instr::Cmp {
            span,
            op: CmpOp::Eq,
            kind: NumKind::Int,
            dst: is_null,
            lhs: v,
            rhs: null,
        });
        let some_bb = self.new_block();
        let none_bb = self.new_block();
        let merge = self.new_block();
        self.set_term(Terminator::BrIf {
            span,
            cond: is_null,
            then_bb: none_bb,
            else_bb: some_bb,
        });
        self.set_current(some_bb);
        let vt = self.func.locals[v as usize].clone();
        let inner_ty = self.precise.get(&v).cloned().unwrap_or_else(|| vt.clone());
        let synth = format!("$opt{}", self.synth_seq);
        self.synth_seq += 1;
        self.push_scope();
        self.def(synth.clone(), v, simple_of(&inner_ty), inner_ty.clone());
        let lowered = if !is_call {
            self.lower_member_on(v, span, field, span)
        } else {
            self.lower_call_member(
                MemberBase::Synth(v, synth.clone().into(), span),
                span,
                field,
                &[],
                &args,
                span,
            )
        };

        self.scopes.pop();
        let (got, _) = lowered?;
        self.deny_tuple(got, "as a `?.` result", span)?;
        let gt = self.func.locals[got as usize].clone();
        let dst = self.local(gt.clone());
        if self.nub_has(got) {
            self.nub_store(dst, got, span);
        } else if matches!(gt, LirType::I64 | LirType::Bool | LirType::F64(_)) {
            self.nub_box(dst, got, span);
        } else {
            self.emit_copy(dst, got, span);
        }
        if let Some(pt) = self.precise.get(&got).cloned() {
            self.precise.insert(dst, pt);
        }
        if !self.terminated {
            self.set_term(Terminator::Br(merge));
        }
        self.set_current(none_bb);
        self.emit(Instr::Const {
            span,
            dst,
            lit: Lit::Null,
        });
        self.set_term(Terminator::Br(merge));
        self.set_current(merge);
        Ok((dst, simple_of(&gt)))
    }

    pub(super) fn lower_handle_result(
        &mut self,
        handle: Local,
        val_builtin: &str,
        err_builtin: &str,
        span: Span,
    ) -> Result<(Local, Simple), Diagnostic> {
        let res_ei = self
            .module
            .enum_index
            .get("std.prelude.Result")
            .copied()
            .ok_or_else(|| self.err(Code::E108, "missing `std.prelude.Result`", span))?;
        let ok_vi = *self.module.enums[res_ei]
            .variant_index
            .get("Ok")
            .ok_or_else(|| self.err(Code::E108, "missing `Result::Ok`", span))?;
        let err_vi = *self.module.enums[res_ei]
            .variant_index
            .get("Err")
            .ok_or_else(|| self.err(Code::E108, "missing `Result::Err`", span))?;
        let val = self.local(LirType::Any);
        self.emit(Instr::Call(Box::new(CallData {
            span,
            dsts: vec![val],
            err: None,
            target: CallTarget::Builtin(val_builtin.into()),
            args: vec![handle],
        })));
        let emsg = self.local(LirType::Str);
        self.emit(Instr::Call(Box::new(CallData {
            span,
            dsts: vec![emsg],
            err: None,
            target: CallTarget::Builtin(err_builtin.into()),
            args: vec![handle],
        })));
        let n = self.local(LirType::I64);
        self.emit(Instr::Call(Box::new(CallData {
            span,
            dsts: vec![n],
            err: None,
            target: CallTarget::Builtin("__rnx_string_len".into()),
            args: vec![emsg],
        })));
        let zero = self.local(LirType::I64);
        self.emit(Instr::Const {
            span,
            dst: zero,
            lit: Lit::Int(0),
        });
        let ok = self.local(LirType::Bool);
        self.emit(Instr::Cmp {
            span,
            op: CmpOp::Eq,
            kind: NumKind::Int,
            dst: ok,
            lhs: n,
            rhs: zero,
        });
        let ok_bb = self.new_block();
        let err_bb = self.new_block();
        let merge = self.new_block();
        self.set_term(Terminator::BrIf {
            span,
            cond: ok,
            then_bb: ok_bb,
            else_bb: err_bb,
        });
        let dst = self.local(LirType::Enum(res_ei));
        self.set_current(ok_bb);
        self.emit(Instr::EnumNew {
            span,
            dst,
            enu: res_ei,
            variant: ok_vi,
            payload: vec![val],
        });
        self.set_term(Terminator::Br(merge));
        self.set_current(err_bb);
        self.emit(Instr::EnumNew {
            span,
            dst,
            enu: res_ei,
            variant: err_vi,
            payload: vec![emsg],
        });
        self.set_term(Terminator::Br(merge));
        self.set_current(merge);
        Ok((dst, Simple::Other))
    }
}
