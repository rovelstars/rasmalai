pub(super) use super::*;
use diagnostics::{Code, Diagnostic, Span};
use frontend::ast as A;
use std::collections::BTreeMap;

mod intrinsics;

fn result_payload_arg(t: &A::Type) -> Option<&A::Type> {
    let is_result = t.path.len() == 1 && short_name(&t.path[0]) == "Result"
        || t.path.join(".") == "std.prelude.Result";
    if is_result { t.args.first() } else { None }
}

pub(super) fn child_type_name(ty: &LirType) -> String {
    match ty {
        LirType::I64 => "Int".to_string(),
        LirType::U64 => "UInt".to_string(),
        LirType::I8 => "Byte".to_string(),
        LirType::F64(_) => "Float".to_string(),
        LirType::F32(_) => "Float32".to_string(),
        LirType::Bool => "Bool".to_string(),
        LirType::Str => "String".to_string(),
        LirType::Null => "Null".to_string(),
        LirType::Any => "Any".to_string(),
        LirType::Obj(n) => n.rsplit('.').next().unwrap_or(n).into(),
        LirType::Array(inner) => format!("Array<{}>", child_type_name(inner)),
        LirType::Tuple(items) => format!(
            "({})",
            items
                .iter()
                .map(child_type_name)
                .collect::<Vec<_>>()
                .join(", ")
        ),
        LirType::Closure => "fn".to_string(),
        _ => crate::instr::type_key(ty),
    }
}

impl<'a, 'ast> Builder<'a, 'ast> {
    pub(super) fn lower_ext_call(
        &mut self,
        eid: usize,
        obj: Local,
        args: &impl ArgList<'ast>,
        argv: &[Local],
        targs: &'ast [A::Type],
        span: Span,
    ) -> Result<(Local, Simple), Diagnostic> {
        let mname = self.module.functions[eid].name.clone();
        let needs_resolve = args.any_named()
            || self
                .param_info
                .get(&*mname)
                .map(|p| p.iter().any(|(_, d)| d.is_some()))
                .unwrap_or(false);
        let mut full = vec![obj];
        let mut seed = BTreeMap::new();
        if needs_resolve {
            let (rv, rs) = self.resolve_call_args(eid, args, span)?;
            full.extend(rv);
            seed = rs;
        } else {
            full.extend(argv.iter().copied());
        }
        let slf0 = full.first().copied();
        self.call_fn_ex(eid, targs, full, &seed, span, slf0)
    }
    fn iface_target(
        &mut self,
        ii: usize,
        method: &str,
        span: Span,
    ) -> Result<(LirType, Vec<usize>), Diagnostic> {
        let mi = self.module.interfaces[ii]
            .method_index
            .get(method)
            .copied()
            .ok_or_else(|| self.err(Code::E108, format!("unknown method `{method}`"), span))?;
        let ret = self.module.interfaces[ii].methods[mi].ret.clone();
        let cis = self.implementors(ii);
        if cis.is_empty() {
            return self.fail(self.err(
                Code::E108,
                format!(
                    "interface `{}` has no implementations",
                    self.module.interfaces[ii].name
                ),
                span,
            ));
        }
        Ok((ret, cis))
    }
    pub(super) fn lower_iface_call(
        &mut self,
        obj: Local,
        ii: usize,
        method: &str,
        args: &impl ArgList<'ast>,
        targs: &'ast [A::Type],
        span: Span,
    ) -> Result<(Local, Simple), Diagnostic> {
        let (mdesc, cis) = self.iface_target(ii, method, span)?;
        let first_mid = self.module.classes[cis[0]]
            .methods
            .get(method)
            .cloned()
            .map(|r| r.id);
        let (resolved, iseed) = match first_mid {
            Some(mid) => self.resolve_call_args(mid, args, span)?,
            None => {
                let mut argv = Vec::with_capacity(args.len());
                for i in 0..args.len() {
            let a = args.view(i);
                    argv.push(a.lower(self)?.0);
                }
                (argv, BTreeMap::new())
            }
        };
        self.lower_iface_dispatch(obj, method, mdesc, cis, resolved, &iseed, targs, span)
    }
    pub(super) fn lower_iface_call_values(
        &mut self,
        obj: Local,
        ii: usize,
        method: &str,
        resolved: Vec<Local>,
        targs: &'ast [A::Type],
        span: Span,
    ) -> Result<(Local, Simple), Diagnostic> {
        let (mdesc, cis) = self.iface_target(ii, method, span)?;
        let iseed = BTreeMap::new();
        self.lower_iface_dispatch(obj, method, mdesc, cis, resolved, &iseed, targs, span)
    }
    fn lower_iface_dispatch(
        &mut self,
        obj: Local,
        method: &str,
        mdesc: LirType,
        cis: Vec<usize>,
        resolved: Vec<Local>,
        iseed: &BTreeMap<String, LirType>,
        targs: &'ast [A::Type],
        span: Span,
    ) -> Result<(Local, Simple), Diagnostic> {
        let is_tuple = matches!(mdesc, LirType::Tuple(_));
        let is_range = matches!(mdesc, LirType::Range);
        let ret_simple = simple_of(&mdesc);
        let shared: Local = if is_tuple || is_range {
            let elems = crate::instr::flat_sig(&mdesc)
                .iter()
                .cloned()
                .map(|t| self.local(t))
                .collect::<Vec<_>>();
            let marker = self.local(mdesc.clone());
            if is_tuple {
                self.tuples.insert(marker, elems);
            } else {
                let (lo, hi, incl, step) = (elems[0], elems[1], elems[2], elems[3]);
                self.ranges.insert(marker, (lo, hi, incl, step));
            }
            marker
        } else {
            self.local(mdesc.clone())
        };
        let cls = self.local(LirType::I64);
        self.emit(Instr::Call(Box::new(CallData {
            span,
            dsts: vec![cls],
            err: None,
            target: CallTarget::Builtin("__rnx_obj_class".into()),
            args: vec![obj],
        })));
        let merge = self.new_block();
        let mut cases = Vec::with_capacity(cis.len());
        let mut arms = Vec::with_capacity(cis.len());
        for ci in cis {
            let arm = self.new_block();
            cases.push((crate::instr::SwitchPat::Int(ci as i64 + 1), arm));
            arms.push((arm, ci));
        }
        let default = self.new_block();
        self.set_term(crate::instr::Terminator::Switch {
            span,
            scrut: cls,
            cases,
            default,
        });
        for (arm, ci) in arms {
            self.set_current(arm);
            let mid = self.module.classes[ci]
                .methods
                .get(method)
                .cloned()
                .map(|r| r.id)
                .ok_or_else(|| {
                    self.err(
                        Code::E108,
                        format!("implementation lost method `{method}`"),
                        span,
                    )
                })?;
            let mut full = Vec::with_capacity(1 + resolved.len());
            full.push(obj);
            full.extend_from_slice(&resolved);
            let slf0 = full.first().copied();
            let (got, _) = self.call_fn_ex(mid, targs, full, iseed, span, slf0)?;
            if is_tuple || is_range {
                let dsts = self.expand_value(shared, span)?;
                let srcs = self.expand_value(got, span)?;
                for (d, s) in dsts.into_iter().zip(srcs.into_iter()) {
                    self.emit_copy(d, s, span);
                }
            } else if self.nub_has(got) {
                self.nub_unmark(got);
                self.emit(Instr::Copy {
                    span,
                    dst: shared,
                    src: got,
                });
            } else {
                self.emit_copy(shared, got, span);
            }
            if !self.terminated {
                self.set_term(crate::instr::Terminator::Br(merge));
            }
        }
        self.set_current(default);
        let msg = self.local(LirType::Str);
        self.emit(Instr::Const {
            span,
            dst: msg,
            lit: Lit::Str(std::sync::Arc::from("dead object".to_string())),
        });
        self.emit_run_defers(0);
        self.set_term(crate::instr::Terminator::Throw {
            span,
            src: msg,
            catch: None,
        });
        self.set_current(merge);
        Ok((shared, ret_simple))
    }
    pub(super) fn check_child_receiver(
        &mut self,
        obj: Local,
        span: Span,
    ) -> Result<(), Diagnostic> {
        let ty = self
            .func
            .locals
            .get(obj as usize)
            .cloned()
            .unwrap_or(LirType::Any);
        let ok = match &ty {
            LirType::Any => true,
            LirType::Obj(name) => {
                if let Some(ci) = self.module.class_index.get(&**name).copied() {
                    self.module.classes[ci].methods.contains_key("addChild")
                } else if let Some(ii) = self.module.interface_index.get(&**name).copied() {
                    self.module.interfaces[ii]
                        .method_index
                        .contains_key("addChild")
                } else {
                    false
                }
            }
            _ => false,
        };
        if ok {
            return Ok(());
        }
        let msg = format!("unknown method `addChild` on `{}`", child_type_name(&ty));
        self.fail(self.err(Code::E108, msg, span))
    }
    fn coerce_child_value(&mut self, mid: usize, value: Local, span: Span) -> Local {
        let fname = self.module.functions[mid].name.clone();
        let decl = self
            .param_tys
            .get(&*fname)
            .and_then(|p| p.first())
            .map(|(_, t)| t.clone());
        match decl {
            Some(d) => {
                let slot = self.resolve_here(&d);
                self.coerce_to_slot(value, &slot, span)
            }
            None => value,
        }
    }
    pub(super) fn lower_add_child(
        &mut self,
        obj: Local,
        value: Local,
        span: Span,
    ) -> Result<(), Diagnostic> {
        let ty = self
            .func
            .locals
            .get(obj as usize)
            .cloned()
            .unwrap_or(LirType::Any);
        match &ty {
            LirType::Any => {
                let dst = self.local(LirType::Any);
                self.emit(Instr::Call(Box::new(CallData {
                    span,
                    dsts: vec![dst],
                    err: None,
                    target: CallTarget::Dyn {
                        obj,
                        method: "addChild".into(),
                    },
                    args: vec![value],
                })));
                Ok(())
            }
            LirType::Obj(name) => {
                let name = name.clone();
                if let Some(ci) = self.module.class_index.get(&*name).copied() {
                    let mid = self.check_method(ci, "addChild", span)?;
                    let value = self.coerce_child_value(mid, value, span);
                    self.call_fn_ex(
                        mid,
                        &[],
                        vec![obj, value],
                        &BTreeMap::new(),
                        span,
                        Some(obj),
                    )?;
                    return Ok(());
                }
                if let Some(ii) = self.module.interface_index.get(&*name).copied() {
                    let module = self.module;
                    let iface = &module.interfaces[ii];
                    let mi = *iface.method_index.get("addChild").ok_or_else(|| {
                        self.err(
                            Code::E108,
                            format!("unknown method `addChild` on `{}`", child_type_name(&ty)),
                            span,
                        )
                    })?;
                    if iface.methods[mi].params.len() != 1 {
                        return self.fail(self.err(
                            Code::E108,
                            format!(
                                "`addChild` takes 1 argument but `{}` declares {}",
                                iface.name,
                                iface.methods[mi].params.len()
                            ),
                            span,
                        ));
                    }
                    let value = match self.implementors(ii).first().copied() {
                        Some(ci) => match self.module.classes[ci]
                            .methods
                            .get("addChild")
                            .map(|r| r.id)
                        {
                            Some(mid) => self.coerce_child_value(mid, value, span),
                            None => value,
                        },
                        None => value,
                    };
                    self.lower_iface_call_values(obj, ii, "addChild", vec![value], &[], span)?;
                    return Ok(());
                }
                let msg = format!("unknown method `addChild` on `{}`", child_type_name(&ty));
                self.fail(self.err(Code::E108, msg, span))
            }
            _ => {
                let msg = format!("unknown method `addChild` on `{}`", child_type_name(&ty));
                self.fail(self.err(Code::E108, msg, span))
            }
        }
    }
    pub(super) fn lower_call(
        &mut self,
        callee: CalleeRef<'ast>,
        targs: &'ast [A::Type],
        args: &impl ArgList<'ast>,
        span: Span,
    ) -> Result<(Local, Simple), Diagnostic> {
        match callee {
            CalleeRef::Expr(callee) => match &callee.node {
                A::Expr::Super => self.lower_super_init(args, span),
                A::Expr::Ident(n) => self.lower_call_ident(&**n, callee.span, targs, args, span),
                A::Expr::Member { base, field } => self.lower_call_member(
                    MemberBase::Ast(base),
                    callee.span,
                    &**field,
                    targs,
                    args,
                    span,
                ),
                _ => {
                    let (v, _) = self.lower_expr(&callee.node, callee.span)?;
                    let mut argv = Vec::with_capacity(args.len());
                    for i in 0..args.len() {
                        argv.push(args.view(i).lower(self)?.0);
                    }
                    let dst = self.emit_value_call(v, argv, span);
                    Ok((dst, Simple::Other))
                }
            },
            CalleeRef::SynthIdent { name, span: cspan } => {
                self.lower_call_ident(name, cspan, targs, args, span)
            }
            CalleeRef::SynthMember {
                obj,
                recv,
                field,
                base_span,
                callee_span,
            } => self.lower_call_member(
                MemberBase::Synth(obj, recv, base_span),
                callee_span,
                field,
                targs,
                args,
                span,
            ),
        }
    }

    fn lower_call_ident(
        &mut self,
        n: &str,
        callee_span: Span,
        targs: &'ast [A::Type],
        args: &impl ArgList<'ast>,
        span: Span,
    ) -> Result<(Local, Simple), Diagnostic> {
            if n == "label" && self.func.naked {
                if args.len() != 1 {
                    return self.fail(self.err(
                        Code::E108,
                        "`label` takes 1 arg",
                        span,
                    ));
                }
                let arg = args.view(0);
                let Some(name) = arg.ident_name() else {
                    return self.fail(self.err(
                        Code::E108,
                        "`label(...)` needs a label name",
                        arg.span(),
                    ));
                };
                if !valid_asm_label_name(&name) {
                    return self.fail(self.err(
                        Code::E108,
                        format!("invalid label `{name}` in `#[RootASM]` function"),
                        arg.span(),
                    ));
                }
                if self.asm_labels.contains(&*name) {
                    return self.fail(self.err(
                        Code::E108,
                        format!("duplicate label `{name}` in `#[RootASM]` function"),
                        arg.span(),
                    ));
                }
                self.asm_labels.insert(name.to_string());
                self.emit(Instr::AsmLabel {
                    span,
                    name: name.clone(),
                });
                let dst = self.local(LirType::Null);
                self.emit(Instr::Const {
                    span,
                    dst,
                    lit: Lit::Null,
                });
                return Ok((dst, Simple::Other));
            }
            if n == "label"
                && self.lookup(n).is_none()
                && !self.module.fn_index.contains_key(n)
                && !self
                    .module
                    .fn_index
                    .keys()
                    .any(|k| k.ends_with(".label"))
            {
                return self.fail(self.err(
                    Code::E108,
                    "`#[RootASM]` labels are not supported yet",
                    span,
                ));
            }
            if let Some((l, _, _)) = self.lookup(n) {
                if args.any_named() {
                    return self.fail(self.err(
                        Code::E108,
                        "named arguments need a directly named function or method",
                        span,
                    ));
                }
                let mut argv = Vec::with_capacity(args.len());
                for i in 0..args.len() {
            let a = args.view(i);
                    argv.push(a.lower(self)?.0);
                }
                let dst = self.emit_value_call(l, argv, span);
                return Ok((dst, Simple::Other));
            }
            if let Some(kind) = vec_name(n) {
                if self.module.class_index.contains_key(n) {
                    return self.lower_vec_new(kind, args, span);
                }
            }
            if let Some(ci) = self.module.class_index.get(n) {
                let short = short_name(n);
                let primitive_stub = n.starts_with("std.prelude.")
                    && matches!(
                        short,
                        "Int"
                            | "Float"
                            | "Float64"
                            | "Float32"
                            | "FastFloat"
                            | "FastFloat64"
                            | "FastFloat32"
                            | "Bool"
                            | "String"
                            | "Char"
                            | "Array"
                            | "GenRef"
                    );
                if !primitive_stub {
                    // Direct class calls are rejected with E204 in
                    // semantic analysis; lowering keeps the earlier
                    // construction path for direct-lower users.
                    return self.lower_construct(*ci, args, span);
                }
            }
            if self.module.interface_index.contains_key(n)
                || self.module.interface_index.contains_key(short_name(n))
            {
                return self.fail(self.err(
                    Code::E108,
                    format!("cannot construct interface `{n}`"),
                    span,
                ));
            }
            if let Some(id) = self.module.fn_index.get(n).copied() {
                let (argv, seed) = self.resolve_call_args(id, args, span)?;
                return self.call_fn(id, targs, argv, &seed, span);
            }
            if let Some((enu, vi)) = self.variant_of(n) {
                return self.lower_enum_construct(enu, vi, targs, args, span);
            }
            if short_name(n) == "GenRef" {
                if args.len() != 1 {
                    return self.fail(self.err(Code::E108, "`GenRef` takes 1 arg", span));
                }
                let (o, _) = args.view(0).lower(self)?;
                let dst = self.local(LirType::GenRef(None));
                self.emit(Instr::GenRefOf { span, dst, obj: o });
                return Ok((dst, Simple::Other));
            }
            if n == "std.testing.blackBox" {
                if args.len() != 1 {
                    return self.fail(self.err(Code::E108, "`blackBox` takes 1 arg", span));
                }
                let (v, _) = args.view(0).lower(self)?;
                self.deny_tuple(v, "in `blackBox`", args.view(0).span())?;
                let ty = self.func.locals[v as usize].clone();
                let dst = self.local(ty);
                self.emit(Instr::Call(Box::new(CallData {
                    span,
                    dsts: vec![dst],
                    err: None,
                    target: CallTarget::Builtin("__rnx_black_box".into()),
                    args: vec![v],
                })));
                return Ok((dst, Simple::Other));
            }
            if n == "typeOf" || short_name(n) == "typeOf" {
                if args.len() != 1 {
                    return self.fail(self.err(Code::E108, "`typeOf` takes 1 arg", span));
                }
                let (v, _) = args.view(0).lower(self)?;
                if self.ranges.contains_key(&v) {
                    let dst = self.local(LirType::Str);
                    self.emit(Instr::Const {
                        span,
                        dst,
                        lit: Lit::Str(std::sync::Arc::from("Range".to_string())),
                    });
                    return Ok((dst, Simple::Other));
                }
                self.deny_tuple(v, "in `typeOf`", args.view(0).span())?;
                let vt = self.func.locals[v as usize].clone();
                let dst = self.local(LirType::Str);
                let dynamic = matches!(&vt, LirType::Obj(name) if self.module.interface_index.contains_key(name));
                match Self::static_type_name(self.module, &vt) {
                    Some(name) if !dynamic => {
                        self.emit(Instr::Const {
                            span,
                            dst,
                            lit: Lit::Str(std::sync::Arc::from(name)),
                        });
                    }
                    _ => {
                        self.emit(Instr::Call(Box::new(CallData {
                            span,
                            dsts: vec![dst],
                            err: None,
                            target: CallTarget::Builtin("__rnx_typeof_any".into()),
                            args: vec![v],
                        })));
                    }
                }
                return Ok((dst, Simple::Other));
            }
            if short_name(n) == "UInt" {
                if args.len() != 1 {
                    return self.fail(self.err(Code::E108, format!("`{n}` takes 1 arg"), span));
                }
                let (v, _) = args.view(0).lower(self)?;
                let sty = self.func.locals[v as usize].clone();
                if !matches!(sty, LirType::I64 | LirType::U64) {
                    return self.fail(self.err(
                        Code::E108,
                        "`UInt(x)` needs an `Int` or `UInt` argument",
                        span,
                    ));
                }
                let dst = self.local(LirType::U64);
                self.emit_copy(dst, v, span);
                return Ok((dst, Simple::UInt));
            }
            if matches!(
                short_name(n),
                "Float" | "Float64" | "FastFloat" | "FastFloat64" | "Float32" | "FastFloat32" | "Int"
            ) {
                if args.len() != 1 {
                    return self.fail(self.err(Code::E108, format!("`{n}` takes 1 arg"), span));
                }
                let (v, _) = args.view(0).lower(self)?;
                let sty = self.func.locals[v as usize].clone();
                let want_float = short_name(n) != "Int";
                let want_ty = match short_name(n) {
                    "FastFloat" | "FastFloat64" => LirType::F64(FloatKind::Fast),
                    "FastFloat32" => LirType::F32(FloatKind::Fast),
                    "Float32" => LirType::F32(FloatKind::Strict),
                    "Int" => LirType::I64,
                    _ => LirType::F64(FloatKind::Strict),
                };
                let want_kind = match &want_ty {
                    LirType::F64(k) | LirType::F32(k) => *k,
                    _ => FloatKind::Strict,
                };
                match (&sty, want_float) {
                    (LirType::I64 | LirType::U64, true) => {
                        let dst = self.local(want_ty.clone());
                        self.emit(Instr::Convert {
                            span,
                            dst,
                            src: v,
                            kind: ConvertKind::IntToFloat(want_kind),
                        });
                        return Ok((dst, simple_of(&want_ty)));
                    }
                    (LirType::F64(_) | LirType::F32(_), false) => {
                        let dst = self.local(LirType::I64);
                        self.emit(Instr::Convert {
                            span,
                            dst,
                            src: v,
                            kind: ConvertKind::FloatToInt,
                        });
                        return Ok((dst, Simple::Int));
                    }
                    (LirType::I64 | LirType::U64, false) => {
                        let dst = self.local(LirType::I64);
                        self.emit_copy(dst, v, span);
                        return Ok((dst, Simple::Int));
                    }
                    (LirType::F64(_) | LirType::F32(_), true) => {
                        let dst = self.local(want_ty.clone());
                        let same_width = matches!(
                            (&sty, &want_ty),
                            (LirType::F32(_), LirType::F32(_)) | (LirType::F64(_), LirType::F64(_))
                        );
                        if same_width {
                            self.emit_copy(dst, v, span);
                        } else {
                            let kind = if matches!(sty, LirType::F32(_)) {
                                ConvertKind::F32ToF64
                            } else {
                                ConvertKind::F64ToF32
                            };
                            self.emit(Instr::Convert {
                                span,
                                dst,
                                src: v,
                                kind,
                            });
                        }
                        return Ok((dst, simple_of(&want_ty)));
                    }
                    _ => {
                        return self.fail(self.err(
                            Code::E108,
                            format!("`{n}` needs a numeric argument"),
                            span,
                        ));
                    }
                }
            }
            if let Some(id) = self.module.fn_index.get(n) {
                let id = *id;
                let (argv, seed) = self.resolve_call_args(id, args, span)?;
                return self.call_fn(id, targs, argv, &seed, span);
            }
            if let Some(fid) = self.module.foreign_index.get(n).copied() {
                return self.call_foreign(fid, args, span);
            }
            if n == "assert" {
                if args.len() != 2 {
                    return self.fail(self.err(
                        Code::E108,
                        "`assert` takes a condition and a message",
                        span,
                    ));
                }
                let (c, _) = args.view(0).lower(self)?;
                if self.func.locals[c as usize] != LirType::Bool {
                    return self.fail(self.err(
                        Code::E108,
                        "`assert` condition must be a Bool",
                        args.view(0).span(),
                    ));
                }
                let (m, _) = args.view(1).lower(self)?;
                if self.func.locals[m as usize] != LirType::Str {
                    return self.fail(self.err(
                        Code::E108,
                        "`assert` message must be a Str",
                        args.view(1).span(),
                    ));
                }
                self.emit(Instr::Call(Box::new(CallData {
                    span,
                    dsts: vec![],
                    err: None,
                    target: CallTarget::Builtin("assert".into()),
                    args: vec![c, m],
                })));
                let dst = self.local(LirType::Null);
                self.emit(Instr::Const {
                    span,
                    dst,
                    lit: Lit::Null,
                });
                return Ok((dst, Simple::Other));
            }
            if n == "__testCheck" {
                if !args.is_empty() {
                    return self.fail(self.err(
                        Code::E108,
                        "`__testCheck` takes no args",
                        span,
                    ));
                }
                let dst = self.local(LirType::Bool);
                self.emit(Instr::Call(Box::new(CallData {
                    span,
                    dsts: vec![dst],
                    err: None,
                    target: CallTarget::Builtin("__testCheck".into()),
                    args: Vec::new(),
                })));
                return Ok((dst, Simple::Other));
            }
            if n == "__rnx_test_event" {
                if args.len() != 5 {
                    return self.fail(self.err(
                        Code::E108,
                        "`__rnx_test_event` takes 5 args",
                        span,
                    ));
                }
                let mut argv = Vec::with_capacity(5);
                for i in 0..5 {
                    let a = args.view(i);
                    let (v, _) = a.lower(self)?;
                    let want = if i == 3 { LirType::I64 } else { LirType::Str };
                    if self.func.locals[v as usize] != want {
                        return self.fail(self.err(
                            Code::E108,
                            "`__rnx_test_event` argument has the wrong type",
                            a.span(),
                        ));
                    }
                    argv.push(v);
                }
                self.emit(Instr::Call(Box::new(CallData {
                    span,
                    dsts: vec![],
                    err: None,
                    target: CallTarget::Builtin("__rnx_test_event".into()),
                    args: argv,
                })));
                let dst = self.local(LirType::Null);
                self.emit(Instr::Const {
                    span,
                    dst,
                    lit: Lit::Null,
                });
                return Ok((dst, Simple::Other));
            }
            if n == "Thread" || n == "std.sync.Thread" {
                return self.fail(self.err(
                    Code::E108,
                    "use `Thread.spawn(fn_name)`",
                    callee_span,
                ));
            }
            let n: &str = self
                .runtime_alias
                .get(n)
                .map(String::as_str)
                .unwrap_or(n);
            if n == "__rnx_clock_mono" {
                if !args.is_empty() {
                    return self.fail(self.err(
                        Code::E108,
                        "`__rnx_clock_mono` takes no args",
                        span,
                    ));
                }
                let dst = self.local(LirType::I64);
                self.emit(Instr::Call(Box::new(CallData {
                    span,
                    dsts: vec![dst],
                    err: None,
                    target: CallTarget::Builtin("__rnx_clock_mono".into()),
                    args: Vec::new(),
                })));
                return Ok((dst, Simple::Int));
            }
            if let Some(arity) = math_arity(n) {
                if args.len() != arity {
                    return self.fail(self.err(
                        Code::E108,
                        format!("`{n}` takes {arity} args"),
                        span,
                    ));
                }
                let mut argv = Vec::with_capacity(arity);
                for i in 0..args.len() {
            let a = args.view(i);
                    let v = a.lower(self)?.0;
                    match self.func.locals[v as usize].clone() {
                        LirType::I64 => {
                            let dst = self.local(LirType::F64(FloatKind::Strict));
                            self.emit(Instr::Convert {
                                span,
                                dst,
                                src: v,
                                kind: ConvertKind::IntToFloat(FloatKind::Strict),
                            });
                            argv.push(dst);
                        }
                        LirType::F64(_) => argv.push(v),
                        LirType::F32(_) => {
                            let dst = self.local(LirType::F64(FloatKind::Strict));
                            self.emit(Instr::Convert {
                                span,
                                dst,
                                src: v,
                                kind: ConvertKind::F32ToF64,
                            });
                            argv.push(dst);
                        }
                        _ => {
                            return self.fail(self.err(
                                Code::E108,
                                format!("`{n}` needs float args"),
                                a.span(),
                            ));
                        }
                    }
                }
                let dst = self.local(LirType::F64(FloatKind::Strict));
                self.emit(Instr::Call(Box::new(CallData {
                    span,
                    dsts: vec![dst],
                    err: None,
                    target: CallTarget::Builtin(n.into()),
                    args: argv,
                })));
                return Ok((dst, Simple::Strict));
            }
            if let Some((arity, ret, simple)) = intrin_sig(n) {
                if args.len() != arity {
                    return self.fail(self.err(
                        Code::E108,
                        format!("`{n}` takes {arity} args"),
                        span,
                    ));
                }
                let mut argv = Vec::with_capacity(arity);
                for i in 0..args.len() {
            let a = args.view(i);
                    argv.push(a.lower(self)?.0);
                }
                if ret == LirType::Null {
                    self.emit(Instr::Call(Box::new(CallData {
                        span,
                        dsts: vec![],
                        err: None,
                        target: CallTarget::Builtin(n.into()),
                        args: argv,
                    })));
                    let dst = self.local(LirType::Null);
                    self.emit(Instr::Const {
                        span,
                        dst,
                        lit: Lit::Null,
                    });
                    return Ok((dst, Simple::Other));
                }

                let dst = self.local(ret.clone());
                self.emit(Instr::Call(Box::new(CallData {
                    span,
                    dsts: vec![dst],
                    err: None,
                    target: CallTarget::Builtin(n.into()),
                    args: argv,
                })));
                return Ok((dst, simple));
            }
            self.fail(self.err(Code::E108, format!("unknown `{n}`"), callee_span))
    }

    pub(super) fn lower_call_member(
        &mut self,
        base: MemberBase<'ast>,
        callee_span: Span,
        field: &str,
        targs: &'ast [A::Type],
        args: &impl ArgList<'ast>,
        span: Span,
    ) -> Result<(Local, Simple), Diagnostic> {
            if matches!(&base, MemberBase::Ast(b) if matches!(b.node, A::Expr::Super)) {
                return self.lower_super_call(field, args, targs, span);
            }
            if let MemberBase::Ast(base_box) = &base {
                if let A::Expr::Ident(root) = &base_box.node {
                if &**root == "GenRef" || root.ends_with(".GenRef") {
                    return self.lower_genref(field, args, span);
                }
                if &**root == "Thread" || &**root == "std.sync.Thread" {
                    return self.lower_thread(field, args, span, &**root != "Thread");
                }
                if &**root == "ThreadPool" {
                    return self.lower_pool_init(field, args, span);
                }
                if &**root == "CPU" || root.ends_with(".CPU") {
                    return self.lower_cpu(field, args, span);
                }
                if &**root == "Interrupts" || root.ends_with(".Interrupts") {
                    return self.lower_hw("Interrupts", field, args, span);
                }
                if &**root == "Asm" || root.ends_with(".Asm") {
                    return self.lower_hw("Asm", field, args, span);
                }
                if &**root == "X86Asm" || root.ends_with(".X86Asm") {
                    return self.lower_hw("X86Asm", field, args, span);
                }
                if &**root == "A64Asm" || root.ends_with(".A64Asm") {
                    return self.lower_hw("A64Asm", field, args, span);
                }
                if &**root == "Ports" || root.ends_with(".Ports") {
                    return self.lower_hw("Ports", field, args, span);
                }
                if &**root == "SysRegs" || root.ends_with(".SysRegs") {
                    return self.lower_hw("SysRegs", field, args, span);
                }
                if &**root == "Msrs" || root.ends_with(".Msrs") {
                    return self.lower_hw("Msrs", field, args, span);
                }
                if &**root == "Cpuid" || root.ends_with(".Cpuid") {
                    return self.lower_hw("Cpuid", field, args, span);
                }
                if &**root == "Paging" || root.ends_with(".Paging") {
                    return self.lower_hw("Paging", field, args, span);
                }
                if &**root == "Cache" || root.ends_with(".Cache") {
                    return self.lower_hw("Cache", field, args, span);
                }
                if &**root == "Pointer" || root.ends_with(".Pointer") {
                    return self.lower_pointer_from_address(field, targs, args, span);
                }
                if let Some(kind) = vec_name(root) {
                    return self.lower_vec_static(kind, field, args, span);
                }
                if &**root == "Float"
                    || root.ends_with(".Float")
                    || &**root == "Float64"
                    || root.ends_with(".Float64")
                {
                    return self.lower_float_static(field, args, span, false);
                }
                if &**root == "Float32" || root.ends_with(".Float32") {
                    return self.lower_float_static(field, args, span, true);
                }
                if self.module.class_index.contains_key(&**root) {
                    if (field == "parse" || field == "decode")
                        && !targs.is_empty()
                        && short_name(root) == "JSON"
                    {
                        return self.lower_json_parse_typed(args, targs, span);
                    }
                    let q = format!("{root}.{field}");
                    if let Some(id) = self.module.fn_index.get(q.as_str()).copied() {
                        let needs_resolve = args.any_named()
                            || self
                                .param_info
                                .get(&q)
                                .map(|p| p.iter().any(|(_, d)| d.is_some()))
                                .unwrap_or(false);
                        if needs_resolve {
                            let (rv, seed) = self.resolve_call_args(id, args, span)?;
                            return self.call_fn(id, targs, rv, &seed, span);
                        }
                        let pmap: &'a BTreeMap<String, Vec<(String, A::Type)>> =
                            self.param_tys;
                        let ptys = pmap.get(&q);
                        let mut argv = Vec::with_capacity(args.len());
                        for i in 0..args.len() {
                let a = args.view(i);
                            match ptys.and_then(|v| v.get(i)) {
                                Some((_, d)) => {
                                    argv.push(a.lower_declared(self, Some(d))?.0)
                                }
                                None => {
                                    argv.push(a.lower(self)?.0)
                                }
                            }
                        }
                        return self.call_fn(id, targs, argv, &BTreeMap::new(), span);
                    }
                    if self.lookup(root).is_none()
                        && !self.mod_consts.contains_key(&**root)
                        && self.enum_by_name(root).is_none()
                    {
                        // Member carries no span of its own; recover it only on an exact fit.
                        let member_start = base_box.span.end + 1;
                        let member_span =
                            if callee_span.end == member_start + field.len() as u32 {
                                Span {
                                    start: member_start,
                                    end: callee_span.end,
                                }
                            } else {
                                span
                            };
                        return self.fail(self.err(
                            Code::E108,
                            format!("unknown member `{field}` in `{}`", short_name(root)),
                            member_span,
                        ));
                    }
                }
                if let Some(enu) = self.enum_by_name(root) {
                    let vi =
                        *self.module.enums[enu]
                            .variant_index
                            .get(field)
                            .ok_or_else(|| {
                                self.err(
                                    Code::E108,
                                    format!("unknown variant `{root}.{field}`"),
                                    span,
                                )
                            })?;
                    return self.lower_enum_construct(enu, vi, targs, args, span);
                    }
                }
            }
        let (obj, _) = match &base {
            MemberBase::Ast(b) => self.lower_expr(&b.node, b.span)?,
            MemberBase::Synth(o, _, _) => (*o, Simple::Other),
        };
            let ty = self.func.locals[obj as usize].clone();
            if let Some(nskey) = super::ns_key_of_ty(&ty) {
                let q = format!("{nskey}.{field}");
                if let Some(id) = self.module.fn_index.get(q.as_str()).copied() {
                    let needs_resolve = args.any_named()
                        || self
                            .param_info
                            .get(&q)
                            .map(|p| p.iter().any(|(_, d)| d.is_some()))
                            .unwrap_or(false);
                    if needs_resolve {
                        let (rv, seed) = self.resolve_call_args(id, args, span)?;
                        return self.call_fn(id, targs, rv, &seed, span);
                    }
                    let pmap: &'a BTreeMap<String, Vec<(String, A::Type)>> = self.param_tys;
                    let ptys = pmap.get(&q);
                    let mut argv = Vec::with_capacity(args.len());
                    for i in 0..args.len() {
                let a = args.view(i);
                        match ptys.and_then(|v| v.get(i)) {
                            Some((_, d)) => argv.push(a.lower_declared(self, Some(d))?.0),
                            None => argv.push(a.lower(self)?.0),
                        }
                    }
                    return self.call_fn(id, targs, argv, &BTreeMap::new(), span);
                }
                return self.fail(self.err(
                    Code::E108,
                    format!("unknown member `{field}` on module namespace"),
                    span,
                ));
            }
            if let Some(rec) = self.records.get(&obj).cloned() {
                if let Some((_, fl)) = rec.iter().find(|(n, _)| *n == field) {
                    let fl = *fl;
                    if matches!(self.func.locals[fl as usize], LirType::Closure) {
                        if args.any_named() {
                            return self.fail(self.err(
                                Code::E108,
                                "named arguments need a directly named function or method",
                                span,
                            ));
                        }
                        let mut argv = Vec::with_capacity(args.len());
                        for i in 0..args.len() {
                let a = args.view(i);
                            argv.push(a.lower(self)?.0);
                        }
                        let dst = self.emit_value_call(fl, argv, span);
                        return Ok((dst, Simple::Other));
                    }
                }
            }
            if matches!(ty, LirType::Pool) {
                return self.lower_pool_method(obj, field, args, span);
            }
            if let LirType::Pointer(inner) = &ty {
                if matches!(
                    field,
                    "read"
                        | "readVolatile"
                        | "write"
                        | "writeVolatile"
                        | "atomicLoad"
                        | "atomicStore"
                        | "atomicFetchAdd"
                        | "atomicCas"
                ) {
                    return self.lower_pointer_method(
                        obj,
                        inner.as_ref().clone(),
                        field,
                        args,
                        span,
                    );
                }
            }
            let hof_hint = match &ty {
                LirType::Array(elem)
                    if (field == "map" || field == "filter") && args.len() == 1 =>
                {
                    match args.view(0).node() {
                        Some(A::Expr::Closure { params, .. })
                            if params.iter().all(|p| p.ty.is_none()) =>
                        {
                            Some(vec![elem.as_ref().clone()])
                        }
                        _ => None,
                    }
                }
                _ => None,
            };
            let pushed = hof_hint.is_some();
            if let Some(h) = hof_hint {
                self.closure_hints.push(h);
            }
            let ext_hint = self.ext_hint_target(&ty, field);
            let positional_ext = ext_hint.as_ref().is_some_and(|(mname, _)| {
                args.all_positional()
                    && !self
                        .param_info
                        .get(mname)
                        .is_some_and(|p| p.iter().any(|(_, d)| d.is_some()))
            });
            let mut prefix: Vec<(A::Type, LirType)> = Vec::new();
            if positional_ext {
                if let Some((mname, _)) = ext_hint.as_ref() {
                    if let Some(self_ty) = self.ext_self.get(mname) {
                        prefix.push((self_ty.clone(), ty.clone()));
                    }
                }
            }
            let mut argv = Vec::with_capacity(args.len());
            let method_tys: Vec<A::Type> = if args.any_named() {
                Vec::new()
            } else {
                match &ty {
                    LirType::Obj(name) => self
                        .module
                        .class_index
                        .get(&**name)
                        .and_then(|ci| self.module.classes[*ci].methods.get(field))
                        .map(|r| {
                            let mname = self.module.functions[r.id].name.clone();
                            self.param_tys
                                .get(&*mname)
                                .map(|v| v.iter().map(|(_, t)| t.clone()).collect())
                                .unwrap_or_default()
                        })
                        .unwrap_or_default(),
                    _ => Vec::new(),
                }
            };
            for i in 0..args.len() {
                let a = args.view(i);
                let mut hint: Option<Vec<LirType>> = None;
                if positional_ext {
                    if let Some((mname, _)) = ext_hint.as_ref() {
                        if let Some(A::Expr::Closure { params, .. }) = a.node() {
                            if params.iter().all(|p| p.ty.is_none()) {
                                hint = self.ext_closure_hint(mname, i, &prefix);
                            }
                        }
                    }
                }
                let pushed_hint = hint.is_some();
                if let Some(h) = hint {
                    self.closure_hints.push(h);
                }
                let v = match method_tys.get(i) {
                    Some(d) => a.lower_declared(self, Some(d))?.0,
                    None => a.lower(self)?.0,
                };
                if pushed_hint {
                    self.closure_hints.pop();
                }
                if positional_ext {
                    if let Some((mname, _)) = ext_hint.as_ref() {
                        let actual = self
                            .func
                            .locals
                            .get(v as usize)
                            .cloned()
                            .unwrap_or(LirType::Any);
                        let decl = self
                            .param_tys
                            .get(mname)
                            .and_then(|tys| tys.get(i))
                            .map(|(_, t)| t.clone())
                            .unwrap_or_else(|| A::Type::named("Any"));
                        prefix.push((decl, actual));
                    }
                }
                argv.push(v);
            }
            if pushed {
                self.closure_hints.pop();
            }
            if let LirType::Obj(name) = &ty {
                if name.rsplit('.').next() == Some("Channel") && field == "send" {
                    return self.lower_channel_send(obj, argv, span, name.to_string());
                }
            }
            if matches!(ty, LirType::Vec4f | LirType::Vec4i) {
                return self.lower_vec_method(obj, ty, field, argv, span);
            }
            if let LirType::Obj(name) = &ty {
                if let Some(ci) = self.module.class_index.get(&**name) {
                    let ci = *ci;
                    if self.module.classes[ci].methods.contains_key(field) {
                        let mid = self.check_method(ci, field, span)?;
                        let mname = self.module.functions[mid].name.clone();
                        let needs_resolve = args.any_named()
                            || self
                                .param_info
                                .get(&*mname)
                                .map(|p| p.iter().any(|(_, d)| d.is_some()))
                                .unwrap_or(false);
                        let mut full = vec![obj];
                        let mut seed = BTreeMap::new();
                        if needs_resolve {
                            let (rv, rs) = self.resolve_call_args(mid, args, span)?;
                            full.extend(rv);
                            seed = rs;
                        } else {
                            full.extend(argv);
                        }
                        let recv = match &base {
                            MemberBase::Ast(b) => match &b.node {
                                A::Expr::Ident(n) => Some(n.to_string()),
                                _ => None,
                            },
                            MemberBase::Synth(_, rn, _) => Some(rn.to_string()),
                        };
                        let cls = self.module.classes[ci].name.clone();
                        let slf0 = full.first().copied();
                        let (got, s) = self.call_fn_ex(mid, targs, full, &seed, span, slf0)?;
                        let recv_targs = self.local_targs.get(&obj).cloned().or_else(|| {
                            recv.as_ref().and_then(|n| self.var_targs.get(n).cloned())
                        });
                        if let Some(n) = recv {
                            if let Some(pt) = self.recv_opt_payload(&n, &mname, &cls) {
                                self.precise.insert(got, pt);
                            }
                        }
                        if let Some(targs) = recv_targs {
                            if let Some(want) = self.array_ret_targs(&targs, &mname, &cls) {
                                let have = self
                                    .func
                                    .locals
                                    .get(got as usize)
                                    .cloned()
                                    .unwrap_or(LirType::Any);
                                if let (LirType::Array(have), LirType::Array(want)) =
                                    (&have, &want)
                                {
                                    if matches!(**have, LirType::Any)
                                        && !matches!(**want, LirType::Any)
                                    {
                                        if Self::array_boxed_elem(want) {
                                            let out = self.erase_any_array(got, want, span);
                                            return Ok((out, s));
                                        }
                                        self.func.locals[got as usize] =
                                            LirType::Array(want.clone());
                                        return Ok((got, s));
                                    }
                                }
                            }
                        }
                        return Ok((got, s));
                    }
                    if self.module.classes[ci].field_index.contains_key(field)
                        && matches!(
                            self.module.classes[ci].fields
                                [self.module.classes[ci].field_index[field]]
                                .ty,
                            LirType::Closure
                        )
                    {
                        if args.any_named() {
                            return self.fail(self.err(
                                Code::E108,
                                "named arguments need a directly named function or method",
                                span,
                            ));
                        }
                        let fi = self.check_field(ci, field, span)?;
                        let fl = self.local(LirType::Closure);
                        self.emit(Instr::GetField {
                            span,
                            dst: fl,
                            obj,
                            field: fi,
                        });
                        let dst = self.emit_value_call(fl, argv, span);
                        return Ok((dst, Simple::Other));
                    }
                }
                if let Some(ii) = self.module.interface_index.get(&**name).copied() {
                    return self.lower_iface_call(obj, ii, field, args, targs, span);
                }
            }
            if let LirType::Enum(ei) = &ty {
                let ename = self
                    .module
                    .enums
                    .get(*ei)
                    .map(|d| &*d.name)
                    .unwrap_or("");
                if &*ename == "std.prelude.Result" {
                    return self
                        .lower_prelude_enum_method(obj, *ei, ename, field, args, argv, span);
                }
            }
            if matches!(ty, LirType::Any) {
                if matches!(
                    field,
                    "isOk" | "isErr" | "unwrap" | "unwrapOr" | "map"
                ) {
                    if let Some(ei) = self.module.enum_index.get("std.prelude.Result").copied()
                    {
                        let ename = self
                            .module
                            .enums
                            .get(ei)
                            .map(|d| d.name.clone())
                            .unwrap_or_default();
                        return self.lower_prelude_enum_method(
                            obj, ei, &ename, field, args, argv, span,
                        );
                    }
                }
            }
            if let LirType::GenRef(class) = &ty {
                if field == "get" {
                    let out = class.clone().map(LirType::Obj).unwrap_or(LirType::Any);
                    let dst = self.local(out);
                    self.emit(Instr::GenRefGet {
                        span,
                        dst,
                        gref: obj,
                    });
                    return Ok((dst, Simple::Other));
                }
            }
            if field == "asFast" || field == "asStrict" {
                if !args.is_empty() {
                    return self.fail(self.err(
                        Code::E108,
                        format!("`{field}` takes no args"),
                        span,
                    ));
                }
                let want = if field == "asFast" {
                    FloatKind::Fast
                } else {
                    FloatKind::Strict
                };
                match &ty {
                    LirType::F64(_) | LirType::F32(_) => {
                        let dst_ty = match ty {
                            LirType::F32(_) => LirType::F32(want),
                            _ => LirType::F64(want),
                        };
                        let dst = self.local(dst_ty.clone());
                        self.emit_copy(dst, obj, span);
                        return Ok((dst, simple_of(&dst_ty)));
                    }
                    _ => {
                        return self.fail(self.err(
                            Code::E108,
                            format!("`{field}` needs a Float receiver"),
                            span,
                        ));
                    }
                }
            }
            if field == "stride" {
                if let Some((rlo, rhi, rincl, _)) = self.ranges.get(&obj).cloned() {
                    if args.len() != 1 {
                        return self.fail(self.err(Code::E108, "`stride` takes 1 arg", span));
                    }
                    let sv = argv
                        .first()
                        .copied()
                        .ok_or_else(|| self.err(Code::E108, "`stride` takes 1 arg", span))?;
                    self.deny_tuple(sv, "in `stride`", args.view(0).span())?;
                    let st = self.func.locals[sv as usize].clone();
                    let step = match st {
                        LirType::I64 => sv,
                        LirType::Any => self.unbox_to_int(sv, args.view(0).span()),
                        _ => {
                            return self.fail(self.err(
                                Code::E108,
                                "`stride` needs an Int step",
                                args.view(0).span(),
                            ));
                        }
                    };
                    let marker = self.local(LirType::Range);
                    self.ranges.insert(marker, (rlo, rhi, rincl, step));
                    return Ok((marker, Simple::Other));
                }
            }
            if matches!(ty, LirType::Array(_)) && field == "push" {
                if args.len() != 1 {
                    return self.fail(self.err(Code::E108, "`push` takes 1 arg", span));
                }
                let v = argv
                    .first()
                    .copied()
                    .ok_or_else(|| self.err(Code::E108, "`push` takes 1 arg", span))?;
                let es = self.elem_size_of(obj);
                let slot = match self.func.locals.get(obj as usize) {
                    Some(LirType::Array(inner)) => (**inner).clone(),
                    _ => LirType::Any,
                };
                self.deny_tuple(v, "in an array push", args.view(0).span())?;
                let v = self.coerce_to_slot(v, &slot, args.view(0).span());
                self.emit(Instr::ArrayPush {
                    span,
                    arr: obj,
                    value: v,
                    elem_size: es,
                });
                let dst = self.local(LirType::Null);
                self.emit(Instr::Const {
                    span,
                    dst,
                    lit: Lit::Null,
                });
                return Ok((dst, Simple::Other));
            }
            if matches!(ty, LirType::Str) {
                if let Some(eid) = self.find_extension(&ty, field) {
                    return self.lower_ext_call(eid, obj, args, &argv, targs, span);
                }
                return self.lower_string_method(obj, field, argv, span);
            }
            if let LirType::Array(elem) = &ty {
                if let Some(eid) = self.find_extension(&ty, field) {
                    return self.lower_ext_call(eid, obj, args, &argv, targs, span);
                }
                return self.lower_array_method(
                    obj,
                    elem.as_ref().clone(),
                    field,
                    args,
                    argv,
                    span,
                );
            }
            if matches!(
                ty,
                LirType::I64 | LirType::U64 | LirType::F64(_) | LirType::F32(_) | LirType::Bool
            ) {
                if let Some(eid) = self.find_extension(&ty, field) {
                    return self.lower_ext_call(eid, obj, args, &argv, targs, span);
                }
                if matches!(ty, LirType::I64) && field == "join" {
                    if !args.is_empty() {
                        return self.fail(self.err(Code::E108, "`join` takes no args", span));
                    }
                    return self.lower_handle_result(
                        obj,
                        "__rnx_thread_join_val",
                        "__rnx_thread_join_err",
                        span,
                    );
                }
                return self.lower_prim_method(obj, &ty.clone(), field, argv, span);
            }
            if matches!(ty, LirType::Pointer(_)) && field == "join" {
                if !args.is_empty() {
                    return self.fail(self.err(Code::E108, "`join` takes no args", span));
                }
                return self.lower_handle_result(
                    obj,
                    "__rnx_task_await_val",
                    "__rnx_task_await_err",
                    span,
                );
            }
            if matches!(ty, LirType::Pointer(_)) && field == "await" {
                return self.fail(self.err(
                    Code::E108,
                    "`task.await()` was renamed to `task.join()`; `await` is only a keyword for `Promise<T>`",
                    span,
                ));
            }
            if let Some(eid) = self.find_extension(&ty, field) {
                return self.lower_ext_call(eid, obj, args, &argv, targs, span);
            }
            let dst = self.local(LirType::Any);
            self.emit(Instr::Call(Box::new(CallData {
                span,
                dsts: vec![dst],
                err: None,
                target: CallTarget::Dyn {
                    obj,
                    method: Arc::from(field),
                },
                args: argv,
            })));
            Ok((dst, Simple::Other))
    }
    pub(super) fn try_lower_implicit(
        &mut self,
        ei: usize,
        value: &'ast A::Spanned<A::Expr>,
    ) -> Result<Option<(Local, Simple)>, Diagnostic> {
        self.try_lower_expected_enum(ei, value)
    }

    fn variant_name_free(&self, name: &str) -> bool {
        self.lookup(name).is_none()
            && !self.module.fn_index.contains_key(name)
            && !self.module.class_index.contains_key(name)
            && !self.module.interface_index.contains_key(name)
            && !self.module.enum_index.contains_key(name)
            && !self.module.enums.iter().any(|e| &*e.name == name)
    }

    pub(super) fn try_lower_expected_enum(
        &mut self,
        ei: usize,
        value: &'ast A::Spanned<A::Expr>,
    ) -> Result<Option<(Local, Simple)>, Diagnostic> {
        let unit = |this: &mut Self, vname: &str| -> Result<Option<(Local, Simple)>, Diagnostic> {
            if this.module.enums[ei].variant_index.get(vname).is_none() {
                return Ok(None);
            }
            let vi = this.module.enums[ei].variant_index[vname];
            let arity = this.module.enums[ei].variants[vi].payload.len();
            if arity != 0 {
                return this.fail(this.err(
                    Code::E108,
                    format!("variant `{vname}` takes {arity} payload args, use `{vname}(...)`"),
                    value.span,
                ));
            }
            let dst = this.local(LirType::Enum(ei));
            this.emit(Instr::EnumNew {
                span: value.span,
                dst,
                enu: ei,
                variant: vi,
                payload: Vec::new(),
            });
            Ok(Some((dst, Simple::Other)))
        };

        match &value.node {
            A::Expr::ImplicitMember(path) => {
                let vname = path.last().cloned().unwrap_or_default();
                if !self.module.enums[ei].variant_index.contains_key(&*vname) {
                    return Err(self.unknown_variant(&vname, value.span));
                }
                unit(self, &vname)
            }
            A::Expr::Ident(name) if self.variant_name_free(name) => unit(self, name),
            A::Expr::Call {
                callee,
                args: pargs,
                trailing: None,
                ..
            } => {
                let (vname, implicit) = match &callee.node {
                    A::Expr::ImplicitMember(path) => {
                        (path.last().map(|p| p.to_string()).unwrap_or_default(), true)
                    }
                    A::Expr::Ident(name) if self.variant_name_free(name) => (name.to_string(), false),
                    _ => return Ok(None),
                };
                if !self.module.enums[ei].variant_index.contains_key(&*vname) {
                    if implicit {
                        return Err(self.unknown_variant(&vname, value.span));
                    }
                    return Ok(None);
                }
                let vi = self.module.enums[ei].variant_index[vname.as_str()];
                self.lower_enum_construct(ei, vi, &[], &pargs, value.span)
                    .map(Some)
            }
            _ => Ok(None),
        }
    }

    pub(super) fn lower_arg_with_slot(
        &mut self,
        slot: &LirType,
        value: &'ast A::Spanned<A::Expr>,
    ) -> Result<(Local, Simple), Diagnostic> {
        if let LirType::Enum(ei) = slot {
            if let Some(v) = self.try_lower_implicit(*ei, value)? {
                return Ok(v);
            }
        }
        self.lower_expr(&value.node, value.span)
    }

    pub(super) fn lower_value_arg(
        &mut self,
        declared: Option<&A::Type>,
        value: &'ast A::Spanned<A::Expr>,
    ) -> Result<(Local, Simple), Diagnostic> {
        match declared {
            Some(d) => {
                let slot = self.resolve_here(d);
                if matches!(&slot, LirType::Array(inner) if matches!(**inner, LirType::Any))
                    && matches!(value.node, A::Expr::Array(_) | A::Expr::Bytes(_))
                {
                    let prev = self.array_elem_hint.replace(LirType::Any);
                    let out = self.lower_expr(&value.node, value.span);
                    self.array_elem_hint = prev;
                    return out;
                }
                self.lower_arg_with_slot(&slot, value)
            }
            None => self.lower_expr(&value.node, value.span),
        }
    }

    pub(super) fn lower_call_arg(
        &mut self,
        declared: Option<&A::Type>,
        arg: &'ast A::CallArg,
    ) -> Result<(Local, Simple), Diagnostic> {
        self.lower_value_arg(declared, &arg.value)
    }

    pub(super) fn resolve_call_args(
        &mut self,
        id: usize,
        args: &impl ArgList<'ast>,
        span: Span,
    ) -> Result<(Vec<Local>, BTreeMap<String, LirType>), Diagnostic> {
        let fname = self.module.functions[id].name.clone();
        let imap: &'a BTreeMap<String, Vec<(String, Option<&'ast A::Spanned<A::Expr>>)>> =
            self.param_info;
        let info: &'a [(String, Option<&'ast A::Spanned<A::Expr>>)] =
            imap.get(&*fname).map(|v| v.as_slice()).unwrap_or(&[]);
        let pmap: &'a BTreeMap<String, Vec<(String, A::Type)>> = self.param_tys;
        let ptys = pmap.get(&*fname);
        if args.all_positional() && info.iter().all(|(_, d)| d.is_none()) {
            let mut argv = Vec::with_capacity(args.len());
            let mut prefix: Vec<(A::Type, LirType)> = Vec::new();
            let mut seed: BTreeMap<String, LirType> = BTreeMap::new();
            for i in 0..args.len() {
            let a = args.view(i);
                let erase = ptys
                    .and_then(|v| v.get(i))
                    .is_some_and(|(_, d)| self.erases_generic_ret(&fname, d));
                let hint = match a.node() {
                    Some(A::Expr::Closure { params, body, .. }) => {
                        let h = self.closure_hint_for(&fname, i, &prefix);
                        if let Some(ref h) = h {
                            for (k, v) in self.closure_ret_seed(&fname, params, body, h, &prefix) {
                                seed.insert(k, v);
                            }
                        }
                        h
                    }
                    _ => None,
                };
                let pushed = hint.is_some();
                if let Some(h) = hint {
                    self.closure_hints.push(h);
                    self.closure_erase_ret.push(erase);
                }
                let v = match ptys.and_then(|v| v.get(i)) {
                    Some((_, d)) => a.lower_declared(self, Some(d))?.0,
                    None => a.lower(self)?.0,
                };
                if pushed {
                    self.closure_hints.pop();
                    self.closure_erase_ret.pop();
                }
                let actual = self
                    .func
                    .locals
                    .get(v as usize)
                    .cloned()
                    .unwrap_or(LirType::Any);
                let decl = ptys
                    .and_then(|v| v.get(i))
                    .map(|(_, t)| t.clone())
                    .unwrap_or_else(|| A::Type::named("Any"));
                prefix.push((decl, actual));
                argv.push(v);
            }
            return Ok((argv, seed));
        }
        let n = info.len();
        let mut seed: BTreeMap<String, LirType> = BTreeMap::new();
        let mut slots: Vec<Option<Local>> = vec![None; n];
        let mut pos = 0usize;
        let mut named_started = false;
        let mut given = 0usize;
        for i in 0..args.len() {
            let a = args.view(i);
            given += 1;
            if let Some(nm) = a.name() {
                named_started = true;
                let idx = info.iter().position(|(pn, _)| pn.as_str() == nm).ok_or_else(|| {
                    self.err(
                        Code::E108,
                        format!("unknown parameter `{nm}`"),
                        a.span(),
                    )
                })?;
                if slots[idx].is_some() {
                    return self.fail(self.err(
                        Code::E108,
                        format!("duplicate argument for parameter `{nm}`"),
                        a.span(),
                    ));
                }
                let erase = ptys
                    .and_then(|v| v.get(idx))
                    .is_some_and(|(_, d)| self.erases_generic_ret(&fname, d));
                let hint = match a.node() {
                    Some(A::Expr::Closure { params, body, .. }) => {
                        let h = self.closure_hint_for(&fname, idx, &[]);
                        if let Some(ref h) = h {
                            for (k, v) in self.closure_ret_seed(&fname, params, body, h, &[]) {
                                seed.insert(k, v);
                            }
                        }
                        h
                    }
                    _ => None,
                };
                let pushed = hint.is_some();
                if let Some(h) = hint {
                    self.closure_hints.push(h);
                    self.closure_erase_ret.push(erase);
                }
                let (v, _) = match ptys.and_then(|v| v.get(idx)) {
                    Some((_, d)) => a.lower_declared(self, Some(d))?,
                    None => a.lower(self)?,
                };
                if pushed {
                    self.closure_hints.pop();
                    self.closure_erase_ret.pop();
                }
                slots[idx] = Some(v);
            } else {
                if named_started {
                    return self.fail(self.err(
                        Code::E108,
                        "positional argument follows a named argument",
                        a.span(),
                    ));
                }
                while pos < n && slots[pos].is_some() {
                    pos += 1;
                }
                if pos >= n {
                    return self.fail(self.err(
                        Code::E108,
                        format!("call to `{fname}` takes {n} arguments but {given} were given"),
                        span,
                    ));
                }
                let erase = ptys
                    .and_then(|v| v.get(pos))
                    .is_some_and(|(_, d)| self.erases_generic_ret(&fname, d));
                let hint = match a.node() {
                    Some(A::Expr::Closure { params, body, .. }) => {
                        let h = self.closure_hint_for(&fname, pos, &[]);
                        if let Some(ref h) = h {
                            for (k, v) in self.closure_ret_seed(&fname, params, body, h, &[]) {
                                seed.insert(k, v);
                            }
                        }
                        h
                    }
                    _ => None,
                };
                let pushed = hint.is_some();
                if let Some(h) = hint {
                    self.closure_hints.push(h);
                    self.closure_erase_ret.push(erase);
                }
                let (v, _) = match ptys.and_then(|v| v.get(pos)) {
                    Some((_, d)) => a.lower_declared(self, Some(d))?,
                    None => a.lower(self)?,
                };
                if pushed {
                    self.closure_hints.pop();
                    self.closure_erase_ret.pop();
                }
                slots[pos] = Some(v);
                pos += 1;
            }
        }
        let mut argv = Vec::with_capacity(n);
        for (i, (pn, dflt)) in info.iter().enumerate() {
            match slots[i] {
                Some(v) => argv.push(v),
                None => match dflt {
                    Some(d) => {
                        let (v, _) = self.lower_expr(&d.node, d.span)?;
                        argv.push(v);
                    }
                    None => {
                        return self.fail(self.err(
                            Code::E108,
                            format!("missing argument for parameter `{pn}`"),
                            span,
                        ));
                    }
                },
            }
        }
        Ok((argv, seed))
    }
    pub(super) fn unify_generic(
        &self,
        tparams: &[String],
        declared: &'ast A::Type,
        actual: &LirType,
        subst: &mut BTreeMap<String, LirType>,
    ) -> Result<(), String> {
        if declared.fn_sig.is_none()
            && declared.args.is_empty()
            && declared.tuple.is_empty()
            && declared.path.len() == 1
        {
            let n = &declared.path[0];
            if tparams.iter().any(|p| *p == **n) {
                match subst.get(&**n) {
                    Some(prev) if prev != actual => {
                        if matches!(actual, LirType::Any | LirType::Null) {
                            return Ok(());
                        }
                        if matches!(prev, LirType::Null) {
                            subst.insert(n.to_string(), actual.clone());
                            return Ok(());
                        }
                        return Err(format!("conflicting types for `{n}`"));
                    }
                    Some(_) => return Ok(()),
                    None => {
                        subst.insert(n.to_string(), actual.clone());
                        return Ok(());
                    }
                }
            }
        }
        if !declared.tuple.is_empty() {
            if let LirType::Tuple(tys) = actual {
                if tys.len() != declared.tuple.len() {
                    return Err("tuple arity does not match".to_string());
                }
                for (dt, at) in declared.tuple.iter().zip(tys.iter()) {
                    self.unify_generic(tparams, dt, at, subst)?;
                }
                return Ok(());
            }
            return Ok(());
        }
        if let Some(first) = declared.path.first() {
            if (&**first == "Array" || first.ends_with(".Array")) && !declared.args.is_empty() {
                if let LirType::Array(elem) = actual {
                    return self.unify_generic(tparams, &declared.args[0], elem, subst);
                }
                return Ok(());
            }
        }
        let d = resolve_ty(self.module, declared);
        if d == *actual || *actual == LirType::Any {
            return Ok(());
        }
        Err("argument type does not match parameter type".to_string())
    }

    pub(super) fn emit_array_syncs(&mut self, pairs: &[(Local, Local, LirType)], span: Span) {
        for (orig, copy, elem) in pairs {
            let tag = Self::any_box_tag(elem).unwrap_or(0);
            let tag_local = self.const_int(tag, span);
            let size_local = self.const_int(elem_size(elem) as i64, span);
            self.emit(Instr::Call(Box::new(CallData {
                span,
                dsts: vec![],
                err: None,
                target: CallTarget::Builtin("__rnx_array_sync_from_any".into()),
                args: vec![*orig, *copy, tag_local, size_local],
            })));
        }
    }
    pub(super) fn call_fn_ex(
        &mut self,
        id: usize,
        targs: &'ast [A::Type],
        argv: Vec<Local>,
        seed: &BTreeMap<String, LirType>,
        span: Span,
        self_arg: Option<Local>,
    ) -> Result<(Local, Simple), Diagnostic> {
        self.solve_generic(id, targs, &argv, seed, span)?;
        if self.module.functions[id].is_unsafe && self.unsafe_depth == 0 {
            return self.fail(self.err(
                Code::E201,
                format!(
                    "call to unsafe function `{}` needs `unsafe`",
                    self.module.functions[id].name
                ),
                span,
            ));
        }
        let throws = self.module.functions[id].throws;
        let module: &'a Module = self.module;
        let sig_len = module.functions[id].sig_params.len();
        let mut saw_tuple = matches!(module.functions[id].ret, LirType::Tuple(_))
            || matches!(module.functions[id].ret, LirType::Range)
            || module.functions[id]
                .sig_params
                .iter()
                .any(|p| matches!(p, LirType::Tuple(_) | LirType::Range));
        let mut grouped: Vec<Local> = Vec::with_capacity(argv.len());
        let fname = self.module.functions[id].name.clone();
        let pmap: &'a BTreeMap<String, Vec<(String, A::Type)>> = self.param_tys;
        let ptys = pmap.get(&*fname);
        if argv.len() != sig_len && saw_tuple {
            return self.fail(self.err(
                Code::E108,
                format!(
                    "call to `{}` takes {} arguments but {} were given",
                    self.module.functions[id].name,
                    sig_len,
                    argv.len()
                ),
                span,
            ));
        }
        if argv.len() == sig_len {
            for (i, a) in argv.iter().enumerate() {
                let pty: &'a LirType = &module.functions[id].sig_params[i];
                if matches!(pty, LirType::Tuple(_) | LirType::Range) {
                    saw_tuple = true;
                    let want_range = matches!(pty, LirType::Range);
                    let has_it = if want_range {
                        self.ranges.contains_key(a)
                    } else {
                        self.tuples.contains_key(a)
                    };
                    if !has_it {
                        return self.fail(self.err(
                            Code::E108,
                            if want_range {
                                "range parameter needs a range argument"
                            } else {
                                "tuple parameter needs a tuple argument"
                            },
                            span,
                        ));
                    }
                    let elems = self.expand_value(*a, span)?;
                    let slots = crate::instr::flat_sig(pty);
                    if elems.len() != slots.len() {
                        return self.fail(self.err(
                            Code::E108,
                            format!(
                                "tuple argument has {} values but the parameter needs {}",
                                elems.len(),
                                slots.len()
                            ),
                            span,
                        ));
                    }
                    for (el, st) in elems.into_iter().zip(slots.iter()) {
                        grouped.push(self.coerce_to_slot(el, st, span));
                    }
                } else {
                    self.deny_tuple(*a, "as a call argument", span)?;
                    let poff = usize::from(self.module.functions[id].method_self);
                    let generic_array = i
                        .checked_sub(poff)
                        .and_then(|k| ptys.and_then(|v| v.get(k)))
                        .is_some_and(|(_, d)| self.generic_array_param(&fname, d));
                    if Some(*a) != self_arg && !self.fresh_arrays.contains(a) && !generic_array {
                        let aty = self
                            .func
                            .locals
                            .get(*a as usize)
                            .cloned()
                            .unwrap_or(LirType::Any);
                        if let (LirType::Array(_), LirType::Array(_)) = (&aty, pty) {
                            self.check_array_view(
                                &aty,
                                pty,
                                false,
                                span,
                                &format!("argument {} of `{fname}`", grouped.len() + 1),
                            )?;
                        }
                    }
                    grouped.push(*a);
                }
            }
        } else {
            for a in argv.iter() {
                self.deny_tuple(*a, "as a call argument", span)?;
            }
            grouped = argv;
        }
        let params_len = module.functions[id].params.len();
        if saw_tuple && grouped.len() != params_len {
            return self.fail(self.err(
                Code::E108,
                format!(
                    "call to `{}` passes {} values but the signature needs {}",
                    self.module.functions[id].name,
                    grouped.len(),
                    params_len
                ),
                span,
            ));
        }
        let slots: &'a [LirType] = &module.functions[id].params;
        let mut sync_pairs: Vec<(Local, Local, LirType)> = Vec::new();
        let argv = grouped
            .into_iter()
            .enumerate()
            .map(|(i, a)| {
                let a0 = a;
                let slot_owned: LirType;
                let slot: &LirType = match slots.get(i) {
                    Some(s) => s,
                    None => {
                        slot_owned = LirType::Any;
                        &slot_owned
                    }
                };
                let r = if ptys.and_then(|v| v.get(i)).is_some_and(|(_, t)| nub_ty(t)) {
                    self.nub_arg(a, slot, span)
                } else if self.nub_has(a) && *slot == LirType::Any {
                    if self.nub_scope_has(a) {
                        self.nub_retain(a, span);
                    } else {
                        self.nub_unmark(a);
                    }
                    a
                } else {
                    let a = self.nub_use(a, span);
                    self.coerce_to_slot(a, slot, span)
                };
                if r != a0 && !self.fresh_arrays.contains(&a0) {
                    let from_ty = self.func.locals.get(a0 as usize).cloned();
                    if let (Some(LirType::Array(elem)), LirType::Array(want)) = (from_ty.as_ref(), slot)
                        && matches!(**want, LirType::Any)
                        && Self::array_boxed_elem(elem)
                    {
                        sync_pairs.push((a0, r, (**elem).clone()));
                    }
                }
                r
            })
            .collect::<Vec<_>>();
        if module.functions[id].ret == LirType::Void {
            self.emit_checked_call(id, &[], &argv, span)?;
            self.emit_array_syncs(&sync_pairs, span);
            let dst = self.local(LirType::Null);
            self.emit(Instr::Const {
                span,
                dst,
                lit: Lit::Null,
            });
            return Ok((dst, Simple::Other));
        }
        let is_tuple_ret = matches!(module.functions[id].ret, LirType::Tuple(_));
        let is_range_ret = matches!(module.functions[id].ret, LirType::Range);
        let dsts: Vec<Local> = if is_tuple_ret || is_range_ret {
            crate::instr::flat_sig(&module.functions[id].ret)
                .iter()
                .cloned()
                .map(|t| self.local(t))
                .collect()
        } else {
            vec![self.local(module.functions[id].ret.clone())]
        };
        if !is_tuple_ret && !is_range_ret {
            if let Some(targs) = self.ret_tys.get(&*fname).and_then(|t| self.type_targs(t)) {
                self.local_targs.insert(dsts[0], targs);
            }
        }
        if !is_tuple_ret && !is_range_ret && self.ret_tys.get(&*fname).is_some_and(|t| nub_ty(t)) {
            for d in dsts.iter() {
                self.nub_mark(*d);
            }
        }
        self.emit_checked_call(id, &dsts, &argv, span)?;
        self.emit_array_syncs(&sync_pairs, span);
        if is_tuple_ret {
            let marker = self.local(module.functions[id].ret.clone());
            self.tuples.insert(marker, dsts);
            return Ok((marker, Simple::Other));
        }
        if !is_range_ret {
            let rmap: &'a BTreeMap<String, A::Type> = self.ret_tys;
            let rt_opt: Option<&'a A::Type> = rmap.get(&*fname).or_else(|| {
                let short = short_name(&fname).to_string();
                rmap.get(&short)
            });
            if let Some(rt) = rt_opt {
                if let Some(arg) = result_payload_arg(&rt) {
                    let bare_param = arg.fn_sig.is_none()
                        && arg.args.is_empty()
                        && arg.tuple.is_empty()
                        && arg.path.len() == 1
                        && self
                            .generic_fns
                            .get(&*fname)
                            .map(|g| g.tparams.iter().any(|p| p.as_str() == &*arg.path[0]))
                            .or_else(|| {
                                let short = short_name(&fname).to_string();
                                self.generic_fns
                                    .get(&short)
                                    .map(|g| g.tparams.iter().any(|p| p.as_str() == &*arg.path[0]))
                            })
                            .unwrap_or(false);
                    if !bare_param {
                        let pt = self.resolve_here(arg);
                        if !matches!(pt, LirType::Any | LirType::Null)
                            && type_resolved(self.module, &pt)
                        {
                            for d in &dsts {
                                self.precise.insert(*d, pt.clone());
                            }
                        }
                    }
                }
                if let Some(arg) = result_err_arg(&rt) {
                    let bare_param = arg.fn_sig.is_none()
                        && arg.args.is_empty()
                        && arg.tuple.is_empty()
                        && arg.path.len() == 1
                        && self
                            .generic_fns
                            .get(&*fname)
                            .map(|g| g.tparams.iter().any(|p| p.as_str() == &*arg.path[0]))
                            .or_else(|| {
                                let short = short_name(&fname).to_string();
                                self.generic_fns
                                    .get(&short)
                                    .map(|g| g.tparams.iter().any(|p| p.as_str() == &*arg.path[0]))
                            })
                            .unwrap_or(false);
                    if !bare_param {
                        let pt = self.resolve_here(arg);
                        if !matches!(pt, LirType::Any | LirType::Null)
                            && type_resolved(self.module, &pt)
                        {
                            for d in &dsts {
                                self.precise_err.insert(*d, pt.clone());
                            }
                        }
                    }
                }
                let chain = self.result_chain(rt);
                if !chain.is_empty() {
                    for d in &dsts {
                        self.payload_chain.insert(*d, chain.clone());
                    }
                }
            }
        }
        if is_range_ret {
            let marker = self.local(LirType::Range);
            if let [lo, hi, incl, step] = dsts.as_slice() {
                self.ranges.insert(marker, (*lo, *hi, *incl, *step));
            }
            return Ok((marker, Simple::Other));
        }
        Ok((dsts[0], simple_of(&module.functions[id].ret)))
    }
    pub(super) fn emit_checked_call(
        &mut self,
        id: usize,
        dsts: &[Local],
        argv: &[Local],
        span: Span,
    ) -> Result<(), Diagnostic> {
        let throws = self.module.functions[id].throws;
        if throws {
            let err = self.local(LirType::Error);
            let target = self
                .catch_stack
                .iter()
                .rev()
                .find_map(|c| c.catch_bb.map(|bb| (bb, c.err_local, c.defer_depth)));
            if let Some((catch_bb, catch_bind, depth)) = target {
                let next = self.new_block();
                self.emit(Instr::Call(Box::new(CallData {
                    span,
                    dsts: dsts.to_vec(),
                    err: Some(err),
                    target: CallTarget::Fn(id),
                    args: argv.to_vec(),
                })));
                self.emit_run_defers(depth);
                let cur = self.current;
                self.set_term(Terminator::BrErr {
                    span,
                    err,
                    catch_bb,
                    catch_bind,
                    next_bb: next,
                    depth,
                });
                let _ = (cur, span);
                self.set_current(next);
            } else if self.throws_fn {
                let next = self.new_block();
                let prop = self.new_block();
                self.emit(Instr::Call(Box::new(CallData {
                    span,
                    dsts: dsts.to_vec(),
                    err: Some(err),
                    target: CallTarget::Fn(id),
                    args: argv.to_vec(),
                })));
                let bind = self.local(LirType::Error);
                self.set_term(Terminator::BrErr {
                    span,
                    err,
                    catch_bb: prop,
                    catch_bind: bind,
                    next_bb: next,
                    depth: self.defer_count,
                });
                self.set_current(prop);
                self.emit_run_defers(0);
                self.set_term(Terminator::Throw {
                    span,
                    src: bind,
                    catch: None,
                });
                self.set_current(next);
            } else {
                if !self.allows_uncaught_throw() {
                    let name = self.module.functions[id].name.clone();
                    let short = name.rsplit('.').next().unwrap_or(&*name);
                    return self.fail(
                        self.err(
                            Code::E108,
                            format!(
                                "call to throwing function `{short}` outside `try` needs a `throws` function signature"
                            ),
                            span,
                        )
                        .with_hint("wrap the call in `try`/`catch` or add `throws` to the enclosing function"),
                    );
                }
                self.emit(Instr::Call(Box::new(CallData {
                    span,
                    dsts: dsts.to_vec(),
                    err: Some(err),
                    target: CallTarget::Fn(id),
                    args: argv.to_vec(),
                })));
                let merge = self.new_block();
                let trap = self.new_block();
                let bind = self.local(LirType::Error);
                self.set_term(Terminator::BrErr {
                    span,
                    err,
                    catch_bb: trap,
                    catch_bind: bind,
                    next_bb: merge,
                    depth: self.defer_count,
                });
                self.set_current(trap);
                self.emit_run_defers(0);
                self.set_term(Terminator::Throw {
                    span,
                    src: bind,
                    catch: None,
                });
                self.set_current(merge);
            }
        } else {
            self.emit(Instr::Call(Box::new(CallData {
                span,
                dsts: dsts.to_vec(),
                err: None,
                target: CallTarget::Fn(id),
                args: argv.to_vec(),
            })));
        }
        Ok(())
    }
    pub(super) fn lower_map_literal(
        &mut self,
        entries: &'ast [A::MapEntry],
        span: Span,
    ) -> Result<(Local, Simple), Diagnostic> {
        let Some(ci) = self
            .module
            .class_index
            .iter()
            .filter(|(n, _)| short_name(n) == "Map")
            .map(|(_, ci)| *ci)
            .find(|ci| self.module.classes[*ci].field_index.contains_key("handle"))
        else {
            return self.fail(self.err(
                Code::E108,
                "map literals need `import { Map } from \"@std/collections\"`",
                span,
            ));
        };
        if &*self.module.classes[ci].name == "std.collections.Map" && !self.explicit_std_collections {
            return self.fail(self.err(
                Code::E108,
                "map literals need `import { Map } from \"@std/collections\"`",
                span,
            ));
        }
        let (cname, handle_field) = {
            let class = &self.module.classes[ci];
            (class.name.clone(), class.field_index["handle"])
        };
        let obj = self.local(LirType::Obj(cname.clone().into()));
        self.emit(Instr::ObjNew {
            span,
            dst: obj,
            class: ci,
            instance_size: instance_size(self.module.classes[ci].fields.len()),
        });
        let handle = self.local(LirType::I64);
        self.emit(Instr::Call(Box::new(CallData {
            span,
            dsts: vec![handle],
            err: None,
            target: CallTarget::Builtin("__rnx_gmap_new".into()),
            args: vec![],
        })));
        self.emit(Instr::SetField {
            span,
            obj,
            field: handle_field,
            value: handle,
        });
        for e in entries {
            let (key, v) = match e {
                A::MapEntry::Field(k, v) => (k, v),
                A::MapEntry::Spread(v) => {
                    return self.fail(self.err(
                        Code::E108,
                        "`...spread` in map literals is only supported in Project.config",
                        v.span,
                    ));
                }
            };
            let kl = self.local(LirType::Str);
            self.emit(Instr::Const {
                span,
                dst: kl,
                lit: Lit::Str(std::sync::Arc::from(key.clone())),
            });
            let kl = self.coerce_to_slot(kl, &LirType::Any, span);
            let (e, _) = self.lower_expr(&v.node, v.span)?;
            let e = self.coerce_to_slot(e, &LirType::Any, v.span);
            self.emit(Instr::Call(Box::new(CallData {
                span,
                dsts: vec![],
                err: None,
                target: CallTarget::Builtin("__rnx_gmap_set".into()),
                args: vec![handle, kl, e],
            })));
        }
        Ok((obj, Simple::Other))
    }
    pub(super) fn lower_new(
        &mut self,
        target: &str,
        args: &'ast [A::CallArg],
        span: Span,
    ) -> Result<(Local, Simple), Diagnostic> {
        if let Some(kind) = vec_name(target) {
            if self.module.class_index.contains_key(target) {
                return self.lower_vec_new(kind, &args, span);
            }
        }
        if let Some(ci) = self.module.class_index.get(target).copied() {
            if self.module.classes[ci].is_struct {
                return self.fail(
                    self.err(
                        Code::E108,
                        format!("`{target}` is a struct and cannot be built with `new`"),
                        span,
                    )
                    .with_hint(format!("construct it with `{target}(...)` directly")),
                );
            }
            return self.lower_construct(ci, &args, span);
        }
        if self.module.interface_index.contains_key(target)
            || self.module.interface_index.contains_key(short_name(target))
        {
            return self.fail(self.err(
                Code::E108,
                format!("cannot construct interface `{target}`"),
                span,
            ));
        }
        if self.variant_of(target).is_some() || self.module.enum_index.contains_key(target) {
            return self.fail(self.err(
                Code::E108,
                format!("cannot use `new` on enum `{target}`"),
                span,
            ));
        }
        self.fail(self.err(Code::E108, format!("unknown class `{target}`"), span))
    }
    pub(super) fn lower_enum_construct(
        &mut self,
        enu: usize,
        variant: usize,
        targs: &'ast [A::Type],
        args: &impl ArgList<'ast>,
        span: Span,
    ) -> Result<(Local, Simple), Diagnostic> {
        let want = self.module.enums[enu].variants[variant].payload.len();
        let vname = self.module.enums[enu].variants[variant].name.clone();
        if args.len() != want {
            return self.fail(self.err(
                Code::E108,
                format!(
                    "variant `{vname}` takes {want} payload args, got {}",
                    args.len()
                ),
                span,
            ));
        }
        let mut payload = Vec::with_capacity(args.len());
        let slots = self.module.enums[enu].variants[variant].payload.clone();
        let mut raw_tys: Vec<LirType> = Vec::with_capacity(args.len());
        let mut raw_locals: Vec<Local> = Vec::with_capacity(args.len());
        for i in 0..args.len() {
            let a = args.view(i);
            let v = a.lower(self)?.0;
            self.deny_tuple(v, "as an enum payload", a.span())?;
            raw_tys.push(self.func.locals[v as usize].clone());
            raw_locals.push(v);
            let slot = slots.get(i).cloned().unwrap_or(LirType::Any);
            payload.push(self.coerce_to_slot(v, &slot, a.span()));
        }
        let dst = self.local(LirType::Enum(enu));
        self.emit(Instr::EnumNew {
            span,
            dst,
            enu,
            variant,
            payload,
        });
        let ename = self.module.enums[enu].name.clone();
        if &*ename == "std.prelude.Result"
            && &*self.module.enums[enu].variants[variant].name == "Ok"
            && raw_tys.len() == 1
        {
            if let Some(rt) = raw_tys.first().cloned() {
                if !matches!(rt, LirType::Any | LirType::Null) {
                    self.precise.insert(dst, rt);
                }
            }
        }
        if &*ename == "std.prelude.Result"
            && &*self.module.enums[enu].variants[variant].name == "Err"
            && raw_tys.len() == 1
        {
            if let Some(rt) = raw_tys.first().cloned() {
                if !matches!(rt, LirType::Any | LirType::Null) {
                    self.precise_err.insert(dst, rt);
                }
            }
        }
        if &*ename == "std.prelude.Result" {
            let chain = if !targs.is_empty() {
                self.result_chain_from_targs(targs)
            } else if &*self.module.enums[enu].variants[variant].name == "Ok"
                && raw_tys.len() == 1
            {
                let mut c = Vec::new();
                if !matches!(raw_tys[0], LirType::Any | LirType::Null) {
                    c.push(raw_tys[0].clone());
                    if let Some(inner) = self.payload_chain.get(&raw_locals[0]).cloned() {
                        c.extend(inner);
                    }
                }
                c
            } else {
                Vec::new()
            };
            if !chain.is_empty() {
                if &*self.module.enums[enu].variants[variant].name == "Err" {
                    self.precise.insert(dst, chain[0].clone());
                }
                self.payload_chain.insert(dst, chain);
            }
            if !targs.is_empty() {
                let resolved: Vec<LirType> = targs.iter().map(|t| self.resolve_here(t)).collect();
                self.local_targs.insert(dst, resolved);
            }
        }
        Ok((dst, Simple::Other))
    }
    pub(super) fn pointer_scalar(
        &mut self,
        pty: &LirType,
        span: Span,
    ) -> Result<LirType, Diagnostic> {
        match pty {
            LirType::Pointer(inner) => match inner.as_ref() {
                LirType::I64 | LirType::I8 | LirType::F64(_) | LirType::Bool => Ok(inner.as_ref().clone()),
                LirType::Any => self.fail(self.err(
                    Code::E108,
                    "pointer dereference needs a `Pointer<Int>`, `Pointer<Float>`, `Pointer<Byte>`, or `Pointer<Bool>`",
                    span,
                ).with_hint("annotate the pointer type or use `Pointer.fromAddress<T>(addr)`")),
                _ => self.fail(self.err(
                    Code::E108,
                    "pointer dereference needs an Int, Float, Byte, or Bool pointee",
                    span,
                )),
            },
            _ => self.fail(self.err(
                Code::E108,
                "dereference needs a `Pointer` operand",
                span,
            )),
        }
    }
    pub(super) fn lower_macro(
        &mut self,
        name: &'ast str,
        args: &'ast [A::Spanned<A::Expr>],
        span: Span,
    ) -> Result<(Local, Simple), Diagnostic> {
        if self.macro_fns.contains(name) {
            return self.lower_call(
                CalleeRef::SynthIdent { name, span },
                &[],
                &MacroCallArgs { elems: args, span },
                span,
            );
        }
        match name {
            "Assert" => {
                if args.is_empty() {
                    return self.fail(self.err(Code::E108, "`Assert!` needs a condition", span));
                }
                let (c, _) = self.lower_expr(&args[0].node, args[0].span)?;
                let msg = if args.len() > 1 {
                    self.lower_expr(&args[1].node, args[1].span)?.0
                } else {
                    let m = self.local(LirType::Str);
                    self.emit(Instr::Const {
                        span,
                        dst: m,
                        lit: Lit::Str(std::sync::Arc::from("assertion failed".to_string())),
                    });
                    m
                };
                self.emit(Instr::Assert {
                    span,
                    cond: c,
                    message: msg,
                });
                let dst = self.local(LirType::Null);
                self.emit(Instr::Const {
                    span,
                    dst,
                    lit: Lit::Null,
                });
                Ok((dst, Simple::Other))
            }
            "StaticAssert" => {
                if let Some(first) = args.first() {
                    if let Ok(v) = frontend::macros::eval_const(&first.node) {
                        if !v.truthy().unwrap_or(false) {
                            let msg = args
                                .get(1)
                                .and_then(|a| frontend::macros::as_str_lit(&a.node))
                                .unwrap_or_else(|| "static assertion failed".to_string());
                            return self.fail(self.err(
                                Code::E123,
                                format!("static assertion failed: {msg}"),
                                first.span,
                            ));
                        }
                    }
                }
                let dst = self.local(LirType::Null);
                self.emit(Instr::Const {
                    span,
                    dst,
                    lit: Lit::Null,
                });
                Ok((dst, Simple::Other))
            }
            "CompTime" => {
                return self.fail(self.err(
                    Code::E122,
                    "`CompTime!` runs only in static initializers",
                    span,
                ));
            }
            "EmbedBytes" => {
                return self.fail(self.err(
                    Code::E122,
                    "`EmbedBytes!` must expand during syntax expansion before lowering",
                    span,
                ));
            }
            "PanicIf" => {
                if args.is_empty() {
                    return self.fail(self.err(Code::E108, "`PanicIf!` needs a condition", span));
                }
                let (c, _) = self.lower_expr(&args[0].node, args[0].span)?;
                let msg = if args.len() > 1 {
                    self.lower_expr(&args[1].node, args[1].span)?.0
                } else {
                    let m = self.local(LirType::Str);
                    self.emit(Instr::Const {
                        span,
                        dst: m,
                        lit: Lit::Str(std::sync::Arc::from("panic".to_string())),
                    });
                    m
                };
                let panic_bb = self.new_block();
                let cont = self.new_block();
                self.set_term(Terminator::BrIf {
                    span,
                    cond: c,
                    then_bb: panic_bb,
                    else_bb: cont,
                });
                self.set_current(panic_bb);
                let catch = self
                    .catch_stack
                    .iter()
                    .rev()
                    .find_map(|c| c.catch_bb.map(|bb| (bb, c.err_local, c.defer_depth)));
                self.set_term(Terminator::Throw {
                    span,
                    src: msg,
                    catch,
                });
                self.set_current(cont);
                let dst = self.local(LirType::Null);
                self.emit(Instr::Const {
                    span,
                    dst,
                    lit: Lit::Null,
                });
                Ok((dst, Simple::Other))
            }
            "vec" => {
                let dst = self.local(LirType::Array(Arc::new(LirType::Any)));
                self.emit(Instr::ArrayNew {
                    span,
                    dst,
                    cap: 0,
                    elem_size: 8,
                });
                for a in args {
                    let (v, _) = self.lower_expr(&a.node, a.span)?;
                    self.deny_tuple(v, "in an array literal", a.span)?;
                    let v = self.coerce_to_slot(v, &LirType::Any, a.span);
                    self.emit(Instr::ArrayPush {
                        span,
                        arr: dst,
                        value: v,
                        elem_size: 8,
                    });
                }
                Ok((dst, Simple::Other))
            }
            _ => self.fail(self.err(Code::E108, format!("macro `{name}!` pending"), span)),
        }
    }
}
