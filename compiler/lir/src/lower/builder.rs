use super::*;

impl<'x> Lower<'x> {
    pub(super) fn derr(code: Code, msg: impl Into<String>, span: Span) -> Diagnostic {
        Diagnostic::new(code, msg).with_span(span)
    }
}

fn implicit_return_ok(ret: &LirType) -> bool {
    matches!(ret, LirType::Void | LirType::Any | LirType::Null)
}

fn term_targets(t: &Terminator) -> Vec<BlockId> {
    match t {
        Terminator::Ret(_) | Terminator::Unreachable { .. } => Vec::new(),
        Terminator::Br(bb) => vec![*bb],
        Terminator::BrIf {
            then_bb, else_bb, ..
        } => vec![*then_bb, *else_bb],
        Terminator::BrErr {
            catch_bb, next_bb, ..
        } => vec![*catch_bb, *next_bb],
        Terminator::Switch { cases, default, .. } => {
            let mut out: Vec<BlockId> = cases.iter().map(|(_, bb)| *bb).collect();
            out.push(*default);
            out
        }
        Terminator::Throw { catch, .. } => catch.map(|(bb, _, _)| vec![bb]).unwrap_or_default(),
        Terminator::Rethrow { catch_bb, .. } => vec![*catch_bb],
    }
}

impl<'a, 'ast> Builder<'a, 'ast> {
    pub(super) fn new(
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
        id: usize,
        prefix: String,
    ) -> Builder<'a, 'ast> {
        let func = module.functions[id].clone();
        let has_self = func.method_self;
        let enclosing = func.name.rsplit_once('.').and_then(|(head, _)| {
            if has_self {
                Some(head.to_string())
            } else {
                None
            }
        });
        Builder {
            module,
            defaults,
            param_info,
            param_tys,
            field_opt,
            field_targs,
            ret_tys,
            nub_fields,
            nub: BTreeSet::new(),
            precise: BTreeMap::new(),
            precise_err: BTreeMap::new(),
            payload_chain: BTreeMap::new(),
            local_targs: BTreeMap::new(),
            expected_specialization: None,
            var_targs: BTreeMap::new(),
            targ_log: Vec::new(),
            scope_marks: Vec::new(),
            generic_fns,
            extensions,
            ext_self,
            mod_consts,
            runtime_alias,
            explicit_std_collections,
            macro_fns,
            variant_all,
            static_alloc,
            static_backing: BTreeMap::new(),
            tls_backing: BTreeMap::new(),
            func,
            blocks: vec![Vec::new()],
            terms: vec![None],
            current: 0,
            terminated: false,
            scopes: vec![BTreeMap::new()],
            self_local: if has_self { Some(0) } else { None },
            this_alias: None,
            throws_fn: false,
            is_init: false,
            implicit_super: None,
            loop_stack: Vec::new(),
            catch_stack: Vec::new(),
            arena_stack: Vec::new(),
            arena_done: Vec::new(),
            arena_seq_next: 0,
            fallthrough: None,
            defer_count: 0,
            unsafe_depth: 0,
            enclosing,
            fn_tparams: Vec::new(),
            moved: BTreeSet::new(),
            fresh_arrays: BTreeSet::new(),
            empty_arrays: BTreeSet::new(),
            array_elem_hint: None,
            tuples: BTreeMap::new(),
            records: BTreeMap::new(),
            ranges: BTreeMap::new(),
            closure_seq: 0,
            closure_prefix: prefix,
            closure_hints: Vec::new(),
            closure_erase_ret: Vec::new(),
            closure_ret: BTreeMap::new(),
            closure_captures: BTreeSet::new(),
            child_sink: None,
            collect_sink: None,
            closure_throws: BTreeMap::new(),
            collect_loop_floor: None,
            synth_seq: 0,
            asm_labels: BTreeSet::new(),
            asm_label_refs: Vec::new(),
            pending: Vec::new(),
            patches: Vec::new(),
            diags: Vec::new(),
            failed: false,
        }
    }

    pub(super) fn finish(
        mut self,
    ) -> (
        Function,
        Vec<(BlockId, usize, String)>,
        Vec<PendingClosure<'ast>>,
        Vec<Diagnostic>,
    ) {
        let mut reachable = vec![false; self.blocks.len()];
        if !reachable.is_empty() {
            reachable[0] = true;
            let mut worklist: Vec<usize> = vec![0];
            while let Some(idx) = worklist.pop() {
                if let Some(Some(t)) = self.terms.get(idx) {
                    for bb in term_targets(t) {
                        if let Some(slot) = reachable.get_mut(bb) {
                            if !*slot {
                                *slot = true;
                                worklist.push(bb);
                            }
                        }
                    }
                }
            }
        }
        let naked_ret = |func: &Function, span: Option<Span>| -> Terminator {
            if func.naked {
                Terminator::Unreachable {
                    span: span.unwrap_or(crate::instr::UNKNOWN_SPAN),
                }
            } else {
                Terminator::Ret(vec![])
            }
        };
        if !self.terminated {
            let bb = self.current;
            let span = self.block_span(bb).or_else(|| self.last_real_span());
            if reachable.get(bb).copied().unwrap_or(true) {
                if implicit_return_ok(&self.func.ret) || self.func.naked {
                    let t = naked_ret(&self.func, span);
                    self.set_term(t);
                } else if span.is_some() {
                    let name = self.func.name.clone();
                    self.ice_note(
                        format!("function `{name}` can reach the end without returning a value"),
                        span,
                    );
                    let t = naked_ret(&self.func, span);
                    self.set_term(t);
                } else {
                    let t = naked_ret(&self.func, span);
                    self.set_term(t);
                }
            } else {
                let t = naked_ret(&self.func, span);
                self.set_term(t);
            }
        }
        let mut idx = 0;
        while idx < self.terms.len() {
            if self.terms[idx].is_none() {
                let span = self.block_span(idx).or_else(|| self.last_real_span());
                if idx == 0 || reachable.get(idx).copied().unwrap_or(true) {
                    let name = self.func.name.clone();
                    self.ice_note(format!("unterminated block {idx} in `{name}`"), span);
                }
                self.terms[idx] = Some(naked_ret(&self.func, span));
            }
            idx += 1;
        }
        if self.func.naked {
            for idx in 0..self.terms.len() {
                let convert = matches!(&self.terms[idx], Some(Terminator::Ret(_)));
                if convert {
                    let span = self
                        .block_span(idx)
                        .or_else(|| self.last_real_span())
                        .unwrap_or(crate::instr::UNKNOWN_SPAN);
                    self.terms[idx] = Some(Terminator::Unreachable { span });
                }
            }
        }
        let mut blocks = Vec::with_capacity(self.blocks.len());
        let mut missing = Vec::new();
        let old_blocks = std::mem::take(&mut self.blocks);
        let old_terms = std::mem::take(&mut self.terms);
        for (idx, (instrs, term)) in old_blocks
            .into_iter()
            .zip(old_terms.into_iter())
            .enumerate()
        {
            match term {
                Some(t) => blocks.push(crate::instr::Block { instrs, term: t }),
                None => {
                    missing.push(idx);
                    blocks.push(crate::instr::Block {
                        instrs,
                        term: Terminator::Ret(vec![]),
                    });
                }
            }
        }
        for idx in missing {
            let name = self.func.name.clone();
            self.ice_note(format!("block {idx} in `{name}` left unterminated"), None);
        }
        if self.func.naked {
            let mut reported: BTreeSet<&str> = BTreeSet::new();
            for (name, span) in &self.asm_label_refs {
                if !self.asm_labels.contains(name) && reported.insert(name.as_str()) {
                    let d = self.err(
                        Code::E108,
                        format!("unknown label `{name}` in `#[RootASM]` function"),
                        *span,
                    );
                    self.diags.push(d);
                    self.failed = true;
                }
            }
        }
        self.func.blocks = blocks;
        (self.func, self.patches, self.pending, self.diags)
    }

    pub(super) fn fail<T>(&mut self, d: Diagnostic) -> Result<T, Diagnostic> {
        self.diags.push(d.clone());
        self.failed = true;
        Err(d)
    }

    pub(super) fn err(&self, code: Code, msg: impl Into<String>, span: Span) -> Diagnostic {
        Diagnostic::new(code, msg).with_span(span)
    }

    pub(super) fn is_entry_fn(&self) -> bool {
        self.func.name.rsplit('.').next() == Some("Main")
    }

    pub(super) fn allows_uncaught_throw(&self) -> bool {
        let short = self.func.name.rsplit('.').next().unwrap_or(&self.func.name);
        self.throws_fn
            || self.is_entry_fn()
            || short.starts_with("__rnx_async_")
    }

    pub(super) fn ice_note(&mut self, msg: impl Into<String>, span: Option<Span>) {
        let mut d = Diagnostic::new(
            Code::E108,
            format!("internal compiler error: {}", msg.into()),
        );
        if let Some(span) = span {
            d = d.with_span(span);
        }
        self.diags.push(d);
        self.failed = true;
    }

    pub(super) fn ice<T>(
        &mut self,
        msg: impl Into<String>,
        span: Option<Span>,
    ) -> Result<T, Diagnostic> {
        let mut d = Diagnostic::new(
            Code::E108,
            format!("internal compiler error: {}", msg.into()),
        );
        if let Some(span) = span {
            d = d.with_span(span);
        }
        self.diags.push(d.clone());
        self.failed = true;
        Err(d)
    }

    pub(super) fn unknown_name(&self, n: &str, span: Span) -> Diagnostic {
        let mut d = Diagnostic::new(Code::E108, format!("unknown `{n}`")).with_span(span);
        if let Some(hint) = removed_option_hint(n) {
            d = d.with_hint(hint);
        }
        d
    }

    pub(super) fn unknown_variant(&self, vname: &str, span: Span) -> Diagnostic {
        let mut d =
            Diagnostic::new(Code::E108, format!("unknown variant `{vname}`")).with_span(span);
        if let Some(hint) = removed_option_hint(vname) {
            d = d.with_hint(hint);
        }
        d
    }

    pub(super) fn new_block(&mut self) -> BlockId {
        self.blocks.push(Vec::new());
        self.terms.push(None);
        self.blocks.len() - 1
    }

    pub(super) fn set_current(&mut self, bb: BlockId) {
        self.current = bb;
        self.terminated = self.terms[bb].is_some();
    }

    pub(super) fn set_term(&mut self, t: Terminator) {
        self.terms[self.current] = Some(t);
        self.terminated = true;
    }

    pub(super) fn block_span(&self, bb: BlockId) -> Option<Span> {
        let instrs = self.blocks.get(bb)?;
        for ins in instrs.iter().rev() {
            let s = ins.span();
            if s != crate::instr::UNKNOWN_SPAN {
                return Some(s);
            }
        }
        None
    }

    pub(super) fn last_real_span(&self) -> Option<Span> {
        let mut bb = self.blocks.len();
        while bb > 0 {
            bb -= 1;
            if let Some(s) = self.block_span(bb) {
                return Some(s);
            }
        }
        None
    }

    pub(super) fn emit(&mut self, i: Instr) {
        self.blocks[self.current].push(i);
    }

    pub(super) fn emit_copy(&mut self, dst: Local, src: Local, span: Span) {
        match self.closure_ret.get(&src).cloned() {
            Some(r) => {
                self.closure_ret.insert(dst, r);
            }
            None => {
                self.closure_ret.remove(&dst);
            }
        }
        match self.local_targs.get(&src).cloned() {
            Some(t) => {
                self.local_targs.insert(dst, t);
            }
            None => {
                self.local_targs.remove(&dst);
            }
        }
        if let Some(elems) = self.tuples.get(&src).cloned() {
            self.tuples.insert(dst, elems);
            return;
        }
        if let Some(fields) = self.records.get(&src).cloned() {
            self.records.insert(dst, fields);
            return;
        }
        if let Some(parts) = self.ranges.get(&src).cloned() {
            self.ranges.insert(dst, parts);
            return;
        }
        if dst != src {
            let have = self.func.locals.get(src as usize).cloned();
            let want = self.func.locals.get(dst as usize).cloned();
            if let (Some(LirType::Array(have)), Some(LirType::Array(want))) = (have, want) {
                if matches!(*have, LirType::Any) && !matches!(*want, LirType::Any) {
                    if self.empty_arrays.contains(&src) {
                        self.func.locals[src as usize] = LirType::Array(want);
                    } else if Self::array_boxed_elem(&want) {
                        let out = self.erase_any_array(src, &want, span);
                        self.emit(Instr::Copy {
                            span,
                            dst,
                            src: out,
                        });
                        return;
                    }
                } else if !matches!(*have, LirType::Any)
                    && matches!(*want, LirType::Any)
                    && Self::array_boxed_elem(&have)
                {
                    if self.empty_arrays.contains(&src) {
                        self.func.locals[src as usize] = LirType::Array(want);
                    } else {
                        let out = self.box_any_array(src, &have, span);
                        self.emit(Instr::Copy {
                            span,
                            dst,
                            src: out,
                        });
                        return;
                    }
                }
            }
        }
        if dst != src {
            if let Some(pt) = self.precise.get(&src).cloned() {
                self.precise.insert(dst, pt);
            }
            if let Some(pt) = self.precise_err.get(&src).cloned() {
                self.precise_err.insert(dst, pt);
            }
            if let Some(chain) = self.payload_chain.get(&src).cloned() {
                self.payload_chain.insert(dst, chain);
            }
            let dto = matches!(
                self.func.locals.get(dst as usize),
                Some(LirType::Obj(_))
                    | Some(LirType::Str)
                    | Some(LirType::Array(_))
                    | Some(LirType::Error)
            );
            let sto = matches!(
                self.func.locals.get(src as usize),
                Some(LirType::Obj(_))
                    | Some(LirType::Str)
                    | Some(LirType::Array(_))
                    | Some(LirType::Error)
            );
            if dto && sto {
                self.moved.insert(src);
            }
        }
        let keep_source =
            self.func.locals.get(src as usize) == Some(&LirType::Any) && self.source_is_bound(src);
        if self.emit_any_crossing(dst, src, span, keep_source) {
            return;
        }
        self.emit(Instr::Copy { span, dst, src });
    }

    pub(super) fn emit_cast(&mut self, dst: Local, src: Local, span: Span) {
        if dst != src {
            let dto = matches!(
                self.func.locals.get(dst as usize),
                Some(LirType::Obj(_))
                    | Some(LirType::Str)
                    | Some(LirType::Array(_))
                    | Some(LirType::Enum(_))
            );
            // A named source keeps its reference for the destination to hold;
            // an unnamed temporary transfers its reference instead.
            let narrows_any = self.func.locals.get(src as usize) == Some(&LirType::Any)
                && matches!(
                    self.func.locals.get(dst as usize),
                    Some(LirType::Obj(_))
                        | Some(LirType::Array(_))
                        | Some(LirType::Enum(_))
                        | Some(LirType::Closure)
                );
            let keep_source = narrows_any && self.source_is_bound(src);
            if dto && !keep_source {
                self.moved.insert(src);
            }
        }
        let src_is_error = self.func.locals.get(src as usize) == Some(&LirType::Error);
        let dst_is_obj = matches!(
            self.func.locals.get(dst as usize),
            Some(LirType::Obj(_)) | Some(LirType::Array(_)) | Some(LirType::Enum(_))
        );
        if src_is_error && dst_is_obj {
            self.emit(Instr::Call(Box::new(CallData {
                span,
                dsts: vec![dst],
                err: None,
                target: CallTarget::Builtin("__rnx_error_unbox".into()),
                args: vec![src],
            })));
            return;
        }
        let keep_source =
            self.func.locals.get(src as usize) == Some(&LirType::Any) && self.source_is_bound(src);
        if self.emit_any_crossing(dst, src, span, keep_source) {
            return;
        }
        self.emit(Instr::Cast { span, dst, src });
    }

    pub(super) fn local(&mut self, ty: LirType) -> Local {
        let id = self.func.locals.len() as Local;
        self.func.locals.push(ty);
        id
    }

    pub(super) fn def(&mut self, name: String, local: Local, simple: Simple, ty: LirType) {
        match self.scopes.last_mut() {
            Some(scope) => {
                scope.insert(name, (local, simple, ty));
            }
            None => self.ice_note("block scope stack underflow", None),
        }
    }
}
