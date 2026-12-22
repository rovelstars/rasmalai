use crate::instr::*;
use crate::opt::{instr_dst, instr_reads, term_reads};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, Debug, Default)]
struct LocalSet {
    words: Vec<u64>,
    len: usize,
}

struct LocalSetIter<'a> {
    words: &'a [u64],
    word: usize,
    bits: u64,
}

impl Iterator for LocalSetIter<'_> {
    type Item = Local;

    fn next(&mut self) -> Option<Local> {
        loop {
            if self.bits != 0 {
                let bit = self.bits.trailing_zeros() as usize;
                self.bits &= self.bits - 1;
                return Some((self.word * 64 + bit) as Local);
            }
            self.word += 1;
            if self.word >= self.words.len() {
                return None;
            }
            self.bits = self.words[self.word];
        }
    }
}

impl<'a> IntoIterator for &'a LocalSet {
    type Item = Local;
    type IntoIter = LocalSetIter<'a>;

    fn into_iter(self) -> LocalSetIter<'a> {
        self.iter()
    }
}

impl Extend<Local> for LocalSet {
    fn extend<T: IntoIterator<Item = Local>>(&mut self, iter: T) {
        for l in iter {
            self.insert(l);
        }
    }
}

impl FromIterator<Local> for LocalSet {
    fn from_iter<T: IntoIterator<Item = Local>>(iter: T) -> LocalSet {
        let mut out = LocalSet::default();
        out.extend(iter);
        out
    }
}

#[allow(dead_code)]
impl LocalSet {
    fn with_capacity(n: usize) -> LocalSet {
        LocalSet {
            words: vec![0; n.div_ceil(64)],
            len: 0,
        }
    }

    fn insert(&mut self, l: Local) -> bool {
        let idx = l as usize;
        let w = idx / 64;
        if w >= self.words.len() {
            self.words.resize(w + 1, 0);
        }
        let bit = 1u64 << (idx % 64);
        let was = self.words[w] & bit != 0;
        if !was {
            self.words[w] |= bit;
            self.len += 1;
        }
        !was
    }

    fn contains(&self, l: Local) -> bool {
        let idx = l as usize;
        match self.words.get(idx / 64) {
            Some(word) => word & (1u64 << (idx % 64)) != 0,
            None => false,
        }
    }

    fn remove(&mut self, l: Local) -> bool {
        let idx = l as usize;
        match self.words.get_mut(idx / 64) {
            Some(word) => {
                let bit = 1u64 << (idx % 64);
                let was = *word & bit != 0;
                if was {
                    *word &= !bit;
                    self.len -= 1;
                }
                was
            }
            None => false,
        }
    }

    fn len(&self) -> usize {
        self.len
    }

    fn is_empty(&self) -> bool {
        self.len == 0
    }

    fn iter(&self) -> LocalSetIter<'_> {
        LocalSetIter {
            words: &self.words,
            word: 0,
            bits: self.words.first().copied().unwrap_or(0),
        }
    }
}

fn vec_get<'a, T>(v: &'a [Option<T>], l: Local) -> Option<&'a T> {
    v.get(l as usize).and_then(|o| o.as_ref())
}

fn vec_insert<T>(v: &mut Vec<Option<T>>, l: Local, val: T) {
    let idx = l as usize;
    if idx >= v.len() {
        v.resize_with(idx + 1, || None);
    }
    v[idx] = Some(val);
}

#[allow(dead_code)]
fn vec_remove<T>(v: &mut Vec<Option<T>>, l: Local) -> Option<T> {
    match v.get_mut(l as usize) {
        Some(slot) => slot.take(),
        None => None,
    }
}

fn vec_entry<'a, T: Default>(v: &'a mut Vec<Option<T>>, l: Local) -> &'a mut T {
    let idx = l as usize;
    if idx >= v.len() {
        v.resize_with(idx + 1, || None);
    }
    if v[idx].is_none() {
        v[idx] = Some(T::default());
    }
    match v[idx].as_mut() {
        Some(t) => t,
        None => unreachable!(),
    }
}


#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EscapeState {
    NoEscape,
    Escapes,
}

fn union_alias(alias: &mut Vec<Option<Local>>, a: Local, b: Local) {
    let ra = find_root(alias, a);
    let rb = find_root(alias, b);
    if ra != rb {
        vec_insert(alias, ra, rb);
    }
}

fn find_root(alias: &mut Vec<Option<Local>>, x: Local) -> Local {
    let mut path: Vec<Local> = Vec::new();
    let mut cur = x;
    let root = loop {
        match vec_get(alias, cur) {
            Some(&p) if p != cur => {
                path.push(cur);
                cur = p;
            }
            _ => break cur,
        }
    };
    for node in path {
        vec_insert(alias, node, root);
    }
    root
}

fn find_root_ref(alias: &[Option<Local>], mut x: Local) -> Local {
    while let Some(&p) = vec_get(alias, x) {
        if p == x {
            break;
        }
        x = p;
    }
    x
}

fn collect_aliases(func: &Function) -> Vec<Option<Local>> {
    let mut alias: Vec<Option<Local>> = vec![None; func.locals.len()];
    let mut copies: Vec<(Local, Local)> = Vec::new();
    for block in &func.blocks {
        for ins in &block.instrs {
            if let Instr::Copy { dst, src, .. } | Instr::Cast { dst, src, .. } = ins {
                copies.push((*dst, *src));
            }
            if let Instr::Defer { body, .. } = ins {
                for nested in body.iter() {
                    if let Instr::Copy { dst, src, .. } | Instr::Cast { dst, src, .. } = nested {
                        copies.push((*dst, *src));
                    }
                }
            }
        }
    }
    for (dst, src) in copies {
        union_alias(&mut alias, dst, src);
    }
    alias
}

struct EscapeCtx<'a> {
    module: &'a Module,
    memo: BTreeMap<(usize, usize), bool>,
    visiting: Vec<(usize, usize)>,
}

const MAX_DEPTH: usize = 8;

impl<'a> EscapeCtx<'a> {
    fn param_safe(&mut self, id: usize, param: usize) -> bool {
        if let Some(safe) = self.memo.get(&(id, param)) {
            return *safe;
        }
        if self.visiting.len() >= MAX_DEPTH || self.visiting.contains(&(id, param)) {
            return false;
        }
        let callee = match self.module.functions.get(id) {
            Some(f) => f,
            None => return false,
        };
        if param >= callee.params.len() {
            return false;
        }
        self.visiting.push((id, param));
        let safe = self.param_body_safe(id, param);
        self.visiting.pop();
        self.memo.insert((id, param), safe);
        safe
    }

    fn param_body_safe(&mut self, id: usize, param: usize) -> bool {
        let callee = &self.module.functions[id];
        let mut alias = collect_aliases(callee);
        let proot = find_root(&mut alias, param as Local);
        let member = |l: Local| find_root_ref(&alias, l) == proot;
        let owned = |l: Local| {
            matches!(
                callee.locals.get(l as usize),
                Some(LirType::Obj(_))
                    | Some(LirType::Str)
                    | Some(LirType::Array(_))
                    | Some(LirType::Enum(_))
                    | Some(LirType::Closure)
            )
        };
        for block in &callee.blocks {
            for ins in &block.instrs {
                // A cast or copy into an owning local transfers ownership, and
                // the callee's cleanup will release it. The callee may do this
                // before release insertion runs, so the Cast itself is the
                // signal that the argument must live on the heap.
                if let Instr::Cast { dst, src, .. } | Instr::Copy { dst, src, .. } = ins {
                    if member(*src) && owned(*dst) {
                        return false;
                    }
                }
                if self.instr_leaks(ins, member) {
                    return false;
                }
            }
            match &block.term {
                Terminator::Ret(v) => {
                    if v.iter().any(|l| member(*l)) {
                        return false;
                    }
                }
                Terminator::Throw { src, .. } => {
                    if member(*src) {
                        return false;
                    }
                }
                Terminator::Rethrow { err, .. } => {
                    if member(*err) {
                        return false;
                    }
                }
                _ => {}
            }
        }
        true
    }

    fn instr_leaks(&mut self, ins: &Instr, member: impl Fn(Local) -> bool + Copy) -> bool {
        match ins {
            Instr::Call(call) => { let args = &call.args; match &call.target {
                CallTarget::Fn(id) => {
                    for (i, a) in args.iter().enumerate() {
                        if member(*a) && !self.param_safe(*id, i) {
                            return true;
                        }
                    }
                    false
                }
                _ => args.iter().any(|a| member(*a)),
            } },
            Instr::SetField { value, .. } | Instr::SetFieldByName { value, .. } => member(*value),
            // A callee that releases the argument has taken ownership. Stack
            // promotion would hand it an address it then tries to free.
            Instr::Release { obj, .. }
            | Instr::ReleaseAs { obj, .. }
            | Instr::ReleaseField { obj, .. } => member(*obj),
            Instr::ArraySet { value, .. } => member(*value),
            Instr::ArrayPush { value, .. } => member(*value),
            Instr::EnumNew { payload, .. } => payload.iter().any(|p| member(*p)),
            Instr::ClosureNew { captures, .. } => captures.iter().any(|c| member(*c)),
            Instr::GenRefOf { obj, .. } => member(*obj),
            Instr::AddrOf { src, .. } => member(*src),
            Instr::PtrLoad { ptr: src, .. } => member(*src),
            Instr::PtrStore { val, .. } => member(*val),
            Instr::StaticStore { src, .. } | Instr::TlsStore { src, .. } => member(*src),
            Instr::InlineAsm(data) => data.operands.iter().any(|op| match op {
                AsmOperand::Reg { idx, src, .. } => member(*src) || member(*idx),
                AsmOperand::Imm { src } => member(*src),
                AsmOperand::Mem { addr } => member(*addr),
                AsmOperand::Sym { .. } | AsmOperand::Label { .. } => false,
            }),
            Instr::ThreadSpawn { closure, .. } => closure.is_some_and(|c| member(c)),
            Instr::PoolSubmit { arg, closure, .. } => {
                arg.is_some_and(|a| member(a)) || closure.is_some_and(|c| member(c))
            }
            Instr::PoolParallelFor { closure, .. } => closure.is_some_and(|c| member(c)),
            Instr::Defer { body, .. } => body.iter().any(|n| self.instr_leaks(n, member)),
            Instr::Const { .. }
            | Instr::Copy { .. }
            | Instr::Cast { .. }
            | Instr::Convert { .. }
            | Instr::Arith { .. }
            | Instr::Fma { .. }
            | Instr::Cmp { .. }
            | Instr::Not { .. }
            | Instr::Neg { .. }
            | Instr::Concat { .. }
            | Instr::ToStr { .. }
            | Instr::Range { .. }
            | Instr::Stride { .. }
            | Instr::ArrayNew { .. }
            | Instr::ArrayPop { .. }
            | Instr::ArrayLen { .. }
            | Instr::ArrayGet { .. }
            | Instr::ObjNew { .. }
            | Instr::ObjNewArena { .. }
            | Instr::StackAlloc { .. }
            | Instr::EnumPayload { .. }
            | Instr::EnumTag { .. }
            | Instr::Extract { .. }
            | Instr::RangeLo { .. }
            | Instr::RangeHi { .. }
            | Instr::RangeStep { .. }
            | Instr::GetField { .. }
            | Instr::GetFieldByName { .. }
            | Instr::GenRefEmpty { .. }
            | Instr::GenRefGet { .. }
            | Instr::GenRefInvalidate { .. }
            | Instr::ThreadJoin { .. }
            | Instr::PoolInit { .. }
            | Instr::PoolJoin { .. }
            | Instr::PoolShutdown { .. }
            | Instr::VecNew { .. }
            | Instr::VecSplat { .. }
            | Instr::VecExtract { .. }
            | Instr::VecInsert { .. }
            | Instr::VecArith { .. }
            | Instr::VecUnary { .. }
            | Instr::VecDot { .. }
            | Instr::Retain { .. }
            | Instr::RunDefers { .. }
            | Instr::Assert { .. }
            | Instr::StaticLoad { .. } | Instr::TlsLoad { .. }
            | Instr::AsmLabel { .. }
            | Instr::Panic { .. } => false,
        }
    }

    fn roots(&mut self, func: &Function) -> LocalSet {
        let mut alias = collect_aliases(func);
        let mut out: LocalSet = LocalSet::with_capacity(func.locals.len());
        let mut escape = |l: Local| {
            out.insert(find_root(&mut alias, l));
        };
        for block in &func.blocks {
            for ins in &block.instrs {
                self.scan_top(ins, &mut escape);
            }
            match &block.term {
                Terminator::Ret(v) => {
                    for l in v {
                        escape(*l);
                    }
                }
                Terminator::Throw { src, .. } => escape(*src),
                Terminator::Rethrow { err, .. } => escape(*err),
                Terminator::Br(_)
                | Terminator::BrIf { .. }
                | Terminator::BrErr { .. }
                | Terminator::Switch { .. }
                | Terminator::Unreachable { .. } => {}
            }
        }
        out
    }

    fn scan_top(&mut self, ins: &Instr, escape: &mut impl FnMut(Local)) {
        match ins {
            Instr::Call(call) => { let args = &call.args; match &call.target {
                CallTarget::Fn(id) => {
                    for (i, a) in args.iter().enumerate() {
                        if !self.param_safe(*id, i) {
                            escape(*a);
                        }
                    }
                }
                _ => {
                    for a in args {
                        escape(*a);
                    }
                }
            } },
            Instr::SetField { value, .. } | Instr::SetFieldByName { value, .. } => escape(*value),
            Instr::ArraySet { value, .. } => escape(*value),
            Instr::ArrayPush { value, .. } => escape(*value),
            Instr::EnumNew { payload, .. } => {
                for p in payload {
                    escape(*p);
                }
            }
            Instr::ClosureNew { captures, .. } => {
                for c in captures {
                    escape(*c);
                }
            }
            Instr::GenRefOf { obj, .. } => escape(*obj),
            Instr::AddrOf { src, .. } => escape(*src),
            Instr::PtrStore { val, .. } => escape(*val),
            Instr::StaticStore { src, .. } | Instr::TlsStore { src, .. } => escape(*src),
            Instr::InlineAsm(data) => {
                for op in &data.operands {
                    match op {
                        AsmOperand::Reg { idx, src, .. } => {
                            escape(*idx);
                            escape(*src);
                        }
                        AsmOperand::Imm { src } => escape(*src),
                        AsmOperand::Mem { addr } => escape(*addr),
                        AsmOperand::Sym { .. } | AsmOperand::Label { .. } => {}
                    }
                }
            }
            Instr::ThreadSpawn { closure, .. } => {
                if let Some(c) = closure {
                    escape(*c);
                }
            }
            Instr::PoolSubmit { arg, closure, .. } => {
                if let Some(a) = arg {
                    escape(*a);
                }
                if let Some(c) = closure {
                    escape(*c);
                }
            }
            Instr::PoolParallelFor { closure, .. } => {
                if let Some(c) = closure {
                    escape(*c);
                }
            }
            Instr::Defer { body, .. } => {
                for nested in body.iter() {
                    self.scan_top(nested, escape);
                }
            }
            Instr::Const { .. }
            | Instr::Copy { .. }
            | Instr::Cast { .. }
            | Instr::Convert { .. }
            | Instr::Arith { .. }
            | Instr::Fma { .. }
            | Instr::Cmp { .. }
            | Instr::Not { .. }
            | Instr::Neg { .. }
            | Instr::Concat { .. }
            | Instr::ToStr { .. }
            | Instr::Range { .. }
            | Instr::Stride { .. }
            | Instr::ArrayNew { .. }
            | Instr::ArrayPop { .. }
            | Instr::ArrayLen { .. }
            | Instr::ArrayGet { .. }
            | Instr::PtrLoad { .. }
            | Instr::ObjNew { .. }
            | Instr::ObjNewArena { .. }
            | Instr::StackAlloc { .. }
            | Instr::EnumPayload { .. }
            | Instr::EnumTag { .. }
            | Instr::Extract { .. }
            | Instr::RangeLo { .. }
            | Instr::RangeHi { .. }
            | Instr::RangeStep { .. }
            | Instr::GetField { .. }
            | Instr::GetFieldByName { .. }
            | Instr::GenRefEmpty { .. }
            | Instr::GenRefGet { .. }
            | Instr::GenRefInvalidate { .. }
            | Instr::ThreadJoin { .. }
            | Instr::PoolInit { .. }
            | Instr::PoolJoin { .. }
            | Instr::PoolShutdown { .. }
            | Instr::VecNew { .. }
            | Instr::VecSplat { .. }
            | Instr::VecExtract { .. }
            | Instr::VecInsert { .. }
            | Instr::VecArith { .. }
            | Instr::VecUnary { .. }
            | Instr::VecDot { .. }
            | Instr::ReleaseField { .. }
            | Instr::Retain { .. }
            | Instr::Release { .. }
            | Instr::ReleaseAs { .. }
            | Instr::RunDefers { .. }
            | Instr::Assert { .. }
            | Instr::StaticLoad { .. } | Instr::TlsLoad { .. }
            | Instr::AsmLabel { .. }
            | Instr::Panic { .. } => {}
        }
    }
}

pub fn compute_escape_states(module: &Module, func: &Function) -> Vec<Option<EscapeState>> {
    let mut ctx = EscapeCtx {
        module,
        memo: BTreeMap::new(),
        visiting: Vec::new(),
    };
    let roots = ctx.roots(func);
    let mut alias = collect_aliases(func);
    let mut states_vec: Vec<Option<EscapeState>> = vec![None; func.locals.len()];
    for block in &func.blocks {
        for ins in &block.instrs {
            if let Instr::ObjNew { dst, .. } = ins {
                let state = if roots.contains(find_root(&mut alias, *dst)) {
                    EscapeState::Escapes
                } else {
                    EscapeState::NoEscape
                };
                vec_insert(&mut states_vec, *dst, state);
            }
            if let Instr::ObjNewArena { dst, .. } = ins {
                vec_insert(&mut states_vec, *dst, EscapeState::Escapes);
            }
        }
    }
    states_vec
}

// A Retain/Release may use the plain (non-atomic) count only when its
// operand is an Obj-typed alias of a single-definition NoEscape ObjNew
// root: every escape sink (store, call arg, return, throw, static, spawn,
// closure capture, GenRef, AddrOf, PtrStore) already marks such a root
// Escapes, so no other thread can touch the count. The rule is a pure
// function of the operand, so a retain/release pair on one value always
// gets the same flag. ReleaseField never qualifies: it releases a loaded
// field value, not the ObjNew root named by its operand.
pub fn mark_local_arc(module: &mut Module) -> usize {
    let mut all_states: Vec<Vec<Option<EscapeState>>> = Vec::with_capacity(module.functions.len());
    for fi in 0..module.functions.len() {
        all_states.push(compute_escape_states(module, &module.functions[fi]));
    }
    let mut known: BTreeSet<&str> = module.class_index.keys().map(|k| k.as_ref()).collect();
    known.extend(module.classes.iter().map(|c| c.name.as_ref()));
    let mut flagged = 0usize;
    for (fi, func) in module.functions.iter_mut().enumerate() {
        let states = &all_states[fi];
        let def_counts = real_def_counts(func);
        let mut alias = collect_aliases(func);
        fn walk(
            instrs: &mut [Instr],
            locals: &[LirType],
            states: &[Option<EscapeState>],
            def_counts: &[Option<usize>],
            alias: &mut Vec<Option<Local>>,
            known: &BTreeSet<&str>,
            flagged: &mut usize,
        ) {
            for ins in instrs.iter_mut() {
                match ins {
                    Instr::Defer { body, .. } => {
                        walk(std::sync::Arc::make_mut(body), locals, states, def_counts, alias, known, flagged)
                    }
                    Instr::Retain { obj, local, .. }
                    | Instr::Release { obj, local, .. }
                    | Instr::ReleaseAs { obj, local, .. } => {
                        let root = find_root(alias, *obj);
                        let obj_typed = matches!(
                            locals.get(*obj as usize),
                            Some(LirType::Obj(name)) if known.contains(&**name)
                        );
                        if obj_typed
                            && states.get(root as usize) == Some(&Some(EscapeState::NoEscape))
                            && vec_get(def_counts, root).copied().unwrap_or(0) == 1
                        {
                            *local = true;
                            *flagged += 1;
                        }
                    }
                    _ => {}
                }
            }
        }
        for block in &mut func.blocks {
            walk(
                &mut block.instrs,
                &func.locals,
                states,
                &def_counts,
                &mut alias,
                &known,
                &mut flagged,
            );
        }
    }
    flagged
}

fn all_locals(func: &Function) -> LocalSet {
    let mut out: LocalSet = LocalSet::with_capacity(func.locals.len());
    let mut tmp: Vec<Local> = Vec::new();
    for block in &func.blocks {
        for ins in &block.instrs {
            if let Some(dst) = instr_dst(ins) {
                out.insert(dst);
            }
            tmp.clear();
            instr_reads(ins, &mut tmp);
            out.extend(tmp.iter().copied());
            if let Instr::Call(call) = ins { let dsts = &call.dsts; let err = &call.err; 
                for d in dsts {
                    out.insert(*d);
                }
                if let Some(e) = err {
                    out.insert(*e);
                }
            }
            if let Instr::Defer { body, .. } = ins {
                for nested in body.iter() {
                    if let Some(dst) = instr_dst(nested) {
                        out.insert(dst);
                    }
                    tmp.clear();
                    instr_reads(nested, &mut tmp);
                    out.extend(tmp.iter().copied());
                }
            }
        }
        tmp.clear();
        term_reads(&block.term, &mut tmp);
        out.extend(tmp.iter().copied());
        if let Terminator::BrErr { catch_bind, .. } = &block.term {
            out.insert(*catch_bind);
        }
    }
    out
}

fn is_transparent_def(ins: &Instr) -> bool {
    matches!(ins, Instr::Copy { .. } | Instr::Cast { .. })
}

fn real_def_counts(func: &Function) -> Vec<Option<usize>> {
    let mut counts: Vec<Option<usize>> = vec![None; func.locals.len()];
    let bump = |counts: &mut Vec<Option<usize>>, local: Local| {
        *vec_entry(counts, local) += 1;
    };
    for block in &func.blocks {
        for ins in &block.instrs {
            if let Some(dst) = instr_dst(ins) {
                if !is_transparent_def(ins) {
                    bump(&mut counts, dst);
                }
            }
            if let Instr::Call(call) = ins { let dsts = &call.dsts; let err = &call.err; 
                let mut seen: Vec<Local> = Vec::new();
                for d in dsts {
                    if !seen.contains(d) {
                        seen.push(*d);
                    }
                }
                if let Some(e) = err {
                    if !seen.contains(e) {
                        seen.push(*e);
                    }
                }
                for d in seen {
                    bump(&mut counts, d);
                }
            }
            if let Instr::Defer { body, .. } = ins {
                for nested in body.iter() {
                    if let Some(dst) = instr_dst(nested) {
                        if !is_transparent_def(nested) {
                            bump(&mut counts, dst);
                        }
                    }
                }
            }
        }
        if let Terminator::BrErr { catch_bind, .. } = &block.term {
            bump(&mut counts, *catch_bind);
        }
    }
    counts
}

pub(crate) fn is_trivial_dtor(functions: &[Function], id: usize) -> bool {
    let func = match functions.get(id) {
        Some(f) => f,
        None => return false,
    };
    func.blocks.iter().all(|b| {
        b.instrs
            .iter()
            .all(|i| matches!(i, Instr::GenRefInvalidate { .. }))
            && matches!(b.term, Terminator::Ret(_) | Terminator::Br(_))
    })
}

pub struct EscapePlan {
    promotable: LocalSet,
    blocked_classes: BTreeSet<usize>,
    group: LocalSet,
}

pub fn blocked_classes(module: &Module) -> BTreeSet<usize> {
    let mut blocked: BTreeSet<usize> = BTreeSet::new();
    for (ci, class) in module.classes.iter().enumerate() {
        if class.deinit.is_some()
            || class
                .dtor
                .is_some_and(|id| !is_trivial_dtor(&module.functions, id))
        {
            blocked.insert(ci);
        }
    }
    blocked
}

pub fn analyze_stack_allocations(module: &Module, func: &Function) -> Option<EscapePlan> {
    let blocked = blocked_classes(module);
    analyze_stack_allocations_with_blocked(module, func, &blocked)
}

pub fn analyze_stack_allocations_with_blocked(
    module: &Module,
    func: &Function,
    blocked_classes: &BTreeSet<usize>,
) -> Option<EscapePlan> {
    let states = compute_escape_states(module, func);
    if states.iter().all(|s| s.is_none()) {
        return None;
    }
    let mut alias = collect_aliases(func);
    let universe = all_locals(func);
    let def_counts = real_def_counts(func);
    let mut promotable: LocalSet = LocalSet::with_capacity(func.locals.len());
    for (local, state) in states.iter().enumerate() {
        if *state != Some(EscapeState::NoEscape) {
            continue;
        }
        if vec_get(&def_counts, local as Local).copied().unwrap_or(0) != 1 {
            continue;
        }
        promotable.insert(local as Local);
    }
    if promotable.is_empty() {
        return None;
    }
    let mut promoted: LocalSet = LocalSet::with_capacity(func.locals.len());
    for block in &func.blocks {
        for ins in &block.instrs {
            if let Instr::ObjNew { dst, class, .. } = ins {
                if !promotable.contains(*dst) || blocked_classes.contains(class) {
                    continue;
                }
                promoted.insert(*dst);
            }
        }
    }
    if promoted.is_empty() {
        return None;
    }
    let promoted: LocalSet = promoted
        .iter()
        .filter(|root| {
            let rr = find_root(&mut alias, *root);
            universe.iter().all(|member| {
                member == *root
                    || find_root(&mut alias, member) != rr
                    || vec_get(&def_counts, member).copied().unwrap_or(0) == 0
            })
        })
        .collect();
    if promoted.is_empty() {
        return None;
    }
    let mut promoted_roots: LocalSet = LocalSet::with_capacity(func.locals.len());
    for l in promoted.iter() {
        promoted_roots.insert(find_root(&mut alias, l));
    }
    let mut group: LocalSet = LocalSet::with_capacity(func.locals.len());
    for l in universe.iter() {
        if promoted_roots.contains(find_root(&mut alias, l)) {
            group.insert(l);
        }
    }
    let safe_promotable: LocalSet = promotable
        .iter()
        .filter(|l| promoted.contains(*l))
        .collect();
    Some(EscapePlan {
        promotable: safe_promotable,
        blocked_classes: blocked_classes.clone(),
        group,
    })
}

pub fn apply_stack_allocations(func: &mut Function, plan: &EscapePlan) -> bool {
    for block in &mut func.blocks {
        for ins in &mut block.instrs {
            if let Instr::ObjNew {
                dst,
                class,
                instance_size,
                ..
            } = ins
            {
                if !plan.promotable.contains(*dst) || plan.blocked_classes.contains(class) {
                    continue;
                }
                let (dst, class, instance_size) = (*dst, *class, *instance_size);
                *ins = Instr::StackAlloc {
                    span: ins.span(),
                    dst,
                    class,
                    instance_size,
                };
            }
        }
    }
    for block in &mut func.blocks {
        block.instrs.retain(|ins| match ins {
            Instr::Retain { obj, .. }
            | Instr::Release { obj, .. }
            | Instr::ReleaseAs { obj, .. } => !plan.group.contains(*obj),
            _ => true,
        });
    }
    true
}

pub fn optimize_stack_allocations(module: &mut Module, fi: usize) -> bool {
    let plan = analyze_stack_allocations(module, &module.functions[fi]);
    match plan {
        Some(plan) => apply_stack_allocations(&mut module.functions[fi], &plan),
        None => false,
    }
}

pub fn optimize_stack_allocations_with_blocked(
    module: &mut Module,
    fi: usize,
    blocked_classes: &BTreeSet<usize>,
) -> bool {
    let plan =
        analyze_stack_allocations_with_blocked(module, &module.functions[fi], blocked_classes);
    match plan {
        Some(plan) => apply_stack_allocations(&mut module.functions[fi], &plan),
        None => false,
    }
}

pub fn fresh_array_roots(func: &Function) -> Vec<Option<Local>> {
    let mut alias = collect_aliases(func);
    let mut tainted: LocalSet = LocalSet::with_capacity(func.locals.len());
    let mut has_new: LocalSet = LocalSet::with_capacity(func.locals.len());
    let mut note = |local: Local, fresh: bool| {
        let root = find_root(&mut alias, local);
        if fresh {
            has_new.insert(root);
        } else {
            tainted.insert(root);
        }
    };
    for block in &func.blocks {
        for ins in &block.instrs {
            walk_def(ins, &mut note);
        }
        if let Terminator::BrErr { catch_bind, .. } = &block.term {
            note(*catch_bind, false);
        }
    }
    let mut out: Vec<Option<Local>> = vec![None; func.locals.len()];
    for local in all_locals(func).iter() {
        let root = find_root(&mut alias, local);
        if has_new.contains(root) && !tainted.contains(root) {
            vec_insert(&mut out, local, root);
        }
    }
    out
}

fn walk_def(ins: &Instr, note: &mut impl FnMut(Local, bool)) {
    crate::instr::walk_instrs(std::slice::from_ref(ins), &mut |nested| match nested {
        Instr::ArrayNew { dst, .. } => note(*dst, true),
        Instr::Copy { .. } | Instr::Cast { .. } => {}
        Instr::Call(call) => { let dsts = &call.dsts; let err = &call.err; 
            for d in dsts {
                note(*d, false);
            }
            if let Some(e) = err {
                note(*e, false);
            }
        }
        _ => {
            if let Some(d) = instr_dst(nested) {
                note(d, false);
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn obj_func() -> Function {
        Function {
            name: "f".into(),
            params: std::sync::Arc::from(Vec::new()),
            sig_params: std::sync::Arc::from(Vec::new()),
            ret: LirType::I64,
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
            locals: vec![LirType::Obj("C".into()); 4],
            blocks: vec![Block {
                instrs: vec![
                    Instr::ObjNew {
                        span: UNKNOWN_SPAN,
                        dst: 0,
                        class: 0,
                        instance_size: 24,
                    },
                    Instr::Copy {
                        span: UNKNOWN_SPAN,
                        dst: 1,
                        src: 0,
                    },
                    Instr::GetField {
                        span: UNKNOWN_SPAN,
                        dst: 2,
                        obj: 1,
                        field: 0,
                    },
                    Instr::Retain {
                        span: UNKNOWN_SPAN,
                        obj: 0, local: false,
                    },
                    Instr::Release {
                        span: UNKNOWN_SPAN,
                        obj: 1, local: false,
                    },
                ],
                term: Terminator::Ret(vec![2]),
            }],
        }
    }

    fn test_module(func: Function) -> Module {
        let mut module = Module {
            functions: vec![func],
            ..Default::default()
        };
        module.classes.push(ClassDesc {
            name: "C".into(),
            type_params: Vec::new(),
            is_struct: false,
            fields: Vec::new(),
            field_index: BTreeMap::new(),
            methods: BTreeMap::new(),
            deinit: None,
            dtor: None,
            ifaces: Vec::new(),
            parent: None,
        });
        module
    }

    #[test]
    fn noescape_through_alias() {
        let module = test_module(obj_func());
        let states = compute_escape_states(&module, &module.functions[0]);
        assert_eq!(states.get(0), Some(&Some(EscapeState::NoEscape)));
    }

    #[test]
    fn escapes_on_return() {
        let mut module = test_module(obj_func());
        module.functions[0].blocks[0].term = Terminator::Ret(vec![0]);
        let states = compute_escape_states(&module, &module.functions[0]);
        assert_eq!(states.get(0), Some(&Some(EscapeState::Escapes)));
    }

    #[test]
    fn escapes_on_call_arg() {
        let mut module = test_module(obj_func());
        module.functions[0].blocks[0].instrs.push(Instr::Call(Box::new(CallData {
            span: UNKNOWN_SPAN,
            dsts: vec![],
            err: None,
            target: CallTarget::Builtin("__rnx_io_pretty".into()),
            args: vec![1],
        })));
        let states = compute_escape_states(&module, &module.functions[0]);
        assert_eq!(states.get(0), Some(&Some(EscapeState::Escapes)));
    }

    fn arc_flags(func: &Function) -> Vec<bool> {
        fn walk(instrs: &[Instr], out: &mut Vec<bool>) {
            for ins in instrs {
                match ins {
                    Instr::Retain { local, .. }
                    | Instr::Release { local, .. }
                    | Instr::ReleaseAs { local, .. } => out.push(*local),
                    Instr::Defer { body, .. } => walk(body, out),
                    _ => {}
                }
            }
        }
        let mut out = Vec::new();
        for block in &func.blocks {
            walk(&block.instrs, &mut out);
        }
        out
    }

    #[test]
    fn local_objnew_arc_ops_are_flagged() {
        let mut module = test_module(obj_func());
        assert!(mark_local_arc(&mut module) >= 2);
        assert_eq!(arc_flags(&module.functions[0]), vec![true, true]);
    }

    #[test]
    fn stored_objnew_arc_ops_stay_atomic() {
        let mut module = test_module(obj_func());
        module.functions[0].blocks[0].instrs.push(Instr::SetField {
            span: UNKNOWN_SPAN,
            obj: 1,
            field: 0,
            value: 0,
        });
        mark_local_arc(&mut module);
        assert_eq!(arc_flags(&module.functions[0]), vec![false, false]);
    }

    #[test]
    fn pool_submitted_objnew_arc_ops_stay_atomic() {
        let mut module = test_module(obj_func());
        module.functions[0].blocks[0].instrs.push(Instr::PoolSubmit {
            span: UNKNOWN_SPAN,
            dst: 2,
            pool: 3,
            func: 0,
            arg: Some(0),
            closure: None,
            ret_tag: 0,
        });
        mark_local_arc(&mut module);
        assert_eq!(arc_flags(&module.functions[0]), vec![false, false]);
    }

    #[test]
    fn returned_objnew_arc_ops_stay_atomic() {
        let src = "class C { let v: Int; init(v: Int) { this.v = v; } }\n\
fn make(): C { let c = new C(7); let d = c; return d; }\n";
        let (mut module, fi) = lowered_func(src, "make");
        mark_local_arc(&mut module);
        assert!(
            arc_flags(&module.functions[fi]).iter().all(|f| !f),
            "{:?}",
            arc_flags(&module.functions[fi])
        );
    }

    #[test]
    fn defer_nested_arc_ops_are_flagged() {
        let mut module = test_module(obj_func());
        let retain = module.functions[0].blocks[0].instrs.remove(3);
        module.functions[0].blocks[0].instrs.insert(
            3,
            Instr::Defer {
                span: UNKNOWN_SPAN,
                body: std::sync::Arc::from(vec![retain]),
            },
        );
        assert!(mark_local_arc(&mut module) >= 2);
        assert_eq!(arc_flags(&module.functions[0]), vec![true, true]);
    }

    #[test]
    fn promotes_and_strips_group_retains() {
        let mut module = test_module(obj_func());
        assert!(optimize_stack_allocations(&mut module, 0));
        assert!(matches!(
            module.functions[0].blocks[0].instrs[0],
            Instr::StackAlloc { dst: 0, .. }
        ));
        assert!(
            !module.functions[0].blocks[0]
                .instrs
                .iter()
                .any(|i| matches!(
                    i,
                    Instr::Retain { .. } | Instr::Release { .. } | Instr::ReleaseAs { .. }
                ))
        );
    }

    #[test]
    fn alias_with_other_definition_blocks_stack_promotion() {
        let mut func = obj_func();
        func.locals = vec![
            LirType::Obj("C".into()),
            LirType::Obj("C".into()),
            LirType::I64,
        ];
        func.blocks[0].instrs = vec![
            Instr::ObjNew {
                span: UNKNOWN_SPAN,
                dst: 0,
                class: 0,
                instance_size: 24,
            },
            Instr::Copy {
                span: UNKNOWN_SPAN,
                dst: 1,
                src: 0,
            },
            Instr::GetFieldByName {
                span: UNKNOWN_SPAN,
                dst: 1,
                obj: 0,
                field: "v".into(),
            },
            Instr::GetField {
                span: UNKNOWN_SPAN,
                dst: 2,
                obj: 1,
                field: 0,
            },
        ];
        func.blocks[0].term = Terminator::Ret(vec![2]);
        let mut module = test_module(func);
        assert!(analyze_stack_allocations(&module, &module.functions[0]).is_none());
        assert!(!optimize_stack_allocations(&mut module, 0));
        assert!(matches!(
            module.functions[0].blocks[0].instrs[0],
            Instr::ObjNew { .. }
        ));
    }

    #[test]
    fn skips_dtor_classes() {
        let mut module = test_module(obj_func());
        module.classes[0].dtor = Some(7);
        assert!(!optimize_stack_allocations(&mut module, 0));
        assert!(matches!(
            module.functions[0].blocks[0].instrs[0],
            Instr::ObjNew { .. }
        ));
    }

    fn lowered_func(src: &str, entry: &str) -> (Module, usize) {
        let mut m = frontend::parser::Parser::parse_module(src).expect("parse");
        assert!(frontend::desugar::desugar(&mut m).is_empty());
        let module = crate::lower::lower(&m).expect("lower");
        let fi = module
            .functions
            .iter()
            .position(|f| &*f.name == entry)
            .expect("entry");
        (module, fi)
    }

    fn roots_of(src: &str, entry: &str) -> (Vec<LirType>, Vec<Option<Local>>) {
        let (module, fi) = lowered_func(src, entry);
        let func = &module.functions[fi];
        (func.locals.clone(), fresh_array_roots(func))
    }

    const FRESH_SRC: &str = "fn F(a: Array<Int>): Int {\n    let b = [1, 2];\n    let c = [3];\n    let d = b;\n    return a[0] + b[0] + c[0] + d[1];\n}\n";

    #[test]
    fn fresh_arrays_get_distinct_roots() {
        let (locals, roots) = roots_of(FRESH_SRC, "F");
        let mut distinct: Vec<Local> = roots.iter().flatten().copied().collect();
        distinct.sort();
        distinct.dedup();
        assert_eq!(distinct.len(), 2);
        for (local, root) in roots.iter().enumerate() {
            if root.is_none() {
                continue;
            }
            assert!(
                local >= 1,
                "param local {local} must never be fresh"
            );
            assert!(matches!(locals[local], LirType::Array(_)));
        }
    }

    #[test]
    fn copy_shares_fresh_root() {
        let (_, roots) = roots_of(FRESH_SRC, "F");
        let mut by_root: Vec<usize> = Vec::new();
        for root in roots.iter().flatten() {
            if (*root as usize) >= by_root.len() {
                by_root.resize(*root as usize + 1, 0);
            }
            by_root[*root as usize] += 1;
        }
        assert!(by_root.iter().any(|n| *n >= 2), "{by_root:?}");
    }

    #[test]
    fn call_result_array_is_not_fresh() {
        let src = "fn G(x: Array<Int>): Array<Int> {\n    return x;\n}\nfn F(): Int {\n    let b = [1, 2];\n    let c = G(b);\n    return c[0];\n}\n";
        let (module, fi) = lowered_func(src, "F");
        let roots = fresh_array_roots(&module.functions[fi]);
        let mut distinct: Vec<Local> = roots.iter().flatten().copied().collect();
        distinct.sort();
        distinct.dedup();
        assert_eq!(distinct.len(), 1, "{roots:?}");
    }

    #[test]
    fn any_param_narrowing_escapes() {
        let src = "class C { let v: Int; init(v: Int) { this.v = v; } }\n\
fn take(a: Any): Int { let c = a as C; return c.v; }\n\
fn F(): Int { let x = new C(7); return take(x); }\n";
        let mut module = lowered_func(src, "F").0;
        let fi = module
            .functions
            .iter()
            .position(|f| &*f.name == "F")
            .expect("F");
        assert!(!optimize_stack_allocations(&mut module, fi));
        // The cast inside `take` hands ownership to a local it releases, so
        // the argument cannot live on F's stack.
        assert!(
            !module.functions[fi]
                .blocks
                .iter()
                .flat_map(|b| b.instrs.iter())
                .any(|i| matches!(i, Instr::StackAlloc { .. }))
        );
    }

    #[test]
    fn nested_array_get_is_not_fresh() {
        let src = "fn F(m: Array<Array<Int>>): Int {\n    let row = m[0];\n    return row[0];\n}\n";
        let (_, roots) = roots_of(src, "F");
        assert!(roots.iter().all(|r| r.is_none()), "{roots:?}");
    }

    #[test]
    fn params_only_gives_no_roots() {
        let src = "fn F(a: Array<Int>, b: Array<Int>): Int {\n    return a[0] + b[0];\n}\n";
        let (_, roots) = roots_of(src, "F");
        assert!(roots.iter().all(|r| r.is_none()), "{roots:?}");
    }
}
