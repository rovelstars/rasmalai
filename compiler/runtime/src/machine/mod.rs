use crate::value::{Arena, ArrayTable, ClosureVal, ErrorVal, GenericMapTable, MapTable, PrettyCtx, Value};
use diagnostics::Span;
use lir::instr::*;
use std::collections::BTreeSet;

#[derive(Debug, PartialEq)]
pub enum ExecError {
    Throw(Value),
    Fatal(String),
}

pub const MAX_TRACE_FRAMES: usize = 64;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LirFrame {
    pub func: usize,
    pub span: Span,
}

pub struct Machine<'a> {
    pub module: &'a Module,
    pub arena: Arena,
    pub arrays: ArrayTable,
    pub maps: MapTable,
    pub gmaps: GenericMapTable,
    pub output: Vec<String>,
    pub error_span: Option<Span>,
    pub error_func: Option<String>,
    pub fuel: Option<u64>,
    pub max_depth: Option<u32>,
    depth: u32,
    ptr_seq: i64,
    json_maps: BTreeSet<i64>,
    stack_slots: BTreeSet<usize>,
    frames: Vec<LirFrame>,
    backtrace: Vec<LirFrame>,
    trace_limit: usize,
    argv_pool: Vec<Vec<Value>>,
    locals_pool: Vec<Vec<Value>>,
    owned_pool: Vec<BTreeSet<Local>>,
    ever_owned_pool: Vec<BTreeSet<Local>>,
    defers_pool: Vec<Vec<Vec<Instr>>>,
}

fn term_span(term: &Terminator) -> Option<Span> {
    match term {
        Terminator::BrIf { span, .. }
        | Terminator::BrErr { span, .. }
        | Terminator::Switch { span, .. }
        | Terminator::Throw { span, .. }
        | Terminator::Rethrow { span, .. }
        | Terminator::Unreachable { span } => Some(*span),
        Terminator::Ret(_) | Terminator::Br(_) => None,
    }
}

fn heap_alias(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::Array { id: x }, Value::Array { id: y }) => x == y,
        (
            Value::Obj { slot: s1, epoch: e1 },
            Value::Obj { slot: s2, epoch: e2 },
        ) => s1 == s2 && e1 == e2,
        (Value::Enum(a), Value::Enum(b)) => {
            a.enu == b.enu
                && a.variant == b.variant
                && a.payload.len() == b.payload.len()
                && a.payload.iter().zip(b.payload.iter()).all(|(x, y)| heap_alias(x, y))
        }
        _ => false,
    }
}

struct Frame {
    func: usize,
    locals: Vec<Value>,
    defers: Vec<Vec<Instr>>,
    bb: BlockId,
    owned: BTreeSet<Local>,
    ever_owned: BTreeSet<Local>,
    nborrowed: usize,
}


mod builtin;
mod builtin_json;
mod exec;

impl<'a> Machine<'a> {
    pub fn new(module: &'a Module) -> Machine<'a> {
        Machine {
            module,
            arena: Arena::new(),
            arrays: ArrayTable::default(),
            maps: MapTable::default(),
            gmaps: GenericMapTable::default(),
            output: Vec::new(),
            error_span: None,
            error_func: None,
            fuel: None,
            max_depth: None,
            depth: 0,
            ptr_seq: 0,
            json_maps: BTreeSet::new(),
            stack_slots: BTreeSet::new(),
            frames: Vec::new(),
            backtrace: Vec::new(),
            trace_limit: 8,
            argv_pool: Vec::new(),
            locals_pool: Vec::new(),
            owned_pool: Vec::new(),
            ever_owned_pool: Vec::new(),
            defers_pool: Vec::new(),
        }
    }

    pub fn set_trace_limit(&mut self, limit: usize) {
        self.trace_limit = limit.min(MAX_TRACE_FRAMES);
    }

    pub fn take_backtrace(&mut self) -> Vec<LirFrame> {
        std::mem::take(&mut self.backtrace)
    }

    pub fn backtrace(&self) -> &[LirFrame] {
        &self.backtrace
    }

    fn note_error(&mut self, span: Span) {
        if self.backtrace.is_empty() && !self.frames.is_empty() {
            self.backtrace = self.frames.clone();
        }
        if self.error_span.is_none() && span != UNKNOWN_SPAN {
            self.error_span = Some(span);
        }
    }

    fn note_span(&mut self, span: Span) {
        if let Some(frame) = self.frames.last_mut() {
            frame.span = span;
        }
    }


    fn native_value_error(&mut self, span: Span) -> ExecError {
        self.note_error(span);
        ExecError::Fatal("got null or a value of the wrong type".to_string())
    }


    fn native_arity_error(&mut self, span: Span) -> ExecError {
        self.note_error(span);
        ExecError::Fatal("takes no arguments".to_string())
    }


    fn note_func(&mut self, fr: &Frame) {
        if self.error_func.is_none() {
            self.error_func = Some(self.module.functions[fr.func].name.clone());
        }
    }


    pub fn new_array(&mut self, elems: Vec<Value>) -> Value {
        let elems: Vec<Value> = elems.into_iter().map(|v| self.shared(v)).collect();
        let id = self.arrays.alloc_with(elems);
        Value::Array { id }
    }


    fn strings_of(&self, id: usize) -> Result<Vec<String>, ExecError> {
        match self.arrays.with_live(id, |live| {
            live.elems
                .iter()
                .map(|e| match e {
                    Value::Str(s) => Some(s.clone()),
                    _ => None,
                })
                .collect::<Option<Vec<String>>>()
        }) {
            Some(Some(items)) => Ok(items),
            _ => Err(ExecError::Fatal("expected Array<String>".to_string())),
        }
    }


    pub fn call(&mut self, name: &str, args: Vec<Value>) -> Result<Value, ExecError> {
        crate::guard::guard_install();
        #[cfg(target_arch = "wasm32")]
        {
            return self.call_inner(name, args);
        }
        #[cfg(not(target_arch = "wasm32"))]
        {
            const INTERP_STACK: usize = 64 * 1024 * 1024;
            std::thread::scope(|s| {
                std::thread::Builder::new()
                    .name("rnx-interp".to_string())
                    .stack_size(INTERP_STACK)
                    .spawn_scoped(s, || {
                            crate::guard::guard_thread_init();
                        self.call_inner(name, args)
                    })
                    .map(|h| h.join().unwrap_or(Err(ExecError::Fatal("interpreter thread failed".to_string()))))
                    .unwrap_or_else(|_| Err(ExecError::Fatal("interpreter thread failed to spawn".to_string())))
            })
        }
    }


    fn call_inner(&mut self, name: &str, args: Vec<Value>) -> Result<Value, ExecError> {
        let id = self.module.fn_id(name).ok_or_else(|| {
            ExecError::Fatal(format!("unknown function `{name}`"))
        })?;
        let vals = self.run_fn_public(id, args)?;
        Ok(vals.into_iter().next().unwrap_or(Value::Null))
    }


    pub fn run_fn_public(&mut self, fi: usize, args: Vec<Value>) -> Result<Vec<Value>, ExecError> {
        self.run_fn(fi, args)
    }

    pub fn run_fn_public_ref(&mut self, fi: usize, args: &[Value]) -> Result<Vec<Value>, ExecError> {
        self.enter_call()?;
        let out = self.run_fn_inner(fi, args.iter().cloned());
        self.depth -= 1;
        out
    }

    fn enter_call(&mut self) -> Result<(), ExecError> {
        if unsafe { crate::native::rnx_stack_check() }
            < crate::native::STACK_RESERVE_BYTES as i64
        {
            return Err(ExecError::Fatal(
                crate::native::STACK_EXHAUSTED_MSG.to_string(),
            ));
        }
        self.depth += 1;
        if let Some(max) = self.max_depth {
            if self.depth > max {
                self.depth -= 1;
                return Err(ExecError::Fatal(format!(
                    "comptime call depth exceeds {max}"
                )));
            }
        }
        Ok(())
    }

    fn run_fn(&mut self, fi: usize, args: Vec<Value>) -> Result<Vec<Value>, ExecError> {
        self.enter_call()?;
        let out = self.run_fn_inner(fi, args);
        self.depth -= 1;
        out
    }

    fn run_fn_drained(&mut self, fi: usize, args: &mut Vec<Value>) -> Result<Vec<Value>, ExecError> {
        self.enter_call()?;
        let out = self.run_fn_inner(fi, args.drain(..));
        self.depth -= 1;
        out
    }

    fn return_argv(&mut self, argv: Vec<Value>) {
        if self.argv_pool.len() < 64 {
            self.argv_pool.push(argv);
        }
    }

    fn run_fn_inner(&mut self, fi: usize, args: impl IntoIterator<Item = Value>) -> Result<Vec<Value>, ExecError> {
        let nlocals = self.module.functions[fi].locals.len();
        let mut locals = match self.locals_pool.pop() {
            Some(mut v) => {
                v.resize(nlocals, Value::Null);
                v.fill(Value::Null);
                v
            }
            None => vec![Value::Null; nlocals],
        };
        for (i, a) in args.into_iter().enumerate() {
            if i < nlocals {
                locals[i] = a;
            }
        }
        let nborrowed = self.module.functions[fi].params.len();
        let mut owned = self.owned_pool.pop().unwrap_or_default();
        owned.clear();
        let mut ever_owned = self.ever_owned_pool.pop().unwrap_or_default();
        ever_owned.clear();
        let mut defers = self.defers_pool.pop().unwrap_or_default();
        defers.clear();
        let mut fr = Frame {
            func: fi,
            locals,
            defers,
            bb: 0,
            owned,
            ever_owned,
            nborrowed,
        };
        let tracked = self.trace_limit > 0;
        if tracked {
            if self.frames.len() >= self.trace_limit {
                self.frames.remove(0);
            }
            self.frames.push(LirFrame { func: fi, span: UNKNOWN_SPAN });
        }
        let result = self.run_fn_body(&mut fr);
        if tracked {
            self.frames.pop();
        }
        if self.locals_pool.len() < 64 {
            self.locals_pool.push(fr.locals);
        }
        if self.owned_pool.len() < 64 {
            self.owned_pool.push(fr.owned);
        }
        if self.ever_owned_pool.len() < 64 {
            self.ever_owned_pool.push(fr.ever_owned);
        }
        if self.defers_pool.len() < 64 {
            self.defers_pool.push(fr.defers);
        }
        result
    }

    fn run_fn_body(&mut self, fr: &mut Frame) -> Result<Vec<Value>, ExecError> {
        loop {
            let term = self.run_block(fr)?;
            match term {
                Flow::Return { values, locals } => {
                    self.drain_defers(fr, 0)?;
                    self.drop_frame_roots(fr, &locals)?;
                    return Ok(values);
                }
                Flow::Goto(bb) => {
                    fr.bb = bb;
                }
            }
        }
    }


    fn run_block(&mut self, fr: &mut Frame) -> Result<Flow, ExecError> {
        let module = self.module;
        let block = &module.functions[fr.func].blocks[fr.bb];
        for ins in &block.instrs {
            self.note_span(ins.span());
            if let Err(e) = self.exec(fr, ins) {
                self.note_error(ins.span());
                self.note_func(fr);
                return Err(e);
            }
        }
        let term = &block.term;
        if let Some(span) = term_span(term) {
            self.note_span(span);
        }
        match self.exec_term(fr, term) {
            Err(e) => {
                if let Some(span) = term_span(term) {
                    self.note_error(span);
                }
                self.note_func(fr);
                Err(e)
            }
            ok => ok,
        }
    }


    fn drain_defers(&mut self, fr: &mut Frame, keep: usize) -> Result<(), ExecError> {
        while fr.defers.len() > keep {
            let body = fr.defers.pop().unwrap_or_default();
            for ins in &body {
                self.note_span(ins.span());
                if let Err(e) = self.exec(fr, ins) {
                    self.note_error(ins.span());
                    self.note_func(fr);
                    return Err(e);
                }
            }
        }
        Ok(())
    }


    fn heaps(&self) -> crate::ichan::Heaps {
        crate::ichan::Heaps {
            objs: self.arena.share(),
            arrs: self.arrays.share(),
            maps: self.maps.share(),
            gmaps: self.gmaps.share(),
        }
    }


    fn pool_int(&self, fr: &Frame, l: Local, what: &str) -> Result<i64, ExecError> {
        match &fr.locals[l as usize] {
            Value::Int(v) => Ok(*v),
            o => Err(ExecError::Fatal(format!("pool {what} needs Int, got {}", o.display()))),
        }
    }


    fn vec_float(&self, fr: &Frame, l: Local) -> Result<f64, ExecError> {
        match &fr.locals[l as usize] {
            Value::Float(v, _) => Ok(*v),
            Value::Int(v) => Ok(*v as f64),
            o => Err(ExecError::Fatal(format!("vector lane needs Float, got {}", o.display()))),
        }
    }


    fn vec_f32(&self, fr: &Frame, l: Local) -> Result<[f32; 4], ExecError> {
        match &fr.locals[l as usize] {
            Value::Vec4f(v) => Ok(*v),
            o => Err(ExecError::Fatal(format!("Vec4f needed, got {}", o.display()))),
        }
    }


    fn vec_i32(&self, fr: &Frame, l: Local) -> Result<[i32; 4], ExecError> {
        match &fr.locals[l as usize] {
            Value::Vec4i(v) => Ok(*v),
            o => Err(ExecError::Fatal(format!("Vec4i needed, got {}", o.display()))),
        }
    }


    fn pool_handle(&self, fr: &Frame, l: Local) -> Result<i64, ExecError> {
        match &fr.locals[l as usize] {
            Value::Pointer(t) => Ok(*t),
            o => Err(ExecError::Fatal(format!("pool handle needed, got {}", o.display()))),
        }
    }


    fn local_ty<'m>(&'m self, fr: &Frame, l: Local) -> &'m LirType {
        self.module.functions[fr.func]
            .locals
            .get(l as usize)
            .unwrap_or(&LirType::Any)
    }


    fn own(&self, fr: &mut Frame, l: Local) {
        if (l as usize) < fr.nborrowed {
            return;
        }
        fr.owned.insert(l);
        fr.ever_owned.insert(l);
    }


    fn drop_value(&mut self, v: Value) -> Result<(), ExecError> {
        if let Value::Array { id } = v {
            return self.drop_array(id);
        }
        if let Value::Enum(ev) = v {
            for p in ev.payload {
                self.drop_value(p)?;
            }
            return Ok(());
        }
        if let Value::Closure(c) = v {
            for p in c.captures {
                self.drop_value(p)?;
            }
            return Ok(());
        }
        let (slot, epoch) = match v {
            Value::Obj { slot, epoch } => (slot, epoch),
            _ => return Ok(()),
        };
        let (class, count) = match self.arena.inspect(slot, epoch) {
            Some(v) => v,
            None => return Ok(()),
        };

        if count > 1 {
            self.arena.release_if_last(slot);
            return Ok(());
        }
        if let Some(dtor) = self.module.classes.get(class).and_then(|c| c.dtor) {
            let o = Value::Obj { slot, epoch };
            let _ = self.run_fn(dtor, vec![o]);
        } else if let Some(deinit) = self.module.classes.get(class).and_then(|c| c.deinit) {
            let o = Value::Obj { slot, epoch };
            let _ = self.run_fn(deinit, vec![o]);
        }
        self.arena.release_if_last(slot);
        self.stack_slots.remove(&slot);
        Ok(())
    }


    fn drop_array(&mut self, id: usize) -> Result<(), ExecError> {
        let elems = match self.arrays.count(id) {
            None => return Ok(()),
            Some(c) if c > 1 => {
                self.arrays.release(id);
                return Ok(());
            }
            Some(_) => match self.arrays.release(id) {
                Some(elems) => elems,
                None => return Ok(()),
            },
        };
        for e in elems {
            self.drop_value(e)?;
        }
        Ok(())
    }


    fn copy_heap(&mut self, fr: &mut Frame, dst: Local, src: Local) -> Result<(), ExecError> {
        // A copy moves ownership from the source to the destination. When the
        // source is unowned (a borrowed parameter or alias), the destination
        // takes its own reference, mirroring the native backends. Without
        // that retain, an explicit release of the copy frees memory the copy
        // does not own.
        if dst == src {
            return Ok(());
        }
        let alias = heap_alias(&fr.locals[dst as usize], &fr.locals[src as usize]);
        if fr.owned.contains(&dst) && !alias {
            self.drop_local(fr, dst)?;
        }
        let borrowed = !fr.owned.contains(&src);
        let v = fr.locals[src as usize].clone();
        fr.locals[dst as usize] = v;
        if (dst as usize) < fr.nborrowed {
            // A borrowed destination cannot own the reference, so the source keeps its root.
            return Ok(());
        }
        fr.owned.remove(&src);
        fr.ever_owned.remove(&src);
        if borrowed {
            let v = fr.locals[dst as usize].clone();
            fr.locals[dst as usize] = self.shared(v);
        }
        self.own(fr, dst);
        Ok(())
    }

    fn drop_local(&mut self, fr: &mut Frame, l: Local) -> Result<(), ExecError> {
        fr.owned.remove(&l);
        fr.ever_owned.remove(&l);
        let v = fr.locals[l as usize].clone();
        self.drop_value(v)
    }


    fn drop_frame_roots(&mut self, fr: &mut Frame, ret: &[Local]) -> Result<(), ExecError> {
        let live: Vec<Local> = fr.ever_owned.iter().copied().collect();
        for l in live {
            if ret.contains(&l) {
                continue;
            }
            self.drop_local(fr, l)?;
        }
        Ok(())
    }

}

enum Flow {
    Goto(BlockId),
    Return { values: Vec<Value>, locals: Vec<Local> },
}

fn any_tag_of(v: &Value) -> Option<i64> {
    match v {
        Value::Int(_) => Some(0),
        Value::Bool(_) => Some(1),
        Value::Float(_, _) => Some(2),
        Value::Str(_) => Some(3),
        _ => None,
    }
}

fn obj_class_idx(_module: &Module, arena: &Arena, v: &Value) -> Option<usize> {
    match v {
        Value::Obj { slot, epoch } => arena.get(*slot, *epoch),
        Value::Struct { class, .. } => Some(*class),
        _ => None,
    }
}

fn pat_matches(module: &Module, arena: &Arena, v: &Value, pat: &SwitchPat) -> bool {
    match pat {
        SwitchPat::Int(i) => matches!(v, Value::Int(x) if x == i),
        SwitchPat::Enum { enu, variant } => matches!(
            v,
            Value::Enum(ev) if ev.enu == *enu && ev.variant == *variant
        ),
        SwitchPat::Is { tag, check, .. } => {
            if let Value::Error(e) = v {
                return &e.tag == tag;
            }
            match check {
                lir::instr::IsDecision::Const(b) => *b,
                lir::instr::IsDecision::Tag(pt) => any_tag_of(v) == Some(*pt),
                lir::instr::IsDecision::Class(ci) => match obj_class_idx(module, arena, v) {
                    Some(rt) => lir::instr::is_subclass_of(module, rt, *ci),
                    None => false,
                },
                lir::instr::IsDecision::Iface(ii) => match obj_class_idx(module, arena, v) {
                    Some(ci) => module
                        .classes
                        .get(ci)
                        .map(|c| c.ifaces.contains(ii))
                        .unwrap_or(false),
                    None => false,
                },
            }
        }
        SwitchPat::Range { lo, hi, inclusive } => match v {
            Value::Int(x) => {
                if *inclusive {
                    *x >= *lo && *x <= *hi
                } else {
                    *x >= *lo && *x < *hi
                }
            }
            _ => false,
        },
    }
}

impl<'a> Machine<'a> {
    pub fn pretty_ctx(&self, color: bool) -> PrettyCtx<'_> {
        PrettyCtx {
            module: self.module,
            arena: &self.arena,
            arrays: &self.arrays,
            gmaps: &self.gmaps,
            color,
        }
    }

    pub fn to_pretty(&self, v: &Value) -> String {
        let ctx = self.pretty_ctx(false);
        let mut out = String::new();
        v.pretty(&ctx, 0, &mut Vec::new(), &mut out);
        out
    }

    pub fn to_pretty_colored(&self, v: &Value, fd: i64) -> String {
        let ctx = self.pretty_ctx(crate::native::pretty::pretty_color_on(fd));
        let mut out = String::new();
        v.pretty(&ctx, 0, &mut Vec::new(), &mut out);
        out
    }
}

fn as_u64(v: &Value) -> Result<u64, ExecError> {
    match v {
        Value::UInt(u) => Ok(*u),
        Value::Int(i) => Ok(*i as u64),
        other => Err(ExecError::Fatal(format!("unsigned operand needs `UInt`, got {}", other.display()))),
    }
}

fn arith(op: ArithOp, kind: NumKind, a: &Value, b: &Value) -> Result<Value, ExecError> {
    if matches!(kind, NumKind::UInt) {
        let (x, y) = (as_u64(a)?, as_u64(b)?);
        let r = match op {
            ArithOp::Add => x.wrapping_add(y),
            ArithOp::Sub => x.wrapping_sub(y),
            ArithOp::Mul => x.wrapping_mul(y),
            ArithOp::Div => {
                if y == 0 {
                    return Err(ExecError::Fatal("division by zero".to_string()));
                }
                x / y
            }
            ArithOp::Mod => {
                if y == 0 {
                    return Err(ExecError::Fatal("division by zero".to_string()));
                }
                x % y
            }
            ArithOp::BitAnd => x & y,
            ArithOp::BitOr => x | y,
            ArithOp::BitXor => x ^ y,
            ArithOp::Shl => x.wrapping_shl((y & 63) as u32),
            ArithOp::Shr | ArithOp::Zshr => x.wrapping_shr((y & 63) as u32),
        };
        return Ok(Value::UInt(r));
    }
    match (a, b) {
        (Value::Pointer(x), Value::Int(y)) => match op {
            ArithOp::Add => Ok(Value::Pointer(x.wrapping_add(*y))),
            ArithOp::Sub => Ok(Value::Pointer(x.wrapping_sub(*y))),
            _ => Err(ExecError::Fatal("pointer arithmetic supports `+` and `-` only".to_string())),
        },
        (Value::Int(x), Value::Pointer(y)) => match op {
            ArithOp::Add => Ok(Value::Pointer(x.wrapping_add(*y))),
            _ => Err(ExecError::Fatal("pointer arithmetic supports `+` and `-` only".to_string())),
        },
        (Value::Pointer(x), Value::Pointer(y)) => match op {
            ArithOp::Sub => Ok(Value::Int(x.wrapping_sub(*y))),
            _ => Err(ExecError::Fatal("pointer arithmetic supports `+` and `-` only".to_string())),
        },
        (Value::StackToken(x), Value::Int(y)) => match op {
            ArithOp::Add => Ok(Value::StackToken(x.wrapping_add(*y))),
            ArithOp::Sub => Ok(Value::StackToken(x.wrapping_sub(*y))),
            _ => Err(ExecError::Fatal("pointer arithmetic supports `+` and `-` only".to_string())),
        },
        (Value::Int(x), Value::StackToken(y)) => match op {
            ArithOp::Add => Ok(Value::StackToken(x.wrapping_add(*y))),
            _ => Err(ExecError::Fatal("pointer arithmetic supports `+` and `-` only".to_string())),
        },
        (Value::StackToken(x), Value::StackToken(y)) => match op {
            ArithOp::Sub => Ok(Value::Int(x.wrapping_sub(*y))),
            _ => Err(ExecError::Fatal("pointer arithmetic supports `+` and `-` only".to_string())),
        },
        (Value::Int(x), Value::Int(y)) => {
            let r = match op {
                ArithOp::Add => x.wrapping_add(*y),
                ArithOp::Sub => x.wrapping_sub(*y),
                ArithOp::Mul => x.wrapping_mul(*y),
                ArithOp::Div => {
                    if *y == 0 {
                        return Err(ExecError::Fatal("division by zero".to_string()));
                    }
                    x.wrapping_div(*y)
                }
                ArithOp::Mod => {
                    if *y == 0 {
                        return Err(ExecError::Fatal("division by zero".to_string()));
                    }
                    x.wrapping_rem(*y)
                }
                ArithOp::BitAnd => x & y,
                ArithOp::BitOr => x | y,
                ArithOp::BitXor => x ^ y,
                ArithOp::Shl => x.wrapping_shl((*y as u64 & 63) as u32),
                ArithOp::Shr => x.wrapping_shr((*y as u64 & 63) as u32),
                ArithOp::Zshr => ((*x as u64).wrapping_shr((*y as u64 & 63) as u32)) as i64,
            };
            Ok(Value::Int(r))
        }
        // BCE loop versioning conjoins Cmp results with BitAnd; keep accepting
        // the Bool shape both JITs already lower as 0/1 integers.
        (Value::Bool(x), Value::Bool(y))
            if matches!(op, ArithOp::BitAnd | ArithOp::BitOr | ArithOp::BitXor) =>
        {
            let r = match op {
                ArithOp::BitAnd => *x & *y,
                ArithOp::BitOr => *x | *y,
                _ => *x ^ *y,
            };
            Ok(Value::Bool(r))
        }
        _ => {
            let (x, xk) = num(a)?;
            let (y, yk) = num(b)?;
            let fast = xk == FloatKind::Fast || yk == FloatKind::Fast;
            let k = if fast { FloatKind::Fast } else { FloatKind::Strict };
            let r = match op {
                ArithOp::Add => x + y,
                ArithOp::Sub => x - y,
                ArithOp::Mul => x * y,
                ArithOp::Div => x / y,
                ArithOp::Mod => x % y,
                ArithOp::BitAnd | ArithOp::BitOr | ArithOp::BitXor | ArithOp::Shl | ArithOp::Shr | ArithOp::Zshr => {
                    return Err(ExecError::Fatal("bitwise operations need `Int` operands".to_string()));
                }
            };
            Ok(Value::Float(r, k))
        }
    }
}

fn num(v: &Value) -> Result<(f64, FloatKind), ExecError> {
    match v {
        Value::Int(i) => Ok((*i as f64, FloatKind::Strict)),
        Value::UInt(i) => Ok((*i as f64, FloatKind::Strict)),
        Value::Float(f, k) => Ok((*f, *k)),
        _ => Err(ExecError::Fatal(format!("not a number: {}", v.display()))),
    }
}

fn cmp(op: CmpOp, kind: NumKind, a: &Value, b: &Value) -> Result<bool, ExecError> {
    if matches!(kind, NumKind::UInt) {
        let x = as_u64(a)?;
        let y = as_u64(b)?;
        return Ok(match op {
            CmpOp::Eq => x == y,
            CmpOp::NotEq => x != y,
            CmpOp::Lt => x < y,
            CmpOp::LtEq => x <= y,
            CmpOp::Gt => x > y,
            CmpOp::GtEq => x >= y,
        });
    }
    match op {
        CmpOp::Eq => Ok(eq(a, b)),
        CmpOp::NotEq => Ok(!eq(a, b)),
        CmpOp::Lt | CmpOp::LtEq | CmpOp::Gt | CmpOp::GtEq => {
            if let (Value::Str(x), Value::Str(y)) = (a, b) {
                return Ok(match op {
                    CmpOp::Lt => x < y,
                    CmpOp::LtEq => x <= y,
                    CmpOp::Gt => x > y,
                    CmpOp::GtEq => x >= y,
                    _ => false,
                });
            }
            let (x, _) = num(a)?;
            let (y, _) = num(b)?;
            Ok(match op {
                CmpOp::Lt => x < y,
                CmpOp::LtEq => x <= y,
                CmpOp::Gt => x > y,
                CmpOp::GtEq => x >= y,
                _ => false,
            })
        }
    }
}

fn eq(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::Int(x), Value::Int(y)) => x == y,
        (Value::Float(x, _), Value::Float(y, _)) => x == y,
        (Value::Bool(x), Value::Bool(y)) => x == y,
        (Value::Str(x), Value::Str(y)) => x == y,
        (Value::Null, Value::Null) => true,
        (Value::Obj { slot: a, epoch: x }, Value::Obj { slot: b, epoch: y }) => a == b && x == y,
        _ => a == b,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

    fn function(name: &str, instrs: Vec<Instr>, term: Terminator) -> Function {
        Function {
            name: name.to_string(),
            params: Vec::new(),
            sig_params: Vec::new(),
            ret: LirType::Void,
            throws: false,
            is_unsafe: false,
            method_self: false,
            is_pub: false,
            is_closure: false,
            locals: Vec::new(),
            blocks: vec![Block { instrs, term }],
        }
    }

    fn call(target: usize, span: Span) -> Instr {
        Instr::Call {
            span,
            dsts: Vec::new(),
            err: None,
            target: CallTarget::Fn(target),
            args: Vec::new(),
        }
    }

    fn nested_module() -> Module {
        let outer = Span { start: 10, end: 20 };
        let middle = Span { start: 30, end: 40 };
        let leaf = Span { start: 50, end: 60 };
        Module {
            functions: vec![
                function("Main", vec![call(1, outer)], Terminator::Ret(Vec::new())),
                function("middle", vec![call(2, middle)], Terminator::Ret(Vec::new())),
                function("leaf", Vec::new(), Terminator::Unreachable { span: leaf }),
            ],
            fn_index: BTreeMap::from([
                ("Main".to_string(), 0),
                ("middle".to_string(), 1),
                ("leaf".to_string(), 2),
            ]),
            ..Module::default()
        }
    }

    fn failing_machine(limit: usize) -> Machine<'static> {
        let leaked: &'static Module = Box::leak(Box::new(nested_module()));
        let mut machine = Machine::new(leaked);
        machine.set_trace_limit(limit);
        let result = machine.call("Main", Vec::new());
        assert!(matches!(&result, Err(ExecError::Fatal(_))), "{result:?}");
        machine
    }

    #[test]
    fn snapshot_records_push_order_and_leaf_span() {
        let machine = failing_machine(8);
        let trace = machine.backtrace();
        assert_eq!(trace.len(), 3);
        assert_eq!(trace[0].func, 0);
        assert_eq!(trace[1].func, 1);
        assert_eq!(trace[2].func, 2);
        assert_eq!(trace[2].span, Span { start: 50, end: 60 });
        assert_eq!(machine.error_span, Some(Span { start: 50, end: 60 }));
        assert_eq!(machine.error_func.as_deref(), Some("leaf"));
    }

    #[test]
    fn snapshot_is_bounded_by_trace_limit() {
        let machine = failing_machine(2);
        let trace = machine.backtrace();
        assert_eq!(trace.len(), 2);
        assert_eq!(trace[0].func, 1);
        assert_eq!(trace[1].func, 2);
    }

    #[test]
    fn zero_trace_limit_keeps_legacy_error_fields() {
        let machine = failing_machine(0);
        assert!(machine.backtrace().is_empty());
        assert_eq!(machine.error_span, Some(Span { start: 50, end: 60 }));
        assert_eq!(machine.error_func.as_deref(), Some("leaf"));
    }
}
