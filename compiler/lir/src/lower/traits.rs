use super::*;
use std::borrow::Cow;

impl<'x> Lower<'x> {
    pub(super) fn trait_iface_desc(
        &mut self,
        name: &str,
        members: &[A::Spanned<A::ClassMember>],
        span: Span,
    ) -> Result<(), Diagnostic> {
        if self.out.interface_index.contains_key(name) {
            return Err(Lower::derr(
                Code::E108,
                format!("duplicate interface `{name}`"),
                span,
            ));
        }
        let mut desc = InterfaceDesc {
            name: Arc::from(name),
            type_params: Vec::new(),
            methods: Vec::new(),
            method_index: BTreeMap::new(),
        };
        for mem in members {
            let A::ClassMember::Method(f) = &mem.node else {
                continue;
            };
            if f.is_static {
                continue;
            }
            let norm = |t: &A::Type| {
                let r = resolve_ty(&self.out, t);
                match &r {
                    LirType::Obj(n) => {
                        let short = n.rsplit('.').next().unwrap_or(n);
                        let known = self.out.class_index.contains_key(&**n)
                            || self.out.enum_index.contains_key(&**n)
                            || self.out.interface_index.contains_key(&**n)
                            || self
                                .out
                                .classes
                                .iter()
                                .any(|c| short_name(&c.name) == short)
                            || self.out.enums.iter().any(|e| short_name(&e.name) == short);
                        if known { r } else { LirType::Any }
                    }
                    _ => r,
                }
            };
            let params = f
                .params
                .iter()
                .map(|p| p.ty.as_ref().map(|t| norm(t)).unwrap_or(LirType::Any))
                .collect::<Vec<_>>();
            let ret = f.ret.as_ref().map(|t| norm(t)).unwrap_or(LirType::Any);
            desc.method_index.insert(f.name.clone(), desc.methods.len());
            desc.methods.push(IfaceMethod {
                name: f.name.clone(),
                params: Arc::from(params),
                ret,
                throws: f.throws,
            });
        }
        self.out
            .interface_index
            .insert(Arc::from(name), self.out.interfaces.len());
        self.out.interfaces.push(desc);
        Ok(())
    }

    pub(super) fn expand_traits<'a>(&mut self, m: &'a A::Module) -> Cow<'a, A::Module> {
        let mut traits: BTreeMap<String, (String, &'a [A::Spanned<A::ClassMember>])> =
            BTreeMap::new();
        for decl in m.decls.iter() {
            if let A::Decl::Trait { name, members, .. } = &decl.node {
                let short = short_name(name).to_string();
                if let Some((prev, _)) = traits.get(&short) {
                    if *prev != **name {
                        self.diags.push(Lower::derr(
                            Code::E108,
                            format!("ambiguous trait `{short}`"),
                            decl.span,
                        ));
                        continue;
                    }
                }
                traits
                    .entry(short)
                    .or_insert_with(|| (name.to_string(), members.as_slice()));
            }
        }
        if traits.is_empty() {
            return Cow::Borrowed(m);
        }
        let iface_names: BTreeSet<String> = m
            .decls
            .iter()
            .filter_map(|d| match &d.node {
                A::Decl::Interface { name, .. } => Some(short_name(name).to_string()),
                _ => None,
            })
            .collect();
        let mut out = m.clone();
        for decl in std::sync::Arc::make_mut(&mut out.decls).iter_mut() {
            if !matches!(&decl.node, A::Decl::Class { .. }) {
                continue;
            }
            let decl = std::sync::Arc::make_mut(decl);
            let A::Decl::Class {
                name: cname,
                with,
                members,
                ..
            } = &mut decl.node
            else {
                continue;
            };
            let span = decl.span;
            let cname = cname.clone();
            for t in with.iter() {
                let tshort = t
                    .path
                    .last()
                    .map(|s| short_name(s).to_string())
                    .unwrap_or_default();
                if iface_names.contains(&tshort) {
                    continue;
                }
                let Some((_, tmembers)) = traits.get(&tshort) else {
                    continue;
                };
                for tm in *tmembers {
                    match &tm.node {
                        A::ClassMember::Field(f) => {
                            let clash = members.iter().any(|x| match &x.node {
                                A::ClassMember::Field(of) => of.name == f.name,
                                _ => false,
                            });
                            if clash {
                                self.diags.push(Lower::derr(
                                    Code::E108,
                                    format!("`{cname}` redefines trait field `{}`", f.name),
                                    span,
                                ));
                                continue;
                            }
                            members.push(tm.clone());
                        }
                        A::ClassMember::Method(f) => {
                            let present = members.iter().any(|x| match &x.node {
                                A::ClassMember::Method(of) => of.name == f.name,
                                _ => false,
                            });
                            if !present {
                                members.push(tm.clone());
                            }
                        }
                        A::ClassMember::Init { .. } => {
                            let present = members
                                .iter()
                                .any(|x| matches!(&x.node, A::ClassMember::Init { .. }));
                            if !present {
                                members.push(tm.clone());
                            }
                        }
                        A::ClassMember::Deinit(_) => {
                            let present = members
                                .iter()
                                .any(|x| matches!(&x.node, A::ClassMember::Deinit(_)));
                            if !present {
                                members.push(tm.clone());
                            }
                        }
                        A::ClassMember::OnReload { .. } => {
                            members.push(tm.clone());
                        }
                    }
                }
            }
        }
        Cow::Owned(out)
    }

    pub(super) fn expand_inheritance<'a>(&mut self, m: &'a A::Module) -> Cow<'a, A::Module> {
        let mut extends_of: BTreeMap<String, String> = BTreeMap::new();
        let mut owner: BTreeMap<String, String> = BTreeMap::new();
        let mut ambiguous: BTreeSet<String> = BTreeSet::new();
        for decl in m.decls.iter() {
            if let A::Decl::Class {
                name, extends, ..
            } = &decl.node
            {
                let short = short_name(name).to_string();
                match owner.get(&short) {
                    Some(prev) if *prev != **name => {
                        ambiguous.insert(short.clone());
                    }
                    _ => {
                        owner.insert(short.clone(), name.to_string());
                    }
                }
                if let Some(t) = extends {
                    let base = t
                        .path
                        .last()
                        .map(|s| short_name(s).to_string())
                        .unwrap_or_default();
                    extends_of.insert(short, base);
                }
            }
        }
        if extends_of.is_empty() {
            return Cow::Borrowed(m);
        }
        let mut members_of: BTreeMap<String, Vec<A::Spanned<A::ClassMember>>> = BTreeMap::new();
        for decl in m.decls.iter() {
            if let A::Decl::Class {
                name, members, ..
            } = &decl.node
            {
                members_of.insert(short_name(name).to_string(), members.clone());
            }
        }
        let mut order: Vec<String> = Vec::new();
        let mut done: BTreeSet<String> = BTreeSet::new();
        let mut active: BTreeSet<String> = BTreeSet::new();
        for name in members_of.keys().cloned().collect::<Vec<_>>() {
            self.inherit_order(&name, &extends_of, &mut order, &mut done, &mut active);
        }
        let mut grown = members_of;
        for name in &order {
            if ambiguous.contains(name) {
                continue;
            }
            let Some(base) = extends_of.get(name).cloned() else {
                continue;
            };
            if ambiguous.contains(&base) {
                continue;
            }
            if name == &base {
                continue;
            }
            let Some(pmembers) = grown.remove(&base) else {
                continue;
            };
            let entry = grown.get_mut(name).expect("class members");
            for pm in &pmembers {
                let A::ClassMember::Method(f) = &pm.node else {
                    continue;
                };
                if f.access == A::Access::Private {
                    continue;
                }
                let present = entry.iter().any(|x| match &x.node {
                    A::ClassMember::Method(of) => of.name == f.name,
                    _ => false,
                });
                if !present {
                    entry.push(pm.clone());
                }
            }
            grown.insert(base, pmembers);
        }
        let mut out = m.clone();
        let mut last_pos: BTreeMap<String, usize> = BTreeMap::new();
        for (i, decl) in out.decls.iter().enumerate() {
            if let A::Decl::Class { name, .. } = &decl.node {
                last_pos.insert(short_name(name).to_string(), i);
            }
        }
        for (i, decl) in std::sync::Arc::make_mut(&mut out.decls).iter_mut().enumerate() {
            let Some(short) = (match &decl.node {
                A::Decl::Class { name, .. } => Some(short_name(name)),
                _ => None,
            }) else {
                continue;
            };
            if ambiguous.contains(short) {
                continue;
            }
            let expanded = if last_pos.get(short).copied() == Some(i) {
                grown.remove(short)
            } else {
                grown.get(short).cloned()
            };
            if let Some(expanded) = expanded
                && let A::Decl::Class { members, .. } = &mut std::sync::Arc::make_mut(decl).node
            {
                *members = expanded;
            }
        }
        Cow::Owned(out)
    }

    pub(super) fn inherit_order(
        &mut self,
        name: &str,
        extends_of: &BTreeMap<String, String>,
        order: &mut Vec<String>,
        done: &mut BTreeSet<String>,
        active: &mut BTreeSet<String>,
    ) {
        if done.contains(name) || !active.insert(name.to_string()) {
            return;
        }
        if let Some(base) = extends_of.get(name) {
            self.inherit_order(base, extends_of, order, done, active);
        }
        active.remove(name);
        done.insert(name.to_string());
        order.push(name.to_string());
    }

    pub(super) fn propagate_init_throws(&mut self, m: &A::Module) {
        loop {
            let mut changed = false;
            for decl in m.decls.iter() {
                let A::Decl::Class { name, members, .. } = &decl.node else {
                    continue;
                };
                let Some(ci) = self.out.class_index.get(&**name).copied() else {
                    continue;
                };
                let Some(pi) = self.out.classes[ci].parent else {
                    continue;
                };
                let pname = self.out.classes[pi].name.clone();
                let Some(pid) = self.out.fn_index.get(format!("{pname}.init").as_str()).copied() else {
                    continue;
                };
                if !self.out.functions[pid].throws {
                    continue;
                }
                for mem in members {
                    let A::ClassMember::Init { body, .. } = &mem.node else {
                        continue;
                    };
                    let q = format!("{name}.init");
                    let Some(id) = self.out.fn_index.get(q.as_str()).copied() else {
                        continue;
                    };
                    if self.out.functions[id].throws {
                        continue;
                    }
                    let explicit = block_uses_super(body);
                    let pshort = short_name(&pname).to_string();
                    let mut aparams: Option<usize> = None;
                    for d in m.decls.iter() {
                        if let A::Decl::Class {
                            name: n,
                            members: ms,
                            ..
                        } = &d.node
                        {
                            if short_name(n) != pshort {
                                continue;
                            }
                            for mm in ms {
                                if let A::ClassMember::Init { params, .. } = &mm.node {
                                    aparams = Some(params.len());
                                }
                            }
                        }
                    }
                    let n = aparams.unwrap_or_else(|| {
                        self.out.functions[pid].sig_params.len().saturating_sub(1)
                    });
                    if explicit || n == 0 {
                        self.out.functions[id].throws = true;
                        changed = true;
                    }
                }
            }
            if !changed {
                break;
            }
        }
    }

    pub(super) fn plan_super(
        &mut self,
        m: &A::Module,
        name: &str,
        body: &A::Block,
        span: Span,
        id: usize,
        implicit_super: &mut BTreeMap<usize, usize>,
    ) {
        let Some(ci) = self.out.class_index.get(name).copied() else {
            return;
        };
        let Some(pi) = self.out.classes[ci].parent else {
            return;
        };
        if block_uses_super(body) {
            return;
        }
        let pname = self.out.classes[pi].name.clone();
        let Some(pid) = self.out.fn_index.get(format!("{pname}.init").as_str()).copied() else {
            return;
        };
        let pshort = short_name(&pname).to_string();
        let mut aparams: Option<usize> = None;
        for decl in m.decls.iter() {
            if let A::Decl::Class {
                name: n, members, ..
            } = &decl.node
            {
                if short_name(n) != pshort {
                    continue;
                }
                for mm in members {
                    if let A::ClassMember::Init { params, .. } = &mm.node {
                        aparams = Some(params.len());
                    }
                }
            }
        }
        let n =
            aparams.unwrap_or_else(|| self.out.functions[pid].sig_params.len().saturating_sub(1));
        if n == 0 {
            implicit_super.insert(id, pid);
        } else {
            self.diags.push(Lower::derr(
                Code::E108,
                format!(
                    "`{name}.init` must call `super(...)`: base `{pname}.init` requires arguments"
                ),
                span,
            ));
        }
    }
}
