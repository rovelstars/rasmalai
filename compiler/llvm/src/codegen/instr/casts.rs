use super::*;

fn width_copy(cx: &mut FnCx, dst: Local, src: Local) -> Result<bool, Diagnostic> {
    if dst == src {
        return Ok(false);
    }
    let (s, d) = (
        cx.ftypes.get(src as usize).cloned(),
        cx.ftypes.get(dst as usize).cloned(),
    );
    let (Some(s), Some(d)) = (s, d) else {
        return Ok(false);
    };
    match float_width_target(&s, &d) {
        Some(to_f32) => {
            let f = float_of(cx, src, to_f32)?;
            store_float(cx, dst, f)?;
            Ok(true)
        }
        None => Ok(false),
    }
}

pub(super) fn lower_casts(
    cx: &mut FnCx,
    lir: &Module,
    ins: &Instr,
    fname: &str,
) -> Result<(), Diagnostic> {
    let _ = fname;
    let _ = lir;
    match ins {
        Instr::Const { dst, lit, .. } => match lit {
            Lit::Str(text) => {
                let v = str_addr(cx, text)?;
                store(cx, *dst, v.into())?;
            }
            _ => {
                let v = match lit {
                    Lit::Int(i) => cx.context.i64_type().const_int(*i as u64, true),
                    Lit::UInt(i) => cx.context.i64_type().const_int(*i, false),
                    Lit::Bool(b) => cx.context.i64_type().const_int(*b as u64, false),
                    Lit::Null => cx.context.i64_type().const_zero(),
                    Lit::Float(f, _) => {
                        if matches!(cx.ftypes.get(*dst as usize), Some(LirType::F32(_))) {
                            cx.context
                                .i64_type()
                                .const_int((*f as f32).to_bits() as u64, false)
                        } else {
                            cx.context.i64_type().const_int(f.to_bits(), false)
                        }
                    }
                    _ => return Err(Diagnostic::new(Code::E108, "llvm subset: non-scalar const")),
                };
                store(cx, *dst, v.into())?;
            }
        },
        Instr::Cast { dst, src, .. } => {
            let dst_hold = matches!(
                cx.ftypes.get(*dst as usize),
                Some(LirType::Obj(_))
                    | Some(LirType::Str)
                    | Some(LirType::Array(_))
                    | Some(LirType::Enum(_))
                    | Some(LirType::Closure)
                    | Some(LirType::Error)
            );
            if width_copy(cx, *dst, *src)? {
            } else if dst_hold && *dst != *src {
                let v = load(cx, *src)?;
                store(cx, *dst, v.into())?;
                let retained = cx
                    .copy_retain_ok
                    .get(&(cx.cur_block, cx.cur_instr))
                    .copied();
                if retained == Some(false) && !cx.stack.contains(src) {
                    cx.owned.remove(src);
                    cx.builder
                        .build_store(
                            cx.locals[*src as usize],
                            cx.context.i64_type().const_zero(),
                        )
                        .map_err(err)?;
                } else if retained.is_none() && !cx.stack.contains(src) {
                    cx.owned.remove(src);
                    cx.ever_owned.remove(src);
                }
                if !cx.stack.contains(dst) {
                    if retained == Some(true) {
                        retain_val(cx, lir, *src, v)?;
                    }
                    own(cx, *dst);
                }
            } else {
                let v = load(cx, *src)?;
                store(cx, *dst, v.into())?;
            }
        }
        Instr::Copy { dst, src, .. } => {
            let src_hold = matches!(
                cx.ftypes.get(*src as usize),
                Some(LirType::Obj(_))
                    | Some(LirType::Str)
                    | Some(LirType::Array(_))
                    | Some(LirType::Enum(_))
                    | Some(LirType::Closure)
                    | Some(LirType::Error)
            );
            let dst_hold = matches!(
                cx.ftypes.get(*dst as usize),
                Some(LirType::Obj(_))
                    | Some(LirType::Str)
                    | Some(LirType::Array(_))
                    | Some(LirType::Enum(_))
                    | Some(LirType::Closure)
                    | Some(LirType::Error)
            );
            let dst_any = matches!(cx.ftypes.get(*dst as usize), Some(LirType::Any));
            if width_copy(cx, *dst, *src)? {
            } else if dst_any && *dst != *src {
                let v = load(cx, *src)?;
                let slot_move = cx
                    .copy_retain_ok
                    .get(&(cx.cur_block, cx.cur_instr))
                    .copied()
                    == Some(false);
                if slot_move {
                    store(cx, *dst, v.into())?;
                    cx.owned.remove(src);
                    cx.builder
                        .build_store(
                            cx.locals[*src as usize],
                            cx.context.i64_type().const_zero(),
                        )
                        .map_err(err)?;
                } else {
                    any_retain_val(cx, v)?;
                    store(cx, *dst, v.into())?;
                }
                if !cx.stack.contains(dst) {
                    own(cx, *dst);
                }
            } else if dst_hold && *dst != *src {
                let v = load(cx, *src)?;
                store(cx, *dst, v.into())?;
                if src_hold && !cx.stack.contains(src) {
                    let retained = cx
                        .copy_retain_ok
                        .get(&(cx.cur_block, cx.cur_instr))
                        .copied();
                    let borrowed = retained.unwrap_or_else(|| !cx.owned.contains(src));
                    if retained == Some(false) {
                        cx.owned.remove(src);
                        cx.builder
                            .build_store(
                                cx.locals[*src as usize],
                                cx.context.i64_type().const_zero(),
                            )
                            .map_err(err)?;
                    } else if retained.is_none() {
                        cx.owned.remove(src);
                        cx.ever_owned.remove(src);
                    }
                    if borrowed && !cx.stack.contains(dst) {
                        // Borrow: src is a borrowed parameter, literal, or
                        // another unowned alias, so dst cannot inherit a
                        // counted reference. Take our own: without this
                        // retain, a later release-old (or scope drain) on
                        // dst would free memory dst does not own (a callee
                        // releases nothing it did not retain).
                        retain_val(cx, lir, *src, v)?;
                    }
                    if !cx.stack.contains(dst) {
                        own(cx, *dst);
                    }
                } else if !cx.stack.contains(dst) {
                    if matches!(cx.ftypes.get(*src as usize), Some(LirType::Any)) {
                        retain_val(cx, lir, *src, v)?;
                    }
                    own(cx, *dst);
                }
            } else {
                match cx.ftypes.get(*src as usize) {
                    Some(LirType::Vec4f) | Some(LirType::Vec4i) => {
                        let v = load_vec(cx, *src)?;
                        store(cx, *dst, v.into())?;
                    }
                    _ => {
                        let v = load(cx, *src)?;
                        store(cx, *dst, v.into())?;
                    }
                }
            }
        }
        Instr::Convert { dst, src, kind, .. } => {
            let f64t = cx.context.f64_type();
            let f32t = cx.context.f32_type();
            match kind {
                ConvertKind::IntToFloat(_) => {
                    let want_f32 = dst_is_f32(cx, *dst, &[*src]);
                    let f = float_of(cx, *src, want_f32)?;
                    store_float(cx, *dst, f)?;
                }
                ConvertKind::F32ToF64 => {
                    let f = float_of(cx, *src, true)?;
                    let d = cx.builder.build_float_ext(f, f64t, "f").map_err(err)?;
                    store_float(cx, *dst, d)?;
                }
                ConvertKind::F64ToF32 => {
                    let f = float_of(cx, *src, false)?;
                    let d = cx.builder.build_float_trunc(f, f32t, "f").map_err(err)?;
                    store_float(cx, *dst, d)?;
                }
                ConvertKind::FloatToInt => {
                    let f = double_of(cx, *src)?;
                    let f64t = cx.context.f64_type();
                    let i64t = cx.context.i64_type();
                    let upper = f64t.const_float(9223372036854775808.0);
                    let lower = f64t.const_float(-9223372036854775808.0);
                    let zero_f = f64t.const_zero();
                    let nan = cx
                        .builder
                        .build_float_compare(FloatPredicate::UNO, f, f, "nan")
                        .map_err(err)?;
                    let high = cx
                        .builder
                        .build_float_compare(FloatPredicate::OGE, f, upper, "high")
                        .map_err(err)?;
                    let low = cx
                        .builder
                        .build_float_compare(FloatPredicate::OLT, f, lower, "low")
                        .map_err(err)?;
                    let oob = cx.builder.build_or(nan, high, "oob").map_err(err)?;
                    let oob = cx.builder.build_or(oob, low, "oob").map_err(err)?;
                    let safe = cx
                        .builder
                        .build_select(oob, zero_f, f, "safe")
                        .map_err(err)?
                        .into_float_value();
                    let converted = cx
                        .builder
                        .build_float_to_signed_int(safe, i64t, "i")
                        .map_err(err)?;
                    let sat_high = cx
                        .builder
                        .build_select(
                            high,
                            i64t.const_int(i64::MAX as u64, false),
                            converted,
                            "sat_high",
                        )
                        .map_err(err)?
                        .into_int_value();
                    let result = cx
                        .builder
                        .build_select(
                            low,
                            i64t.const_int(i64::MIN as u64, false),
                            sat_high,
                            "sat_low",
                        )
                        .map_err(err)?
                        .into_int_value();
                    store(cx, *dst, result.into())?;
                }
            }
        }
        Instr::Concat { dst, lhs, rhs, .. } => {
            let a = load(cx, *lhs)?;
            let b = load(cx, *rhs)?;
            let pa = as_ptr(cx, a)?;
            let pb = as_ptr(cx, b)?;
            let site = cx
                .builder
                .build_call(cx.concat, &[pa.into(), pb.into()], "")
                .map_err(err)?;
            match site.try_as_basic_value() {
                ValueKind::Basic(v) => {
                    let r = cx
                        .builder
                        .build_ptr_to_int(v.into_pointer_value(), cx.context.i64_type(), "")
                        .map_err(err)?;
                    store(cx, *dst, r.into())?;
                    own(cx, *dst);
                }
                ValueKind::Instruction(_) => {
                    return Err(Diagnostic::new(
                        Code::E108,
                        "llvm subset: concat returned void",
                    ));
                }
            }
        }
        Instr::ToStr { dst, src, .. } => {
            let site = match cx.ftypes.get(*src as usize) {
                Some(LirType::Any) => {
                    let v = load(cx, *src)?;
                    cx.builder
                        .build_call(cx.any_to_str, &[v.into()], "")
                        .map_err(err)?
                }
                Some(LirType::I64) | Some(LirType::I8) => {
                    let v = load(cx, *src)?;
                    cx.builder
                        .build_call(cx.int_to_str, &[v.into()], "")
                        .map_err(err)?
                }
                Some(LirType::U64) => {
                    let v = load(cx, *src)?;
                    cx.builder
                        .build_call(cx.uint_to_str, &[v.into()], "")
                        .map_err(err)?
                }
                Some(LirType::F64(_)) => {
                    let v = load(cx, *src)?;
                    cx.builder
                        .build_call(cx.float_to_str, &[v.into()], "")
                        .map_err(err)?
                }
                Some(LirType::F32(_)) => {
                    let v = float_of(cx, *src, true)?;
                    cx.builder
                        .build_call(cx.float32_to_str, &[v.into()], "")
                        .map_err(err)?
                }
                _ => {
                    return Err(Diagnostic::new(
                        Code::E108,
                        "llvm subset: tostr of non-scalar",
                    ));
                }
            };
            match site.try_as_basic_value() {
                ValueKind::Basic(rv) => {
                    let r = cx
                        .builder
                        .build_ptr_to_int(rv.into_pointer_value(), cx.context.i64_type(), "")
                        .map_err(err)?;
                    store(cx, *dst, r.into())?;
                    own(cx, *dst);
                }
                ValueKind::Instruction(_) => {
                    return Err(Diagnostic::new(
                        Code::E108,
                        "llvm subset: to_str returned void",
                    ));
                }
            }
        }
        _ => {
            return Err(Diagnostic::new(
                Code::E108,
                "llvm subset: unsupported instr",
            ));
        }
    }
    Ok(())
}
