use super::*;

impl<M: Module> FnLower<'_, M> {
    pub(super) fn lower_const(&mut self, b: &mut FunctionBuilder<'_>, ins: &Instr) -> Result<(), String> {
        let Instr::Const { dst, lit , ..} = ins else {
            return Err("unreachable".to_string());
        };
                let v = match lit {
                    Lit::Int(i) => b.ins().iconst(types::I64, *i),
                    Lit::UInt(i) => b.ins().iconst(types::I64, *i as i64),
                    Lit::Bool(v) => b.ins().iconst(types::I64, *v as i64),
                    Lit::Null => b.ins().iconst(types::I64, 0),
                    Lit::Str(text) => self.str_addr(b, text)?,
                    Lit::Float(f, _) => {
                        if matches!(self.ftypes.get(*dst as usize), Some(LirType::F32(_))) {
                            b.ins().f32const(*f as f32)
                        } else {
                            b.ins().iconst(types::I64, f.to_bits() as i64)
                        }
                    }
                };
                self.set(b, *dst, v)?;
        Ok(())
    }

    pub(super) fn lower_cast(&mut self, b: &mut FunctionBuilder<'_>, ins: &Instr) -> Result<(), String> {
        let Instr::Cast { dst, src , ..} = ins else {
            return Err("unreachable".to_string());
        };
                let dst_hold = matches!(self.ftypes.get(*dst as usize), Some(LirType::Obj(_)) | Some(LirType::Str) | Some(LirType::Array(_)) | Some(LirType::Enum(_)) | Some(LirType::Closure));
                if dst_hold && *dst != *src {
                    let v = self.val(b, *src);
                    self.set(b, *dst, v)?;
                    let retained = self
                        .copy_retain_ok
                        .get(&(self.cur_block, self.cur_instr))
                        .copied();
                    if retained == Some(false) && !self.stack.contains(src) {
                        self.owned.remove(src);
                        let z = self.zero_for_local(b, *src);
                        b.def_var(self.vars[*src as usize], z);
                    } else if retained.is_none() && !self.stack.contains(src) {
                        self.owned.remove(src);
                        self.ever_owned.remove(src);
                    }
                    if !self.stack.contains(dst) {
                        if retained == Some(true) {
                            if self.erased_obj(*src) || matches!(self.ftypes.get(*src as usize), Some(LirType::Any)) {
                                self.any_retain_val(b, v);
                            } else {
                                let callee = self.module.declare_func_in_func(self.retain, &mut b.func);
                                b.ins().call(callee, &[v]);
                            }
                        }
                        self.own(*dst);
                    }
                } else if let Some(v) = self.copy_float_value(b, *dst, *src) {
                    self.set(b, *dst, v)?;
                } else {
                    let v = self.val(b, *src);
                    self.set(b, *dst, v)?;
                }
        Ok(())
    }

    pub(super) fn lower_copy(&mut self, b: &mut FunctionBuilder<'_>, ins: &Instr) -> Result<(), String> {
        let Instr::Copy { dst, src , ..} = ins else {
            return Err("unreachable".to_string());
        };
                let src_hold = matches!(self.ftypes.get(*src as usize), Some(LirType::Obj(_)) | Some(LirType::Str) | Some(LirType::Array(_)) | Some(LirType::Enum(_)) | Some(LirType::Closure) | Some(LirType::Error));
                let dst_hold = matches!(self.ftypes.get(*dst as usize), Some(LirType::Obj(_)) | Some(LirType::Str) | Some(LirType::Array(_)) | Some(LirType::Enum(_)) | Some(LirType::Closure) | Some(LirType::Error));
                let dst_any = matches!(self.ftypes.get(*dst as usize), Some(LirType::Any));
                if dst_any && *dst != *src {
                    let v = match self.copy_float_value(b, *dst, *src) {
                        Some(cv) => cv,
                        None => self.val(b, *src),
                    };
                    let slot_move = self
                        .copy_retain_ok
                        .get(&(self.cur_block, self.cur_instr))
                        .copied()
                        == Some(false);
                    if slot_move {
                        self.set(b, *dst, v)?;
                        self.owned.remove(src);
                        let z = self.zero_for_local(b, *src);
                        b.def_var(self.vars[*src as usize], z);
                    } else {
                        self.any_retain_val(b, v);
                        self.set(b, *dst, v)?;
                    }
                    if !self.stack.contains(dst) {
                        self.own(*dst);
                    }
                } else if dst_hold && *dst != *src {
                    let v = self.val(b, *src);
                    self.set(b, *dst, v)?;
                    if src_hold && !self.stack.contains(src) {
                        let retained = self
                            .copy_retain_ok
                            .get(&(self.cur_block, self.cur_instr))
                            .copied();
                        let borrowed = retained.unwrap_or_else(|| !self.owned.contains(src));
                        if retained == Some(false) {
                            self.owned.remove(src);
                            let z = self.zero_for_local(b, *src);
                            b.def_var(self.vars[*src as usize], z);
                        } else if retained.is_none() {
                            self.owned.remove(src);
                            self.ever_owned.remove(src);
                        }
                        if borrowed && !self.stack.contains(dst) {
                            // Borrow: src is a borrowed parameter, literal, or
                            // another unowned alias, so dst cannot inherit a
                            // counted reference. Take our own: without this
                            // retain, a later release-old (or scope drain) on
                            // dst would free memory dst does not own (a callee
                            // releases nothing it did not retain).
                            if self.erased_obj(*src) {
                                self.any_retain_val(b, v);
                            } else {
                                let callee = self.module.declare_func_in_func(self.retain, &mut b.func);
                                b.ins().call(callee, &[v]);
                            }
                        }
                        if !self.stack.contains(dst) {
                            self.own(*dst);
                        }
                    } else if !self.stack.contains(dst) {
                        if matches!(self.ftypes.get(*src as usize), Some(LirType::Any)) {
                            // Any-typed source holding a heap value (e.g. an
                            // awaited promise payload): mirror the
                            // interpreter's shared() retain so dst owns its
                            // reference independently of the source. Must be
                            // tag-dispatched: the value may be a box.
                            self.any_retain_val(b, v);
                        }
                        self.own(*dst);
                    }
                } else if let Some(v) = self.copy_float_value(b, *dst, *src) {
                    self.set(b, *dst, v)?;
                } else {
                    let v = self.val(b, *src);
                    self.set(b, *dst, v)?;
                }
        Ok(())
    }

    pub(super) fn lower_arith(&mut self, b: &mut FunctionBuilder<'_>, ins: &Instr) -> Result<(), String> {
        let Instr::Arith { op, kind, dst, lhs, rhs, span, ..} = ins else {
            return Err("unreachable".to_string());
        };
                if matches!(kind, NumKind::Float(_)) {
                    let want = self.float_want_for(*dst);
                    let a = self.float_of(b, *lhs, want)?;
                    let c = self.float_of(b, *rhs, want)?;
                    let v = match op {
                        ArithOp::Add => b.ins().fadd(a, c),
                        ArithOp::Sub => b.ins().fsub(a, c),
                        ArithOp::Mul => b.ins().fmul(a, c),
                        ArithOp::Div => b.ins().fdiv(a, c),
                        ArithOp::Mod => return Err("float mod unsupported".to_string()),
                        ArithOp::BitAnd | ArithOp::BitOr | ArithOp::BitXor | ArithOp::Shl | ArithOp::Shr | ArithOp::Zshr => {
                            return Err("bitwise operations need `Int` operands".to_string())
                        }
                    };
                    self.set_float(b, *dst, v, want)?;
                    return Ok(());
                }
                let a = self.val(b, *lhs);
                let c = self.val(b, *rhs);
                if matches!(op, ArithOp::Div | ArithOp::Mod) {
                    return self.lower_checked_div(b, *span, *op, *dst, a, c, matches!(kind, NumKind::UInt));
                }
                let v = match op {
                    ArithOp::Add => b.ins().iadd(a, c),
                    ArithOp::Sub => b.ins().isub(a, c),
                    ArithOp::Mul => b.ins().imul(a, c),
                    ArithOp::Div | ArithOp::Mod => return Err("unreachable".to_string()),
                    ArithOp::BitAnd => b.ins().band(a, c),
                    ArithOp::BitOr => b.ins().bor(a, c),
                    ArithOp::BitXor => b.ins().bxor(a, c),
                    ArithOp::Shl | ArithOp::Shr | ArithOp::Zshr => {
                        let mask = b.ins().iconst(types::I64, 63);
                        let s = b.ins().band(c, mask);
                        match op {
                            ArithOp::Shl => b.ins().ishl(a, s),
                            ArithOp::Shr if matches!(kind, NumKind::UInt) => b.ins().ushr(a, s),
                            ArithOp::Shr => b.ins().sshr(a, s),
                            _ => b.ins().ushr(a, s),
                        }
                    }
                };
                self.set(b, *dst, v)?;
        Ok(())
    }

    pub(super) fn lower_checked_div(
        &mut self,
        b: &mut FunctionBuilder<'_>,
        span: diagnostics::Span,
        op: ArithOp,
        dst: Local,
        a: cranelift_codegen::ir::Value,
        c: cranelift_codegen::ir::Value,
        unsigned: bool,
    ) -> Result<(), String> {
        use cranelift_codegen::ir::condcodes::IntCC;
        let is_zero = b.ins().icmp_imm_s(IntCC::Equal, c, 0);
        let trap_bb = b.create_block();
        let ok_bb = b.create_block();
        b.ins().brif(is_zero, trap_bb, &[], ok_bb, &[]);
        b.switch_to_block(trap_bb);
        let callee = self.module.declare_func_in_func(self.fatal_span, &mut b.func);
        let msg = self.str_addr(b, "division by zero")?;
        let start = b.ins().iconst(types::I64, span.start as i64);
        let end = b.ins().iconst(types::I64, span.end as i64);
        b.ins().call(callee, &[msg, start, end]);
        let rs = self.ret_zeros(b);
        b.ins().return_(&rs);
        b.switch_to_block(ok_bb);
        b.seal_block(trap_bb);
        b.seal_block(ok_bb);
        if unsigned {
            let v = match op {
                ArithOp::Div => b.ins().udiv(a, c),
                _ => b.ins().urem(a, c),
            };
            self.set(b, dst, v)?;
            return Ok(());
        }
        let neg_one = b.ins().icmp_imm_s(IntCC::Equal, c, -1);
        let is_min = b.ins().icmp_imm_s(IntCC::Equal, a, i64::MIN);
        let ov = b.ins().band(neg_one, is_min);
        let one = b.ins().iconst(types::I64, 1);
        let den = b.ins().select(ov, one, c);
        let v = match op {
            ArithOp::Div => {
                let q = b.ins().sdiv(a, den);
                b.ins().select(ov, a, q)
            }
            _ => {
                let r = b.ins().srem(a, den);
                let z = b.ins().iconst(types::I64, 0);
                b.ins().select(ov, z, r)
            }
        };
        self.set(b, dst, v)?;
        Ok(())
    }

    pub(super) fn lower_fma(&mut self, b: &mut FunctionBuilder<'_>, ins: &Instr) -> Result<(), String> {
        let Instr::Fma { dst, a, b: bb, c, .. } = ins else {
            return Err("unreachable".to_string());
        };
                let want = self.float_want_for(*dst);
                let x = self.float_of(b, *a, want)?;
                let y = self.float_of(b, *bb, want)?;
                let z = self.float_of(b, *c, want)?;
                let v = b.ins().fma(x, y, z);
                self.set_float(b, *dst, v, want)?;
        Ok(())
    }

    pub(super) fn lower_cmp(&mut self, b: &mut FunctionBuilder<'_>, ins: &Instr) -> Result<(), String> {
        let Instr::Cmp { op, kind, dst, lhs, rhs , ..} = ins else {
            return Err("unreachable".to_string());
        };
                if matches!(kind, NumKind::Float(_)) {
                    use cranelift_codegen::ir::condcodes::FloatCC;
                    let want = if matches!(self.ftypes.get(*lhs as usize), Some(LirType::F64(_)))
                        || matches!(self.ftypes.get(*rhs as usize), Some(LirType::F64(_)))
                    {
                        types::F64
                    } else if matches!(self.ftypes.get(*lhs as usize), Some(LirType::F32(_)))
                        || matches!(self.ftypes.get(*rhs as usize), Some(LirType::F32(_)))
                    {
                        types::F32
                    } else {
                        types::F64
                    };
                    let a = self.float_of(b, *lhs, want)?;
                    let c = self.float_of(b, *rhs, want)?;
                    let cc = match op {
                        CmpOp::Eq => FloatCC::Equal,
                        CmpOp::NotEq => FloatCC::NotEqual,
                        CmpOp::Lt => FloatCC::LessThan,
                        CmpOp::LtEq => FloatCC::LessThanOrEqual,
                        CmpOp::Gt => FloatCC::GreaterThan,
                        CmpOp::GtEq => FloatCC::GreaterThanOrEqual,
                    };
                    let t = b.ins().fcmp(cc, a, c);
                    let v = b.ins().uextend(types::I64, t);
                    self.set(b, *dst, v)?;
                    return Ok(());
                }
                use cranelift_codegen::ir::condcodes::IntCC;
                let a = self.val(b, *lhs);
                let c = self.val(b, *rhs);
                let cc = match (op, matches!(kind, NumKind::UInt)) {
                    (CmpOp::Eq, _) => IntCC::Equal,
                    (CmpOp::NotEq, _) => IntCC::NotEqual,
                    (CmpOp::Lt, false) => IntCC::SignedLessThan,
                    (CmpOp::LtEq, false) => IntCC::SignedLessThanOrEqual,
                    (CmpOp::Gt, false) => IntCC::SignedGreaterThan,
                    (CmpOp::GtEq, false) => IntCC::SignedGreaterThanOrEqual,
                    (CmpOp::Lt, true) => IntCC::UnsignedLessThan,
                    (CmpOp::LtEq, true) => IntCC::UnsignedLessThanOrEqual,
                    (CmpOp::Gt, true) => IntCC::UnsignedGreaterThan,
                    (CmpOp::GtEq, true) => IntCC::UnsignedGreaterThanOrEqual,
                };
                let t = b.ins().icmp(cc, a, c);
                let v = b.ins().uextend(types::I64, t);
                self.set(b, *dst, v)?;
        Ok(())
    }

    pub(super) fn lower_not(&mut self, b: &mut FunctionBuilder<'_>, ins: &Instr) -> Result<(), String> {
        let Instr::Not { dst, src , ..} = ins else {
            return Err("unreachable".to_string());
        };
                let a = self.val(b, *src);
                let t = b.ins().icmp_imm_s(
                    cranelift_codegen::ir::condcodes::IntCC::Equal,
                    a,
                    0,
                );
                let v = b.ins().uextend(types::I64, t);
                self.set(b, *dst, v)?;
        Ok(())
    }

    pub(super) fn lower_neg(&mut self, b: &mut FunctionBuilder<'_>, ins: &Instr) -> Result<(), String> {
        let Instr::Neg { kind, dst, src , ..} = ins else {
            return Err("unreachable".to_string());
        };
                if matches!(kind, NumKind::Float(_)) {
                    let want = self.float_want_for(*src);
                    let a = self.float_of(b, *src, want)?;
                    let v = b.ins().fneg(a);
                    self.set_float(b, *dst, v, want)?;
                    return Ok(());
                }
                let a = self.val(b, *src);
                let v = b.ins().ineg(a);
                self.set(b, *dst, v)?;
        Ok(())
    }

    pub(super) fn lower_convert(&mut self, b: &mut FunctionBuilder<'_>, ins: &Instr) -> Result<(), String> {
        let Instr::Convert { dst, src, kind , ..} = ins else {
            return Err("unreachable".to_string());
        };
                let v = self.val(b, *src);
                match kind {
                    ConvertKind::IntToFloat(_) => {
                        let want = self.float_want_for(*dst);
                        let f = self.float_of(b, *src, want)?;
                        self.set_float(b, *dst, f, want)?;
                    }
                    ConvertKind::FloatToInt => {
                        use cranelift_codegen::ir::condcodes::FloatCC;
                        if matches!(self.ftypes.get(*src as usize), Some(LirType::F32(_))) {
                            let f = v;
                            let upper = b.ins().f32const(9223372036854775808.0_f32);
                            let lower = b.ins().f32const(-9223372036854775808.0_f32);
                            let zero_f = b.ins().f32const(0.0);
                            let nan = b.ins().fcmp(FloatCC::Unordered, f, f);
                            let high = b.ins().fcmp(FloatCC::GreaterThanOrEqual, f, upper);
                            let low = b.ins().fcmp(FloatCC::LessThan, f, lower);
                            let nan_or_high = b.ins().bor(nan, high);
                            let oob = b.ins().bor(nan_or_high, low);
                            let safe = b.ins().select(oob, zero_f, f);
                            let converted = b.ins().fcvt_to_sint(types::I64, safe);
                            let max_i = b.ins().iconst(types::I64, i64::MAX);
                            let min_i = b.ins().iconst(types::I64, i64::MIN);
                            let sat_high = b.ins().select(high, max_i, converted);
                            let i = b.ins().select(low, min_i, sat_high);
                            self.set(b, *dst, i)?;
                        } else {
                            let f = b.ins().bitcast(types::F64, MemFlagsData::new(), v);
                            let upper = b.ins().f64const(9223372036854775808.0_f64);
                            let lower = b.ins().f64const(-9223372036854775808.0_f64);
                            let zero_f = b.ins().f64const(0.0);
                            let nan = b.ins().fcmp(FloatCC::Unordered, f, f);
                            let high = b.ins().fcmp(FloatCC::GreaterThanOrEqual, f, upper);
                            let low = b.ins().fcmp(FloatCC::LessThan, f, lower);
                            let nan_or_high = b.ins().bor(nan, high);
                            let oob = b.ins().bor(nan_or_high, low);
                            let safe = b.ins().select(oob, zero_f, f);
                            let converted = b.ins().fcvt_to_sint(types::I64, safe);
                            let max_i = b.ins().iconst(types::I64, i64::MAX);
                            let min_i = b.ins().iconst(types::I64, i64::MIN);
                            let sat_high = b.ins().select(high, max_i, converted);
                            let i = b.ins().select(low, min_i, sat_high);
                            self.set(b, *dst, i)?;
                        }
                    }
                    ConvertKind::F32ToF64 => {
                        let f = if matches!(self.ftypes.get(*src as usize), Some(LirType::F32(_))) {
                            b.ins().fpromote(types::F64, v)
                        } else {
                            b.ins().bitcast(types::F64, MemFlagsData::new(), v)
                        };
                        let r = self.bits_of_f64(b, f);
                        self.set(b, *dst, r)?;
                    }
                    ConvertKind::F64ToF32 => {
                        let f = if matches!(self.ftypes.get(*src as usize), Some(LirType::F32(_))) {
                            v
                        } else {
                            let d = b.ins().bitcast(types::F64, MemFlagsData::new(), v);
                            b.ins().fdemote(types::F32, d)
                        };
                        self.set(b, *dst, f)?;
                    }
                }
        Ok(())
    }

    pub(super) fn lower_vec_new(&mut self, b: &mut FunctionBuilder<'_>, ins: &Instr) -> Result<(), String> {
        let Instr::VecNew { dst, kind, x, y, z, w , ..} = ins else {
            return Err("unreachable".to_string());
        };
                let lanes = [*x, *y, *z, *w];
                let mut v = match kind {
                    lir::instr::VecKind::F => {
                        let f = self.f32_of_lane(b, lanes[0])?;
                        b.ins().splat(types::F32X4, f)
                    }
                    lir::instr::VecKind::I => {
                        let i = self.i32_of_lane(b, lanes[0]);
                        b.ins().splat(types::I32X4, i)
                    }
                };
                for (i, l) in lanes.iter().enumerate().skip(1) {
                    v = match kind {
                        lir::instr::VecKind::F => {
                            let f = self.f32_of_lane(b, *l)?;
                            b.ins().insertlane(v, f, i as u8)
                        }
                        lir::instr::VecKind::I => {
                            let n = self.i32_of_lane(b, *l);
                            b.ins().insertlane(v, n, i as u8)
                        }
                    };
                }
                self.set(b, *dst, v)?;
        Ok(())
    }

    pub(super) fn lower_vec_splat(&mut self, b: &mut FunctionBuilder<'_>, ins: &Instr) -> Result<(), String> {
        let Instr::VecSplat { dst, kind, val , ..} = ins else {
            return Err("unreachable".to_string());
        };
                let v = match kind {
                    lir::instr::VecKind::F => {
                        let f = self.f32_of_lane(b, *val)?;
                        b.ins().splat(types::F32X4, f)
                    }
                    lir::instr::VecKind::I => {
                        let n = self.i32_of_lane(b, *val);
                        b.ins().splat(types::I32X4, n)
                    }
                };
                self.set(b, *dst, v)?;
        Ok(())
    }

    pub(super) fn lower_vec_extract(&mut self, b: &mut FunctionBuilder<'_>, ins: &Instr) -> Result<(), String> {
        let Instr::VecExtract { dst, vec, lane, span , ..} = ins else {
            return Err("unreachable".to_string());
        };
                let v = self.val(b, *vec);
                let l = self.val(b, *lane);
                let three = b.ins().iconst(types::I64, 3);
                let oob = b.ins().icmp(
                    cranelift_codegen::ir::condcodes::IntCC::UnsignedGreaterThan,
                    l,
                    three,
                );
                let ok_bb = b.create_block();
                let trap_bb = b.create_block();
                b.ins().brif(oob, trap_bb, &[], ok_bb, &[]);
                b.switch_to_block(trap_bb);
                let callee = self.module.declare_func_in_func(self.fatal_span, &mut b.func);
                let msg = self.str_addr(b, "vector lane out of range")?;
                let start = b.ins().iconst(types::I64, span.start as i64);
                let end = b.ins().iconst(types::I64, span.end as i64);
                b.ins().call(callee, &[msg, start, end]);
                let rs = self.ret_zeros(b);
                b.ins().return_(&rs);
                b.switch_to_block(ok_bb);
                b.seal_block(trap_bb);
                b.seal_block(ok_bb);
                let is_float = matches!(self.ftypes.get(*vec as usize), Some(LirType::Vec4f));
                let e = self.vec_extract_dyn(b, v, l, is_float);
                if is_float {
                    let r = self.i64_of_f32(b, e);
                    self.set(b, *dst, r)?;
                } else {
                    let r = self.i64_of_i32(b, e);
                    self.set(b, *dst, r)?;
                }
        Ok(())
    }

    pub(super) fn lower_vec_insert(&mut self, b: &mut FunctionBuilder<'_>, ins: &Instr) -> Result<(), String> {
        let Instr::VecInsert { dst, vec, lane, val , ..} = ins else {
            return Err("unreachable".to_string());
        };
                let v = self.val(b, *vec);
                let is_float = matches!(self.ftypes.get(*vec as usize), Some(LirType::Vec4f));
                let n = if is_float {
                    self.f32_of_lane(b, *val)?
                } else {
                    self.i32_of_lane(b, *val)
                };
                let r = b.ins().insertlane(v, n, *lane);
                self.set(b, *dst, r)?;
        Ok(())
    }

    pub(super) fn lower_vec_arith(&mut self, b: &mut FunctionBuilder<'_>, ins: &Instr) -> Result<(), String> {
        let Instr::VecArith { dst, op, kind, lhs, rhs , ..} = ins else {
            return Err("unreachable".to_string());
        };
                use lir::instr::VecOp;
                let a = self.val(b, *lhs);
                let c = self.val(b, *rhs);
                let v = match (kind, op) {
                    (lir::instr::VecKind::F, VecOp::Add) => b.ins().fadd(a, c),
                    (lir::instr::VecKind::F, VecOp::Sub) => b.ins().fsub(a, c),
                    (lir::instr::VecKind::F, VecOp::Mul) => b.ins().fmul(a, c),
                    (lir::instr::VecKind::F, VecOp::Div) => b.ins().fdiv(a, c),
                    (lir::instr::VecKind::F, VecOp::Min) | (lir::instr::VecKind::F, VecOp::Max) => {
                        let want_min = matches!(op, VecOp::Min);
                        let fz = b.ins().f32const(0.0);
                        let mut r = b.ins().splat(types::F32X4, fz);
                        for i in 0..4u8 {
                            let x = b.ins().extractlane(a, i);
                            let y = b.ins().extractlane(c, i);
                            let m = if want_min { b.ins().fmin(x, y) } else { b.ins().fmax(x, y) };
                            let xnan = b.ins().fcmp(
                                cranelift_codegen::ir::condcodes::FloatCC::Unordered,
                                x,
                                x,
                            );
                            let ynan = b.ins().fcmp(
                                cranelift_codegen::ir::condcodes::FloatCC::Unordered,
                                y,
                                y,
                            );
                            let t = b.ins().select(xnan, y, m);
                            let q = b.ins().select(ynan, x, t);
                            r = b.ins().insertlane(r, q, i);
                        }
                        r
                    }
                    (lir::instr::VecKind::I, VecOp::Add) => b.ins().iadd(a, c),
                    (lir::instr::VecKind::I, VecOp::Sub) => b.ins().isub(a, c),
                    (lir::instr::VecKind::I, VecOp::Mul) => b.ins().imul(a, c),
                    (lir::instr::VecKind::I, VecOp::Div)
                    | (lir::instr::VecKind::I, VecOp::Min)
                    | (lir::instr::VecKind::I, VecOp::Max) => {
                        let zero = b.ins().iconst(types::I32, 0);
                        let mut r = b.ins().splat(types::I32X4, zero);
                        for i in 0..4u8 {
                            let x = b.ins().extractlane(a, i);
                            let y = b.ins().extractlane(c, i);
                            let q = match op {
                                VecOp::Div => b.ins().sdiv(x, y),
                                VecOp::Min => b.ins().smin(x, y),
                                _ => b.ins().smax(x, y),
                            };
                            r = b.ins().insertlane(r, q, i);
                        }
                        r
                    }
                };
                self.set(b, *dst, v)?;
        Ok(())
    }

    pub(super) fn lower_vec_unary(&mut self, b: &mut FunctionBuilder<'_>, ins: &Instr) -> Result<(), String> {
        let Instr::VecUnary { dst, op, src , ..} = ins else {
            return Err("unreachable".to_string());
        };
                let a = self.val(b, *src);
                let v = match op {
                    lir::instr::VecUnaryOp::Sqrt => b.ins().sqrt(a),
                };
                self.set(b, *dst, v)?;
        Ok(())
    }

    pub(super) fn lower_vec_dot(&mut self, b: &mut FunctionBuilder<'_>, ins: &Instr) -> Result<(), String> {
        let Instr::VecDot { dst, lhs, rhs , ..} = ins else {
            return Err("unreachable".to_string());
        };
                let a = self.val(b, *lhs);
                let c = self.val(b, *rhs);
                let a0 = b.ins().extractlane(a, 0);
                let c0 = b.ins().extractlane(c, 0);
                let a1 = b.ins().extractlane(a, 1);
                let c1 = b.ins().extractlane(c, 1);
                let a2 = b.ins().extractlane(a, 2);
                let c2 = b.ins().extractlane(c, 2);
                let a3 = b.ins().extractlane(a, 3);
                let c3 = b.ins().extractlane(c, 3);
                let p0 = b.ins().fmul(a0, c0);
                let p1 = b.ins().fmul(a1, c1);
                let p2 = b.ins().fmul(a2, c2);
                let p3 = b.ins().fmul(a3, c3);
                let s = b.ins().f32const(0.0);
                let s = b.ins().fadd(s, p0);
                let s = b.ins().fadd(s, p1);
                let s = b.ins().fadd(s, p2);
                let s = b.ins().fadd(s, p3);
                let r = self.i64_of_f32(b, s);
                self.set(b, *dst, r)?;
        Ok(())
    }
}
