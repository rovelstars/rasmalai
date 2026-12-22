use super::*;
use rayon::prelude::*;

pub fn lower_parallel(m: &A::Module, jobs: usize) -> Result<Module, Diagnostic> {
    if jobs <= 1 {
        return lower(m);
    }
    let mut l = Lower {
        out: Module::default(),
        defaults: BTreeMap::new(),
        param_info: BTreeMap::new(),
        param_tys: BTreeMap::new(),
        field_opt: BTreeMap::new(),
        field_targs: BTreeMap::new(),
        ret_tys: BTreeMap::new(),
        nub_fields: BTreeSet::new(),
        generic_fns: BTreeMap::new(),
        extensions: BTreeMap::new(),
        ext_self: BTreeMap::new(),
        mod_consts: BTreeMap::new(),
        runtime_alias: BTreeMap::new(),
        explicit_std_collections: m.explicit_std_collections,
        macro_fns: m
            .decls
            .iter()
            .filter_map(|d| match &d.node {
                A::Decl::Fn(f) if f.is_macro => Some(f.name.to_string()),
                _ => None,
            })
            .collect(),
        diags: Vec::new(),
        variant_all: BTreeMap::new(),
        static_alloc: std::sync::Mutex::new(StaticAlloc::default()),
    };
    let expanded = l.expand_traits(m);
    let expanded = l.expand_inheritance(&expanded);
    l.classes(&expanded)?;
    l.link_parents(&expanded)?;
    l.signatures(&expanded)?;
    l.collect_foreign(&expanded)?;
    l.collect_consts(&expanded)?;
    l.collect_namespaces();
    l.link_members(&expanded)?;
    l.build_variant_index();
    l.bodies_parallel(&expanded, jobs)?;
    l.out.statics = l
        .static_alloc
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .finish();
    l.synthesize_dtors();
    l.resolve_arena_dtors();
    l.synthesize_global_allocator(&expanded);
    l.synthesize_panic_handler(&expanded);
    if let Some(d) = l.diags.into_iter().next() {
        return Err(d);
    }
    Ok(l.out)
}

struct Shared<'a, 'ast> {
    module: &'a Module,
    defaults: &'a BTreeMap<String, Vec<(String, &'ast A::Spanned<A::Expr>)>>,
    param_info: &'a BTreeMap<String, Vec<(String, Option<&'ast A::Spanned<A::Expr>>)>>,
    param_tys: &'a BTreeMap<String, Vec<(String, A::Type)>>,
    field_opt: &'a BTreeMap<String, LirType>,
    field_targs: &'a BTreeMap<String, Vec<LirType>>,
    ret_tys: &'a BTreeMap<String, A::Type>,
    nub_fields: &'a BTreeSet<String>,
    generic_fns: &'a BTreeMap<String, GenericSig>,
    extensions: &'a BTreeMap<(String, String), usize>,
    ext_self: &'a BTreeMap<String, A::Type>,
    mod_consts: &'a BTreeMap<String, (Lit, LirType, Simple)>,
    runtime_alias: &'a BTreeMap<String, String>,
    explicit_std_collections: bool,
    macro_fns: &'a BTreeSet<String>,
    variant_all: &'a BTreeMap<String, Vec<(usize, usize)>>,
    static_alloc: &'a std::sync::Mutex<StaticAlloc>,
}

struct BodyOut<'ast> {
    id: usize,
    func: Function,
    patches: Vec<(BlockId, usize, String)>,
    pending: Vec<PendingClosure<'ast>>,
    diags: Vec<Diagnostic>,
    result: Result<(), Diagnostic>,
}

fn lower_one<'ast>(s: &Shared<'_, 'ast>, supers: &BTreeMap<usize, usize>, id: usize, src: BodySrc<'ast>) -> BodyOut<'ast> {
    let prefix = s
        .module
        .functions
        .get(id)
        .map(|f| format!("{}::", f.name))
        .unwrap_or_default();
    let mut b = Builder::new(
        s.module,
        s.defaults,
        s.param_info,
        s.param_tys,
        s.field_opt,
        s.field_targs,
        s.ret_tys,
        s.nub_fields,
        s.generic_fns,
        s.extensions,
        s.ext_self,
        s.mod_consts,
        s.runtime_alias,
        s.explicit_std_collections,
        s.macro_fns,
        s.variant_all,
        s.static_alloc,
        id,
        prefix,
    );
    b.implicit_super = supers.get(&id).copied();
    let is_closure = matches!(src, BodySrc::Closure(_));
    if let BodySrc::Fn(f) = &src {
        b.fn_tparams = f.type_params.iter().map(|t| t.to_string()).collect();
        if let Some(fname) = s.module.functions.get(id).map(|f| f.name.clone()) {
            if let Some(target) = s.ext_self.get(&*fname) {
                for a in &target.args {
                    if a.fn_sig.is_none()
                        && a.args.is_empty()
                        && a.tuple.is_empty()
                        && a.path.len() == 1
                        && !b.fn_tparams.iter().any(|p| p.as_str() == &*a.path[0])
                    {
                        b.fn_tparams.push(a.path[0].to_string());
                    }
                }
            }
        }
    }
    let r = match src {
        BodySrc::Fn(f) => b.lower_fn_body(&f),
        BodySrc::Init(params, body) => b.lower_init_body(params, body),
        BodySrc::Bare(params, body) => b.lower_bare_body(params, body),
        BodySrc::Closure(p) => {
            b.closure_prefix = p.prefix.clone();
            b.enclosing = p.enclosing.clone();
            b.lower_closure_body(p)
        }
    };
    let (mut func, patches, pending, diags) = b.finish();
    if is_closure {
        func.is_closure = true;
    }
    BodyOut {
        id,
        func,
        patches,
        pending,
        diags,
        result: r,
    }
}

impl<'x> Lower<'x> {
    fn ingest(
        &mut self,
        queue: &mut Vec<(usize, BodySrc<'x>)>,
        mut out: BodyOut<'x>,
    ) -> Result<(), Diagnostic> {
        self.out.functions[out.id] = out.func;
        self.diags.append(&mut out.diags);
        out.result?;
        for p in out.pending {
            let cid = self.out.functions.len();
            self.out.functions.push(closure_function(&self.out, &p));
            self.out.fn_index.insert(p.name.clone().into(), cid);
            queue.push((cid, BodySrc::Closure(p)));
        }
        for (bb, ix, name) in out.patches {
            let cid = *self
                .out
                .fn_index
                .get(name.as_str())
                .ok_or_else(|| Diagnostic::new(Code::E108, "closure target lost"))?;
            match &mut self.out.functions[out.id].blocks[bb].instrs[ix] {
                Instr::ClosureNew { func, .. } => *func = cid,
                _ => {
                    return Err(Diagnostic::new(Code::E108, "closure patch lost"));
                }
            }
        }
        Ok(())
    }

    fn bodies_parallel(&mut self, m: &'x A::Module, jobs: usize) -> Result<(), Diagnostic> {
        let mut queue: Vec<(usize, BodySrc<'x>)> = Vec::new();
        let mut implicit_super: BTreeMap<usize, usize> = BTreeMap::new();
        self.propagate_init_throws(m);
        self.collect_statics(m);
        for decl in m.decls.iter() {
            match &decl.node {
                A::Decl::Fn(f) => {
                    let id = self.out.fn_index[&*f.name];
                    queue.push((id, BodySrc::Fn(f)));
                }
                A::Decl::Class { name, members, .. } | A::Decl::Struct { name, members, .. } => {
                    for mem in members {
                        match &mem.node {
                            A::ClassMember::Method(f) => {
                                let q = format!("{}.{}", name, f.name);
                                queue.push((self.out.fn_index[q.as_str()], BodySrc::Fn(f)));
                            }
                            A::ClassMember::Init { params, body } => {
                                let q = format!("{name}.init");
                                let id = self.out.fn_index[q.as_str()];
                                self.plan_super(m, name, body, mem.span, id, &mut implicit_super);
                                queue.push((id, BodySrc::Init(params.as_slice(), body)));
                            }
                            A::ClassMember::Deinit(body) => {
                                let q = format!("{name}.deinit");
                                queue.push((self.out.fn_index[q.as_str()], BodySrc::Bare(&[], body)));
                            }
                            A::ClassMember::OnReload { params, body } => {
                                let q = format!("{name}.onReload");
                                queue.push((
                                    self.out.fn_index[q.as_str()],
                                    BodySrc::Bare(params.as_slice(), body),
                                ));
                            }
                            _ => {}
                        }
                    }
                }
                A::Decl::Extension {
                    target, members, ..
                } => {
                    let tname = self
                        .ext_target_name(target, crate::instr::UNKNOWN_SPAN)
                        .unwrap_or_default();
                    for mem in members {
                        if let A::ClassMember::Method(f) = &mem.node {
                            let q = format!("__ext_{tname}__{}", f.name);
                            if let Some(id) = self.out.fn_index.get(q.as_str()).copied() {
                                queue.push((id, BodySrc::Fn(f)));
                            }
                        }
                    }
                }
                _ => {}
            }
        }
        while !queue.is_empty() {
            let level: Vec<(usize, BodySrc<'x>)> = std::mem::take(&mut queue);
            let outputs: Vec<BodyOut<'x>> = crate::parallel::with_pool(jobs, || {
                let s = Shared {
                    module: &self.out,
                    defaults: &self.defaults,
                    param_info: &self.param_info,
                    param_tys: &self.param_tys,
                    field_opt: &self.field_opt,
                    field_targs: &self.field_targs,
                    ret_tys: &self.ret_tys,
                    nub_fields: &self.nub_fields,
                    generic_fns: &self.generic_fns,
                    extensions: &self.extensions,
                    ext_self: &self.ext_self,
                    mod_consts: &self.mod_consts,
                    runtime_alias: &self.runtime_alias,
                    explicit_std_collections: self.explicit_std_collections,
                    macro_fns: &self.macro_fns,
                    variant_all: &self.variant_all,
                    static_alloc: &self.static_alloc,
                };
                level
                    .into_par_iter()
                    .map(|(id, src)| lower_one(&s, &implicit_super, id, src))
                    .collect()
            });
            for out in outputs {
                self.ingest(&mut queue, out)?;
            }
        }
        mark_direct_closure_targets(&mut self.out);
        Ok(())
    }
}
