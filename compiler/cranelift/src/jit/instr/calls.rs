use super::*;

impl<M: Module> FnLower<'_, M> {
    pub(super) fn trap_if_null(
        &mut self,
        b: &mut FunctionBuilder<'_>,
        span: diagnostics::Span,
        msg: &str,
        recv: cranelift_codegen::ir::Value,
    ) -> Result<(), String> {
        use cranelift_codegen::ir::condcodes::IntCC;
        let is_null = b.ins().icmp_imm_s(IntCC::Equal, recv, 0);
        let trap_bb = b.create_block();
        let ok_bb = b.create_block();
        b.ins().brif(is_null, trap_bb, &[], ok_bb, &[]);
        b.switch_to_block(trap_bb);
        let callee = self.module.declare_func_in_func(self.fatal_span, &mut b.func);
        let m = self.str_addr(b, msg)?;
        let start = b.ins().iconst(types::I64, span.start as i64);
        let end = b.ins().iconst(types::I64, span.end as i64);
        b.ins().call(callee, &[m, start, end]);
        let rs = self.ret_zeros(b);
        b.ins().return_(&rs);
        b.switch_to_block(ok_bb);
        b.seal_block(trap_bb);
        b.seal_block(ok_bb);
        Ok(())
    }

    pub(super) fn lower_concat(&mut self, b: &mut FunctionBuilder<'_>, ins: &Instr) -> Result<(), String> {
        let Instr::Concat { dst, lhs, rhs , ..} = ins else {
            return Err("unreachable".to_string());
        };
                let callee = self.module.declare_func_in_func(self.concat, &mut b.func);
                let a = self.val(b, *lhs);
                let c = self.val(b, *rhs);
                let inst = b.ins().call(callee, &[a, c]);
                let v = b.inst_results(inst)[0];
                self.set(b, *dst, v)?;
                self.own(*dst);
        Ok(())
    }

    pub(super) fn lower_to_str(&mut self, b: &mut FunctionBuilder<'_>, ins: &Instr) -> Result<(), String> {
        let Instr::ToStr { dst, src , ..} = ins else {
            return Err("unreachable".to_string());
        };
                match self.ftypes.get(*src as usize) {
                    Some(LirType::Any) => {
                        let callee = self.module.declare_func_in_func(self.any_to_str, &mut b.func);
                        let v = self.val(b, *src);
                        let inst = b.ins().call(callee, &[v]);
                        let r = b.inst_results(inst)[0];
                        self.set(b, *dst, r)?;
                        self.own(*dst);
                    }
                    Some(LirType::U64) => {
                        let callee = self.module.declare_func_in_func(self.uint_to_str, &mut b.func);
                        let v = self.val(b, *src);
                        let inst = b.ins().call(callee, &[v]);
                        let r = b.inst_results(inst)[0];
                        self.set(b, *dst, r)?;
                        self.own(*dst);
                    }
                    Some(LirType::I64) | Some(LirType::I8) => {
                        let callee = self.module.declare_func_in_func(self.int_to_str, &mut b.func);
                        let v = self.val(b, *src);
                        let inst = b.ins().call(callee, &[v]);
                        let r = b.inst_results(inst)[0];
                        self.set(b, *dst, r)?;
                        self.own(*dst);
                    }
                    Some(LirType::F64(_)) => {
                        let callee = self.module.declare_func_in_func(self.float_to_str, &mut b.func);
                        let v = self.val(b, *src);
                        let inst = b.ins().call(callee, &[v]);
                        let r = b.inst_results(inst)[0];
                        self.set(b, *dst, r)?;
                        self.own(*dst);
                    }
                    Some(LirType::F32(_)) => {
                        let callee = self.module.declare_func_in_func(self.float32_to_str, &mut b.func);
                        let v = self.val(b, *src);
                        let inst = b.ins().call(callee, &[v]);
                        let r = b.inst_results(inst)[0];
                        self.set(b, *dst, r)?;
                        self.own(*dst);
                    }
                    _ => return Err("tostr of non-scalar".to_string()),
                }
        Ok(())
    }

    pub(super) fn lower_call(&mut self, b: &mut FunctionBuilder<'_>, ins: &Instr) -> Result<(), String> {
        let Instr::Call(call) = ins else {
            return Err("unreachable".to_string());
        };
        let dsts = &call.dsts;
        let target = &call.target;
        let args = &call.args;
        let err = &call.err;
        let span = &call.span;
                let dst = dsts.first();
                let mut hot_slot: Option<FunctionSlotId> = None;
                let mut fn_idx: Option<usize> = None;
                let (id, release_args) = match target {
                    CallTarget::Fn(lid) => {
                        fn_idx = Some(*lid);
                        let name = &self.lir.functions[*lid].name;
                        if let Some(slots) = self.hot_slots {
                            hot_slot = slots.get(&**name).copied();
                        }
                        for a in args.iter() {
                            if matches!(self.ftypes.get(*a as usize), Some(LirType::Any)) {
                                let v = self.val(b, *a);
                                self.any_retain_val(b, v);
                            }
                        }
                        (
                            *self.ids.get(&**name).ok_or("unknown callee")?,
                            !lir::temp_sweep::callee_may_consume(self.lir, *lid),
                        )
                    }
                    CallTarget::Builtin(n) if &**n == "__rnx_crypto_random_u64" => {
                        let callee = self.module.declare_func_in_func(self.crypto_random, &mut b.func);
                        let inst = b.ins().call(callee, &[]);
                        let r = b.inst_results(inst)[0];
                        if let Some(d) = dst {
                            self.set(b, *d, r)?;
                        }
                        return Ok(());
                    }
                    CallTarget::Builtin(n)
                        if n.starts_with("__rnx_crypto_aes")
                            || n.starts_with("__rnx_crypto_ed25519") =>
                    {
                        let sym = format!("rnx_{}", &n[6..]);
                        let fid = *self.bytes_fns.get(&sym).ok_or_else(|| {
                            format!("cranelift subset: missing runtime `{sym}`")
                        })?;
                        let callee = self.module.declare_func_in_func(fid, &mut b.func);
                        let argv: Vec<_> = args.iter().map(|a| self.val(b, *a)).collect();
                        if dst.is_none() {
                            b.ins().call(callee, &argv);
                            return Ok(());
                        }
                        let inst = b.ins().call(callee, &argv);
                        let r = b.inst_results(inst)[0];
                        if let Some(d) = dst {
                            self.set(b, *d, r)?;
                        }
                        return Ok(());
                    }
                    CallTarget::Builtin(n) if &**n == "__rnx_prng_seed" => {
                        let callee = self.module.declare_func_in_func(self.prng_seed, &mut b.func);
                        let argv: Vec<_> = args.iter().map(|a| self.val(b, *a)).collect();
                        b.ins().call(callee, &argv);
                        return Ok(());
                    }
                    CallTarget::Builtin(n) if &**n == "__rnx_prng_next" => {
                        let callee = self.module.declare_func_in_func(self.prng_next, &mut b.func);
                        let argv: Vec<_> = args.iter().map(|a| self.val(b, *a)).collect();
                        let inst = b.ins().call(callee, &argv);
                        let r = b.inst_results(inst)[0];
                        if let Some(d) = dst {
                            self.set(b, *d, r)?;
                        }
                        return Ok(());
                    }
                    CallTarget::Builtin(n) if &**n == "__rnx_file_open" => {
                        let callee = self.module.declare_func_in_func(self.file_open, &mut b.func);
                        let argv: Vec<_> = args.iter().map(|a| self.val(b, *a)).collect();
                        let inst = b.ins().call(callee, &argv);
                        let r = b.inst_results(inst)[0];
                        if let Some(d) = dst {
                            self.set(b, *d, r)?;
                        }
                        return Ok(());
                    }
                    CallTarget::Builtin(n) if &**n == "__rnx_file_close" || &**n == "__rnx_file_flush" => {
                        let fid = if &**n == "__rnx_file_close" { self.file_close } else { self.file_flush };
                        let callee = self.module.declare_func_in_func(fid, &mut b.func);
                        let argv: Vec<_> = args.iter().map(|a| self.val(b, *a)).collect();
                        b.ins().call(callee, &argv);
                        return Ok(());
                    }
                    CallTarget::Builtin(n) if &**n == "__rnx_file_seek" => {
                        let callee = self.module.declare_func_in_func(self.file_seek, &mut b.func);
                        let argv: Vec<_> = args.iter().map(|a| self.val(b, *a)).collect();
                        let inst = b.ins().call(callee, &argv);
                        let r = b.inst_results(inst)[0];
                        if let Some(d) = dst {
                            self.set(b, *d, r)?;
                        }
                        return Ok(());
                    }
                    CallTarget::Builtin(n) if &**n == "__rnx_file_tell" => {
                        let callee = self.module.declare_func_in_func(self.file_tell, &mut b.func);
                        let argv: Vec<_> = args.iter().map(|a| self.val(b, *a)).collect();
                        let inst = b.ins().call(callee, &argv);
                        let r = b.inst_results(inst)[0];
                        if let Some(d) = dst {
                            self.set(b, *d, r)?;
                        }
                        return Ok(());
                    }
                    CallTarget::Builtin(n) if &**n == "__rnx_file_from_handle" => {
                        let callee = self.module.declare_func_in_func(self.file_from_handle, &mut b.func);
                        let argv: Vec<_> = args.iter().map(|a| self.val(b, *a)).collect();
                        let inst = b.ins().call(callee, &argv);
                        let r = b.inst_results(inst)[0];
                        if let Some(d) = dst {
                            self.set(b, *d, r)?;
                        }
                        return Ok(());
                    }
                    CallTarget::Builtin(n) if &**n == "__rnx_io_is_tty" => {
                        let callee = self.module.declare_func_in_func(self.io_is_tty, &mut b.func);
                        let argv: Vec<_> = args.iter().map(|a| self.val(b, *a)).collect();
                        let inst = b.ins().call(callee, &argv);
                        let r8 = b.inst_results(inst)[0];
                        let r = b.ins().uextend(types::I64, r8);
                        if let Some(d) = dst {
                            self.set(b, *d, r)?;
                        }
                        return Ok(());
                    }
                    CallTarget::Builtin(n) if &**n == "__rnx_env_has" => {
                        let callee = self.module.declare_func_in_func(self.env_has, &mut b.func);
                        let argv: Vec<_> = args.iter().map(|a| self.val(b, *a)).collect();
                        let inst = b.ins().call(callee, &argv);
                        let r8 = b.inst_results(inst)[0];
                        let r = b.ins().uextend(types::I64, r8);
                        if let Some(d) = dst {
                            self.set(b, *d, r)?;
                        }
                        return Ok(());
                    }
                    CallTarget::Builtin(n) if &**n == "__rnx_io_winsize" => {
                        let callee = self.module.declare_func_in_func(self.io_winsize, &mut b.func);
                        let inst = b.ins().call(callee, &[]);
                        let r = b.inst_results(inst)[0];
                        if let Some(d) = dst {
                            self.set(b, *d, r)?;
                            self.own(*d);
                        }
                        return Ok(());
                    }
                    CallTarget::Builtin(n) if &**n == "__rnx_io_read_line" => {
                        let callee = self.module.declare_func_in_func(self.io_read_line, &mut b.func);
                        let inst = b.ins().call(callee, &[]);
                        let r = b.inst_results(inst)[0];
                        if let Some(d) = dst {
                            self.set(b, *d, r)?;
                            self.own(*d);
                        }
                        return Ok(());
                    }
                    CallTarget::Builtin(n) if &**n == "__rnx_io_warn_missing_arg" => {
                        let fid = *self.bytes_fns.get("rnx_io_warn_missing_arg").ok_or_else(|| {
                            "cranelift subset: missing runtime `rnx_io_warn_missing_arg`".to_string()
                        })?;
                        let callee = self.module.declare_func_in_func(fid, &mut b.func);
                        b.ins().call(callee, &[]);
                        return Ok(());
                    }
                    CallTarget::Builtin(n) if &**n == "__rnx_io_set_raw" => {
                        let callee = self.module.declare_func_in_func(self.io_set_raw, &mut b.func);
                        let argv: Vec<_> = args.iter().map(|a| self.val(b, *a)).collect();
                        let inst = b.ins().call(callee, &argv);
                        let r = b.inst_results(inst)[0];
                        if let Some(d) = dst {
                            self.set(b, *d, r)?;
                            self.own(*d);
                        }
                        return Ok(());
                    }
                    CallTarget::Builtin(n)
                        if n.starts_with("__rnx_gmap_") =>                    {
                        let sym = format!("rnx_{}", &n[6..]);
                        let fid = *self.bytes_fns.get(&sym).ok_or_else(|| {
                            format!("cranelift subset: missing runtime `{sym}`")
                        })?;
                        let callee = self.module.declare_func_in_func(fid, &mut b.func);
                        let argv: Vec<_> = args.iter().map(|a| self.val(b, *a)).collect();
                        if dst.is_none() {
                            b.ins().call(callee, &argv);
                            return Ok(());
                        }
                        let inst = b.ins().call(callee, &argv);
                        let r = b.inst_results(inst)[0];
                        if let Some(d) = dst {
                            if sym == "rnx_gmap_has" || sym == "rnx_gmap_delete" {
                                let w = b.ins().uextend(types::I64, r);
                                self.set(b, *d, w)?;
                            } else {
                                self.set(b, *d, r)?;
                                if sym == "rnx_gmap_keys" || sym == "rnx_gmap_values" {
                                    self.own(*d);
                                }
                            }
                        }
                        return Ok(());
                    }
                    CallTarget::Builtin(n) if &**n == "__rnx_arena_generation" => {
                        let fid = *self.bytes_fns.get("rnx_arena_generation").ok_or_else(|| {
                            "cranelift subset: missing runtime `rnx_arena_generation`".to_string()
                        })?;
                        let callee = self.module.declare_func_in_func(fid, &mut b.func);
                        let argv0 = self.val(b, args[0]);
                        let inst = b.ins().call(callee, &[argv0]);
                        let r = b.inst_results(inst)[0];
                        let wide = b.ins().uextend(types::I64, r);
                        if let Some(d) = dst {
                            self.set(b, *d, wide)?;
                        }
                        return Ok(());
                    }
                    CallTarget::Builtin(n) if n.starts_with("__rnx_arena_") => {
                        if &**n == "__rnx_arena_install_global" {
                            let set_fid = *self.bytes_fns.get("rnx_set_allocator").ok_or_else(|| {
                                "cranelift subset: missing runtime `rnx_set_allocator`".to_string()
                            })?;
                            let alloc_fid = *self.bytes_fns.get("rnx_arena_alloc_fn").ok_or_else(|| {
                                "cranelift subset: missing runtime `rnx_arena_alloc_fn`".to_string()
                            })?;
                            let free_fid = *self.bytes_fns.get("rnx_arena_free_fn").ok_or_else(|| {
                                "cranelift subset: missing runtime `rnx_arena_free_fn`".to_string()
                            })?;
                            let set_callee = self.module.declare_func_in_func(set_fid, &mut b.func);
                            let alloc_ref = self.module.declare_func_in_func(alloc_fid, &mut b.func);
                            let free_ref = self.module.declare_func_in_func(free_fid, &mut b.func);
                            let alloc_addr = b.ins().func_addr(types::I64, alloc_ref);
                            let free_addr = b.ins().func_addr(types::I64, free_ref);
                            b.ins().call(set_callee, &[alloc_addr, free_addr]);
                            return Ok(());
                        }
                        let sym = format!("rnx_{}", &n[6..]);
                        let fid = *self.bytes_fns.get(&sym).ok_or_else(|| {
                            format!("cranelift subset: missing runtime `{sym}`")
                        })?;
                        let callee = self.module.declare_func_in_func(fid, &mut b.func);
                        let argv: Vec<_> = args.iter().map(|a| self.val(b, *a)).collect();
                        if dst.is_none() {
                            b.ins().call(callee, &argv);
                            return Ok(());
                        }
                        let inst = b.ins().call(callee, &argv);
                        let r = b.inst_results(inst)[0];
                        if let Some(d) = dst {
                            self.set(b, *d, r)?;
                        }
                        return Ok(());
                    }
                    CallTarget::Builtin(n)
                        if &**n == "__rnx_json_parse"
                            || &**n == "__rnx_json_parse_err"
                            || &**n == "__rnx_json_parse_typed"
                            || &**n == "__rnx_json_stringify"
                            || &**n == "__rnx_json_stringify_into"
                            || &**n == "__rnx_json_unwrap" =>
                    {
                        let sym = format!("rnx_{}", &n[6..]);
                        let fid = *self.bytes_fns.get(&sym).ok_or_else(|| {
                            format!("cranelift subset: missing runtime `{sym}`")
                        })?;
                        let callee = self.module.declare_func_in_func(fid, &mut b.func);
                        let argv: Vec<_> = args.iter().map(|a| self.val(b, *a)).collect();
                        if dst.is_none() {
                            b.ins().call(callee, &argv);
                            return Ok(());
                        }
                        let inst = b.ins().call(callee, &argv);
                        let r = b.inst_results(inst)[0];
                        if let Some(d) = dst {
                            self.set(b, *d, r)?;
                            if sym != "rnx_json_unwrap" {
                                self.own(*d);
                            }
                        }
                        return Ok(());
                    }
                    CallTarget::Builtin(n)
                        if &**n == "__rnx_dns_lookup_start"
                            || &**n == "__rnx_dns_lookup_wait"
                            || &**n == "__rnx_dns_lookup_get"
                            || &**n == "__rnx_dns_lookup_error" =>
                    {
                        let sym = format!("rnx_{}", &n[6..]);
                        let fid = *self.bytes_fns.get(&sym).ok_or_else(|| {
                            format!("cranelift subset: missing runtime `{sym}`")
                        })?;
                        let callee = self.module.declare_func_in_func(fid, &mut b.func);
                        let argv: Vec<_> = args.iter().map(|a| self.val(b, *a)).collect();
                        if dst.is_none() {
                            b.ins().call(callee, &argv);
                            return Ok(());
                        }
                        let inst = b.ins().call(callee, &argv);
                        let r = b.inst_results(inst)[0];
                        if let Some(d) = dst {
                            self.set(b, *d, r)?;
                            if sym == "rnx_dns_lookup_get" || sym == "rnx_dns_lookup_error" {
                                self.own(*d);
                            }
                        }
                        return Ok(());
                    }
                    CallTarget::Builtin(n)
                        if n.starts_with("__rnx_bytes_")
                            || &**n == "__rnx_file_read_bytes"
                            || &**n == "__rnx_file_write_bytes"
                            || &**n == "__rnx_fs_read_bytes"
                            || &**n == "__rnx_fs_write_text"
                            || &**n == "__rnx_fs_write_bytes" =>
                    {
                        let sym = format!("rnx_{}", &n[6..]);
                        let fid = *self.bytes_fns.get(&sym).ok_or_else(|| {
                            format!("cranelift subset: missing runtime `{sym}`")
                        })?;
                        let callee = self.module.declare_func_in_func(fid, &mut b.func);
                        let argv: Vec<_> = args.iter().map(|a| self.val(b, *a)).collect();
                        if dst.is_none() {
                            b.ins().call(callee, &argv);
                            return Ok(());
                        }
                        let inst = b.ins().call(callee, &argv);
                        let r = b.inst_results(inst)[0];
                        if let Some(d) = dst {
                            self.set(b, *d, r)?;
                            if sym == "rnx_bytes_read_string" || sym == "rnx_bytes_to_array" {
                                self.own(*d);
                                if sym == "rnx_bytes_to_array"
                                    && let Some(LirType::Array(inner)) = self.ftypes.get(*d as usize).cloned()
                                {
                                    self.track_array(b, r, &inner)?;
                                }
                            }
                        }
                        return Ok(());
                    }
                    CallTarget::Builtin(n)
                        if n.starts_with("__rnx_regex_") =>
                    {
                        let sym = format!("rnx_{}", &n[6..]);
                        let fid = *self.bytes_fns.get(&sym).ok_or_else(|| {
                            format!("cranelift subset: missing runtime `{sym}`")
                        })?;
                        let callee = self.module.declare_func_in_func(fid, &mut b.func);
                        let argv: Vec<_> = args.iter().map(|a| self.val(b, *a)).collect();
                        if dst.is_none() {
                            b.ins().call(callee, &argv);
                            return Ok(());
                        }
                        let inst = b.ins().call(callee, &argv);
                        let r = b.inst_results(inst)[0];
                        if let Some(d) = dst {
                            if sym == "rnx_regex_is_match" {
                                let w = b.ins().uextend(types::I64, r);
                                self.set(b, *d, w)?;
                            } else {
                                self.set(b, *d, r)?;
                                if matches!(
                                    sym.as_str(),
                                    "rnx_regex_error"
                                        | "rnx_regex_escape"
                                        | "rnx_regex_group_names"
                                        | "rnx_regex_captures_spans"
                                        | "rnx_regex_capture_texts"
                                        | "rnx_regex_replace"
                                        | "rnx_regex_split"
                                ) {
                                    self.own(*d);
                                }
                            }
                        }
                        return Ok(());
                    }
                    CallTarget::Builtin(n) if &**n == "__rnx_file_read_text" => {
                        let callee = self.module.declare_func_in_func(self.file_read, &mut b.func);
                        let argv: Vec<_> = args.iter().map(|a| self.val(b, *a)).collect();
                        let inst = b.ins().call(callee, &argv);
                        let r = b.inst_results(inst)[0];
                        if let Some(d) = dst {
                            self.set(b, *d, r)?;
                            self.own(*d);
                        }
                        return Ok(());
                    }
                    CallTarget::Builtin(n)
                        if &**n == "__rnx_string_len"
                            || &**n == "__rnx_string_slice"
                            || &**n == "__rnx_string_index_of" || &**n == "__rnx_string_index_of_from"
                            || &**n == "__rnx_string_trim"
                            || &**n == "__rnx_string_concat"
                            || &**n == "__rnx_string_split"
                            || &**n == "__rnx_int_to_str"
                            || &**n == "__rnx_uint_to_str"
                            || &**n == "__rnx_float_to_str"
                            || &**n == "__rnx_float32_to_str"
                            || &**n == "__rnx_bool_to_str"
                            || &**n == "__rnx_string_char_code_at"
                            || &**n == "__rnx_string_from_char_code" =>
                    {
                        let fid = match &**n {
                            "__rnx_string_len" => self.string_len,
                            "__rnx_string_slice" => self.string_slice,
                            "__rnx_string_index_of" => self.string_index_of,
                            "__rnx_string_index_of_from" => self.string_index_of_from,
                            "__rnx_string_trim" => self.string_trim,
                            "__rnx_string_concat" => self.string_concat,
                            "__rnx_string_split" => self.string_split,
                            "__rnx_string_from_char_code" => self.string_from_char_code,
                            "__rnx_int_to_str" => self.int_to_str,
                            "__rnx_uint_to_str" => self.uint_to_str,
                            "__rnx_float_to_str" => self.float_to_str,
                            "__rnx_float32_to_str" => self.float32_to_str,
                            "__rnx_bool_to_str" => self.bool_to_str,
                            _ => self.string_char_code_at,
                        };
                        let recv_idxs: &[usize] = match &**n {
                            "__rnx_string_concat" | "__rnx_string_split" | "__rnx_string_index_of" => &[0, 1],
                            "__rnx_string_index_of_from" => &[0, 1],
                            "__rnx_string_len" | "__rnx_string_slice" | "__rnx_string_trim"
                            | "__rnx_string_char_code_at" => &[0],
                            _ => &[],
                        };
                        for i in recv_idxs {
                            if let Some(a) = args.get(*i) {
                                let recv = self.val(b, *a);
                                self.trap_if_null(b, *span, "got null or a value of the wrong type", recv)?;
                            }
                        }
                        let owns = matches!(
                            &**n,
                            "__rnx_string_slice"
                                | "__rnx_string_trim"
                                | "__rnx_string_concat"
                                | "__rnx_string_split"
                                | "__rnx_string_from_char_code"
                                | "__rnx_int_to_str"
                                | "__rnx_uint_to_str"
                                | "__rnx_float_to_str"
                                | "__rnx_float32_to_str"
                                | "__rnx_bool_to_str"
                        );
                        let callee = self.module.declare_func_in_func(fid, &mut b.func);
                        let argv: Vec<_> = args.iter().map(|a| self.val(b, *a)).collect();
                        let inst = b.ins().call(callee, &argv);
                        let r = b.inst_results(inst)[0];
                        if let Some(d) = dst {
                            self.set(b, *d, r)?;
                            if owns {
                                self.own(*d);
                            }
                        }
                        return Ok(());
                    }
                    CallTarget::Builtin(n)
                        if &**n == "__rnx_pool_new" =>
                    {
                        let callee = self.module.declare_func_in_func(self.pool_new, &mut b.func);
                        let argv: Vec<_> = args.iter().map(|a| self.val(b, *a)).collect();
                        let inst = b.ins().call(callee, &argv);
                        let r = b.inst_results(inst)[0];
                        if let Some(d) = dst {
                            self.set(b, *d, r)?;
                        }
                        return Ok(());
                    }
                    CallTarget::Builtin(n)
                        if &**n == "__rnx_thread_join_val"
                            || &**n == "__rnx_task_await_val" =>
                    {
                        let fid = if &**n == "__rnx_thread_join_val" {
                            self.join_val
                        } else {
                            self.task_val
                        };
                        let callee = self.module.declare_func_in_func(fid, &mut b.func);
                        let argv: Vec<_> = args.iter().map(|a| self.val(b, *a)).collect();
                        let inst = b.ins().call(callee, &argv);
                        let r = b.inst_results(inst)[0];
                        if let Some(d) = dst {
                            self.set(b, *d, r)?;
                            if matches!(self.ftypes.get(*d as usize), Some(LirType::Any)) {
                                self.own(*d);
                            }
                        }
                        return Ok(());
                    }
                    CallTarget::Builtin(n)
                        if &**n == "__rnx_thread_join_err"
                            || &**n == "__rnx_task_await_err" =>
                    {
                        let fid = if &**n == "__rnx_thread_join_err" {
                            self.join_err
                        } else {
                            self.task_err
                        };
                        let callee = self.module.declare_func_in_func(fid, &mut b.func);
                        let argv: Vec<_> = args.iter().map(|a| self.val(b, *a)).collect();
                        let inst = b.ins().call(callee, &argv);
                        let r = b.inst_results(inst)[0];
                        if let Some(d) = dst {
                            self.set(b, *d, r)?;
                            self.own(*d);
                        }
                        return Ok(());
                    }
                    CallTarget::Builtin(n) if &**n == "__rnx_array_pop" => {
                        if let Some(a) = args.first() {
                            let recv = self.val(b, *a);
                            self.trap_if_null(b, *span, "got null or a value of the wrong type", recv)?;
                        }
                        let callee = self.module.declare_func_in_func(self.array_pop_fn, &mut b.func);
                        let argv: Vec<_> = args.iter().map(|a| self.val(b, *a)).collect();
                        let inst = b.ins().call(callee, &argv);
                        let r = b.inst_results(inst)[0];
                        if let Some(d) = dst {
                            self.set(b, *d, r)?;
                            if matches!(
                                self.ftypes.get(*d as usize),
                                Some(LirType::Str)
                                    | Some(LirType::Obj(_))
                                    | Some(LirType::Array(_))
                                    | Some(LirType::Enum(_))
                                    | Some(LirType::Any)
                                    | Some(LirType::Closure)
                                    | Some(LirType::Error)
                            ) {
                                self.own(*d);
                            }
                        }
                        return Ok(());
                    }
                    CallTarget::Builtin(n) if &**n == "__rnx_array_len" => {
                        if let Some(a) = args.first() {
                            let recv = self.val(b, *a);
                            self.trap_if_null(b, *span, "got null or a value of the wrong type", recv)?;
                        }
                        let callee = self.module.declare_func_in_func(self.array_len, &mut b.func);
                        let argv: Vec<_> = args.iter().map(|a| self.val(b, *a)).collect();
                        let inst = b.ins().call(callee, &argv);
                        let r = b.inst_results(inst)[0];
                        if let Some(d) = dst {
                            self.set(b, *d, r)?;
                        }
                        return Ok(());
                    }
                    CallTarget::Builtin(n) if &**n == "__rnx_any_box" => {
                        let callee = self.module.declare_func_in_func(self.any_box, &mut b.func);
                        let mut argv = Vec::with_capacity(args.len());
                        for a in args.iter() {
                            if matches!(self.ftypes.get(*a as usize), Some(LirType::F32(_))) {
                                let f = self.float_of(b, *a, types::F64)?;
                                argv.push(self.bits_of_f64(b, f));
                            } else {
                                argv.push(self.val(b, *a));
                            }
                        }
                        let inst = b.ins().call(callee, &argv);
                        let r = b.inst_results(inst)[0];
                        if let Some(d) = dst {
                            self.set(b, *d, r)?;
                            if matches!(self.ftypes.get(*d as usize), Some(LirType::Any)) {
                                self.own(*d);
                            }
                        }
                        return Ok(());
                    }
                    CallTarget::Builtin(n) if &**n == "__rnx_any_unbox" || &**n == "__rnx_any_unbox_heap" => {
                        let fid = if &**n == "__rnx_any_unbox_heap" { self.any_unbox_heap } else { self.any_unbox };
                        let callee = self.module.declare_func_in_func(fid, &mut b.func);
                        let argv: Vec<_> = args.iter().map(|a| self.val(b, *a)).collect();
                        let inst = b.ins().call(callee, &argv);
                        let r = b.inst_results(inst)[0];
                        if let Some(d) = dst {
                            self.set(b, *d, r)?;
                        }
                        return Ok(());
                    }
                    CallTarget::Builtin(n) if &**n == "__rnx_any_retain" => {
                        let callee = self.module.declare_func_in_func(self.any_retain, &mut b.func);
                        let argv: Vec<_> = args.iter().map(|a| self.val(b, *a)).collect();
                        b.ins().call(callee, &argv);
                        return Ok(());
                    }
                    CallTarget::Builtin(n) if &**n == "__rnx_any_release_box" => {
                        let callee = self.module.declare_func_in_func(self.any_release_box, &mut b.func);
                        let argv: Vec<_> = args.iter().map(|a| self.val(b, *a)).collect();
                        b.ins().call(callee, &argv);
                        for a in args.iter() {
                            self.owned.remove(a);
                            self.ever_owned.remove(a);
                            self.ever_union.remove(a);
                        }
                        return Ok(());
                    }
                    CallTarget::Builtin(n)
                        if &**n == "__rnx_any_tag" || &**n == "__rnx_obj_class" =>
                    {
                        let fid = if &**n == "__rnx_any_tag" { self.any_tag } else { self.obj_class };
                        let callee = self.module.declare_func_in_func(fid, &mut b.func);
                        let argv: Vec<_> = args.iter().map(|a| self.val(b, *a)).collect();
                        let inst = b.ins().call(callee, &argv);
                        let r = b.inst_results(inst)[0];
                        if let Some(d) = dst {
                            self.set(b, *d, r)?;
                        }
                        return Ok(());
                    }
                    CallTarget::Builtin(n) if &**n == "__rnx_note_type" => {
                        let callee = self.module.declare_func_in_func(self.note_type, &mut b.func);
                        let argv: Vec<_> = args.iter().map(|a| self.val(b, *a)).collect();
                        b.ins().call(callee, &argv);
                        return Ok(());
                    }
                    CallTarget::Builtin(n)
                        if &**n == "__rnx_async_reject" || &**n == "__rnx_error_take_last" =>
                    {
                        let fid = *self
                            .ids
                            .get(&**n)
                            .ok_or("unknown async reject builtin")?;
                        let callee = self.module.declare_func_in_func(fid, &mut b.func);
                        let argv: Vec<_> = args.iter().map(|a| self.val(b, *a)).collect();
                        let inst = b.ins().call(callee, &argv);
                        let result = b.inst_results(inst)[0];
                        if let Some(d) = dst {
                            self.set(b, *d, result)?;
                        }
                        return Ok(());
                    }
                    CallTarget::Builtin(n) if n.starts_with("__rnx_error_record_") => {
                        let fid = *self
                            .ids
                            .get(&**n)
                            .ok_or("unknown error record builtin")?;
                        let callee = self.module.declare_func_in_func(fid, &mut b.func);
                        let argv: Vec<_> = args.iter().map(|a| self.val(b, *a)).collect();
                        let inst = b.ins().call(callee, &argv);
                        let result = b.inst_results(inst)[0];
                        if let Some(d) = dst {
                            self.set(b, *d, result)?;
                        }
                        return Ok(());
                    }
                    CallTarget::Builtin(n)
                        if &**n == "__rnx_error_class" || &**n == "__rnx_error_unbox" =>
                    {
                        let fid = if &**n == "__rnx_error_class" { self.error_class } else { self.error_unbox };
                        let callee = self.module.declare_func_in_func(fid, &mut b.func);
                        let argv: Vec<_> = args.iter().map(|a| self.val(b, *a)).collect();
                        let inst = b.ins().call(callee, &argv);
                        let r = b.inst_results(inst)[0];
                        if let Some(d) = dst {
                            self.set(b, *d, r)?;
                        }
                        return Ok(());
                    }
                    CallTarget::Builtin(n) if &**n == "__rnx_error_str" => {
                        let callee = self.module.declare_func_in_func(self.error_str, &mut b.func);
                        let argv: Vec<_> = args.iter().map(|a| self.val(b, *a)).collect();
                        let inst = b.ins().call(callee, &argv);
                        let r = b.inst_results(inst)[0];
                        if let Some(d) = dst {
                            self.set(b, *d, r)?;
                        }
                        return Ok(());
                    }
                    CallTarget::Builtin(n)
                        if &**n == "__rnx_error_release" || &**n == "__rnx_error_set" =>
                    {
                        let fid = if &**n == "__rnx_error_release" { self.error_release } else { self.error_set };
                        let callee = self.module.declare_func_in_func(fid, &mut b.func);
                        let argv: Vec<_> = args.iter().map(|a| self.val(b, *a)).collect();
                        b.ins().call(callee, &argv);
                        return Ok(());
                    }
                    CallTarget::Builtin(n)
                        if &**n == "__rnx_type_name" || &**n == "__rnx_typeof_any" =>
                    {
                        let fid = if &**n == "__rnx_type_name" { self.type_name } else { self.typeof_any };
                        let callee = self.module.declare_func_in_func(fid, &mut b.func);
                        let argv: Vec<_> = args.iter().map(|a| self.val(b, *a)).collect();
                        let inst = b.ins().call(callee, &argv);
                        let r = b.inst_results(inst)[0];
                        if let Some(d) = dst {
                            self.set(b, *d, r)?;
                            self.own(*d);
                        }
                        return Ok(());
                    }
                    CallTarget::Builtin(n) if &**n == "__rnx_io_pretty" => {
                        let callee = self.module.declare_func_in_func(self.io_pretty, &mut b.func);
                        let argv: Vec<_> = args.iter().map(|a| self.val(b, *a)).collect();
                        let inst = b.ins().call(callee, &argv);
                        let r = b.inst_results(inst)[0];
                        if let Some(d) = dst {
                            self.set(b, *d, r)?;
                            self.own(*d);
                        }
                        return Ok(());
                    }
                    CallTarget::Builtin(n) if &**n == "__rnx_array_slice" => {
                        if let Some(a) = args.first() {
                            let recv = self.val(b, *a);
                            self.trap_if_null(b, *span, "got null or a value of the wrong type", recv)?;
                        }
                        let callee = self.module.declare_func_in_func(self.array_slice, &mut b.func);
                        let argv: Vec<_> = args.iter().map(|a| self.val(b, *a)).collect();
                        let inst = b.ins().call(callee, &argv);
                        let r = b.inst_results(inst)[0];
                        if let Some(d) = dst {
                            self.set(b, *d, r)?;
                            self.own(*d);
                        }
                        return Ok(());
                    }
                    CallTarget::Builtin(n) if &**n == "__rnx_file_write_text" => {
                        let callee = self.module.declare_func_in_func(self.file_write, &mut b.func);
                        let argv: Vec<_> = args.iter().map(|a| self.val(b, *a)).collect();
                        let inst = b.ins().call(callee, &argv);
                        let r = b.inst_results(inst)[0];
                        if let Some(d) = dst {
                            self.set(b, *d, r)?;
                        }
                        return Ok(());
                    }
                    CallTarget::Builtin(n) if &**n == "assert" => {
                        let callee = self.module.declare_func_in_func(self.test_assert, &mut b.func);
                        let argv: Vec<_> = args.iter().map(|a| self.val(b, *a)).collect();
                        b.ins().call(callee, &argv);
                        return Ok(());
                    }
                    CallTarget::Builtin(n) if &**n == "__testCheck" => {
                        let callee = self.module.declare_func_in_func(self.test_check, &mut b.func);
                        let inst = b.ins().call(callee, &[]);
                        let r8 = b.inst_results(inst)[0];
                        let r = b.ins().uextend(types::I64, r8);
                        if let Some(d) = dst {
                            self.set(b, *d, r)?;
                        }
                        return Ok(());
                    }
                    CallTarget::Builtin(n) if &**n == "__rnx_test_event" => {
                        let callee = self.module.declare_func_in_func(self.test_event, &mut b.func);
                        let argv: Vec<_> = args.iter().map(|a| self.val(b, *a)).collect();
                        b.ins().call(callee, &argv);
                        return Ok(());
                    }
                    CallTarget::Builtin(n) if &**n == "__rnx_path_exists" || &**n == "__rnx_path_remove" => {
                        let fid = if &**n == "__rnx_path_exists" { self.path_exists } else { self.path_remove };
                        let callee = self.module.declare_func_in_func(fid, &mut b.func);
                        let argv: Vec<_> = args.iter().map(|a| self.val(b, *a)).collect();
                        let inst = b.ins().call(callee, &argv);
                        let r8 = b.inst_results(inst)[0];
                        let r = b.ins().uextend(types::I64, r8);
                        if let Some(d) = dst {
                            self.set(b, *d, r)?;
                        }
                        return Ok(());
                    }
                    CallTarget::Builtin(n)
                        if &**n == "__rnx_fs_exists"
                            || &**n == "__rnx_fs_is_file"
                            || &**n == "__rnx_fs_is_dir"
                            || &**n == "__rnx_fs_remove"
                            || &**n == "__rnx_fs_remove_all" =>
                    {
                        let sym = format!("rnx_{}", &n[6..]);
                        let fid = *self.bytes_fns.get(&sym).ok_or_else(|| {
                            format!("cranelift subset: missing runtime `{sym}`")
                        })?;
                        let callee = self.module.declare_func_in_func(fid, &mut b.func);
                        let argv: Vec<_> = args.iter().map(|a| self.val(b, *a)).collect();
                        let inst = b.ins().call(callee, &argv);
                        let r8 = b.inst_results(inst)[0];
                        let r = b.ins().uextend(types::I64, r8);
                        if let Some(d) = dst {
                            self.set(b, *d, r)?;
                        }
                        return Ok(());
                    }
                    CallTarget::Builtin(n)
                        if &**n == "__rnx_fs_mmap"
                            || &**n == "__rnx_fs_mmap_anon"
                            || &**n == "__rnx_fs_mmap_addr"
                            || &**n == "__rnx_fs_mmap_len"
                            || &**n == "__rnx_file_lock"
                            || &**n == "__rnx_file_unlock" =>
                    {
                        let sym = format!("rnx_{}", &n[6..]);
                        let fid = *self.bytes_fns.get(&sym).ok_or_else(|| {
                            format!("cranelift subset: missing runtime `{sym}`")
                        })?;
                        let callee = self.module.declare_func_in_func(fid, &mut b.func);
                        let argv: Vec<_> = args.iter().map(|a| self.val(b, *a)).collect();
                        let inst = b.ins().call(callee, &argv);
                        let r = b.inst_results(inst)[0];
                        if let Some(d) = dst {
                            self.set(b, *d, r)?;
                        }
                        return Ok(());
                    }
                    CallTarget::Builtin(n)
                        if &**n == "__rnx_fs_mmap_close" || &**n == "__rnx_fs_mmap_flush" =>
                    {
                        let sym = format!("rnx_{}", &n[6..]);
                        let fid = *self.bytes_fns.get(&sym).ok_or_else(|| {
                            format!("cranelift subset: missing runtime `{sym}`")
                        })?;
                        let callee = self.module.declare_func_in_func(fid, &mut b.func);
                        let argv: Vec<_> = args.iter().map(|a| self.val(b, *a)).collect();
                        b.ins().call(callee, &argv);
                        return Ok(());
                    }
                    CallTarget::Builtin(n)
                        if &**n == "__rnx_fs_stat"
                            || &**n == "__rnx_fs_stat_err"
                            || &**n == "__rnx_file_read_text_err"
                            || &**n == "__rnx_fs_read_dir"
                            || &**n == "__rnx_fs_read_dir_err"
                            || &**n == "__rnx_fs_glob"
                            || &**n == "__rnx_fs_glob_err"
                            || &**n == "__rnx_fs_read_link"
                            || &**n == "__rnx_fs_read_link_err"
                            || &**n == "__rnx_fs_canonicalize"
                            || &**n == "__rnx_fs_canonicalize_err"
                            || &**n == "__rnx_file_lock_err"
                            || &**n == "__rnx_fs_remove_err"
                            || &**n == "__rnx_fs_remove_all_err"
                            || &**n == "__rnx_fs_mkdir_err"
                            || &**n == "__rnx_fs_copy_err"
                            || &**n == "__rnx_fs_move_err"
                            || &**n == "__rnx_fs_rename_err"
                            || &**n == "__rnx_fs_truncate_err"
                            || &**n == "__rnx_fs_chmod_err"
                            || &**n == "__rnx_fs_symlink_err"
                            || &**n == "__rnx_fs_fsync_err"
                            || &**n == "__rnx_fs_read_text"
                            || &**n == "__rnx_fs_read_text_err"
                            || &**n == "__rnx_fs_read_bytes_err"
                            || &**n == "__rnx_fs_write_text_err"
                            || &**n == "__rnx_fs_write_bytes_err"
                            || &**n == "__rnx_fs_mmap_err"
                            || &**n == "__rnx_fs_mmap_anon_err" =>
                    {
                        let sym = format!("rnx_{}", &n[6..]);
                        let fid = *self.bytes_fns.get(&sym).ok_or_else(|| {
                            format!("cranelift subset: missing runtime `{sym}`")
                        })?;
                        let callee = self.module.declare_func_in_func(fid, &mut b.func);
                        let argv: Vec<_> = args.iter().map(|a| self.val(b, *a)).collect();
                        if dst.is_none() {
                            b.ins().call(callee, &argv);
                            return Ok(());
                        }
                        let inst = b.ins().call(callee, &argv);
                        let r = b.inst_results(inst)[0];
                        if let Some(d) = dst {
                            self.set(b, *d, r)?;
                            self.own(*d);
                        }
                        return Ok(());
                    }
                    CallTarget::Builtin(n) if &**n == "__rnx_env_args_count" || &**n == "__rnx_env_cwd" || &**n == "__rnx_host_version" => {
                        let fid = if &**n == "__rnx_env_args_count" { self.env_count } else if &**n == "__rnx_env_cwd" { self.env_cwd } else { self.host_version };
                        let callee = self.module.declare_func_in_func(fid, &mut b.func);
                        let inst = b.ins().call(callee, &[]);
                        let r = b.inst_results(inst)[0];
                        if let Some(d) = dst {
                            self.set(b, *d, r)?;
                            if &**n != "__rnx_env_args_count" {
                                self.own(*d);
                            }
                        }
                        return Ok(());
                    }
                    CallTarget::Builtin(n) if &**n == "__rnx_env_args_get" || &**n == "__rnx_env_get" => {
                        let fid = if &**n == "__rnx_env_args_get" { self.env_args_get } else { self.env_get };
                        let callee = self.module.declare_func_in_func(fid, &mut b.func);
                        let argv: Vec<_> = args.iter().map(|a| self.val(b, *a)).collect();
                        let inst = b.ins().call(callee, &argv);
                        let r = b.inst_results(inst)[0];
                        if let Some(d) = dst {
                            self.set(b, *d, r)?;
                            self.own(*d);
                        }
                        return Ok(());
                    }
                    CallTarget::Builtin(n) if &**n == "__rnx_env_set" => {
                        let callee = self.module.declare_func_in_func(self.env_set, &mut b.func);
                        let argv: Vec<_> = args.iter().map(|a| self.val(b, *a)).collect();
                        b.ins().call(callee, &argv);
                        return Ok(());
                    }
                    CallTarget::Builtin(n) if &**n == "__rnx_env_exit" => {
                        let callee = self.module.declare_func_in_func(self.env_exit, &mut b.func);
                        let argv: Vec<_> = args.iter().map(|a| self.val(b, *a)).collect();
                        b.ins().call(callee, &argv);
                        return Ok(());
                    }
                    CallTarget::Builtin(n) if &**n == "__rnx_net_connect_start" || &**n == "__rnx_net_recv_or_wait" || &**n == "__rnx_net_send_or_wait" || &**n == "__rnx_net_send_buf" || &**n == "__rnx_net_recv_get" || &**n == "__rnx_net_listener_bind" || &**n == "__rnx_net_listener_bind_reuseport" || &**n == "__rnx_tls_connect_start" || &**n == "__rnx_tls_recv_or_wait" || &**n == "__rnx_tls_send_or_wait" || &**n == "__rnx_tls_recv_get" => {
                        let fid = if &**n == "__rnx_net_connect_start" { self.net_connect } else if &**n == "__rnx_net_recv_or_wait" { self.net_recv_wait } else if &**n == "__rnx_net_recv_get" { self.net_recv_get } else if &**n == "__rnx_net_send_buf" { self.net_send_buf } else if &**n == "__rnx_net_listener_bind" { self.net_listener_bind } else if &**n == "__rnx_net_listener_bind_reuseport" { self.net_listener_bind_reuseport } else if &**n == "__rnx_tls_connect_start" { self.tls_connect_start } else if &**n == "__rnx_tls_recv_or_wait" { self.tls_recv_wait } else if &**n == "__rnx_tls_recv_get" { self.tls_recv_get } else if &**n == "__rnx_tls_send_or_wait" { self.tls_send_wait } else { self.net_send_wait };
                        let callee = self.module.declare_func_in_func(fid, &mut b.func);
                        let argv: Vec<_> = args.iter().map(|a| self.val(b, *a)).collect();
                        let inst = b.ins().call(callee, &argv);
                        let r = b.inst_results(inst)[0];
                        if let Some(d) = dst {
                            self.set(b, *d, r)?;
                        }
                        return Ok(());
                    }
                    CallTarget::Builtin(n) if &**n == "__rnx_net_take_error" || &**n == "__rnx_net_connect_wait" || &**n == "__rnx_net_close" || &**n == "__rnx_net_listener_port" || &**n == "__rnx_net_listener_accept_start" || &**n == "__rnx_net_listener_accept_wait" || &**n == "__rnx_net_listener_close" || &**n == "__rnx_tls_handshake_start" || &**n == "__rnx_tls_handshake_wait" || &**n == "__rnx_tls_close" => {
                        let fid = if &**n == "__rnx_net_take_error" { self.net_take_error } else if &**n == "__rnx_net_connect_wait" { self.net_connect_wait } else if &**n == "__rnx_net_listener_port" { self.net_listener_port } else if &**n == "__rnx_net_listener_accept_start" { self.net_listener_accept_start } else if &**n == "__rnx_net_listener_accept_wait" { self.net_listener_accept_wait } else if &**n == "__rnx_net_listener_close" { self.net_listener_close } else if &**n == "__rnx_tls_handshake_start" { self.tls_handshake_start } else if &**n == "__rnx_tls_handshake_wait" { self.tls_handshake_wait } else if &**n == "__rnx_tls_close" { self.tls_close } else { self.net_close };
                        let callee = self.module.declare_func_in_func(fid, &mut b.func);
                        let argv: Vec<_> = args.iter().map(|a| self.val(b, *a)).collect();
                        let inst = b.ins().call(callee, &argv);
                        let r = b.inst_results(inst)[0];
                        if let Some(d) = dst {
                            self.set(b, *d, r)?;
                        }
                        return Ok(());
                    }
                    CallTarget::Builtin(n) if &**n == "__rnx_net_recv_array" => {
                        let callee = self.module.declare_func_in_func(self.net_recv_array, &mut b.func);
                        let argv: Vec<_> = args.iter().map(|a| self.val(b, *a)).collect();
                        let inst = b.ins().call(callee, &argv);
                        let r = b.inst_results(inst)[0];
                        if let Some(d) = dst {
                            self.set(b, *d, r)?;
                            let rc = self.module.declare_func_in_func(self.retain, &mut b.func);
                            b.ins().call(rc, &[r]);
                            self.own(*d);
                            if let Some(LirType::Array(inner)) = self.ftypes.get(*d as usize).cloned() {
                                self.track_array(b, r, &inner)?;
                            }
                        }
                        return Ok(());
                    }
                    CallTarget::Builtin(n) if &**n == "__rnx_net_error_text" || &**n == "__rnx_tls_error_text" => {
                        let fid = if &**n == "__rnx_net_error_text" { self.net_error_text } else { self.tls_error_text };
                        let callee = self.module.declare_func_in_func(fid, &mut b.func);
                        let argv: Vec<_> = args.iter().map(|a| self.val(b, *a)).collect();
                        let inst = b.ins().call(callee, &argv);
                        let r = b.inst_results(inst)[0];
                        if let Some(d) = dst {
                            self.set(b, *d, r)?;
                            self.own(*d);
                        }
                        return Ok(());
                    }
                    CallTarget::Builtin(n)
                        if &**n == "__rnx_process_pid"
                            || &**n == "__rnx_process_all_env_count"
                            || &**n == "__rnx_os_cpu_count"
                            || &**n == "__rnx_os_uptime"
                            || &**n == "__rnx_cpu_features"
                            || &**n == "__rnx_hw_enabled"
                            || &**n == "__rnx_rdtsc"
                            || &**n == "__rnx_cr3_read" =>
                    {
                        let fid = match &**n {
                            "__rnx_process_pid" => self.proc_pid,
                            "__rnx_process_all_env_count" => self.proc_all_env_count,
                            "__rnx_os_cpu_count" => self.os_cpu_count,
                            "__rnx_cpu_features" => self.cpu_features,
                            "__rnx_hw_enabled" => self.hw_enabled,
                            "__rnx_rdtsc" => self.rdtsc,
                            "__rnx_cr3_read" => self.cr3_read,
                            _ => self.os_uptime,
                        };
                        let callee = self.module.declare_func_in_func(fid, &mut b.func);
                        let inst = b.ins().call(callee, &[]);
                        let r = b.inst_results(inst)[0];
                        if let Some(d) = dst {
                            self.set(b, *d, r)?;
                        }
                        return Ok(());
                    }
                    CallTarget::Builtin(n) if &**n == "__rnx_set_global_allocator" => {
                        let mut pair: Vec<usize> = Vec::new();
                        if self.cur_func != usize::MAX {
                            for b in &self.lir.functions[self.cur_func].blocks {
                                for ins in &b.instrs {
                                    if let Instr::ClosureNew { dst: cdst, func, .. } = ins {
                                        if *cdst == args[0] || *cdst == args[1] {
                                            pair.push(*func);
                                        }
                                    }
                                }
                            }
                        }
                        if pair.len() != 2 {
                            return Err("__rnx_set_global_allocator args are not function names".to_string());
                        }
                        let set_fid = *self.bytes_fns.get("rnx_set_allocator").ok_or_else(|| {
                            "cranelift subset: missing runtime `rnx_set_allocator`".to_string()
                        })?;
                        let set_callee = self.module.declare_func_in_func(set_fid, &mut b.func);
                        let mut addrs = Vec::new();
                        for id in &pair {
                            let fname = self.lir.functions[*id].name.clone();
                            let fid = *self.ids.get(&*fname).ok_or("unknown global allocator fn".to_string())?;
                            let fr = self.module.declare_func_in_func(fid, &mut b.func);
                            addrs.push(b.ins().func_addr(types::I64, fr));
                        }
                        b.ins().call(set_callee, &[addrs[0], addrs[1]]);
                        return Ok(());
                    }
                    CallTarget::Builtin(n) if &**n == "__rnx_set_panic_handler" => {
                        let mut handler: Option<usize> = None;
                        if self.cur_func != usize::MAX {
                            for b in &self.lir.functions[self.cur_func].blocks {
                                for ins in &b.instrs {
                                    if let Instr::ClosureNew { dst: cdst, func, .. } = ins
                                        && *cdst == args[0]
                                    {
                                        handler = Some(*func);
                                    }
                                }
                            }
                        }
                        let handler = handler.ok_or("__rnx_set_panic_handler arg is not a function name")?;
                        let set_fid = *self.bytes_fns.get("rnx_set_panic_handler").ok_or_else(|| {
                            "cranelift subset: missing runtime `rnx_set_panic_handler`".to_string()
                        })?;
                        let set_callee = self.module.declare_func_in_func(set_fid, &mut b.func);
                        let hname = self.lir.functions[handler].name.clone();
                        let hid = *self.ids.get(&*hname).ok_or("unknown panic handler fn".to_string())?;
                        let fr = self.module.declare_func_in_func(hid, &mut b.func);
                        let addr = b.ins().func_addr(types::I64, fr);
                        b.ins().call(set_callee, &[addr]);
                        return Ok(());
                    }
                    CallTarget::Builtin(n) if &**n == "__rnx_hw_register_code" => {
                        let mut handler: Option<usize> = None;
                        if self.cur_func != usize::MAX {
                            for b in &self.lir.functions[self.cur_func].blocks {
                                for ins in &b.instrs {
                                    if let Instr::ClosureNew { dst: cdst, func, .. } = ins
                                        && *cdst == args[1]
                                    {
                                        handler = Some(*func);
                                    }
                                }
                            }
                        }
                        let handler = handler.ok_or("hw_register_code handler is not a function name")?;
                        let hname = &self.lir.functions[handler].name;
                        let hid = *self.ids.get(&**hname).ok_or("unknown hw handler")?;
                        let fr = self.module.declare_func_in_func(hid, &mut b.func);
                        let addr = b.ins().func_addr(types::I64, fr);
                        let fidv = self.val(b, args[0]);
                        let callee = self.module.declare_func_in_func(self.hw_register_code, &mut b.func);
                        b.ins().call(callee, &[fidv, addr]);
                        return Ok(());
                    }
                    CallTarget::Builtin(n)
                        if &**n == "__rnx_hw_enable"
                            || &**n == "__rnx_hw_disable"
                            || &**n == "__rnx_asm_wait"
                            || &**n == "__rnx_asm_pause"
                            || &**n == "__rnx_asm_barrier"
                            || &**n == "__rnx_asm_dsb"
                            || &**n == "__rnx_asm_dmb"
                            || &**n == "__rnx_asm_isb" =>
                    {
                        let fid = match &**n {
                            "__rnx_hw_enable" => self.hw_enable,
                            "__rnx_hw_disable" => self.hw_disable,
                            "__rnx_asm_wait" => self.asm_wait,
                            "__rnx_asm_pause" => self.asm_pause,
                            "__rnx_asm_dsb" => self.asm_dsb,
                            "__rnx_asm_dmb" => self.asm_dmb,
                            "__rnx_asm_isb" => self.asm_isb,
                            _ => self.asm_barrier,
                        };
                        let callee = self.module.declare_func_in_func(fid, &mut b.func);
                        b.ins().call(callee, &[]);
                        return Ok(());
                    }
                    CallTarget::Builtin(n)
                        if &**n == "__rnx_port_in" || &**n == "__rnx_sysreg_read" || &**n == "__rnx_msr_read" || &**n == "__rnx_cpu_has" =>
                    {
                        let fid = if &**n == "__rnx_port_in" { self.port_in } else if &**n == "__rnx_msr_read" { self.msr_read } else if &**n == "__rnx_cpu_has" { self.cpu_has } else { self.sysreg_read };
                        let callee = self.module.declare_func_in_func(fid, &mut b.func);
                        let argv: Vec<_> = args.iter().map(|a| self.val(b, *a)).collect();
                        let inst = b.ins().call(callee, &argv);
                        let r = b.inst_results(inst)[0];
                        if let Some(d) = dst {
                            self.set(b, *d, r)?;
                        }
                        return Ok(());
                    }
                    CallTarget::Builtin(n)
                        if &**n == "__rnx_hw_end"
                            || &**n == "__rnx_cr3_write"
                            || &**n == "__rnx_invlpg"
                            || &**n == "__rnx_dc_cvac"
                            || &**n == "__rnx_ic_ivau" =>
                    {
                        let fid = match &**n {
                            "__rnx_cr3_write" => self.cr3_write,
                            "__rnx_invlpg" => self.invlpg,
                            "__rnx_dc_cvac" => self.dc_cvac,
                            "__rnx_ic_ivau" => self.ic_ivau,
                            _ => self.hw_end,
                        };
                        let callee = self.module.declare_func_in_func(fid, &mut b.func);
                        let argv: Vec<_> = args.iter().map(|a| self.val(b, *a)).collect();
                        b.ins().call(callee, &argv);
                        return Ok(());
                    }
                    CallTarget::Builtin(n)
                        if &**n == "__rnx_hw_register"
                            || &**n == "__rnx_port_out"
                            || &**n == "__rnx_sysreg_write"
                            || &**n == "__rnx_msr_write" =>
                    {
                        let fid = match &**n {
                            "__rnx_hw_register" => self.hw_register,
                            "__rnx_port_out" => self.port_out,
                            "__rnx_msr_write" => self.msr_write,
                            _ => self.sysreg_write,
                        };
                        let callee = self.module.declare_func_in_func(fid, &mut b.func);
                        let argv: Vec<_> = args.iter().map(|a| self.val(b, *a)).collect();
                        let inst = b.ins().call(callee, &argv);
                        if dst.is_some() {
                            let r = b.inst_results(inst)[0];
                            self.set(b, *dst.unwrap(), r)?;
                        }
                        return Ok(());
                    }
                    CallTarget::Builtin(n) if &**n == "__rnx_cpuid" => {
                        let callee = self.module.declare_func_in_func(self.cpuid, &mut b.func);
                        let argv: Vec<_> = args.iter().map(|a| self.val(b, *a)).collect();
                        let inst = b.ins().call(callee, &argv);
                        let r = b.inst_results(inst)[0];
                        if let Some(d) = dst {
                            self.set(b, *d, r)?;
                        }
                        return Ok(());
                    }
                    CallTarget::Builtin(n)
                        if &**n == "__rnx_process_remove_env"
                            || &**n == "__rnx_process_close_stdin"
                            || &**n == "__rnx_process_forget" =>
                    {
                        let fid = match &**n {
                            "__rnx_process_remove_env" => self.proc_remove_env,
                            "__rnx_process_close_stdin" => self.proc_close_stdin,
                            _ => self.proc_forget,
                        };
                        let callee = self.module.declare_func_in_func(fid, &mut b.func);
                        let argv: Vec<_> = args.iter().map(|a| self.val(b, *a)).collect();
                        b.ins().call(callee, &argv);
                        return Ok(());
                    }
                    CallTarget::Builtin(n)
                        if &**n == "__rnx_process_all_env_get"
                            || &**n == "__rnx_os_platform"
                            || &**n == "__rnx_os_arch"
                            || &**n == "__rnx_os_hostname"
                            || &**n == "__rnx_os_tmpdir"
                            || &**n == "__rnx_os_homedir" =>
                    {
                        let fid = match &**n {
                            "__rnx_process_all_env_get" => self.proc_all_env_get,
                            "__rnx_os_platform" => self.os_platform,
                            "__rnx_os_arch" => self.os_arch,
                            "__rnx_os_hostname" => self.os_hostname,
                            "__rnx_os_tmpdir" => self.os_tmpdir,
                            _ => self.os_homedir,
                        };
                        let callee = self.module.declare_func_in_func(fid, &mut b.func);
                        let argv: Vec<_> = args.iter().map(|a| self.val(b, *a)).collect();
                        let inst = b.ins().call(callee, &argv);
                        let r = b.inst_results(inst)[0];
                        if let Some(d) = dst {
                            self.set(b, *d, r)?;
                            self.own(*d);
                        }
                        return Ok(());
                    }
                    CallTarget::Builtin(n)
                        if &**n == "__rnx_process_chdir"
                            || &**n == "__rnx_process_pid_of"
                            || &**n == "__rnx_process_wait"
                            || &**n == "__rnx_process_try_wait"
                            || &**n == "__rnx_process_exit_code"
                            || &**n == "__rnx_process_take_stdout"
                            || &**n == "__rnx_process_take_stderr"
                            || &**n == "__rnx_process_kill" =>
                    {
                        let fid = match &**n {
                            "__rnx_process_chdir" => self.proc_chdir,
                            "__rnx_process_pid_of" => self.proc_pid_of,
                            "__rnx_process_wait" => self.proc_wait,
                            "__rnx_process_try_wait" => self.proc_try_wait,
                            "__rnx_process_exit_code" => self.proc_exit_code,
                            "__rnx_process_take_stdout" => self.proc_take_stdout,
                            "__rnx_process_take_stderr" => self.proc_take_stderr,
                            _ => self.proc_kill,
                        };
                        let callee = self.module.declare_func_in_func(fid, &mut b.func);
                        let argv: Vec<_> = args.iter().map(|a| self.val(b, *a)).collect();
                        let inst = b.ins().call(callee, &argv);
                        let r = b.inst_results(inst)[0];
                        if let Some(d) = dst {
                            self.set(b, *d, r)?;
                        }
                        return Ok(());
                    }
                    CallTarget::Builtin(n)
                        if &**n == "__rnx_process_write_stdin"
                            || &**n == "__rnx_process_read_stdout"
                            || &**n == "__rnx_process_read_stderr"
                            || &**n == "__rnx_process_spawn"
                            || &**n == "__rnx_process_run" =>
                    {
                        let fid = match &**n {
                            "__rnx_process_write_stdin" => self.proc_write_stdin,
                            "__rnx_process_read_stdout" => self.proc_read_stdout,
                            "__rnx_process_read_stderr" => self.proc_read_stderr,
                            "__rnx_process_spawn" => self.proc_spawn,
                            _ => self.proc_run,
                        };
                        let callee = self.module.declare_func_in_func(fid, &mut b.func);
                        let argv: Vec<_> = args.iter().map(|a| self.val(b, *a)).collect();
                        let inst = b.ins().call(callee, &argv);
                        let r = b.inst_results(inst)[0];
                        if let Some(d) = dst {
                            self.set(b, *d, r)?;
                        }
                        return Ok(());
                    }
                    CallTarget::Builtin(n) if &**n == "__rnx_map_new" => {
                        let callee = self.module.declare_func_in_func(self.map_new, &mut b.func);
                        let inst = b.ins().call(callee, &[]);
                        let r = b.inst_results(inst)[0];
                        if let Some(d) = dst {
                            self.set(b, *d, r)?;
                        }
                        return Ok(());
                    }
                    CallTarget::Builtin(n) if &**n == "__rnx_map_set" || &**n == "__rnx_map_clear" => {
                        let fid = if &**n == "__rnx_map_set" { self.map_set } else { self.map_clear };
                        let callee = self.module.declare_func_in_func(fid, &mut b.func);
                        let argv: Vec<_> = args.iter().map(|a| self.val(b, *a)).collect();
                        b.ins().call(callee, &argv);
                        return Ok(());
                    }
                    CallTarget::Builtin(n) if &**n == "__rnx_map_get" || &**n == "__rnx_map_len" => {
                        let fid = if &**n == "__rnx_map_get" { self.map_get } else { self.map_len };
                        let callee = self.module.declare_func_in_func(fid, &mut b.func);
                        let argv: Vec<_> = args.iter().map(|a| self.val(b, *a)).collect();
                        let inst = b.ins().call(callee, &argv);
                        let r = b.inst_results(inst)[0];
                        if let Some(d) = dst {
                            self.set(b, *d, r)?;
                        }
                        return Ok(());
                    }
                    CallTarget::Builtin(n) if &**n == "__rnx_map_has" || &**n == "__rnx_map_delete" => {
                        let fid = if &**n == "__rnx_map_has" { self.map_has } else { self.map_delete };
                        let callee = self.module.declare_func_in_func(fid, &mut b.func);
                        let argv: Vec<_> = args.iter().map(|a| self.val(b, *a)).collect();
                        let inst = b.ins().call(callee, &argv);
                        let r8 = b.inst_results(inst)[0];
                        let r = b.ins().uextend(types::I64, r8);
                        if let Some(d) = dst {
                            self.set(b, *d, r)?;
                        }
                        return Ok(());
                    }
                    CallTarget::Builtin(n) if &**n == "__rnx_map_keys" || &**n == "__rnx_map_values" => {
                        let fid = if &**n == "__rnx_map_keys" { self.map_keys } else { self.map_values };
                        let callee = self.module.declare_func_in_func(fid, &mut b.func);
                        let argv: Vec<_> = args.iter().map(|a| self.val(b, *a)).collect();
                        let inst = b.ins().call(callee, &argv);
                        let r = b.inst_results(inst)[0];
                        if let Some(d) = dst {
                            self.set(b, *d, r)?;
                            self.own(*d);
                        }
                        return Ok(());
                    }
                    CallTarget::Builtin(n)
                        if &**n == "__rnx_black_box"
                            || &**n == "__rnx_sync_atomic_get"
                            || &**n == "__rnx_sync_channel_recv"
                            || &**n == "__rnx_sync_channel_try_recv"
                            || &**n == "__rnx_sync_channel_len"
                            || &**n == "__rnx_fs_pool_depth" =>
                    {
                        let fid = match &**n {
                            "__rnx_black_box" => self.black_box,
                            "__rnx_sync_atomic_get" => self.sync_atomic_get,
                            "__rnx_sync_channel_recv" => self.sync_channel_recv,
                            "__rnx_sync_channel_try_recv" => self.sync_channel_try_recv,
                            "__rnx_fs_pool_depth" => self.fs_pool_depth,
                            _ => self.sync_channel_len,
                        };
                        let callee = self.module.declare_func_in_func(fid, &mut b.func);
                        let argv: Vec<_> = args.iter().map(|a| self.val(b, *a)).collect();
                        let inst = b.ins().call(callee, &argv);
                        let r = b.inst_results(inst)[0];
                        if let Some(d) = dst {
                            self.set(b, *d, r)?;
                            if &**n == "__rnx_sync_channel_recv"
                                && matches!(self.ftypes.get(*d as usize), Some(LirType::Any))
                            {
                                self.own(*d);
                            }
                        }
                        return Ok(());
                    }
                    CallTarget::Builtin(n) if &**n == "__rnx_sync_atomic_fetch_add" => {
                        let callee = self.module.declare_func_in_func(self.sync_atomic_fetch_add, &mut b.func);
                        let argv: Vec<_> = args.iter().map(|a| self.val(b, *a)).collect();
                        let inst = b.ins().call(callee, &argv);
                        let r = b.inst_results(inst)[0];
                        if let Some(d) = dst {
                            self.set(b, *d, r)?;
                        }
                        return Ok(());
                    }
                    CallTarget::Builtin(n)
                        if &**n == "__rnx_sync_atomic_set" || &**n == "__rnx_sync_channel_send" =>
                    {
                        let fid = if &**n == "__rnx_sync_atomic_set" {
                            self.sync_atomic_set
                        } else {
                            self.sync_channel_send
                        };
                        let callee = self.module.declare_func_in_func(fid, &mut b.func);
                        let argv: Vec<_> = args.iter().map(|a| self.val(b, *a)).collect();
                        b.ins().call(callee, &argv);
                        return Ok(());
                    }
                    CallTarget::Builtin(n)
                        if &**n == "__rnx_sync_channel_send_str"
                            || &**n == "__rnx_sync_channel_drop" =>
                    {
                        let fid = if &**n == "__rnx_sync_channel_send_str" {
                            self.sync_channel_send_str
                        } else {
                            self.sync_channel_drop
                        };
                        let callee = self.module.declare_func_in_func(fid, &mut b.func);
                        let argv: Vec<_> = args.iter().map(|a| self.val(b, *a)).collect();
                        b.ins().call(callee, &argv);
                        return Ok(());
                    }
                    CallTarget::Builtin(n) if &**n == "__rnx_sync_channel_send_obj" => {
                        if args.len() != 2 {
                            return Err("channel obj send takes 2 args".to_string());
                        }
                        let (size, dtor) = match self.ftypes.get(args[1] as usize).cloned() {
                            Some(LirType::Obj(name)) => match self.lir.class_index.get(&*name) {
                                Some(ci) => (
                                    instance_size(self.lir.classes[*ci].fields.len()) as i64,
                                    self.dtor_for_class(b, *ci)?,
                                ),
                                None => return Err("unknown class".to_string()),
                            },
                            _ => return Err("channel obj send of non-object".to_string()),
                        };
                        let callee =
                            self.module.declare_func_in_func(self.sync_channel_send_obj, &mut b.func);
                        let idv = self.val(b, args[0]);
                        let ptr = self.val(b, args[1]);
                        let n = b.ins().iconst(types::I64, size);
                        b.ins().call(callee, &[idv, ptr, n, dtor]);
                        return Ok(());
                    }
                    CallTarget::Builtin(n) if &**n == "__rnx_sync_channel_send_array" => {
                        if args.len() != 2 {
                            return Err("channel array send takes 2 args".to_string());
                        }
                        let elem = match self.ftypes.get(args[1] as usize).cloned() {
                            Some(LirType::Array(inner)) => (*inner).clone(),
                            _ => return Err("channel array send of non-array".to_string()),
                        };
                        let dtor = self.array_elem_dtor(b, &elem)?;
                        let callee = self.module.declare_func_in_func(
                            self.sync_channel_send_array,
                            &mut b.func,
                        );
                        let idv = self.val(b, args[0]);
                        let ptr = self.val(b, args[1]);
                        let n = b.ins().iconst(types::I64, elem_size(&elem) as i64);
                        b.ins().call(callee, &[idv, ptr, n, dtor]);
                        return Ok(());
                    }
                    CallTarget::Builtin(n) if &**n == "__rnx_debug_live_count" => {
                        let callee =
                            self.module.declare_func_in_func(self.debug_live, &mut b.func);
                        let inst = b.ins().call(callee, &[]);
                        let r = b.inst_results(inst)[0];
                        if let Some(d) = dst {
                            self.set(b, *d, r)?;
                        }
                        return Ok(());
                    }
                    CallTarget::Builtin(n)
                        if &**n == "__rnx_mutex_lock"
                            || &**n == "__rnx_mutex_unlock"
                            || &**n == "__rnx_rwlock_read_lock"
                            || &**n == "__rnx_rwlock_read_unlock"
                            || &**n == "__rnx_rwlock_write_lock"
                            || &**n == "__rnx_rwlock_write_unlock" =>
                    {
                        let fid = match &**n {
                            "__rnx_mutex_lock" => self.mutex_lock,
                            "__rnx_mutex_unlock" => self.mutex_unlock,
                            "__rnx_rwlock_read_lock" => self.rwlock_read_lock,
                            "__rnx_rwlock_read_unlock" => self.rwlock_read_unlock,
                            "__rnx_rwlock_write_lock" => self.rwlock_write_lock,
                            _ => self.rwlock_write_unlock,
                        };
                        let callee = self.module.declare_func_in_func(fid, &mut b.func);
                        let argv: Vec<_> = args.iter().map(|a| self.val(b, *a)).collect();
                        b.ins().call(callee, &argv);
                        return Ok(());
                    }
                    CallTarget::Builtin(n)
                        if &**n == "__rnx_mutex_try_lock"
                            || &**n == "__rnx_rwlock_try_read_lock"
                            || &**n == "__rnx_rwlock_try_write_lock" =>
                    {
                        let fid = match &**n {
                            "__rnx_mutex_try_lock" => self.mutex_try_lock,
                            "__rnx_rwlock_try_read_lock" => self.rwlock_try_read_lock,
                            _ => self.rwlock_try_write_lock,
                        };
                        let callee = self.module.declare_func_in_func(fid, &mut b.func);
                        let argv: Vec<_> = args.iter().map(|a| self.val(b, *a)).collect();
                        let inst = b.ins().call(callee, &argv);
                        let r8 = b.inst_results(inst)[0];
                        let r = b.ins().uextend(types::I64, r8);
                        if let Some(d) = dst {
                            self.set(b, *d, r)?;
                        }
                        return Ok(());
                    }
                    CallTarget::Builtin(n)
                        if &**n == "__rnx_condvar_wait"
                            || &**n == "__rnx_condvar_notify_one"
                            || &**n == "__rnx_condvar_notify_all" =>
                    {
                        let fid = match &**n {
                            "__rnx_condvar_wait" => self.condvar_wait,
                            "__rnx_condvar_notify_one" => self.condvar_notify_one,
                            _ => self.condvar_notify_all,
                        };
                        let callee = self.module.declare_func_in_func(fid, &mut b.func);
                        let argv: Vec<_> = args.iter().map(|a| self.val(b, *a)).collect();
                        b.ins().call(callee, &argv);
                        return Ok(());
                    }
                    CallTarget::Builtin(n) if &**n == "__rnx_sync_evict" => {
                        let fid = *self
                            .ids
                            .get(&**n)
                            .ok_or("unknown sync builtin")?;
                        let callee = self.module.declare_func_in_func(fid, &mut b.func);
                        let argv: Vec<_> = args.iter().map(|a| self.val(b, *a)).collect();
                        b.ins().call(callee, &argv);
                        return Ok(());
                    }
                    CallTarget::Builtin(n) if n.starts_with("__rnx_sched_") => {
                        let fid = *self
                            .ids
                            .get(&**n)
                            .ok_or("unknown scheduler builtin")?;
                        let callee = self.module.declare_func_in_func(fid, &mut b.func);
                        let argv: Vec<_> = args.iter().map(|a| self.val(b, *a)).collect();
                        let inst = b.ins().call(callee, &argv);
                        let result = b.inst_results(inst)[0];
                        if let Some(d) = dst {
                            self.set(b, *d, result)?;
                        }
                        return Ok(());
                    }
                    CallTarget::Builtin(n) if n.starts_with("__rnx_future_") => {
                        let fid = *self
                            .ids
                            .get(&**n)
                            .ok_or("unknown future builtin")?;
                        let callee = self.module.declare_func_in_func(fid, &mut b.func);
                        let argv: Vec<_> = args.iter().map(|a| self.val(b, *a)).collect();
                        let inst = b.ins().call(callee, &argv);
                        let result = b.inst_results(inst)[0];
                        if let Some(d) = dst {
                            self.set(b, *d, result)?;
                        }
                        return Ok(());
                    }
                    CallTarget::Builtin(n) if n.starts_with("__rnx_reactor_bind_") => {
                        let fid = *self
                            .ids
                            .get(&**n)
                            .ok_or("unknown reactor bind builtin")?;
                        let callee = self.module.declare_func_in_func(fid, &mut b.func);
                        let argv: Vec<_> = args.iter().map(|a| self.val(b, *a)).collect();
                        let inst = b.ins().call(callee, &argv);
                        let result = b.inst_results(inst)[0];
                        if let Some(d) = dst {
                            self.set(b, *d, result)?;
                        }
                        return Ok(());
                    }
                    CallTarget::Builtin(n) if &**n == "__rnx_barrier_wait" => {
                        let callee =
                            self.module.declare_func_in_func(self.barrier_wait, &mut b.func);
                        let argv: Vec<_> = args.iter().map(|a| self.val(b, *a)).collect();
                        let inst = b.ins().call(callee, &argv);
                        let r8 = b.inst_results(inst)[0];
                        let r = b.ins().uextend(types::I64, r8);
                        if let Some(d) = dst {
                            self.set(b, *d, r)?;
                        }
                        return Ok(());
                    }
                    CallTarget::Builtin(n) if &**n == "__rnx_condvar_wait_timeout" => {
                        let callee =
                            self.module.declare_func_in_func(self.condvar_wait_timeout, &mut b.func);
                        let argv: Vec<_> = args.iter().map(|a| self.val(b, *a)).collect();
                        let inst = b.ins().call(callee, &argv);
                        let r8 = b.inst_results(inst)[0];
                        let r = b.ins().uextend(types::I64, r8);
                        if let Some(d) = dst {
                            self.set(b, *d, r)?;
                        }
                        return Ok(());
                    }
                    CallTarget::Builtin(n) if &**n == "__rnx_sync_atomic_cas" => {
                        let callee = self.module.declare_func_in_func(self.sync_atomic_cas, &mut b.func);
                        let argv: Vec<_> = args.iter().map(|a| self.val(b, *a)).collect();
                        let inst = b.ins().call(callee, &argv);
                        let r8 = b.inst_results(inst)[0];
                        let r = b.ins().uextend(types::I64, r8);
                        if let Some(d) = dst {
                            self.set(b, *d, r)?;
                        }
                        return Ok(());
                    }
                    CallTarget::Builtin(n)
                        if &**n == "__rnx_ptr_atomic_load_i64"
                            || &**n == "__rnx_ptr_atomic_load_i8"
                            || &**n == "__rnx_ptr_atomic_fetch_add_i64"
                            || &**n == "__rnx_ptr_atomic_fetch_add_i8" =>
                    {
                        let fid = *self
                            .ids
                            .get(&**n)
                            .ok_or("unknown ptr atomic builtin")?;
                        let callee = self.module.declare_func_in_func(fid, &mut b.func);
                        let argv: Vec<_> = args.iter().map(|a| self.val(b, *a)).collect();
                        let inst = b.ins().call(callee, &argv);
                        let r = b.inst_results(inst)[0];
                        if let Some(d) = dst {
                            self.set(b, *d, r)?;
                        }
                        return Ok(());
                    }
                    CallTarget::Builtin(n)
                        if &**n == "__rnx_ptr_atomic_store_i64"
                            || &**n == "__rnx_ptr_atomic_store_i8" =>
                    {
                        let fid = *self
                            .ids
                            .get(&**n)
                            .ok_or("unknown ptr atomic builtin")?;
                        let callee = self.module.declare_func_in_func(fid, &mut b.func);
                        let argv: Vec<_> = args.iter().map(|a| self.val(b, *a)).collect();
                        b.ins().call(callee, &argv);
                        return Ok(());
                    }
                    CallTarget::Builtin(n) if &**n == "__rnx_array_sync_from_any" => {
                        let fid = *self
                            .ids
                            .get(&**n)
                            .ok_or("unknown array sync builtin")?;
                        let callee = self.module.declare_func_in_func(fid, &mut b.func);
                        let argv: Vec<_> = args.iter().map(|a| self.val(b, *a)).collect();
                        b.ins().call(callee, &argv);
                        return Ok(());
                    }
                    CallTarget::Builtin(n)
                        if &**n == "__rnx_ptr_atomic_cas_i64"
                            || &**n == "__rnx_ptr_atomic_cas_i8" =>
                    {
                        let fid = *self
                            .ids
                            .get(&**n)
                            .ok_or("unknown ptr atomic builtin")?;
                        let callee = self.module.declare_func_in_func(fid, &mut b.func);
                        let argv: Vec<_> = args.iter().map(|a| self.val(b, *a)).collect();
                        let inst = b.ins().call(callee, &argv);
                        let r8 = b.inst_results(inst)[0];
                        let r = b.ins().uextend(types::I64, r8);
                        if let Some(d) = dst {
                            self.set(b, *d, r)?;
                        }
                        return Ok(());
                    }
                    CallTarget::Builtin(n) if n.starts_with("__rnx_math_") => {
                        let fid = match &**n {
                            "__rnx_math_sqrt" => self.math_sqrt,
                            "__rnx_math_sin" => self.math_sin,
                            "__rnx_math_cos" => self.math_cos,
                            "__rnx_math_tan" => self.math_tan,
                            "__rnx_math_atan2" => self.math_atan2,
                            "__rnx_math_pow" => self.math_pow,
                            "__rnx_math_floor" => self.math_floor,
                            "__rnx_math_ceil" => self.math_ceil,
                            "__rnx_math_round" => self.math_round,
                            "__rnx_math_log" => self.math_log,
                            _ => return Err("unknown math builtin".to_string()),
                        };
                        let callee = self.module.declare_func_in_func(fid, &mut b.func);
                        let argv: Vec<_> = args.iter().map(|a| self.val(b, *a)).collect();
                        let inst = b.ins().call(callee, &argv);
                        let r = b.inst_results(inst)[0];
                        if let Some(d) = dst {
                            self.set(b, *d, r)?;
                        }
                        return Ok(());
                    }
                    CallTarget::Builtin(n) if &**n == "__rnx_float32_to_bits" => {
                        let callee = self.module.declare_func_in_func(self.float32_to_bits, &mut b.func);
                        let a = args.first().ok_or("float32_to_bits arg".to_string())?;
                        let v = self.float_of(b, *a, types::F32)?;
                        let inst = b.ins().call(callee, &[v]);
                        let r = b.inst_results(inst)[0];
                        if let Some(d) = dst {
                            self.set(b, *d, r)?;
                        }
                        return Ok(());
                    }
                    CallTarget::Builtin(n) if &**n == "__rnx_float32_from_bits" => {
                        let callee = self.module.declare_func_in_func(self.float32_from_bits, &mut b.func);
                        let a = args.first().ok_or("float32_from_bits arg".to_string())?;
                        let av = self.val(b, *a);
                        let v = if matches!(self.ftypes.get(*a as usize), Some(LirType::F32(_))) {
                            self.i64_from_f32(b, av)
                        } else {
                            av
                        };
                        let inst = b.ins().call(callee, &[v]);
                        let r = b.inst_results(inst)[0];
                        if let Some(d) = dst {
                            if matches!(self.ftypes.get(*d as usize), Some(LirType::F32(_))) {
                                self.set(b, *d, r)?;
                            } else {
                                let w = self.i64_from_f32(b, r);
                                self.set(b, *d, w)?;
                            }
                        }
                        return Ok(());
                    }
                    CallTarget::Builtin(n) if n.starts_with("__rnx_float_") => {
                        let sym = format!("rnx_{}", &n[6..]);
                        let fid = *self.bytes_fns.get(&sym).ok_or_else(|| {
                            format!("cranelift subset: missing runtime `{sym}`")
                        })?;
                        let callee = self.module.declare_func_in_func(fid, &mut b.func);
                        let argv: Vec<_> = args.iter().map(|a| self.val(b, *a)).collect();
                        let inst = b.ins().call(callee, &argv);
                        let r = b.inst_results(inst)[0];
                        if let Some(d) = dst {
                            self.set(b, *d, r)?;
                        }
                        return Ok(());
                    }
                    CallTarget::Builtin(n) if &**n == "__rnx_dev_tick" => {
                        let callee = self.module.declare_func_in_func(self.dev_tick, &mut b.func);
                        let inst = b.ins().call(callee, &[]);
                        let r = b.inst_results(inst)[0];
                        if let Some(d) = dst {
                            self.set(b, *d, r)?;
                        }
                        return Ok(());
                    }
                    CallTarget::Builtin(n) if &**n == "__rnx_clock_mono" => {
                        let callee = self.module.declare_func_in_func(self.clock_mono, &mut b.func);
                        let inst = b.ins().call(callee, &[]);
                        let r = b.inst_results(inst)[0];
                        if let Some(d) = dst {
                            self.set(b, *d, r)?;
                        }
                        return Ok(());
                    }
                    CallTarget::Builtin(n) if &**n == "__rnx_clock_wall_ms" => {
                        let callee = self.module.declare_func_in_func(self.clock_wall, &mut b.func);
                        let inst = b.ins().call(callee, &[]);
                        let r = b.inst_results(inst)[0];
                        if let Some(d) = dst {
                            self.set(b, *d, r)?;
                        }
                        return Ok(());
                    }
                    CallTarget::Builtin(n) if &**n == "streq" => {
                        let callee = self.module.declare_func_in_func(self.streq, &mut b.func);
                        let argv: Vec<_> = args.iter().map(|a| self.val(b, *a)).collect();
                        let inst = b.ins().call(callee, &argv);
                        let r8 = b.inst_results(inst)[0];
                        let r = b.ins().uextend(types::I64, r8);
                        if let Some(d) = dst {
                            self.set(b, *d, r)?;
                        }
                        return Ok(());
                    }
                    CallTarget::Builtin(n) if &**n == "strcmp" => {
                        let callee = self.module.declare_func_in_func(self.strcmp, &mut b.func);
                        let argv: Vec<_> = args.iter().map(|a| self.val(b, *a)).collect();
                        let inst = b.ins().call(callee, &argv);
                        let r = b.inst_results(inst)[0];
                        if let Some(d) = dst {
                            self.set(b, *d, r)?;
                        }
                        return Ok(());
                    }
                    CallTarget::Builtin(n) if &**n == "__rnx_eq_any_str" => {
                        let callee = self.module.declare_func_in_func(self.eq_any_str, &mut b.func);
                        let argv: Vec<_> = args.iter().map(|a| self.val(b, *a)).collect();
                        let inst = b.ins().call(callee, &argv);
                        let r = b.inst_results(inst)[0];
                        if let Some(d) = dst {
                            self.set(b, *d, r)?;
                        }
                        return Ok(());
                    }
                    CallTarget::Builtin(n) if &**n == "__rnx_eq_any" => {
                        let callee = self.module.declare_func_in_func(self.eq_any, &mut b.func);
                        let argv: Vec<_> = args.iter().map(|a| self.val(b, *a)).collect();
                        let inst = b.ins().call(callee, &argv);
                        let r = b.inst_results(inst)[0];
                        if let Some(d) = dst {
                            self.set(b, *d, r)?;
                        }
                        return Ok(());
                    }
                    CallTarget::Value(v) => {
                        let bptr = self.val(b, *v);
                        let fid = b.ins().load(types::I64, MemFlagsData::trusted(), bptr, 8);
                        let mut argvals = Vec::with_capacity(args.len());
                        for a in args.iter() {
                            let av = self.val(b, *a);
                            argvals.push(av);
                        }
                        let cands: Vec<(usize, FuncId)> = self
                            .lir
                            .functions
                            .iter()
                            .enumerate()
                            .filter(|(_, f)| f.is_closure)
                            .map(|(i, f)| {
                                let id = *self.ids.get(&*f.name).ok_or("unknown closure".to_string())?;
                                Ok((i, id))
                            })
                            .collect::<Result<Vec<_>, String>>()?;
                        let res_ty = match dst {
                            Some(d) => match self.ftypes.get(*d as usize) {
                                Some(LirType::Vec4f) => types::F32X4,
                                Some(LirType::Vec4i) => types::I32X4,
                                Some(LirType::F32(_)) => types::F32,
                                _ => types::I64,
                            },
                            None => types::I64,
                        };
                        let join = b.create_block();
                        let mut seal_all = vec![join];
                        let slot = if dst.is_some() {
                            Some(b.create_sized_stack_slot(
                                StackSlotData::new(StackSlotKind::ExplicitSlot, 16, 4),
                            ))
                        } else {
                            None
                        };
                        if cands.is_empty() {
                            b.ins().jump(join, &[]);
                            b.switch_to_block(join);
                            for bb in seal_all {
                                b.seal_block(bb);
                            }
                            if let Some(d) = dst {
                                if let Some(slot) = slot {
                                    let r = b.ins().stack_load(types::I64, res_ty, slot, 0);
                                    if matches!(
                                        self.ftypes.get(*d as usize),
                                        Some(LirType::Obj(_))
                                            | Some(LirType::Str)
                                            | Some(LirType::Array(_))
                                            | Some(LirType::Enum(_))
                                            | Some(LirType::Any)
                                            | Some(LirType::Closure)
                                    ) {
                                        self.own(*d);
                                    }
                                    self.set(b, *d, r)?;
                                }
                            }
                            return Ok(());
                        }
                        let ncaps = b.ins().load(types::I64, MemFlagsData::trusted(), bptr, 16);
                        let cap_bytes = b.ins().imul_imm_u(ncaps, 16);
                        let tag_off = b.ins().iadd_imm_u(cap_bytes, 8);
                        let tag_addr = b.ins().iadd(bptr, tag_off);
                        let tag = b.ins().load(types::I64, MemFlagsData::trusted(), tag_addr, 0);
                        let genref_tag = b.ins().iconst(types::I64, runtime::native::TAG_GENREF as i64);
                        let is_genref = b.ins().icmp(
                            cranelift_codegen::ir::condcodes::IntCC::Equal,
                            tag,
                            genref_tag,
                        );
                        let has_caps = b.ins().icmp_imm_u(
                            cranelift_codegen::ir::condcodes::IntCC::NotEqual,
                            ncaps,
                            0,
                        );
                        let is_decay = b.ins().band(is_genref, has_caps);
                        let val_off = b.ins().iadd_imm_u(cap_bytes, 16);
                        let val_addr = b.ins().iadd(bptr, val_off);
                        let packed = b.ins().load(types::I64, MemFlagsData::trusted(), val_addr, 0);
                        let gcallee = self.module.declare_func_in_func(self.genref_get_borrowed, &mut b.func);
                        let gin = b.ins().call(gcallee, &[packed]);
                        let gval = b.inst_results(gin)[0];
                        let resolved = b.ins().select(is_decay, gval, packed);
                        let dead_ref = b.ins().icmp_imm_u(
                            cranelift_codegen::ir::condcodes::IntCC::Equal,
                            resolved,
                            0,
                        );
                        let dead = b.ins().band(is_decay, dead_ref);
                        let dead_bb = b.create_block();
                        let live_bb = b.create_block();
                        seal_all.push(dead_bb);
                        seal_all.push(live_bb);
                        b.ins().brif(dead, dead_bb, &[], live_bb, &[]);
                        b.switch_to_block(dead_bb);
                        if let Some(slot) = slot {
                            let z = b.ins().iconst(types::I64, 0);
                            b.ins().stack_store(types::I64, z, slot, 0);
                        }
                        b.ins().jump(join, &[]);
                        b.switch_to_block(live_bb);
                        let mut nexts = Vec::with_capacity(cands.len().saturating_sub(1));
                        for _ in 1..cands.len() {
                            let nb = b.create_block();
                            seal_all.push(nb);
                            nexts.push(nb);
                        }
                        for (i, (ci, id)) in cands.iter().enumerate() {
                            if i > 0 {
                                b.switch_to_block(nexts[i - 1]);
                            }
                            let arity = self.lir.functions[*ci].params.len();
                            let want = b.ins().iconst(types::I64, *ci as i64);
                            let fid_lo = b.ins().band_imm_u(fid, 0xFFFF_FFFF);
                            let t = b.ins().icmp(
                                cranelift_codegen::ir::condcodes::IntCC::Equal,
                                fid_lo,
                                want,
                            );
                            let cb = b.create_block();
                            seal_all.push(cb);
                            let else_bb = if i + 1 < cands.len() { nexts[i] } else { join };
                            b.ins().brif(t, cb, &[], else_bb, &[]);
                            b.switch_to_block(cb);
                            let callee = self.module.declare_func_in_func(*id, &mut b.func);
                            let take = args.len().min(arity);
                            let mut callargs: Vec<cranelift_codegen::ir::Value> =
                                argvals[..take].to_vec();
                            let missing = arity.saturating_sub(take);
                            for j in 0..missing {
                                if j + 1 == missing {
                                    callargs.push(resolved);
                                } else {
                                    let off = (32 + j * 16) as i32;
                                    callargs.push(b.ins().load(types::I64, MemFlagsData::trusted(), bptr, off));
                                }
                            }
                            let inst = b.ins().call(callee, &callargs);
                            if let Some(slot) = slot {
                                let r = b.inst_results(inst)[0];
                                let r = match (
                                    dst.and_then(|d| self.ftypes.get(*d as usize)),
                                    &self.lir.functions[*ci].ret,
                                ) {
                                    (Some(LirType::Any), LirType::I64) => {
                                        let tag = b.ins().iconst(types::I64, runtime::native::TAG_INT as i64);
                                        let bc = self.module.declare_func_in_func(self.any_box, &mut b.func);
                                        let bi = b.ins().call(bc, &[tag, r]);
                                        b.inst_results(bi)[0]
                                    }
                                    (Some(LirType::Any), LirType::Bool) => {
                                        let tag = b.ins().iconst(types::I64, runtime::native::TAG_BOOL as i64);
                                        let bc = self.module.declare_func_in_func(self.any_box, &mut b.func);
                                        let bi = b.ins().call(bc, &[tag, r]);
                                        b.inst_results(bi)[0]
                                    }
                                    (Some(LirType::Any), LirType::U64) => {
                                        let tag = b.ins().iconst(types::I64, runtime::native::TAG_UINT as i64);
                                        let bc = self.module.declare_func_in_func(self.any_box, &mut b.func);
                                        let bi = b.ins().call(bc, &[tag, r]);
                                        b.inst_results(bi)[0]
                                    }
                                    (Some(LirType::Any), LirType::F64(_)) => {
                                        let tag = b.ins().iconst(types::I64, runtime::native::TAG_FLOAT as i64);
                                        let bc = self.module.declare_func_in_func(self.any_box, &mut b.func);
                                        let bi = b.ins().call(bc, &[tag, r]);
                                        b.inst_results(bi)[0]
                                    }
                                    (Some(LirType::Any), LirType::F32(_)) => {
                                        let bits = self.i64_from_f32(b, r);
                                        let tag = b.ins().iconst(types::I64, runtime::native::TAG_FLOAT as i64);
                                        let bc = self.module.declare_func_in_func(self.any_box, &mut b.func);
                                        let bi = b.ins().call(bc, &[tag, bits]);
                                        b.inst_results(bi)[0]
                                    }
                                    _ => r,
                                };
                                b.ins().stack_store(types::I64, r, slot, 0);
                            }
                            b.ins().jump(join, &[]);
                            if i + 1 < cands.len() {
                                b.switch_to_block(nexts[i]);
                            }
                        }
                        b.switch_to_block(join);
                        for bb in seal_all {
                            b.seal_block(bb);
                        }
                        if let Some(d) = dst {
                            if let Some(slot) = slot {
                                let r = b.ins().stack_load(types::I64, res_ty, slot, 0);
                                if matches!(
                                    self.ftypes.get(*d as usize),
                                    Some(LirType::Obj(_))
                                        | Some(LirType::Str)
                                        | Some(LirType::Array(_))
                                        | Some(LirType::Enum(_))
                                        | Some(LirType::Any)
                                        | Some(LirType::Closure)
                                ) {
                                    self.own(*d);
                                }
                                self.set(b, *d, r)?;
                            }
                        }
                        return Ok(());
                    }
                    CallTarget::Foreign { lib, symbol } => {
                        let fid = self
                            .foreign
                            .get(&(lib.clone(), symbol.clone()))
                            .copied()
                            .ok_or("unknown foreign callee".to_string())?;
                        let fdecl = self
                            .lir
                            .foreign
                            .iter()
                            .find(|f| &*f.lib == &**lib && &*f.symbol == &**symbol)
                            .ok_or("unknown foreign callee".to_string())?;
                        let callee = self.module.declare_func_in_func(fid, &mut b.func);
                        let mut callargs = Vec::with_capacity(args.len());
                        for (a, want) in args.iter().zip(fdecl.params.iter()) {
                            let av = self.val(b, *a);
                            let cv = match want {
                                LirType::I8 | LirType::Bool => b.ins().ireduce(types::I8, av),
                                LirType::F64(_) => b.ins().bitcast(types::F64, MemFlagsData::new(), av),
                                LirType::F32(_) => self.float_of(b, *a, types::F32)?,
                                _ => av,
                            };
                            callargs.push(cv);
                        }
                        let inst = b.ins().call(callee, &callargs);
                        match &fdecl.ret {
                            LirType::Void => {}
                            LirType::I8 | LirType::Bool => {
                                if let Some(d) = dst {
                                    let r = b.inst_results(inst)[0];
                                    let w = b.ins().uextend(types::I64, r);
                                    self.set(b, *d, w)?;
                                }
                            }
                            LirType::F64(_) => {
                                if let Some(d) = dst {
                                    let r = b.inst_results(inst)[0];
                                    let w = b.ins().bitcast(types::I64, MemFlagsData::new(), r);
                                    self.set(b, *d, w)?;
                                }
                            }
                            LirType::F32(_) => {
                                if let Some(d) = dst {
                                    let r = b.inst_results(inst)[0];
                                    if matches!(self.ftypes.get(*d as usize), Some(LirType::F32(_))) {
                                        self.set(b, *d, r)?;
                                    } else {
                                        let w = self.i64_from_f32(b, r);
                                        self.set(b, *d, w)?;
                                    }
                                }
                            }
                            _ => {
                                if let Some(d) = dst {
                                    let r = b.inst_results(inst)[0];
                                    self.set(b, *d, r)?;
                                }
                            }
                        }
                        return Ok(());
                    }
                    CallTarget::Dyn { method, .. } => {
                        return Err(format!("method `{method}` on a value of unknown type is not supported in native builds; annotate the receiver type, e.g. `let hs: Array<Thread> = []`"));
                    }
                    _ => return Err("indirect call".to_string()),
                };
                let argv: Vec<_> = args.iter().map(|a| self.val(b, *a)).collect();
                let inst = match hot_slot {
                    Some(slot) => {
                        let sig = self
                            .hot_sigs
                            .and_then(|s| s.get(&id))
                            .ok_or("unknown callee signature")?
                            .clone();
                        let sigref = b.import_signature(sig);
                        let base = b.ins().iconst(types::I64, self.hot_base as i64);
                        let off = b.ins().iconst(types::I64, (slot as i64) * 8);
                        let slot_addr = b.ins().iadd(base, off);
                        let code = b.ins().load(types::I64, MemFlagsData::trusted(), slot_addr, 0);
                        b.ins().call_indirect(sigref, code, &argv)
                    }
                    None => {
                        let callee = self.module.declare_func_in_func(id, &mut b.func);
                        b.ins().call(callee, &argv)
                    }
                };
                for (i, d) in dsts.iter().enumerate() {
                    let r = b.inst_results(inst)[i];
                    self.set(b, *d, r)?;
                    if matches!(self.ftypes.get(*d as usize), Some(LirType::Obj(_)) | Some(LirType::Str) | Some(LirType::Array(_)) | Some(LirType::Enum(_)) | Some(LirType::Any) | Some(LirType::Error) | Some(LirType::Closure))
                        && fn_idx.map_or(false, |fi| self.fn_fresh.get(&fi).copied().unwrap_or(false))
                    {
                        self.own(*d);
                    }
                }
                for a in args.iter() {
                    if !release_args {
                        break;
                    }
                    if !matches!(self.ftypes.get(*a as usize), Some(LirType::Any)) {
                        continue;
                    }
                    if dsts.contains(a) || *err == Some(*a) {
                        continue;
                    }
                    let v = self.val(b, *a);
                    self.any_release_val(b, v);
                }
        Ok(())
    }
}
