use super::*;
use diagnostics::{Code, Diagnostic, Span};
use frontend::ast as A;
use std::collections::{BTreeMap, BTreeSet};
impl<'a, 'ast> Builder<'a, 'ast> {
    pub(super) fn lower_fn_body(&mut self, f: &'ast A::FnDecl) -> Result<(), Diagnostic> {
        if self.enclosing.is_some() {
            self.deny_tuple_sig()?;
        } else {
            for p in &*self.func.sig_params {
                Self::deny_nested_tuple(p, crate::instr::UNKNOWN_SPAN)?;
            }
            Self::deny_nested_tuple(&self.func.ret, crate::instr::UNKNOWN_SPAN)?;
        }
        self.throws_fn = f.throws;
        if f.is_unsafe {
            self.unsafe_depth = 1;
        }
        self.bind_params(&f.params)?;
        match &f.body {
            A::FnBody::Block(b) => {
                self.lower_block(b)?;
                Ok(())
            }
            A::FnBody::Expr(e) => {
                let (v, _) = self.lower_expr(&e.node, e.span)?;
                let rt = self.func.ret.clone();
                let rvt = self
                    .func
                    .locals
                    .get(v as usize)
                    .cloned()
                    .unwrap_or(LirType::Any);
                let fresh = matches!(e.node, A::Expr::Array(_) | A::Expr::Bytes(_));
                self.check_array_view(&rvt, &rt, fresh, e.span, "return value")?;
                let vals = self.lower_return_value(v, e.span)?;
                self.emit_run_defers(0);
                self.set_term(Terminator::Ret(vals));
                Ok(())
            }
        }
    }

    pub(super) fn lower_init_body(
        &mut self,
        params: &'ast [A::Param],
        body: &'ast A::Block,
    ) -> Result<(), Diagnostic> {
        self.is_init = true;
        self.throws_fn = self.func.throws;
        self.bind_params(params)?;
        if let Some(pid) = self.implicit_super {
            if let Some(slf) = self.self_local {
                self.emit_checked_call(pid, &[], &[slf], crate::instr::UNKNOWN_SPAN)?;
            }
        }
        self.lower_block(&body)?;
        if let Some(slf) = self.self_local {
            if !self.terminated {
                self.emit_run_defers(0);
                self.set_term(Terminator::Ret(vec![slf]));
            }
        }
        Ok(())
    }

    pub(super) fn lower_bare_body(
        &mut self,
        params: &'ast [A::Param],
        body: &'ast A::Block,
    ) -> Result<(), Diagnostic> {
        self.bind_params(params)?;
        self.lower_block(body)?;
        Ok(())
    }

    pub(super) fn bind_params(&mut self, params: &'ast [A::Param]) -> Result<(), Diagnostic> {
        let skip = if self.self_local.is_some() { 1 } else { 0 };
        let mut idx = skip as Local;
        for p in params.iter() {
            let ty =
                p.ty.as_ref()
                    .map(|t| self.resolve_here(t))
                    .unwrap_or(LirType::Any);
            let flat = crate::instr::flat_sig(&ty);
            if flat.len() == 1 {
                self.def(p.name.to_string(), idx, simple_of(&flat[0]), flat[0].clone());
                if let Some(targs) = p.ty.as_ref().and_then(|t| self.type_targs(t)) {
                    self.local_targs.insert(idx, targs);
                }
                if let Some(sig) = p.ty.as_ref().and_then(|t| t.fn_sig.as_ref()) {
                    if let Some(r) = sig.ret.as_ref().map(|r| self.resolve_here(r)) {
                        if Self::any_box_tag(&r).is_some() {
                            self.closure_ret.insert(idx, r);
                        }
                    }
                }
                if let Some(arg) = p.ty.as_ref().and_then(option_arg) {
                    let pt = self.resolve_here(arg);
                    self.precise.insert(idx, pt);
                }
                if let Some(arg) = p.ty.as_ref().and_then(result_err_arg) {
                    let pt = self.resolve_here(arg);
                    self.precise_err.insert(idx, pt);
                }
                if let Some(ty) = p.ty.as_ref() {
                    let chain = self.result_chain(ty);
                    if !chain.is_empty() {
                        self.payload_chain.insert(idx, chain);
                    }
                }
                if p.ty.as_ref().is_some_and(|t| nub_ty(t)) {
                    self.nub_mark(idx);
                }
                idx += 1;
            } else if ty == LirType::Range {
                let lo = idx;
                let hi = idx + 1;
                let incl = idx + 2;
                let step = idx + 3;
                idx += 4;
                let marker = self.local(ty.clone());
                self.ranges.insert(marker, (lo, hi, incl, step));
                self.def(p.name.to_string(), marker, Simple::Other, ty);
            } else {
                let mut elems = Vec::with_capacity(flat.len());
                for _ in &*flat {
                    elems.push(idx);
                    idx += 1;
                }
                let marker = self.local(ty.clone());
                self.tuples.insert(marker, elems);
                self.def(p.name.to_string(), marker, Simple::Other, ty);
            }
        }
        Ok(())
    }

    pub(super) fn emit_run_defers(&mut self, keep: usize) {
        if self.defer_count > keep {
            self.emit(Instr::RunDefers {
                span: crate::instr::UNKNOWN_SPAN,
                keep,
            });
        }
    }

    pub(super) fn emit_arena_exit(
        &mut self,
        handle: Local,
        obj: Local,
        classes: &std::collections::BTreeSet<usize>,
        span: Span,
    ) {
        let _ = obj;
        if classes.is_empty() {
            return;
        }
        let header = self.new_block();
        let body_bb = self.new_block();
        let done_bb = self.new_block();
        let join_bb = self.new_block();
        self.set_term(Terminator::Br(header));
        self.set_current(header);
        let ptr = self.local(LirType::I64);
        let zero = self.local(LirType::I64);
        let one = self.local(LirType::I64);
        let four = self.local(LirType::I64);
        let eight = self.local(LirType::I64);
        let maxv = self.local(LirType::I64);
        for (dst, v) in [(zero, 0i64), (one, 1), (four, 4), (eight, 8), (maxv, 4294967295)] {
            self.emit(Instr::Const {
                span,
                dst,
                lit: Lit::Int(v),
            });
        }
        self.emit(Instr::Call(Box::new(CallData {
            span,
            dsts: vec![ptr],
            err: None,
            target: CallTarget::Builtin("__rnx_arena_pop_tracked".into()),
            args: vec![handle],
        })));
        let notnull = self.local(LirType::Bool);
        self.emit(Instr::Cmp {
            span,
            op: CmpOp::NotEq,
            kind: NumKind::Int,
            dst: notnull,
            lhs: ptr,
            rhs: zero,
        });
        self.set_term(Terminator::BrIf {
            span,
            cond: notnull,
            then_bb: body_bb,
            else_bb: done_bb,
        });
        self.set_current(body_bb);
        let cw_ptr = self.local(LirType::I64);
        self.emit(Instr::Arith {
            span,
            op: ArithOp::Add,
            kind: NumKind::Int,
            dst: cw_ptr,
            lhs: ptr,
            rhs: eight,
        });
        let cw = self.local(LirType::I64);
        self.emit(Instr::PtrLoad {
            span,
            dst: cw,
            ptr: cw_ptr,
            volatile: false,
        });
        let idx = self.local(LirType::I64);
        self.emit(Instr::Arith {
            span,
            op: ArithOp::Sub,
            kind: NumKind::Int,
            dst: idx,
            lhs: cw,
            rhs: one,
        });
        let mut cases: Vec<(usize, BlockId)> = Vec::new();
        let mut pats: Vec<(SwitchPat, BlockId)> = Vec::new();
        for ci in classes.iter().copied() {
            let case_bb = self.new_block();
            cases.push((ci, case_bb));
            pats.push((SwitchPat::Int(ci as i64), case_bb));
        }
        self.set_term(Terminator::Switch {
            span,
            scrut: idx,
            cases: pats,
            default: join_bb,
        });
        for (ci, case_bb) in cases {
            self.set_current(case_bb);
            self.emit(Instr::Call(Box::new(CallData {
                span,
                dsts: vec![],
                err: None,
                target: CallTarget::Builtin(format!("__rnx_arena_dtor:{ci}").into()),
                args: vec![ptr],
            })));
            let gen_ptr = self.local(LirType::I64);
            self.emit(Instr::Arith {
                span,
                op: ArithOp::Add,
                kind: NumKind::Int,
                dst: gen_ptr,
                lhs: ptr,
                rhs: four,
            });
            self.emit(Instr::PtrStore {
                span,
                ptr: gen_ptr,
                val: maxv,
                volatile: false,
            });
            self.set_term(Terminator::Br(join_bb));
        }
        self.set_current(join_bb);
        self.set_term(Terminator::Br(header));
        self.set_current(done_bb);
        self.emit(Instr::Call(Box::new(CallData {
            span,
            dsts: vec![],
            err: None,
            target: CallTarget::Builtin("__rnx_arena_reset".into()),
            args: vec![handle],
        })));
    }

    pub(super) fn emit_arena_exits_down_to(&mut self, depth: usize, span: Span) {
        let pending: Vec<(Local, Local, std::collections::BTreeSet<usize>)> = self
            .arena_stack
            .iter()
            .skip(depth)
            .rev()
            .map(|c| (c.handle, c.obj, c.classes.clone()))
            .collect();
        for (handle, obj, classes) in pending {
            self.emit_arena_exit(handle, obj, &classes, span);
        }
    }

    pub(super) fn set_throw_term(
        &mut self,
        span: Span,
        src: Local,
        catch: Option<(BlockId, Local, usize)>,
    ) {
        if catch.is_none() {
            self.emit_arena_exits_down_to(0, span);
        }
        self.set_term(Terminator::Throw { span, src, catch });
    }

    fn arena_escape_check(&mut self, ctx: &ArenaCtx, span: Span) -> Result<(), Diagnostic> {
        let mut expanded: std::collections::BTreeSet<Local> = ctx.locals.clone();
        let mut changed = true;
        while changed {
            changed = false;
            for block in &self.blocks {
                crate::instr::walk_instrs(block, &mut |ins| {
                    if let Instr::Copy { dst, src, .. } | Instr::Cast { dst, src, .. } = ins {
                        if expanded.contains(src) && expanded.insert(*dst) {
                            changed = true;
                        }
                    }
                });
            }
        }
        let locals = &expanded;
        let bad = |s: Span| {
            self.err(
                Code::E108,
                "frame object escapes its arena block",
                s,
            )
            .with_hint("frame object escapes its arena block")
        };
        let mut found: Option<Span> = None;
        let mut scan = |ins: &Instr, found: &mut Option<Span>| {
            if found.is_some() {
                return;
            }
            let hit = match ins {
                Instr::SetField { value, .. } | Instr::SetFieldByName { value, .. } => {
                    locals.contains(value)
                }
                Instr::ArraySet { value, .. } | Instr::ArrayPush { value, .. } => {
                    locals.contains(value)
                }
                Instr::StaticStore { src, .. } | Instr::TlsStore { src, .. } => locals.contains(src),
                Instr::PtrStore { val, .. } => locals.contains(val),
                Instr::ClosureNew { captures, .. } => {
                    captures.iter().any(|c| locals.contains(c))
                }
                Instr::ThreadSpawn { closure, .. } => {
                    closure.is_some_and(|c| locals.contains(&c))
                }
                Instr::PoolSubmit { arg, closure, .. } => {
                    arg.is_some_and(|a| locals.contains(&a))
                        || closure.is_some_and(|c| locals.contains(&c))
                }
                Instr::PoolParallelFor { closure, .. } => {
                    closure.is_some_and(|c| locals.contains(&c))
                }
                Instr::EnumNew { payload, .. } => payload.iter().any(|p| locals.contains(p)),
                _ => false,
            };
            if hit {
                *found = Some(ins.span());
            }
        };
        for block in &self.blocks.clone() {
            crate::instr::walk_instrs(block, &mut |ins| scan(ins, &mut found));
            if found.is_some() {
                break;
            }
        }
        if found.is_none() {
            for term in self.terms.iter().flatten() {
                if let Terminator::Ret(vals) = term {
                    if vals.iter().any(|v| locals.contains(v)) {
                        found = Some(span);
                        break;
                    }
                }
            }
        }
        match found {
            Some(s) => self.fail(bad(s)),
            None => Ok(()),
        }
    }

    pub(super) fn lower_stmt_arena_block(
        &mut self,
        arena: &'ast A::Spanned<A::Expr>,
        body: &'ast A::Block,
        span: Span,
    ) -> Result<(), Diagnostic> {
        let (arena_obj, _) = self.lower_expr(&arena.node, arena.span)?;
        let ci = crate::instr::class_idx_by_name(self.module, "FrameArena").map_err(|e| {
            self.err(Code::E108, format!("arena block needs a `FrameArena`: {e}"), arena.span)
        })?;
        let fi = *self.module.classes[ci]
            .field_index
            .get("handle")
            .ok_or_else(|| {
                self.err(
                    Code::E108,
                    "arena block needs a `FrameArena` with a `handle` field",
                    arena.span,
                )
            })?;
        let handle = self.local(LirType::I64);
        self.emit(Instr::GetField {
            span: arena.span,
            dst: handle,
            obj: arena_obj,
            field: fi,
        });
        self.emit(Instr::Retain {
            span: arena.span,
            obj: arena_obj,
            local: false,
        });
        let seq = self.arena_seq_next;
        self.arena_seq_next += 1;
        self.arena_stack.push(ArenaCtx {
            handle,
            obj: arena_obj,
            classes: std::collections::BTreeSet::new(),
            locals: std::collections::BTreeSet::new(),
            seq,
        });
        let r = self.lower_block(body);
        let ctx = self.arena_stack.pop().ok_or_else(|| {
            self.err(Code::E108, "arena context lost", span)
        })?;
        self.arena_done.push(ArenaDone {
            handle: ctx.handle,
            obj: ctx.obj,
            classes: ctx.classes.clone(),
            seq: ctx.seq,
        });
        r?;
        self.arena_escape_check(&ctx, span)?;
        if !self.terminated {
            self.emit_arena_exit(ctx.handle, ctx.obj, &ctx.classes, span);
        }
        Ok(())
    }

    pub(super) fn lower_block(&mut self, b: &'ast A::Block) -> Result<(), Diagnostic> {
        self.push_scope();
        for st in &b.stmts {
            if self.terminated {
                return self.fail(self.err(Code::E108, "unreachable statement", st.span));
            }
            self.lower_stmt(&st.node, st.span)?;
            if self.failed {
                match self.diags.last().cloned() {
                    Some(d) => return Err(d),
                    None => {
                        return self
                            .ice("lowering failed with no diagnostic recorded", Some(st.span));
                    }
                }
            }
        }
        self.pop_scope();
        Ok(())
    }

    pub(super) fn lower_collect_block(
        &mut self,
        b: &'ast A::Block,
        elem: LirType,
        final_name: &str,
        slot_types: &BTreeMap<String, LirType>,
        span: Span,
    ) -> Result<(Local, Vec<(String, Local)>), Diagnostic> {
        let arr = self.local(LirType::Array(Arc::new(elem.clone())));
        self.fresh_arrays.insert(arr);
        if b.stmts.is_empty() {
            self.empty_arrays.insert(arr);
        }
        let es = elem_size(&elem);
        self.emit(Instr::ArrayNew {
            span,
            dst: arr,
            cap: b.stmts.len(),
            elem_size: es,
        });

        let saved_floor = self.collect_loop_floor;
        let saved = self.collect_sink.replace((arr, elem));
        self.collect_loop_floor = Some(self.loop_stack.len());
        self.push_scope();
        let mut slots: Vec<(String, Local)> = Vec::new();

        for st in &b.stmts {
            match &st.node {
                A::Stmt::Slot { name, body } => {
                    if &**name == final_name {
                        return self.fail(self.err(
                            Code::E108,
                            format!("`{name}` is already filled by the unnamed block"),
                            st.span,
                        ));
                    }
                    if slots.iter().any(|(n, _)| *n == **name) {
                        return self.fail(self.err(
                            Code::E108,
                            format!("duplicate slot `{name}`"),
                            st.span,
                        ));
                    }
                    let Some(slot_elem) = slot_types.get(&**name).cloned() else {
                        return self.fail(self.err(
                            Code::E108,
                            format!("slot `{name}` is not an array parameter"),
                            st.span,
                        ));
                    };
                    let slot_arr = self.local(LirType::Array(Arc::new(slot_elem.clone())));
                    self.fresh_arrays.insert(slot_arr);
                    if body.stmts.is_empty() {
                        self.empty_arrays.insert(slot_arr);
                    }
                    let slot_es = elem_size(&slot_elem);
                    self.emit(Instr::ArrayNew {
                        span: st.span,
                        dst: slot_arr,
                        cap: body.stmts.len(),
                        elem_size: slot_es,
                    });
                    let prev = self.collect_sink.replace((slot_arr, slot_elem));
                    let lowered = self.lower_block(body);
                    self.collect_sink = prev;
                    lowered?;
                    slots.push((name.to_string(), slot_arr));
                }
                _ => self.lower_stmt(&st.node, st.span)?,
            }
        }

        self.pop_scope();
        self.collect_sink = saved;
        self.collect_loop_floor = saved_floor;
        Ok((arr, slots))
    }

    fn collection_elem_ok(have: &LirType, want: &LirType) -> bool {
        have == want || matches!(want, LirType::Any)
    }

    fn lower_spread(&mut self, value: &'ast A::Spanned<A::Expr>) -> Result<(), Diagnostic> {
        let Some((arr, elem)) = self.collect_sink.clone() else {
            return self.fail(self.err(
                Code::E108,
                "spread `...` is only valid directly inside a collection block",
                value.span,
            ));
        };
        let (v, _) = self.lower_expr(&value.node, value.span)?;
        let have = self
            .func
            .locals
            .get(v as usize)
            .cloned()
            .unwrap_or(LirType::Any);
        let LirType::Array(inner) = have else {
            return self.fail(self.err(
                Code::E108,
                "spread `...` needs an Array value",
                value.span,
            ));
        };
        if *inner != elem {
            return self.fail(self.err(
                Code::E108,
                format!(
                    "spread element is `{}`, expected `{}`",
                    super::calls::child_type_name(&inner),
                    super::calls::child_type_name(&elem),
                ),
                value.span,
            ));
        }
        let zero = self.const_int(0, value.span);
        self.emit_array_extend(arr, v, &elem, zero, value.span)?;
        Ok(())
    }

    pub(super) fn lower_stmt(&mut self, st: &'ast A::Stmt, span: Span) -> Result<(), Diagnostic> {
        match st {
            A::Stmt::Var {
                name,
                ty,
                value,
                is_static,
                is_threadlocal,
                ..
            } => self.lower_stmt_var(name, ty, value, span, *is_static, *is_threadlocal),
            A::Stmt::DestructureTuple { names, ty, value } => {
                self.lower_stmt_destructure_tuple(names, ty, value)
            }
            A::Stmt::DestructureRecord {
                fields,
                rest,
                value,
            } => self.lower_stmt_destructure_record(fields, rest, value),
            A::Stmt::DestructureArray { names, rest, value } => {
                self.lower_stmt_destructure_array(names, rest, value)
            }
            A::Stmt::Assign { target, op, value } => {
                self.lower_stmt_assign(target, op, value, span)
            }
            A::Stmt::Expr(e) => self.lower_stmt_expr(e),
            A::Stmt::Assert(e) => self.lower_stmt_assert(e, span),
            A::Stmt::If {
                cond,
                then,
                otherwise,
            } => self.lower_stmt_if(cond, then, otherwise, span),
            A::Stmt::While { cond, body } => self.lower_stmt_while(cond, body, span),
            A::Stmt::DoWhile { body, cond } => self.lower_stmt_do_while(body, cond, span),
            A::Stmt::For {
                binding,
                iter,
                body,
            } => self.lower_for(binding, iter, body, span),
            A::Stmt::Switch {
                scrutinee,
                cases,
                default,
            } => self.lower_switch(scrutinee, cases, default),
            A::Stmt::Return(v) => self.lower_stmt_return(v, span),
            A::Stmt::Break => self.lower_stmt_break(span),
            A::Stmt::Continue => self.lower_stmt_continue(span),
            A::Stmt::Pass => Self::lower_stmt_pass(),
            A::Stmt::Empty => Self::lower_stmt_empty(),
            A::Stmt::Fallthrough => self.lower_stmt_fallthrough(span),
            A::Stmt::Defer(b) => self.lower_stmt_defer(b, span),
            A::Stmt::Guard {
                name,
                value,
                otherwise,
            } => self.lower_stmt_guard(name, value, otherwise, span),
            A::Stmt::Try { body, catch, .. } => self.lower_stmt_try(body, catch),
            A::Stmt::UnsafeBlock(b) => self.lower_stmt_unsafe(b),
            A::Stmt::ArenaBlock { arena, body } => self.lower_stmt_arena_block(arena, body, span),
            A::Stmt::Throw(v) => self.lower_stmt_throw(v, span),
            A::Stmt::Slot { .. } => self.fail(self.err(
                Code::E108,
                "a slot is only valid directly inside a collection block",
                span,
            )),
            A::Stmt::Spread { value } => self.lower_spread(value),
        }
    }

    pub(super) fn lower_stmt_var(
        &mut self,
        name: &str,
        ty: &'ast Option<A::Type>,
        value: &'ast A::Spanned<A::Expr>,
        span: Span,
        is_static: bool,
        is_threadlocal: bool,
    ) -> Result<(), Diagnostic> {
        if is_threadlocal {
            return self.lower_stmt_var_static(name, ty, value, span, true);
        }
        if is_static {
            return self.lower_stmt_var_static(name, ty, value, span, false);
        }
        self.lower_stmt_var_inner(name, ty, value, span, None).map(|_| ())
    }

    fn emit_backing_load(&mut self, span: Span, dst: Local, slot: usize, tls: bool) {
        if tls {
            self.emit(Instr::TlsLoad { span, dst, slot });
        } else {
            self.emit(Instr::StaticLoad { span, dst, slot });
        }
    }

    fn emit_backing_store(&mut self, span: Span, slot: usize, src: Local, tls: bool) {
        if tls {
            self.emit(Instr::TlsStore { span, slot, src });
        } else {
            self.emit(Instr::StaticStore { span, slot, src });
        }
    }

    fn static_slot_for(&self, span: Span, name: &str) -> (usize, usize) {
        let key = (
            self.func.name.to_string(),
            span.start,
            span.end,
            name.to_string(),
        );
        self.static_alloc
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .slot(key)
    }

    fn register_static_type(&self, slot: usize, ty: LirType) {
        self.static_alloc
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .set_type(slot, ty);
    }

    fn check_static_type(&self, t: &LirType, span: Span, kind: &str) -> Result<(), Diagnostic> {
        let bad = match t {
            LirType::Tuple(_) => Some("tuple"),
            LirType::Range => Some("range"),
            LirType::Vec4f => Some("Vec4f"),
            LirType::Vec4i => Some("Vec4i"),
            LirType::Void => Some("void"),
            LirType::Obj(name) => match self.module.class_index.get(&**name) {
                Some(ci) if self.module.classes[*ci].is_struct => Some("struct"),
                _ => None,
            },
            _ => None,
        };
        match bad {
            Some(what) => Err(self.err(
                Code::E108,
                format!("`{kind} let` of {what} type is not supported"),
                span,
            )),
            None => Ok(()),
        }
    }

    fn emit_static_retain(&mut self, dst: Local, t: &LirType, span: Span) {
        self.emit_retain(dst, span);
        if matches!(t, LirType::Closure | LirType::Error) {
            self.emit(Instr::Retain { span, obj: dst, local: false, });
        }
    }

    fn emit_static_release(&mut self, l: Local, t: &LirType, span: Span) {
        match t {
            LirType::Obj(name) => {
                if let Some(ci) = self.module.class_index.get(&**name) {
                    if !self.module.classes[*ci].is_struct {
                        self.emit(Instr::Release { span, obj: l, local: false, });
                    }
                } else if let Some(ii) = self.module.interface_index.get(&**name).copied() {
                    self.emit_iface_release(l, ii, span);
                }
            }
            LirType::Str
            | LirType::Array(_)
            | LirType::Any
            | LirType::Error
            | LirType::Enum(_)
            | LirType::Closure => {
                self.emit(Instr::Release { span, obj: l, local: false, });
            }
            _ => {}
        }
    }

    fn static_once_id(&mut self, span: Span, flag_slot: usize) -> Local {
        self.const_int(4_611_686_018_427_387_904i64 + flag_slot as i64, span)
    }

    fn emit_atomic_get(&mut self, span: Span, id: Local) -> Local {
        let dst = self.local(LirType::I64);
        self.emit(Instr::Call(Box::new(CallData {
            span,
            dsts: vec![dst],
            err: None,
            target: CallTarget::Builtin("__rnx_sync_atomic_get".into()),
            args: vec![id],
        })));
        dst
    }

    fn emit_atomic_cas(&mut self, span: Span, id: Local, expected: Local, new_val: Local) -> Local {
        let dst = self.local(LirType::Bool);
        self.emit(Instr::Call(Box::new(CallData {
            span,
            dsts: vec![dst],
            err: None,
            target: CallTarget::Builtin("__rnx_sync_atomic_cas".into()),
            args: vec![id, expected, new_val],
        })));
        dst
    }

    fn emit_atomic_set(&mut self, span: Span, id: Local, value: Local) {
        self.emit(Instr::Call(Box::new(CallData {
            span,
            dsts: vec![],
            err: None,
            target: CallTarget::Builtin("__rnx_sync_atomic_set".into()),
            args: vec![id, value],
        })));
    }

    fn lower_stmt_var_static(
        &mut self,
        name: &str,
        ty: &'ast Option<A::Type>,
        value: &'ast A::Spanned<A::Expr>,
        span: Span,
        tls: bool,
    ) -> Result<(), Diagnostic> {
        let (slot, flag_slot) = self.static_slot_for(span, name);
        let dst = self.local(LirType::Any);
        let flag = self.local(LirType::I64);
        self.emit_backing_load(span, flag, flag_slot, tls);
        let zero = self.const_int(0, span);
        let ready = self.local(LirType::Bool);
        self.emit(Instr::Cmp {
            span,
            op: CmpOp::NotEq,
            kind: NumKind::Int,
            dst: ready,
            lhs: flag,
            rhs: zero,
        });
        let load_bb = self.new_block();
        let init_bb = self.new_block();
        let merge_bb = self.new_block();
        if tls {
            self.set_term(Terminator::BrIf {
                span,
                cond: ready,
                then_bb: load_bb,
                else_bb: init_bb,
            });
        } else {
            let spins = self.local(LirType::I64);
            let spins_zero = self.const_int(0, span);
            self.emit_copy(spins, spins_zero, span);
            let claim_bb = self.new_block();
            let claim2_bb = self.new_block();
            let cas_bb = self.new_block();
            let spin_bb = self.new_block();
            let reclaim_bb = self.new_block();
            let done_bb = self.new_block();
            let stale_bb = self.new_block();
            self.set_term(Terminator::BrIf {
                span,
                cond: ready,
                then_bb: load_bb,
                else_bb: claim_bb,
            });
            self.set_current(claim_bb);
            let once_id = self.static_once_id(span, flag_slot);
            let state = self.emit_atomic_get(span, once_id);
            let two = self.const_int(2, span);
            let is_done = self.local(LirType::Bool);
            self.emit(Instr::Cmp {
                span,
                op: CmpOp::Eq,
                kind: NumKind::Int,
                dst: is_done,
                lhs: state,
                rhs: two,
            });
            self.set_term(Terminator::BrIf {
                span,
                cond: is_done,
                then_bb: done_bb,
                else_bb: claim2_bb,
            });
            self.set_current(claim2_bb);
            let is_free = self.local(LirType::Bool);
            self.emit(Instr::Cmp {
                span,
                op: CmpOp::Eq,
                kind: NumKind::Int,
                dst: is_free,
                lhs: state,
                rhs: zero,
            });
            self.set_term(Terminator::BrIf {
                span,
                cond: is_free,
                then_bb: cas_bb,
                else_bb: spin_bb,
            });
            self.set_current(cas_bb);
            let exp0 = self.const_int(0, span);
            let new1 = self.const_int(1, span);
            let won = self.emit_atomic_cas(span, once_id, exp0, new1);
            self.set_term(Terminator::BrIf {
                span,
                cond: won,
                then_bb: init_bb,
                else_bb: spin_bb,
            });
            self.set_current(spin_bb);
            let one = self.const_int(1, span);
            self.emit(Instr::Arith {
                span,
                op: ArithOp::Add,
                kind: NumKind::Int,
                dst: spins,
                lhs: spins,
                rhs: one,
            });
            let budget = self.const_int(33_554_432, span);
            let within = self.local(LirType::Bool);
            self.emit(Instr::Cmp {
                span,
                op: CmpOp::Lt,
                kind: NumKind::Int,
                dst: within,
                lhs: spins,
                rhs: budget,
            });
            self.set_term(Terminator::BrIf {
                span,
                cond: within,
                then_bb: claim_bb,
                else_bb: reclaim_bb,
            });
            self.set_current(stale_bb);
            let one_s = self.const_int(1, span);
            self.emit(Instr::Arith {
                span,
                op: ArithOp::Add,
                kind: NumKind::Int,
                dst: spins,
                lhs: spins,
                rhs: one_s,
            });
            let stale_budget = self.const_int(1024, span);
            let stale_within = self.local(LirType::Bool);
            self.emit(Instr::Cmp {
                span,
                op: CmpOp::Lt,
                kind: NumKind::Int,
                dst: stale_within,
                lhs: spins,
                rhs: stale_budget,
            });
            self.set_term(Terminator::BrIf {
                span,
                cond: stale_within,
                then_bb: claim_bb,
                else_bb: reclaim_bb,
            });
            self.set_current(reclaim_bb);
            let reclaim_id = self.static_once_id(span, flag_slot);
            let new0 = self.const_int(0, span);
            let abandoned = self.emit_atomic_cas(span, reclaim_id, state, new0);
            let reclaim2_bb = self.new_block();
            let reclaim3_bb = self.new_block();
            let reclaim_ok_bb = self.new_block();
            self.set_term(Terminator::BrIf {
                span,
                cond: abandoned,
                then_bb: reclaim_ok_bb,
                else_bb: reclaim2_bb,
            });
            self.set_current(reclaim_ok_bb);
            let reset0 = self.const_int(0, span);
            self.emit_copy(spins, reset0, span);
            self.set_term(Terminator::Br(claim_bb));
            self.set_current(reclaim2_bb);
            let state2_id = self.static_once_id(span, flag_slot);
            let state2 = self.emit_atomic_get(span, state2_id);
            let is_free2 = self.local(LirType::Bool);
            self.emit(Instr::Cmp {
                span,
                op: CmpOp::Eq,
                kind: NumKind::Int,
                dst: is_free2,
                lhs: state2,
                rhs: zero,
            });
            self.set_term(Terminator::BrIf {
                span,
                cond: is_free2,
                then_bb: reclaim3_bb,
                else_bb: done_bb,
            });
            self.set_current(reclaim3_bb);
            let flag3 = self.local(LirType::I64);
            self.emit_backing_load(span, flag3, flag_slot, false);
            let ready3 = self.local(LirType::Bool);
            self.emit(Instr::Cmp {
                span,
                op: CmpOp::NotEq,
                kind: NumKind::Int,
                dst: ready3,
                lhs: flag3,
                rhs: zero,
            });
            self.set_term(Terminator::BrIf {
                span,
                cond: ready3,
                then_bb: load_bb,
                else_bb: init_bb,
            });
            self.set_current(done_bb);
            let flag2 = self.local(LirType::I64);
            self.emit_backing_load(span, flag2, flag_slot, false);
            let ready2 = self.local(LirType::Bool);
            self.emit(Instr::Cmp {
                span,
                op: CmpOp::NotEq,
                kind: NumKind::Int,
                dst: ready2,
                lhs: flag2,
                rhs: zero,
            });
            self.set_term(Terminator::BrIf {
                span,
                cond: ready2,
                then_bb: load_bb,
                else_bb: stale_bb,
            });
        }
        self.set_current(init_bb);
        let (defined_dst, t) = self.lower_stmt_var_inner(name, ty, value, span, Some(dst))?;
        if defined_dst != dst {
            return self.ice("static variable destination mismatch", Some(span));
        }
        self.check_static_type(&t, span, if tls { "threadlocal" } else { "static" })?;
        self.register_static_type(slot, t.clone());
        if tls {
            self.tls_backing.insert(dst, slot);
        } else {
            self.static_backing.insert(dst, slot);
        }
        if !self.terminated {
            self.emit_static_retain(dst, &t, span);
            self.emit_backing_store(span, slot, dst, tls);
            let one = self.const_int(1, span);
            self.emit_backing_store(span, flag_slot, one, tls);
            if !tls {
                let done_id = self.static_once_id(span, flag_slot);
                let two = self.const_int(2, span);
                self.emit_atomic_set(span, done_id, two);
            }
            self.set_term(Terminator::Br(merge_bb));
        }
        self.set_current(load_bb);
        self.emit_backing_load(span, dst, slot, tls);
        self.emit_static_retain(dst, &t, span);
        self.set_term(Terminator::Br(merge_bb));
        self.set_current(merge_bb);
        Ok(())
    }

    pub(super) fn lower_stmt_var_inner(
        &mut self,
        name: &str,
        ty: &'ast Option<A::Type>,
        value: &'ast A::Spanned<A::Expr>,
        span: Span,
        forced_dst: Option<Local>,
    ) -> Result<(Local, LirType), Diagnostic> {
        if let Some(t) = ty.as_ref() {
            if let LirType::Enum(ei) = self.resolve_here(t) {
                if let Some((v, simple)) = self.try_lower_expected_enum(ei, value)? {
                    let t = LirType::Enum(ei);
                    let s = simple_of(&t);
                    let dst = match forced_dst {
                        Some(d) => {
                            self.func.locals[d as usize] = t.clone();
                            d
                        }
                        None => self.local(t.clone()),
                    };
                    self.emit_copy(dst, v, value.span);
                    if let Some(arg) = ty.as_ref().and_then(option_arg) {
                        let pt = self.resolve_here(arg);
                        self.precise.insert(dst, pt);
                    }
                    if let Some(arg) = ty.as_ref().and_then(result_err_arg) {
                        let pt = self.resolve_here(arg);
                        self.precise_err.insert(dst, pt);
                    }
                    if let Some(t) = ty.as_ref() {
                        let chain = self.result_chain(t);
                        if !chain.is_empty() {
                            self.payload_chain.insert(dst, chain);
                        }
                    }
                    self.def(
                        name.to_string(),
                        dst,
                        if s == Simple::Other { simple } else { s },
                        t.clone(),
                    );
                    return Ok((dst, t));
                }
            }
        }
        let expected = ty.as_ref().and_then(|t| {
            let names = self.nominal_targs(&t.args)?;
            let LirType::Obj(class) = self.resolve_here(t) else {
                return None;
            };
            Some((class.clone(), names.into_iter().map(std::sync::Arc::from).collect()))
        });
        let previous = self.expected_specialization.take();
        self.expected_specialization = expected;
        let union_hint = ty.as_ref().and_then(|t| {
            if let LirType::Array(inner) = self.resolve_here(t) {
                if let LirType::Enum(ei) = &*inner {
                    if crate::instr::is_union_enum(self.module, *ei) {
                        return Some((*inner).clone());
                    }
                }
            }
            None
        });
        let previous_hint = self.array_elem_hint.take();
        if let Some(hint) = union_hint {
            self.array_elem_hint = Some(hint);
        }
        let (v, simple) = self.lower_expr(&value.node, value.span)?;
        self.array_elem_hint = previous_hint;
        self.expected_specialization = previous;
        let (v, simple) = match ty.as_ref().and_then(unsigned_width) {
            Some(width) => match &value.node {
                A::Expr::Int(n) => {
                    let max = if width == 64 { u64::MAX } else { (1u64 << width) - 1 };
                    if *n < 0 || (*n as u64) > max {
                        return self.fail(self.err(
                            Code::E306,
                            format!("integer literal out of range for unsigned {width}-bit type"),
                            value.span,
                        ));
                    }
                    let dst = self.local(LirType::U64);
                    self.emit(Instr::Const {
                        span: value.span,
                        dst,
                        lit: Lit::UInt(*n as u64),
                    });
                    (dst, Simple::UInt)
                }
                A::Expr::UInt(n) => {
                    let max = if width == 64 { u64::MAX } else { (1u64 << width) - 1 };
                    if *n > max {
                        return self.fail(self.err(
                            Code::E306,
                            format!("integer literal out of range for unsigned {width}-bit type"),
                            value.span,
                        ));
                    }
                    let dst = self.local(LirType::U64);
                    self.emit(Instr::Const {
                        span: value.span,
                        dst,
                        lit: Lit::UInt(*n),
                    });
                    (dst, Simple::UInt)
                }
                _ => (v, simple),
            },
            None => (v, simple),
        };
        let t = ty
            .as_ref()
            .map(|t| self.resolve_here(t))
            .unwrap_or_else(|| {
                // infer from value local type when known
                match self.func.locals[v as usize].clone() {
                    // Uninitialized `let x;` (and explicit `let x = null;`)
                    // is dynamically typed: an Any slot holding null keeps
                    // later stores and null checks sound.
                    LirType::Null => LirType::Any,
                    other => other,
                }
            });
        let t = ty
            .as_ref()
            .and_then(|at| self.specialized_class_for_type(at))
            .map(|s| LirType::Obj(s.into()))
            .unwrap_or(t);
        let s = simple_of(&t);
        if let Some(elems) = self.tuples.get(&v) {
            let vt = LirType::Tuple(
                elems
                    .iter()
                    .map(|e| self.func.locals[*e as usize].clone())
                    .collect(),
            );
            if t != vt {
                return self.fail(self.err(
                    Code::E108,
                    "tuple value does not match the declared tuple type",
                    span,
                ));
            }
        }
        let dst = match forced_dst {
            Some(d) => {
                self.func.locals[d as usize] = t.clone();
                d
            }
            None => self.local(t.clone()),
        };
        if let Some(targs) = ty.as_ref().and_then(|t| self.type_targs(t)) {
            self.local_targs.insert(dst, targs);
        }
        if ty.as_ref().is_some() {
            let vt = self
                .func
                .locals
                .get(v as usize)
                .cloned()
                .unwrap_or(LirType::Any);
            let fresh = matches!(value.node, A::Expr::Array(_) | A::Expr::Bytes(_));
            self.check_array_view(
                &vt,
                &t,
                fresh,
                value.span,
                &format!("initializer of `{name}`"),
            )?;
        }
        let v = if ty.as_ref().is_some() {
            let vt = self
                .func
                .locals
                .get(v as usize)
                .cloned()
                .unwrap_or(LirType::Any);
            if matches!(vt, LirType::Null)
                && matches!(t, LirType::I64 | LirType::Bool | LirType::F64(_) | LirType::F32(_))
                && !ty.as_ref().is_some_and(|at| nub_ty(at))
            {
                let lit = match &t {
                    LirType::Bool => Lit::Bool(false),
                    LirType::F64(k) | LirType::F32(k) => Lit::Float(0.0, *k),
                    _ => Lit::Int(0),
                };
                let zv = self.local(t.clone());
                self.emit(Instr::Const { span, dst: zv, lit });
                zv
            } else if matches!(t, LirType::F32(_)) && vt != t {
                self.coerce_to_slot(v, &t, value.span)
            } else if matches!((&vt, &t), (LirType::Array(a), LirType::Array(b)) if matches!((&**a, &**b), (LirType::F64(_), LirType::F32(_)) | (LirType::F32(_), LirType::F64(_)))) {
                self.coerce_to_slot(v, &t, value.span)
            } else {
                v
            }
        } else {
            v
        };
        if ty.as_ref().is_some_and(|at| nub_ty(at)) {
            let vt = self
                .func
                .locals
                .get(v as usize)
                .cloned()
                .unwrap_or(LirType::Any);
            if self.nub_has(v) {
                self.nub_store(dst, v, span);
            } else if matches!(vt, LirType::I64 | LirType::Bool | LirType::F64(_)) {
                self.nub_box(dst, v, span);
            } else if matches!(vt, LirType::Null) {
                self.emit_copy(dst, v, span);
                self.nub_mark(dst);
            } else {
                let u = if vt == LirType::Any {
                    let tmp = self.local(t.clone());
                    self.emit_any_unbox(tmp, v, span);
                    tmp
                } else {
                    v
                };
                self.emit_copy(dst, u, span);
            }
        } else if self.nub_has(v) && matches!(t, LirType::I64 | LirType::Bool | LirType::F64(_)) {
            self.nub_store(dst, v, span);
        } else {
            self.emit_copy(dst, v, span);
        }
        self.def(
            name.to_string(),
            dst,
            if s == Simple::Other { simple } else { s },
            t.clone(),
        );
        if let Some(throws) = self.closure_throws.get(&v).copied() {
            self.closure_throws.insert(dst, throws);
        }
        if let Some(arg) = ty.as_ref().and_then(option_arg) {
            let pt = self.resolve_here(arg);
            self.precise.insert(dst, pt);
        } else if let Some(pt) = self.precise.get(&v).cloned() {
            self.precise.insert(dst, pt);
        }
        if let Some(arg) = ty.as_ref().and_then(result_err_arg) {
            let pt = self.resolve_here(arg);
            self.precise_err.insert(dst, pt);
        } else if let Some(pt) = self.precise_err.get(&v).cloned() {
            self.precise_err.insert(dst, pt);
        }
        if let Some(t) = ty.as_ref() {
            let chain = self.result_chain(t);
            if !chain.is_empty() {
                self.payload_chain.insert(dst, chain);
            }
        } else if let Some(chain) = self.payload_chain.get(&v).cloned() {
            self.payload_chain.insert(dst, chain);
        }
        self.record_construct_targs(name, &value.node);
        Ok((dst, t))
    }

    pub(super) fn lower_stmt_destructure_tuple(
        &mut self,
        names: &[std::sync::Arc<str>],
        ty: &'ast Option<A::Type>,
        value: &'ast A::Spanned<A::Expr>,
    ) -> Result<(), Diagnostic> {
        let (v, _) = self.lower_expr(&value.node, value.span)?;
        let elems = self.tuples.get(&v).cloned().ok_or_else(|| {
            self.err(Code::E108, "cannot destructure non-tuple value", value.span)
        })?;
        if elems.len() != names.len() {
            return self.fail(self.err(
                Code::E108,
                format!(
                    "tuple pattern binds {} names but value has {} elements",
                    names.len(),
                    elems.len()
                ),
                value.span,
            ));
        }
        let declared: Option<Vec<LirType>> =
            ty.as_ref().map(|t| match resolve_ty(self.module, t) {
                LirType::Tuple(items) => items.to_vec(),
                _ => Vec::new(),
            });
        if let Some(t) = ty {
            match resolve_ty(self.module, t) {
                LirType::Tuple(items) if items.len() == names.len() => {}
                _ => {
                    return self.fail(self.err(
                        Code::E108,
                        "tuple annotation must list one type per name",
                        value.span,
                    ));
                }
            }
        }
        let elem_tys = match self.func.locals.get(v as usize).cloned() {
            Some(LirType::Tuple(tys)) => tys.to_vec(),
            _ => vec![LirType::Any; names.len()],
        };
        for (i, (name, src)) in names.iter().zip(elems.iter()).enumerate() {
            let want = declared
                .as_ref()
                .and_then(|d| d.get(i).cloned())
                .unwrap_or_else(|| elem_tys.get(i).cloned().unwrap_or(LirType::Any));
            let dst = self.local(want.clone());
            self.emit_copy(dst, *src, value.span);
            self.def(name.to_string(), dst, simple_of(&want), want);
        }
        Ok(())
    }

    pub(super) fn lower_stmt_destructure_record(
        &mut self,
        fields: &[(std::sync::Arc<str>, std::sync::Arc<str>)],
        rest: &Option<std::sync::Arc<str>>,
        value: &'ast A::Spanned<A::Expr>,
    ) -> Result<(), Diagnostic> {
        let (v, _) = self.lower_expr(&value.node, value.span)?;
        if let Some(rec) = self.records.get(&v).cloned() {
            for (field, local) in fields {
                let src = rec
                    .iter()
                    .find(|(n, _)| *n == **field)
                    .map(|(_, l)| *l)
                    .ok_or_else(|| {
                        self.err(Code::E108, format!("unknown field `{field}`"), value.span)
                    })?;
                let fty = self.func.locals[src as usize].clone();
                let dst = self.local(fty.clone());
                self.emit_copy(dst, src, value.span);
                self.def(local.to_string(), dst, simple_of(&fty), fty);
            }
            if let Some(r) = rest {
                let taken: BTreeSet<&str> = fields.iter().map(|(f, _)| &**f).collect();
                let mut tys = Vec::new();
                let mut named = Vec::new();
                for (name, src) in &rec {
                    if taken.contains(name.as_str()) {
                        continue;
                    }
                    tys.push(self.func.locals[*src as usize].clone());
                    named.push((name.clone(), *src));
                }
                let rty = LirType::Tuple(Arc::from(tys));
                let marker = self.local(rty.clone());
                self.records.insert(marker, named);
                self.def(r.to_string(), marker, Simple::Other, rty);
            }
            return Ok(());
        }
        self.deny_tuple(v, "as a record", value.span)?;
        let class_name = match self.func.locals.get(v as usize).cloned() {
            Some(LirType::Obj(name)) => name,
            _ => {
                return self.fail(self.err(
                    Code::E108,
                    "cannot destructure non-object value",
                    value.span,
                ));
            }
        };
        let ci = self
            .module
            .class_index
            .get(&*class_name)
            .copied()
            .ok_or_else(|| {
                self.err(
                    Code::E108,
                    format!("unknown class `{class_name}`"),
                    value.span,
                )
            })?;
        for (field, local) in fields {
            let fi = match self.module.classes[ci].field_index.get(&**field) {
                Some(fi) => {
                    self.check_field(ci, &**field, value.span)?;
                    *fi
                }
                None => {
                    return self.fail(self.err(
                        Code::E108,
                        format!("unknown field `{field}` on `{class_name}`"),
                        value.span,
                    ));
                }
            };
            let fty = self.module.classes[ci].fields[fi].ty.clone();
            let dst = self.local(fty.clone());
            self.emit(Instr::GetField {
                span: value.span,
                dst,
                obj: v,
                field: fi,
            });
            self.def(local.to_string(), dst, simple_of(&fty), fty);
        }
        if let Some(r) = rest {
            let taken: BTreeSet<&str> = fields.iter().map(|(f, _)| &**f).collect();
            let remaining: Vec<(usize, String, LirType)> = self.module.classes[ci]
                .fields
                .iter()
                .enumerate()
                .filter(|(_, fld)| !taken.contains(&*fld.name))
                .map(|(fi, fld)| (fi, fld.name.to_string(), fld.ty.clone()))
                .collect();
            let mut tys = Vec::with_capacity(remaining.len());
            let mut named = Vec::with_capacity(remaining.len());
            for (fi, name, fty) in remaining {
                self.check_field(ci, &name, value.span)?;
                let dst = self.local(fty.clone());
                self.emit(Instr::GetField {
                    span: value.span,
                    dst,
                    obj: v,
                    field: fi,
                });
                tys.push(fty);
                named.push((name, dst));
            }
            let rty = LirType::Tuple(Arc::from(tys));
            let marker = self.local(rty.clone());
            self.records.insert(marker, named);
            self.def(r.to_string(), marker, Simple::Other, rty);
        }
        Ok(())
    }

    pub(super) fn lower_stmt_destructure_array(
        &mut self,
        names: &[std::sync::Arc<str>],
        rest: &Option<std::sync::Arc<str>>,
        value: &'ast A::Spanned<A::Expr>,
    ) -> Result<(), Diagnostic> {
        let (v, _) = self.lower_expr(&value.node, value.span)?;
        self.deny_tuple(v, "as an array", value.span)?;
        let elem_ty = match self.func.locals.get(v as usize).cloned() {
            Some(LirType::Array(inner)) => (*inner).clone(),
            _ => {
                return self.fail(self.err(
                    Code::E108,
                    "cannot destructure non-array value",
                    value.span,
                ));
            }
        };
        let es = self.elem_size_of(v);
        let len = self.local(LirType::I64);
        self.emit(Instr::ArrayLen {
            span: value.span,
            dst: len,
            arr: v,
        });
        for (i, name) in names.iter().enumerate() {
            let idx = self.const_int(i as i64, value.span);
            let inb = self.local(LirType::Bool);
            self.emit(Instr::Cmp {
                span: value.span,
                op: CmpOp::Lt,
                kind: NumKind::Int,
                dst: inb,
                lhs: idx,
                rhs: len,
            });
            let get_bb = self.new_block();
            let else_bb = self.new_block();
            let merge = self.new_block();
            self.set_term(Terminator::BrIf {
                span: value.span,
                cond: inb,
                then_bb: get_bb,
                else_bb,
            });
            let dst = self.local(elem_ty.clone());
            self.set_current(get_bb);
            self.emit(Instr::ArrayGet {
                span: value.span,
                dst,
                arr: v,
                index: idx,
                elem_size: es,
                unchecked: false,
            });
            self.set_term(Terminator::Br(merge));
            self.set_current(else_bb);
            let null_lit = match &elem_ty {
                LirType::I64 => Lit::Int(0),
                LirType::Bool => Lit::Bool(false),
                LirType::F64(k) => Lit::Float(0.0, *k),
                LirType::Str => Lit::Str(std::sync::Arc::from(String::new())),
                _ => Lit::Null,
            };
            self.emit(Instr::Const {
                span: value.span,
                dst,
                lit: null_lit,
            });
            self.set_term(Terminator::Br(merge));
            self.set_current(merge);
            self.def(name.to_string(), dst, simple_of(&elem_ty), elem_ty.clone());
        }
        if let Some(r) = rest {
            let rdst = self.local(LirType::Array(Arc::new(elem_ty.clone())));
            let res = elem_size(&elem_ty);
            self.emit(Instr::ArrayNew {
                span: value.span,
                dst: rdst,
                cap: 0,
                elem_size: res,
            });
            let from = self.const_int(names.len() as i64, value.span);
            self.emit_array_extend(rdst, v, &elem_ty, from, value.span)?;
            self.def(
                r.to_string(),
                rdst,
                Simple::Other,
                LirType::Array(Arc::new(elem_ty)),
            );
        }
        Ok(())
    }

    pub(super) fn lower_stmt_assign(
        &mut self,
        target: &'ast A::Spanned<A::Expr>,
        op: &'ast A::AssignOp,
        value: &'ast A::Spanned<A::Expr>,
        span: Span,
    ) -> Result<(), Diagnostic> {
        let (v, _) = self.lower_expr(&value.node, value.span)?;
        match &target.node {
            A::Expr::Ident(n) => {
                let Some((dst, _, _)) = self.lookup(n) else {
                    if self.module.fn_index.contains_key(&**n) {
                        return self.fail(self.err(
                            Code::E108,
                            format!("cannot assign to function `{n}`"),
                            target.span,
                        ));
                    }
                    return self.fail(self.err(Code::E108, format!("unknown `{n}`"), target.span));
                };
                let backing_slot = self
                    .static_backing
                    .get(&dst)
                    .copied()
                    .map(|s| (s, false))
                    .or_else(|| self.tls_backing.get(&dst).copied().map(|s| (s, true)));
                if *op == A::AssignOp::Eq {
                    let dt = self
                        .func
                        .locals
                        .get(dst as usize)
                        .cloned()
                        .unwrap_or(LirType::Any);
                    let vt = self
                        .func
                        .locals
                        .get(v as usize)
                        .cloned()
                        .unwrap_or(LirType::Any);
                    let fresh = matches!(value.node, A::Expr::Array(_) | A::Expr::Bytes(_));
                    self.check_array_view(
                        &vt,
                        &dt,
                        fresh,
                        value.span,
                        &format!("value assigned to `{n}`"),
                    )?;
                    let backing_old = match backing_slot {
                        Some((slot, tls)) => {
                            let old = self.local(dt.clone());
                            self.emit_backing_load(span, old, slot, tls);
                            Some(old)
                        }
                        None => None,
                    };
                    if self.nub_has(dst) {
                        let vt = self
                            .func
                            .locals
                            .get(v as usize)
                            .cloned()
                            .unwrap_or(LirType::Any);
                        if self.nub_has(v) {
                            if v != dst {
                                self.nub_release(dst, span);
                                self.nub_store(dst, v, span);
                            }
                        } else if matches!(vt, LirType::I64 | LirType::Bool | LirType::F64(_)) {
                            let tmp = self.local(vt);
                            self.nub_box(tmp, v, span);
                            self.nub_release(dst, span);
                            self.emit_copy(dst, tmp, span);
                        } else if matches!(vt, LirType::Null) {
                            self.nub_release(dst, span);
                            self.emit_copy(dst, v, span);
                        } else {
                            let u = if vt == LirType::Any {
                                let tmp = self.local(LirType::I64);
                                self.emit_any_unbox(tmp, v, span);
                                tmp
                            } else {
                                v
                            };
                            self.nub_release(dst, span);
                            self.emit_copy(dst, u, span);
                            self.nub_unmark(dst);
                        }
                    } else {
                        let v = self.nub_use(v, span);
                        let dt = self.func.locals.get(dst as usize).cloned().unwrap_or(LirType::Any);
                        let vt = self.func.locals.get(v as usize).cloned().unwrap_or(LirType::Any);
                        let v = if matches!(dt, LirType::F32(_)) && vt != dt {
                            self.coerce_to_slot(v, &dt, span)
                        } else if matches!((&vt, &dt), (LirType::Array(a), LirType::Array(b)) if matches!((&**a, &**b), (LirType::F64(_), LirType::F32(_)) | (LirType::F32(_), LirType::F64(_)))) {
                            self.coerce_to_slot(v, &dt, span)
                        } else {
                            v
                        };
                        self.emit_copy(dst, v, span);
                    }
                    if let (Some((slot, tls)), Some(old)) = (backing_slot, backing_old) {
                        self.emit_static_retain(dst, &dt, span);
                        self.emit_static_release(old, &dt, span);
                        self.emit_backing_store(span, slot, dst, tls);
                    }
                    self.record_construct_targs(n, &value.node);
                } else {
                    let arith = match op {
                        A::AssignOp::PlusEq => ArithOp::Add,
                        A::AssignOp::MinusEq => ArithOp::Sub,
                        A::AssignOp::StarEq => ArithOp::Mul,
                        A::AssignOp::SlashEq => ArithOp::Div,
                        A::AssignOp::PercentEq => ArithOp::Mod,
                        A::AssignOp::ShlEq => ArithOp::Shl,
                        A::AssignOp::ShrEq => ArithOp::Shr,
                        A::AssignOp::ZshrEq => ArithOp::Zshr,
                        _ => {
                            return self.ice("unhandled compound assignment operator", Some(span));
                        }
                    };
                    let v = self.unbox_operand(v, span);
                    let dt = self
                        .func
                        .locals
                        .get(dst as usize)
                        .cloned()
                        .unwrap_or(LirType::Any);
                    let v = if dt == LirType::U64 {
                        self.coerce_literal_uint(v, value, span)?
                    } else {
                        v
                    };
                    let vt = self
                        .func
                        .locals
                        .get(v as usize)
                        .cloned()
                        .unwrap_or(LirType::Any);
                    if *op == A::AssignOp::PlusEq && (dt == LirType::Str || vt == LirType::Str) {
                        let backing_old = match backing_slot {
                            Some((slot, tls)) => {
                                let old = self.local(dt.clone());
                                self.emit_backing_load(span, old, slot, tls);
                                Some(old)
                            }
                            None => None,
                        };
                        let sum = self.str_concat(dst, v, span);
                        if self.nub_has(dst) {
                            self.nub_release(dst, span);
                        }
                        self.emit_copy(dst, sum, span);
                        if let (Some((slot, tls)), Some(old)) = (backing_slot, backing_old) {
                            self.emit_static_retain(dst, &dt, span);
                            self.emit_static_release(old, &dt, span);
                            self.emit_backing_store(span, slot, dst, tls);
                        }
                        return Ok(());
                    }
                    if dt == LirType::Any {
                        let ldu = self.unbox_operand(dst, span);
                        let tmp = self.local(LirType::I64);
                        self.emit(Instr::Arith {
                            span,
                            op: arith,
                            kind: NumKind::Int,
                            dst: tmp,
                            lhs: ldu,
                            rhs: v,
                        });
                        self.emit_copy(dst, tmp, span);
                    } else {
                        if matches!(dt, LirType::Pointer(_)) && self.unsafe_depth == 0 {
                            return self.fail(self.err(
                                Code::E202,
                                "pointer arithmetic needs `unsafe`",
                                span,
                            ));
                        }
                        let kind = self.compound_kind(&dt, &vt, span)?;
                        if matches!(dt, LirType::Pointer(_)) && !matches!(kind, NumKind::Int) {
                            return self.fail(self.err(
                                Code::E108,
                                "pointer arithmetic supports `+` and `-` only",
                                span,
                            ));
                        }
                        self.emit(Instr::Arith {
                            span,
                            op: arith,
                            kind,
                            dst,
                            lhs: dst,
                            rhs: v,
                        });
                    }
                    if let Some((slot, tls)) = backing_slot {
                        self.emit_backing_store(span, slot, dst, tls);
                    }
                }
                Ok(())
            }
            A::Expr::Member { base, field } => {
                let (obj, _) = self.lower_expr(&base.node, base.span)?;
                let oty = self.func.locals[obj as usize].clone();
                if super::ns_key_of_ty(&oty).is_some() {
                    return self.fail(self.err(
                        Code::E108,
                        "cannot assign to a module namespace field",
                        span,
                    ));
                }
                let mut fty: Option<LirType> = None;
                if let LirType::Obj(name) = &oty {
                    if let Some(ci) = self.module.class_index.get(&**name).copied() {
                        if self.module.classes[ci].field_index.contains_key(&**field) {
                            self.check_field(ci, field, span)?;
                            if let Some(fi) = self.module.classes[ci].field_index.get(&**field) {
                                fty = Some(self.module.classes[ci].fields[*fi].ty.clone());
                            }
                        }
                    }
                }
                if *op == A::AssignOp::Eq {
                    let vt = self
                        .func
                        .locals
                        .get(v as usize)
                        .cloned()
                        .unwrap_or(LirType::Any);
                    if let Some(ft) = fty.as_ref() {
                        let fresh = matches!(value.node, A::Expr::Array(_) | A::Expr::Bytes(_));
                        self.check_array_view(
                            &vt,
                            ft,
                            fresh,
                            value.span,
                            &format!("value assigned to field `{field}`"),
                        )?;
                    }
                    let fkey = match &oty {
                        LirType::Obj(name) => Some(format!("{name}.{field}")),
                        _ => None,
                    };
                    if fkey.as_ref().is_some_and(|k| self.nub_fields.contains(k)) {
                        let old = self.local(LirType::Any);
                        self.emit(Instr::GetFieldByName {
                            span,
                            dst: old,
                            obj,
                            field: field.clone().into(),
                        });
                        self.nub_release(old, span);
                        let vt = self
                            .func
                            .locals
                            .get(v as usize)
                            .cloned()
                            .unwrap_or(LirType::Any);
                        let v = if self.nub_has(v) {
                            if self.nub_scope_has(v) {
                                self.nub_retain(v, span);
                                v
                            } else {
                                self.nub_unmark(v);
                                v
                            }
                        } else if matches!(vt, LirType::I64 | LirType::Bool | LirType::F64(_)) {
                            let d = self.local(vt);
                            self.nub_box(d, v, span);
                            d
                        } else if vt == LirType::Any {
                            let d = self.local(LirType::I64);
                            self.emit_any_unbox(d, v, span);
                            d
                        } else {
                            v
                        };
                        self.emit(Instr::SetFieldByName {
                            span,
                            obj,
                            field: field.clone().into(),
                            value: v,
                        });
                    } else {
                        let v = if self.nub_has(v) && fty == Some(LirType::Any) {
                            if self.nub_scope_has(v) {
                                self.nub_retain(v, span);
                            } else {
                                self.nub_unmark(v);
                            }
                            v
                        } else {
                            let v = self.nub_use(v, span);
                            match fty {
                                Some(t) => self.coerce_to_slot(v, &t, span),
                                None => v,
                            }
                        };
                        self.emit(Instr::SetFieldByName {
                            span,
                            obj,
                            field: field.clone().into(),
                            value: v,
                        });
                    }
                } else {
                    let arith = match op {
                        A::AssignOp::PlusEq => ArithOp::Add,
                        A::AssignOp::MinusEq => ArithOp::Sub,
                        A::AssignOp::StarEq => ArithOp::Mul,
                        A::AssignOp::SlashEq => ArithOp::Div,
                        A::AssignOp::PercentEq => ArithOp::Mod,
                        A::AssignOp::ShlEq => ArithOp::Shl,
                        A::AssignOp::ShrEq => ArithOp::Shr,
                        A::AssignOp::ZshrEq => ArithOp::Zshr,
                        A::AssignOp::Eq => {
                            return self.fail(self.err(Code::E108, "bad assign", span));
                        }
                    };
                    let cur = self.local(LirType::Any);
                    self.emit(Instr::GetFieldByName {
                        span,
                        dst: cur,
                        obj,
                        field: field.clone().into(),
                    });
                    let fkey = match &oty {
                        LirType::Obj(name) => Some(format!("{name}.{field}")),
                        _ => None,
                    };
                    if fkey.as_ref().is_some_and(|k| self.nub_fields.contains(k)) {
                        let fts = fty.clone().unwrap_or(LirType::I64);
                        let cur2 = self.local(fts.clone());
                        self.emit_any_unbox(cur2, cur, span);
                        let v = self.nub_use(v, span);
                        let vt = self
                            .func
                            .locals
                            .get(v as usize)
                            .cloned()
                            .unwrap_or(LirType::Any);
                        let kind = self.compound_kind(&fts, &vt, span)?;
                        let nv = self.local(fts.clone());
                        self.emit(Instr::Arith {
                            span,
                            op: arith,
                            kind,
                            dst: nv,
                            lhs: cur2,
                            rhs: v,
                        });
                        let tag = Self::any_box_tag(&fts).unwrap_or(0);
                        let nb = self.local(fts);
                        self.emit_any_box(nb, tag, nv, span);
                        self.nub_release(cur, span);
                        self.emit(Instr::SetFieldByName {
                            span,
                            obj,
                            field: field.clone().into(),
                            value: nb,
                        });
                        return Ok(());
                    }
                    if *op == A::AssignOp::PlusEq && fty == Some(LirType::Str) {
                        let vv = self.unbox_operand(v, span);
                        let sum = self.str_concat(cur, vv, span);
                        self.emit(Instr::SetFieldByName {
                            span,
                            obj,
                            field: field.clone().into(),
                            value: sum,
                        });
                        return Ok(());
                    }
                    if let Some(ft) = fty.as_ref() {
                        if matches!(ft, LirType::I64 | LirType::I8 | LirType::F64(_)) {
                            let cur2 = self.local(ft.clone());
                            self.emit_any_unbox(cur2, cur, span);
                            let v = self.unbox_operand(v, span);
                            let vt = self
                                .func
                                .locals
                                .get(v as usize)
                                .cloned()
                                .unwrap_or(LirType::Any);
                            let kind = self.compound_kind(ft, &vt, span)?;
                            let nv = self.local(ft.clone());
                            self.emit(Instr::Arith {
                                span,
                                op: arith,
                                kind,
                                dst: nv,
                                lhs: cur2,
                                rhs: v,
                            });
                            self.emit(Instr::SetFieldByName {
                                span,
                                obj,
                                field: field.clone().into(),
                                value: nv,
                            });
                            return Ok(());
                        }
                    }
                    let nv = self.local(LirType::Any);
                    self.emit(Instr::Arith {
                        span,
                        op: arith,
                        kind: NumKind::Int,
                        dst: nv,
                        lhs: cur,
                        rhs: v,
                    });
                    self.emit(Instr::SetFieldByName {
                        span,
                        obj,
                        field: field.clone().into(),
                        value: nv,
                    });
                }
                Ok(())
            }
            A::Expr::Unary { op: uop, rhs } if matches!(uop, A::UnOp::Deref) => {
                if *op != A::AssignOp::Eq {
                    return self.fail(self.err(
                        Code::E108,
                        "compound assignment to a pointer dereference is not supported",
                        span,
                    ));
                }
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
                let scalar = self.pointer_scalar(&pty, target.span)?;
                self.deny_tuple(v, "in a pointer store", value.span)?;
                let v = self.coerce_to_slot(v, &scalar, value.span);
                self.emit(Instr::PtrStore {
                    span,
                    ptr: p,
                    val: v,
                    volatile: false,
                });
                Ok(())
            }
            A::Expr::Index { base, index } => {
                let (arr, _) = self.lower_expr(&base.node, base.span)?;
                let (ix, _) = self.lower_expr(&index.node, index.span)?;
                if *op == A::AssignOp::Eq {
                    let arr_ty = self
                        .func
                        .locals
                        .get(arr as usize)
                        .cloned()
                        .unwrap_or(LirType::Any);
                    if matches!(arr_ty, LirType::Obj(_)) {
                        self.deny_tuple(v, "in an index store", value.span)?;
                        self.lower_op_hook(
                            arr,
                            "op_index_set",
                            "[]=",
                            &[&**index, value],
                            &[ix, v],
                            span,
                        )?;
                        return Ok(());
                    }
                    let es = self.elem_size_of(arr);
                    let slot = match self.func.locals.get(arr as usize) {
                        Some(LirType::Array(inner)) => (**inner).clone(),
                        _ => LirType::Any,
                    };
                    self.deny_tuple(v, "in an array store", value.span)?;
                    let ix = self.unbox_operand(ix, index.span);
                    let v = self.coerce_to_slot(v, &slot, value.span);
                    let needs_drop = matches!(
                        self.func.locals.get(arr as usize),
                        Some(LirType::Array(inner))
                            if matches!(**inner, LirType::Obj(_) | LirType::Str | LirType::Array(_) | LirType::Closure)
                    );
                    let old = if needs_drop {
                        let inner = match self.func.locals.get(arr as usize) {
                            Some(LirType::Array(inner)) => (**inner).clone(),
                            _ => LirType::Any,
                        };
                        let tmp = self.local(inner);
                        self.emit(Instr::ArrayGet {
                            span,
                            dst: tmp,
                            arr,
                            index: ix,
                            elem_size: es,
                            unchecked: false,
                        });
                        Some(tmp)
                    } else {
                        None
                    };
                    self.emit(Instr::ArraySet {
                        span,
                        arr,
                        index: ix,
                        value: v,
                        elem_size: es,
                        unchecked: false,
                    });
                    if let Some(tmp) = old {
                        self.emit(Instr::Release { span, obj: tmp, local: false, });
                    }
                } else {
                    let arith = match op {
                        A::AssignOp::PlusEq => ArithOp::Add,
                        A::AssignOp::MinusEq => ArithOp::Sub,
                        A::AssignOp::StarEq => ArithOp::Mul,
                        A::AssignOp::SlashEq => ArithOp::Div,
                        A::AssignOp::PercentEq => ArithOp::Mod,
                        A::AssignOp::ShlEq => ArithOp::Shl,
                        A::AssignOp::ShrEq => ArithOp::Shr,
                        A::AssignOp::ZshrEq => ArithOp::Zshr,
                        A::AssignOp::Eq => {
                            return self.fail(self.err(Code::E108, "bad assign", span));
                        }
                    };
                    let arr_ty = self
                        .func
                        .locals
                        .get(arr as usize)
                        .cloned()
                        .unwrap_or(LirType::Any);
                    if matches!(arr_ty, LirType::Obj(_)) {
                        return self.fail(self.err(
                            Code::E108,
                            "compound assignment on an overloaded `[]` target is not supported",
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
                    let curu = self.unbox_operand(cur, span);
                    let v = self.unbox_operand(v, span);
                    let lt = self
                        .func
                        .locals
                        .get(curu as usize)
                        .cloned()
                        .unwrap_or(LirType::Any);
                    let rt = self
                        .func
                        .locals
                        .get(v as usize)
                        .cloned()
                        .unwrap_or(LirType::Any);
                    if *op == A::AssignOp::PlusEq && (lt == LirType::Str || rt == LirType::Str) {
                        let sum = self.str_concat(cur, v, span);
                        self.emit(Instr::ArraySet {
                            span,
                            arr,
                            index: ix,
                            value: sum,
                            elem_size: es,
                            unchecked: false,
                        });
                        self.emit(Instr::Release { span, obj: cur, local: false, });
                        return Ok(());
                    }
                    let kind = self.compound_kind(&lt, &rt, span)?;
                    let nv = self.local(lt);
                    self.emit(Instr::Arith {
                        span,
                        op: arith,
                        kind,
                        dst: nv,
                        lhs: curu,
                        rhs: v,
                    });
                    let nv = self.coerce_to_slot(nv, &slot, span);
                    self.emit(Instr::ArraySet {
                        span,
                        arr,
                        index: ix,
                        value: nv,
                        elem_size: es,
                        unchecked: false,
                    });
                }
                Ok(())
            }
            _ => self.fail(self.err(Code::E108, "bad assign target", target.span)),
        }
    }

    fn is_explicit_child_attach(&mut self, e: &'ast A::Expr) -> bool {
        let A::Expr::Call { callee, .. } = e else {
            return false;
        };
        let A::Expr::Member { base, field } = &callee.node else {
            return false;
        };
        if &**field != "addChild" {
            return false;
        }
        let Some(LirType::Obj(name)) = self.base_type(base) else {
            return false;
        };
        self.class_method_q(&name, field).is_some()
    }

    pub(super) fn lower_stmt_expr(&mut self, e: &'ast A::Spanned<A::Expr>) -> Result<(), Diagnostic> {
        let (v, _) = self.lower_expr(&e.node, e.span)?;
        if let Some((arr, elem)) = self.collect_sink.clone() {
            let have = self
                .func
                .locals
                .get(v as usize)
                .cloned()
                .unwrap_or(LirType::Any);
            if !Self::collection_elem_ok(&have, &elem) {
                return self.fail(self.err(
                    Code::E108,
                    format!(
                        "collection block element is `{}`, expected `{}`",
                        super::calls::child_type_name(&have),
                        super::calls::child_type_name(&elem),
                    ),
                    e.span,
                ));
            }
            let before = v;
            let v = self.coerce_to_slot(v, &elem, e.span);
            let es = self.elem_size_of(arr);
            self.emit(Instr::ArrayPush {
                span: e.span,
                arr,
                value: v,
                elem_size: es,
            });
            if v != before && matches!(elem, LirType::Any) {
                self.emit(Instr::Release {
                    span: e.span,
                    obj: v, local: false,
                });
            }
            return Ok(());
        }
        let ty = self
            .func
            .locals
            .get(v as usize)
            .cloned()
            .unwrap_or(LirType::Void);
        if self.is_explicit_child_attach(&e.node) && matches!(ty, LirType::Void) {
            return Ok(());
        }
        if let Some(sink) = self.child_sink {
            if matches!(ty, LirType::Void | LirType::Null) {
                return Err(self.err(
                    Code::E108,
                    "a block statement must produce a Node; this call returns Void",
                    e.span,
                ));
            }
            self.lower_add_child(sink, v, e.span)?;
        }
        Ok(())
    }

    pub(super) fn lower_stmt_assert(
        &mut self,
        e: &'ast A::Spanned<A::Expr>,
        span: Span,
    ) -> Result<(), Diagnostic> {
        let (c, _) = self.lower_expr(&e.node, e.span)?;
        self.deny_tuple(c, "as an assertion", e.span)?;
        let msg = self.local(LirType::Str);
        self.emit(Instr::Const {
            span,
            dst: msg,
            lit: Lit::Str(std::sync::Arc::from("assertion failed".to_string())),
        });
        self.emit(Instr::Assert {
            span,
            cond: c,
            message: msg,
        });
        Ok(())
    }

    pub(super) fn lower_stmt_if(
        &mut self,
        cond: &'ast A::IfCond,
        then: &'ast A::Block,
        otherwise: &'ast Option<A::Else>,
        span: Span,
    ) -> Result<(), Diagnostic> {
        let merge = self.new_block();
        match cond {
            A::IfCond::Expr(e) => {
                let (c, _) = self.lower_expr(&e.node, e.span)?;
                self.deny_tuple(c, "as a condition", e.span)?;
                let c = self.nub_cond(c, e.span);
                let then_bb = self.new_block();
                let else_bb = self.new_block();
                self.set_term(Terminator::BrIf {
                    span,
                    cond: c,
                    then_bb,
                    else_bb,
                });
                self.set_current(then_bb);
                let narrowed = matches!(&e.node, A::Expr::Is { .. });
                if narrowed {
                    self.push_scope();
                }
                if let A::Expr::Is { base, target } = &e.node {
                    self.narrow_for_is(&base.node, target, e.span)?;
                }
                self.lower_block(then)?;
                if narrowed {
                    self.pop_scope();
                }
                if !self.terminated {
                    self.set_term(Terminator::Br(merge));
                }
                self.set_current(else_bb);
                match otherwise {
                    None => self.set_term(Terminator::Br(merge)),
                    Some(A::Else::Block(b)) => {
                        self.lower_block(b)?;
                        if !self.terminated {
                            self.set_term(Terminator::Br(merge));
                        }
                    }
                    Some(A::Else::If(st)) => {
                        self.lower_stmt(&st.node, st.span)?;
                        if !self.terminated {
                            self.set_term(Terminator::Br(merge));
                        }
                    }
                }
                self.set_current(merge);
                Ok(())
            }
            A::IfCond::Let { name, value } => {
                let (v, _) = self.lower_expr(&value.node, value.span)?;
                let is_some = self.local(LirType::Bool);
                let null = self.local(LirType::Null);
                self.emit(Instr::Const {
                    span,
                    dst: null,
                    lit: Lit::Null,
                });
                self.emit(Instr::Cmp {
                    span,
                    op: CmpOp::NotEq,
                    kind: NumKind::Int,
                    dst: is_some,
                    lhs: v,
                    rhs: null,
                });
                let then_bb = self.new_block();
                let else_bb = self.new_block();
                self.set_term(Terminator::BrIf {
                    span,
                    cond: is_some,
                    then_bb,
                    else_bb,
                });
                self.set_current(then_bb);
                self.push_scope();
                let t = self.func.locals[v as usize].clone();
                self.def(name.to_string(), v, simple_of(&t), t);
                self.lower_block(then)?;
                self.pop_scope();
                if !self.terminated {
                    self.set_term(Terminator::Br(merge));
                }
                self.set_current(else_bb);
                match otherwise {
                    None => self.set_term(Terminator::Br(merge)),
                    Some(A::Else::Block(b)) => {
                        self.lower_block(b)?;
                        if !self.terminated {
                            self.set_term(Terminator::Br(merge));
                        }
                    }
                    Some(A::Else::If(st)) => {
                        self.lower_stmt(&st.node, st.span)?;
                        if !self.terminated {
                            self.set_term(Terminator::Br(merge));
                        }
                    }
                }
                self.set_current(merge);
                Ok(())
            }
        }
    }

    pub(super) fn lower_stmt_while(
        &mut self,
        cond: &'ast A::Spanned<A::Expr>,
        body: &'ast A::Block,
        span: Span,
    ) -> Result<(), Diagnostic> {
        let header = self.new_block();
        let lbody = self.new_block();
        let merge = self.new_block();
        self.set_term(Terminator::Br(header));
        self.set_current(header);
        let (c, _) = self.lower_expr(&cond.node, cond.span)?;
        let c = self.nub_cond(c, cond.span);
        self.set_term(Terminator::BrIf {
            span,
            cond: c,
            then_bb: lbody,
            else_bb: merge,
        });
        let depth = self.defer_count;
        self.loop_stack.push(LoopCtx {
            break_bb: merge,
            cont_bb: header,
            defer_depth: depth,
            arena_depth: self.arena_stack.len(),
        });
        self.set_current(lbody);
        self.lower_block(body)?;
        if !self.terminated {
            self.set_term(Terminator::Br(header));
        }
        self.loop_stack.pop();
        self.set_current(merge);
        Ok(())
    }

    pub(super) fn lower_stmt_do_while(
        &mut self,
        body: &'ast A::Block,
        cond: &'ast A::Spanned<A::Expr>,
        span: Span,
    ) -> Result<(), Diagnostic> {
        let lbody = self.new_block();
        let header = self.new_block();
        let merge = self.new_block();
        self.set_term(Terminator::Br(lbody));
        let depth = self.defer_count;
        self.loop_stack.push(LoopCtx {
            break_bb: merge,
            cont_bb: header,
            defer_depth: depth,
            arena_depth: self.arena_stack.len(),
        });
        self.set_current(lbody);
        self.lower_block(body)?;
        if !self.terminated {
            self.set_term(Terminator::Br(header));
        }
        self.set_current(header);
        let (c, _) = self.lower_expr(&cond.node, cond.span)?;
        let c = self.nub_cond(c, cond.span);
        self.set_term(Terminator::BrIf {
            span,
            cond: c,
            then_bb: lbody,
            else_bb: merge,
        });
        self.loop_stack.pop();
        self.set_current(merge);
        Ok(())
    }

    pub(super) fn lower_stmt_return(
        &mut self,
        v: &'ast Option<A::Spanned<A::Expr>>,
        span: Span,
    ) -> Result<(), Diagnostic> {
        if self.collect_sink.is_some() {
            return self.fail(self.err(
                Code::E108,
                "`return` cannot leave a collection block",
                span,
            ));
        }

        let vals = match v {
            Some(e) => {
                let rt = self.func.ret.clone();
                let (r, _) = match &rt {
                    LirType::Enum(ei) => match self.try_lower_expected_enum(*ei, e)? {
                        Some(v) => v,
                        None => self.lower_expr(&e.node, e.span)?,
                    },
                    _ => self.lower_expr(&e.node, e.span)?,
                };
                let rvt = self
                    .func
                    .locals
                    .get(r as usize)
                    .cloned()
                    .unwrap_or(LirType::Any);
                let fresh = matches!(e.node, A::Expr::Array(_) | A::Expr::Bytes(_));
                self.check_array_view(&rvt, &rt, fresh, e.span, "return value")?;
                self.lower_return_value(r, e.span)?
            }
            None => Vec::new(),
        };
        self.emit_run_defers(0);
        self.emit_arena_exits_down_to(0, span);
        let mut ifaces: Vec<(Local, usize)> = Vec::new();
        let mut seen: Vec<bool> = vec![false; self.func.locals.len()];
        let mut nub_dead: Vec<Local> = Vec::new();
        for scope in self.scopes.iter() {
            for (_, (l, _, t)) in scope.iter() {
                if (*l as usize) >= seen.len() {
                    seen.resize(*l as usize + 1, false);
                }
                if vals.contains(l) || self.moved.contains(l) || seen[*l as usize] {
                    continue;
                }
                seen[*l as usize] = true;
                if self.nub.contains(l) {
                    nub_dead.push(*l);
                }
                if (*l as usize) < self.func.params.len() {
                    continue;
                }
                if let LirType::Obj(name) = t {
                    if self.module.class_index.get(&**name).is_none() {
                        if let Some(ii) = self.module.interface_index.get(&**name).copied() {
                            ifaces.push((*l, ii));
                        }
                    }
                }
            }
        }
        for (l, ii) in ifaces.iter() {
            self.emit_iface_release(*l, *ii, span);
            self.moved.insert(*l);
        }
        for l in nub_dead.iter() {
            self.nub_release(*l, span);
        }
        if self.is_init {
            let slf = self
                .self_local
                .ok_or_else(|| self.err(Code::E108, "init without self", span))?;
            self.set_term(Terminator::Ret(vec![slf]));
        } else {
            self.set_term(Terminator::Ret(vals));
        }
        Ok(())
    }

    pub(super) fn lower_stmt_break(&mut self, span: Span) -> Result<(), Diagnostic> {
        if self.collect_sink.is_some()
            && self
                .collect_loop_floor
                .is_some_and(|floor| self.loop_stack.len() <= floor)
        {
            return self.fail(self.err(
                Code::E108,
                "`break` cannot leave a collection block",
                span,
            ));
        }

        let (bb, depth, arena_depth) = match self.loop_stack.last() {
            Some(c) => (c.break_bb, c.defer_depth, c.arena_depth),
            None => return self.fail(self.err(Code::E108, "`break` outside loop", span)),
        };
        self.emit_run_defers(depth);
        self.emit_arena_exits_down_to(arena_depth, span);
        self.set_term(Terminator::Br(bb));
        Ok(())
    }

    pub(super) fn lower_stmt_continue(&mut self, span: Span) -> Result<(), Diagnostic> {
        if self.collect_sink.is_some()
            && self
                .collect_loop_floor
                .is_some_and(|floor| self.loop_stack.len() <= floor)
        {
            return self.fail(self.err(
                Code::E108,
                "`continue` cannot leave a collection block",
                span,
            ));
        }

        let (bb, depth, arena_depth) = match self.loop_stack.last() {
            Some(c) => (c.cont_bb, c.defer_depth, c.arena_depth),
            None => {
                return self.fail(self.err(Code::E108, "`continue` outside loop", span));
            }
        };
        self.emit_run_defers(depth);
        self.emit_arena_exits_down_to(arena_depth, span);
        self.set_term(Terminator::Br(bb));
        Ok(())
    }

    pub(super) fn lower_stmt_pass() -> Result<(), Diagnostic> {
        Ok(())
    }

    pub(super) fn lower_stmt_empty() -> Result<(), Diagnostic> {
        Ok(())
    }

    pub(super) fn lower_stmt_fallthrough(&mut self, span: Span) -> Result<(), Diagnostic> {
        let (targets, pos) = self
            .fallthrough
            .as_ref()
            .ok_or_else(|| self.err(Code::E108, "`fallthrough` outside `switch`", span))?;
        let next = *targets
            .get(pos + 1)
            .ok_or_else(|| self.err(Code::E108, "`fallthrough` on last case", span))?;
        self.set_term(Terminator::Br(next));
        Ok(())
    }

    pub(super) fn lower_stmt_defer(&mut self, b: &'ast A::Block, span: Span) -> Result<(), Diagnostic> {
        if self.collect_sink.is_some() {
            return self.fail(self.err(
                Code::E108,
                "`defer` cannot appear in a collection block",
                span,
            ));
        }

        let save_cur = self.current;
        let save_term = self.terminated;
        let tmp = self.new_block();
        self.set_current(tmp);
        self.terminated = false;
        self.push_scope();
        for st in &b.stmts {
            self.lower_stmt(&st.node, st.span)?;
        }
        self.pop_scope();
        // A checked call can leave an unterminated continuation after splitting `tmp`.
        if self.terminated || self.blocks.len() != tmp + 1 {
            return self.fail(self.err(
                Code::E108,
                "return/throw/branch inside `defer` pending",
                span,
            ));
        }
        let body = std::mem::take(&mut self.blocks[tmp]);
        self.blocks.pop();
        self.terms.pop();
        self.set_current(save_cur);
        self.terminated = save_term;
        self.emit(Instr::Defer { span, body: std::sync::Arc::from(body) });
        self.defer_count += 1;
        Ok(())
    }

    pub(super) fn lower_stmt_guard(
        &mut self,
        name: &str,
        value: &'ast A::Spanned<A::Expr>,
        otherwise: &'ast A::Block,
        span: Span,
    ) -> Result<(), Diagnostic> {
        let (v, _) = self.lower_expr(&value.node, value.span)?;
        let is_some = self.local(LirType::Bool);
        let null = self.local(LirType::Null);
        self.emit(Instr::Const {
            span,
            dst: null,
            lit: Lit::Null,
        });
        self.emit(Instr::Cmp {
            span,
            op: CmpOp::NotEq,
            kind: NumKind::Int,
            dst: is_some,
            lhs: v,
            rhs: null,
        });
        let cont = self.new_block();
        let else_bb = self.new_block();
        self.set_term(Terminator::BrIf {
            span,
            cond: is_some,
            then_bb: cont,
            else_bb,
        });
        self.set_current(else_bb);
        self.lower_block(otherwise)?;
        if !self.terminated {
            return self.fail(self.err(
                Code::E108,
                "`guard else` must diverge",
                otherwise.stmts.last().map(|s| s.span).unwrap_or(span),
            ));
        }
        self.set_current(cont);
        let t = self.func.locals[v as usize].clone();
        self.def(name.to_string(), v, simple_of(&t), t);
        Ok(())
    }

    pub(super) fn lower_stmt_try(
        &mut self,
        body: &'ast A::Block,
        catch: &'ast Option<(std::sync::Arc<str>, A::Block)>,
    ) -> Result<(), Diagnostic> {
        let merge = self.new_block();
        match catch {
            None => {
                self.lower_block(body)?;
                if !self.terminated {
                    self.set_term(Terminator::Br(merge));
                }
                self.set_current(merge);
                Ok(())
            }
            Some((id, cbody)) => {
                let tramp_bb = self.new_block();
                let catch_bb = self.new_block();
                let err_local = self.local(LirType::Error);
                let depth = self.defer_count;
                let arena_depth = self.arena_stack.len();
                let arena_seq_mark = self.arena_seq_next;
                self.catch_stack.push(CatchCtx {
                    catch_bb: Some(tramp_bb),
                    err_local,
                    defer_depth: depth,
                    arena_depth,
                    arena_seq_mark,
                });
                self.lower_block(body)?;
                if !self.terminated {
                    self.set_term(Terminator::Br(merge));
                }
                self.catch_stack.pop();
                let pending: Vec<(Local, Local, std::collections::BTreeSet<usize>)> = self
                    .arena_done
                    .iter()
                    .filter(|d| d.seq >= arena_seq_mark)
                    .rev()
                    .map(|d| (d.handle, d.obj, d.classes.clone()))
                    .collect();
                self.set_current(tramp_bb);
                for (handle, obj, classes) in pending {
                    self.emit_arena_exit(handle, obj, &classes, crate::instr::UNKNOWN_SPAN);
                }
                self.set_term(Terminator::Br(catch_bb));
                self.set_current(catch_bb);
                self.push_scope();
                self.def(id.to_string(), err_local, Simple::Other, LirType::Error);
                self.catch_stack.push(CatchCtx {
                    catch_bb: None,
                    err_local,
                    defer_depth: depth,
                    arena_depth,
                    arena_seq_mark,
                });
                self.lower_block(cbody)?;
                self.catch_stack.pop();
                self.pop_scope();
                if !self.terminated {
                    self.set_term(Terminator::Br(merge));
                }
                self.set_current(merge);
                Ok(())
            }
        }
    }

    pub(super) fn lower_stmt_unsafe(&mut self, b: &'ast A::Block) -> Result<(), Diagnostic> {
        self.unsafe_depth += 1;
        let r = self.lower_block(b);
        self.unsafe_depth -= 1;
        r
    }

    pub(super) fn lower_stmt_throw(
        &mut self,
        v: &'ast Option<A::Spanned<A::Expr>>,
        span: Span,
    ) -> Result<(), Diagnostic> {
        if self.collect_sink.is_some() {
            return self.fail(self.err(
                Code::E108,
                "`throw` cannot appear in a collection block",
                span,
            ));
        }

        match v {
            Some(e) => {
                let (err, _) = self.lower_expr(&e.node, e.span)?;
                let catch = self
                    .catch_stack
                    .iter()
                    .rev()
                    .find_map(|c| c.catch_bb.map(|bb| (bb, c.err_local, c.defer_depth)));
                if catch.is_none() && !self.allows_uncaught_throw() {
                    return self.fail(
                        self.err(
                            Code::E108,
                            "`throw` outside `try` needs a `throws` function signature",
                            span,
                        )
                        .with_hint("add `throws` to the function signature or handle the error in `try`/`catch`"),
                    );
                }
                let depth = self.catch_stack.last().map(|c| c.defer_depth).unwrap_or(0);
                self.emit_run_defers(depth);
                self.set_throw_term(span, err, catch);
                Ok(())
            }
            None => {
                let top = self.catch_stack.last();
                match top {
                    Some(c) if c.catch_bb.is_none() => {
                        let (err, depth) = (c.err_local, c.defer_depth);
                        let catch = self.catch_stack[..self.catch_stack.len() - 1]
                            .iter()
                            .rev()
                            .find_map(|o| o.catch_bb.map(|bb| (bb, o.err_local, o.defer_depth)));
                        if catch.is_none() && !self.allows_uncaught_throw() {
                            return self.fail(
                                self.err(
                                    Code::E108,
                                    "rethrow outside `try` needs a `throws` function signature",
                                    span,
                                )
                                .with_hint("add `throws` to the function signature or handle the error in an outer `try`/`catch`"),
                            );
                        }
                        let _ = c;
                        self.emit_run_defers(depth);
                        self.set_throw_term(span, err, catch);
                        Ok(())
                    }
                    _ => self.fail(self.err(Code::E108, "bare `throw` only inside `catch`", span)),
                }
            }
        }
    }

    pub(super) fn lower_for_iter(
        &mut self,
        bound: &str,
        it: Local,
        it_ty: &LirType,
        body: &'ast A::Block,
        _span: Span,
        iter_span: Span,
    ) -> Result<(), Diagnostic> {
        let obj_name = match it_ty {
            LirType::Obj(n) => n.clone(),
            _ => {
                return self.fail(self.err(
                    Code::E108,
                    "`for` needs a range, array, or iterable",
                    iter_span,
                ));
            }
        };
        let has_iterator = self
            .module
            .class_index
            .get(&*obj_name)
            .is_some_and(|ci| self.module.classes[*ci].methods.contains_key("iterator"))
            || self.find_extension(it_ty, "iterator").is_some();
        let has_next = self
            .module
            .class_index
            .get(&*obj_name)
            .is_some_and(|ci| self.module.classes[*ci].methods.contains_key("next"))
            || self.find_extension(it_ty, "next").is_some();
        if !has_iterator && !has_next {
            return self.fail(self.err(
                Code::E108,
                format!(
                    "`for` target of type `{obj_name}` must implement `Iterable` (missing `.iterator()`)",
                ),
                iter_span,
            ));
        }
        let seq = self.synth_seq;
        self.synth_seq += 1;
        let iter_var = format!("$for_iter{seq}");
        let next_var = format!("$for_next{seq}");
        let zspan = crate::instr::UNKNOWN_SPAN;
        let it_simple = simple_of(it_ty);
        self.def(iter_var.clone(), it, it_simple, it_ty.clone());
        let (iter_l, _) = if has_iterator {
            self.lower_call_member(
                MemberBase::Synth(it, iter_var.clone().into(), zspan),
                zspan,
                "iterator",
                &[],
                &NO_ARGS,
                zspan,
            )?
        } else {
            (it, Simple::Other)
        };
        let iter_lty = self.func.locals[iter_l as usize].clone();
        if !matches!(iter_lty, LirType::Obj(_)) {
            return self.fail(self.err(
                Code::E108,
                "`for` target `.iterator()` must return an object",
                iter_span,
            ));
        }
        self.def(iter_var.clone(), iter_l, simple_of(&iter_lty), iter_lty);
        let merge = self.new_block();
        let header = self.new_block();
        self.set_term(Terminator::Br(header));
        self.set_current(header);
        let depth = self.defer_count;
        self.loop_stack.push(LoopCtx {
            break_bb: merge,
            cont_bb: header,
            defer_depth: depth,
            arena_depth: self.arena_stack.len(),
        });
        let (nx, _) = self.lower_call_member(
            MemberBase::Synth(iter_l, iter_var.clone().into(), zspan),
            zspan,
            "next",
            &[],
            &NO_ARGS,
            zspan,
        )?;
        let nx_ty2 = self.func.locals[nx as usize].clone();
        self.def(next_var.clone(), nx, simple_of(&nx_ty2), nx_ty2);
        let null = self.local(LirType::Null);
        self.emit(Instr::Const {
            span: zspan,
            dst: null,
            lit: Lit::Null,
        });
        let is_done = self.local(LirType::Bool);
        self.emit(Instr::Cmp {
            span: zspan,
            op: CmpOp::Eq,
            kind: NumKind::Int,
            dst: is_done,
            lhs: nx,
            rhs: null,
        });
        let body_bb = self.new_block();
        self.set_term(Terminator::BrIf {
            span: zspan,
            cond: is_done,
            then_bb: merge,
            else_bb: body_bb,
        });
        self.set_current(body_bb);
        let bound_ty = self.func.locals[nx as usize].clone();
        self.def(bound.to_string(), nx, simple_of(&bound_ty), bound_ty);
        for st in &body.stmts {
            self.lower_stmt(&st.node, st.span)?;
            if self.terminated {
                break;
            }
        }
        if !self.terminated {
            self.set_term(Terminator::Br(header));
        }
        self.loop_stack.pop();
        self.set_current(merge);
        Ok(())
    }

    pub(super) fn lower_for(
        &mut self,
        binding: &'ast A::ForBinding,
        iter: &'ast A::Spanned<A::Expr>,
        body: &'ast A::Block,
        span: Span,
    ) -> Result<(), Diagnostic> {
        let (it, _) = self.lower_expr(&iter.node, iter.span)?;
        let it_ty = self.func.locals[it as usize].clone();
        let bound_names: Vec<String> = match binding {
            A::ForBinding::One(n) => vec![n.to_string()],
            A::ForBinding::Many(ns) => {
                if ns.is_empty() {
                    return self.fail(self.err(Code::E108, "`for ()` binds nothing", span));
                }
                ns.iter().map(|n| n.to_string()).collect()
            }
        };
        let is_tuple = bound_names.len() > 1;
        match it_ty {
            LirType::Range | LirType::Array(_) | LirType::Any => {}
            LirType::Obj(_) => {
                if is_tuple {
                    return self.fail(self.err(
                        Code::E108,
                        "`for (a, b)` over an iterable binds a single item",
                        span,
                    ));
                }
                return self.lower_for_iter(&bound_names[0], it, &it_ty, body, span, iter.span);
            }
            _ => {
                return self.fail(self.err(
                    Code::E108,
                    "`for` needs a range, array, or iterable",
                    iter.span,
                ));
            }
        }
        if is_tuple && !matches!(it_ty, LirType::Array(_) | LirType::Any) {
            return self.fail(self.err(
                Code::E108,
                "`for (a, b)` needs an array of pairs or records",
                iter.span,
            ));
        }
        let is_range = !matches!(it_ty, LirType::Array(_));
        let lo = self.local(LirType::I64);
        let hi = self.local(LirType::I64);
        let step = self.local(LirType::I64);
        if is_range {
            if let Some((rlo, rhi, rincl, rstep)) = self.ranges.get(&it).cloned() {
                self.emit_copy(lo, rlo, span);
                let one = self.const_int(1, span);
                let hi_plus = self.local(LirType::I64);
                self.emit(Instr::Arith {
                    span,
                    op: ArithOp::Add,
                    kind: NumKind::Int,
                    dst: hi_plus,
                    lhs: rhi,
                    rhs: one,
                });
                let hi_plain = self.local(LirType::I64);
                self.emit_copy(hi_plain, rhi, span);
                let incl_set = self.local(LirType::Bool);
                self.emit_copy(incl_set, rincl, span);
                let incl_bb = self.new_block();
                let excl_bb = self.new_block();
                let join_bb = self.new_block();
                self.set_term(Terminator::BrIf {
                    span,
                    cond: incl_set,
                    then_bb: incl_bb,
                    else_bb: excl_bb,
                });
                self.set_current(incl_bb);
                self.emit_copy(hi, hi_plus, span);
                self.set_term(Terminator::Br(join_bb));
                self.set_current(excl_bb);
                self.emit_copy(hi, hi_plain, span);
                self.set_term(Terminator::Br(join_bb));
                self.set_current(join_bb);
                self.emit_copy(step, rstep, span);
            } else {
                self.emit(Instr::RangeLo {
                    span,
                    dst: lo,
                    range: it,
                });
                self.emit(Instr::RangeHi {
                    span,
                    dst: hi,
                    range: it,
                });
                self.emit(Instr::RangeStep {
                    span,
                    dst: step,
                    range: it,
                });
            }
        } else {
            let zero = self.local(LirType::I64);
            let one = self.local(LirType::I64);
            self.emit(Instr::Const {
                span,
                dst: zero,
                lit: Lit::Int(0),
            });
            self.emit(Instr::Const {
                span,
                dst: one,
                lit: Lit::Int(1),
            });
            self.emit_copy(lo, zero, span);
            self.emit(Instr::ArrayLen {
                span,
                dst: hi,
                arr: it,
            });
            self.emit_copy(step, one, span);
        }
        let idx = self.local(LirType::I64);
        self.emit_copy(idx, lo, span);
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
            rhs: hi,
        });
        self.set_term(Terminator::BrIf {
            span,
            cond: cmp,
            then_bb: lbody,
            else_bb: merge,
        });
        let depth = self.defer_count;
        self.loop_stack.push(LoopCtx {
            break_bb: merge,
            cont_bb: header,
            defer_depth: depth,
            arena_depth: self.arena_stack.len(),
        });
        // continue must step before jumping: use step block
        let step_bb = self.new_block();
        match self.loop_stack.last_mut() {
            Some(ctx) => ctx.cont_bb = step_bb,
            None => return self.ice("`for` loop lowered with no loop context", Some(span)),
        }
        self.set_current(lbody);
        self.push_scope();
        let elem_ty = match &it_ty {
            LirType::Array(inner) => (**inner).clone(),
            LirType::Range => LirType::I64,
            _ => LirType::Any,
        };
        let bind = self.local(elem_ty);
        if is_range {
            self.emit_copy(bind, idx, span);
        } else {
            let es = self.elem_size_of(it);
            self.emit(Instr::ArrayGet {
                span,
                dst: bind,
                arr: it,
                index: idx,
                elem_size: es,
                unchecked: false,
            });
        }
        if is_tuple {
            for (i, n) in bound_names.iter().enumerate() {
                let dst = self.local(LirType::Any);
                self.emit(Instr::Extract {
                    span,
                    dst,
                    base: bind,
                    index: i,
                    field: n.clone().into(),
                });
                self.def(n.clone(), dst, Simple::Other, LirType::Any);
            }
        } else {
            let bt = self.func.locals[bind as usize].clone();
            self.def(bound_names[0].clone(), bind, Simple::Other, bt);
        }
        self.lower_block(body)?;
        self.pop_scope();
        if !self.terminated {
            self.set_term(Terminator::Br(step_bb));
        }
        self.set_current(step_bb);
        self.emit(Instr::Arith {
            span,
            op: ArithOp::Add,
            kind: NumKind::Int,
            dst: idx,
            lhs: idx,
            rhs: step,
        });
        self.set_term(Terminator::Br(header));
        self.loop_stack.pop();
        self.set_current(merge);
        Ok(())
    }

    fn retype_enum_scrutinee(
        &mut self,
        orig_sv: Local,
        scrut_ty: &LirType,
        pats: &[SwitchPat],
        span: Span,
    ) -> Option<(Local, LirType)> {
        // A scrutinee typed as a known class or interface is a real object
        // allocation: its first field sits where an enum tag would be read,
        // and releasing it through an enum destructor frees the wrong size.
        // Only an erased object type (a generic parameter with no class
        // behind it) can actually hold an enum box in an object slot.
        let erased_obj = match scrut_ty {
            LirType::Any => false,
            LirType::Obj(name)
                if self.module.class_index.contains_key(&**name)
                    || self.module.interface_index.contains_key(&**name) =>
            {
                return None;
            }
            LirType::Obj(_) => true,
            _ => return None,
        };
        let mut found: Option<usize> = None;
        for pat in pats {
            match pat {
                SwitchPat::Enum { enu, .. } => match found {
                    None => found = Some(*enu),
                    Some(prev) if prev == *enu => {}
                    Some(_) => return None,
                },
                _ => return None,
            }
        }
        let enu = found?;
        let ty = LirType::Enum(enu);
        let dst = self.local(ty.clone());
        if erased_obj {
            self.emit_cast(dst, orig_sv, span);
        } else {
            self.emit_copy(dst, orig_sv, span);
        }
        Some((dst, ty))
    }

    pub(super) fn lower_switch(
        &mut self,
        scrut: &'ast A::Spanned<A::Expr>,
        cases: &'ast [A::SwitchCase],
        default: &'ast Option<Vec<A::Spanned<A::Stmt>>>,
    ) -> Result<(), Diagnostic> {
        let (sv0, _) = self.lower_expr(&scrut.node, scrut.span)?;
        self.deny_tuple(sv0, "as a switch scrutinee", scrut.span)?;
        let mut scrut_ty = self.func.locals[sv0 as usize].clone();
        let orig_sv = sv0;
        let mut sv = if scrut_ty == LirType::Any {
            self.unbox_operand(sv0, scrut.span)
        } else {
            sv0
        };
        let mut case_bbs = Vec::with_capacity(cases.len());
        let mut pats = Vec::with_capacity(cases.len());
        for c in cases {
            case_bbs.push(self.new_block());
            pats.push(self.lower_pattern(&c.pattern, orig_sv, &scrut_ty)?);
        }
        if let Some((retyped, ty)) =
            self.retype_enum_scrutinee(orig_sv, &scrut_ty, &pats, scrut.span)
        {
            sv = retyped;
            scrut_ty = ty;
            pats.clear();
            for c in cases {
                pats.push(self.lower_pattern(&c.pattern, orig_sv, &scrut_ty)?);
            }
        }
        let mut default_dead = false;
        if default.is_none() {
            if let LirType::Enum(enu) = scrut_ty {
                let ename = self.module.enums[enu].name.clone();
                let mut covered = vec![false; self.module.enums[enu].variants.len()];
                for (c, p) in cases.iter().zip(pats.iter()) {
                    if c.guard.is_none() {
                        if let SwitchPat::Enum { enu: pe, variant } = p {
                            if *pe == enu {
                                covered[*variant] = true;
                            }
                        }
                        if let SwitchPat::Is {
                            check: crate::instr::IsDecision::EnumVar { enu: pe, variant },
                            ..
                        } = p
                        {
                            if *pe == enu {
                                covered[*variant] = true;
                            }
                        }
                    }
                }
                let missing: Vec<String> = self.module.enums[enu]
                    .variants
                    .iter()
                    .enumerate()
                    .filter(|(i, _)| !covered[*i])
                    .map(|(_, v)| v.name.to_string())
                    .collect();
                if !missing.is_empty() {
                    return self.fail(self.err(
                        Code::E108,
                        format!(
                            "non-exhaustive switch over `{ename}`; missing: {}",
                            missing.join(", ")
                        ),
                        scrut.span,
                    ));
                }
                if cases.last().map(|c| c.guard.is_none()).unwrap_or(true) {
                    default_dead = true;
                }
            }
        }
        let merge = self.new_block();
        let default_bb = self.new_block();
        self.set_term(Terminator::Switch {
            span: scrut.span,
            scrut: sv,
            cases: pats.into_iter().zip(case_bbs.iter().copied()).collect(),
            default: default_bb,
        });
        let saved_fallthrough = self.fallthrough.take();
        self.fallthrough = Some((case_bbs.clone(), 0));
        for (i, c) in cases.iter().enumerate() {
            if let Some(f) = self.fallthrough.as_mut() {
                f.1 = i;
            }
            self.set_current(case_bbs[i]);
            self.push_scope();
            if let A::Pattern::Is(t) = &c.pattern {
                if let A::Expr::Ident(_) = &scrut.node {
                    self.narrow_for_is(&scrut.node, t, scrut.span)?;
                }
            }
            if let A::Pattern::Enum { path, args } = &c.pattern {
                let resolved = self.variant_of_path_typed(path, &scrut_ty);
                let module: &'a Module = self.module;
                let payload_tys: &'a [LirType] = resolved
                    .map(|(enu, vi)| &*module.enums[enu].variants[vi].payload)
                    .unwrap_or(&[]);
                let precise_override: Option<LirType> = resolved.and_then(|(enu, vi)| {
                    let desc = &self.module.enums[enu];
                    if &*desc.name != "std.prelude.Result" {
                        return None;
                    }
                    match &*desc.variants[vi].name {
                        "Ok" => self.precise.get(&orig_sv).cloned().or_else(|| {
                            self.local_targs
                                .get(&orig_sv)
                                .and_then(|a| a.first().cloned())
                        }),
                        "Err" => self.precise_err.get(&orig_sv).cloned().or_else(|| {
                            self.local_targs
                                .get(&orig_sv)
                                .and_then(|a| a.get(1).cloned())
                        }),
                        _ => None,
                    }
                });
                for (i, a) in args.iter().enumerate() {
                    if let A::Pattern::Literal(e) = a {
                        if let A::Expr::Ident(name) = &e.node {
                            let slot = payload_tys.get(i).cloned().unwrap_or(LirType::Any);
                            let ty = if i == 0 {
                                precise_override.clone().unwrap_or_else(|| slot.clone())
                            } else {
                                slot.clone()
                            };
                            let dst = self.local(ty.clone());
                            if ty != slot
                                && matches!(
                                    ty,
                                    LirType::I64 | LirType::Bool | LirType::F64(_) | LirType::Str
                                )
                            {
                                let raw = self.local(slot);
                                self.emit(Instr::EnumPayload {
                                    span: scrut.span,
                                    dst: raw,
                                    scrut: sv,
                                    index: i,
                                });
                                self.emit_any_unbox(dst, raw, scrut.span);
                            } else {
                                self.emit(Instr::EnumPayload {
                                    span: scrut.span,
                                    dst,
                                    scrut: sv,
                                    index: i,
                                });
                            }
                            self.def(name.to_string(), dst, simple_of(&ty), ty);
                        }
                    }
                }
            }
            if let Some(g) = &c.guard {
                let (gv, _) = self.lower_expr(&g.node, g.span)?;
                let gbody = self.new_block();
                let fail_bb = self.new_block();
                let gnext = if i + 1 < case_bbs.len() {
                    case_bbs[i + 1]
                } else {
                    default_bb
                };
                self.set_term(Terminator::BrIf {
                    span: g.span,
                    cond: gv,
                    then_bb: gbody,
                    else_bb: fail_bb,
                });
                self.set_current(fail_bb);
                self.emit_scope_releases();
                self.set_term(Terminator::Br(gnext));
                self.set_current(gbody);
            }
            for st in &c.body {
                if self.terminated {
                    break;
                }
                self.lower_stmt(&st.node, st.span)?;
            }
            self.pop_scope();
            if !self.terminated {
                self.set_term(Terminator::Br(merge));
            }
        }
        self.fallthrough = saved_fallthrough;
        self.set_current(default_bb);
        if let Some(d) = default {
            self.push_scope();
            for st in d {
                if self.terminated {
                    break;
                }
                self.lower_stmt(&st.node, st.span)?;
            }
            self.pop_scope();
        }
        if !self.terminated {
            if default_dead {
                self.set_term(Terminator::Ret(vec![]));
            } else {
                self.set_term(Terminator::Br(merge));
            }
        }
        self.set_current(merge);
        Ok(())
    }

    pub(super) fn lower_switch_arm_value(
        &mut self,
        scrut: &'ast A::Expr,
        pattern: Option<&'ast A::Pattern>,
        guard: Option<&'ast A::Spanned<A::Expr>>,
        body: &'ast A::SwitchExprBody,
        sv: Local,
        scrut_ty: &LirType,
        scrut_span: Span,
        case_bb: BlockId,
        gnext: BlockId,
        merge: BlockId,
        dst: &mut Option<Local>,
        dst_ty: &mut Option<LirType>,
        precise: Option<&LirType>,
        precise_err: Option<&LirType>,
        span: Span,
    ) -> Result<(), Diagnostic> {
        self.set_current(case_bb);
        self.push_scope();
        if let Some(A::Pattern::Is(t)) = pattern {
            if let A::Expr::Ident(_) = scrut {
                self.narrow_for_is(scrut, t, scrut_span)?;
            }
        }
        if let Some(A::Pattern::Enum { path, args }) = pattern {
            let module: &'a Module = self.module;
            let (payload_tys, precise_override): (&'a [LirType], Option<LirType>) =
                match self.variant_of_path_typed(path, scrut_ty) {
                    Some((enu, vi)) => {
                        let desc = &module.enums[enu];
                        let chosen = if &*desc.name == "std.prelude.Result" {
                            match &*desc.variants[vi].name {
                                "Ok" => precise.cloned(),
                                "Err" => precise_err.cloned(),
                                _ => None,
                            }
                        } else {
                            None
                        };
                        (&*desc.variants[vi].payload, chosen)
                    }
                    None => (&[], None),
                };
            for (i, a) in args.iter().enumerate() {
                if let A::Pattern::Literal(e) = a {
                    if let A::Expr::Ident(name) = &e.node {
                        let slot = payload_tys.get(i).cloned().unwrap_or(LirType::Any);
                        let ty = if i == 0 {
                            precise_override.clone().unwrap_or(slot.clone())
                        } else {
                            slot.clone()
                        };
                        let bound = self.local(ty.clone());
                        if ty != slot
                            && matches!(
                                ty,
                                LirType::I64 | LirType::Bool | LirType::F64(_) | LirType::Str
                            )
                        {
                            let raw = self.local(slot);
                            self.emit(Instr::EnumPayload {
                                span: scrut_span,
                                dst: raw,
                                scrut: sv,
                                index: i,
                            });
                            self.emit_any_unbox(bound, raw, scrut_span);
                        } else {
                            self.emit(Instr::EnumPayload {
                                span: scrut_span,
                                dst: bound,
                                scrut: sv,
                                index: i,
                            });
                        }
                        self.def(name.to_string(), bound, simple_of(&ty), ty);
                    }
                }
            }
        }
        if let Some(g) = guard {
            let (gv, _) = self.lower_expr(&g.node, g.span)?;
            let gbody = self.new_block();
            let fail_bb = self.new_block();
            self.set_term(Terminator::BrIf {
                span: g.span,
                cond: gv,
                then_bb: gbody,
                else_bb: fail_bb,
            });
            self.set_current(fail_bb);
            self.emit_scope_releases();
            self.set_term(Terminator::Br(gnext));
            self.set_current(gbody);
        }
        let (tv, _) = match body {
            A::SwitchExprBody::Expr(e) => self.lower_expr(&e.node, e.span)?,
            A::SwitchExprBody::Block(b) => {
                let (init, last) = b.stmts.split_at(b.stmts.len().saturating_sub(1));
                for st in init {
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
                match last.first() {
                    Some(st) if matches!(st.node, A::Stmt::Expr(_)) => {
                        if let A::Stmt::Expr(e) = &st.node {
                            self.lower_expr(&e.node, e.span)?
                        } else {
                            return self.ice("`switch` case block pattern mismatch", Some(span));
                        }
                    }
                    _ => {
                        return self.fail(self.err(
                            Code::E108,
                            "case block must end with a value expression",
                            span,
                        ));
                    }
                }
            }
        };
        let tv_ty = self.func.locals[tv as usize].clone();
        match (dst_ty.clone(), *dst) {
            (None, _) => {
                let d = self.local(tv_ty.clone());
                *dst = Some(d);
                *dst_ty = Some(tv_ty.clone());
                self.emit_copy(d, tv, span);
                if let Some(p) = self.precise.get(&tv).cloned() {
                    self.precise.insert(d, p);
                }
                if let Some(p) = self.precise_err.get(&tv).cloned() {
                    self.precise_err.insert(d, p);
                }
            }
            (Some(t), Some(d)) if t == tv_ty => {
                self.emit_copy(d, tv, span);
            }
            (Some(t), _) => {
                return self.fail(self.err(
                    Code::E108,
                    format!(
                        "`switch` arms yield `{}` and `{}`",
                        switch_ty_name(&t),
                        switch_ty_name(&tv_ty)
                    ),
                    span,
                ));
            }
        }
        self.pop_scope();
        if !self.terminated {
            self.set_term(Terminator::Br(merge));
        }
        Ok(())
    }

    pub(super) fn lower_switch_expr(
        &mut self,
        scrut: &'ast A::Expr,
        scrut_span: Span,
        cases: &'ast [A::SwitchExprCase],
        default: &'ast Option<A::SwitchExprBody>,
        span: Span,
    ) -> Result<(Local, Simple), Diagnostic> {
        let (sv0, _) = self.lower_expr(scrut, scrut_span)?;
        self.deny_tuple(sv0, "as a switch scrutinee", scrut_span)?;
        let mut scrut_ty = self.func.locals[sv0 as usize].clone();
        let orig_sv = sv0;
        let precise = self.precise.get(&orig_sv).cloned().or_else(|| {
            self.local_targs
                .get(&orig_sv)
                .and_then(|a| a.first().cloned())
        });
        let precise_err = self.precise_err.get(&orig_sv).cloned().or_else(|| {
            self.local_targs
                .get(&orig_sv)
                .and_then(|a| a.get(1).cloned())
        });
        let mut sv = if scrut_ty == LirType::Any {
            self.unbox_operand(sv0, scrut_span)
        } else {
            sv0
        };
        let mut case_bbs = Vec::with_capacity(cases.len());
        let mut pats = Vec::with_capacity(cases.len());
        for c in cases {
            case_bbs.push(self.new_block());
            pats.push(self.lower_pattern(&c.pattern, orig_sv, &scrut_ty)?);
        }
        if let Some((retyped, ty)) =
            self.retype_enum_scrutinee(orig_sv, &scrut_ty, &pats, scrut_span)
        {
            sv = retyped;
            scrut_ty = ty;
            pats.clear();
            for c in cases {
                pats.push(self.lower_pattern(&c.pattern, orig_sv, &scrut_ty)?);
            }
        }
        if default.is_none() {
            if let LirType::Enum(enu) = &scrut_ty {
                let ename = self.module.enums[*enu].name.clone();
                let mut covered = vec![false; self.module.enums[*enu].variants.len()];
                for (c, p) in cases.iter().zip(pats.iter()) {
                    if c.guard.is_none() {
                        if let SwitchPat::Enum { enu: pe, variant } = p {
                            if pe == enu {
                                covered[*variant] = true;
                            }
                        }
                        if let SwitchPat::Is {
                            check: crate::instr::IsDecision::EnumVar { enu: pe, variant },
                            ..
                        } = p
                        {
                            if pe == enu {
                                covered[*variant] = true;
                            }
                        }
                    }
                }
                let missing: Vec<String> = self.module.enums[*enu]
                    .variants
                    .iter()
                    .enumerate()
                    .filter(|(i, _)| !covered[*i])
                    .map(|(_, v)| v.name.to_string())
                    .collect();
                if !missing.is_empty() {
                    return self.fail(self.err(
                        Code::E108,
                        format!(
                            "non-exhaustive expression `switch` over `{ename}`; missing: {}",
                            missing.join(", ")
                        ),
                        scrut_span,
                    ));
                }
            } else {
                return self.fail(self.err(
                    Code::E108,
                    "expression `switch` must be exhaustive or have a `default` arm",
                    scrut_span,
                ));
            }
        }
        let merge = self.new_block();
        let default_bb = self.new_block();
        self.set_term(Terminator::Switch {
            span: scrut_span,
            scrut: sv,
            cases: pats.into_iter().zip(case_bbs.iter().copied()).collect(),
            default: default_bb,
        });
        let mut dst: Option<Local> = None;
        let mut dst_ty: Option<LirType> = None;
        for (i, c) in cases.iter().enumerate() {
            let gnext = if i + 1 < case_bbs.len() {
                case_bbs[i + 1]
            } else {
                default_bb
            };
            self.lower_switch_arm_value(
                scrut,
                Some(&c.pattern),
                c.guard.as_ref(),
                &c.body,
                sv,
                &scrut_ty,
                scrut_span,
                case_bbs[i],
                gnext,
                merge,
                &mut dst,
                &mut dst_ty,
                precise.as_ref(),
                precise_err.as_ref(),
                span,
            )?;
            if self.failed {
                match self.diags.last().cloned() {
                    Some(d) => return Err(d),
                    None => {
                        return self.ice("lowering failed with no diagnostic recorded", Some(span));
                    }
                }
            }
        }
        if let Some(d) = default {
            self.lower_switch_arm_value(
                scrut,
                None,
                None,
                d,
                sv,
                &scrut_ty,
                scrut_span,
                default_bb,
                default_bb,
                merge,
                &mut dst,
                &mut dst_ty,
                precise.as_ref(),
                precise_err.as_ref(),
                span,
            )?;
            if self.failed {
                match self.diags.last().cloned() {
                    Some(d) => return Err(d),
                    None => {
                        return self.ice("lowering failed with no diagnostic recorded", Some(span));
                    }
                }
            }
        } else {
            self.set_current(default_bb);
            self.set_term(Terminator::Br(merge));
        }
        self.set_current(merge);
        match (dst, dst_ty) {
            (Some(d), Some(t)) => Ok((d, simple_of(&t))),
            _ => self.fail(self.err(Code::E108, "empty `switch` yields no value", span)),
        }
    }

    pub(super) fn lower_pattern(
        &mut self,
        p: &'ast A::Pattern,
        scrut_source: Local,
        scrut_ty: &LirType,
    ) -> Result<SwitchPat, Diagnostic> {
        match p {
            A::Pattern::Literal(e) => match &e.node {
                A::Expr::Int(v) => Ok(SwitchPat::Int(*v)),
                A::Expr::UInt(v) => i64::try_from(*v).map(SwitchPat::Int).map_err(|_| {
                    self.err(
                        Code::E306,
                        "case pattern exceeds signed 64-bit range",
                        e.span,
                    )
                }),
                _ => Err(self.err(Code::E108, "non-int `case` patterns pending", e.span)),
            },
            A::Pattern::Range { lo, hi, inclusive } => {
                let bound_i64 = |e: &A::Expr| match e {
                    A::Expr::Int(v) => Some(*v),
                    A::Expr::UInt(v) => i64::try_from(*v).ok(),
                    _ => None,
                };
                let is_int_bound = |e: &A::Expr| matches!(e, A::Expr::Int(_) | A::Expr::UInt(_));
                let (a, b) = match (bound_i64(&lo.node), bound_i64(&hi.node)) {
                    (Some(a), Some(b)) => (a, b),
                    _ if is_int_bound(&lo.node) && is_int_bound(&hi.node) => {
                        return Err(self.err(
                            Code::E306,
                            "range case bounds exceed signed 64-bit range",
                            lo.span,
                        ));
                    }
                    _ => {
                        return Err(self.err(Code::E108, "range `case` needs int bounds", lo.span));
                    }
                };
                Ok(SwitchPat::Range {
                    lo: a,
                    hi: b,
                    inclusive: *inclusive,
                })
            }
            A::Pattern::Is(t) => {
                let tag = t
                    .path
                    .last()
                    .map(|s| s.rsplit('.').next().unwrap_or(s).to_string())
                    .unwrap_or_default();
                let target = A::Type {
                    path: vec![tag.clone().into()],
                    args: Vec::new(),
                    nullable: false,
                    fn_sig: None,
                    tuple: Vec::new(),
                    union: Vec::new(),                };
                let target = resolve_ty(self.module, &target);
                match crate::instr::resolve_is(self.module, scrut_ty, &target) {
                    Ok(check) => Ok(SwitchPat::Is {
                        tag: tag.into(),
                        source: scrut_source,
                        check,
                    }),
                    Err(msg) => Err(self.err(Code::E108, msg, Span { start: 0, end: 0 })),
                }
            }
            A::Pattern::Enum { path, args } => {
                let vname = path.last().ok_or_else(|| {
                    self.err(Code::E108, "empty enum pattern", Span { start: 0, end: 0 })
                })?;
                let typed = self.variant_of_path_typed(path, scrut_ty);
                let resolved = typed
                    .filter(|(enu, vi)| {
                        self.module.enums[*enu].variants[*vi].payload.len() == args.len()
                    })
                    .or_else(|| self.variant_of_path_with_arity(path, args.len()))
                    .or(typed);
                let (enu, vi) = resolved.ok_or_else(|| {
                    if path.len() > 1 {
                        if let Some((oenu, _)) = self.variant_of(vname) {
                            let owner = short_name(&self.module.enums[oenu].name).to_string();
                            return self.err(
                                Code::E108,
                                format!(
                                    "variant `{vname}` belongs to `{owner}`, not `{}`",
                                    short_name(&path[path.len() - 2])
                                ),
                                Span { start: 0, end: 0 },
                            );
                        }
                    }
                    self.unknown_variant(&vname, Span { start: 0, end: 0 })
                })?;
                let want = self.module.enums[enu].variants[vi].payload.len();
                if args.len() != want {
                    return Err(self.err(
                        Code::E108,
                        format!(
                            "variant `{vname}` binds {want} payloads, got {}",
                            args.len()
                        ),
                        Span { start: 0, end: 0 },
                    ));
                }
                for a in args {
                    match a {
                        A::Pattern::Literal(e) => match &e.node {
                            A::Expr::Ident(_) => {}
                            _ => {
                                return Err(self.err(
                                    Code::E108,
                                    "nested enum patterns pending",
                                    e.span,
                                ));
                            }
                        },
                        _ => {
                            return Err(self.err(
                                Code::E108,
                                "nested enum patterns pending",
                                Span { start: 0, end: 0 },
                            ));
                        }
                    }
                }
                Ok(SwitchPat::Enum { enu, variant: vi })
            }
            A::Pattern::Wildcard => Err(self.err(
                Code::E108,
                "wildcard patterns pending",
                Span { start: 0, end: 0 },
            )),
        }
    }
}
