use super::*;

thread_local! {
    static INTERP_TLS: std::cell::RefCell<std::collections::HashMap<usize, Value>> =
        std::cell::RefCell::new(std::collections::HashMap::new());
}

fn heap_owning_ty(t: &LirType) -> bool {
    matches!(
        t,
        LirType::Obj(_)
            | LirType::Array(_)
            | LirType::Enum(_)
            | LirType::Closure
            | LirType::Any
            | LirType::Error
    )
}

impl<'a> Machine<'a> {
    pub(super) fn exec(&mut self, fr: &mut Frame, ins: &Instr) -> Result<(), ExecError> {
        if let Some(f) = self.fuel {
            if f == 0 {
                return Err(ExecError::Fatal(
                    "comptime fuel exhausted".to_string(),
                ));
            }
            self.fuel = Some(f - 1);
        }
        match ins {
            Instr::Const { dst, lit , ..} => {
                let dst32 = matches!(self.local_ty(fr, *dst), LirType::F32(_));
                fr.locals[*dst as usize] = match lit {
                    Lit::Int(i) => Value::Int(*i),
                    Lit::UInt(i) => Value::UInt(*i),
                    Lit::Float(f, k) => Value::Float(
                        if dst32 { *f as f32 as f64 } else { *f },
                        *k,
                    ),
                    Lit::Bool(b) => Value::Bool(*b),
                    Lit::Str(s) => Value::Str(self.lit_str(s)),
                    Lit::Null => Value::Null,
                };
            }
            Instr::Copy { dst, src , ..} => {
                if dst != src {
                    let dst_any = matches!(self.local_ty(fr, *dst), LirType::Any);
                    let src_any = matches!(self.local_ty(fr, *src), LirType::Any);
                    let dst_heap = heap_owning_ty(self.local_ty(fr, *dst));
                    let src_heap = heap_owning_ty(self.local_ty(fr, *src));
                    if dst_any || src_any {
                        if fr.owned.contains(dst) {
                            self.drop_local(fr, *dst)?;
                        }
                        let v = fr.locals[*src as usize].clone();
                        fr.locals[*dst as usize] = self.shared(v);
                        if dst_heap {
                            self.own(fr, *dst);
                        }
                    } else if dst_heap || src_heap {
                        self.copy_heap(fr, *dst, *src)?;
                    } else {
                        if fr.owned.contains(dst) {
                            self.drop_local(fr, *dst)?;
                        }
                        let mut v = fr.locals[*src as usize].clone();
                        if matches!(self.local_ty(fr, *dst), LirType::F32(_)) {
                            if let Value::Float(f, k) = v {
                                v = Value::Float(f as f32 as f64, k);
                            }
                        }
                        fr.locals[*dst as usize] = self.shared(v);
                    }
                }
            }
            Instr::Convert { dst, src, kind , ..} => {
                let dst32 = matches!(self.local_ty(fr, *dst), LirType::F32(_));
                let narrow = |f: f64, k: FloatKind| -> Value {
                    if dst32 {
                        Value::Float(f as f32 as f64, k)
                    } else {
                        Value::Float(f, k)
                    }
                };
                let r = match kind {
                    ConvertKind::IntToFloat(k) => match &fr.locals[*src as usize] {
                        Value::Int(i) => narrow(*i as f64, *k),
                        Value::Float(f, _) => narrow(*f, *k),
                        _ => return Err(ExecError::Fatal("int-to-float of non-number".to_string())),
                    },
                    ConvertKind::FloatToInt => match &fr.locals[*src as usize] {
                        Value::Float(f, _) => Value::Int(*f as i64),
                        Value::Int(i) => Value::Int(*i),
                        _ => return Err(ExecError::Fatal("float-to-int of non-number".to_string())),
                    },
                    ConvertKind::F32ToF64 => match &fr.locals[*src as usize] {
                        Value::Float(f, k) => Value::Float(*f, *k),
                        _ => return Err(ExecError::Fatal("float-to-float of non-number".to_string())),
                    },
                    ConvertKind::F64ToF32 => match &fr.locals[*src as usize] {
                        Value::Float(f, k) => narrow(*f, *k),
                        _ => return Err(ExecError::Fatal("float-to-float of non-number".to_string())),
                    },
                };
                fr.locals[*dst as usize] = r;
            }
            Instr::Arith { op, kind, dst, lhs, rhs, .. } => {
                if *op == ArithOp::Add {
                    if let (Value::Obj { .. }, Value::Int(off)) =
                        (&fr.locals[*lhs as usize], &fr.locals[*rhs as usize])
                    {
                        let base = fr.locals[*lhs as usize].clone();
                        let off = *off;
                        self.ptr_seq += 1;
                        let id = self.ptr_seq;
                        self.arena_tokens.insert(id, (base, off));
                        fr.locals[*dst as usize] = Value::StackToken(id);
                        return Ok(());
                    }
                }
                let dst32 = matches!(self.local_ty(fr, *dst), LirType::F32(_));
                let r = if dst32 {
                    let (a, ak) = num(&fr.locals[*lhs as usize])?;
                    let (b, _) = num(&fr.locals[*rhs as usize])?;
                    let (x, y) = (a as f32, b as f32);
                    let v = match op {
                        ArithOp::Add => x + y,
                        ArithOp::Sub => x - y,
                        ArithOp::Mul => x * y,
                        ArithOp::Div => x / y,
                        ArithOp::Mod => x % y,
                        _ => {
                            return Err(ExecError::Fatal(
                                "bitwise operations need `Int` operands".to_string(),
                            ))
                        }
                    };
                    Value::Float(v as f64, ak)
                } else {
                    arith(
                        *op,
                        *kind,
                        &fr.locals[*lhs as usize],
                        &fr.locals[*rhs as usize],
                    )?
                };
                fr.locals[*dst as usize] = r;
            }
            Instr::Fma { dst, a, b, c, .. } => {
                let (x, xk) = num(&fr.locals[*a as usize])?;
                let (y, yk) = num(&fr.locals[*b as usize])?;
                let (z, zk) = num(&fr.locals[*c as usize])?;
                let fast = xk == FloatKind::Fast || yk == FloatKind::Fast || zk == FloatKind::Fast;
                let k = if fast { FloatKind::Fast } else { FloatKind::Strict };
                let r = if matches!(self.local_ty(fr, *dst), LirType::F32(_)) {
                    (x as f32).mul_add(y as f32, z as f32) as f64
                } else {
                    x.mul_add(y, z)
                };
                fr.locals[*dst as usize] = Value::Float(r, k);
            }
            Instr::Cmp { op, kind, dst, lhs, rhs, .. } => {
                let r = cmp(
                    *op,
                    *kind,
                    &fr.locals[*lhs as usize],
                    &fr.locals[*rhs as usize],
                )?;
                fr.locals[*dst as usize] = Value::Bool(r);
            }
            Instr::Not { dst, src , ..} => {
                let r = !fr.locals[*src as usize].truthy();
                fr.locals[*dst as usize] = Value::Bool(r);
            }
            Instr::Neg { dst, src, .. } => {
                fr.locals[*dst as usize] = match &fr.locals[*src as usize] {
                    Value::Int(i) => Value::Int(i.wrapping_neg()),
                    Value::UInt(i) => Value::UInt(i.wrapping_neg()),
                    Value::Float(f, k) => Value::Float(-f, *k),
                    v => {
                        return Err(ExecError::Fatal(format!("neg of {}", v.display())));
                    }
                };
            }
            Instr::Concat { dst, lhs, rhs , ..} => {
                if let (Value::Str(a), Value::Str(b)) =
                    (&fr.locals[*lhs as usize], &fr.locals[*rhs as usize])
                {
                    let mut s = String::with_capacity(a.len() + b.len());
                    s.push_str(a);
                    s.push_str(b);
                    fr.locals[*dst as usize] = Value::Str(std::sync::Arc::from(s));
                } else {
                    let mut s = String::with_capacity(64);
                    self.write_pretty(&fr.locals[*lhs as usize], &mut s);
                    self.write_pretty(&fr.locals[*rhs as usize], &mut s);
                    fr.locals[*dst as usize] = Value::Str(std::sync::Arc::from(s));
                }
            }
            Instr::ToStr { dst, src , ..} => {
                if let Value::Str(s) = &fr.locals[*src as usize] {
                    let v = Value::Str(s.clone());
                    fr.locals[*dst as usize] = v;
                } else {
                    let s = self.to_pretty(&fr.locals[*src as usize]);
                    fr.locals[*dst as usize] = Value::Str(std::sync::Arc::from(s));
                }
            }
            Instr::Range { dst, lo, hi, inclusive , ..} => {
                let (a, b) = match (
                    &fr.locals[*lo as usize],
                    &fr.locals[*hi as usize],
                ) {
                    (Value::Int(a), Value::Int(b)) => (*a, *b),
                    _ => return Err(ExecError::Fatal("range bounds must be ints".to_string())),
                };
                fr.locals[*dst as usize] = Value::Range(std::sync::Arc::new(crate::value::RangeVal {
                    lo: a,
                    hi: b,
                    inclusive: *inclusive,
                    step: 1,
                }));
            }
            Instr::Stride { dst, range, step , ..} => {
                let (lo, hi, incl) = match &fr.locals[*range as usize] {
                    Value::Range(r) => (r.lo, r.hi, r.inclusive),
                    v => {
                        return Err(ExecError::Fatal(format!(
                            "stride of {}",
                            v.display()
                        )));
                    }
                };
                let st = match &fr.locals[*step as usize] {
                    Value::Int(i) => *i,
                    _ => return Err(ExecError::Fatal("stride step must be int".to_string())),
                };
                fr.locals[*dst as usize] = Value::Range(std::sync::Arc::new(crate::value::RangeVal {
                    lo,
                    hi,
                    inclusive: incl,
                    step: st,
                }));
            }
            Instr::RangeLo { dst, range , ..} => {
                let lo = match &fr.locals[*range as usize] {
                    Value::Range(r) => r.lo,
                    v => return Err(ExecError::Fatal(format!("rangeof {}", v.display()))),
                };
                fr.locals[*dst as usize] = Value::Int(lo);
            }
            Instr::RangeHi { dst, range , ..} => {
                let hi = match &fr.locals[*range as usize] {
                    Value::Range(r) => r.hi,
                    v => return Err(ExecError::Fatal(format!("rangeof {}", v.display()))),
                };
                fr.locals[*dst as usize] = Value::Int(hi);
            }
            Instr::RangeStep { dst, range , ..} => {
                let st = match &fr.locals[*range as usize] {
                    Value::Range(r) => r.step,
                    v => return Err(ExecError::Fatal(format!("rangeof {}", v.display()))),
                };
                fr.locals[*dst as usize] = Value::Int(st);
            }
            Instr::ArrayNew { dst, cap, .. } => {
                if fr.owned.contains(dst) {
                    self.drop_local(fr, *dst)?;
                }
                let id = self.arrays.alloc(*cap);
                fr.locals[*dst as usize] = Value::Array { id };
                self.own(fr, *dst);
            }
            Instr::ArrayPush { arr, value, .. } => {
                let v = fr.locals[*value as usize].clone();
                match &fr.locals[*arr as usize] {
                    Value::Array { id } => {
                        let sv = self.shared(v);
                        match self.arrays.with_live(*id, |live| live.elems.push(sv)) {
                            Some(()) => {}
                            None => return Err(ExecError::Fatal("push on dead array".to_string())),
                        }
                    }
                    o => {
                        return Err(ExecError::Fatal(format!(
                            "push on {}",
                            o.display()
                        )));
                    }
                }
            }
            Instr::ArrayPop { dst, arr , ..} => {
                let v = match &fr.locals[*arr as usize] {
                    Value::Array { id } => match self
                        .arrays
                        .with_live(*id, |live| live.elems.pop().unwrap_or(Value::Null))
                    {
                        Some(v) => v,
                        None => return Err(ExecError::Fatal("pop on dead array".to_string())),
                    },
                    o => {
                        return Err(ExecError::Fatal(format!("pop on {}", o.display())));
                    }
                };
                if fr.owned.contains(dst) && !heap_alias(&fr.locals[*dst as usize], &v) {
                    self.drop_local(fr, *dst)?;
                }
                fr.locals[*dst as usize] = v;
                if heap_owning_ty(self.local_ty(fr, *dst)) {
                    self.own(fr, *dst);
                }
            }
            Instr::ArrayLen { dst, arr , ..} => {
                let n = match &fr.locals[*arr as usize] {
                    Value::Array { id } => match self.arrays.len(*id) {
                        Some(n) => n as i64,
                        None => return Err(ExecError::Fatal("len of dead array".to_string())),
                    },
                    Value::Str(s) => s.len() as i64,
                    o => {
                        return Err(ExecError::Fatal(format!("len of {}", o.display())));
                    }
                };
                fr.locals[*dst as usize] = Value::Int(n);
            }
            Instr::ArrayGet { dst, arr, index, unchecked, .. } => {
                let ix = match &fr.locals[*index as usize] {
                    Value::Int(i) => *i,
                    _ => return Err(ExecError::Fatal("index must be int".to_string())),
                };
                let v = match &fr.locals[*arr as usize] {
                    Value::Array { id } => {
                        let hit = self.arrays.with_live(*id, |live| {
                            if *unchecked {
                                Some(live.elems.get(ix as usize).cloned().unwrap_or(Value::Null))
                            } else if ix >= 0 {
                                live.elems.get(ix as usize).cloned()
                            } else {
                                None
                            }
                        });
                        match hit {
                            Some(Some(v)) => v,
                            _ => {
                                return Err(ExecError::Throw(Value::Error(std::sync::Arc::new(ErrorVal {
                                    tag: "Panic".to_string(),
                                    message: "index out of bounds".to_string(),
                                }))));
                            }
                        }
                    },
                    o => {
                        return Err(ExecError::Fatal(format!("index on {}", o.display())));
                    }
                };
                if fr.owned.contains(dst) {
                    self.drop_local(fr, *dst)?;
                }
                if let Value::Pointer(ph) = &v {
                    if self.json_maps.contains(ph) {
                        self.json_retain_ref(*ph);
                    }
                }
                fr.locals[*dst as usize] = self.shared(v);
                if heap_owning_ty(self.local_ty(fr, *dst)) {
                    self.own(fr, *dst);
                }
            }
            Instr::ArraySet { arr, index, value, unchecked, .. } => {
                let ix = match &fr.locals[*index as usize] {
                    Value::Int(i) => *i,
                    _ => return Err(ExecError::Fatal("index must be int".to_string())),
                };
                let v = fr.locals[*value as usize].clone();
                let old = match &fr.locals[*arr as usize] {
                    Value::Array { id } => {
                        let sv = self.shared(v);
                        let hit = self.arrays.with_live(*id, |live| {
                            if *unchecked {
                                Some(match live.elems.get_mut(ix as usize) {
                                    Some(slot) => std::mem::replace(slot, sv),
                                    None => Value::Null,
                                })
                            } else if ix >= 0 {
                                live.elems.get_mut(ix as usize).map(|slot| std::mem::replace(slot, sv))
                            } else {
                                None
                            }
                        });
                        match hit {
                            Some(Some(old)) => old,
                            _ => {
                                return Err(ExecError::Throw(Value::Error(std::sync::Arc::new(ErrorVal {
                                    tag: "Panic".to_string(),
                                    message: "index out of bounds".to_string(),
                                }))));
                            }
                        }
                    }
                    o => {
                        return Err(ExecError::Fatal(format!("index-set on {}", o.display())));
                    }
                };
                self.drop_value(old)?;
            }
            Instr::ObjNew { dst, class, .. } => {
                let desc = self.module.classes.get(*class);
                let n = desc.map(|c| c.fields.len()).unwrap_or(0);
                let is_struct = desc.map(|c| c.is_struct).unwrap_or(false);
                if fr.owned.contains(dst) {
                    self.drop_local(fr, *dst)?;
                }
                if is_struct {
                    fr.locals[*dst as usize] = Value::Struct {
                        class: *class,
                        fields: std::sync::Arc::from(vec![Value::Null; n]),
                    };
                } else {
                    let (slot, epoch) = self.arena.alloc(*class, vec![Value::Null; n]);
                    fr.locals[*dst as usize] = Value::Obj { slot, epoch };
                    self.own(fr, *dst);
                }
            }
            Instr::ObjNewArena { dst, arena, class, .. } => {
                let desc = self.module.classes.get(*class);
                let n = desc.map(|c| c.fields.len()).unwrap_or(0);
                let is_struct = desc.map(|c| c.is_struct).unwrap_or(false);
                if fr.owned.contains(dst) {
                    self.drop_local(fr, *dst)?;
                }
                if is_struct {
                    fr.locals[*dst as usize] = Value::Struct {
                        class: *class,
                        fields: std::sync::Arc::from(vec![Value::Null; n]),
                    };
                } else {
                    let (slot, epoch) = self.arena.alloc(*class, vec![Value::Null; n]);
                    let v = Value::Obj { slot, epoch };
                    fr.locals[*dst as usize] = v.clone();
                    let handle = match &fr.locals[*arena as usize] {
                        Value::Int(h) => *h,
                        _ => 0,
                    };
                    self.arena_tracked.entry(handle).or_default().push(v);
                }
            }
            Instr::StackAlloc { dst, class, .. } => {
                let desc = self.module.classes.get(*class);
                let n = desc.map(|c| c.fields.len()).unwrap_or(0);
                let is_struct = desc.map(|c| c.is_struct).unwrap_or(false);
                if fr.owned.contains(dst) {
                    self.drop_local(fr, *dst)?;
                }
                if is_struct {
                    fr.locals[*dst as usize] = Value::Struct {
                        class: *class,
                        fields: std::sync::Arc::from(vec![Value::Null; n]),
                    };
                } else {
                    let (slot, epoch) = self.arena.alloc(*class, vec![Value::Null; n]);
                    self.stack_slots.insert(slot);
                    fr.locals[*dst as usize] = Value::Obj { slot, epoch };
                    self.own(fr, *dst);
                }
            }
            Instr::EnumNew { dst, enu, variant, payload , ..} => {
                let mut items = Vec::with_capacity(payload.len());
                for c in payload {
                    let v = fr.locals[*c as usize].clone();
                    items.push(self.shared(v));
                }
                let name = self
                    .module
                    .enums
                    .get(*enu)
                    .and_then(|e| e.variants.get(*variant))
                    .map(|v| v.name.to_string())
                    .unwrap_or_default();
                if fr.owned.contains(dst) {
                    self.drop_local(fr, *dst)?;
                }
                fr.locals[*dst as usize] = Value::Enum(std::sync::Arc::new(crate::value::EnumVal {
                    enu: *enu,
                    variant: *variant,
                    name,
                    payload: std::sync::Arc::from(items),
                }));
                self.own(fr, *dst);
            }
            Instr::EnumPayload { dst, scrut, index , ..} => {
                let v = match &fr.locals[*scrut as usize] {
                    Value::Enum(ev) => ev
                        .payload
                        .get(*index)
                        .cloned()
                        .ok_or_else(|| ExecError::Fatal("enum payload out of bounds".to_string()))?,
                    o => {
                        return Err(ExecError::Fatal(format!(
                            "payload of {}",
                            o.display()
                        )));
                    }
                };
                if fr.owned.contains(dst) {
                    self.drop_local(fr, *dst)?;
                }
                fr.locals[*dst as usize] = self.shared(v);
                self.own(fr, *dst);
            }
            Instr::EnumTag { dst, scrut , ..} => {
                let tag = match &fr.locals[*scrut as usize] {
                    Value::Enum(ev) => ev.variant as i64,
                    o => {
                        return Err(ExecError::Fatal(format!("tag of {}", o.display())));
                    }
                };
                fr.locals[*dst as usize] = Value::Int(tag);
            }
            Instr::Extract { dst, base, index, field , ..} => {
                let v = match &fr.locals[*base as usize] {
                    Value::Array { id } => {
                        let hit = self
                            .arrays
                            .with_live(*id, |live| live.elems.get(*index).cloned());
                        match hit {
                            Some(Some(v)) => self.shared(v),
                            Some(None) => {
                                return Err(ExecError::Fatal(
                                    "destructure out of bounds".to_string(),
                                ));
                            }
                            None => {
                                return Err(ExecError::Fatal("destructure of dead array".to_string()));
                            }
                        }
                    },
                    Value::Struct { class, fields } => {
                        let fi = *self
                            .module
                            .classes
                            .get(*class)
                            .and_then(|c| c.field_index.get(&**field))
                            .ok_or_else(|| {
                                ExecError::Fatal(format!("no field `{field}` to destructure"))
                            })?;
                        fields.get(fi).cloned().unwrap_or(Value::Null)
                    }
                    o => {
                        return Err(ExecError::Fatal(format!(
                            "cannot destructure {}",
                            o.display()
                        )));
                    }
                };
                if fr.owned.contains(dst) {
                    self.drop_local(fr, *dst)?;
                }
                fr.locals[*dst as usize] = self.shared(v);
                if heap_owning_ty(self.local_ty(fr, *dst)) {
                    self.own(fr, *dst);
                }
            }
            Instr::AddrOf { dst, .. } => {
                let token = self.ptr_seq;
                self.ptr_seq += 1;
                fr.locals[*dst as usize] = Value::StackToken(token);
            }
            Instr::PtrLoad { dst, ptr, volatile, .. } => {
                if let Value::StackToken(id) = &fr.locals[*ptr as usize] {
                    if let Some((Value::Obj { slot, epoch }, 8)) = self.arena_tokens.get(id).cloned() {
                        let class = self.arena.get(slot, epoch).unwrap_or(0);
                        fr.locals[*dst as usize] = Value::Int(class as i64 + 1);
                        return Ok(());
                    }
                }
                let addr = match &fr.locals[*ptr as usize] {
                    Value::Pointer(a) | Value::Int(a) => *a as u64,
                    Value::StackToken(_) => {
                        return Err(ExecError::Fatal(
                            "cannot read through a stack-local token; use `Pointer.fromAddress` with a real address".to_string(),
                        ));
                    }
                    o => {
                        return Err(ExecError::Fatal(format!(
                            "pointer read of {}",
                            o.display()
                        )));
                    }
                };
                let byte = || unsafe {
                    if *volatile {
                        (addr as *const u8).read_volatile()
                    } else {
                        (addr as *const u8).read_unaligned()
                    }
                };
                let word = || unsafe {
                    if *volatile {
                        (addr as *const u64).read_volatile()
                    } else {
                        (addr as *const u64).read_unaligned()
                    }
                };
                let v = match self.local_ty(fr, *dst) {
                    LirType::Bool => Value::Bool(byte() != 0),
                    LirType::I8 => Value::Int(byte() as i64),
                    LirType::F64(_) => Value::Float(
                        f64::from_bits(word()),
                        lir::instr::FloatKind::Strict,
                    ),
                    _ => Value::Int(word() as i64),
                };
                fr.locals[*dst as usize] = v;
            }
            Instr::PtrStore { ptr, val, volatile, .. } => {
                if let Value::StackToken(id) = &fr.locals[*ptr as usize] {
                    if let Some((Value::Obj { slot, .. }, 4)) = self.arena_tokens.get(id).cloned() {
                        let mut guard = 0;
                        while self.arena.count(slot).is_some_and(|c| c > 0) && guard < 100000 {
                            if self.arena.release(slot).is_some() {
                                break;
                            }
                            guard += 1;
                        }
                        return Ok(());
                    }
                }
                let addr = match &fr.locals[*ptr as usize] {
                    Value::Pointer(a) | Value::Int(a) => *a as u64,
                    Value::StackToken(_) => {
                        return Err(ExecError::Fatal(
                            "cannot write through a stack-local token; use `Pointer.fromAddress` with a real address".to_string(),
                        ));
                    }
                    o => {
                        return Err(ExecError::Fatal(format!(
                            "pointer write of {}",
                            o.display()
                        )));
                    }
                };
                match &fr.locals[*val as usize] {
                    Value::Bool(b) => unsafe {
                        if *volatile {
                            (addr as *mut u8).write_volatile(*b as u8)
                        } else {
                            (addr as *mut u8).write_unaligned(*b as u8)
                        }
                    },
                    Value::Float(f, _) => unsafe {
                        if *volatile {
                            (addr as *mut u64).write_volatile(f.to_bits())
                        } else {
                            (addr as *mut u64).write_unaligned(f.to_bits())
                        }
                    },
                    Value::Int(i) => {
                        let i = *i;
                        if *self.local_ty(fr, *val) == LirType::I8 {
                            unsafe {
                                if *volatile {
                                    (addr as *mut u8).write_volatile(i as u8)
                                } else {
                                    (addr as *mut u8).write_unaligned(i as u8)
                                }
                            }
                        } else {
                            unsafe {
                                if *volatile {
                                    (addr as *mut i64).write_volatile(i)
                                } else {
                                    (addr as *mut i64).write_unaligned(i)
                                }
                            }
                        }
                    }
                    o => {
                        return Err(ExecError::Fatal(format!(
                            "pointer write needs Int, Float, or Bool, got {}",
                            o.display()
                        )));
                    }
                }
            }
            Instr::GetField { dst, obj, field , ..} => {
                let (slot, epoch) = match &fr.locals[*obj as usize] {
                    Value::Obj { slot, epoch } => (*slot, *epoch),
                    Value::Struct { fields, .. } => {
                        let v = fields.get(*field).cloned().unwrap_or(Value::Null);
                        if fr.owned.contains(dst) {
                            self.drop_local(fr, *dst)?;
                        }
                        fr.locals[*dst as usize] = self.shared(v);
                        if heap_owning_ty(self.local_ty(fr, *dst)) {
                            self.own(fr, *dst);
                        }
                        return Ok(());
                    }
                    o => {
                        return Err(ExecError::Fatal(format!(
                            "field of {}",
                            o.display()
                        )));
                    }
                };
                let v = self
                    .arena
                    .field(slot, epoch, *field)
                    .unwrap_or(Value::Null);
                if fr.owned.contains(dst) {
                    self.drop_local(fr, *dst)?;
                }
                fr.locals[*dst as usize] = self.shared(v);
                if heap_owning_ty(self.local_ty(fr, *dst)) {
                    self.own(fr, *dst);
                }
            }
            Instr::SetField { obj, field, value , ..} => {
                let v = fr.locals[*value as usize].clone();
                let target = match &fr.locals[*obj as usize] {
                    Value::Obj { slot, epoch } => Some((*slot, *epoch)),
                    Value::Struct { .. } => None,
                    o => {
                        return Err(ExecError::Fatal(format!(
                            "field-set on {}",
                            o.display()
                        )));
                    }
                };
                match target {
                    Some((slot, epoch)) => {
                        let sv = self.shared(v);
                        match self.arena.replace_field(slot, epoch, *field, sv) {
                            Some(old) => self.drop_value(old)?,
                            None => return Err(ExecError::Fatal("dead object".to_string())),
                        }
                    }
                    None => {
                        let sv = self.shared(v);
                        if let Value::Struct { fields, .. } = &mut fr.locals[*obj as usize] {
                            if *field < fields.len() {
                                std::sync::Arc::make_mut(fields)[*field] = sv;
                            }
                        }
                    }
                }
            }
            Instr::GetFieldByName { dst, obj, field , ..} => {
                let v = match &fr.locals[*obj as usize] {
                    Value::Obj { slot, epoch } => {
                        let (slot, epoch) = (*slot, *epoch);
                        let class = self
                            .arena
                            .get(slot, epoch)
                            .ok_or_else(|| ExecError::Fatal("dead object".to_string()))?;
                        let fi = *self
                            .module
                            .classes
                            .get(class)
                            .and_then(|c| c.field_index.get(&**field))
                            .ok_or_else(|| {
                                ExecError::Fatal(format!("unknown field `{field}`"))
                            })?;
                        self.arena
                            .field(slot, epoch, fi)
                            .unwrap_or(Value::Null)
                    }
                    Value::Struct { class, fields } => {
                        let fi = *self
                            .module
                            .classes
                            .get(*class)
                            .and_then(|c| c.field_index.get(&**field))
                            .ok_or_else(|| {
                                ExecError::Fatal(format!("unknown field `{field}`"))
                            })?;
                        fields.get(fi).cloned().unwrap_or(Value::Null)
                    }
                    o => {
                        return Err(ExecError::Fatal(format!(
                            "field of {}",
                            o.display()
                        )));
                    }
                };
                if fr.owned.contains(dst) {
                    self.drop_local(fr, *dst)?;
                }
                fr.locals[*dst as usize] = self.shared(v);
                if heap_owning_ty(self.local_ty(fr, *dst)) {
                    self.own(fr, *dst);
                }
            }
            Instr::SetFieldByName { obj, field, value , ..} => {
                let fi = match &fr.locals[*obj as usize] {
                    Value::Obj { slot, epoch } => {
                        let (slot, epoch) = (*slot, *epoch);
                        let class = self
                            .arena
                            .get(slot, epoch)
                            .ok_or_else(|| ExecError::Fatal("dead object".to_string()))?;
                        *self
                            .module
                            .classes
                            .get(class)
                            .and_then(|c| c.field_index.get(&**field))
                            .ok_or_else(|| {
                                ExecError::Fatal(format!("unknown field `{field}`"))
                            })?
                    }
                    Value::Struct { class, .. } => *self
                        .module
                        .classes
                        .get(*class)
                        .and_then(|c| c.field_index.get(&**field))
                        .ok_or_else(|| ExecError::Fatal(format!("unknown field `{field}`")))?,
                    o => {
                        return Err(ExecError::Fatal(format!(
                            "field-set on {}",
                            o.display()
                        )));
                    }
                };
                let v = fr.locals[*value as usize].clone();
                let target = match &fr.locals[*obj as usize] {
                    Value::Obj { slot, epoch } => Some((*slot, *epoch)),
                    _ => None,
                };
                match target {
                    Some((slot, epoch)) => {
                        let sv = self.shared(v);
                        match self.arena.replace_field(slot, epoch, fi, sv) {
                            Some(old) => self.drop_value(old)?,
                            None => return Err(ExecError::Fatal("dead object".to_string())),
                        }
                    }
                    None => {
                        let sv = self.shared(v);
                        if let Value::Struct { fields, .. } = &mut fr.locals[*obj as usize] {
                            if fi < fields.len() {
                                std::sync::Arc::make_mut(fields)[fi] = sv;
                            }
                        }
                    }
                }
            }
            Instr::ClosureNew {
                dst,
                func,
                captures,
                decay,
                decay_this,
                ..
            } => {
                let mut caps = Vec::with_capacity(captures.len());
                for (i, c) in captures.iter().enumerate() {
                    let mut v = fr.locals[*c as usize].clone();
                    if *decay_this && i + 1 == captures.len() {
                        v = match v {
                            Value::Obj { slot, epoch } => Value::GenRef {
                                slot: self.arena.get(slot, epoch).map(|_| slot),
                                epoch,
                            },
                            other => other,
                        };
                    } else {
                        v = self.shared(v);
                    }
                    caps.push(v);
                }
                if fr.owned.contains(dst) {
                    self.drop_local(fr, *dst)?;
                }
                fr.locals[*dst as usize] = Value::Closure(std::sync::Arc::new(ClosureVal {
                    func: *func,
                    captures: caps,
                    decay: *decay,
                    decay_this: *decay_this,
                }));
                self.own(fr, *dst);
            }
            Instr::Call(call) => {
                self.exec_call(fr, call.span, &call.dsts, call.err, &call.target, &call.args)?;
            }
            Instr::GenRefOf { dst, obj , ..} => {
                let g = match &fr.locals[*obj as usize] {
                    Value::Obj { slot, epoch } => Value::GenRef {
                        slot: self.arena.get(*slot, *epoch).map(|_| *slot),
                        epoch: *epoch,
                    },
                    _ => Value::GenRef { slot: None, epoch: 0 },
                };
                fr.locals[*dst as usize] = g;
            }
            Instr::GenRefEmpty { dst , ..} => {
                fr.locals[*dst as usize] = Value::GenRef { slot: None, epoch: 0 };
            }
            Instr::ThreadSpawn { dst, func, closure, ..} => {
                let token = match closure {
                    Some(l) => {
                        let (cfunc, caps) = match &fr.locals[*l as usize] {
                            Value::Closure(c) => {
                                let mut caps = Vec::with_capacity(c.captures.len());
                                for cap in &c.captures {
                                    caps.push(self.shared(cap.clone()));
                                }
                                (c.func, caps)
                            }
                            o => {
                                return Err(ExecError::Fatal(format!("spawn of {}", o.display())));
                            }
                        };
                        crate::threads::spawn_closure_with(
                            self.module as *const _,
                            cfunc,
                            caps,
                            self.heaps(),
                        )
                    }
                    None => crate::threads::spawn_with(self.module as *const _, *func, self.heaps()),
                };
                fr.locals[*dst as usize] = Value::Int(token);
            }
            Instr::Cast { dst, src , ..} => {
                if dst != src {
                    let dst_any = matches!(self.local_ty(fr, *dst), LirType::Any);
                    let dst_heap = heap_owning_ty(self.local_ty(fr, *dst));
                    let src_heap = heap_owning_ty(self.local_ty(fr, *src));
                    if dst_any {
                        if fr.owned.contains(dst) {
                            self.drop_local(fr, *dst)?;
                        }
                        if (*dst as usize) < fr.nborrowed {
                            fr.locals[*dst as usize] = fr.locals[*src as usize].clone();
                        } else {
                            let v = fr.locals[*src as usize].clone();
                            fr.locals[*dst as usize] = self.shared(v);
                            self.own(fr, *dst);
                        }
                    } else if dst_heap || src_heap {
                        self.copy_heap(fr, *dst, *src)?;
                    } else {
                        if fr.owned.contains(dst) {
                            self.drop_local(fr, *dst)?;
                        }
                        let v = fr.locals[*src as usize].clone();
                        fr.locals[*dst as usize] = self.shared(v);
                    }
                }
            }
            Instr::ThreadJoin { dst, handle , ..} => {
                let token = match &fr.locals[*handle as usize] {
                    Value::Int(t) => *t,
                    o => {
                        return Err(ExecError::Fatal(format!("join of {}", o.display())));
                    }
                };
                let v = crate::threads::join(token)?;
                self.output.extend(crate::threads::take_output(token));
                fr.locals[*dst as usize] = v;
            }
            Instr::PoolInit { dst, id, workers , ..} => {
                let pid = self.pool_int(fr, *id, "pool id")?;
                let n = self.pool_int(fr, *workers, "worker count")?;
                unsafe { crate::native::rnx_thread_pool_init(pid, n) };
                fr.locals[*dst as usize] = Value::Pointer(pid);
            }
            Instr::PoolSubmit { dst, pool, func, arg, closure, ret_tag, ..} => {
                let pid = self.pool_handle(fr, *pool)?;
                crate::native::pool_check(pid).map_err(ExecError::Fatal)?;
                let a = match arg {
                    Some(l) => Some(self.pool_int(fr, *l, "task arg")?),
                    None => None,
                };
                crate::native::pool_set_interp_runner(crate::threads::pool_interp_run);
                let handle = match closure {
                    Some(l) => match &fr.locals[*l as usize] {
                        Value::Closure(_) => {
                            let bbox = crate::threads::closure_box_of(&fr.locals[*l as usize])
                                .map_err(ExecError::Fatal)? as usize;
                            unsafe {
                                crate::native::rnx_retain(bbox as *mut u8);
                            }
                            let heaps = self.heaps();
                            let slot = crate::native::task_box_new(*ret_tag);
                            let handle = crate::native::task_box_handle(&slot);
                            crate::native::pool_submit_task(
                                pid,
                                crate::native::PoolTask {
                                    target: crate::native::PoolTarget::ClosureInterp {
                                        module: self.module as *const _ as usize,
                                        heaps,
                                        bbox,
                                    },
                                    call: match a {
                                        Some(v) => crate::native::PoolCall::Once { arg: v, has_arg: true },
                                        None => crate::native::PoolCall::Once { arg: 0, has_arg: false },
                                    },
                                    result: Some(slot),
                                    ret_tag: *ret_tag,
                                    _residency: crate::native::JitResidency::interp(),
                                },
                            );
                            handle as i64
                        }
                        o => {
                            return Err(ExecError::Fatal(format!("submit of {}", o.display())));
                        }
                    },
                    None => {
                        let heaps = self.heaps();
                        let slot = crate::native::task_box_new(*ret_tag);
                        let handle = crate::native::task_box_handle(&slot);
                        crate::native::pool_submit_task(
                            pid,
                            crate::native::PoolTask {
                                target: crate::native::PoolTarget::Interp {
                                    module: self.module as *const _ as usize,
                                    func: *func,
                                    heaps,
                                },
                                call: match a {
                                    Some(v) => crate::native::PoolCall::Once { arg: v, has_arg: true },
                                    None => crate::native::PoolCall::Once { arg: 0, has_arg: false },
                                },
                                result: Some(slot),
                                ret_tag: *ret_tag,
                                _residency: crate::native::JitResidency::interp(),
                            },
                        );
                        handle as i64
                    }
                };
                fr.locals[*dst as usize] = Value::Pointer(handle);
            }
            Instr::PoolParallelFor { pool, start, end, chunk, func, closure, ..} => {
                let pid = self.pool_handle(fr, *pool)?;
                crate::native::pool_check(pid).map_err(ExecError::Fatal)?;
                let s = self.pool_int(fr, *start, "start")?;
                let e = self.pool_int(fr, *end, "end")?;
                let c = self.pool_int(fr, *chunk, "chunk")?;
                crate::native::pool_set_interp_runner(crate::threads::pool_interp_run);
                let bbox = match closure {
                    Some(l) => match &fr.locals[*l as usize] {
                        Value::Closure(_) => Some(
                            crate::threads::closure_box_of(&fr.locals[*l as usize])
                                .map_err(ExecError::Fatal)? as usize,
                        ),
                        o => {
                            return Err(ExecError::Fatal(format!("parallelFor of {}", o.display())));
                        }
                    },
                    None => None,
                };
                if e > s && c > 0 {
                    let mut lo = s;
                    while lo < e {
                        let hi = (lo + c).min(e);
                        if let Some(b) = bbox {
                            unsafe {
                                crate::native::rnx_retain(b as *mut u8);
                            }
                        }
                        let heaps = self.heaps();
                        crate::native::pool_submit_task(
                            pid,
                            crate::native::PoolTask {
                                target: match bbox {
                                    Some(b) => crate::native::PoolTarget::ClosureInterp {
                                        module: self.module as *const _ as usize,
                                        heaps,
                                        bbox: b,
                                    },
                                    None => crate::native::PoolTarget::Interp {
                                        module: self.module as *const _ as usize,
                                        func: *func,
                                        heaps,
                                    },
                                },
                                call: crate::native::PoolCall::Range { start: lo, end: hi },
                                result: None,
                                ret_tag: 0,
                                _residency: crate::native::JitResidency::interp(),
                            },
                        );
                        lo = hi;
                    }
                }
                crate::native::pool_check(pid).map_err(ExecError::Fatal)?;
                crate::native::pool_join(pid);
            }
            Instr::PoolJoin { pool , ..} => {
                let pid = self.pool_handle(fr, *pool)?;
                crate::native::pool_check(pid).map_err(ExecError::Fatal)?;
                crate::native::pool_join(pid);
            }
            Instr::PoolShutdown { pool , ..} => {
                let pid = self.pool_handle(fr, *pool)?;
                unsafe { crate::native::rnx_thread_pool_shutdown(pid) };
            }
            Instr::VecNew { dst, kind, x, y, z, w , ..} => {
                let lanes = [*x, *y, *z, *w];
                match kind {
                    lir::instr::VecKind::F => {
                        let mut v = [0f32; 4];
                        for (i, l) in lanes.iter().enumerate() {
                            v[i] = self.vec_float(fr, *l)? as f32;
                        }
                        fr.locals[*dst as usize] = Value::Vec4f(v);
                    }
                    lir::instr::VecKind::I => {
                        let mut v = [0i32; 4];
                        for (i, l) in lanes.iter().enumerate() {
                            v[i] = self.pool_int(fr, *l, "lane")? as i32;
                        }
                        fr.locals[*dst as usize] = Value::Vec4i(v);
                    }
                }
            }
            Instr::VecSplat { dst, kind, val , ..} => {
                match kind {
                    lir::instr::VecKind::F => {
                        let f = self.vec_float(fr, *val)? as f32;
                        fr.locals[*dst as usize] = Value::Vec4f([f; 4]);
                    }
                    lir::instr::VecKind::I => {
                        let v = self.pool_int(fr, *val, "splat")? as i32;
                        fr.locals[*dst as usize] = Value::Vec4i([v; 4]);
                    }
                }
            }
            Instr::VecExtract { dst, vec, lane , ..} => {
                let i = self.pool_int(fr, *lane, "lane")?;
                if i < 0 || i > 3 {
                    return Err(ExecError::Fatal(format!("vector lane {i} out of range")));
                }
                match &fr.locals[*vec as usize] {
                    Value::Vec4f(v) => {
                        let f = v[i as usize] as f64;
                        fr.locals[*dst as usize] =
                            Value::Float(f, lir::instr::FloatKind::Strict);
                    }
                    Value::Vec4i(v) => {
                        fr.locals[*dst as usize] = Value::Int(v[i as usize] as i64);
                    }
                    o => {
                        return Err(ExecError::Fatal(format!("extract of {}", o.display())));
                    }
                }
            }
            Instr::VecInsert { dst, vec, lane, val , ..} => {
                if *lane > 3 {
                    return Err(ExecError::Fatal(format!("vector lane {lane} out of range")));
                }
                let i = *lane as usize;
                enum VecBase {
                    F([f32; 4]),
                    I([i32; 4]),
                }
                let base = match &fr.locals[*vec as usize] {
                    Value::Vec4f(v) => VecBase::F(*v),
                    Value::Vec4i(v) => VecBase::I(*v),
                    o => {
                        return Err(ExecError::Fatal(format!("insert of {}", o.display())));
                    }
                };
                match base {
                    VecBase::F(v) => {
                        let mut out = v;
                        out[i] = self.vec_float(fr, *val)? as f32;
                        fr.locals[*dst as usize] = Value::Vec4f(out);
                    }
                    VecBase::I(v) => {
                        let mut out = v;
                        out[i] = self.pool_int(fr, *val, "lane")? as i32;
                        fr.locals[*dst as usize] = Value::Vec4i(out);
                    }
                }
            }
            Instr::VecArith { dst, op, kind, lhs, rhs , ..} => {
                match kind {
                    lir::instr::VecKind::F => {
                        let a = self.vec_f32(fr, *lhs)?;
                        let b = self.vec_f32(fr, *rhs)?;
                        let mut v = [0f32; 4];
                        for i in 0..4 {
                            v[i] = match op {
                                lir::instr::VecOp::Add => a[i] + b[i],
                                lir::instr::VecOp::Sub => a[i] - b[i],
                                lir::instr::VecOp::Mul => a[i] * b[i],
                                lir::instr::VecOp::Div => a[i] / b[i],
                                lir::instr::VecOp::Min => a[i].min(b[i]),
                                lir::instr::VecOp::Max => a[i].max(b[i]),
                            };
                        }
                        fr.locals[*dst as usize] = Value::Vec4f(v);
                    }
                    lir::instr::VecKind::I => {
                        let a = self.vec_i32(fr, *lhs)?;
                        let b = self.vec_i32(fr, *rhs)?;
                        let mut v = [0i32; 4];
                        for i in 0..4 {
                            v[i] = match op {
                                lir::instr::VecOp::Add => a[i].wrapping_add(b[i]),
                                lir::instr::VecOp::Sub => a[i].wrapping_sub(b[i]),
                                lir::instr::VecOp::Mul => a[i].wrapping_mul(b[i]),
                                lir::instr::VecOp::Div => {
                                    if b[i] == 0 {
                                        return Err(ExecError::Fatal(
                                            "division by zero".to_string(),
                                        ));
                                    }
                                    a[i].wrapping_div(b[i])
                                }
                                lir::instr::VecOp::Min => a[i].min(b[i]),
                                lir::instr::VecOp::Max => a[i].max(b[i]),
                            };
                        }
                        fr.locals[*dst as usize] = Value::Vec4i(v);
                    }
                }
            }
            Instr::VecUnary { dst, op, src , ..} => {
                let a = self.vec_f32(fr, *src)?;
                let mut v = [0f32; 4];
                for i in 0..4 {
                    v[i] = match op {
                        lir::instr::VecUnaryOp::Sqrt => a[i].sqrt(),
                    };
                }
                fr.locals[*dst as usize] = Value::Vec4f(v);
            }
            Instr::VecDot { dst, lhs, rhs , ..} => {
                let a = self.vec_f32(fr, *lhs)?;
                let b = self.vec_f32(fr, *rhs)?;
                let mut acc = a[0] * b[0] + a[1] * b[1];
                acc = acc + a[2] * b[2];
                acc = acc + a[3] * b[3];
                fr.locals[*dst as usize] =
                    Value::Float(acc as f64, lir::instr::FloatKind::Strict);
            }
            Instr::GenRefGet { dst, gref , ..} => {
                let v = match &fr.locals[*gref as usize] {
                    Value::GenRef { slot: Some(s), epoch } => match self.arena.get(*s, *epoch) {
                        Some(_) => {
                            let o = Value::Obj { slot: *s, epoch: *epoch };
                            self.arena.retain(*s);
                            o
                        }
                        None => Value::Null,
                    },
                    _ => Value::Null,
                };
                if fr.owned.contains(dst) {
                    self.drop_local(fr, *dst)?;
                }
                fr.locals[*dst as usize] = v;
                if heap_owning_ty(self.local_ty(fr, *dst)) {
                    self.own(fr, *dst);
                }
            }
            Instr::Retain { obj , ..} => {
                // The local flag only selects plain count ops in native
                // backends; arena counts here are interpreter-owned.
                self.retain_value(&fr.locals[*obj as usize]);
            }
            Instr::StaticLoad { dst, slot, ..} => {
                let v = self.statics.get(*slot).cloned().unwrap_or(Value::Null);
                if fr.owned.contains(dst) {
                    self.drop_local(fr, *dst)?;
                }
                fr.locals[*dst as usize] = v;
                self.own(fr, *dst);
            }
            Instr::StaticStore { slot, src, ..} => {
                let v = fr.locals[*src as usize].clone();
                if *slot >= self.statics.len() {
                    self.statics.resize_with(*slot + 1, || Value::Null);
                }
                self.statics[*slot] = v;
            }
            Instr::TlsLoad { dst, slot, ..} => {
                let v = INTERP_TLS
                    .try_with(|slots| slots.borrow().get(slot).cloned().unwrap_or(Value::Null))
                    .unwrap_or(Value::Null);
                if fr.owned.contains(dst) {
                    self.drop_local(fr, *dst)?;
                }
                fr.locals[*dst as usize] = v;
                self.own(fr, *dst);
            }
            Instr::TlsStore { slot, src, ..} => {
                let v = fr.locals[*src as usize].clone();
                let _ = INTERP_TLS.try_with(|slots| {
                    slots.borrow_mut().insert(*slot, v);
                });
            }
            Instr::Release { obj , ..} => {
                self.drop_local(fr, *obj)?;
            }
            Instr::ReleaseAs { obj, .. } => {
                self.drop_local(fr, *obj)?;
            }
            Instr::ReleaseField { obj, field , ..} => {
                let v = match &fr.locals[*obj as usize] {
                    Value::Obj { slot, epoch } => self
                        .arena
                        .field(*slot, *epoch, *field)
                        .unwrap_or(Value::Null),
                    _ => Value::Null,
                };
                self.drop_value(v)?;
            }
            Instr::GenRefInvalidate { .. } => {}
            Instr::Defer { body , ..} => {
                fr.defers.push(body.clone());
            }
            Instr::RunDefers { keep , ..} => {
                self.drain_defers(fr, *keep)?;
            }
            Instr::Assert { cond, message , ..} => {
                if !fr.locals[*cond as usize].truthy() {
                    let m = fr.locals[*message as usize].clone();
                    return Err(ExecError::Throw(Value::Error(std::sync::Arc::new(ErrorVal {
                        tag: "Assert".to_string(),
                        message: self.to_pretty(&m),
                    }))));
                }
            }
            Instr::Panic { message , ..} => {
                let m = fr.locals[*message as usize].clone();
                return Err(ExecError::Throw(Value::Error(std::sync::Arc::new(ErrorVal {
                    tag: "Panic".to_string(),
                    message: self.to_pretty(&m),
                }))));
            }
            Instr::InlineAsm(data) => {
                return Err(ExecError::Fatal(format!(
                    "E108: inline assembly (`{}` on {}) cannot run on the interpreter; use the LLVM backend",
                    data.mnemonic, data.arch
                )));
            }
            Instr::AsmLabel { name, .. } => {
                return Err(ExecError::Fatal(format!(
                    "E108: asm label `{name}` cannot run on the interpreter; use the LLVM backend"
                )));
            }
        }
        Ok(())
    }


    fn exec_call(
        &mut self,
        fr: &mut Frame,
        span: Span,
        dsts: &[Local],
        err: Option<Local>,
        target: &CallTarget,
        args: &[Local],
    ) -> Result<(), ExecError> {
        let mut argv: Vec<Value> = self.argv_pool.pop().unwrap_or_default();
        argv.clear();
        argv.extend(args.iter().map(|a| fr.locals[*a as usize].clone()));
        let r = match target {
            CallTarget::Fn(id) => {
                let id = *id;
                let out = self.run_fn_drained(id, &mut argv);
                self.return_argv(argv);
                out
            }
            CallTarget::Method { class, method } => {
                let method = *method;
                let _ = class;
                let out = self.run_fn_drained(method, &mut argv);
                self.return_argv(argv);
                out
            }
            CallTarget::Builtin(name) if &**name == "__rnx_debug_live_count" && argv.is_empty() => {
                // StackAlloc keeps arena storage but is not a native heap allocation,
                // so it must not appear in the count the JITs read from rnx_alloc.
                let live = self.arena.live_count().saturating_sub(self.stack_slots.len())
                    + self.arrays.live_count();
                Ok(vec![Value::Int(live as i64)])
            }
            CallTarget::Builtin(name) => {
                let r = self.builtin(name, &mut argv, span);
                self.return_argv(argv);
                Ok(vec![r?])
            }
            CallTarget::Dyn { obj, method } => {
                let base = fr.locals[*obj as usize].clone();
                self.dyn_call(base, method, argv).map(|v| vec![v])
            }
            CallTarget::Value(v) => {
                let f = fr.locals[*v as usize].clone();
                self.value_call(f, argv).map(|v| vec![v])
            }
            CallTarget::Foreign { lib, symbol } => {
                let out = self.foreign_call(lib, symbol, &argv).map(|v| vec![v]);
                self.return_argv(argv);
                out
            }
        };
        match r {
            Ok(vs) => {
                for (d, v) in dsts.iter().zip(vs) {
                    if fr.owned.contains(d) {
                        self.drop_local(fr, *d)?;
                    }
                    fr.locals[*d as usize] = v;
                    let own_result = heap_owning_ty(self.local_ty(fr, *d))
                        && !(matches!(self.local_ty(fr, *d), LirType::Any)
                            && matches!(target, CallTarget::Builtin(_)));
                    if own_result {
                        self.own(fr, *d);
                    }
                }
                if let Some(e) = err {
                    fr.locals[e as usize] = Value::Null;
                }
                Ok(())
            }
            Err(ExecError::Throw(ev)) => match err {
                Some(e) => {
                    fr.locals[e as usize] = ev;
                    for d in dsts {
                        if fr.owned.contains(d) {
                            self.drop_local(fr, *d)?;
                        }
                        fr.locals[*d as usize] = Value::Null;
                    }
                    Ok(())
                }
                None => Err(ExecError::Throw(ev)),
            },
            Err(e) => Err(e),
        }
    }


    fn foreign_call(&mut self, lib: &str, symbol: &str, argv: &[Value]) -> Result<Value, ExecError> {
        let _ = self;
        let addr = crate::native::resolve_foreign(lib, symbol).ok_or_else(|| {
            ExecError::Fatal(format!("unknown foreign symbol `{symbol}` in native lib `{lib}`"))
        })?;
        let mut ints = Vec::with_capacity(argv.len());
        for v in argv {
            match v {
                Value::Int(i) => ints.push(*i),
                Value::Bool(b) => ints.push(*b as i64),
                Value::Pointer(a) => ints.push(*a),
                o => {
                    return Err(ExecError::Fatal(format!(
                        "foreign calls need Int, Bool, or Pointer arguments, got {}",
                        o.display()
                    )));
                }
            }
        }
        let r = unsafe {
            match ints.as_slice() {
                [] => {
                    let f: unsafe extern "C" fn() -> i64 = std::mem::transmute(addr);
                    f()
                }
                [a] => {
                    let f: unsafe extern "C" fn(i64) -> i64 = std::mem::transmute(addr);
                    f(*a)
                }
                [a, b] => {
                    let f: unsafe extern "C" fn(i64, i64) -> i64 = std::mem::transmute(addr);
                    f(*a, *b)
                }
                [a, b, c] => {
                    let f: unsafe extern "C" fn(i64, i64, i64) -> i64 = std::mem::transmute(addr);
                    f(*a, *b, *c)
                }
                [a, b, c, d] => {
                    let f: unsafe extern "C" fn(i64, i64, i64, i64) -> i64 =
                        std::mem::transmute(addr);
                    f(*a, *b, *c, *d)
                }
                [a, b, c, d, e] => {
                    let f: unsafe extern "C" fn(i64, i64, i64, i64, i64) -> i64 =
                        std::mem::transmute(addr);
                    f(*a, *b, *c, *d, *e)
                }
                [a, b, c, d, e, g] => {
                    let f: unsafe extern "C" fn(i64, i64, i64, i64, i64, i64) -> i64 =
                        std::mem::transmute(addr);
                    f(*a, *b, *c, *d, *e, *g)
                }
                _ => {
                    return Err(ExecError::Fatal(
                        "foreign calls take at most 6 arguments".to_string(),
                    ));
                }
            }
        };
        Ok(Value::Int(r))
    }


    fn value_call(&mut self, f: Value, args: Vec<Value>) -> Result<Value, ExecError> {
        match f {
            Value::Closure(c) => {
                let mut argv = args;
                if c.decay_this {
                    match c.captures.last() {
                        Some(Value::GenRef { slot: Some(s), epoch }) => {
                            if self.arena.get(*s, *epoch).is_none() {
                                return Ok(Value::Null);
                            }
                        }
                        Some(Value::GenRef { slot: None, .. }) => return Ok(Value::Null),
                        _ => {}
                    }
                }
                for (i, cap) in c.captures.iter().enumerate() {
                    if c.decay_this && i + 1 == c.captures.len() {
                        match cap {
                            Value::GenRef { slot: Some(s), epoch } => {
                                argv.push(Value::Obj { slot: *s, epoch: *epoch });
                            }
                            other => argv.push(other.clone()),
                        }
                    } else {
                        argv.push(cap.clone());
                    }
                }
                let func = c.func;
                let out = self.run_fn_drained(func, &mut argv);
                self.return_argv(argv);
                out.map(|vs| vs.into_iter().next().unwrap_or(Value::Null))
            }
            _ => Err(ExecError::Fatal("call of non-function".to_string())),
        }
    }


    fn dyn_call(
        &mut self,
        base: Value,
        method: &str,
        args: Vec<Value>,
    ) -> Result<Value, ExecError> {
        match &base {
            Value::Obj { slot, epoch } => {
                let class = self
                    .arena
                    .get(*slot, *epoch)
                    .ok_or_else(|| ExecError::Fatal("dead object".to_string()))?;
                let mid = self
                    .module
                    .classes
                    .get(class)
                    .and_then(|c| c.methods.get(method).map(|r| r.id))
                    .ok_or_else(|| {
                        ExecError::Fatal(format!("unknown method `{method}`"))
                    })?;
                let mut argv = args;
                argv.insert(0, base);
                let out = self.run_fn_drained(mid, &mut argv);
                self.return_argv(argv);
                out.map(|vs| vs.into_iter().next().unwrap_or(Value::Null))
            }
            Value::Array { id } => {
                let id = *id;
                match method {
                    "len" | "length" => match self.arrays.len(id) {
                        Some(n) => Ok(Value::Int(n as i64)),
                        None => Err(ExecError::Fatal("len of dead array".to_string())),
                    },
                    "isEmpty" => match self.arrays.len(id) {
                        Some(n) => Ok(Value::Bool(n == 0)),
                        None => Err(ExecError::Fatal("len of dead array".to_string())),
                    },
                    "push" => {
                        let v = args.into_iter().next().unwrap_or(Value::Null);
                        let sv = self.shared(v);
                        match self.arrays.with_live(id, |live| live.elems.push(sv)) {
                            Some(()) => Ok(Value::Null),
                            None => Err(ExecError::Fatal("push on dead array".to_string())),
                        }
                    }
                    "pop" => match self
                        .arrays
                        .with_live(id, |live| live.elems.pop().unwrap_or(Value::Null))
                    {
                        Some(v) => Ok(v),
                        None => Err(ExecError::Fatal("pop on dead array".to_string())),
                    },
                    _ => Err(ExecError::Fatal(format!("unknown array method `{method}`"))),
                }
            }
            Value::Str(s) => match method {
                "len" => Ok(Value::Int(s.len() as i64)),
                _ => Err(ExecError::Fatal(format!("unknown string method `{method}`"))),
            },
            Value::Range(_) if method == "stride" => {
                let st = match args.into_iter().next() {
                    Some(Value::Int(i)) => i,
                    _ => return Err(ExecError::Fatal("stride step must be int".to_string())),
                };
                match base {
                    Value::Range(r) => Ok(Value::Range(std::sync::Arc::new(crate::value::RangeVal {
                        lo: r.lo,
                        hi: r.hi,
                        inclusive: r.inclusive,
                        step: st,
                    }))),
                    _ => Err(ExecError::Fatal("stride of non-range".to_string())),
                }
            }
            Value::GenRef { .. } if method == "get" => {
                let v = match &base {
                    Value::GenRef { slot: Some(s), epoch } => match self.arena.get(*s, *epoch) {
                        Some(_) => {
                            self.arena.retain(*s);
                            Value::Obj { slot: *s, epoch: *epoch }
                        }
                        None => Value::Null,
                    },
                    _ => Value::Null,
                };
                Ok(v)
            }
            Value::Null | Value::Module(_) => match method {
                "error" | "warn" => {
                    let line: Vec<String> = args.iter().map(|v| v.display()).collect();
                    self.output.push(line.join(" "));
                    Ok(Value::Null)
                }
                _ => Err(ExecError::Fatal(format!("unknown method `{method}`"))),
            },
            _ => Err(ExecError::Fatal(format!("unknown method `{method}`"))),
        }
    }


    pub(super) fn exec_term(&mut self, fr: &mut Frame, term: &Terminator) -> Result<Flow, ExecError> {
        match term {
            Terminator::Ret(v) => Ok(Flow::Return {
                values: v.iter().map(|l| fr.locals[*l as usize].clone()).collect(),
                locals: v.clone(),
            }),
            Terminator::Br(bb) => Ok(Flow::Goto(*bb)),
            Terminator::BrIf { cond, then_bb, else_bb, .. } => {
                Ok(Flow::Goto(if fr.locals[*cond as usize].truthy() { *then_bb } else { *else_bb }))
            }
            Terminator::BrErr { err, catch_bb, catch_bind, next_bb, depth, .. } => {
                self.drain_defers(fr, *depth)?;
                match fr.locals[*err as usize].clone() {
                    Value::Null => Ok(Flow::Goto(*next_bb)),
                    ev => {
                        fr.locals[*catch_bind as usize] = ev;
                        Ok(Flow::Goto(*catch_bb))
                    }
                }
            }
            Terminator::Switch { scrut, cases, default, .. } => {
                for (pat, bb) in cases.iter() {
                    if pat_matches(self.module, &self.arena, &fr.locals[*scrut as usize], pat) {
                        return Ok(Flow::Goto(*bb));
                    }
                }
                Ok(Flow::Goto(*default))
            }
            Terminator::Throw { src, catch, .. } => {
                let v = fr.locals[*src as usize].clone();
                let ev = self.to_error(v);
                match catch {
                    Some((bb, err, depth)) => {
                        self.drain_defers(fr, *depth)?;
                        fr.locals[*err as usize] = ev;
                        Ok(Flow::Goto(*bb))
                    }
                    None => {
                        self.drain_defers(fr, 0)?;
                        Err(ExecError::Throw(ev))
                    }
                }
            }
            Terminator::Rethrow { catch_bb, err, depth, .. } => {
                let ev = fr.locals[*err as usize].clone();
                self.drain_defers(fr, *depth)?;
                fr.locals[*err as usize] = ev;
                Ok(Flow::Goto(*catch_bb))
            }
            Terminator::Unreachable { .. } => Err(ExecError::Fatal("unreachable executed".to_string())),
        }
    }

}

#[cfg(test)]
mod rt003_exec_tests {
    use super::*;
    use crate::value::Value;
    use diagnostics::Span;
    use lir::instr::*;
    use std::collections::BTreeMap;

    fn function(name: &str, instrs: Vec<Instr>, term: Terminator) -> Function {
        Function {
            name: std::sync::Arc::from(name),
            params: std::sync::Arc::from(Vec::new()),
            sig_params: std::sync::Arc::from(Vec::new()),
            ret: LirType::Void,
            throws: false,
            is_unsafe: false,
            method_self: false,
            is_pub: false,
            is_closure: false,
            target_features: std::sync::Arc::from(Vec::new()),
            naked: false,
            section: std::sync::Arc::from(""),
            align: 0,
            asm_export: None,
            locals: Vec::new(),
            blocks: vec![Block { instrs, term }],
        }
    }

    fn class_desc() -> ClassDesc {
        ClassDesc {
            name: std::sync::Arc::from("C"),
            is_struct: false,
            type_params: Vec::new(),
            fields: vec![FieldDesc {
                name: std::sync::Arc::from("x"),
                ty: LirType::I64,
                private: false,
                owner: std::sync::Arc::from("C"),
            }],
            field_index: BTreeMap::from([(std::sync::Arc::from("x"), 0)]),
            methods: BTreeMap::new(),
            deinit: None,
            dtor: None,
            ifaces: Vec::new(),
            parent: None,
        }
    }

    #[test]
    fn concat_and_tostr_str_paths() {
        let span = Span { start: 0, end: 0 };
        let mut f = function(
            "F",
            vec![
                Instr::Const { span, dst: 0, lit: Lit::Str(std::sync::Arc::from("ab")) },
                Instr::Const { span, dst: 1, lit: Lit::Str(std::sync::Arc::from("cd")) },
                Instr::Concat { span, dst: 2, lhs: 0, rhs: 1 },
                Instr::ToStr { span, dst: 3, src: 0 },
            ],
            Terminator::Ret(vec![2]),
        );
        f.locals = vec![LirType::Str, LirType::Str, LirType::Str, LirType::Str];
        f.ret = LirType::Str;
        let mut g = function(
            "G",
            vec![
                Instr::Const { span, dst: 0, lit: Lit::Str(std::sync::Arc::from("ab")) },
                Instr::ToStr { span, dst: 1, src: 0 },
            ],
            Terminator::Ret(vec![1]),
        );
        g.locals = vec![LirType::Str, LirType::Str];
        g.ret = LirType::Str;
        let mut h = function(
            "H",
            vec![
                Instr::Const { span, dst: 0, lit: Lit::Int(40) },
                Instr::Const { span, dst: 1, lit: Lit::Str(std::sync::Arc::from("x")) },
                Instr::Concat { span, dst: 2, lhs: 0, rhs: 1 },
            ],
            Terminator::Ret(vec![2]),
        );
        h.locals = vec![LirType::I64, LirType::Str, LirType::Str];
        h.ret = LirType::Str;
        let leaked: &'static Module = Box::leak(Box::new(Module {
            functions: vec![f, g, h],
            fn_index: BTreeMap::from([("F".into(), 0), ("G".into(), 1), ("H".into(), 2)]),
            ..Module::default()
        }));
        let mut machine = Machine::new(leaked);
        let out = machine.call("F", Vec::new()).expect("call F");
        assert!(matches!(&out, Value::Str(s) if &**s == "abcd"), "{out:?}");
        let out = machine.call("G", Vec::new()).expect("call G");
        assert!(matches!(&out, Value::Str(s) if &**s == "ab"), "{out:?}");
        let out = machine.call("H", Vec::new()).expect("call H");
        assert!(matches!(&out, Value::Str(s) if &**s == "40x"), "{out:?}");
    }

    #[test]
    fn set_field_replaces_old_value() {
        let span = Span { start: 0, end: 0 };
        let mut f = function(
            "F",
            vec![
                Instr::ObjNew { span, dst: 0, class: 0, instance_size: 8 },
                Instr::Const { span, dst: 1, lit: Lit::Int(7) },
                Instr::SetField { span, obj: 0, field: 0, value: 1 },
                Instr::Const { span, dst: 2, lit: Lit::Int(9) },
                Instr::SetField { span, obj: 0, field: 0, value: 2 },
                Instr::GetField { span, dst: 1, obj: 0, field: 0 },
            ],
            Terminator::Ret(vec![1]),
        );
        f.locals = vec![LirType::Obj(std::sync::Arc::from("C")), LirType::I64, LirType::I64];
        f.ret = LirType::I64;
        let mut g = function(
            "G",
            vec![
                Instr::ObjNew { span, dst: 0, class: 0, instance_size: 8 },
                Instr::Const { span, dst: 1, lit: Lit::Int(11) },
                Instr::SetFieldByName { span, obj: 0, field: std::sync::Arc::from("x"), value: 1 },
                Instr::GetField { span, dst: 1, obj: 0, field: 0 },
            ],
            Terminator::Ret(vec![1]),
        );
        g.locals = vec![LirType::Obj(std::sync::Arc::from("C")), LirType::I64];
        g.ret = LirType::I64;
        let leaked: &'static Module = Box::leak(Box::new(Module {
            functions: vec![f, g],
            fn_index: BTreeMap::from([("F".into(), 0), ("G".into(), 1)]),
            classes: vec![class_desc()],
            ..Module::default()
        }));
        let mut machine = Machine::new(leaked);
        let out = machine.call("F", Vec::new()).expect("call F");
        assert_eq!(out, Value::Int(9), "{out:?}");
        let out = machine.call("G", Vec::new()).expect("call G");
        assert_eq!(out, Value::Int(11), "{out:?}");
    }
}
