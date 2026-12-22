use super::*;
use diagnostics::{Code, Diagnostic, Span};
use frontend::ast as A;
use std::collections::BTreeMap;

impl<'a, 'ast> Builder<'a, 'ast> {
    pub(super) fn closure_ret_seed(
        &self,
        fname: &str,
        params: &'ast [A::Param],
        body: &'ast A::FnBody,
        hints: &[LirType],
        prefix: &[(A::Type, LirType)],
    ) -> BTreeMap<String, LirType> {
        let mut seed = BTreeMap::new();
        let gmap: &'a BTreeMap<String, GenericSig> = self.generic_fns;
        let g = match gmap.get(fname) {
            Some(g) => g,
            None => return seed,
        };
        if g.tparams.is_empty() {
            return seed;
        }
        for (decl, actual) in prefix.iter() {
            let _ = self.unify_generic(&g.tparams, decl, actual, &mut seed);
        }
        let r = match infer_closure_ret(body, params, hints, &|n| scope_ty_of(&self.scopes, n)) {
            Some(r) => r,
            None => return seed,
        };
        let _ = self.unify_generic(&g.tparams, &g.ret, &r, &mut seed);
        if g.ret.args.len() == 1
            && g.ret.fn_sig.is_none()
            && g.ret.tuple.is_empty()
            && g.ret.args[0].fn_sig.is_none()
            && g.ret.args[0].args.is_empty()
            && g.ret.args[0].tuple.is_empty()
            && g.ret.args[0].path.len() == 1
            && g.tparams.iter().any(|p| p.as_str() == &*g.ret.args[0].path[0])
            && !matches!(
                r,
                LirType::Any | LirType::Array(_) | LirType::Tuple(_) | LirType::Enum(_)
            )
            && seed.get(&*g.ret.args[0].path[0]).is_none()
        {
            seed.insert(g.ret.args[0].path[0].to_string(), r);
        }
        seed
    }
    pub(super) fn solve_generic(
        &self,
        id: usize,
        targs: &'ast [A::Type],
        argv: &[Local],
        seed: &BTreeMap<String, LirType>,
        span: Span,
    ) -> Result<(), Diagnostic> {
        let fname = self.module.functions[id].name.clone();
        let gmap: &'a BTreeMap<String, GenericSig> = self.generic_fns;
        let g = match gmap.get(&*fname) {
            Some(g) => g,
            None => {
                if !targs.is_empty() {
                    return Err(self.err(
                        Code::E108,
                        format!("`{fname}` is not generic and takes no type arguments"),
                        span,
                    ));
                }
                return Ok(());
            }
        };
        let mut subst: BTreeMap<String, LirType> = seed.clone();
        if !targs.is_empty() {
            if targs.len() != g.tparams.len() {
                return Err(self.err(
                    Code::E108,
                    format!(
                        "`{fname}` takes {} type arguments but {} were given",
                        g.tparams.len(),
                        targs.len()
                    ),
                    span,
                ));
            }
            for (tp, ta) in g.tparams.iter().zip(targs.iter()) {
                let rt = self.resolve_explicit(ta, span)?;
                subst.insert(tp.clone(), rt);
            }
        }
        let off = if self.module.functions[id].method_self && argv.len() == g.params.len() + 1 {
            1
        } else {
            0
        };
        for (i, (_, pt)) in g.params.iter().enumerate() {
            let Some(a) = argv.get(i + off) else { continue };
            let actual = self
                .func
                .locals
                .get(*a as usize)
                .cloned()
                .unwrap_or(LirType::Any);
            if let Err(msg) = self.unify_generic(&g.tparams, pt, &actual, &mut subst) {
                return Err(self.err(Code::E108, msg, span));
            }
        }
        for tp in &g.tparams {
            if !subst.contains_key(tp) {
                return Err(self.err(
                    Code::E108,
                    format!("cannot infer type parameter `{tp}` for `{fname}`; pass explicit type arguments"),
                    span,
                ));
            }
        }
        Ok(())
    }
    pub(super) fn resolve_explicit(&self, t: &'ast A::Type, span: Span) -> Result<LirType, Diagnostic> {
        if !t.tuple.is_empty() {
            let mut items = Vec::with_capacity(t.tuple.len());
            for it in &t.tuple {
                items.push(self.resolve_explicit(it, span)?);
            }
            return Ok(LirType::Tuple(Arc::from(items)));
        }
        if t.fn_sig.is_some() {
            return Ok(LirType::Closure);
        }
        if t.path.len() == 1 {
            let n = &t.path[0];
            let short = n.rsplit('.').next().unwrap_or(n);
            let known_prim = matches!(
                short,
                "Int"
                    | "Int64"
                    | "Int32"
                    | "Int16"
                    | "Int8"
                    | "UInt"
                    | "UInt64"
                    | "UInt32"
                    | "UInt16"
                    | "UInt8"
                    | "Byte"
                    | "Short"
                    | "Float"
                    | "Float32"
                    | "FastFloat"
                    | "FastFloat32"
                    | "Bool"
                    | "String"
                    | "Char"
                    | "Array"
                    | "Range"
                    | "Any"
                    | "Pointer"
                    | "Address"
                    | "Void"
                    | "Vec4f"
                    | "Vec4i"
            );
            let known = known_prim
                || self.module.class_index.contains_key(&**n)
                || self.module.enum_index.contains_key(&**n)
                || self.module.interface_index.contains_key(&**n)
                || self.fn_tparams.iter().any(|p| *p == **n || p == short);
            if !known && t.args.is_empty() {
                let mut found = false;
                for (k, _) in self.module.class_index.iter() {
                    if k.rsplit('.').next().unwrap_or(k) == short {
                        found = true;
                        break;
                    }
                }
                if !found {
                    return Err(self.err(
                        Code::E108,
                        format!("unknown type `{n}` in type arguments"),
                        span,
                    ));
                }
            }
        }
        if let Some(first) = t.path.first() {
            if &**first == "Array" || first.ends_with(".Array") {
                if let Some(a) = t.args.first() {
                    let inner = self.resolve_explicit(a, span)?;
                    return Ok(LirType::Array(Arc::new(inner)));
                }
            }
        }
        Ok(resolve_ty(self.module, t))
    }
    fn layout_class_of(
        &mut self,
        name: &str,
        intrin: &str,
        span: Span,
    ) -> Result<usize, Diagnostic> {
        if let Some(ci) = self.module.class_index.get(name) {
            return Ok(*ci);
        }
        let short = name.rsplit('.').next().unwrap_or(name);
        let mut hit: Option<usize> = None;
        for (k, id) in self.module.class_index.iter() {
            if k.rsplit('.').next().unwrap_or(k) == short {
                if hit.is_some() {
                    return self.fail(self.err(
                        Code::E108,
                        format!("ambiguous type `{name}` in `{intrin}`"),
                        span,
                    ));
                }
                hit = Some(*id);
            }
        }
        match hit {
            Some(ci) => Ok(ci),
            None => self.fail(self.err(
                Code::E108,
                format!("unknown type `{name}` in `{intrin}`"),
                span,
            )),
        }
    }

    fn layout_size_align(
        &mut self,
        ty: &LirType,
        intrin: &str,
        span: Span,
    ) -> Result<(i64, i64), Diagnostic> {
        match ty {
            LirType::Obj(name) => {
                if self.module.interface_index.contains_key(&**name) {
                    return self.fail(self.err(
                        Code::E108,
                        format!(
                            "`{intrin}` needs a concrete layout; interface `{}` has none",
                            short_name(name)
                        ),
                        span,
                    ));
                }
                let ci = self.layout_class_of(name, intrin, span)?;
                Ok((
                    instance_size(self.module.classes[ci].fields.len()) as i64,
                    SLOT_SIZE as i64,
                ))
            }
            LirType::Enum(id) => {
                let desc = self.module.enums.get(*id).ok_or_else(|| {
                    self.err(Code::E108, format!("unknown enum in `{intrin}`"), span)
                })?;
                Ok((enum_instance_size(desc) as i64, SLOT_SIZE as i64))
            }
            LirType::Array(_) => Ok((SLOT_SIZE as i64, SLOT_SIZE as i64)),
            LirType::Range => Ok((flat_sig(ty).len() as i64 * SLOT_SIZE as i64, SLOT_SIZE as i64)),
            LirType::Tuple(_) => self.fail(self.err(
                Code::E108,
                format!("`{intrin}` has no layout for tuple types"),
                span,
            )),
            LirType::Vec4f | LirType::Vec4i => self.fail(self.err(
                Code::E108,
                format!("`{intrin}` has no layout for vector types"),
                span,
            )),
            LirType::Void | LirType::Null | LirType::Pool | LirType::Error => self.fail(
                self.err(
                    Code::E108,
                    format!("`{intrin}` has no layout for this type"),
                    span,
                ),
            ),
            other => {
                let size = elem_size(other) as i64;
                Ok((size, size))
            }
        }
    }

    fn layout_type_arg(
        &mut self,
        view: ArgView<'ast>,
        intrin: &str,
        span: Span,
    ) -> Result<LirType, Diagnostic> {
        let arg_span = view.span();
        let mut segments: Vec<Arc<str>> = Vec::new();
        let mut cur = view.node();
        loop {
            match cur {
                Some(A::Expr::Ident(n)) => {
                    segments.push(n.clone());
                    break;
                }
                Some(A::Expr::Member { base, field }) => {
                    segments.push(field.clone());
                    cur = Some(&base.node);
                }
                _ => {
                    return self.fail(self.err(
                        Code::E108,
                        format!("`{intrin}` needs a type argument"),
                        arg_span,
                    ).with_hint(format!("write `{intrin}<Point>` or `{intrin}(Point)`")));
                }
            }
        }
        segments.reverse();
        if segments.len() == 1 && self.lookup(&segments[0]).is_some() {
            return self.fail(self.err(
                Code::E108,
                format!("`{intrin}` needs a type argument, not the variable `{}`", segments[0]),
                arg_span,
            ).with_hint(format!("write `{intrin}<Point>` for the layout of a type")));
        }
        if segments.len() == 1 && self.fn_tparams.iter().any(|p| **p == *segments[0]) {
            return self.fail(self.err(
                Code::E108,
                format!("`{intrin}` cannot fold type parameter `{}`; it has no concrete layout", segments[0]),
                arg_span,
            ));
        }
        let synth = A::Type {
            path: segments,
            args: Vec::new(),
            nullable: false,
            fn_sig: None,
            tuple: Vec::new(),
            union: Vec::new(),
        };
        let ty = resolve_ty(self.module, &synth);
        if let LirType::Obj(name) = &ty {
            if self.fn_tparams.iter().any(|p| **p == **name) {
                return self.fail(self.err(
                    Code::E108,
                    format!("`{intrin}` cannot fold type parameter `{name}`; it has no concrete layout"),
                    arg_span,
                ));
            }
            let _ = self.layout_class_of(name, intrin, arg_span)?;
        }
        let _ = span;
        Ok(ty)
    }

    pub(super) fn lower_layout_intrinsic(
        &mut self,
        name: &str,
        targs: &'ast [A::Type],
        args: &impl ArgList<'ast>,
        span: Span,
    ) -> Result<(Local, Simple), Diagnostic> {
        let is_offset = name == "offsetof";
        if targs.len() > 1 {
            return self.fail(self.err(
                Code::E108,
                format!("`{name}` takes exactly 1 type argument but {} were given", targs.len()),
                span,
            ));
        }
        let (ty, field_view) = if !targs.is_empty() {
            let want_args = if is_offset { 1 } else { 0 };
            if args.len() != want_args {
                return self.fail(self.err(
                    Code::E108,
                    format!("`{name}<T>` takes {want_args} argument(s) but {} were given", args.len()),
                    span,
                ));
            }
            if targs[0].path.len() == 1
                && targs[0].args.is_empty()
                && targs[0].tuple.is_empty()
                && targs[0].fn_sig.is_none()
                && self.fn_tparams.iter().any(|p| **p == *targs[0].path[0])
            {
                return self.fail(self.err(
                    Code::E108,
                    format!("`{name}` cannot fold type parameter `{}`; it has no concrete layout", targs[0].path[0]),
                    span,
                ));
            }
            let ty = self.resolve_explicit(&targs[0], span)?;
            let fv = if is_offset { Some(args.view(0)) } else { None };
            (ty, fv)
        } else {
            let want_args = if is_offset { 2 } else { 1 };
            if args.len() != want_args {
                return self.fail(self.err(
                    Code::E108,
                    format!("`{name}` takes {} argument(s) but {} were given", if is_offset { 2 } else { 1 }, args.len()),
                    span,
                ).with_hint(format!("write `{name}<Point>`")));
            }
            if args.any_named() {
                return self.fail(self.err(
                    Code::E108,
                    format!("`{name}` takes positional arguments only"),
                    span,
                ));
            }
            let ty = self.layout_type_arg(args.view(0), name, span)?;
            let fv = if is_offset { Some(args.view(1)) } else { None };
            (ty, fv)
        };
        let value = if is_offset {
            let fv = field_view.expect("offsetof field view");
            let fspan = fv.span();
            let field = match fv.node() {
                Some(A::Expr::Ident(n)) => n.to_string(),
                Some(node) => match frontend::macros::as_str_lit(node) {
                    Some(s) => s,
                    None => {
                        return self.fail(self.err(
                            Code::E108,
                            "`offsetof` field must be a string literal or field name",
                            fspan,
                        ));
                    }
                },
                None => {
                    return self.fail(self.err(
                        Code::E108,
                        "`offsetof` field must be a string literal or field name",
                        fspan,
                    ));
                }
            };
            let LirType::Obj(cname) = &ty else {
                return self.fail(self.err(
                    Code::E108,
                    format!("`offsetof` needs a class or record type, not `{}`", type_key(&ty)),
                    span,
                ));
            };
            if self.module.interface_index.contains_key(&**cname) {
                return self.fail(self.err(
                    Code::E108,
                    format!("`offsetof` needs a concrete layout; interface `{}` has none", short_name(cname)),
                    span,
                ));
            }
            let ci = self.layout_class_of(cname, name, span)?;
            let class = &self.module.classes[ci];
            match class.field_index.get(&*field) {
                Some(idx) => field_offset(*idx) as i64,
                None => {
                    return self.fail(self.err(
                        Code::E108,
                        format!("`{}` has no field `{field}`", short_name(&class.name)),
                        fspan,
                    ));
                }
            }
        } else {
            let (size, align) = self.layout_size_align(&ty, name, span)?;
            if name == "sizeof" { size } else { align }
        };
        let dst = self.const_int(value, span);
        Ok((dst, Simple::Int))
    }

    pub(super) fn call_fn(
        &mut self,
        id: usize,
        targs: &'ast [A::Type],
        argv: Vec<Local>,
        seed: &BTreeMap<String, LirType>,
        span: Span,
    ) -> Result<(Local, Simple), Diagnostic> {
        self.call_fn_ex(id, targs, argv, seed, span, None)
    }
    pub(super) fn call_foreign(
        &mut self,
        fid: usize,
        args: &impl ArgList<'ast>,
        span: Span,
    ) -> Result<(Local, Simple), Diagnostic> {
        let module: &'a Module = self.module;
        let f = &module.foreign[fid];
        if args.len() != f.params.len() {
            return self.fail(self.err(
                Code::E108,
                format!(
                    "foreign call to `{}` takes {} arguments but {} were given",
                    f.symbol,
                    f.params.len(),
                    args.len()
                ),
                span,
            ));
        }
        if args.any_named() {
            return self.fail(self.err(
                Code::E108,
                "foreign calls take positional arguments only",
                span,
            ));
        }
        let mut argv = Vec::with_capacity(args.len());
        for (ai, want) in f.params.iter().enumerate() {
            let a = args.view(ai);
            let (v, _) = a.lower(self)?;
            self.deny_tuple(v, "as a foreign call argument", a.span())?;
            let vt = self
                .func
                .locals
                .get(v as usize)
                .cloned()
                .unwrap_or(LirType::Any);
            match &vt {
                LirType::I64
                | LirType::I8
                | LirType::F64(_)
                | LirType::Bool
                | LirType::Pointer(_) => {}
                LirType::Closure if matches!(want, LirType::Any) => {}
                _ => {
                    return self.fail(self.err(
                        Code::E108,
                        "foreign calls need Int, Float, Byte, Bool, or Pointer arguments, not managed heap objects",
                        a.span(),
                    ).with_hint("pass raw addresses or primitives, not managed heap objects"));
                }
            }
            argv.push(self.coerce_to_slot(v, want, a.span()));
        }
        if f.ret == LirType::Void {
            self.emit(Instr::Call(Box::new(CallData {
                span,
                dsts: vec![],
                err: None,
                target: CallTarget::Foreign {
                    lib: f.lib.clone().into(),
                    symbol: f.symbol.clone().into(),
                },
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
        let dst = self.local(f.ret.clone());
        self.emit(Instr::Call(Box::new(CallData {
            span,
            dsts: vec![dst],
            err: None,
            target: CallTarget::Foreign {
                lib: f.lib.clone().into(),
                symbol: f.symbol.clone().into(),
            },
            args: argv,
        })));
        Ok((dst, simple_of(&f.ret)))
    }
    pub(super) fn lower_construct(
        &mut self,
        ci: usize,
        args: &impl ArgList<'ast>,
        span: Span,
    ) -> Result<(Local, Simple), Diagnostic> {
        let obj = self.local(LirType::Obj(self.module.classes[ci].name.clone().into()));
        let arena_handle = self.arena_stack.last().map(|ctx| {
            (ctx.handle, obj, ci)
        });
        if let Some((handle, _, _)) = arena_handle {
            if let Some(ctx) = self.arena_stack.last_mut() {
                ctx.locals.insert(obj);
                ctx.classes.insert(ci);
            }
            self.emit(Instr::ObjNewArena {
                span,
                dst: obj,
                arena: handle,
                class: ci,
                instance_size: instance_size(self.module.classes[ci].fields.len()),
            });
        } else {
            self.emit(Instr::ObjNew {
                span,
                dst: obj,
                class: ci,
                instance_size: instance_size(self.module.classes[ci].fields.len()),
            });
        }
        let cname = self.module.classes[ci].name.clone();
        let save_self = self.self_local;
        self.self_local = Some(obj);
        let mut r = Ok(());
        if self.module.fn_index.contains_key(format!("{cname}.init").as_str()) {
            r = self.lower_field_defaults(&cname, obj);
        } else {
            let mut parent_call: Option<usize> = None;
            if let Some(pi) = self.module.classes[ci].parent {
                let pname = self.module.classes[pi].name.clone();
                if let Some(pid) = self.module.fn_index.get(format!("{pname}.init").as_str()).copied() {
                    let n = self.module.functions[pid]
                        .sig_params
                        .len()
                        .saturating_sub(1);
                    if n > 0 {
                        r = Err(self.err(Code::E108, format!("`{cname}` must define `init` calling `super(...)`: base `{pname}.init` requires arguments"), span));
                    } else {
                        parent_call = Some(pid);
                    }
                }
            }
            let nfields = self.module.classes[ci].fields.len();
            if !args.is_empty() {
                let mut mapped: Vec<Option<usize>> = vec![None; nfields];
                let mut next_pos = 0usize;
                for ai in 0..args.len() {
                    let a = args.view(ai);
                    let fi = match a.name() {
                        Some(n) => match self.module.classes[ci].field_index.get(n) {
                            Some(i) => *i,
                            None => {
                                r = Err(self.err(
                                    Code::E108,
                                    format!("`{cname}` has no field `{n}`"),
                                    a.span(),
                                ));
                                break;
                            }
                        },
                        None => {
                            while next_pos < nfields && mapped[next_pos].is_some() {
                                next_pos += 1;
                            }
                            let i = next_pos;
                            next_pos += 1;
                            i
                        }
                    };
                    if r.is_err() {
                        break;
                    }
                    if fi >= nfields {
                        r = Err(self.err(
                            Code::E108,
                            format!(
                                "`{cname}` takes {nfields} arguments but {} were given",
                                args.len()
                            ),
                            a.span(),
                        ));
                        break;
                    }
                    if mapped[fi].is_some() {
                        r = Err(self.err(
                            Code::E108,
                            format!(
                                "`{cname}` field `{}` is set twice",
                                self.module.classes[ci].fields[fi].name
                            ),
                            a.span(),
                        ));
                        break;
                    }
                    mapped[fi] = Some(ai);
                }
                if r.is_ok() {
                    for (fi, slot) in mapped.iter().enumerate() {
                        if slot.is_none() {
                            r = Err(self.err(
                                Code::E108,
                                format!(
                                    "`{cname}` construction is missing field `{}`",
                                    self.module.classes[ci].fields[fi].name
                                ),
                                span,
                            ));
                            break;
                        }
                    }
                }
                if r.is_ok() {
                    self.self_local = save_self;
                    for fi in 0..nfields {
                        let ai = mapped[fi].unwrap_or(0);
                        let a = args.view(ai);
                        let slot = self.module.classes[ci].fields[fi].ty.clone();
                        match a.lower_with_slot(self, &slot) {
                            Ok((v, _)) => {
                                let v = self.coerce_to_slot(v, &slot, a.span());
                                self.emit(Instr::SetField {
                                    span,
                                    obj,
                                    field: fi,
                                    value: v,
                                })
                            }
                            Err(e) => {
                                r = Err(e);
                                break;
                            }
                        }
                    }
                    self.self_local = Some(obj);
                }
            } else {
                r = self.lower_field_defaults(&cname, obj);
            }
            if r.is_ok() {
                if let Some(pid) = parent_call {
                    if let Err(e) = self.emit_checked_call(pid, &[], &[obj], span) {
                        r = Err(e);
                    }
                }
            }
        }
        self.self_local = save_self;
        r?;
        if let Some(id) = self.module.fn_index.get(format!("{cname}.init").as_str()).copied() {
            let mname = format!("{cname}.init");
            let needs_resolve = args.any_named()
                || self
                    .param_info
                    .get(&mname)
                    .map(|p| p.iter().any(|(_, d)| d.is_some()))
                    .unwrap_or(false);
            let mut argv = vec![obj];
            if needs_resolve {
                let (rv, _) = self.resolve_call_args(id, args, span)?;
                argv.extend(rv);
            } else {
                let pmap: &'a BTreeMap<String, Vec<(String, A::Type)>> = self.param_tys;
                let ptys = pmap.get(&mname);
                for i in 0..args.len() {
            let a = args.view(i);
                    match ptys.and_then(|v| v.get(i)) {
                        Some((_, d)) => argv.push(a.lower_declared(self, Some(d))?.0),
                        None => argv.push(a.lower(self)?.0),
                    }
                }
            }
            let module: &'a Module = self.module;
            let slots: &'a [LirType] = &module.functions[id].params;
            let argv = if argv.len() == self.module.functions[id].sig_params.len() {
                argv.into_iter()
                    .enumerate()
                    .map(|(i, a)| match slots.get(i) {
                        Some(slot) => self.coerce_to_slot(a, slot, span),
                        None => a,
                    })
                    .collect::<Vec<_>>()
            } else {
                argv
            };
            self.emit_checked_call(id, &[], &argv, span)?;
        }
        Ok((obj, Simple::Other))
    }
    pub(super) fn lower_json_parse_typed(
        &mut self,
        args: &impl ArgList<'ast>,
        targs: &'ast [A::Type],
        span: Span,
    ) -> Result<(Local, Simple), Diagnostic> {
        if targs.len() != 1 {
            return self.fail(self.err(
                Code::E108,
                "`JSON.parse` takes exactly 1 type argument (the Record or Class to decode)",
                span,
            ));
        }
        if args.len() != 1 || args.any_named() {
            return self.fail(self.err(
                Code::E108,
                "`JSON.parse<T>` takes exactly 1 argument (the JSON text)",
                span,
            ));
        }
        let ty = self.resolve_explicit(&targs[0], span)?;
        let short = match &ty {
            LirType::Obj(n) => n.clone(),
            _ => {
                return self.fail(self.err(
                    Code::E108,
                    "`JSON.parse<T>` needs a Record or Class type argument",
                    span,
                ));
            }
        };
        let mut hit = None;
        for (name, id) in self.module.class_index.iter() {
            if short_name(name) == &*short {
                if hit.is_some() {
                    return self.fail(self.err(
                        Code::E108,
                        format!("ambiguous type argument `{short}` for `JSON.parse<T>`"),
                        span,
                    ));
                }
                hit = Some(*id);
            }
        }
        let ci = match hit {
            Some(ci) => ci,
            None => {
                return self.fail(self.err(
                    Code::E108,
                    format!("unknown type `{short}` in `JSON.parse<T>`"),
                    span,
                ));
            }
        };
        let module: &'a Module = self.module;
        let class = &module.classes[ci];
        if !class.type_params.is_empty() {
            return self.fail(self.err(
                Code::E108,
                "`JSON.parse<T>` needs a concrete Record or Class (no type parameters)",
                span,
            ));
        }
        let cname = class.name.clone();
        let fields: &'a [FieldDesc] = &class.fields;
        if self.module.fn_index.contains_key(format!("{cname}.init").as_str()) {
            return self.fail(self.err(
                Code::E108,
                format!("`JSON.parse<{short}>` needs a Record or Class without a custom `init`; decode with `JSON.parse` and construct manually"),
                span,
            ));
        }
        if fields.is_empty() {
            return self.fail(self.err(
                Code::E108,
                format!("`JSON.parse<{short}>` needs at least one field to decode into"),
                span,
            ));
        }
        let mut desc = String::with_capacity(fields.len() * 8);
        for (i, f) in fields.iter().enumerate() {
            if i > 0 {
                desc.push(';');
            }
            for c in f.name.chars() {
                if matches!(c, '\\' | ';' | ':') {
                    desc.push('\\');
                }
                desc.push(c);
            }
            desc.push(':');
            desc.push(match &f.ty {
                LirType::I64 => 'i',
                LirType::F64(_) => 'f',
                LirType::Bool => 'b',
                LirType::Str => 's',
                LirType::Array(_) => 'a',
                _ => 'v',
            });
        }
        let (textv, _) = args.view(0).lower(self)?;
        let descv = self.local(LirType::Str);
        self.emit(Instr::Const {
            span,
            dst: descv,
            lit: Lit::Str(std::sync::Arc::from(desc)),
        });
        let arrv = self.local(LirType::Array(Arc::new(LirType::Any)));
        self.emit(Instr::Call(Box::new(CallData {
            span,
            dsts: vec![arrv],
            err: None,
            target: CallTarget::Builtin("__rnx_json_parse_typed".into()),
            args: vec![textv, descv],
        })));
        let obj = self.local(LirType::Obj(cname.clone().into()));
        self.emit(Instr::ObjNew {
            span,
            dst: obj,
            class: ci,
            instance_size: instance_size(fields.len()),
        });
        for (i, f) in fields.iter().enumerate() {
            let idx = self.const_int(i as i64, span);
            let ev = self.local(LirType::Any);
            self.emit(Instr::ArrayGet {
                span,
                dst: ev,
                arr: arrv,
                index: idx,
                elem_size: 8,
                unchecked: false,
            });
            let cv = self.coerce_to_slot(ev, &f.ty, span);
            self.emit(Instr::SetField {
                span,
                obj,
                field: i,
                value: cv,
            });
        }
        Ok((obj, Simple::Other))
    }
    pub(super) fn lower_field_defaults(
        &mut self,
        cname: &str,
        obj: Local,
    ) -> Result<(), Diagnostic> {
        let dmap: &'a BTreeMap<String, Vec<(String, &'ast A::Spanned<A::Expr>)>> = self.defaults;
        let defaults: &'a [(String, &'ast A::Spanned<A::Expr>)] =
            dmap.get(cname).map(|v| v.as_slice()).unwrap_or(&[]);
        for (field, expr) in defaults {
            let (v, _) = self.lower_expr(&expr.node, expr.span)?;
            let (fi, slot) = self
                .module
                .classes
                .iter()
                .find(|c| &*c.name == cname)
                .and_then(|c| {
                    c.field_index
                        .get(field.as_str())
                        .map(|fi| (*fi, c.fields[*fi].ty.clone()))
                })
                .ok_or_else(|| self.err(Code::E108, format!("lost field `{field}`"), expr.span))?;
            let v = self.coerce_to_slot(v, &slot, expr.span);
            self.emit(Instr::SetField {
                span: expr.span,
                obj,
                field: fi,
                value: v,
            });
        }
        Ok(())
    }
    pub(super) fn lower_genref(
        &mut self,
        field: &str,
        args: &impl ArgList<'ast>,
        span: Span,
    ) -> Result<(Local, Simple), Diagnostic> {
        match field {
            "of" => {
                if args.len() != 1 {
                    return self.fail(self.err(Code::E108, "`GenRef.of` takes 1 arg", span));
                }
                let (o, _) = args.view(0).lower(self)?;
                let dst = self.local(LirType::GenRef(None));
                self.emit(Instr::GenRefOf { span, dst, obj: o });
                Ok((dst, Simple::Other))
            }
            "empty" => {
                let dst = self.local(LirType::GenRef(None));
                self.emit(Instr::GenRefEmpty { span, dst });
                Ok((dst, Simple::Other))
            }
            _ => self.fail(self.err(Code::E108, format!("unknown `GenRef.{field}`"), span)),
        }
    }
    pub(super) fn lower_vec_new(
        &mut self,
        kind: VecKind,
        args: &impl ArgList<'ast>,
        span: Span,
    ) -> Result<(Local, Simple), Diagnostic> {
        let name = if kind == VecKind::F { "Vec4f" } else { "Vec4i" };
        if args.len() != 4 {
            return self.fail(self.err(Code::E108, format!("`{name}` takes 4 lanes"), span));
        }
        let mut lanes = Vec::with_capacity(4);
        for i in 0..args.len() {
            let a = args.view(i);
            lanes.push(a.lower(self)?.0);
        }
        for (i, l) in lanes.iter().enumerate() {
            let want = if kind == VecKind::F {
                LirType::F64(FloatKind::Strict)
            } else {
                LirType::I64
            };
            let got = self.func.locals[*l as usize].clone();
            let ok = match (&want, &got) {
                (LirType::F64(_), LirType::F64(_)) => true,
                (LirType::I64, LirType::I64) => true,
                _ => false,
            };
            if !ok {
                return self.fail(self.err(
                    Code::E108,
                    format!(
                        "`{name}` lane {} needs {}, got {}",
                        i,
                        lane_ty_name(kind),
                        ty_name(&got)
                    ),
                    args.view(i).span(),
                ));
            }
        }
        let dst = self.local(if kind == VecKind::F {
            LirType::Vec4f
        } else {
            LirType::Vec4i
        });
        self.emit(Instr::VecNew {
            span,
            dst,
            kind,
            x: lanes[0],
            y: lanes[1],
            z: lanes[2],
            w: lanes[3],
        });
        Ok((dst, Simple::Other))
    }
    pub(super) fn lower_float_static(
        &mut self,
        field: &str,
        args: &impl ArgList<'ast>,
        span: Span,
        is32: bool,
    ) -> Result<(Local, Simple), Diagnostic> {
        let static_ty = if is32 {
            LirType::F32(FloatKind::Strict)
        } else {
            LirType::F64(FloatKind::Strict)
        };
        let float_arg = |this: &mut Self, a: ArgView<'ast>| -> Result<Local, Diagnostic> {
            let (v, _) = a.lower(this)?;
            if !matches!(this.func.locals[v as usize], LirType::F64(_) | LirType::F32(_)) {
                return this.fail(this.err(
                    Code::E108,
                    format!("`Float.{field}` needs a Float argument"),
                    a.span(),
                ));
            }
            Ok(v)
        };
        let builtin = |this: &mut Self, name: &str, argv: Vec<Local>| {
            let dst = this.local(static_ty.clone());
            this.emit(Instr::Call(Box::new(CallData {
                span,
                dsts: vec![dst],
                err: None,
                target: CallTarget::Builtin(name.into()),
                args: argv,
            })));
            (dst, simple_of(&static_ty))
        };
        match field {
            "isNaN" => {
                if args.len() != 1 {
                    return self.fail(self.err(Code::E108, "`Float.isNaN` takes 1 arg", span));
                }
                let v = float_arg(self, args.view(0))?;
                let dst = self.local(LirType::Bool);
                self.emit(Instr::Cmp {
                    span,
                    op: CmpOp::NotEq,
                    kind: NumKind::Float(FloatKind::Strict),
                    dst,
                    lhs: v,
                    rhs: v,
                });
                Ok((dst, Simple::Other))
            }
            "nan" => {
                if !args.is_empty() {
                    return self.fail(self.err(Code::E108, "`Float.nan` takes no args", span));
                }
                if is32 {
                    let dst = self.local(static_ty.clone());
                    self.emit(Instr::Const {
                        span,
                        dst,
                        lit: Lit::Float(f64::NAN, FloatKind::Strict),
                    });
                    return Ok((dst, Simple::Strict32));
                }
                Ok(builtin(self, "__rnx_float_nan", Vec::new()))
            }
            "fma" => {
                if args.len() != 3 {
                    return self.fail(self.err(Code::E108, "`Float.fma` takes 3 args", span));
                }
                let mut argv = Vec::with_capacity(3);
                for i in 0..args.len() {
            let a = args.view(i);
                    argv.push(float_arg(self, a)?);
                }
                if is32 {
                    let dst = self.local(static_ty.clone());
                    self.emit(Instr::Fma {
                        span,
                        dst,
                        a: argv[0],
                        b: argv[1],
                        c: argv[2],
                    });
                    return Ok((dst, Simple::Strict32));
                }
                Ok(builtin(self, "__rnx_float_fma", argv))
            }
            "fromBits" => {
                if args.len() != 1 {
                    return self.fail(self.err(Code::E108, "`Float.fromBits` takes 1 arg", span));
                }
                let (v, _) = args.view(0).lower(self)?;
                if self.func.locals[v as usize] != LirType::I64 {
                    return self.fail(self.err(
                        Code::E108,
                        "`Float.fromBits` needs an Int argument",
                        args.view(0).span(),
                    ));
                }
                let name = if is32 {
                    "__rnx_float32_from_bits"
                } else {
                    "__rnx_float_from_bits"
                };
                Ok(builtin(self, name, vec![v]))
            }
            _ => self.fail(self.err(Code::E108, format!("unknown static `Float.{field}`"), span)),
        }
    }
    pub(super) fn lower_vec_static(
        &mut self,
        kind: VecKind,
        field: &str,
        args: &impl ArgList<'ast>,
        span: Span,
    ) -> Result<(Local, Simple), Diagnostic> {
        let name = if kind == VecKind::F { "Vec4f" } else { "Vec4i" };
        if field != "splat" {
            return self.fail(self.err(Code::E108, format!("unknown `{name}.{field}`"), span));
        }
        if args.len() != 1 {
            return self.fail(self.err(Code::E108, format!("`{name}.splat` takes 1 arg"), span));
        }
        let (v, _) = args.view(0).lower(self)?;
        let got = self.func.locals[v as usize].clone();
        let ok = match kind {
            VecKind::F => matches!(got, LirType::F64(_)),
            VecKind::I => got == LirType::I64,
        };
        if !ok {
            return self.fail(self.err(
                Code::E108,
                format!(
                    "`{name}.splat` needs {}, got {}",
                    lane_ty_name(kind),
                    ty_name(&got)
                ),
                args.view(0).span(),
            ));
        }
        let dst = self.local(if kind == VecKind::F {
            LirType::Vec4f
        } else {
            LirType::Vec4i
        });
        self.emit(Instr::VecSplat {
            span,
            dst,
            kind,
            val: v,
        });
        Ok((dst, Simple::Other))
    }
    pub(super) fn lower_string_method(
        &mut self,
        obj: Local,
        field: &str,
        argv: Vec<Local>,
        span: Span,
    ) -> Result<(Local, Simple), Diagnostic> {
        let builtin = |this: &mut Self,
                       name: &str,
                       args: Vec<Local>,
                       ret: LirType,
                       simple: Simple,
                       span: Span| {
            let dst = this.local(ret);
            this.emit(Instr::Call(Box::new(CallData {
                span,
                dsts: vec![dst],
                err: None,
                target: CallTarget::Builtin(name.into()),
                args,
            })));
            Ok((dst, simple))
        };
        match field {
            "length" | "len" => {
                if !argv.is_empty() {
                    return self.fail(self.err(
                        Code::E108,
                        format!("`{field}` takes no args"),
                        span,
                    ));
                }
                builtin(
                    self,
                    "__rnx_string_len",
                    vec![obj],
                    LirType::I64,
                    Simple::Int,
                    span,
                )
            }
            "slice" => {
                if argv.len() != 2 {
                    return self.fail(self.err(Code::E108, "`slice` takes 2 args", span));
                }
                for a in &argv {
                    if self.func.locals[*a as usize] != LirType::I64 {
                        return self.fail(self.err(Code::E108, "`slice` needs Int bounds", span));
                    }
                }
                builtin(
                    self,
                    "__rnx_string_slice",
                    vec![obj, argv[0], argv[1]],
                    LirType::Str,
                    Simple::Other,
                    span,
                )
            }
            "indexOf" => {
                if argv.len() != 1 && argv.len() != 2 {
                    return self.fail(self.err(Code::E108, "`indexOf` takes 1..2 args", span));
                }
                if self.func.locals[argv[0] as usize] != LirType::Str {
                    return self.fail(self.err(
                        Code::E108,
                        "`indexOf` needs a String needle",
                        span,
                    ));
                }
                if argv.len() == 2 {
                    if self.func.locals[argv[1] as usize] != LirType::I64 {
                        return self.fail(self.err(
                            Code::E108,
                            "`indexOf` needs an Int start index",
                            span,
                        ));
                    }
                    return builtin(
                        self,
                        "__rnx_string_index_of_from",
                        vec![obj, argv[0], argv[1]],
                        LirType::I64,
                        Simple::Int,
                        span,
                    );
                }
                builtin(
                    self,
                    "__rnx_string_index_of",
                    vec![obj, argv[0]],
                    LirType::I64,
                    Simple::Int,
                    span,
                )
            }
            "trim" => {
                if !argv.is_empty() {
                    return self.fail(self.err(Code::E108, "`trim` takes no args", span));
                }
                builtin(
                    self,
                    "__rnx_string_trim",
                    vec![obj],
                    LirType::Str,
                    Simple::Other,
                    span,
                )
            }
            "concat" => {
                if argv.len() != 1 {
                    return self.fail(self.err(Code::E108, "`concat` takes 1 arg", span));
                }
                if self.func.locals[argv[0] as usize] != LirType::Str {
                    return self.fail(self.err(
                        Code::E108,
                        "`concat` needs a String argument",
                        span,
                    ));
                }
                builtin(
                    self,
                    "__rnx_string_concat",
                    vec![obj, argv[0]],
                    LirType::Str,
                    Simple::Other,
                    span,
                )
            }
            "charCodeAt" => {
                if argv.len() != 1 {
                    return self.fail(self.err(Code::E108, "`charCodeAt` takes 1 arg", span));
                }
                if self.func.locals[argv[0] as usize] != LirType::I64 {
                    return self.fail(self.err(
                        Code::E108,
                        "`charCodeAt` needs an Int index",
                        span,
                    ));
                }
                builtin(
                    self,
                    "__rnx_string_char_code_at",
                    vec![obj, argv[0]],
                    LirType::I64,
                    Simple::Int,
                    span,
                )
            }
            _ => self.fail(self.err(
                Code::E108,
                format!("unknown method `{field}` on `String`"),
                span,
            )),
        }
    }
    pub(super) fn lower_pointer_method(
        &mut self,
        obj: Local,
        pointee: LirType,
        field: &str,
        args: &impl ArgList<'ast>,
        span: Span,
    ) -> Result<(Local, Simple), Diagnostic> {
        if self.unsafe_depth == 0 {
            return self.fail(self.err(
                Code::E202,
                "pointer dereference requires unsafe block",
                span,
            ));
        }
        if matches!(
            field,
            "atomicLoad" | "atomicStore" | "atomicFetchAdd" | "atomicCas"
        ) && !matches!(pointee, LirType::I64 | LirType::I8)
        {
            return self.fail(self.err(
                Code::E108,
                format!("`{field}` needs a `Pointer<Int>` or `Pointer<Byte>` pointee"),
                span,
            ));
        }
        let scalar = self.pointer_scalar(&LirType::Pointer(Arc::new(pointee)), span)?;
        let atomic_arg = |this: &mut Self, idx: usize| -> Result<Local, Diagnostic> {
            let (v, _) = args.view(idx).lower(this)?;
            this.deny_tuple(v, "in a pointer atomic op", args.view(idx).span())?;
            Ok(this.coerce_to_slot(v, &scalar, args.view(idx).span()))
        };
        match field {
            "atomicLoad" => {
                if !args.is_empty() {
                    return self.fail(self.err(
                        Code::E108,
                        "`atomicLoad` takes no args".to_string(),
                        span,
                    ));
                }
                let name = match &scalar {
                    LirType::I64 => "__rnx_ptr_atomic_load_i64",
                    _ => "__rnx_ptr_atomic_load_i8",
                };
                let dst = self.local(scalar.clone());
                self.emit(Instr::Call(Box::new(CallData {
                    span,
                    dsts: vec![dst],
                    err: None,
                    target: CallTarget::Builtin(name.into()),
                    args: vec![obj],
                })));
                Ok((dst, simple_of(&scalar)))
            }
            "atomicStore" => {
                if args.len() != 1 {
                    return self.fail(self.err(Code::E108, "`atomicStore` takes 1 arg", span));
                }
                let v = atomic_arg(self, 0)?;
                let name = match &scalar {
                    LirType::I64 => "__rnx_ptr_atomic_store_i64",
                    _ => "__rnx_ptr_atomic_store_i8",
                };
                self.emit(Instr::Call(Box::new(CallData {
                    span,
                    dsts: vec![],
                    err: None,
                    target: CallTarget::Builtin(name.into()),
                    args: vec![obj, v],
                })));
                let dst = self.local(LirType::Null);
                self.emit(Instr::Const {
                    span,
                    dst,
                    lit: Lit::Null,
                });
                Ok((dst, Simple::Other))
            }
            "atomicFetchAdd" => {
                if args.len() != 1 {
                    return self.fail(self.err(Code::E108, "`atomicFetchAdd` takes 1 arg", span));
                }
                let v = atomic_arg(self, 0)?;
                let name = match &scalar {
                    LirType::I64 => "__rnx_ptr_atomic_fetch_add_i64",
                    _ => "__rnx_ptr_atomic_fetch_add_i8",
                };
                let dst = self.local(scalar.clone());
                self.emit(Instr::Call(Box::new(CallData {
                    span,
                    dsts: vec![dst],
                    err: None,
                    target: CallTarget::Builtin(name.into()),
                    args: vec![obj, v],
                })));
                Ok((dst, simple_of(&scalar)))
            }
            "atomicCas" => {
                if args.len() != 2 {
                    return self.fail(self.err(Code::E108, "`atomicCas` takes 2 args", span));
                }
                let expected = atomic_arg(self, 0)?;
                let new_val = atomic_arg(self, 1)?;
                let name = match &scalar {
                    LirType::I64 => "__rnx_ptr_atomic_cas_i64",
                    _ => "__rnx_ptr_atomic_cas_i8",
                };
                let dst = self.local(LirType::Bool);
                self.emit(Instr::Call(Box::new(CallData {
                    span,
                    dsts: vec![dst],
                    err: None,
                    target: CallTarget::Builtin(name.into()),
                    args: vec![obj, expected, new_val],
                })));
                Ok((dst, Simple::Other))
            }
            "read" | "readVolatile" => {
                if !args.is_empty() {
                    return self.fail(self.err(
                        Code::E108,
                        format!("`{field}` takes no args"),
                        span,
                    ));
                }
                let dst = self.local(scalar.clone());
                self.emit(Instr::PtrLoad {
                    span,
                    dst,
                    ptr: obj,
                    volatile: field == "readVolatile",
                });
                Ok((dst, simple_of(&scalar)))
            }
            "write" | "writeVolatile" => {
                if args.len() != 1 {
                    return self.fail(self.err(Code::E108, format!("`{field}` takes 1 arg"), span));
                }
                let (v, _) = args.view(0).lower(self)?;
                self.deny_tuple(v, "in a pointer write", args.view(0).span())?;
                let v = self.coerce_to_slot(v, &scalar, args.view(0).span());
                self.emit(Instr::PtrStore {
                    span,
                    ptr: obj,
                    val: v,
                    volatile: field == "writeVolatile",
                });
                let dst = self.local(LirType::Null);
                self.emit(Instr::Const {
                    span,
                    dst,
                    lit: Lit::Null,
                });
                Ok((dst, Simple::Other))
            }
            _ => self.fail(self.err(
                Code::E108,
                format!("unknown method `{field}` on `Pointer`"),
                span,
            )),
        }
    }
    pub(super) fn lower_pointer_from_address(
        &mut self,
        field: &str,
        targs: &'ast [A::Type],
        args: &impl ArgList<'ast>,
        span: Span,
    ) -> Result<(Local, Simple), Diagnostic> {
        if field != "fromAddress" {
            return self.fail(self.err(
                Code::E108,
                format!("unknown static `{field}` on `Pointer`"),
                span,
            ));
        }
        if args.len() != 1 {
            return self.fail(self.err(Code::E108, "`fromAddress` takes 1 arg", span));
        }
        if self.unsafe_depth == 0 {
            return self.fail(self.err(
                Code::E202,
                "pointer dereference requires unsafe block",
                span,
            ));
        }
        let (a, _) = args.view(0).lower(self)?;
        self.deny_tuple(a, "in `fromAddress`", args.view(0).span())?;
        let at = self
            .func
            .locals
            .get(a as usize)
            .cloned()
            .unwrap_or(LirType::Any);
        let bits = match at {
            LirType::I64 => a,
            LirType::Any => self.unbox_to_int(a, args.view(0).span()),
            _ => {
                return self.fail(self.err(
                    Code::E108,
                    "`fromAddress` takes an Int address",
                    args.view(0).span(),
                ));
            }
        };
        let inner = targs.first().map(map_ty).unwrap_or(LirType::Any);
        let dst = self.local(LirType::Pointer(Arc::new(inner)));
        self.emit_copy(dst, bits, span);
        Ok((dst, Simple::Other))
    }
    pub(super) fn lower_prim_method(
        &mut self,
        obj: Local,
        ty: &LirType,
        field: &str,
        argv: Vec<Local>,
        span: Span,
    ) -> Result<(Local, Simple), Diagnostic> {
        if field == "toBits" {
            if !matches!(ty, LirType::F64(_) | LirType::F32(_)) {
                return self.fail(self.err(Code::E108, format!("unknown method `{field}`"), span));
            }
            if !argv.is_empty() {
                return self.fail(self.err(Code::E108, "`toBits` takes no args", span));
            }
            let dst = self.local(LirType::I64);
            self.emit(Instr::Call(Box::new(CallData {
                span,
                dsts: vec![dst],
                err: None,
                target: CallTarget::Builtin(
                    if matches!(ty, LirType::F32(_)) {
                        "__rnx_float32_to_bits".into()
                    } else {
                        "__rnx_float_to_bits".into()
                    },
                ),
                args: vec![obj],
            })));
            return Ok((dst, Simple::Other));
        }
        if field != "toString" {
            return self.fail(self.err(Code::E108, format!("unknown method `{field}`"), span));
        }
        if !argv.is_empty() {
            return self.fail(self.err(Code::E108, "`toString` takes no args", span));
        }
        let name = match ty {
            LirType::I64 => "__rnx_int_to_str",
            LirType::U64 => "__rnx_uint_to_str",
            LirType::F64(_) => "__rnx_float_to_str",
            LirType::F32(_) => "__rnx_float32_to_str",
            LirType::Bool => "__rnx_bool_to_str",
            _ => return self.fail(self.err(Code::E108, format!("unknown method `{field}`"), span)),
        };
        let dst = self.local(LirType::Str);
        self.emit(Instr::Call(Box::new(CallData {
            span,
            dsts: vec![dst],
            err: None,
            target: CallTarget::Builtin(name.into()),
            args: vec![obj],
        })));
        Ok((dst, Simple::Other))
    }
    pub(super) fn lower_array_method(
        &mut self,
        obj: Local,
        elem: LirType,
        field: &str,
        args: &impl ArgList<'ast>,
        argv: Vec<Local>,
        span: Span,
    ) -> Result<(Local, Simple), Diagnostic> {
        match field {
            "length" | "len" => {
                if !argv.is_empty() {
                    return self.fail(self.err(
                        Code::E108,
                        format!("`{field}` takes no args"),
                        span,
                    ));
                }
                let dst = self.local(LirType::I64);
                self.emit(Instr::ArrayLen {
                    span,
                    dst,
                    arr: obj,
                });
                Ok((dst, Simple::Int))
            }
            "isEmpty" => {
                if !argv.is_empty() {
                    return self.fail(self.err(Code::E108, "`isEmpty` takes no args", span));
                }
                let len = self.local(LirType::I64);
                self.emit(Instr::ArrayLen {
                    span,
                    dst: len,
                    arr: obj,
                });
                let zero = self.local(LirType::I64);
                self.emit(Instr::Const {
                    span,
                    dst: zero,
                    lit: Lit::Int(0),
                });
                let dst = self.local(LirType::Bool);
                self.emit(Instr::Cmp {
                    span,
                    op: CmpOp::Eq,
                    kind: NumKind::Int,
                    dst,
                    lhs: len,
                    rhs: zero,
                });
                Ok((dst, Simple::Other))
            }
            "pop" => {
                if !argv.is_empty() {
                    return self.fail(self.err(Code::E108, "`pop` takes no args", span));
                }
                let es = self.elem_size_of(obj);
                let len = self.local(LirType::I64);
                self.emit(Instr::ArrayLen {
                    span,
                    dst: len,
                    arr: obj,
                });
                let zero = self.local(LirType::I64);
                self.emit(Instr::Const {
                    span,
                    dst: zero,
                    lit: Lit::Int(0),
                });
                let empty = self.local(LirType::Bool);
                self.emit(Instr::Cmp {
                    span,
                    op: CmpOp::Eq,
                    kind: NumKind::Int,
                    dst: empty,
                    lhs: len,
                    rhs: zero,
                });
                let empty_bb = self.new_block();
                let full_bb = self.new_block();
                let merge = self.new_block();
                self.set_term(Terminator::BrIf {
                    span,
                    cond: empty,
                    then_bb: empty_bb,
                    else_bb: full_bb,
                });
                let dst = self.local(elem.clone());
                if matches!(elem, LirType::I64 | LirType::Bool | LirType::F64(_)) {
                    self.nub_mark(dst);
                }
                self.set_current(empty_bb);
                let null = self.local(LirType::Null);
                self.emit(Instr::Const {
                    span,
                    dst: null,
                    lit: Lit::Null,
                });
                self.emit_copy(dst, null, span);
                self.set_term(Terminator::Br(merge));
                self.set_current(full_bb);
                let esc = self.local(LirType::I64);
                self.emit(Instr::Const {
                    span,
                    dst: esc,
                    lit: Lit::Int(es as i64),
                });
                let got = self.local(LirType::Any);
                self.emit(Instr::Call(Box::new(CallData {
                    span,
                    dsts: vec![got],
                    err: None,
                    target: CallTarget::Builtin("__rnx_array_pop".into()),
                    args: vec![obj, esc],
                })));
                if let Some(tag) = Self::any_box_tag(&elem) {
                    let scalar_elem = matches!(
                        elem,
                        LirType::I64
                            | LirType::I8
                            | LirType::U64
                            | LirType::Bool
                            | LirType::F64(_)
                            | LirType::F32(_)
                    );
                    if matches!(elem, LirType::I64 | LirType::Bool | LirType::F64(_)) {
                        self.emit_any_box(dst, tag, got, span);
                        self.nub_mark(dst);
                    } else {
                        let boxed = self.local(LirType::Any);
                        self.emit_any_box(boxed, tag, got, span);
                        self.emit_copy(dst, boxed, span);
                    }
                    if scalar_elem {
                        self.nub_release(got, span);
                    }
                } else {
                    self.emit_copy(dst, got, span);
                }
                self.set_term(Terminator::Br(merge));
                self.set_current(merge);
                Ok((dst, Simple::Other))
            }
            "map" | "filter" => {
                if argv.len() != 1 {
                    return self.fail(self.err(Code::E108, format!("`{field}` takes 1 arg"), span));
                }
                if self.func.locals.get(argv[0] as usize) != Some(&LirType::Closure) {
                    return self.fail(self.err(
                        Code::E108,
                        format!("`Array.{field}` needs a closure"),
                        span,
                    ));
                }
                let is_map = field == "map";
                let out_elem = if is_map {
                    match args.first_node() {
                        Some(A::Expr::Closure {
                            ret, body, params, ..
                        }) => ret
                            .as_ref()
                            .map(|t| resolve_ty(self.module, t))
                            .or_else(|| {
                                let scopes = &self.scopes;
                                let hint = if params.iter().all(|p| p.ty.is_none()) {
                                    vec![elem.clone()]
                                } else {
                                    Vec::new()
                                };
                                infer_closure_ret(body, params, &hint, &|n| scope_ty_of(scopes, n))
                            })
                            .unwrap_or(LirType::Any),
                        _ => LirType::Any,
                    }
                } else {
                    elem.clone()
                };
                let es_in = elem_size(&elem);
                let es_out = elem_size(&out_elem);
                let len = self.local(LirType::I64);
                self.emit(Instr::ArrayLen {
                    span,
                    dst: len,
                    arr: obj,
                });
                let out = self.local(LirType::Array(Arc::new(out_elem.clone())));
                self.emit(Instr::ArrayNew {
                    span,
                    dst: out,
                    cap: 0,
                    elem_size: es_out,
                });
                let idx = self.local(LirType::I64);
                let zero = self.local(LirType::I64);
                self.emit(Instr::Const {
                    span,
                    dst: zero,
                    lit: Lit::Int(0),
                });
                self.emit_copy(idx, zero, span);
                let one = self.local(LirType::I64);
                self.emit(Instr::Const {
                    span,
                    dst: one,
                    lit: Lit::Int(1),
                });
                let header = self.new_block();
                let lbody = self.new_block();
                let merge = self.new_block();
                self.set_term(Terminator::Br(header));
                self.set_current(header);
                let cmp = self.local(LirType::Bool);
                self.emit(Instr::Cmp {
                    span,
                    op: CmpOp::Lt,
                    kind: NumKind::Int,
                    dst: cmp,
                    lhs: idx,
                    rhs: len,
                });
                self.set_term(Terminator::BrIf {
                    span,
                    cond: cmp,
                    then_bb: lbody,
                    else_bb: merge,
                });
                self.set_current(lbody);
                let item = self.local(elem.clone());
                self.emit(Instr::ArrayGet {
                    span,
                    dst: item,
                    arr: obj,
                    index: idx,
                    elem_size: es_in,
                    unchecked: true,
                });
                if is_map {
                    let res = self.local(out_elem.clone());
                    if matches!(
                        out_elem,
                        LirType::I64 | LirType::Bool | LirType::F64(_) | LirType::Str
                    ) {
                        let tmp = self.local(LirType::Any);
                        self.emit(Instr::Call(Box::new(CallData {
                            span,
                            dsts: vec![tmp],
                            err: None,
                            target: CallTarget::Value(argv[0]),
                            args: vec![item],
                        })));
                        self.emit_any_unbox(res, tmp, span);
                    } else if let Some(st) = self.closure_call_ret(argv[0]) {
                        let tmp = self.local(st);
                        self.emit(Instr::Call(Box::new(CallData {
                            span,
                            dsts: vec![tmp],
                            err: None,
                            target: CallTarget::Value(argv[0]),
                            args: vec![item],
                        })));
                        let boxed = self.coerce_to_slot(tmp, &out_elem, span);
                        self.emit_copy(res, boxed, span);
                    } else {
                        self.emit(Instr::Call(Box::new(CallData {
                            span,
                            dsts: vec![res],
                            err: None,
                            target: CallTarget::Value(argv[0]),
                            args: vec![item],
                        })));
                    }
                    self.emit(Instr::ArrayPush {
                        span,
                        arr: out,
                        value: res,
                        elem_size: es_out,
                    });
                } else {
                    let keep = self.local(LirType::Bool);
                    let tmp = self.local(LirType::Any);
                    self.emit(Instr::Call(Box::new(CallData {
                        span,
                        dsts: vec![tmp],
                        err: None,
                        target: CallTarget::Value(argv[0]),
                        args: vec![item],
                    })));
                    self.emit_any_unbox(keep, tmp, span);
                    let push_bb = self.new_block();
                    let next_bb = self.new_block();
                    self.set_term(Terminator::BrIf {
                        span,
                        cond: keep,
                        then_bb: push_bb,
                        else_bb: next_bb,
                    });
                    self.set_current(push_bb);
                    self.emit(Instr::ArrayPush {
                        span,
                        arr: out,
                        value: item,
                        elem_size: es_out,
                    });
                    self.set_term(Terminator::Br(next_bb));
                    self.set_current(next_bb);
                }
                self.emit(Instr::Arith {
                    span,
                    op: ArithOp::Add,
                    kind: NumKind::Int,
                    dst: idx,
                    lhs: idx,
                    rhs: one,
                });
                self.set_term(Terminator::Br(header));
                self.set_current(merge);
                Ok((out, Simple::Other))
            }
            _ => self.fail(self.err(
                Code::E108,
                format!("unknown method `{field}` on `Array`"),
                span,
            )),
        }
    }
    fn param_payload_type(&self, obj: Local) -> Option<LirType> {
        // Parameters fill consecutive locals: an implicit `this` slot for methods, then one slot
        // per flattened parameter. Rebuild that layout to recover `Result<T, E>` from the signature.
        let params = self.param_tys.get(&*self.func.name)?;
        let mut idx: Local = if self.self_local.is_some() { 1 } else { 0 };
        for (_, ty) in params {
            let lty = self.resolve_here(ty);
            let width = crate::instr::flat_sig(&lty).len() as Local;
            if obj == idx {
                if width != 1 {
                    return None;
                }
                let arg = result_payload_arg(ty)?;
                let pt = self.resolve_here(arg);
                if matches!(pt, LirType::Any | LirType::Null) || !type_resolved(self.module, &pt) {
                    return None;
                }
                return Some(pt);
            }
            idx += width.max(1);
        }
        None
    }
    fn payload_type(&self, obj: Local, fallback: Option<Local>, slot: &LirType) -> LirType {
        if let Some(t) = self
            .payload_chain
            .get(&obj)
            .and_then(|c| c.first())
            .filter(|t| !matches!(t, LirType::Any | LirType::Null))
        {
            return t.clone();
        }
        if let Some(t) = self.param_payload_type(obj) {
            return t;
        }
        if let Some(t) = self
            .local_targs
            .get(&obj)
            .and_then(|a| a.first())
            .filter(|t| !matches!(t, LirType::Any | LirType::Null))
        {
            return t.clone();
        }
        let precise = self
            .precise
            .get(&obj)
            .cloned()
            .filter(|t| !matches!(t, LirType::Any | LirType::Null));
        if let Some(fb) = fallback {
            if let Some(t) = self.func.locals.get(fb as usize) {
                if !matches!(t, LirType::Any | LirType::Null) {
                    if let Some(p) = &precise {
                        if p == t {
                            return p.clone();
                        }
                        if matches!(self.func.locals.get(obj as usize), Some(o) if o == p) {
                            return t.clone();
                        }
                        return p.clone();
                    }
                    return t.clone();
                }
            }
        }
        if let Some(p) = precise {
            return p;
        }
        slot.clone()
    }
    pub(super) fn lower_prelude_enum_method(
        &mut self,
        obj: Local,
        ei: usize,
        ename: &str,
        field: &str,
        args: &impl ArgList<'ast>,
        argv: Vec<Local>,
        span: Span,
    ) -> Result<(Local, Simple), Diagnostic> {
        let (some_name, none_name) = ("Ok", "Err");
        let desc = self
            .module
            .enums
            .get(ei)
            .ok_or_else(|| self.err(Code::E108, format!("unknown enum `{ename}`"), span))?;
        let some_vi = *desc
            .variant_index
            .get(some_name)
            .ok_or_else(|| self.err(Code::E108, format!("`{ename}` has no `{some_name}`"), span))?;
        let none_vi = *desc
            .variant_index
            .get(none_name)
            .ok_or_else(|| self.err(Code::E108, format!("`{ename}` has no `{none_name}`"), span))?;
        let type_name = "Result";
        match field {
            "isOk" | "isErr" => {
                let expect_some = field == "isOk";
                if !argv.is_empty() {
                    return self.fail(self.err(
                        Code::E108,
                        format!("`{field}` takes no args"),
                        span,
                    ));
                }
                let tag = self.local(LirType::I64);
                self.emit(Instr::EnumTag {
                    span,
                    dst: tag,
                    scrut: obj,
                });
                let want = self.local(LirType::I64);
                let vi = if expect_some { some_vi } else { none_vi };
                self.emit(Instr::Const {
                    span,
                    dst: want,
                    lit: Lit::Int(vi as i64),
                });
                let dst = self.local(LirType::Bool);
                self.emit(Instr::Cmp {
                    span,
                    op: CmpOp::Eq,
                    kind: NumKind::Int,
                    dst,
                    lhs: tag,
                    rhs: want,
                });
                Ok((dst, Simple::Other))
            }
            "unwrap" => {
                if !argv.is_empty() {
                    return self.fail(self.err(Code::E108, "`unwrap` takes no args", span));
                }
                let payload_ty = self.module.enums[ei].variants[some_vi]
                    .payload
                    .first()
                    .cloned()
                    .unwrap_or(LirType::Any);
                let tag = self.local(LirType::I64);
                self.emit(Instr::EnumTag {
                    span,
                    dst: tag,
                    scrut: obj,
                });
                let want = self.local(LirType::I64);
                self.emit(Instr::Const {
                    span,
                    dst: want,
                    lit: Lit::Int(some_vi as i64),
                });
                let is_some = self.local(LirType::Bool);
                self.emit(Instr::Cmp {
                    span,
                    op: CmpOp::Eq,
                    kind: NumKind::Int,
                    dst: is_some,
                    lhs: tag,
                    rhs: want,
                });
                let panic_bb = self.new_block();
                let cont = self.new_block();
                self.set_term(Terminator::BrIf {
                    span,
                    cond: is_some,
                    then_bb: cont,
                    else_bb: panic_bb,
                });
                self.set_current(panic_bb);
                let msg = self.local(LirType::Str);
                let prefix = self.local(LirType::Str);
                self.emit(Instr::Const {
                    span,
                    dst: prefix,
                    lit: Lit::Str(std::sync::Arc::from("unwrap of Err: ".to_string())),
                });
                let reason_ty = self.module.enums[ei].variants[none_vi]
                    .payload
                    .first()
                    .cloned()
                    .unwrap_or(LirType::Str);
                let reason_raw = self.local(reason_ty);
                self.emit(Instr::EnumPayload {
                    span,
                    dst: reason_raw,
                    scrut: obj,
                    index: 0,
                });
                let reason = self.local(LirType::Str);
                self.emit_to_str(reason, reason_raw, span);
                self.emit(Instr::Concat {
                    span,
                    dst: msg,
                    lhs: prefix,
                    rhs: reason,
                });
                let catch = self
                    .catch_stack
                    .iter()
                    .rev()
                    .find_map(|c| c.catch_bb.map(|bb| (bb, c.err_local, c.defer_depth)));
                self.set_throw_term(span, msg, catch);
                self.set_current(cont);
                let inner_ty = self.payload_type(obj, None, &payload_ty);
                let dst = self.local(inner_ty.clone());
                let boxable = matches!(
                    inner_ty,
                    LirType::I64 | LirType::Bool | LirType::F64(_) | LirType::Str
                );
                if boxable && inner_ty != payload_ty {
                    let tmp = self.local(payload_ty.clone());
                    self.emit(Instr::EnumPayload {
                        span,
                        dst: tmp,
                        scrut: obj,
                        index: 0,
                    });
                    self.emit_any_unbox(dst, tmp, span);
                } else {
                    self.emit(Instr::EnumPayload {
                        span,
                        dst,
                        scrut: obj,
                        index: 0,
                    });
                }
                let chain = self.shifted_result_chain(obj);
                self.note_extracted(dst, inner_ty.clone(), chain);
                Ok((dst, simple_of(&inner_ty)))
            }
            "unwrapOr" => {
                if argv.len() != 1 {
                    return self.fail(self.err(Code::E108, "`unwrapOr` takes 1 arg", span));
                }
                let payload_ty = self.module.enums[ei].variants[some_vi]
                    .payload
                    .first()
                    .cloned()
                    .unwrap_or(LirType::Any);
                let tag = self.local(LirType::I64);
                self.emit(Instr::EnumTag {
                    span,
                    dst: tag,
                    scrut: obj,
                });
                let want = self.local(LirType::I64);
                self.emit(Instr::Const {
                    span,
                    dst: want,
                    lit: Lit::Int(some_vi as i64),
                });
                let is_some = self.local(LirType::Bool);
                self.emit(Instr::Cmp {
                    span,
                    op: CmpOp::Eq,
                    kind: NumKind::Int,
                    dst: is_some,
                    lhs: tag,
                    rhs: want,
                });
                let some_bb = self.new_block();
                let none_bb = self.new_block();
                let merge = self.new_block();
                self.set_term(Terminator::BrIf {
                    span,
                    cond: is_some,
                    then_bb: some_bb,
                    else_bb: none_bb,
                });
                self.set_current(some_bb);
                let inner_ty = self.payload_type(obj, argv.first().copied(), &payload_ty);
                let got = self.local(inner_ty.clone());
                let boxable = matches!(
                    inner_ty,
                    LirType::I64 | LirType::Bool | LirType::F64(_) | LirType::Str
                );
                if boxable && inner_ty != payload_ty {
                    let tmp = self.local(payload_ty.clone());
                    self.emit(Instr::EnumPayload {
                        span,
                        dst: tmp,
                        scrut: obj,
                        index: 0,
                    });
                    self.emit_any_unbox(got, tmp, span);
                } else {
                    self.emit(Instr::EnumPayload {
                        span,
                        dst: got,
                        scrut: obj,
                        index: 0,
                    });
                }
                self.set_term(Terminator::Br(merge));
                self.set_current(none_bb);
                let fb = self.coerce_to_slot(argv[0], &inner_ty, span);
                self.emit_copy(got, fb, span);
                self.set_term(Terminator::Br(merge));
                self.set_current(merge);
                let mut chain = self
                    .payload_chain
                    .get(&argv[0])
                    .cloned()
                    .unwrap_or_default();
                if chain.is_empty() {
                    chain = self.shifted_result_chain(obj);
                }
                if chain.is_empty() {
                    if let Some(first) = self
                        .local_targs
                        .get(&argv[0])
                        .and_then(|a| a.first().cloned())
                        .filter(|t| !matches!(t, LirType::Any | LirType::Null))
                    {
                        chain = vec![first];
                    }
                }
                self.note_extracted(got, inner_ty.clone(), chain);
                Ok((got, simple_of(&inner_ty)))
            }
            "map" => {
                if argv.len() != 1 {
                    return self.fail(self.err(
                        Code::E108,
                        format!("`{type_name}.map` takes 1 arg"),
                        span,
                    ));
                }
                if self.func.locals.get(argv[0] as usize) != Some(&LirType::Closure) {
                    return self.fail(self.err(
                        Code::E108,
                        format!("`{type_name}.map` needs a closure"),
                        span,
                    ));
                }
                let cb = match args.first_node() {
                    Some(A::Expr::Closure { params, .. }) if params.len() == 1 => argv[0],
                    _ => {
                        return self.fail(self.err(
                            Code::E108,
                            format!("`{type_name}.map` needs a one-parameter closure"),
                            span,
                        ));
                    }
                };
                let tag = self.local(LirType::I64);
                self.emit(Instr::EnumTag {
                    span,
                    dst: tag,
                    scrut: obj,
                });
                let want = self.local(LirType::I64);
                self.emit(Instr::Const {
                    span,
                    dst: want,
                    lit: Lit::Int(some_vi as i64),
                });
                let is_some = self.local(LirType::Bool);
                self.emit(Instr::Cmp {
                    span,
                    op: CmpOp::Eq,
                    kind: NumKind::Int,
                    dst: is_some,
                    lhs: tag,
                    rhs: want,
                });
                let some_bb = self.new_block();
                let none_bb = self.new_block();
                let merge = self.new_block();
                self.set_term(Terminator::BrIf {
                    span,
                    cond: is_some,
                    then_bb: some_bb,
                    else_bb: none_bb,
                });
                self.set_current(some_bb);
                let inner = self.local(LirType::Any);
                self.emit(Instr::EnumPayload {
                    span,
                    dst: inner,
                    scrut: obj,
                    index: 0,
                });
                let mapped = self.emit_value_call(cb, vec![inner], span);
                let mapped_ty = self
                    .closure_call_ret(cb)
                    .or_else(|| {
                        let t = self
                            .func
                            .locals
                            .get(mapped as usize)
                            .cloned()
                            .unwrap_or(LirType::Any);
                        (!matches!(t, LirType::Any | LirType::Null)).then_some(t)
                    })
                    .unwrap_or(LirType::Any);
                let dst = self.local(LirType::Enum(ei));
                self.emit(Instr::EnumNew {
                    span,
                    dst,
                    enu: ei,
                    variant: some_vi,
                    payload: vec![mapped],
                });
                self.set_term(Terminator::Br(merge));
                self.set_current(none_bb);
                let kept = self.local(LirType::Any);
                self.emit(Instr::EnumPayload {
                    span,
                    dst: kept,
                    scrut: obj,
                    index: 0,
                });
                self.emit(Instr::EnumNew {
                    span,
                    dst,
                    enu: ei,
                    variant: none_vi,
                    payload: vec![kept],
                });
                self.set_term(Terminator::Br(merge));
                self.set_current(merge);
                if !matches!(mapped_ty, LirType::Any | LirType::Null) {
                    self.precise.insert(dst, mapped_ty);
                }
                Ok((dst, Simple::Other))
            }
            _ => self.fail(self.err(
                Code::E108,
                format!("unknown method `{field}` on `{type_name}`"),
                span,
            )),
        }
    }
    pub(super) fn thread_wrap_class(&self) -> Option<(usize, String)> {
        self.module
            .class_index
            .get("std.sync.Thread")
            .copied()
            .map(|id| (id, "std.sync.Thread".to_string()))
    }
    pub(super) fn wrap_thread_handle(&mut self, handle: Local, span: Span) -> (Local, Simple) {
        let Some((ci, cname)) = self.thread_wrap_class() else {
            return (handle, Simple::Other);
        };
        let Ok(fi) = self.check_field(ci, "id", span) else {
            return (handle, Simple::Other);
        };
        let nfields = self
            .module
            .classes
            .get(ci)
            .map(|c| c.fields.len())
            .unwrap_or(1);
        let obj = self.local(LirType::Obj(cname.clone().into()));
        self.emit(Instr::ObjNew {
            span,
            dst: obj,
            class: ci,
            instance_size: instance_size(nfields),
        });
        self.emit(Instr::SetField {
            span,
            obj,
            field: fi,
            value: handle,
        });
        (obj, Simple::Other)
    }
    pub(super) fn lower_thread(
        &mut self,
        field: &str,
        args: &impl ArgList<'ast>,
        span: Span,
        wrap: bool,
    ) -> Result<(Local, Simple), Diagnostic> {
        if field != "spawn" {
            return self.fail(self.err(Code::E108, format!("unknown `Thread.{field}`"), span));
        }
        if args.len() != 1 {
            return self.fail(self.err(Code::E108, "`Thread.spawn` takes 1 arg", span));
        }
        if let Some(name) = args.view(0).ident_name() {
            let id = self.module.fn_index.get(&*name).copied().ok_or_else(|| {
                self.err(
                    Code::E108,
                    format!("unknown function `{name}`"),
                    args.view(0).span(),
                )
            })?;
            let target = &self.module.functions[id];
            if !target.params.is_empty() || target.throws {
                return self.fail(self.err(
                    Code::E108,
                    "`Thread.spawn` needs a zero-arg non-throwing function",
                    args.view(0).span(),
                ));
            }
            let ret_tag = result_tag(&target.ret).ok_or_else(|| {
                self.err(
                    Code::E108,
                    "spawned functions must return Int/Bool/Float/String/Null",
                    args.view(0).span(),
                )
            })?;
            // Spawn through the closure form so backends pass ret_tag to the
            // runtime and the result arrives Any-boxed. The bare-func form
            // drops ret_tag at the rnx_thread_spawn boundary, leaving a raw
            // scalar word where join() promises an Any, which native
            // Any consumers dereference as a heap pointer.
            let clo = self.local(LirType::Closure);
            self.emit(Instr::ClosureNew {
                span,
                dst: clo,
                func: id,
                captures: Vec::new(),
                decay: false,
                decay_this: false,
            });
            let dst = self.local(LirType::I64);
            self.emit(Instr::ThreadSpawn {
                span,
                dst,
                func: usize::MAX,
                closure: Some(clo),
                ret_tag,
            });
            if !wrap {
                return Ok((dst, Simple::Other));
            }
            let (out, s) = self.wrap_thread_handle(dst, span);
            return Ok((out, s));
        }
        let (cb, _) = args.view(0).lower(self)?;
        if self.func.locals.get(cb as usize) != Some(&LirType::Closure) {
            return self.fail(self.err(
                Code::E108,
                "`Thread.spawn` needs a function name or closure",
                args.view(0).span(),
            ));
        }
        let ret_ty = match args.view(0).node() {
            Some(A::Expr::Closure {
                ret, body, params, ..
            }) => {
                if !params.is_empty() {
                    return self.fail(self.err(
                        Code::E108,
                        "`Thread.spawn` needs a zero-arg closure",
                        args.view(0).span(),
                    ));
                }
                match ret.as_ref().map(|t| resolve_ty(self.module, t)) {
                    Some(ty) => ty,
                    None => {
                        let scopes = &self.scopes;
                        infer_closure_ret(body, params, &[], &|n| scope_ty_of(scopes, n))
                            .ok_or_else(|| {
                                self.err(
                                    Code::E108,
                                    "annotate the spawned closure return type",
                                    args.view(0).span(),
                                )
                            })?
                    }
                }
            }
            _ => {
                return self.fail(self.err(
                    Code::E108,
                    "`Thread.spawn` needs a function name or closure literal",
                    args.view(0).span(),
                ));
            }
        };
        let ret_tag = result_tag(&ret_ty).ok_or_else(|| {
            self.err(
                Code::E108,
                "spawned closures must return Int/Bool/Float/String/Null",
                args.view(0).span(),
            )
        })?;
        let dst = self.local(LirType::I64);
        self.emit(Instr::ThreadSpawn {
            span,
            dst,
            func: usize::MAX,
            closure: Some(cb),
            ret_tag,
        });
        if !wrap {
            return Ok((dst, Simple::Other));
        }
        let (out, s) = self.wrap_thread_handle(dst, span);
        Ok((out, s))
    }
    pub(super) fn lower_pool_init(
        &mut self,
        field: &str,
        args: &impl ArgList<'ast>,
        span: Span,
    ) -> Result<(Local, Simple), Diagnostic> {
        if field == "new" {
            if args.len() != 1 {
                return self.fail(self.err(Code::E108, "`ThreadPool.new` takes 1 arg", span));
            }
            let (workers, _) = args.view(0).lower(self)?;
            let dst = self.local(LirType::Pool);
            self.emit(Instr::Call(Box::new(CallData {
                span,
                dsts: vec![dst],
                err: None,
                target: CallTarget::Builtin("__rnx_pool_new".into()),
                args: vec![workers],
            })));
            return Ok((dst, Simple::Other));
        }
        if field != "byId" {
            return self.fail(self.err(Code::E108, format!("unknown `ThreadPool.{field}`"), span));
        }
        if args.len() != 2 {
            return self.fail(self.err(Code::E108, "`ThreadPool.byId` takes 2 args", span));
        }
        let (id, _) = args.view(0).lower(self)?;
        let (workers, _) = args.view(1).lower(self)?;
        let dst = self.local(LirType::Pool);
        self.emit(Instr::PoolInit {
            span,
            dst,
            id,
            workers,
        });
        Ok((dst, Simple::Other))
    }
    pub(super) fn lower_cpu(
        &mut self,
        field: &str,
        args: &impl ArgList<'ast>,
        span: Span,
    ) -> Result<(Local, Simple), Diagnostic> {
        if field == "has" {
            if args.len() != 1 {
                return self.fail(self.err(Code::E108, "`CPU.has` takes 1 arg", span));
            }
            let arg = args.view(0);
            let arg_span = arg.span();
            let name = arg.node().and_then(|e| match e {
                A::Expr::Interp(parts) => {
                    let mut text = String::new();
                    for part in parts {
                        match part {
                            A::InterpPart::Text(t) => text.push_str(t),
                            A::InterpPart::Expr(_) => return None,
                        }
                    }
                    Some(text)
                }
                _ => None,
            });
            let Some(name) = name else {
                return self.fail(
                    self.err(Code::E108, "`CPU.has` needs a string literal feature name", arg_span),
                );
            };
            let Some(idx) = frontend::runtime::cpu_feature_index(&name) else {
                return self.fail(
                    self.err(Code::E108, format!("unknown CPU feature `{name}`"), arg_span),
                );
            };
            let idx_local = self.const_int(idx, arg_span);
            let dst = self.local(LirType::Bool);
            self.emit(Instr::Call(Box::new(CallData {
                span,
                dsts: vec![dst],
                err: None,
                target: CallTarget::Builtin("__rnx_cpu_has".into()),
                args: vec![idx_local],
            })));
            return Ok((dst, Simple::Other));
        }
        self.fail(self.err(Code::E108, format!("unknown `CPU.{field}`"), span))
    }
    fn hw_int_arg(
        &mut self,
        args: &impl ArgList<'ast>,
        idx: usize,
        enum_tag_ok: bool,
        irq_vector: bool,
    ) -> Result<Local, Diagnostic> {
        let a = args.view(idx);
        let (v, _) = a.lower(self)?;
        self.deny_tuple(v, "in a hardware call", a.span())?;
        let ty = self
            .func
            .locals
            .get(v as usize)
            .cloned()
            .unwrap_or(LirType::Any);
        let ty = if ty == LirType::Any {
            self.precise.get(&v).cloned().unwrap_or(ty)
        } else {
            ty
        };
        if enum_tag_ok && let LirType::Enum(ei) = ty {
            let dst = self.local(LirType::I64);
            self.emit(Instr::EnumTag {
                span: a.span(),
                dst,
                scrut: v,
            });
            if irq_vector && short_name(&self.module.enums[ei].name) == "Irq" {
                let base = self.const_int(32, a.span());
                let shifted = self.local(LirType::I64);
                self.emit(Instr::Arith {
                    span: a.span(),
                    op: ArithOp::Add,
                    kind: NumKind::Int,
                    dst: shifted,
                    lhs: dst,
                    rhs: base,
                });
                return Ok(shifted);
            }
            return Ok(dst);
        }
        Ok(self.coerce_to_slot(v, &LirType::I64, a.span()))
    }
    fn hw_void_call(
        &mut self,
        name: &str,
        argv: Vec<Local>,
        span: Span,
    ) -> Result<(Local, Simple), Diagnostic> {
        self.emit(Instr::Call(Box::new(CallData {
            span,
            dsts: vec![],
            err: None,
            target: CallTarget::Builtin(name.into()),
            args: argv,
        })));
        let dst = self.local(LirType::Null);
        self.emit(Instr::Const {
            span,
            dst,
            lit: Lit::Null,
        });
        Ok((dst, Simple::Other))
    }
    fn hw_arity(
        &mut self,
        cat: &str,
        field: &str,
        args: &impl ArgList<'ast>,
        want: usize,
        span: Span,
    ) -> Result<(), Diagnostic> {
        if args.len() != want {
            let msg = if want == 0 {
                format!("`{cat}.{field}` takes no args")
            } else {
                format!("`{cat}.{field}` takes {want} args")
            };
            return self.fail(self.err(Code::E108, msg, span));
        }
        Ok(())
    }
    fn asm_arch(cat: &str) -> &'static str {
        if cat == "A64Asm" { "aarch64" } else { "x86_64" }
    }
    fn asm_reg_count(arch: &str) -> i64 {
        if arch == "aarch64" { 48 } else { 32 }
    }
    fn asm_is_vreg(arch: &str, reg: i64) -> bool {
        if arch == "aarch64" { (32..48).contains(&reg) } else { (16..32).contains(&reg) }
    }
    fn asm_implicit_regs(arch: &str, field: &str, explicit_count: usize) -> Vec<i64> {
        if arch == "aarch64" {
            return match field {
                "bl" => vec![0],
                _ => Vec::new(),
            };
        }
        if arch != "x86_64" {
            return Vec::new();
        }
        match field {
            "call" => vec![0],
            "div" | "idiv" | "mul" => vec![0, 2],
            "imul" => {
                if explicit_count == 1 {
                    vec![0, 2]
                } else {
                    Vec::new()
                }
            }
            "rdtsc" => vec![0, 2],
            "rdtscp" => vec![0, 2, 1],
            "syscall" => vec![0, 1, 11],
            "cmpxchg" | "lock_cmpxchg" => vec![0],
            "monitor" => vec![0, 1, 2],
            "mwait" => vec![0, 1],
            "xsetbv" | "rdpmc" | "rdpkru" => vec![1, 0, 2],
            "wrpkru" => vec![0, 1, 2],
            "xsave" | "xrstor" | "xsaveopt" | "xsavec" | "xsaves" | "xrstors" => vec![0, 2],
            "rol" | "ror" | "shl" | "shr" | "sar" => {
                if explicit_count == 1 {
                    vec![1]
                } else {
                    Vec::new()
                }
            }
            "cbw" | "cwde" | "cdqe" => vec![0],
            "cwd" | "cdq" | "cqo" => vec![0, 2],
            "xgetbv" => vec![1, 0, 2],
            _ if field.starts_with("rep_") => {
                let base = &field["rep_".len()..];
                if base.starts_with("movs") || base.starts_with("cmps") {
                    vec![6, 7, 1]
                } else if base.starts_with("lods") {
                    vec![6, 1]
                } else {
                    vec![7, 1]
                }
            }
            _ if field.starts_with("movs")
                || field.starts_with("lods")
                || field.starts_with("cmps") =>
            {
                vec![6, 7]
            }
            _ if field.starts_with("stos") || field.starts_with("scas") => vec![7],
            _ => Vec::new(),
        }
    }
    fn asm_tracked_regs(&self) -> BTreeMap<i64, Local> {
        let mut map = BTreeMap::new();
        for block in &self.blocks {
            for ins in block {
                if let Instr::InlineAsm(data) = ins {
                    for op in &data.operands {
                        if let AsmOperand::Reg { reg, out, .. } = op {
                            if *reg >= 0 {
                                map.insert(*reg, *out);
                            }
                        }
                    }
                }
            }
        }
        map
    }
    fn asm_literal_reg(&self, arg: &ArgView<'ast>, arch: &str) -> Option<i64> {
        fn path_of(e: &A::Expr) -> Vec<String> {
            match e {
                A::Expr::Ident(n) => vec![short_name(n).to_string()],
                A::Expr::Member { base, field } => {
                    let mut p = path_of(&base.node);
                    p.push(field.to_string());
                    p
                }
                _ => Vec::new(),
            }
        }
        let node = arg.node()?;
        let path = path_of(node);
        let vname = path.last()?;
        let mut fallback = None;
        for e in &self.module.enums {
            if short_name(&e.name) != "Reg" {
                continue;
            }
            let Some(&vi) = e.variant_index.get(vname.as_str()) else {
                continue;
            };
            if e.name.contains(arch) {
                return Some(vi as i64);
            }
            if fallback.is_none() {
                fallback = Some(vi as i64);
            }
        }
        fallback
    }
    fn asm_const_local(&self, mut local: Local) -> Option<i64> {
        enum Chase {
            Value(i64),
            Local(Local),
            Unknown,
        }
        for _ in 0..16 {
            let mut found = Chase::Unknown;
            for block in &self.blocks {
                for ins in block {
                    match ins {
                        Instr::Const {
                            dst,
                            lit: Lit::Int(v),
                            ..
                        } if *dst == local => found = Chase::Value(*v),
                        Instr::Const { dst, .. } if *dst == local => found = Chase::Unknown,
                        Instr::EnumNew {
                            dst, variant, ..
                        } if *dst == local => found = Chase::Value(*variant as i64),
                        Instr::Copy { dst, src, .. } | Instr::Cast { dst, src, .. }
                            if *dst == local =>
                        {
                            found = Chase::Local(*src);
                        }
                        Instr::EnumTag { dst, scrut, .. } if *dst == local => {
                            found = Chase::Local(*scrut);
                        }
                        _ => {}
                    }
                }
            }
            match found {
                Chase::Value(v) => return Some(v),
                Chase::Local(next) if next != local => local = next,
                _ => return None,
            }
        }
        None
    }
    fn asm_zero_value(&mut self, arch: &str, reg: i64, span: Span) -> Local {
        if Self::asm_is_vreg(arch, reg) {
            let dst = self.local(LirType::Vec4i);
            let z = self.const_int(0, span);
            self.emit(Instr::VecNew {
                span,
                dst,
                kind: VecKind::I,
                x: z,
                y: z,
                z,
                w: z,
            });
            dst
        } else {
            self.const_int(0, span)
        }
    }
    fn asm_tracked_value(&mut self, arch: &str, reg: i64, span: Span) -> Local {
        match self.asm_tracked_regs().get(&reg).copied() {
            Some(v) => v,
            None => self.asm_zero_value(arch, reg, span),
        }
    }
    fn asm_reg_operand(
        &mut self,
        args: &impl ArgList<'ast>,
        idx: usize,
        arch: &str,
        _span: Span,
    ) -> Result<(i64, Local), Diagnostic> {
        let a = args.view(idx);
        if let Some(vi) = self.asm_literal_reg(&a, arch) {
            let idx_local = self.const_int(vi, a.span());
            return Ok((vi, idx_local));
        }
        let (v, _) = a.lower(self)?;
        if let Some(vi) = self.asm_const_local(v) {
            if (0..=Self::asm_reg_count(arch)).contains(&vi) {
                let idx_local = self.const_int(vi, a.span());
                return Ok((vi, idx_local));
            }
            return self.fail(self.err(
                Code::E108,
                format!("`{idx}` register index {vi} is out of range for {arch}"),
                a.span(),
            ));
        }
        self.fail(self.err(
            Code::E108,
            "register operand must be a literal `Reg` name (for example `Reg.Rax`)",
            a.span(),
        ))
    }
    fn asm_int_value(
        &mut self,
        args: &impl ArgList<'ast>,
        idx: usize,
        literal_reg_ok: bool,
        arch: &str,
        _span: Span,
    ) -> Result<Local, Diagnostic> {
        let a = args.view(idx);
        if literal_reg_ok {
            if let Some(vi) = self.asm_literal_reg(&a, arch) {
                let tracked = self.asm_tracked_regs().get(&vi).copied();
                return Ok(match tracked {
                    Some(v) => v,
                    None => self.asm_zero_value(arch, vi, a.span()),
                });
            }
        }
        let (v, _) = a.lower(self)?;
        self.deny_tuple(v, "in an asm call", a.span())?;
        let ty = self
            .func
            .locals
            .get(v as usize)
            .cloned()
            .unwrap_or(LirType::Any);
        if let LirType::Enum(_) = ty {
            if literal_reg_ok {
                if let Some(vi) = self.asm_const_local(v) {
                    let tracked = self.asm_tracked_regs().get(&vi).copied();
                    return Ok(match tracked {
                        Some(t) => t,
                        None => self.asm_zero_value(arch, vi, a.span()),
                    });
                }
                return self.fail(self.err(
                    Code::E108,
                    "register operand must be a literal `Reg` name",
                    a.span(),
                ));
            }
            let dst = self.local(LirType::I64);
            self.emit(Instr::EnumTag {
                span: a.span(),
                dst,
                scrut: v,
            });
            return Ok(dst);
        }
        Ok(self.coerce_to_slot(v, &LirType::I64, a.span()))
    }
    fn asm_null(&mut self, span: Span) -> (Local, Simple) {
        let dst = self.local(LirType::Null);
        self.emit(Instr::Const {
            span,
            dst,
            lit: Lit::Null,
        });
        (dst, Simple::Other)
    }
    fn lower_asm_table(
        &mut self,
        cat: &str,
        field: &str,
        args: &impl ArgList<'ast>,
        span: Span,
    ) -> Result<(Local, Simple), Diagnostic> {
        let arch = Self::asm_arch(cat);
        if self.unsafe_depth == 0 {
            return self.fail(self.err(
                Code::E202,
                format!("`{cat}.{field}` requires unsafe block"),
                span,
            ));
        }
        match field {
            "read" => {
                self.hw_arity(cat, field, args, 1, span)?;
                let (reg, _) = self.asm_reg_operand(args, 0, arch, span)?;
                if reg == Self::asm_reg_count(arch) {
                    return self.fail(self.err(
                        Code::E108,
                        format!("`{cat}.read` cannot read `Reg.None`"),
                        args.view(0).span(),
                    ));
                }
                let dst = self.local(LirType::I64);
                match self.asm_tracked_regs().get(&reg).copied() {
                    Some(src) if !Self::asm_is_vreg(arch, reg) => {
                        self.emit_copy(dst, src, span);
                    }
                    Some(src) => {
                        let lane = self.const_int(0, span);
                        self.emit(Instr::VecExtract {
                            span,
                            dst,
                            vec: src,
                            lane,
                        });
                    }
                    None => {
                        self.emit(Instr::Const {
                            span,
                            dst,
                            lit: Lit::Int(0),
                        });
                    }
                }
                Ok((dst, Simple::Int))
            }
            "mem" => {
                if args.len() != 4 && args.len() != 3 {
                    return self.fail(self.err(
                        Code::E108,
                        format!("`{cat}.mem` takes 4 args (base, index, scale, disp)"),
                        span,
                    ));
                }
                let base = self.asm_int_value(args, 0, true, arch, span)?;
                let mut addr = base;
                let idx_lit = self.asm_literal_reg(&args.view(1), arch);
                if idx_lit != Some(Self::asm_reg_count(arch)) {
                    let index = self.asm_int_value(args, 1, true, arch, span)?;
                    let (scale, scale_lit) = if args.len() >= 3 {
                        let s = self.hw_int_arg(args, 2, false, false)?;
                        (s, self.asm_const_local(s))
                    } else {
                        (self.const_int(1, span), Some(1))
                    };
                    if let Some(sv) = scale_lit {
                        if !matches!(sv, 1 | 2 | 4 | 8) {
                            return self.fail(self.err(
                                Code::E108,
                                format!("`{cat}.mem` scale must be 1, 2, 4, or 8, got {sv}"),
                                span,
                            ));
                        }
                    }
                    let term = if scale_lit == Some(1) {
                        index
                    } else {
                        let t = self.local(LirType::I64);
                        self.emit(Instr::Arith {
                            span,
                            op: ArithOp::Mul,
                            kind: NumKind::Int,
                            dst: t,
                            lhs: index,
                            rhs: scale,
                        });
                        t
                    };
                    let summed = self.local(LirType::I64);
                    self.emit(Instr::Arith {
                        span,
                        op: ArithOp::Add,
                        kind: NumKind::Int,
                        dst: summed,
                        lhs: addr,
                        rhs: term,
                    });
                    addr = summed;
                } else if args.len() >= 3 {
                    let s = self.hw_int_arg(args, 2, false, false)?;
                    if let Some(sv) = self.asm_const_local(s) {
                        if !matches!(sv, 1 | 2 | 4 | 8) {
                            return self.fail(self.err(
                                Code::E108,
                                format!("`{cat}.mem` scale must be 1, 2, 4, or 8, got {sv}"),
                                span,
                            ));
                        }
                    }
                }
                if args.len() == 4 {
                    let disp = self.hw_int_arg(args, 3, false, false)?;
                    if self.asm_const_local(disp) != Some(0) {
                        let summed = self.local(LirType::I64);
                        self.emit(Instr::Arith {
                            span,
                            op: ArithOp::Add,
                            kind: NumKind::Int,
                            dst: summed,
                            lhs: addr,
                            rhs: disp,
                        });
                        addr = summed;
                    }
                }
                Ok((addr, Simple::Int))
            }
            "cpuid" if arch == "x86_64" => {
                self.hw_arity(cat, field, args, 0, span)?;
                let mut operands = Vec::with_capacity(4);
                for reg in [0i64, 1, 2, 3] {
                    let idx_local = self.const_int(reg, span);
                    let src = self.asm_tracked_value(arch, reg, span);
                    let out = self.local(LirType::I64);
                    operands.push(AsmOperand::Reg {
                        idx: idx_local,
                        reg,
                        src,
                        out,
                        kind: AsmRegKind::Reg,
                    });
                }
                self.emit(Instr::InlineAsm(Box::new(InlineAsmData {
                    span,
                    arch: Arc::from(arch),
                    mnemonic: Arc::from("cpuid"),
                    operands,
                    implicit_tail: 4,
                })));
                Ok(self.asm_null(span))
            }
            "label" => self.fail(self.err(
                Code::E108,
                "`#[RootASM]` labels are not supported yet",
                span,
            )),
            _ => {
                let forms: Vec<&'static crate::asm_table::AsmInstr> =
                    crate::asm_table::lookup_all(arch, field);
                if forms.is_empty() {
                    return self.fail(self.err(
                        Code::E108,
                        format!("unknown `{cat}.{field}` instruction for {arch}"),
                        span,
                    ));
                }
                enum Cls {
                    RegLit(i64),
                    MemCall,
                    SymCall(String),
                    Label(String),
                    IntOther,
                }
                fn is_sym_call(node: Option<&A::Expr>, cat: &str) -> bool {
                    let Some(A::Expr::Call { callee, .. }) = node else {
                        return false;
                    };
                    match &callee.node {
                        A::Expr::Member { base, field } if &**field == "sym" => {
                            match &base.node {
                                A::Expr::Ident(root) => {
                                    short_name(root) == cat
                                        || root.ends_with(&format!(".{cat}"))
                                }
                                _ => false,
                            }
                        }
                        A::Expr::Ident(n) => short_name(n) == "sym",
                        _ => false,
                    }
                }
                fn sym_call_name(node: Option<&A::Expr>, cat: &str) -> Option<String> {
                    let Some(A::Expr::Call { callee, args, .. }) = node else {
                        return None;
                    };
                    let is_sym = match &callee.node {
                        A::Expr::Member { base, field } if &**field == "sym" => {
                            match &base.node {
                                A::Expr::Ident(root) => {
                                    short_name(root) == cat
                                        || root.ends_with(&format!(".{cat}"))
                                }
                                _ => false,
                            }
                        }
                        A::Expr::Ident(n) => short_name(n) == "sym",
                        _ => false,
                    };
                    if !is_sym || args.len() != 1 {
                        return None;
                    }
                    match &args[0].value.node {
                        A::Expr::Ident(n) => Some(n.to_string()),
                        _ => None,
                    }
                }
                fn is_mem_call(node: Option<&A::Expr>, cat: &str) -> bool {
                    let Some(A::Expr::Call { callee, .. }) = node else {
                        return false;
                    };
                    let A::Expr::Member { base, field } = &callee.node else {
                        return false;
                    };
                    if &**field != "mem" {
                        return false;
                    }
                    match &base.node {
                        A::Expr::Ident(root) => {
                            short_name(root) == cat || root.ends_with(&format!(".{cat}"))
                        }
                        _ => false,
                    }
                }
                let is_branch = matches!(
                    field,
                    "jmp" | "je" | "jne" | "jl" | "jge" | "jle" | "jg" | "ja" | "jae"
                        | "jbe" | "jb" | "call" | "b" | "bl" | "beq" | "bne" | "blt"
                        | "bge" | "ble" | "bgt" | "bhi" | "bls" | "bhs" | "blo" | "cbz"
                        | "cbnz" | "tbz" | "tbnz"
                );
                let mut classes: Vec<Cls> = Vec::with_capacity(args.len());
                for i in 0..args.len() {
                    let a = args.view(i);
                    if let Some(name) = sym_call_name(a.node(), cat) {
                        classes.push(Cls::SymCall(name));
                    } else if is_sym_call(a.node(), cat) {
                        return self.fail(self.err(
                            Code::E108,
                            "`sym(...)` needs a function name",
                            a.span(),
                        ));
                    } else if let Some(vi) = self.asm_literal_reg(&a, arch) {
                        classes.push(Cls::RegLit(vi));
                    } else if is_mem_call(a.node(), cat) {
                        classes.push(Cls::MemCall);
                    } else if is_branch {
                        if let Some(name) = a.ident_name() {
                            if self.func.naked {
                                if !valid_asm_label_name(&name) {
                                    return self.fail(self.err(
                                        Code::E108,
                                        format!(
                                            "invalid label `{name}` in `#[RootASM]` function"
                                        ),
                                        a.span(),
                                    ));
                                }
                                classes.push(Cls::Label(name.to_string()));
                            } else if self.lookup(&name).is_none()
                                && !self.mod_consts.contains_key(&*name)
                            {
                                return self.fail(self.err(
                                    Code::E108,
                                    "`#[RootASM]` labels are not supported yet",
                                    a.span(),
                                ));
                            } else {
                                classes.push(Cls::IntOther);
                            }
                        } else {
                            classes.push(Cls::IntOther);
                        }
                    } else {
                        classes.push(Cls::IntOther);
                    }
                }
                for (i, cls) in classes.iter_mut().enumerate() {
                    if let Cls::SymCall(name) = cls {
                        let resolved = if self.module.fn_index.contains_key(name.as_str()) {
                            Some(name.clone())
                        } else {
                            let suffix = format!(".{name}");
                            let mut hits = self
                                .module
                                .fn_index
                                .keys()
                                .filter(|k| k.ends_with(&suffix))
                                .map(|k| k.to_string());
                            match (hits.next(), hits.next()) {
                                (Some(one), None) => Some(one),
                                _ => None,
                            }
                        };
                        match resolved {
                            Some(r) => *name = r,
                            None => {
                                return self.fail(self.err(
                                    Code::E108,
                                    format!("unknown function `{name}` in `sym(...)`"),
                                    args.view(i).span(),
                                ));
                            }
                        }
                    }
                }
                let mut best: Option<(usize, &'static crate::asm_table::AsmInstr)> = None;
                for e in &forms {
                    if e.kinds.len() != args.len() {
                        continue;
                    }
                    let mut score = 0usize;
                    let mut ok = true;
                    for (cls, want) in classes.iter().zip(e.kinds.iter()) {
                        let m = match (cls, *want) {
                            (Cls::RegLit(vi), "vreg") if Self::asm_is_vreg(arch, *vi) => Some(0),
                            (Cls::RegLit(vi), "reg") if !Self::asm_is_vreg(arch, *vi) => Some(0),
                            (Cls::RegLit(vi), "wreg") if !Self::asm_is_vreg(arch, *vi) => Some(1),
                            (Cls::MemCall, "mem") => Some(0),
                            (Cls::SymCall(_), "imm") | (Cls::Label(_), "imm") => Some(0),
                            (Cls::IntOther, "imm") | (Cls::IntOther, "mem") => Some(0),
                            _ => None,
                        };
                        match m {
                            Some(s2) => score += s2,
                            None => {
                                ok = false;
                                break;
                            }
                        }
                    }
                    if ok && best.is_none_or(|(bs, _)| score < bs) {
                        best = Some((score, e));
                    }
                }
                let Some((_, entry)) = best else {
                    let avail = forms
                        .iter()
                        .map(|e| format!("[{}]", e.kinds.join(", ")))
                        .collect::<Vec<_>>()
                        .join(" ");
                    return self.fail(self.err(
                        Code::E108,
                        format!(
                            "`{cat}.{field}` has no form for these operands; available forms: {avail}"
                        ),
                        span,
                    ));
                };
                let kinds: &'static [&'static str] = entry.kinds;
                let mut operands = Vec::with_capacity(args.len());
                for (i, want) in kinds.iter().enumerate() {
                    let a = args.view(i);
                    match *want {
                        "mem" => {
                            let addr = self.hw_int_arg(args, i, true, false)?;
                            operands.push(AsmOperand::Mem { addr });
                        }
                        "imm" => {
                            if let Cls::SymCall(name) = &classes[i] {
                                operands.push(AsmOperand::Sym {
                                    name: Arc::from(name.as_str()),
                                });
                                continue;
                            }
                            if let Cls::Label(name) = &classes[i] {
                                self.asm_label_refs.push((name.clone(), a.span()));
                                operands.push(AsmOperand::Label {
                                    name: Arc::from(name.as_str()),
                                });
                                continue;
                            }
                            let (v, _) = a.lower(self)?;
                            self.deny_tuple(v, "in an asm instruction", a.span())?;
                            let ty = self
                                .func
                                .locals
                                .get(v as usize)
                                .cloned()
                                .unwrap_or(LirType::Any);
                            let src = if matches!(ty, LirType::Enum(_)) {
                                if self.asm_const_local(v).is_none() {
                                    return self.fail(self.err(
                                        Code::E108,
                                        "register operand must be a literal `Reg` name",
                                        a.span(),
                                    ));
                                }
                                self.hw_int_arg(args, i, true, false)?
                            } else {
                                self.coerce_to_slot(v, &LirType::I64, a.span())
                            };
                            operands.push(AsmOperand::Imm { src });
                        }
                        "reg" | "wreg" | "vreg" => {
                            let (vi, idx_local) = self.asm_reg_operand(args, i, arch, span)?;
                            if vi == Self::asm_reg_count(arch) {
                                return self.fail(self.err(
                                    Code::E108,
                                    format!("`Reg.None` is not a `{field}` operand"),
                                    a.span(),
                                ));
                            }
                            let kind = if *want == "vreg" || Self::asm_is_vreg(arch, vi) {
                                AsmRegKind::VReg
                            } else if *want == "wreg" {
                                AsmRegKind::WReg
                            } else {
                                AsmRegKind::Reg
                            };
                            let src = self.asm_tracked_value(arch, vi, a.span());
                            let out = self.local(match kind {
                                AsmRegKind::VReg => LirType::Vec4i,
                                _ => LirType::I64,
                            });
                            operands.push(AsmOperand::Reg {
                                idx: idx_local,
                                reg: vi,
                                src,
                                out,
                                kind,
                            });
                        }
                        other => {
                            return self.fail(self.err(
                                Code::E108,
                                format!("unknown operand kind `{other}` for `{field}`"),
                                span,
                            ));
                        }
                    }
                }
                let explicit_count = operands.len();
                let implicit_kind = operands.iter().find_map(|op| match op {
                    AsmOperand::Reg { kind, .. } => Some(*kind),
                    _ => None,
                });
                for reg in Self::asm_implicit_regs(arch, field, explicit_count) {
                    if operands
                        .iter()
                        .any(|op| matches!(op, AsmOperand::Reg { reg: r, .. } if *r == reg))
                    {
                        continue;
                    }
                    let kind = if matches!(field, "div" | "idiv" | "cmpxchg")
                        && implicit_kind == Some(AsmRegKind::WReg)
                    {
                        AsmRegKind::WReg
                    } else {
                        AsmRegKind::Reg
                    };
                    let src = self.asm_tracked_value(arch, reg, span);
                    let out = self.local(LirType::I64);
                    operands.push(AsmOperand::Reg {
                        idx: self.const_int(reg, span),
                        reg,
                        src,
                        out,
                        kind,
                    });
                }
                let implicit_tail = (operands.len() - explicit_count) as u32;
                self.emit(Instr::InlineAsm(Box::new(InlineAsmData {
                    span,
                    arch: Arc::from(arch),
                    mnemonic: Arc::from(field),
                    operands,
                    implicit_tail,
                })));
                Ok(self.asm_null(span))
            }
        }
    }
    pub(super) fn lower_hw(
        &mut self,
        cat: &str,
        field: &str,
        args: &impl ArgList<'ast>,
        span: Span,
    ) -> Result<(Local, Simple), Diagnostic> {
        match cat {
            "X86Asm" | "A64Asm" => self.lower_asm_table(cat, field, args, span),
            "Interrupts" => match field {
                "register" => {
                    self.hw_arity(cat, field, args, 2, span)?;
                    let name = args.view(1).ident_name().ok_or_else(|| {
                        self.err(
                            Code::E108,
                            "`Interrupts.register` needs a function name",
                            args.view(1).span(),
                        )
                    })?;
                    let id = match self.module.fn_index.get(&*name).copied() {
                        Some(id) => id,
                        None => {
                            let suffix = format!(".{name}");
                            let mut found: Vec<usize> = self
                                .module
                                .fn_index
                                .iter()
                                .filter(|(k, _)| k.ends_with(&suffix))
                                .map(|(_, id)| *id)
                                .collect();
                            match found.len() {
                                1 => found.pop().unwrap(),
                                0 => {
                                    return self.fail(self.err(
                                        Code::E108,
                                        format!("unknown function `{name}`"),
                                        args.view(1).span(),
                                    ));
                                }
                                _ => {
                                    return self.fail(self.err(
                                        Code::E108,
                                        format!("ambiguous function `{name}`"),
                                        args.view(1).span(),
                                    ));
                                }
                            }
                        }
                    };
                    let target = &self.module.functions[id];
                    if !target.params.is_empty() || target.throws {
                        return self.fail(self.err(
                            Code::E108,
                            "`Interrupts.register` needs a zero-arg non-throwing function",
                            args.view(1).span(),
                        ));
                    }
                    let vector = self.hw_int_arg(args, 0, true, true)?;
                    let fid = self.local(LirType::I64);
                    self.emit(Instr::Const {
                        span,
                        dst: fid,
                        lit: Lit::Int(id as i64),
                    });
                    let clo = self.local(LirType::Closure);
                    self.emit(Instr::ClosureNew {
                        span,
                        dst: clo,
                        func: id,
                        captures: vec![],
                        decay: false,
                        decay_this: false,
                    });
                    self.emit(Instr::Call(Box::new(CallData {
                        span,
                        dsts: vec![],
                        err: None,
                        target: CallTarget::Builtin("__rnx_hw_register_code".into()),
                        args: vec![fid, clo],
                    })));
                    let dst = self.local(LirType::Bool);
                    self.emit(Instr::Call(Box::new(CallData {
                        span,
                        dsts: vec![dst],
                        err: None,
                        target: CallTarget::Builtin("__rnx_hw_register".into()),
                        args: vec![vector, fid],
                    })));
                    Ok((dst, Simple::Other))
                }
                "enable" => {
                    self.hw_arity(cat, field, args, 0, span)?;
                    self.hw_void_call("__rnx_hw_enable", vec![], span)
                }
                "disable" => {
                    self.hw_arity(cat, field, args, 0, span)?;
                    self.hw_void_call("__rnx_hw_disable", vec![], span)
                }
                "enabled" => {
                    self.hw_arity(cat, field, args, 0, span)?;
                    let dst = self.local(LirType::Bool);
                    self.emit(Instr::Call(Box::new(CallData {
                        span,
                        dsts: vec![dst],
                        err: None,
                        target: CallTarget::Builtin("__rnx_hw_enabled".into()),
                        args: vec![],
                    })));
                    Ok((dst, Simple::Other))
                }
                "end" => {
                    self.hw_arity(cat, field, args, 1, span)?;
                    let vector = self.hw_int_arg(args, 0, true, true)?;
                    self.hw_void_call("__rnx_hw_end", vec![vector], span)
                }
                _ => self.fail(self.err(Code::E108, format!("unknown `{cat}.{field}`"), span)),
            },
            "Asm" => match field {
                "waitForInterrupt" => {
                    self.hw_arity(cat, field, args, 0, span)?;
                    self.hw_void_call("__rnx_asm_wait", vec![], span)
                }
                "pause" => {
                    self.hw_arity(cat, field, args, 0, span)?;
                    self.hw_void_call("__rnx_asm_pause", vec![], span)
                }
                "memoryBarrier" => {
                    self.hw_arity(cat, field, args, 0, span)?;
                    self.hw_void_call("__rnx_asm_barrier", vec![], span)
                }
                "rdtsc" => {
                    self.hw_arity(cat, field, args, 0, span)?;
                    let dst = self.local(LirType::I64);
                    self.emit(Instr::Call(Box::new(CallData {
                        span,
                        dsts: vec![dst],
                        err: None,
                        target: CallTarget::Builtin("__rnx_rdtsc".into()),
                        args: vec![],
                    })));
                    Ok((dst, Simple::Int))
                }
                "dsb" => {
                    self.hw_arity(cat, field, args, 0, span)?;
                    self.hw_void_call("__rnx_asm_dsb", vec![], span)
                }
                "dmb" => {
                    self.hw_arity(cat, field, args, 0, span)?;
                    self.hw_void_call("__rnx_asm_dmb", vec![], span)
                }
                "isb" => {
                    self.hw_arity(cat, field, args, 0, span)?;
                    self.hw_void_call("__rnx_asm_isb", vec![], span)
                }
                _ => self.fail(self.err(Code::E108, format!("unknown `{cat}.{field}`"), span)),
            },
            "Ports" => match field {
                "in" | "out" => {
                    let want = if field == "in" { 1 } else { 2 };
                    self.hw_arity(cat, field, args, want, span)?;
                    if self.unsafe_depth == 0 {
                        return self.fail(self.err(
                            Code::E202,
                            format!("`Ports.{field}` requires unsafe block"),
                            span,
                        ));
                    }
                    if field == "in" {
                        let port = self.hw_int_arg(args, 0, false, false)?;
                        let dst = self.local(LirType::I64);
                        self.emit(Instr::Call(Box::new(CallData {
                            span,
                            dsts: vec![dst],
                            err: None,
                            target: CallTarget::Builtin("__rnx_port_in".into()),
                            args: vec![port],
                        })));
                        Ok((dst, Simple::Int))
                    } else {
                        let port = self.hw_int_arg(args, 0, false, false)?;
                        let value = self.hw_int_arg(args, 1, false, false)?;
                        self.hw_void_call("__rnx_port_out", vec![port, value], span)
                    }
                }
                _ => self.fail(self.err(Code::E108, format!("unknown `{cat}.{field}`"), span)),
            },
            "SysRegs" => match field {
                "read" => {
                    self.hw_arity(cat, field, args, 1, span)?;
                    let reg = self.hw_int_arg(args, 0, true, false)?;
                    let dst = self.local(LirType::I64);
                    self.emit(Instr::Call(Box::new(CallData {
                        span,
                        dsts: vec![dst],
                        err: None,
                        target: CallTarget::Builtin("__rnx_sysreg_read".into()),
                        args: vec![reg],
                    })));
                    Ok((dst, Simple::Int))
                }
                "write" => {
                    self.hw_arity(cat, field, args, 2, span)?;
                    let reg = self.hw_int_arg(args, 0, true, false)?;
                    let value = self.hw_int_arg(args, 1, false, false)?;
                    self.hw_void_call("__rnx_sysreg_write", vec![reg, value], span)
                }
                _ => self.fail(self.err(Code::E108, format!("unknown `{cat}.{field}`"), span)),
            },
            "Msrs" => match field {
                "read" => {
                    self.hw_arity(cat, field, args, 1, span)?;
                    let index = self.hw_int_arg(args, 0, false, false)?;
                    let dst = self.local(LirType::I64);
                    self.emit(Instr::Call(Box::new(CallData {
                        span,
                        dsts: vec![dst],
                        err: None,
                        target: CallTarget::Builtin("__rnx_msr_read".into()),
                        args: vec![index],
                    })));
                    Ok((dst, Simple::Int))
                }
                "write" => {
                    self.hw_arity(cat, field, args, 2, span)?;
                    if self.unsafe_depth == 0 {
                        return self.fail(self.err(
                            Code::E202,
                            format!("`Msrs.{field}` requires unsafe block"),
                            span,
                        ));
                    }
                    let index = self.hw_int_arg(args, 0, false, false)?;
                    let value = self.hw_int_arg(args, 1, false, false)?;
                    self.hw_void_call("__rnx_msr_write", vec![index, value], span)
                }
                _ => self.fail(self.err(Code::E108, format!("unknown `{cat}.{field}`"), span)),
            },
            "Cpuid" => {
                let which = match field {
                    "eax" => 0,
                    "ebx" => 1,
                    "ecx" => 2,
                    "edx" => 3,
                    _ => return self.fail(self.err(Code::E108, format!("unknown `{cat}.{field}`"), span)),
                };
                self.hw_arity(cat, field, args, 2, span)?;
                let leaf = self.hw_int_arg(args, 0, false, false)?;
                let subleaf = self.hw_int_arg(args, 1, false, false)?;
                let which_local = self.const_int(which, span);
                let dst = self.local(LirType::I64);
                self.emit(Instr::Call(Box::new(CallData {
                    span,
                    dsts: vec![dst],
                    err: None,
                    target: CallTarget::Builtin("__rnx_cpuid".into()),
                    args: vec![leaf, subleaf, which_local],
                })));
                Ok((dst, Simple::Int))
            }
            "Paging" => match field {
                "cr3Read" => {
                    self.hw_arity(cat, field, args, 0, span)?;
                    let dst = self.local(LirType::I64);
                    self.emit(Instr::Call(Box::new(CallData {
                        span,
                        dsts: vec![dst],
                        err: None,
                        target: CallTarget::Builtin("__rnx_cr3_read".into()),
                        args: vec![],
                    })));
                    Ok((dst, Simple::Int))
                }
                "cr3Write" => {
                    self.hw_arity(cat, field, args, 1, span)?;
                    if self.unsafe_depth == 0 {
                        return self.fail(self.err(
                            Code::E202,
                            format!("`Paging.{field}` requires unsafe block"),
                            span,
                        ));
                    }
                    let value = self.hw_int_arg(args, 0, false, false)?;
                    self.hw_void_call("__rnx_cr3_write", vec![value], span)
                }
                "invlpg" => {
                    self.hw_arity(cat, field, args, 1, span)?;
                    if self.unsafe_depth == 0 {
                        return self.fail(self.err(
                            Code::E202,
                            format!("`Paging.{field}` requires unsafe block"),
                            span,
                        ));
                    }
                    let addr = self.hw_int_arg(args, 0, false, false)?;
                    self.hw_void_call("__rnx_invlpg", vec![addr], span)
                }
                _ => self.fail(self.err(Code::E108, format!("unknown `{cat}.{field}`"), span)),
            },
            "Cache" => match field {
                "dcCvac" => {
                    self.hw_arity(cat, field, args, 1, span)?;
                    if self.unsafe_depth == 0 {
                        return self.fail(self.err(
                            Code::E202,
                            format!("`Cache.{field}` requires unsafe block"),
                            span,
                        ));
                    }
                    let addr = self.hw_int_arg(args, 0, false, false)?;
                    self.hw_void_call("__rnx_dc_cvac", vec![addr], span)
                }
                "icIvau" => {
                    self.hw_arity(cat, field, args, 1, span)?;
                    if self.unsafe_depth == 0 {
                        return self.fail(self.err(
                            Code::E202,
                            format!("`Cache.{field}` requires unsafe block"),
                            span,
                        ));
                    }
                    let addr = self.hw_int_arg(args, 0, false, false)?;
                    self.hw_void_call("__rnx_ic_ivau", vec![addr], span)
                }
                _ => self.fail(self.err(Code::E108, format!("unknown `{cat}.{field}`"), span)),
            },
            _ => self.fail(self.err(Code::E108, format!("unknown `{cat}.{field}`"), span)),
        }
    }
    pub(super) fn pool_task_target(
        &mut self,
        arg: ArgView<'ast>,
        what: &str,
        need_params: usize,
        need_tag: bool,
    ) -> Result<(usize, Option<Local>, u32), Diagnostic> {
        if let Some(name) = arg.ident_name() {
            let id = self.module.fn_index.get(&*name).copied().ok_or_else(|| {
                self.err(
                    Code::E108,
                    format!("unknown function `{name}`"),
                    arg.span(),
                )
            })?;
            let target = &self.module.functions[id];
            if target.throws {
                return self.fail(self.err(
                    Code::E108,
                    format!("`{what}` needs a non-throwing function"),
                    arg.span(),
                ));
            }
            if target.params.len() != need_params {
                return self.fail(self.err(
                    Code::E108,
                    format!("`{what}` needs a {need_params}-arg function"),
                    arg.span(),
                ));
            }
            if need_params == 1 && target.params[0] != LirType::I64 {
                return self.fail(self.err(
                    Code::E108,
                    format!("`{what}` needs a one-Int-arg function"),
                    arg.span(),
                ));
            }
            let tag = match result_tag(&target.ret) {
                Some(tag) => tag,
                None if need_tag => {
                    return self.fail(self.err(
                        Code::E108,
                        "tasks must return Int/Bool/Float/String/Null",
                        arg.span(),
                    ));
                }
                None => 6,
            };
            return Ok((id, None, tag));
        }
        let (cb, _) = arg.lower(self)?;
        if self.func.locals.get(cb as usize) != Some(&LirType::Closure) {
            return self.fail(self.err(
                Code::E108,
                format!("`{what}` needs a function name or closure literal"),
                arg.span(),
            ));
        }
        let ret_ty = match arg.node() {
            Some(A::Expr::Closure {
                ret, body, params, ..
            }) => {
                if params.len() != need_params {
                    return self.fail(self.err(
                        Code::E108,
                        format!("`{what}` needs a {need_params}-arg closure"),
                        arg.span(),
                    ));
                }
                if !need_tag {
                    LirType::Null
                } else {
                    match ret.as_ref().map(|t| resolve_ty(self.module, t)) {
                        Some(ty) => ty,
                        None => {
                            let scopes = &self.scopes;
                            infer_closure_ret(body, params, &[], &|n| scope_ty_of(scopes, n))
                                .ok_or_else(|| {
                                    self.err(
                                        Code::E108,
                                        "annotate the task closure return type",
                                        arg.span(),
                                    )
                                })?
                        }
                    }
                }
            }
            _ => {
                return self.fail(self.err(
                    Code::E108,
                    format!("`{what}` needs a function name or closure literal"),
                    arg.span(),
                ));
            }
        };
        let tag = match result_tag(&ret_ty) {
            Some(tag) => tag,
            None if need_tag => {
                return self.fail(self.err(
                    Code::E108,
                    "tasks must return Int/Bool/Float/String/Null",
                    arg.span(),
                ));
            }
            None => 6,
        };
        Ok((usize::MAX, Some(cb), tag))
    }
    pub(super) fn lower_pool_method(
        &mut self,
        obj: Local,
        field: &str,
        args: &impl ArgList<'ast>,
        span: Span,
    ) -> Result<(Local, Simple), Diagnostic> {
        match field {
            "submit" => {
                if args.len() != 1 {
                    return self.fail(self.err(Code::E108, "`submit` takes 1 arg", span));
                }
                let (func, closure, tag) = self.pool_task_target(args.view(0), "submit", 0, true)?;
                let dst = self.local(LirType::Pointer(Arc::new(LirType::Any)));
                self.emit(Instr::PoolSubmit {
                    span,
                    dst,
                    pool: obj,
                    func,
                    arg: None,
                    closure,
                    ret_tag: tag,
                });
                return Ok((dst, Simple::Other));
            }
            "submitArg" => {
                if args.len() != 2 {
                    return self.fail(self.err(Code::E108, "`submitArg` takes 2 args", span));
                }
                let (func, closure, tag) = self.pool_task_target(args.view(0), "submitArg", 1, true)?;
                let (av, _) = args.view(1).lower(self)?;
                let dst = self.local(LirType::Pointer(Arc::new(LirType::Any)));
                self.emit(Instr::PoolSubmit {
                    span,
                    dst,
                    pool: obj,
                    func,
                    arg: Some(av),
                    closure,
                    ret_tag: tag,
                });
                return Ok((dst, Simple::Other));
            }
            "parallelFor" => {
                if args.len() != 4 {
                    return self.fail(self.err(Code::E108, "`parallelFor` takes 4 args", span));
                }
                let (func, closure, _) =
                    self.pool_task_target(args.view(3), "parallelFor", 1, false)?;
                let (start, _) = args.view(0).lower(self)?;
                let (end, _) = args.view(1).lower(self)?;
                let (chunk, _) = args.view(2).lower(self)?;
                self.emit(Instr::PoolParallelFor {
                    span,
                    pool: obj,
                    start,
                    end,
                    chunk,
                    func,
                    closure,
                });
            }
            "join" => {
                if !args.is_empty() {
                    return self.fail(self.err(Code::E108, "`join` takes no args", span));
                }
                self.emit(Instr::PoolJoin { span, pool: obj });
            }
            "shutdown" => {
                if !args.is_empty() {
                    return self.fail(self.err(Code::E108, "`shutdown` takes no args", span));
                }
                self.emit(Instr::PoolShutdown { span, pool: obj });
            }
            _ => {
                return self.fail(self.err(
                    Code::E108,
                    format!("unknown pool method `{field}`"),
                    span,
                ));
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
    pub(super) fn lower_channel_send(
        &mut self,
        obj: Local,
        argv: Vec<Local>,
        span: Span,
        class: String,
    ) -> Result<(Local, Simple), Diagnostic> {
        if argv.len() != 1 {
            return self.fail(self.err(Code::E108, "`Channel.send` takes 1 arg", span));
        }
        let v = argv[0];
        self.deny_tuple(v, "in a channel send", span)?;
        let vty = self
            .func
            .locals
            .get(v as usize)
            .cloned()
            .unwrap_or(LirType::Any);
        let builtin = match &vty {
            LirType::I64
            | LirType::Bool
            | LirType::F64(_)
            | LirType::Null
            | LirType::Pointer(_) => "__rnx_sync_channel_send",
            LirType::Str => "__rnx_sync_channel_send_str",
            LirType::Obj(_) => "__rnx_sync_channel_send_obj",
            LirType::Array(_) => "__rnx_sync_channel_send_array",
            _ => {
                return self.fail(self.err(
                    Code::E108,
                    "channel send needs Int, Float, String, Array, or Object; cast with `as` first",
                    span,
                ));
            }
        };
        let ci = match self.module.class_index.get(class.as_str()).copied() {
            Some(ci) => ci,
            None => {
                return self.fail(self.err(Code::E108, format!("unknown class `{class}`"), span));
            }
        };
        let fi = self.check_field(ci, "id", span)?;
        let idl = self.local(LirType::I64);
        self.emit(Instr::GetField {
            span,
            dst: idl,
            obj,
            field: fi,
        });
        let v = if builtin == "__rnx_sync_channel_send" {
            self.coerce_to_slot(v, &LirType::Any, span)
        } else {
            v
        };
        self.emit(Instr::Call(Box::new(CallData {
            span,
            dsts: vec![],
            err: None,
            target: CallTarget::Builtin(builtin.into()),
            args: vec![idl, v],
        })));
        let dst = self.local(LirType::Null);
        self.emit(Instr::Const {
            span,
            dst,
            lit: Lit::Null,
        });
        Ok((dst, Simple::Other))
    }
}
