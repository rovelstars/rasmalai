use crate::instr::*;
use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::sync::Mutex;
#[cfg(target_arch = "wasm32")]
use std::time::Duration;
#[cfg(not(target_arch = "wasm32"))]
use std::time::{Duration, Instant};

#[cfg(not(target_arch = "wasm32"))]
fn stamp() -> Instant {
    Instant::now()
}
#[cfg(target_arch = "wasm32")]
fn stamp() -> Stamp {
    Stamp
}
#[cfg(target_arch = "wasm32")]
struct Stamp;
#[cfg(target_arch = "wasm32")]
impl Stamp {
    fn elapsed(&self) -> Duration {
        Duration::default()
    }
}

const MAX_PASSES: usize = 10;

#[derive(Default)]
pub struct OptTimings {
    pub inline: Duration,
    pub escape: Duration,
    pub sroa: Duration,
    pub licm: Duration,
    pub bce: Duration,
    pub loopdep: Duration,
    pub accum: Duration,
    pub arc: Duration,
    pub tco: Duration,
    pub fixpoint: Duration,
    pub sweep: Duration,
    pub deadfn: Duration,
    pub dom: Duration,
    pub perflint: Duration,
}

impl OptTimings {
    pub fn total(&self) -> Duration {
        self.inline
            + self.escape
            + self.sroa
            + self.licm
            + self.bce
            + self.loopdep
            + self.accum
            + self.arc
            + self.tco
            + self.fixpoint
            + self.sweep
            + self.deadfn
            + self.dom
            + self.perflint
    }

    pub fn sub_rows(&self) -> [(&'static str, Duration); 14] {
        [
            ("opt_inline", self.inline),
            ("opt_escape", self.escape),
            ("opt_sroa", self.sroa),
            ("opt_licm", self.licm),
            ("opt_bce", self.bce),
            ("opt_loopdep", self.loopdep),
            ("opt_accum", self.accum),
            ("opt_arc", self.arc),
            ("opt_tco", self.tco),
            ("opt_fixpoint", self.fixpoint),
            ("opt_sweep", self.sweep),
            ("opt_deadfn", self.deadfn),
            ("opt_dom", self.dom),
            ("opt_perflint", self.perflint),
        ]
    }
}

pub fn optimize_lir(module: &mut Module, opt_level: u8, entry: &str) {
    let _ = optimize_lir_timed(module, opt_level, entry);
}

pub fn optimize_lir_multi(module: &mut Module, opt_level: u8, entries: &[&str]) {
    let _ = optimize_lir_multi_timed(module, opt_level, entries);
}

pub fn optimize_lir_lib(module: &mut Module, opt_level: u8) {
    let _ = optimize_lir_lib_timed(module, opt_level);
}

pub fn optimize_lir_timed(module: &mut Module, opt_level: u8, entry: &str) -> OptTimings {
    optimize_lir_impl(module, opt_level, &[entry], false, true)
}

pub fn optimize_lir_timed_with_perf_scan(
    module: &mut Module,
    opt_level: u8,
    entry: &str,
    perf_scan: bool,
) -> OptTimings {
    optimize_lir_impl(module, opt_level, &[entry], false, perf_scan)
}

pub fn optimize_lir_multi_timed(module: &mut Module, opt_level: u8, entries: &[&str]) -> OptTimings {
    optimize_lir_impl(module, opt_level, entries, false, true)
}

pub fn optimize_lir_lib_timed(module: &mut Module, opt_level: u8) -> OptTimings {
    optimize_lir_impl(module, opt_level, &[""], true, false)
}

fn optimize_lir_impl(
    module: &mut Module,
    opt_level: u8,
    entries: &[&str],
    is_library: bool,
    perf_scan: bool,
) -> OptTimings {
    let mut t = OptTimings::default();
    let mut step = stamp();
    crate::reach::shake_module_multi(module, entries, is_library);
    t.deadfn += step.elapsed();
    if opt_level == 0 {
        return t;
    }
    step = stamp();
    inline_call_sites(module);
    t.inline = step.elapsed();
    step = stamp();
    let escape_blocked = crate::escape::blocked_classes(module);
    for fi in 0..module.functions.len() {
        crate::escape::optimize_stack_allocations_with_blocked(module, fi, &escape_blocked);
    }
    t.escape = step.elapsed();
    step = stamp();
    for fi in 0..module.functions.len() {
        crate::sroa::scalar_replace_aggregates(module, fi);
    }
    t.sroa = step.elapsed();
    let facts_cache: Vec<Mutex<Option<crate::licm::CfgFacts>>> = (0..module.functions.len())
        .map(|_| Mutex::new(None))
        .collect();
    for fi in 0..module.functions.len() {
        let inner = stamp();
        let (action, _, span, missed) = {
            let mut slot = facts_cache[fi].lock().unwrap_or_else(|e| e.into_inner());
            let facts = crate::licm::CfgFacts::ensure(&mut slot, &module.functions[fi]);
            crate::accum::accumulate_interchange_tracked_with_dom(
                &mut module.functions[fi],
                facts.dom(),
            )
        };
        t.accum += inner.elapsed();
        let kind = match (action, span) {
            (crate::accum::AccumAction::V1, Some(span)) => {
                Some((crate::perflint::ReceiptKind::AccumV1, span))
            }
            (crate::accum::AccumAction::Peel, Some(span)) => {
                Some((crate::perflint::ReceiptKind::AccumPeel, span))
            }
            _ => None,
        };
        if let Some((kind, span)) = kind {
            module
                .transform_receipts
                .push(crate::perflint::TransformReceipt {
                    func: module.functions[fi].name.clone(),
                    kind,
                    span,
                });
        }
        if let Some((reason, span, inner_trip, alloc)) = missed {
            module
                .missed_reductions
                .push(crate::perflint::MissedReduction {
                    func: module.functions[fi].name.clone(),
                    reason,
                    span,
                    inner_trip,
                    alloc,
                });
        }
    }
    step = stamp();
    for fi in 0..module.functions.len() {
        let mut slot = facts_cache[fi].lock().unwrap_or_else(|e| e.into_inner());
        crate::licm::loop_invariant_code_motion_with_facts(&mut module.functions[fi], &mut slot);
    }
    t.licm = step.elapsed();
    for fi in 0..module.functions.len() {
        let inner = stamp();
        let (_, spans) = {
            let mut slot = facts_cache[fi].lock().unwrap_or_else(|e| e.into_inner());
            crate::bce::version_counted_loops_tracked_with_facts(
                &mut module.functions[fi],
                &mut slot,
            )
        };
        t.bce += inner.elapsed();
        for span in spans {
            module
                .transform_receipts
                .push(crate::perflint::TransformReceipt {
                    func: module.functions[fi].name.clone(),
                    kind: crate::perflint::ReceiptKind::BceVersioned,
                    span,
                });
        }
        let inner = stamp();
        let mut slot = facts_cache[fi].lock().unwrap_or_else(|e| e.into_inner());
        let facts = crate::licm::CfgFacts::ensure(&mut slot, &module.functions[fi]);
        t.dom += inner.elapsed();
        let inner = stamp();
        crate::bce::eliminate_bounds_checks(&mut module.functions[fi], facts.dom(), facts.loops());
        t.bce += inner.elapsed();
        // bce only flips `unchecked` flags and appends guard instructions to
        // existing blocks, so the CFG `dom` describes is unchanged and arc
        // reuses it instead of rebuilding a second tree per function.
        let inner = stamp();
        crate::arc_opt::eliminate_redundant_arc(module, fi, facts.dom());
        t.arc += inner.elapsed();
    }
    step = stamp();
    for fi in 0..module.functions.len() {
        crate::tco::optimize_tail_calls(&mut module.functions[fi], fi);
    }
    t.tco = step.elapsed();
    step = stamp();
    for f in &mut module.functions {
        fixpoint_function(f);
    }
    t.fixpoint += step.elapsed();
    for fi in 0..module.functions.len() {
        let inner = stamp();
        let mut slot = facts_cache[fi].lock().unwrap_or_else(|e| e.into_inner());
        let facts = crate::licm::CfgFacts::ensure(&mut slot, &module.functions[fi]);
        t.dom += inner.elapsed();
        let inner = stamp();
        if fma_reassoc_loops(&mut module.functions[fi], facts.loops()) {
            dce(&mut module.functions[fi]);
        }
        t.fixpoint += inner.elapsed();
    }
    step = stamp();
    {
        let shared = crate::temp_sweep::SweepShared::from_parts(
            &module.classes,
            &module.class_index,
            &module.functions,
        );
        for fi in 0..module.functions.len() {
            let mut slot = facts_cache[fi].lock().unwrap_or_else(|e| e.into_inner());
            crate::temp_sweep::sweep_temps_inner_with_facts(
                &shared,
                &mut module.functions[fi],
                &mut slot,
            );
        }
    }
    t.sweep = step.elapsed();
    crate::escape::mark_local_arc(module);
    step = stamp();
    eliminate_dead_functions_multi(module, entries, is_library);
    t.deadfn += step.elapsed();
    step = stamp();
    retain_live_records(module);
    let lints = crate::perflint::lint_module_with_cache_gated(module, &facts_cache, perf_scan);
    module.perf_lints = lints;
    t.perflint = step.elapsed();
    t
}

fn fixpoint_function(f: &mut Function) {
    // A pass is skipped only when no pass that can change its inputs has
    // changed since it last ran. DCE removes only unread definitions, so it
    // cannot change const propagation in fold_consts/simplify_branches, and
    // only CFG-changing passes can affect prune_unreachable. Self bits are
    // set because several passes are not idempotent in a single run (DCE
    // chains, fold Arith->Copy->Const steps, branch simplification against
    // stale const ends). Sweeps keep the original order and the MAX_PASSES
    // cap, so a change in the last sweep still stops here exactly as before.
    const PASSES: [fn(&mut Function) -> bool; 6] = [
        fold_consts,
        fma_synthesis,
        simplify_branches,
        prune_unreachable,
        compact_trampolines,
        dce,
    ];
    // Bit i of DEPENDENTS[p] is set when a change by pass p can affect pass i.
    // Order: fold, fma, simplify, prune, compact, dce.
    const DEPENDENTS: [u8; 6] = [0b100111, 0b100010, 0b111111, 0b111111, 0b011101, 0b110010];
    let mut dirty: u8 = 0b111111;
    for _ in 0..MAX_PASSES {
        if dirty == 0 {
            break;
        }
        for (i, pass) in PASSES.iter().enumerate() {
            let bit = 1u8 << i;
            if dirty & bit == 0 {
                continue;
            }
            dirty &= !bit;
            if pass(f) {
                dirty |= DEPENDENTS[i];
            }
        }
    }
}

fn retain_live_records(module: &mut Module) {
    let live: BTreeSet<&str> = module.functions.iter().map(|f| &*f.name).collect();
    module
        .transform_receipts
        .retain(|r| live.contains(&*r.func));
    module
        .missed_reductions
        .retain(|r| live.contains(&*r.func));
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ConstVal {
    Int(i64),
    Bool(bool),
}

fn const_get(known: &[Option<ConstVal>], local: Local) -> Option<ConstVal> {
    known.get(local as usize).copied().flatten()
}

fn const_set(known: &mut Vec<Option<ConstVal>>, local: Local, value: ConstVal) {
    let idx = local as usize;
    if known.len() <= idx {
        known.resize(idx + 1, None);
    }
    known[idx] = Some(value);
}

fn const_remove(known: &mut Vec<Option<ConstVal>>, local: Local) {
    if let Some(slot) = known.get_mut(local as usize) {
        *slot = None;
    }
}

fn track_const(ins: &Instr, known: &mut Vec<Option<ConstVal>>) {
    match ins {
        Instr::Const { dst, lit, .. } => match lit {
            Lit::Int(n) => {
                const_set(known, *dst, ConstVal::Int(*n));
            }
            Lit::Bool(b) => {
                const_set(known, *dst, ConstVal::Bool(*b));
            }
            _ => {
                const_remove(known, *dst);
            }
        },
        Instr::Copy { dst, src, .. } => match const_get(known, *src) {
            Some(v) => {
                const_set(known, *dst, v);
            }
            None => {
                const_remove(known, *dst);
            }
        },
        Instr::Cast { dst, .. } => {
            const_remove(known, *dst);
        }
        Instr::Defer { .. } | Instr::RunDefers { .. } => known.fill(None),
        _ => {
            if let Some(dst) = instr_dst(ins) {
                const_remove(known, dst);
            }
        }
    }
}

pub fn instr_dst(ins: &Instr) -> Option<Local> {
    match ins {
        Instr::Const { dst, .. }
        | Instr::Copy { dst, .. }
        | Instr::Cast { dst, .. }
        | Instr::Convert { dst, .. }
        | Instr::Arith { dst, .. }
        | Instr::Fma { dst, .. }
        | Instr::Cmp { dst, .. }
        | Instr::Not { dst, .. }
        | Instr::Neg { dst, .. }
        | Instr::Concat { dst, .. }
        | Instr::ToStr { dst, .. }
        | Instr::Range { dst, .. }
        | Instr::Stride { dst, .. }
        | Instr::ArrayNew { dst, .. }
        | Instr::ArrayPop { dst, .. }
        | Instr::ArrayLen { dst, .. }
        | Instr::ArrayGet { dst, .. }
        | Instr::EnumNew { dst, .. }
        | Instr::EnumPayload { dst, .. }
        | Instr::EnumTag { dst, .. }
        | Instr::Extract { dst, .. }
        | Instr::AddrOf { dst, .. }
        | Instr::PtrLoad { dst, .. }
        | Instr::RangeLo { dst, .. }
        | Instr::RangeHi { dst, .. }
        | Instr::RangeStep { dst, .. }
        | Instr::GetField { dst, .. }
        | Instr::GetFieldByName { dst, .. }
        | Instr::ObjNew { dst, .. }
        | Instr::ObjNewArena { dst, .. }
        | Instr::StackAlloc { dst, .. }
        | Instr::ClosureNew { dst, .. }
        | Instr::GenRefOf { dst, .. }
        | Instr::GenRefEmpty { dst, .. }
        | Instr::GenRefGet { dst, .. }
        | Instr::ThreadSpawn { dst, .. }
        | Instr::ThreadJoin { dst, .. }
        | Instr::PoolInit { dst, .. }
        | Instr::VecNew { dst, .. }
        | Instr::VecSplat { dst, .. }
        | Instr::VecExtract { dst, .. }
        | Instr::VecInsert { dst, .. }
        | Instr::VecArith { dst, .. }
        | Instr::VecUnary { dst, .. }
        | Instr::VecDot { dst, .. }
        | Instr::StaticLoad { dst, .. } | Instr::TlsLoad { dst, .. } => Some(*dst),
        Instr::Call(call) => { let dsts = &call.dsts; 
            if dsts.len() == 1 {
                Some(dsts[0])
            } else {
                None
            }
        }
        _ => None,
    }
}

pub fn instr_dsts(ins: &Instr, out: &mut Vec<Local>) {
    match ins {
        Instr::Call(call) => out.extend(call.dsts.iter().copied()),
        _ => {
            if let Some(d) = instr_dst(ins) {
                out.push(d);
            }
        }
    }
}

fn fold_instr(ins: &mut Instr, known: &mut Vec<Option<ConstVal>>) -> bool {
    let mut changed = false;
    match ins {
        Instr::Copy { dst, src, .. } => {
            let (dst, src) = (*dst, *src);
            let lit = match const_get(known, src) {
                Some(ConstVal::Int(n)) => Some(Lit::Int(n)),
                Some(ConstVal::Bool(b)) => Some(Lit::Bool(b)),
                None => None,
            };
            if let Some(lit) = lit {
                *ins = Instr::Const {
                    span: ins.span(),
                    dst,
                    lit,
                };
                changed = true;
            }
        }
        Instr::Arith {
            op,
            kind,
            dst,
            lhs,
            rhs,
            ..
        } if *kind == NumKind::Int => {
            let (op, dst, lhs, rhs) = (*op, *dst, *lhs, *rhs);
            let folded = match (const_get(known, lhs), const_get(known, rhs)) {
                (Some(ConstVal::Int(a)), Some(ConstVal::Int(b))) => arith_const(op, a, b),
                _ => None,
            };
            if let Some(n) = folded {
                *ins = Instr::Const {
                    span: ins.span(),
                    dst,
                    lit: Lit::Int(n),
                };
                changed = true;
            } else if lhs == rhs && op == ArithOp::Sub {
                *ins = Instr::Const {
                    span: ins.span(),
                    dst,
                    lit: Lit::Int(0),
                };
                changed = true;
            } else if op == ArithOp::Mod && is_int_one(rhs, known) {
                *ins = Instr::Const {
                    span: ins.span(),
                    dst,
                    lit: Lit::Int(0),
                };
                changed = true;
            } else if op == ArithOp::Mul && (is_int_zero(lhs, known) || is_int_zero(rhs, known)) {
                *ins = Instr::Const {
                    span: ins.span(),
                    dst,
                    lit: Lit::Int(0),
                };
                changed = true;
            } else if let Some(src) = identity_copy(op, lhs, rhs, known) {
                *ins = Instr::Copy {
                    span: ins.span(),
                    dst,
                    src,
                };
                changed = true;
            }
        }
        Instr::Cmp {
            op,
            kind,
            dst,
            lhs,
            rhs,
            ..
        } if *kind == NumKind::Int => {
            let (op, dst, lhs, rhs) = (*op, *dst, *lhs, *rhs);
            if let (Some(ConstVal::Int(a)), Some(ConstVal::Int(b))) =
                (const_get(known, lhs), const_get(known, rhs))
            {
                let v = match op {
                    CmpOp::Eq => a == b,
                    CmpOp::NotEq => a != b,
                    CmpOp::Lt => a < b,
                    CmpOp::LtEq => a <= b,
                    CmpOp::Gt => a > b,
                    CmpOp::GtEq => a >= b,
                };
                *ins = Instr::Const {
                    span: ins.span(),
                    dst,
                    lit: Lit::Bool(v),
                };
                changed = true;
            }
        }
        Instr::Not { dst, src, .. } => {
            let (dst, src) = (*dst, *src);
            if let Some(ConstVal::Bool(b)) = const_get(known, src) {
                *ins = Instr::Const {
                    span: ins.span(),
                    dst,
                    lit: Lit::Bool(!b),
                };
                changed = true;
            }
        }
        _ => {}
    }
    track_const(ins, known);
    changed
}

fn const_walk(f: &mut Function, fold: bool) -> (Vec<Vec<Option<ConstVal>>>, bool) {
    let mut preds: Vec<Vec<BlockId>> = vec![Vec::new(); f.blocks.len()];
    for (i, block) in f.blocks.iter().enumerate() {
        for t in term_targets(&block.term) {
            if t < preds.len() {
                preds[t].push(i);
            }
        }
    }
    let nlocals = f.locals.len();
    let mut exits: Vec<Vec<Option<ConstVal>>> = vec![vec![None; nlocals]; f.blocks.len()];
    let mut queue: VecDeque<BlockId> = (0..f.blocks.len()).collect();
    let mut queued: Vec<bool> = vec![true; f.blocks.len()];
    let mut changed = false;
    while let Some(i) = queue.pop_front() {
        queued[i] = false;
        let mut known = if preds[i].len() == 1 && preds[i][0] != i && preds[i][0] < i {
            exits[preds[i][0]].clone()
        } else {
            vec![None; nlocals]
        };
        for ins in &mut f.blocks[i].instrs {
            if fold {
                changed |= fold_instr(ins, &mut known);
            } else {
                track_const(ins, &mut known);
            }
        }
        if known != exits[i] {
            exits[i] = known;
            for s in term_targets(&f.blocks[i].term) {
                if s < queued.len() && !queued[s] {
                    queued[s] = true;
                    queue.push_back(s);
                }
            }
        }
    }
    (exits, changed)
}

fn fold_consts(f: &mut Function) -> bool {
    const_walk(f, true).1
}

fn is_int_zero(local: Local, known: &[Option<ConstVal>]) -> bool {
    matches!(const_get(known, local), Some(ConstVal::Int(0)))
}

fn is_int_one(local: Local, known: &[Option<ConstVal>]) -> bool {
    matches!(const_get(known, local), Some(ConstVal::Int(1)))
}

fn arith_const(op: ArithOp, a: i64, b: i64) -> Option<i64> {
    match op {
        ArithOp::Add => a.checked_add(b),
        ArithOp::Sub => a.checked_sub(b),
        ArithOp::Mul => a.checked_mul(b),
        ArithOp::Div => a.checked_div(b),
        ArithOp::Mod => a.checked_rem(b),
        ArithOp::BitAnd => Some(a & b),
        ArithOp::BitOr => Some(a | b),
        ArithOp::BitXor => Some(a ^ b),
        ArithOp::Shl => Some(a.wrapping_shl((b as u64 & 63) as u32)),
        ArithOp::Shr => Some(a.wrapping_shr((b as u64 & 63) as u32)),
        ArithOp::Zshr => Some(((a as u64).wrapping_shr((b as u64 & 63) as u32)) as i64),
    }
}

fn identity_copy(op: ArithOp, lhs: Local, rhs: Local, known: &[Option<ConstVal>]) -> Option<Local> {
    match op {
        ArithOp::Add if is_int_zero(rhs, known) => Some(lhs),
        ArithOp::Add if is_int_zero(lhs, known) => Some(rhs),
        ArithOp::Sub if is_int_zero(rhs, known) => Some(lhs),
        ArithOp::Mul if is_int_one(rhs, known) => Some(lhs),
        ArithOp::Mul if is_int_one(lhs, known) => Some(rhs),
        ArithOp::Div if is_int_one(rhs, known) => Some(lhs),
        ArithOp::BitAnd if matches!(const_get(known, rhs), Some(ConstVal::Int(-1))) => Some(lhs),
        ArithOp::BitAnd if matches!(const_get(known, lhs), Some(ConstVal::Int(-1))) => Some(rhs),
        ArithOp::BitOr if is_int_zero(rhs, known) => Some(lhs),
        ArithOp::BitOr if is_int_zero(lhs, known) => Some(rhs),
        ArithOp::BitXor if is_int_zero(rhs, known) => Some(lhs),
        ArithOp::BitXor if is_int_zero(lhs, known) => Some(rhs),
        _ => None,
    }
}

fn simplify_branches(f: &mut Function) -> bool {
    let (ends, _) = const_walk(f, false);
    let mut changed = false;
    for i in 0..f.blocks.len() {
        let branch = match &f.blocks[i].term {
            Terminator::BrIf {
                cond,
                then_bb,
                else_bb,
                ..
            } => Some((*cond, *then_bb, *else_bb)),
            _ => None,
        };
        if let Some((cond, then_bb, else_bb)) = branch {
            match const_get(&ends[i], cond) {
                Some(ConstVal::Bool(true)) => {
                    f.blocks[i].term = Terminator::Br(then_bb);
                    changed = true;
                }
                Some(ConstVal::Bool(false)) => {
                    f.blocks[i].term = Terminator::Br(else_bb);
                    changed = true;
                }
                _ => {}
            }
        }
    }
    changed
}

fn term_targets(term: &Terminator) -> Vec<BlockId> {
    match term {
        Terminator::Ret(_) | Terminator::Unreachable { .. } => Vec::new(),
        Terminator::Br(t) => vec![*t],
        Terminator::BrIf {
            then_bb, else_bb, ..
        } => vec![*then_bb, *else_bb],
        Terminator::BrErr {
            catch_bb, next_bb, ..
        } => vec![*catch_bb, *next_bb],
        Terminator::Switch { cases, default, .. } => {
            let mut out: Vec<BlockId> = cases.iter().map(|(_, b)| *b).collect();
            out.push(*default);
            out
        }
        Terminator::Throw { catch, .. } => catch.map(|(b, _, _)| vec![b]).unwrap_or_default(),
        Terminator::Rethrow { catch_bb, .. } => vec![*catch_bb],
    }
}

fn remap_term(term: &mut Terminator, map: &[usize]) {
    let go = |b: &mut BlockId| *b = map[*b];
    match term {
        Terminator::Ret(_) | Terminator::Unreachable { .. } => {}
        Terminator::Br(t) => go(t),
        Terminator::BrIf {
            then_bb, else_bb, ..
        } => {
            go(then_bb);
            go(else_bb);
        }
        Terminator::BrErr {
            catch_bb, next_bb, ..
        } => {
            go(catch_bb);
            go(next_bb);
        }
        Terminator::Switch { cases, default, .. } => {
            for (_, b) in cases {
                go(b);
            }
            go(default);
        }
        Terminator::Throw { catch, .. } => {
            if let Some((b, _, _)) = catch {
                go(b);
            }
        }
        Terminator::Rethrow { catch_bb, .. } => go(catch_bb),
    }
}

fn prune_unreachable(f: &mut Function) -> bool {
    let mut seen = vec![false; f.blocks.len()];
    let mut stack = vec![0];
    seen[0] = true;
    while let Some(b) = stack.pop() {
        for t in term_targets(&f.blocks[b].term) {
            if t < seen.len() && !seen[t] {
                seen[t] = true;
                stack.push(t);
            }
        }
    }
    if seen.iter().all(|s| *s) {
        return false;
    }
    let mut map = vec![usize::MAX; f.blocks.len()];
    let mut kept: Vec<Block> = Vec::new();
    for (i, block) in f.blocks.drain(..).enumerate() {
        if seen[i] {
            map[i] = kept.len();
            kept.push(block);
        }
    }
    for block in &mut kept {
        remap_term(&mut block.term, &map);
    }
    f.blocks = kept;
    true
}

fn compact_trampolines(f: &mut Function) -> bool {
    let n = f.blocks.len();
    let mut direct: Vec<Option<BlockId>> = vec![None; n];
    for b in 0..n {
        if let Terminator::Br(t) = &f.blocks[b].term {
            if f.blocks[b].instrs.is_empty() && *t != b {
                direct[b] = Some(*t);
            }
        }
    }
    if direct.iter().all(|d| d.is_none()) {
        return false;
    }
    fn follow(redirect: &[Option<BlockId>], mut cur: BlockId) -> BlockId {
        let mut steps = 0usize;
        while cur < redirect.len() {
            match redirect[cur] {
                Some(next) if next != cur => {
                    cur = next;
                    steps += 1;
                    if steps > redirect.len() {
                        break;
                    }
                }
                _ => break,
            }
        }
        cur
    }
    let mut redirect: Vec<Option<BlockId>> = vec![None; n];
    for b in 0..n {
        let Some(t) = direct[b] else { continue };
        let resolved = follow(&redirect, t);
        if resolved != b {
            redirect[b] = Some(resolved);
        }
    }
    let map: Vec<BlockId> = (0..n).map(|i| follow(&redirect, i)).collect();
    let mut changed = false;
    for block in &mut f.blocks {
        let mut go = |slot: &mut BlockId| {
            if *slot < map.len() {
                let to = map[*slot];
                if to != *slot {
                    *slot = to;
                    changed = true;
                }
            }
        };
        match &mut block.term {
            Terminator::Ret(_) | Terminator::Unreachable { .. } => {}
            Terminator::Br(t) => go(t),
            Terminator::BrIf {
                then_bb, else_bb, ..
            } => {
                go(then_bb);
                go(else_bb);
            }
            Terminator::BrErr {
                catch_bb, next_bb, ..
            } => {
                go(catch_bb);
                go(next_bb);
            }
            Terminator::Switch { cases, default, .. } => {
                for (_, b) in cases.iter_mut() {
                    go(b);
                }
                go(default);
            }
            Terminator::Throw { catch, .. } => {
                if let Some((b, _, _)) = catch {
                    go(b);
                }
            }
            Terminator::Rethrow { catch_bb, .. } => go(catch_bb),
        }
    }
    changed
}

pub(crate) fn rewrite_target(term: &mut Terminator, from: BlockId, to: BlockId) -> bool {
    let mut changed = false;
    let mut go = |b: &mut BlockId| {
        if *b == from {
            *b = to;
            changed = true;
        }
    };
    match term {
        Terminator::Ret(_) | Terminator::Unreachable { .. } => {}
        Terminator::Br(t) => go(t),
        Terminator::BrIf {
            then_bb, else_bb, ..
        } => {
            go(then_bb);
            go(else_bb);
        }
        Terminator::BrErr {
            catch_bb, next_bb, ..
        } => {
            go(catch_bb);
            go(next_bb);
        }
        Terminator::Switch { cases, default, .. } => {
            for (_, b) in cases {
                go(b);
            }
            go(default);
        }
        Terminator::Throw { catch, .. } => {
            if let Some((b, _, _)) = catch {
                go(b);
            }
        }
        Terminator::Rethrow { catch_bb, .. } => go(catch_bb),
    }
    changed
}

pub(crate) fn instr_reads(ins: &Instr, out: &mut Vec<Local>) {
    match ins {
        Instr::Const { .. } | Instr::GenRefEmpty { .. } => {}
        Instr::Copy { src, .. }
        | Instr::Cast { src, .. }
        | Instr::Not { src, .. }
        | Instr::ToStr { src, .. }
        | Instr::AddrOf { src, .. }
        | Instr::PtrLoad { ptr: src, .. }
        | Instr::RangeLo { range: src, .. }
        | Instr::RangeHi { range: src, .. }
        | Instr::RangeStep { range: src, .. }
        | Instr::GenRefOf { obj: src, .. }
        | Instr::GenRefInvalidate { obj: src, .. }
        | Instr::Retain { obj: src, .. }
        | Instr::Release { obj: src, .. }
        | Instr::ReleaseAs { obj: src, .. }
        | Instr::ThreadJoin { handle: src, .. } => out.push(*src),
        Instr::ObjNewArena { arena, .. } => out.push(*arena),
        Instr::PoolInit { id, workers, .. } => {
            out.push(*id);
            out.push(*workers);
        }
        Instr::PoolSubmit { pool, arg, .. } => {
            out.push(*pool);
            if let Some(a) = arg {
                out.push(*a);
            }
        }
        Instr::PoolParallelFor {
            pool,
            start,
            end,
            chunk,
            ..
        } => {
            out.push(*pool);
            out.push(*start);
            out.push(*end);
            out.push(*chunk);
        }
        Instr::PoolJoin { pool, .. } | Instr::PoolShutdown { pool, .. } => out.push(*pool),
        Instr::VecNew { x, y, z, w, .. } => {
            out.push(*x);
            out.push(*y);
            out.push(*z);
            out.push(*w);
        }
        Instr::VecSplat { val, .. } => out.push(*val),
        Instr::VecExtract { vec, lane, .. } => {
            out.push(*vec);
            out.push(*lane);
        }
        Instr::VecInsert { vec, val, .. } => {
            out.push(*vec);
            out.push(*val);
        }
        Instr::VecArith { lhs, rhs, .. } => {
            out.push(*lhs);
            out.push(*rhs);
        }
        Instr::VecUnary { src, .. } => out.push(*src),
        Instr::VecDot { lhs, rhs, .. } => {
            out.push(*lhs);
            out.push(*rhs);
        }
        Instr::Convert { src, .. } | Instr::Neg { src, .. } | Instr::EnumTag { scrut: src, .. } => {
            out.push(*src)
        }
        Instr::Arith { lhs, rhs, .. }
        | Instr::Cmp { lhs, rhs, .. }
        | Instr::Concat { lhs, rhs, .. } => {
            out.push(*lhs);
            out.push(*rhs);
        }
        Instr::Fma { a, b, c, .. } => {
            out.push(*a);
            out.push(*b);
            out.push(*c);
        }
        Instr::Range { lo, hi, .. } => {
            out.push(*lo);
            out.push(*hi);
        }
        Instr::Stride { range, step, .. } => {
            out.push(*range);
            out.push(*step);
        }
        Instr::ArrayPush { arr, value, .. } => {
            out.push(*arr);
            out.push(*value);
        }
        Instr::ArrayPop { arr, .. } | Instr::ArrayLen { arr, .. } => out.push(*arr),
        Instr::ArrayGet { arr, index, .. } => {
            out.push(*arr);
            out.push(*index);
        }
        Instr::ArraySet {
            arr, index, value, ..
        } => {
            out.push(*arr);
            out.push(*index);
            out.push(*value);
        }
        Instr::EnumNew { payload, .. } => out.extend(payload.iter().copied()),
        Instr::EnumPayload { scrut, .. } => out.push(*scrut),
        Instr::Extract { base, .. } => out.push(*base),
        Instr::GetField { obj, .. }
        | Instr::GetFieldByName { obj, .. }
        | Instr::ReleaseField { obj, .. } => out.push(*obj),
        Instr::SetField { obj, value, .. } | Instr::SetFieldByName { obj, value, .. } => {
            out.push(*obj);
            out.push(*value);
        }
        Instr::PtrStore { ptr, val, .. } => {
            out.push(*ptr);
            out.push(*val);
        }
        Instr::ClosureNew { captures, .. } => out.extend(captures.iter().copied()),
        Instr::Call(call) => { let target = &call.target; let args = &call.args; 
            match target {
                CallTarget::Value(l) => out.push(*l),
                CallTarget::Dyn { obj, .. } => out.push(*obj),
                _ => {}
            }
            out.extend(args.iter().copied());
        }
        Instr::GenRefGet { gref, .. } => out.push(*gref),
        Instr::Defer { body, .. } => {
            for nested in body.iter() {
                instr_reads(nested, out);
            }
        }
        Instr::StaticStore { src, .. } | Instr::TlsStore { src, .. } => out.push(*src),
        Instr::InlineAsm(data) => {
            for op in &data.operands {
                match op {
                    AsmOperand::Reg { idx, src, .. } => {
                        out.push(*idx);
                        out.push(*src);
                    }
                    AsmOperand::Imm { src } => out.push(*src),
                    AsmOperand::Mem { addr } => out.push(*addr),
                    AsmOperand::Sym { .. } | AsmOperand::Label { .. } => {}
                }
            }
        }
        Instr::AsmLabel { .. } => {}
        Instr::StaticLoad { .. } | Instr::TlsLoad { .. } => {}
        Instr::RunDefers { .. }
        | Instr::ThreadSpawn { .. }
        | Instr::ObjNew { .. }
        | Instr::StackAlloc { .. }
        | Instr::ArrayNew { .. }
        | Instr::Assert { .. }
        | Instr::Panic { .. } => {}
    }
    match ins {
        Instr::Assert { cond, message, .. } => {
            out.push(*cond);
            out.push(*message);
        }
        Instr::Panic { message, .. } => out.push(*message),
        _ => {}
    }
}

pub(crate) fn term_reads(term: &Terminator, out: &mut Vec<Local>) {
    match term {
        Terminator::Ret(v) => {
            out.extend(v.iter().copied());
        }
        Terminator::Br(_) | Terminator::Unreachable { .. } => {}
        Terminator::BrIf { cond, .. } => out.push(*cond),
        Terminator::BrErr { err, .. } => out.push(*err),
        Terminator::Switch { scrut, cases, .. } => {
            out.push(*scrut);
            for (pat, _) in cases {
                if let SwitchPat::Is { source, .. } = pat {
                    out.push(*source);
                }
            }
        }
        Terminator::Throw { src, .. } => out.push(*src),
        Terminator::Rethrow { err, .. } => out.push(*err),
    }
}

fn is_pure(ins: &Instr) -> bool {
    matches!(
        ins,
        Instr::Const { .. }
            | Instr::Copy { .. }
            | Instr::Cast { .. }
            | Instr::Arith { .. }
            | Instr::Fma { .. }
            | Instr::Cmp { .. }
            | Instr::Not { .. }
            | Instr::Neg { .. }
            | Instr::Convert { .. }
            | Instr::StackAlloc { .. }
    )
}

fn fma_synthesis(f: &mut Function) -> bool {
    let mut uses: BTreeMap<Local, usize> = BTreeMap::new();
    let mut tmp: Vec<Local> = Vec::new();
    for block in &f.blocks {
        for ins in &block.instrs {
            tmp.clear();
            instr_reads(ins, &mut tmp);
            for l in tmp.iter() {
                *uses.entry(*l).or_insert(0) += 1;
            }
        }
        tmp.clear();
        term_reads(&block.term, &mut tmp);
        for l in tmp.iter() {
            *uses.entry(*l).or_insert(0) += 1;
        }
    }
    let mut changed = false;
    for bi in 0..f.blocks.len() {
        let mut def: BTreeMap<Local, usize> = BTreeMap::new();
        for (ii, ins) in f.blocks[bi].instrs.iter().enumerate() {
            if let Some(dst) = instr_dst(ins) {
                def.insert(dst, ii);
            }
        }
        let mut at = 0;
        while at < f.blocks[bi].instrs.len() {
            let fused = match &f.blocks[bi].instrs[at] {
                Instr::Arith {
                    span,
                    op: ArithOp::Add,
                    kind: NumKind::Float(FloatKind::Fast),
                    dst,
                    lhs,
                    rhs,
                } => {
                    let (t, c) = (*lhs, *rhs);
                    let other = if uses.get(&t).copied().unwrap_or(0) == 1 {
                        Some((t, c))
                    } else if uses.get(&c).copied().unwrap_or(0) == 1 {
                        Some((c, t))
                    } else {
                        None
                    };
                    match other {
                        Some((m, cc)) if *dst != m => match def.get(&m) {
                            Some(&mi) if mi < at => match &f.blocks[bi].instrs[mi] {
                                Instr::Arith {
                                    op: ArithOp::Mul,
                                    kind: NumKind::Float(FloatKind::Fast),
                                    dst: md,
                                    lhs: a,
                                    rhs: b,
                                    ..
                                } if *md == m => Some((*span, *dst, *a, *b, cc)),
                                _ => None,
                            },
                            _ => None,
                        },
                        _ => None,
                    }
                }
                _ => None,
            };
            if let Some((span, dst, a, b, c)) = fused {
                f.blocks[bi].instrs[at] = Instr::Fma { span, dst, a, b, c };
                changed = true;
            }
            at += 1;
        }
    }
    changed
}

fn sole_home(
    def_block: &BTreeMap<Local, BlockId>,
    multi: &BTreeSet<Local>,
    l: Local,
) -> Option<BlockId> {
    if multi.contains(&l) {
        return None;
    }
    def_block.get(&l).copied()
}

fn fma_reassoc_loops(f: &mut Function, loops: &[crate::licm::NaturalLoop]) -> bool {
    let mut changed = false;
    let mut uses: BTreeMap<Local, usize> = BTreeMap::new();
    let mut tmp: Vec<Local> = Vec::new();
    for block in &f.blocks {
        for ins in &block.instrs {
            tmp.clear();
            instr_reads(ins, &mut tmp);
            for l in tmp.iter() {
                *uses.entry(*l).or_insert(0) += 1;
            }
        }
        tmp.clear();
        term_reads(&block.term, &mut tmp);
        for l in tmp.iter() {
            *uses.entry(*l).or_insert(0) += 1;
        }
    }
    let mut def_block: BTreeMap<Local, BlockId> = BTreeMap::new();
    let mut multi = BTreeSet::new();
    for (bi, block) in f.blocks.iter().enumerate() {
        for ins in &block.instrs {
            if let Some(dst) = instr_dst(ins) {
                if def_block.insert(dst, bi).is_some() {
                    multi.insert(dst);
                }
            }
        }
    }
    loop {
        let mut fired = false;
        for lp in loops {
            for bi in lp.blocks.iter() {
                let mut at = 0;
                while at < f.blocks[bi].instrs.len() {
                    let reassoc = match &f.blocks[bi].instrs[at] {
                        Instr::Arith {
                            span,
                            op: ArithOp::Add,
                            kind: NumKind::Float(FloatKind::Fast),
                            dst,
                            lhs,
                            rhs,
                        } => {
                            let (t, c) = (*lhs, *rhs);
                            let cand = if uses.get(&t).copied().unwrap_or(0) == 1 {
                                Some((t, c))
                            } else if uses.get(&c).copied().unwrap_or(0) == 1 {
                                Some((c, t))
                            } else {
                                None
                            };
                            match cand {
                                Some((m, cc)) if *dst != m => {
                                    let sub_ok = match sole_home(&def_block, &multi, m) {
                                        Some(sbi) if sbi == bi => match f.blocks[sbi]
                                            .instrs
                                            .iter()
                                            .find(|i| instr_dst(i) == Some(m))
                                        {
                                            Some(Instr::Arith {
                                                op: ArithOp::Sub,
                                                kind: NumKind::Float(FloatKind::Fast),
                                                lhs: a,
                                                rhs: b,
                                                ..
                                            }) => Some((*a, *b)),
                                            _ => None,
                                        },
                                        _ => None,
                                    };
                                    match sub_ok {
                                        Some((a, b)) => {
                                            let c_out = sole_home(&def_block, &multi, cc)
                                                .map(|h| !lp.blocks.contains(&h))
                                                .unwrap_or(false);
                                            let a_in = sole_home(&def_block, &multi, a)
                                                .map(|h| lp.blocks.contains(&h))
                                                .unwrap_or(false);
                                            let b_in = sole_home(&def_block, &multi, b)
                                                .map(|h| lp.blocks.contains(&h))
                                                .unwrap_or(false);
                                            if c_out && (a_in || b_in) && cc < a {
                                                Some((*span, *dst, m, a, b, cc))
                                            } else {
                                                None
                                            }
                                        }
                                        None => None,
                                    }
                                }
                                _ => None,
                            }
                        }
                        _ => None,
                    };
                    if let Some((span, dst, m, a, b, c)) = reassoc {
                        let t2 = f.locals.len() as Local;
                        let mi = f.blocks[bi]
                            .instrs
                            .iter()
                            .position(|i| instr_dst(i) == Some(m))
                            .unwrap_or(at);
                        f.blocks[bi].instrs[mi] = Instr::Arith {
                            span,
                            op: ArithOp::Sub,
                            kind: NumKind::Float(FloatKind::Fast),
                            dst: t2,
                            lhs: c,
                            rhs: b,
                        };
                        f.blocks[bi].instrs[at] = Instr::Arith {
                            span,
                            op: ArithOp::Add,
                            kind: NumKind::Float(FloatKind::Fast),
                            dst,
                            lhs: t2,
                            rhs: a,
                        };
                        f.locals.push(LirType::F64(FloatKind::Fast));
                        if let Some(u) = uses.get_mut(&m) {
                            *u -= 1;
                        }
                        *uses.entry(t2).or_insert(0) += 1;
                        def_block.remove(&m);
                        def_block.insert(t2, bi);
                        changed = true;
                        fired = true;
                    }
                    at += 1;
                }
            }
        }
        if !fired {
            break;
        }
    }
    changed
}

fn dce(f: &mut Function) -> bool {
    let mut reads: BTreeSet<Local> = BTreeSet::new();
    let mut tmp: Vec<Local> = Vec::new();
    for block in &f.blocks {
        for ins in &block.instrs {
            tmp.clear();
            instr_reads(ins, &mut tmp);
            reads.extend(tmp.iter().copied());
        }
        tmp.clear();
        term_reads(&block.term, &mut tmp);
        reads.extend(tmp.iter().copied());
    }
    let mut changed = false;
    for block in &mut f.blocks {
        let before = block.instrs.len();
        block.instrs.retain(|ins| {
            if !is_pure(ins) {
                return true;
            }
            match instr_dst(ins) {
                Some(dst) => reads.contains(&dst),
                None => true,
            }
        });
        changed |= block.instrs.len() != before;
    }
    changed
}

#[cfg(test)]
mod tests {
    use super::*;

    fn loop_function(name: &str) -> Function {
        Function {
            name: name.into(),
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
            locals: vec![LirType::I64; 8],
            blocks: vec![
                Block {
                    instrs: vec![
                        Instr::Const {
                            span: UNKNOWN_SPAN,
                            dst: 2,
                            lit: Lit::Int(10),
                        },
                        Instr::Const {
                            span: UNKNOWN_SPAN,
                            dst: 3,
                            lit: Lit::Int(20),
                        },
                    ],
                    term: Terminator::Br(1),
                },
                Block {
                    instrs: vec![
                        Instr::Const {
                            span: UNKNOWN_SPAN,
                            dst: 4,
                            lit: Lit::Int(0),
                        },
                        Instr::Cmp {
                            span: UNKNOWN_SPAN,
                            op: CmpOp::Lt,
                            kind: NumKind::Int,
                            dst: 5,
                            lhs: 0,
                            rhs: 4,
                        },
                    ],
                    term: Terminator::BrIf {
                        span: UNKNOWN_SPAN,
                        cond: 5,
                        then_bb: 2,
                        else_bb: 3,
                    },
                },
                Block {
                    instrs: vec![Instr::Arith {
                        span: UNKNOWN_SPAN,
                        op: ArithOp::Add,
                        kind: NumKind::Int,
                        dst: 6,
                        lhs: 2,
                        rhs: 3,
                    }],
                    term: Terminator::Br(1),
                },
                Block {
                    instrs: Vec::new(),
                    term: Terminator::Ret(vec![6]),
                },
            ],
        }
    }

    fn loop_module(n: usize) -> Module {
        let functions = (0..n).map(|i| loop_function(&format!("f{i}"))).collect();
        Module {
            functions,
            ..Default::default()
        }
    }

    #[test]
    fn opt_rows_sum_to_pipeline_total() {
        let mut module = loop_module(20);
        let wall = stamp();
        let t = optimize_lir_timed(&mut module, 1, "f0");
        let wall = wall.elapsed();
        let via_rows: Duration = t.sub_rows().iter().map(|(_, d)| *d).sum();
        assert_eq!(via_rows, t.total());
        let explicit = t.inline
            + t.escape
            + t.sroa
            + t.licm
            + t.bce
            + t.loopdep
            + t.accum
            + t.arc
            + t.tco
            + t.fixpoint
            + t.sweep
            + t.deadfn
            + t.dom
            + t.perflint;
        assert_eq!(explicit, t.total());
        assert!(t.total() <= wall);
        assert!(wall - t.total() < Duration::from_millis(50));
        assert!(!t.dom.is_zero());
        let mut par = loop_module(20);
        let tp = optimize_lir_parallel(&mut par, 1, "f0", 4);
        let via_rows: Duration = tp.sub_rows().iter().map(|(_, d)| *d).sum();
        assert_eq!(via_rows, tp.total());
        assert!(!tp.dom.is_zero());
        assert_eq!(
            tp.sub_rows().map(|(name, _)| name),
            t.sub_rows().map(|(name, _)| name)
        );
        assert_eq!(format!("{:?}", par), format!("{:?}", module));
    }

    #[test]
    fn opt_zero_still_shakes_dead_functions() {
        let mut module = loop_module(6);
        module.fn_index.clear();
        for (i, f) in module.functions.iter().enumerate() {
            module.fn_index.insert(f.name.clone(), i);
        }
        let t = optimize_lir_timed(&mut module, 0, "f0");
        assert_eq!(module.functions.len(), 1);
        assert_eq!(&*module.functions[0].name, "f0");
        assert!(!t.deadfn.is_zero() || module.functions.len() == 1);
        let mut par = loop_module(6);
        par.fn_index.clear();
        for (i, f) in par.functions.iter().enumerate() {
            par.fn_index.insert(f.name.clone(), i);
        }
        optimize_lir_parallel(&mut par, 0, "f0", 4);
        assert_eq!(par.functions.len(), 1);
        assert_eq!(format!("{:?}", par), format!("{:?}", module));
    }

    fn single_block() -> Function {
        Function {
            name: "compute".into(),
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
            locals: vec![LirType::I64; 8],
            blocks: vec![Block {
                instrs: vec![
                    Instr::Const {
                        span: UNKNOWN_SPAN,
                        dst: 0,
                        lit: Lit::Int(10),
                    },
                    Instr::Const {
                        span: UNKNOWN_SPAN,
                        dst: 1,
                        lit: Lit::Int(4),
                    },
                    Instr::Arith {
                        span: UNKNOWN_SPAN,
                        op: ArithOp::Mul,
                        kind: NumKind::Int,
                        dst: 2,
                        lhs: 0,
                        rhs: 1,
                    },
                    Instr::Const {
                        span: UNKNOWN_SPAN,
                        dst: 3,
                        lit: Lit::Int(5),
                    },
                    Instr::Const {
                        span: UNKNOWN_SPAN,
                        dst: 4,
                        lit: Lit::Int(3),
                    },
                    Instr::Arith {
                        span: UNKNOWN_SPAN,
                        op: ArithOp::Sub,
                        kind: NumKind::Int,
                        dst: 5,
                        lhs: 3,
                        rhs: 4,
                    },
                    Instr::Arith {
                        span: UNKNOWN_SPAN,
                        op: ArithOp::Add,
                        kind: NumKind::Int,
                        dst: 6,
                        lhs: 2,
                        rhs: 5,
                    },
                    Instr::Copy {
                        span: UNKNOWN_SPAN,
                        dst: 7,
                        src: 6,
                    },
                ],
                term: Terminator::Ret(vec![7]),
            }],
        }
    }

    #[test]
    fn folds_arithmetic_chain_to_const() {
        let mut module = Module {
            functions: vec![single_block()],
            ..Default::default()
        };
        optimize_lir(&mut module, 1, "Main");
        let arith: usize = module.functions[0]
            .blocks
            .iter()
            .flat_map(|b| b.instrs.iter())
            .filter(|i| matches!(i, Instr::Arith { .. }))
            .count();
        assert_eq!(arith, 0);
        let ints: Vec<i64> = module.functions[0]
            .blocks
            .iter()
            .flat_map(|b| b.instrs.iter())
            .filter_map(|i| match i {
                Instr::Const {
                    lit: Lit::Int(n), ..
                } => Some(*n),
                _ => None,
            })
            .collect();
        assert!(ints.contains(&42), "{ints:?}");
    }

    #[test]
    fn dce_chain_stops_at_sweep_cap() {
        let mut instrs: Vec<Instr> = Vec::new();
        for i in 0..15 {
            let dst = 2 + i;
            let lhs = if i == 0 { 0 } else { dst - 1 };
            instrs.push(Instr::Arith {
                span: UNKNOWN_SPAN,
                op: ArithOp::Add,
                kind: NumKind::Int,
                dst,
                lhs,
                rhs: 1,
            });
        }
        let mut f = Function {
            name: "chain".into(),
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
            locals: vec![LirType::I64; 20],
            blocks: vec![Block {
                instrs,
                term: Terminator::Ret(vec![0]),
            }],
        };
        fixpoint_function(&mut f);
        let dsts: Vec<Local> = f.blocks[0]
            .instrs
            .iter()
            .filter_map(|ins| instr_dst(ins))
            .collect();
        assert_eq!(dsts, vec![2, 3, 4, 5, 6]);
    }

    #[test]
    fn dce_dead_use_enables_fma_in_later_sweep() {
        let ff = NumKind::Float(FloatKind::Fast);
        let mut f = Function {
            name: "dce_fma".into(),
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
            locals: vec![LirType::F64(FloatKind::Fast); 9],
            blocks: vec![Block {
                instrs: vec![
                    Instr::Arith {
                        span: UNKNOWN_SPAN,
                        op: ArithOp::Mul,
                        kind: ff,
                        dst: 3,
                        lhs: 0,
                        rhs: 1,
                    },
                    Instr::Arith {
                        span: UNKNOWN_SPAN,
                        op: ArithOp::Add,
                        kind: ff,
                        dst: 4,
                        lhs: 3,
                        rhs: 2,
                    },
                    Instr::Arith {
                        span: UNKNOWN_SPAN,
                        op: ArithOp::Add,
                        kind: NumKind::Int,
                        dst: 5,
                        lhs: 3,
                        rhs: 0,
                    },
                ],
                term: Terminator::Ret(vec![4]),
            }],
        };
        fixpoint_function(&mut f);
        let fmas: Vec<(Local, Local, Local, Local)> = f.blocks[0]
            .instrs
            .iter()
            .filter_map(|i| match i {
                Instr::Fma { dst, a, b, c, .. } => Some((*dst, *a, *b, *c)),
                _ => None,
            })
            .collect();
        assert_eq!(fmas, vec![(4, 0, 1, 2)]);
        assert!(!f.blocks[0].instrs.iter().any(|i| matches!(
            i,
            Instr::Arith {
                op: ArithOp::Mul,
                dst: 3,
                ..
            }
        )));
    }

    #[test]
    fn fuses_fast_mul_add_into_fma() {
        let ff = NumKind::Float(FloatKind::Fast);
        let st = NumKind::Float(FloatKind::Strict);
        let mut f = Function {
            name: "fma".into(),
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
            locals: vec![LirType::F64(FloatKind::Fast); 9],
            blocks: vec![Block {
                instrs: vec![
                    Instr::Arith {
                        span: UNKNOWN_SPAN,
                        op: ArithOp::Mul,
                        kind: ff,
                        dst: 3,
                        lhs: 0,
                        rhs: 1,
                    },
                    Instr::Arith {
                        span: UNKNOWN_SPAN,
                        op: ArithOp::Add,
                        kind: ff,
                        dst: 4,
                        lhs: 3,
                        rhs: 2,
                    },
                    Instr::Arith {
                        span: UNKNOWN_SPAN,
                        op: ArithOp::Mul,
                        kind: st,
                        dst: 6,
                        lhs: 0,
                        rhs: 1,
                    },
                    Instr::Arith {
                        span: UNKNOWN_SPAN,
                        op: ArithOp::Add,
                        kind: st,
                        dst: 7,
                        lhs: 6,
                        rhs: 2,
                    },
                    Instr::Arith {
                        span: UNKNOWN_SPAN,
                        op: ArithOp::Add,
                        kind: ff,
                        dst: 8,
                        lhs: 4,
                        rhs: 7,
                    },
                ],
                term: Terminator::Ret(vec![8]),
            }],
        };
        assert!(fma_synthesis(&mut f));
        let fmas: Vec<(Local, Local, Local, Local)> = f.blocks[0]
            .instrs
            .iter()
            .filter_map(|i| match i {
                Instr::Fma { dst, a, b, c, .. } => Some((*dst, *a, *b, *c)),
                _ => None,
            })
            .collect();
        assert_eq!(fmas, vec![(4, 0, 1, 2)]);
        assert!(dce(&mut f));
        assert!(!f.blocks[0].instrs.iter().any(|i| matches!(
            i,
            Instr::Arith {
                op: ArithOp::Mul,
                kind: NumKind::Float(FloatKind::Fast),
                ..
            }
        )));
        assert!(f.blocks[0].instrs.iter().any(|i| matches!(
            i,
            Instr::Arith {
                op: ArithOp::Mul,
                kind: NumKind::Float(FloatKind::Strict),
                ..
            }
        )));
    }

    #[test]
    fn reassociates_invariant_addend_outward() {
        use crate::licm::NaturalLoop;
        let ff = NumKind::Float(FloatKind::Fast);
        let mut f = Function {
            name: "reassoc".into(),
            params: std::sync::Arc::from(vec![LirType::F64(FloatKind::Fast)]),
            sig_params: std::sync::Arc::from(vec![]),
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
            locals: vec![LirType::F64(FloatKind::Fast); 7],
            blocks: vec![
                Block {
                    instrs: vec![Instr::Copy {
                        span: UNKNOWN_SPAN,
                        dst: 1,
                        src: 0,
                    }],
                    term: Terminator::Br(1),
                },
                Block {
                    instrs: vec![
                        Instr::Copy {
                            span: UNKNOWN_SPAN,
                            dst: 2,
                            src: 0,
                        },
                        Instr::Copy {
                            span: UNKNOWN_SPAN,
                            dst: 5,
                            src: 0,
                        },
                        Instr::Arith {
                            span: UNKNOWN_SPAN,
                            op: ArithOp::Sub,
                            kind: ff,
                            dst: 3,
                            lhs: 5,
                            rhs: 2,
                        },
                        Instr::Arith {
                            span: UNKNOWN_SPAN,
                            op: ArithOp::Add,
                            kind: ff,
                            dst: 4,
                            lhs: 3,
                            rhs: 1,
                        },
                    ],
                    term: Terminator::Br(1),
                },
            ],
        };
        let loops = vec![NaturalLoop {
            header: 1,
            blocks: std::sync::Arc::new([1].into_iter().collect()),
        }];
        assert!(fma_reassoc_loops(&mut f, &loops));
        let sub = f.blocks[1].instrs[2].clone();
        let add = f.blocks[1].instrs[3].clone();
        assert!(
            matches!(
                sub,
                Instr::Arith {
                    op: ArithOp::Sub,
                    dst: 7,
                    lhs: 1,
                    rhs: 2,
                    ..
                }
            ),
            "{sub:?}"
        );
        assert!(
            matches!(
                add,
                Instr::Arith {
                    op: ArithOp::Add,
                    dst: 4,
                    lhs: 7,
                    rhs: 5,
                    ..
                }
            ),
            "{add:?}"
        );
        assert!(
            !fma_reassoc_loops(&mut f, &loops),
            "reassoc must reach a fixpoint"
        );
    }

    #[test]
    fn prunes_constant_false_branch() {
        let mut f = Function {
            name: "pick".into(),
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
            locals: vec![LirType::Bool, LirType::I64, LirType::I64],
            blocks: vec![
                Block {
                    instrs: vec![Instr::Const {
                        span: UNKNOWN_SPAN,
                        dst: 0,
                        lit: Lit::Bool(false),
                    }],
                    term: Terminator::BrIf {
                        span: UNKNOWN_SPAN,
                        cond: 0,
                        then_bb: 1,
                        else_bb: 2,
                    },
                },
                Block {
                    instrs: vec![Instr::Const {
                        span: UNKNOWN_SPAN,
                        dst: 1,
                        lit: Lit::Int(999),
                    }],
                    term: Terminator::Ret(vec![1]),
                },
                Block {
                    instrs: vec![Instr::Const {
                        span: UNKNOWN_SPAN,
                        dst: 2,
                        lit: Lit::Int(42),
                    }],
                    term: Terminator::Ret(vec![2]),
                },
            ],
        };
        let mut module = Module {
            functions: vec![f],
            ..Default::default()
        };
        optimize_lir(&mut module, 1, "Main");
        f = module.functions.pop().unwrap();
        assert_eq!(f.blocks.len(), 2);
        assert!(matches!(f.blocks[0].term, Terminator::Br(1)));
        let ints: Vec<i64> = f
            .blocks
            .iter()
            .flat_map(|b| b.instrs.iter())
            .filter_map(|i| match i {
                Instr::Const {
                    lit: Lit::Int(n), ..
                } => Some(*n),
                _ => None,
            })
            .collect();
        assert!(!ints.contains(&999), "{ints:?}");
        assert!(ints.contains(&42), "{ints:?}");
    }

    fn const_cfg_function(name: &str, blocks: Vec<Block>) -> Function {
        Function {
            name: name.into(),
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
            locals: vec![LirType::I64; 8],
            blocks,
        }
    }

    fn const_int(dst: Local, n: i64) -> Instr {
        Instr::Const {
            span: UNKNOWN_SPAN,
            dst,
            lit: Lit::Int(n),
        }
    }

    fn int_arith(op: ArithOp, dst: Local, lhs: Local, rhs: Local) -> Instr {
        Instr::Arith {
            span: UNKNOWN_SPAN,
            op,
            kind: NumKind::Int,
            dst,
            lhs,
            rhs,
        }
    }

    #[test]
    fn const_worklist_folds_forward_chain_and_prunes_branch() {
        let make = || {
            const_cfg_function(
                "chain",
                vec![
                    Block {
                        instrs: vec![const_int(0, 10), const_int(1, 5)],
                        term: Terminator::Br(1),
                    },
                    Block {
                        instrs: vec![
                            int_arith(ArithOp::Add, 2, 0, 1),
                            Instr::Cmp {
                                span: UNKNOWN_SPAN,
                                op: CmpOp::Lt,
                                kind: NumKind::Int,
                                dst: 3,
                                lhs: 2,
                                rhs: 1,
                            },
                        ],
                        term: Terminator::BrIf {
                            span: UNKNOWN_SPAN,
                            cond: 3,
                            then_bb: 2,
                            else_bb: 3,
                        },
                    },
                    Block {
                        instrs: vec![const_int(4, 999)],
                        term: Terminator::Br(4),
                    },
                    Block {
                        instrs: vec![int_arith(ArithOp::Mul, 5, 0, 1)],
                        term: Terminator::Br(4),
                    },
                    Block {
                        instrs: vec![int_arith(ArithOp::Add, 6, 0, 1)],
                        term: Terminator::Ret(vec![6]),
                    },
                ],
            )
        };
        let mut scan_only = make();
        assert!(!simplify_branches(&mut scan_only));
        assert!(matches!(scan_only.blocks[1].term, Terminator::BrIf { .. }));
        let mut f = make();
        assert!(fold_consts(&mut f));
        assert!(matches!(
            f.blocks[1].instrs[0],
            Instr::Const {
                dst: 2,
                lit: Lit::Int(15),
                ..
            }
        ));
        assert!(matches!(
            f.blocks[1].instrs[1],
            Instr::Const {
                dst: 3,
                lit: Lit::Bool(false),
                ..
            }
        ));
        assert!(matches!(
            f.blocks[3].instrs[0],
            Instr::Const {
                dst: 5,
                lit: Lit::Int(50),
                ..
            }
        ));
        assert!(matches!(
            f.blocks[4].instrs[0],
            Instr::Arith {
                op: ArithOp::Add,
                dst: 6,
                ..
            }
        ));
        assert!(simplify_branches(&mut f));
        assert!(matches!(f.blocks[1].term, Terminator::Br(3)));
        assert!(!fold_consts(&mut f));
        assert!(!simplify_branches(&mut f));
    }

    #[test]
    fn const_worklist_stays_silent_at_loop_header() {
        let mut f = const_cfg_function(
            "loopy",
            vec![
                Block {
                    instrs: vec![const_int(0, 7)],
                    term: Terminator::Br(1),
                },
                Block {
                    instrs: vec![int_arith(ArithOp::Add, 1, 0, 0)],
                    term: Terminator::BrIf {
                        span: UNKNOWN_SPAN,
                        cond: 1,
                        then_bb: 2,
                        else_bb: 3,
                    },
                },
                Block {
                    instrs: vec![Instr::Copy {
                        span: UNKNOWN_SPAN,
                        dst: 0,
                        src: 1,
                    }],
                    term: Terminator::Br(1),
                },
                Block {
                    instrs: Vec::new(),
                    term: Terminator::Ret(vec![1]),
                },
            ],
        );
        assert!(!fold_consts(&mut f));
        assert!(!simplify_branches(&mut f));
        assert!(matches!(
            f.blocks[1].instrs[0],
            Instr::Arith {
                op: ArithOp::Add,
                dst: 1,
                ..
            }
        ));
    }

    #[test]
    fn const_worklist_ignores_single_late_predecessor_and_defer_clears() {
        let mut late = const_cfg_function(
            "late",
            vec![
                Block {
                    instrs: Vec::new(),
                    term: Terminator::Br(2),
                },
                Block {
                    instrs: vec![int_arith(ArithOp::Add, 1, 0, 0)],
                    term: Terminator::Ret(vec![1]),
                },
                Block {
                    instrs: vec![const_int(0, 3)],
                    term: Terminator::Br(1),
                },
            ],
        );
        assert!(!fold_consts(&mut late));
        assert!(matches!(
            late.blocks[1].instrs[0],
            Instr::Arith {
                op: ArithOp::Add,
                dst: 1,
                ..
            }
        ));
        let mut deferred = const_cfg_function(
            "deferred",
            vec![Block {
                instrs: vec![
                    const_int(0, 10),
                    Instr::RunDefers {
                        span: UNKNOWN_SPAN,
                        keep: 0,
                    },
                    int_arith(ArithOp::Add, 1, 0, 0),
                ],
                term: Terminator::Ret(vec![1]),
            }],
        );
        assert!(!fold_consts(&mut deferred));
        assert!(matches!(
            deferred.blocks[0].instrs[2],
            Instr::Arith {
                op: ArithOp::Add,
                dst: 1,
                ..
            }
        ));
    }

    #[test]
    fn level_zero_is_identity() {
        let mut module = Module {
            functions: vec![single_block()],
            ..Default::default()
        };
        let before = format!("{:?}", module.functions[0]);
        optimize_lir(&mut module, 0, "Main");
        assert_eq!(format!("{:?}", module.functions[0]), before);
    }
}

pub fn is_inline_candidate(func: &Function) -> bool {
    if func.throws || func.naked || !func.target_features.is_empty() {
        return false;
    }
    let mut count = 0;
    for block in &func.blocks {
        for ins in &block.instrs {
            match ins {
                Instr::Call(_)
                | Instr::Assert { .. }
                | Instr::Panic { .. }
                | Instr::Defer { .. }
                | Instr::RunDefers { .. } => return false,
                _ => {}
            }
            count += 1;
            if count > 16 {
                return false;
            }
        }
        match &block.term {
            Terminator::Ret(_)
            | Terminator::Br(_)
            | Terminator::BrIf { .. }
            | Terminator::Switch { .. } => {}
            _ => return false,
        }
    }
    true
}

fn remap_local(base: Local, local: Local) -> Local {
    base + local
}

fn remap_instr(ins: &Instr, base: Local) -> Instr {
    let r = |l: Local| remap_local(base, l);
    let rv = |v: &[Local]| v.iter().map(|l| r(*l)).collect::<Vec<Local>>();
    match ins {
        Instr::Const { span, dst, lit } => Instr::Const {
            span: *span,
            dst: r(*dst),
            lit: lit.clone(),
        },
        Instr::Copy { span, dst, src } => Instr::Copy {
            span: *span,
            dst: r(*dst),
            src: r(*src),
        },
        Instr::Cast { span, dst, src } => Instr::Cast {
            span: *span,
            dst: r(*dst),
            src: r(*src),
        },
        Instr::Convert {
            span,
            dst,
            src,
            kind,
        } => Instr::Convert {
            span: *span,
            dst: r(*dst),
            src: r(*src),
            kind: *kind,
        },
        Instr::Fma { span, dst, a, b, c } => Instr::Fma {
            span: *span,
            dst: r(*dst),
            a: r(*a),
            b: r(*b),
            c: r(*c),
        },
        Instr::Arith {
            span,
            op,
            kind,
            dst,
            lhs,
            rhs,
        } => Instr::Arith {
            span: *span,
            op: *op,
            kind: *kind,
            dst: r(*dst),
            lhs: r(*lhs),
            rhs: r(*rhs),
        },
        Instr::Cmp {
            span,
            op,
            kind,
            dst,
            lhs,
            rhs,
        } => Instr::Cmp {
            span: *span,
            op: *op,
            kind: *kind,
            dst: r(*dst),
            lhs: r(*lhs),
            rhs: r(*rhs),
        },
        Instr::Not { span, dst, src } => Instr::Not {
            span: *span,
            dst: r(*dst),
            src: r(*src),
        },
        Instr::Neg {
            span,
            kind,
            dst,
            src,
        } => Instr::Neg {
            span: *span,
            kind: *kind,
            dst: r(*dst),
            src: r(*src),
        },
        Instr::Concat {
            span,
            dst,
            lhs,
            rhs,
        } => Instr::Concat {
            span: *span,
            dst: r(*dst),
            lhs: r(*lhs),
            rhs: r(*rhs),
        },
        Instr::ToStr { span, dst, src } => Instr::ToStr {
            span: *span,
            dst: r(*dst),
            src: r(*src),
        },
        Instr::Range {
            span,
            dst,
            lo,
            hi,
            inclusive,
        } => Instr::Range {
            span: *span,
            dst: r(*dst),
            lo: r(*lo),
            hi: r(*hi),
            inclusive: *inclusive,
        },
        Instr::Stride {
            span,
            dst,
            range,
            step,
        } => Instr::Stride {
            span: *span,
            dst: r(*dst),
            range: r(*range),
            step: r(*step),
        },
        Instr::ArrayNew {
            span,
            dst,
            cap,
            elem_size,
        } => Instr::ArrayNew {
            span: *span,
            dst: r(*dst),
            cap: *cap,
            elem_size: *elem_size,
        },
        Instr::ArrayPush {
            span,
            arr,
            value,
            elem_size,
        } => Instr::ArrayPush {
            span: *span,
            arr: r(*arr),
            value: r(*value),
            elem_size: *elem_size,
        },
        Instr::ArrayPop { span, dst, arr } => Instr::ArrayPop {
            span: *span,
            dst: r(*dst),
            arr: r(*arr),
        },
        Instr::ArrayLen { span, dst, arr } => Instr::ArrayLen {
            span: *span,
            dst: r(*dst),
            arr: r(*arr),
        },
        Instr::ArrayGet {
            span,
            dst,
            arr,
            index,
            elem_size,
            unchecked,
        } => Instr::ArrayGet {
            span: *span,
            dst: r(*dst),
            arr: r(*arr),
            index: r(*index),
            elem_size: *elem_size,
            unchecked: *unchecked,
        },
        Instr::ArraySet {
            span,
            arr,
            index,
            value,
            elem_size,
            unchecked,
        } => Instr::ArraySet {
            span: *span,
            arr: r(*arr),
            index: r(*index),
            value: r(*value),
            elem_size: *elem_size,
            unchecked: *unchecked,
        },
        Instr::ObjNew {
            span,
            dst,
            class,
            instance_size,
        } => Instr::ObjNew {
            span: *span,
            dst: r(*dst),
            class: *class,
            instance_size: *instance_size,
        },
        Instr::ObjNewArena {
            span,
            dst,
            arena,
            class,
            instance_size,
        } => Instr::ObjNewArena {
            span: *span,
            dst: r(*dst),
            arena: r(*arena),
            class: *class,
            instance_size: *instance_size,
        },
        Instr::StackAlloc {
            span,
            dst,
            class,
            instance_size,
        } => Instr::StackAlloc {
            span: *span,
            dst: r(*dst),
            class: *class,
            instance_size: *instance_size,
        },
        Instr::EnumNew {
            span,
            dst,
            enu,
            variant,
            payload,
        } => Instr::EnumNew {
            span: *span,
            dst: r(*dst),
            enu: *enu,
            variant: *variant,
            payload: rv(payload),
        },
        Instr::EnumPayload {
            span,
            dst,
            scrut,
            index,
        } => Instr::EnumPayload {
            span: *span,
            dst: r(*dst),
            scrut: r(*scrut),
            index: *index,
        },
        Instr::EnumTag { span, dst, scrut } => Instr::EnumTag {
            span: *span,
            dst: r(*dst),
            scrut: r(*scrut),
        },
        Instr::Extract {
            span,
            dst,
            base: b,
            index,
            field,
        } => Instr::Extract {
            span: *span,
            dst: r(*dst),
            base: r(*b),
            index: *index,
            field: field.clone().into(),
        },
        Instr::AddrOf { span, dst, src } => Instr::AddrOf {
            span: *span,
            dst: r(*dst),
            src: r(*src),
        },
        Instr::PtrLoad {
            span,
            dst,
            ptr,
            volatile,
        } => Instr::PtrLoad {
            span: *span,
            dst: r(*dst),
            ptr: r(*ptr),
            volatile: *volatile,
        },
        Instr::PtrStore {
            span,
            ptr,
            val,
            volatile,
        } => Instr::PtrStore {
            span: *span,
            ptr: r(*ptr),
            val: r(*val),
            volatile: *volatile,
        },
        Instr::RangeLo { span, dst, range } => Instr::RangeLo {
            span: *span,
            dst: r(*dst),
            range: r(*range),
        },
        Instr::RangeHi { span, dst, range } => Instr::RangeHi {
            span: *span,
            dst: r(*dst),
            range: r(*range),
        },
        Instr::RangeStep { span, dst, range } => Instr::RangeStep {
            span: *span,
            dst: r(*dst),
            range: r(*range),
        },
        Instr::GetField {
            span,
            dst,
            obj,
            field,
        } => Instr::GetField {
            span: *span,
            dst: r(*dst),
            obj: r(*obj),
            field: *field,
        },
        Instr::GetFieldByName {
            span,
            dst,
            obj,
            field,
        } => Instr::GetFieldByName {
            span: *span,
            dst: r(*dst),
            obj: r(*obj),
            field: field.clone().into(),
        },
        Instr::SetField {
            span,
            obj,
            field,
            value,
        } => Instr::SetField {
            span: *span,
            obj: r(*obj),
            field: *field,
            value: r(*value),
        },
        Instr::SetFieldByName {
            span,
            obj,
            field,
            value,
        } => Instr::SetFieldByName {
            span: *span,
            obj: r(*obj),
            field: field.clone().into(),
            value: r(*value),
        },
        Instr::ClosureNew {
            span,
            dst,
            func,
            captures,
            decay,
            decay_this,
        } => Instr::ClosureNew {
            span: *span,
            dst: r(*dst),
            func: *func,
            captures: rv(captures),
            decay: *decay,
            decay_this: *decay_this,
        },
        Instr::Call(call) => Instr::Call(Box::new(CallData {
            span: call.span,
            dsts: rv(&call.dsts),
            err: call.err.map(r),
            target: call.target.clone(),
            args: rv(&call.args),
        })),
        Instr::GenRefOf { span, dst, obj } => Instr::GenRefOf {
            span: *span,
            dst: r(*dst),
            obj: r(*obj),
        },
        Instr::GenRefEmpty { span, dst } => Instr::GenRefEmpty {
            span: *span,
            dst: r(*dst),
        },
        Instr::GenRefGet { span, dst, gref } => Instr::GenRefGet {
            span: *span,
            dst: r(*dst),
            gref: r(*gref),
        },
        Instr::GenRefInvalidate { span, obj } => Instr::GenRefInvalidate {
            span: *span,
            obj: r(*obj),
        },
        Instr::ThreadSpawn {
            span,
            dst,
            func,
            closure,
            ret_tag,
        } => Instr::ThreadSpawn {
            span: *span,
            dst: r(*dst),
            func: *func,
            closure: closure.map(r),
            ret_tag: *ret_tag,
        },
        Instr::ThreadJoin { span, dst, handle } => Instr::ThreadJoin {
            span: *span,
            dst: r(*dst),
            handle: r(*handle),
        },
        Instr::PoolInit {
            span,
            dst,
            id,
            workers,
        } => Instr::PoolInit {
            span: *span,
            dst: r(*dst),
            id: r(*id),
            workers: r(*workers),
        },
        Instr::PoolSubmit {
            span,
            dst,
            pool,
            func,
            arg,
            closure,
            ret_tag,
        } => Instr::PoolSubmit {
            span: *span,
            dst: r(*dst),
            pool: r(*pool),
            func: *func,
            arg: arg.map(r),
            closure: closure.map(r),
            ret_tag: *ret_tag,
        },
        Instr::PoolParallelFor {
            span,
            pool,
            start,
            end,
            chunk,
            func,
            closure,
        } => Instr::PoolParallelFor {
            span: *span,
            pool: r(*pool),
            start: r(*start),
            end: r(*end),
            chunk: r(*chunk),
            func: *func,
            closure: closure.map(r),
        },
        Instr::PoolJoin { span, pool } => Instr::PoolJoin {
            span: *span,
            pool: r(*pool),
        },
        Instr::PoolShutdown { span, pool } => Instr::PoolShutdown {
            span: *span,
            pool: r(*pool),
        },
        Instr::VecNew {
            span,
            dst,
            kind,
            x,
            y,
            z,
            w,
        } => Instr::VecNew {
            span: *span,
            dst: r(*dst),
            kind: *kind,
            x: r(*x),
            y: r(*y),
            z: r(*z),
            w: r(*w),
        },
        Instr::VecSplat {
            span,
            dst,
            kind,
            val,
        } => Instr::VecSplat {
            span: *span,
            dst: r(*dst),
            kind: *kind,
            val: r(*val),
        },
        Instr::VecExtract {
            span,
            dst,
            vec,
            lane,
        } => Instr::VecExtract {
            span: *span,
            dst: r(*dst),
            vec: r(*vec),
            lane: r(*lane),
        },
        Instr::VecInsert {
            span,
            dst,
            vec,
            lane,
            val,
        } => Instr::VecInsert {
            span: *span,
            dst: r(*dst),
            vec: r(*vec),
            lane: *lane,
            val: r(*val),
        },
        Instr::VecArith {
            span,
            dst,
            op,
            kind,
            lhs,
            rhs,
        } => Instr::VecArith {
            span: *span,
            dst: r(*dst),
            op: *op,
            kind: *kind,
            lhs: r(*lhs),
            rhs: r(*rhs),
        },
        Instr::VecUnary { span, dst, op, src } => Instr::VecUnary {
            span: *span,
            dst: r(*dst),
            op: *op,
            src: r(*src),
        },
        Instr::VecDot {
            span,
            dst,
            lhs,
            rhs,
        } => Instr::VecDot {
            span: *span,
            dst: r(*dst),
            lhs: r(*lhs),
            rhs: r(*rhs),
        },
        Instr::ReleaseField { span, obj, field, local, } => Instr::ReleaseField {
            span: *span,
            obj: r(*obj),
            field: *field,
            local: *local,
        },
        Instr::Retain { span, obj, local, } => Instr::Retain {
            span: *span,
            obj: r(*obj),
            local: *local,
        },
        Instr::Release { span, obj, local, } => Instr::Release {
            span: *span,
            obj: r(*obj),
            local: *local,
        },
        Instr::ReleaseAs { span, obj, class, local, } => Instr::ReleaseAs {
            span: *span,
            obj: r(*obj),
            class: *class,
            local: *local,
        },
        Instr::Defer { span, body } => Instr::Defer {
            span: *span,
            body: std::sync::Arc::from(body.iter().map(|i| remap_instr(i, base)).collect::<Vec<_>>()),
        },
        Instr::RunDefers { span, keep } => Instr::RunDefers {
            span: *span,
            keep: *keep,
        },
        Instr::Assert {
            span,
            cond,
            message,
        } => Instr::Assert {
            span: *span,
            cond: r(*cond),
            message: r(*message),
        },
        Instr::Panic { span, message } => Instr::Panic {
            span: *span,
            message: r(*message),
        },
        Instr::StaticLoad { span, dst, slot } => Instr::StaticLoad {
            span: *span,
            dst: r(*dst),
            slot: *slot,
        },
        Instr::TlsLoad { span, dst, slot } => Instr::TlsLoad {
            span: *span,
            dst: r(*dst),
            slot: *slot,
        },
        Instr::InlineAsm(data) => Instr::InlineAsm(Box::new(InlineAsmData {
            span: data.span,
            arch: data.arch.clone(),
            mnemonic: data.mnemonic.clone(),
            implicit_tail: data.implicit_tail,
            operands: data
                .operands
                .iter()
                .map(|op| match op {
                    AsmOperand::Reg {
                        idx,
                        reg,
                        src,
                        out,
                        kind,
                    } => AsmOperand::Reg {
                        idx: r(*idx),
                        reg: *reg,
                        src: r(*src),
                        out: r(*out),
                        kind: *kind,
                    },
                    AsmOperand::Imm { src } => AsmOperand::Imm { src: r(*src) },
                    AsmOperand::Mem { addr } => AsmOperand::Mem { addr: r(*addr) },
                    AsmOperand::Sym { name } => AsmOperand::Sym { name: name.clone() },
                    AsmOperand::Label { name } => AsmOperand::Label { name: name.clone() },
                })
                .collect(),
        })),
        Instr::AsmLabel { span, name } => Instr::AsmLabel {
            span: *span,
            name: name.clone(),
        },
        Instr::StaticStore { span, slot, src } => Instr::StaticStore {
            span: *span,
            slot: *slot,
            src: r(*src),
        },
        Instr::TlsStore { span, slot, src } => Instr::TlsStore {
            span: *span,
            slot: *slot,
            src: r(*src),
        },
    }
}

fn shift_term(term: &Terminator, block_base: BlockId, local_base: Local) -> Terminator {
    let rb = |b: BlockId| block_base + b;
    let rl = |l: Local| local_base + l;
    match term {
        Terminator::Ret(v) => Terminator::Ret(v.iter().map(|l| rl(*l)).collect()),
        Terminator::Br(t) => Terminator::Br(rb(*t)),
        Terminator::BrIf {
            span,
            cond,
            then_bb,
            else_bb,
        } => Terminator::BrIf {
            span: *span,
            cond: rl(*cond),
            then_bb: rb(*then_bb),
            else_bb: rb(*else_bb),
        },
        Terminator::BrErr {
            span,
            err,
            catch_bb,
            catch_bind,
            next_bb,
            depth,
        } => Terminator::BrErr {
            span: *span,
            err: rl(*err),
            catch_bb: rb(*catch_bb),
            catch_bind: rl(*catch_bind),
            next_bb: rb(*next_bb),
            depth: *depth,
        },
        Terminator::Switch {
            span,
            scrut,
            cases,
            default,
        } => Terminator::Switch {
            span: *span,
            scrut: rl(*scrut),
            cases: cases.iter().map(|(p, b)| (p.clone(), rb(*b))).collect(),
            default: rb(*default),
        },
        Terminator::Throw {
            span, src, catch, ..
        } => Terminator::Throw {
            span: *span,
            src: rl(*src),
            catch: catch.map(|(b, l, d)| (rb(b), rl(l), d)),
        },
        Terminator::Rethrow {
            span,
            catch_bb,
            err,
            depth,
        } => Terminator::Rethrow {
            span: *span,
            catch_bb: rb(*catch_bb),
            err: rl(*err),
            depth: *depth,
        },
        Terminator::Unreachable { span } => Terminator::Unreachable { span: *span },
    }
}

fn unique_def_instr(func: &Function, local: Local) -> Option<&Instr> {
    let mut found = None;
    for block in &func.blocks {
        for ins in &block.instrs {
            let mut dsts = Vec::new();
            instr_dsts(ins, &mut dsts);
            if dsts.contains(&local) {
                if found.is_some() {
                    return None;
                }
                found = Some(ins);
            }
        }
    }
    found
}

fn copy_is_mixed(dst: &LirType, src: &LirType) -> bool {
    match (dst, src) {
        (LirType::Obj(_), LirType::Obj(_))
        | (LirType::Str, LirType::Str)
        | (LirType::Array(_), LirType::Array(_))
        | (LirType::Enum(_), LirType::Enum(_))
        | (LirType::Obj(_), LirType::Any)
        | (LirType::Any, LirType::Obj(_))
        | (LirType::Array(_), LirType::Any)
        | (LirType::Any, LirType::Array(_))
        | (LirType::Enum(_), LirType::Any)
        | (LirType::Any, LirType::Enum(_))
        | (LirType::Obj(_), LirType::Null)
        | (LirType::Array(_), LirType::Null)
        | (LirType::Enum(_), LirType::Null)
        | (LirType::Null, LirType::Enum(_)) => false,
        (LirType::Obj(_), _) | (_, LirType::Obj(_)) => true,
        (LirType::Array(_), _) | (_, LirType::Array(_)) => true,
        (LirType::Enum(_), _) | (_, LirType::Enum(_)) => true,
        _ => false,
    }
}

fn is_move_pair(param_ty: &LirType, arg_ty: &LirType) -> bool {
    matches!(
        (param_ty, arg_ty),
        (LirType::Obj(_), LirType::Obj(_))
            | (LirType::Array(_), LirType::Array(_))
            | (LirType::Enum(_), LirType::Enum(_))
    )
}

fn heap_slot_owned_type(
    class_index: &BTreeMap<std::sync::Arc<str>, usize>,
    classes: &[ClassDesc],
    t: &LirType,
) -> bool {
    match t {
        LirType::Obj(name) => match class_index.get(&**name) {
            Some(ci) => !classes[*ci].is_struct,
            None => false,
        },
        LirType::Str | LirType::Array(_) | LirType::Enum(_) | LirType::Closure => true,
        _ => false,
    }
}

struct CalleeLocalFacts {
    def_block: Option<usize>,
    owning: bool,
    explicit: bool,
    escaping: bool,
    defs: u32,
    type_ok: bool,
}

struct CalleeSummary {
    ret_slots: std::sync::Arc<[LirType]>,
    dominators: crate::licm::DominatorTree,
    slot_releasable: Vec<bool>,
    arg_releasable: Vec<bool>,
    local_facts: Vec<CalleeLocalFacts>,
    n_params: usize,
    instr_count: usize,
}

fn build_callee_summary(
    module: &Module,
    callee_fn: &Function,
    known: &BTreeSet<&str>,
    structs: &BTreeSet<&str>,
) -> CalleeSummary {
    let heap = |t: &LirType| {
        matches!(
            t,
            LirType::Obj(_)
                | LirType::Str
                | LirType::Array(_)
                | LirType::Enum(_)
                | LirType::Any
                | LirType::Error
                | LirType::Closure
        )
    };
    let owning = |ins: &Instr, local: Local| match ins {
        Instr::ObjNew { dst, .. }
        | Instr::ArrayNew { dst, .. }
        | Instr::EnumNew { dst, .. }
        | Instr::ClosureNew { dst, .. }
        | Instr::Concat { dst, .. }
        | Instr::ToStr { dst, .. } => *dst == local,
        _ => false,
    };
    let mut local_facts: Vec<CalleeLocalFacts> = callee_fn
        .locals
        .iter()
        .map(|ty| {
            let type_ok = heap(ty)
                && !matches!(ty, LirType::Obj(name) if !known.contains(&**name) || structs.contains(&**name));
            CalleeLocalFacts {
                def_block: None,
                owning: false,
                explicit: false,
                escaping: false,
                defs: 0,
                type_ok,
            }
        })
        .collect();
    let mut instr_count = 0usize;
    let mut reads: Vec<Local> = Vec::new();
    let mut dsts: Vec<Local> = Vec::new();
    for (bi, block) in callee_fn.blocks.iter().enumerate() {
        for ins in &block.instrs {
            instr_count += 1;
            if let Instr::Release { obj, .. } = ins {
                if let Some(f) = local_facts.get_mut(*obj as usize) {
                    f.explicit = true;
                }
            }
            reads.clear();
            crate::opt::instr_reads(ins, &mut reads);
            let exempt = matches!(
                ins,
                Instr::SetField { .. }
                    | Instr::SetFieldByName { .. }
                    | Instr::ArraySet { .. }
                    | Instr::ArrayPush { .. }
                    | Instr::GetField { .. }
                    | Instr::GetFieldByName { .. }
                    | Instr::ArrayGet { .. }
                    | Instr::ArrayLen { .. }
                    | Instr::ArrayPop { .. }
            );
            if !exempt {
                for &l in &reads {
                    if let Some(f) = local_facts.get_mut(l as usize) {
                        f.escaping = true;
                    }
                }
            }
            dsts.clear();
            crate::opt::instr_dsts(ins, &mut dsts);
            for &l in &dsts {
                if let Some(f) = local_facts.get_mut(l as usize) {
                    f.defs += 1;
                    f.def_block = Some(bi);
                    f.owning = owning(ins, l);
                }
            }
        }
    }
    let slot_releasable = (0..callee_fn.params.len())
        .map(|p| {
            slot_releasable(callee_fn, p as Local, &|t: &LirType| {
                heap_slot_owned_type(&module.class_index, &module.classes, t)
            })
        })
        .collect();
    let arg_releasable = (0..callee_fn.params.len())
        .map(|p| arg_releasable(module, callee_fn, p as Local))
        .collect();
    CalleeSummary {
        ret_slots: crate::instr::flat_sig(&callee_fn.ret),
        dominators: crate::licm::compute_dominators(callee_fn),
        slot_releasable,
        arg_releasable,
        local_facts,
        n_params: callee_fn.params.len(),
        instr_count,
    }
}

fn inlined_ret_releases(
    summary: &CalleeSummary,
    ret_bb: usize,
    rets: &[Local],
) -> Vec<Local> {
    let mut out = Vec::new();
    for (li, f) in summary.local_facts.iter().enumerate() {
        let l = li as Local;
        if li < summary.n_params || rets.contains(&l) || !f.type_ok {
            continue;
        }
        if f.escaping || f.explicit || f.defs != 1 || !f.owning {
            continue;
        }
        if let Some(db) = f.def_block {
            if summary.dominators.dominates(db, ret_bb) {
                out.push(l);
            }
        }
    }
    out
}

fn slot_releasable(
    callee_fn: &Function,
    param: Local,
    heap_owned: &impl Fn(&LirType) -> bool,
) -> bool {
    if !heap_owned(
        callee_fn
            .params
            .get(param as usize)
            .unwrap_or(&LirType::Any),
    ) {
        return false;
    }
    for block in &callee_fn.blocks {
        for ins in &block.instrs {
            match ins {
                Instr::Call(_)
                | Instr::ThreadSpawn { .. }
                | Instr::PoolSubmit { .. }
                | Instr::PoolParallelFor { .. } => return false,
                _ => {}
            }
            let mut dsts = Vec::new();
            crate::opt::instr_dsts(ins, &mut dsts);
            if dsts.contains(&param) {
                return false;
            }
            match ins {
                Instr::Copy { src, .. } | Instr::Cast { src, .. } if *src == param => {
                    return false;
                }
                // Interior pointers and weak references can outlive the slot's
                // +1, so a slot release could strand them. Stay conservative.
                Instr::AddrOf { src, .. } if *src == param => {
                    return false;
                }
                Instr::GenRefOf { obj, .. } | Instr::GenRefInvalidate { obj, .. }
                    if *obj == param =>
                {
                    return false;
                }
                Instr::GenRefGet { gref, .. } if *gref == param => {
                    return false;
                }
                Instr::Retain { obj, .. }
                | Instr::Release { obj, .. }
                | Instr::ReleaseAs { obj, .. }
                    if *obj == param =>
                {
                    return false;
                }
                Instr::Defer { body, .. } => {
                    for nested in body.iter() {
                        let mut reads = Vec::new();
                        crate::opt::instr_reads(nested, &mut reads);
                        if reads.contains(&param) {
                            return false;
                        }
                        let mut dsts = Vec::new();
                        crate::opt::instr_dsts(nested, &mut dsts);
                        if dsts.contains(&param) {
                            return false;
                        }
                    }
                }
                _ => {}
            }
        }
        let mut reads = Vec::new();
        crate::opt::term_reads(&block.term, &mut reads);
        if reads.contains(&param) {
            return false;
        }
    }
    true
}

fn arg_releasable(module: &Module, callee_fn: &Function, param: Local) -> bool {
    // Weaker than slot_releasable: the continuation keeps the move-back, so
    // the release pairs with it even when the callee calls out, copies the
    // slot, or returns it. A moved-out slot makes the move-back retain, which
    // the release then balances. Only redefinition, explicit ARC ops,
    // interior pointers, and deferred touches are forbidden.
    for block in &callee_fn.blocks {
        for ins in &block.instrs {
            // A call that consumes the reference (explicit release builtins,
            // or a callee that may consume) would leave the move-back
            // retaining freed memory.
            if let Instr::Call(call) = ins { let target = &call.target; let args = &call.args; 
                if args.contains(&param) {
                    match target {
                        CallTarget::Builtin(n) if crate::temp_sweep::consuming_builtin(n) => {
                            return false;
                        }
                        CallTarget::Fn(id)
                            if crate::temp_sweep::callee_may_consume(module, *id) =>
                        {
                            return false;
                        }
                        _ => {}
                    }
                }
            }
            let mut dsts = Vec::new();
            crate::opt::instr_dsts(ins, &mut dsts);
            if dsts.contains(&param) {
                return false;
            }
            if let Instr::Call(call) = ins && let Some(e) = &call.err { 
                if *e == param {
                    return false;
                }
            }
            match ins {
                Instr::Retain { obj, .. }
                | Instr::Release { obj, .. }
                | Instr::ReleaseAs { obj, .. }
                    if *obj == param =>
                {
                    return false;
                }
                Instr::AddrOf { src, .. } if *src == param => {
                    return false;
                }
                Instr::GenRefOf { obj, .. } | Instr::GenRefInvalidate { obj, .. }
                    if *obj == param =>
                {
                    return false;
                }
                Instr::GenRefGet { gref, .. } if *gref == param => {
                    return false;
                }
                Instr::Defer { body, .. } => {
                    for nested in body.iter() {
                        let mut reads = Vec::new();
                        crate::opt::instr_reads(nested, &mut reads);
                        if reads.contains(&param) {
                            return false;
                        }
                        let mut dsts = Vec::new();
                        crate::opt::instr_dsts(nested, &mut dsts);
                        if dsts.contains(&param) {
                            return false;
                        }
                    }
                }
                _ => {}
            }
        }
        if let Terminator::BrErr { catch_bind, .. } = &block.term {
            if *catch_bind == param {
                return false;
            }
        }
    }
    true
}

fn two_mut_functions(functions: &mut [Function], a: usize, b: usize) -> (&mut Function, &Function) {
    if a < b {
        let (lo, hi) = functions.split_at_mut(b);
        (&mut lo[a], &hi[0])
    } else {
        let (lo, hi) = functions.split_at_mut(a);
        (&mut hi[0], &lo[b])
    }
}

fn splice_call(
    module: &mut Module,
    caller: usize,
    bi: usize,
    ii: usize,
    callee: usize,
    dsts: &[Local],
    args: &[Local],
    summary: &CalleeSummary,
) {
    // Disjoint borrows below require distinct indices; the sole caller excludes self-calls.
    if caller == callee {
        return;
    }
    let mut release_args: Vec<(usize, Local)> = Vec::new();
    let mut release_slots: Vec<usize> = Vec::new();
    {
        let caller_view = &module.functions[caller];
        let callee_view = &module.functions[callee];
        let caller_nparams = caller_view.params.len();
        // Same-block reads before the call do not count as later uses, except Defer bodies.
        let mut arg_facts: BTreeMap<Local, (u32, Option<(usize, usize)>, u32)> = BTreeMap::new();
        for a in args {
            arg_facts.entry(*a).or_insert((0, None, 0));
        }
        {
            let mut reads: Vec<Local> = Vec::new();
            let mut written: Vec<Local> = Vec::new();
            for (b, block) in caller_view.blocks.iter().enumerate() {
                for (j, ins) in block.instrs.iter().enumerate() {
                    if b == bi && j == ii {
                        continue;
                    }
                    if b == bi && j < ii && !matches!(ins, Instr::Defer { .. }) {
                        written.clear();
                        crate::opt::instr_dsts(ins, &mut written);
                        for (a, f) in arg_facts.iter_mut() {
                            if written.contains(a) {
                                f.0 += 1;
                                f.1 = Some((b, j));
                            }
                        }
                        continue;
                    }
                    reads.clear();
                    crate::opt::instr_reads(ins, &mut reads);
                    written.clear();
                    crate::opt::instr_dsts(ins, &mut written);
                    for (a, f) in arg_facts.iter_mut() {
                        if reads.contains(a) {
                            f.2 += 1;
                        }
                        if written.contains(a) {
                            f.0 += 1;
                            f.1 = Some((b, j));
                        }
                    }
                }
                reads.clear();
                crate::opt::term_reads(&block.term, &mut reads);
                for (a, f) in arg_facts.iter_mut() {
                    if reads.contains(a) {
                        f.2 += 1;
                    }
                }
            }
        }
        for (p, a) in args.iter().enumerate() {
            let param_ty = callee_view.params.get(p).cloned().unwrap_or(LirType::Any);
            let arg_ty = caller_view
                .locals
                .get(*a as usize)
                .cloned()
                .unwrap_or(LirType::Any);
            let arg_is_param = (*a as usize) < caller_nparams;
            let arg_heap_slot_owned =
                heap_slot_owned_type(&module.class_index, &module.classes, &arg_ty);
            if arg_is_param && arg_heap_slot_owned && !dsts.contains(a) {
                let aliases_ret = match (&arg_ty, &callee_view.ret) {
                    (LirType::Obj(x), LirType::Obj(y)) => x == y,
                    (LirType::Str, LirType::Str) => true,
                    (LirType::Array(x), LirType::Array(y)) => x == y,
                    (LirType::Enum(x), LirType::Enum(y)) => x == y,
                    (LirType::Closure, LirType::Closure) => true,
                    _ => false,
                };
                if !aliases_ret
                    && summary.slot_releasable.get(p).copied().unwrap_or(false)
                {
                    release_slots.push(p);
                    continue;
                }
            }
            if !is_move_pair(&param_ty, &arg_ty) || dsts.contains(a) {
                continue;
            }
            let aliases_ret = match (&arg_ty, &callee_view.ret) {
                (LirType::Obj(x), LirType::Obj(y)) => x == y,
                (LirType::Str, LirType::Str) => true,
                (LirType::Array(x), LirType::Array(y)) => x == y,
                (LirType::Enum(x), LirType::Enum(y)) => x == y,
                (LirType::Closure, LirType::Closure) => true,
                _ => false,
            };
            if aliases_ret {
                continue;
            }
            let (defs, def_pos, later_uses) =
                arg_facts.get(a).copied().unwrap_or((0, None, 0));
            if defs != 1 || later_uses != 0 {
                continue;
            }
            let Some((db, dj)) = def_pos else { continue };
            let ins = &caller_view.blocks[db].instrs[dj];
            if db != bi {
                continue;
            }
            // Field and array reads produce an owned temporary that the
            // inliner's move-back makes invisible to the caller's temporary
            // sweep, so the continuation releases it. The same holds for a
            // fresh constructor temporary forwarded into an inlined call
            // (typically an `init` that stores it): the move-back restores it
            // and the release balances the constructor reference. The release
            // does not block stack promotion: the escape pass strips releases
            // of promoted locals. Constructor temps additionally require the
            // callee to leave the reference intact (no redefinition, ARC
            // ops, interior pointers, or deferred touches).
            // The temporary may already be a Copy of the value-producing
            // instruction (an earlier inlining restores its return slot by
            // copying). Follow that alias chain so a receiver taken from a
            // field or a freshly constructed value is still recognised.
            let mut root_ins = ins;
            if matches!(ins, Instr::Copy { .. } | Instr::Cast { .. }) {
                if let Some(root) = crate::temp_sweep::alias_root(caller_view, *a) {
                    if let Some(ri) = unique_def_instr(caller_view, root) {
                        root_ins = ri;
                    }
                }
            }
            let field_temp = matches!(
                root_ins,
                Instr::GetField { .. } | Instr::GetFieldByName { .. } | Instr::ArrayGet { .. }
            );
            let constructed = matches!(
                root_ins,
                Instr::ObjNew { .. }
                    | Instr::ArrayNew { .. }
                    | Instr::EnumNew { .. }
                    | Instr::ClosureNew { .. }
                    | Instr::Concat { .. }
                    | Instr::ToStr { .. }
            );
            if field_temp
                || (constructed && summary.arg_releasable.get(p).copied().unwrap_or(false))
            {
                release_args.push((p, *a));
            }
        }
    }
    let (caller_fn, callee_fn) = two_mut_functions(&mut module.functions, caller, callee);
    let base = caller_fn.locals.len() as Local;
    for ty in &callee_fn.locals {
        caller_fn.locals.push(ty.clone());
    }
    let slots: &[LirType] = &summary.ret_slots;
    let mut res: Vec<Local> = Vec::new();
    if !dsts.is_empty() {
        for ty in slots {
            let r = caller_fn.locals.len() as Local;
            caller_fn.locals.push(ty.clone());
            res.push(r);
        }
    }
    let mut tail = caller_fn.blocks[bi].instrs.split_off(ii);
    let call_span = tail.first().map(|ins| ins.span()).unwrap_or(UNKNOWN_SPAN);
    tail.remove(0);
    let orig_term = std::mem::replace(
        &mut caller_fn.blocks[bi].term,
        Terminator::Unreachable {
            span: UNKNOWN_SPAN,
        },
    );
    let cont_id = caller_fn.blocks.len();
    let mut cont_instrs = Vec::new();
    let mut restore: Vec<(Local, Local)> = Vec::new();
    for (p, a) in args.iter().enumerate() {
        let param_ty = callee_fn.params.get(p).cloned().unwrap_or(LirType::Any);
        let arg_ty = caller_fn
            .locals
            .get(*a as usize)
            .cloned()
            .unwrap_or(LirType::Any);
        if !is_move_pair(&param_ty, &arg_ty) || dsts.contains(a) {
            continue;
        }
        if release_slots.contains(&p) {
            continue;
        }
        restore.push((*a, base + p as Local));
    }
    // Move-backs restore caller ownership moved into param slots. Dropping
    // them leaks (arg stays unowned); replacing them with Retain double-frees.
    for (a, p) in &restore {
        cont_instrs.push(Instr::Copy {
            span: call_span,
            dst: *a,
            src: *p,
        });
    }
    for p in &release_slots {
        cont_instrs.push(Instr::Release {
            span: call_span,
            obj: base + *p as Local, local: false,
        });
    }
    for (_, a) in &release_args {
        cont_instrs.push(Instr::Release {
            span: call_span,
            obj: *a, local: false,
        });
    }
    for (d, r) in dsts.iter().zip(res.iter()) {
        cont_instrs.push(Instr::Copy {
            span: call_span,
            dst: *d,
            src: *r,
        });
    }
    cont_instrs.extend(tail);
    caller_fn.blocks.push(Block {
        instrs: cont_instrs,
        term: orig_term,
    });
    for (p, a) in args.iter().enumerate() {
        caller_fn.blocks[bi].instrs.push(Instr::Copy {
            span: call_span,
            dst: base + p as Local,
            src: *a,
        });
    }
    let entry_id = caller_fn.blocks.len();
    caller_fn.blocks[bi].term = Terminator::Br(entry_id);
    for (cbi, cb) in callee_fn.blocks.iter().enumerate() {
        let mut instrs: Vec<Instr> = cb.instrs.iter().map(|ins| remap_instr(ins, base)).collect();
        let term = match &cb.term {
            Terminator::Ret(v) => {
                for (r, val) in res.iter().zip(v.iter()) {
                    instrs.push(Instr::Copy {
                        span: call_span,
                        dst: *r,
                        src: remap_local(base, *val),
                    });
                }
                for local in inlined_ret_releases(summary, cbi, v) {
                    instrs.push(Instr::Release {
                        span: call_span,
                        obj: base + local, local: false,
                    });
                }
                Terminator::Br(cont_id)
            }
            _ => shift_term(&cb.term, entry_id, base),
        };
        caller_fn.blocks.push(Block { instrs, term });
    }
}

const INLINE_GROWTH_BUDGET: usize = 4096;

pub fn inline_call_sites(module: &mut Module) -> bool {
    let candidates: BTreeSet<usize> = (0..module.functions.len())
        .filter(|i| is_inline_candidate(&module.functions[*i]))
        .collect();
    if candidates.is_empty() {
        return false;
    }
    let known_classes: BTreeSet<&str> = module.class_index.keys().map(|k| &**k).collect();
    let struct_classes: BTreeSet<&str> = module
        .classes
        .iter()
        .filter(|c| c.is_struct)
        .map(|c| &*c.name)
        .collect();
    let summaries: BTreeMap<usize, CalleeSummary> = candidates
        .iter()
        .map(|i| {
            (
                *i,
                build_callee_summary(
                    module,
                    &module.functions[*i],
                    &known_classes,
                    &struct_classes,
                ),
            )
        })
        .collect();
    let mut changed = false;
    let mut inline_growth: usize = 0;
    let mut fi = 0;
    while fi < module.functions.len() {
        if candidates.contains(&fi) {
            fi += 1;
            continue;
        }
        let mut bi = 0;
        while bi < module.functions[fi].blocks.len() {
            let mut ii = 0;
            while ii < module.functions[fi].blocks[bi].instrs.len() {
                let site = match &module.functions[fi].blocks[bi].instrs[ii] {
                    Instr::Call(call) if call.err.is_none() => { let dsts = &call.dsts; let target = &call.target; let args = &call.args;
                        let callee = match target {
                            CallTarget::Fn(id) => Some(*id),
                            CallTarget::Method { method, .. } => Some(*method),
                            _ => None,
                        };
                        match callee {
                            Some(id)
                                if id != fi
                                    && id < module.functions.len()
                                    && candidates.contains(&id)
                                    && args.len() == module.functions[id].params.len()
                                    && summaries.get(&id).is_some_and(|s| {
                                        dsts.is_empty() || dsts.len() == s.ret_slots.len()
                                    }) =>
                            {
                                Some((id, dsts.clone(), args.clone()))
                            }
                            _ => None,
                        }
                    }
                    _ => None,
                };
                match site {
                    Some((callee, dsts, args)) => {
                        let callee_params = &module.functions[callee].params;
                        let caller_locals = &module.functions[fi].locals;
                        let mut seen: BTreeSet<Local> = BTreeSet::new();
                        let mut aliased = false;
                        for (p, a) in args.iter().enumerate() {
                            let pt = callee_params.get(p).cloned().unwrap_or(LirType::Any);
                            let at = caller_locals
                                .get(*a as usize)
                                .cloned()
                                .unwrap_or(LirType::Any);
                            if !is_move_pair(&pt, &at) {
                                continue;
                            }
                            // Same local twice would double-own one reference.
                            if !seen.insert(*a) {
                                aliased = true;
                                break;
                            }
                        }
                        if aliased {
                            ii += 1;
                            continue;
                        }
                        // Splicing copies every argument into its parameter
                        // slot (and every return value into its result slot).
                        // A pair the subset validators reject as a mixed copy
                        // must stay a real call, where the argument local
                        // keeps its own type.
                        let callee_fn = &module.functions[callee];
                        let mut mixed = args.iter().enumerate().any(|(p, a)| {
                            let pt = callee_params.get(p).cloned().unwrap_or(LirType::Any);
                            let at = caller_locals
                                .get(*a as usize)
                                .cloned()
                                .unwrap_or(LirType::Any);
                            copy_is_mixed(&pt, &at)
                        });
                        if !mixed && !dsts.is_empty() {
                            let ret_slots = &summaries[&callee].ret_slots;
                            mixed = callee_fn.blocks.iter().any(|b| {
                                matches!(&b.term, Terminator::Ret(vals) if vals.iter().zip(ret_slots.iter()).any(|(v, slot)| {
                                    let vt = callee_fn.locals.get(*v as usize).cloned().unwrap_or(LirType::Any);
                                    copy_is_mixed(slot, &vt)
                                }))
                            });
                        }
                        if mixed {
                            ii += 1;
                            continue;
                        }
                        let summary = &summaries[&callee];
                        inline_growth += summary.instr_count;
                        splice_call(module, fi, bi, ii, callee, &dsts, &args, summary);
                        changed = true;
                    }
                    None => ii += 1,
                }
            }
            bi += 1;
        }
        fi += 1;
    }
    // Budget is advisory this round: growth is counted, decisions are unchanged.
    let _ = (inline_growth, INLINE_GROWTH_BUDGET);
    changed
}

pub fn eliminate_dead_functions(module: &mut Module, entry: &str, is_library: bool) {
    crate::reach::shake_module(module, entry, is_library);
}

fn eliminate_dead_functions_multi(module: &mut Module, entries: &[&str], is_library: bool) {
    crate::reach::shake_module_multi(module, entries, is_library);
}

#[cfg(test)]
mod dce_tests {
    use super::*;

    fn func(name: &str, calls: &[usize]) -> Function {
        let instrs: Vec<Instr> = calls
            .iter()
            .map(|id| Instr::Call(Box::new(CallData {
                span: UNKNOWN_SPAN,
                dsts: vec![],
                err: None,
                target: CallTarget::Fn(*id),
                args: Vec::new(),
            })))
            .collect();
        Function {
            name: name.into(),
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
            locals: Vec::new(),
            blocks: vec![Block {
                instrs,
                term: Terminator::Ret(vec![]),
            }],
        }
    }

    fn indexed(functions: Vec<Function>) -> Module {
        let mut module = Module {
            functions,
            ..Default::default()
        };
        module.fn_index.clear();
        for (i, f) in module.functions.iter().enumerate() {
            module.fn_index.insert(f.name.clone(), i);
        }
        module
    }

    fn names(module: &Module) -> Vec<String> {
        module.functions.iter().map(|f| f.name.to_string()).collect()
    }

    #[test]
    fn keeps_transitive_chain_drops_orphan() {
        let mut module = indexed(vec![
            func("Main", &[1]),
            func("A", &[2]),
            func("B", &[]),
            func("orphan", &[]),
        ]);
        eliminate_dead_functions(&mut module, "Main", false);
        assert_eq!(names(&module), vec!["Main", "A", "B"]);
        assert_eq!(module.fn_index.get("B"), Some(&2));
    }

    #[test]
    fn drops_unreferenced_class_roots() {
        // No instruction references K: its method, deinit, and dtor are dead.
        let mut module = indexed(vec![
            func("Main", &[]),
            func("hidden", &[]),
            func("kd", &[]),
        ]);
        module.class_index.insert("K".into(), 0);
        module.classes.push(ClassDesc {
            name: "K".into(),
            type_params: Vec::new(),
            is_struct: false,
            fields: Vec::new(),
            field_index: BTreeMap::new(),
            methods: BTreeMap::from([(
                "m".into(),
                MethodRef {
                    id: 1,
                    private: false,
                    owner: "K".into(),
                },
            )]),
            deinit: Some(2),
            dtor: Some(2),
            ifaces: Vec::new(),
            parent: None,
        });
        eliminate_dead_functions(&mut module, "Main", false);
        assert_eq!(names(&module), vec!["Main"]);
        assert!(module.classes[0].methods.is_empty());
        assert_eq!(module.classes[0].deinit, None);
        assert_eq!(module.classes[0].dtor, None);
    }

    fn obj_user(class: usize) -> Function {
        Function {
            name: "Main".into(),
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
            locals: vec![LirType::Obj("K".into())],
            blocks: vec![Block {
                instrs: vec![
                    Instr::ObjNew {
                        span: UNKNOWN_SPAN,
                        dst: 0,
                        class,
                        instance_size: 8,
                    },
                    Instr::Call(Box::new(CallData {
                        span: UNKNOWN_SPAN,
                        dsts: vec![],
                        err: None,
                        target: CallTarget::Dyn {
                            obj: 0,
                            method: "m".into(),
                        },
                        args: Vec::new(),
                    })),
                ],
                term: Terminator::Ret(vec![]),
            }],
        }
    }

    #[test]
    fn keeps_referenced_type_dtors_and_dyn_methods() {
        // Main instantiates K and dynamically calls `m`: dtor, deinit, and
        // `m` survive, the never-called `other` does not.
        let mut module = indexed(vec![
            obj_user(0),
            func("K.m", &[]),
            func("K.other", &[]),
            func("K.deinit", &[]),
            func("K.dtor", &[]),
        ]);
        module.class_index.insert("K".into(), 0);
        module.classes.push(ClassDesc {
            name: "K".into(),
            type_params: Vec::new(),
            is_struct: false,
            fields: Vec::new(),
            field_index: BTreeMap::new(),
            methods: BTreeMap::from([
                (
                    "m".into(),
                    MethodRef {
                        id: 1,
                        private: false,
                        owner: "K".into(),
                    },
                ),
                (
                    "other".into(),
                    MethodRef {
                        id: 2,
                        private: false,
                        owner: "K".into(),
                    },
                ),
            ]),
            deinit: Some(3),
            dtor: Some(4),
            ifaces: Vec::new(),
            parent: None,
        });
        eliminate_dead_functions(&mut module, "Main", false);
        assert_eq!(names(&module), vec!["Main", "K.m", "K.deinit", "K.dtor"]);
        assert_eq!(module.classes[0].methods.len(), 1);
        assert!(module.classes[0].dtor.is_some());
    }

    #[test]
    fn keeps_implicit_roots_and_library() {
        // K is never referenced, so its method no longer roots `hidden`.
        let mut module = indexed(vec![func("Main", &[]), func("hidden", &[])]);
        module.classes.push(ClassDesc {
            name: "K".into(),
            type_params: Vec::new(),
            is_struct: false,
            fields: Vec::new(),
            field_index: BTreeMap::new(),
            methods: BTreeMap::from([(
                "m".into(),
                MethodRef {
                    id: 1,
                    private: false,
                    owner: "C".into(),
                },
            )]),
            deinit: None,
            dtor: None,
            ifaces: Vec::new(),
            parent: None,
        });
        eliminate_dead_functions(&mut module, "Main", false);
        assert_eq!(names(&module), vec!["Main"]);
        assert!(module.classes[0].methods.is_empty());
        let mut module = indexed(vec![func("Main", &[]), func("hidden", &[])]);
        module.functions[0].is_pub = true;
        eliminate_dead_functions(&mut module, "Main", true);
        assert_eq!(names(&module), vec!["Main"]);
        let mut module = indexed(vec![func("Main", &[]), func("hidden", &[])]);
        eliminate_dead_functions(&mut module, "Missing", false);
        assert_eq!(names(&module).len(), 2);
    }
}

pub fn single_exit_in_place(func: &mut Function) -> bool {
    // One return site keeps backend owned-set tracking complete; extra
    // returns lowered earlier would otherwise release an incomplete set.
    let ret_blocks: Vec<usize> = func
        .blocks
        .iter()
        .enumerate()
        .filter(|(_, b)| matches!(b.term, Terminator::Ret(_)))
        .map(|(i, _)| i)
        .collect();
    if ret_blocks.len() < 2 {
        return false;
    }
    let width = match &func.blocks[ret_blocks[0]].term {
        Terminator::Ret(v) => v.len(),
        _ => 0,
    };
    if ret_blocks.iter().any(|&bi| match &func.blocks[bi].term {
        Terminator::Ret(v) => v.len() != width,
        _ => true,
    }) {
        return false;
    }
    let mut ret_vals: Vec<Local> = Vec::new();
    for &bi in &ret_blocks {
        if let Terminator::Ret(v) = &func.blocks[bi].term {
            ret_vals.extend(v.iter().copied());
        }
    }
    let sig = crate::instr::flat_sig(&func.ret);
    let mut slots: Vec<Local> = Vec::new();
    if width > 0 {
        for (i, val) in ret_vals[..width].iter().enumerate() {
            let ty = match sig.get(i).cloned() {
                Some(t) if !matches!(t, LirType::Any) => t,
                _ => {
                    let vt = func
                        .locals
                        .get(*val as usize)
                        .cloned()
                        .unwrap_or(LirType::Any);
                    if matches!(vt, LirType::Null) {
                        LirType::Any
                    } else {
                        vt
                    }
                }
            };
            func.locals.push(ty);
            slots.push(func.locals.len() as Local - 1);
        }
    }
    let exit_id = func.blocks.len();
    for (idx, &bi) in ret_blocks.iter().enumerate() {
        for (s, val) in slots
            .iter()
            .zip(ret_vals[idx * width..(idx + 1) * width].iter())
        {
            func.blocks[bi].instrs.push(Instr::Copy {
                span: UNKNOWN_SPAN,
                dst: *s,
                src: *val,
            });
        }
        func.blocks[bi].term = Terminator::Br(exit_id);
    }
    func.blocks.push(Block {
        instrs: Vec::new(),
        term: Terminator::Ret(slots),
    });
    true
}

pub fn single_exit(func: &Function) -> Cow<'_, Function> {
    let ret_count = func
        .blocks
        .iter()
        .filter(|b| matches!(b.term, Terminator::Ret(_)))
        .count();
    if ret_count < 2 {
        return Cow::Borrowed(func);
    }
    let mut widths = func
        .blocks
        .iter()
        .filter_map(|b| match &b.term {
            Terminator::Ret(v) => Some(v.len()),
            _ => None,
        });
    let Some(width) = widths.next() else {
        return Cow::Borrowed(func);
    };
    if widths.any(|w| w != width) {
        return Cow::Borrowed(func);
    }
    let mut out = func.clone();
    if single_exit_in_place(&mut out) {
        Cow::Owned(out)
    } else {
        Cow::Borrowed(func)
    }
}

#[cfg(test)]
mod single_exit_tests {
    use super::*;

    fn retty(name: &str, rets: Vec<Vec<Local>>) -> Function {
        let mut f = Function {
            name: name.into(),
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
            locals: vec![LirType::I64, LirType::I64],
            blocks: Vec::new(),
        };
        for r in rets {
            f.blocks.push(Block {
                instrs: Vec::new(),
                term: Terminator::Ret(r),
            });
        }
        f
    }

    #[test]
    fn merges_two_returns() {
        let f = retty("F", vec![vec![0], vec![1]]);
        let out = single_exit(&f);
        let rets = out
            .blocks
            .iter()
            .filter(|b| matches!(b.term, Terminator::Ret(_)))
            .count();
        assert_eq!(rets, 1);
        assert!(matches!(
            out.blocks.last().unwrap().term,
            Terminator::Ret(_)
        ));
        assert!(
            out.blocks
                .iter()
                .take(2)
                .all(|b| matches!(b.term, Terminator::Br(2)))
        );
        assert!(out.blocks.iter().take(2).all(|b| b.instrs.len() == 1));
    }

    #[test]
    fn single_return_unchanged() {
        let f = retty("F", vec![vec![0]]);
        let out = single_exit(&f);
        assert_eq!(out.blocks.len(), f.blocks.len());
    }

    #[test]
    fn in_place_merges_and_leaves_single_return() {
        let mut f = retty("F", vec![vec![0], vec![1]]);
        assert!(single_exit_in_place(&mut f));
        let rets = f
            .blocks
            .iter()
            .filter(|b| matches!(b.term, Terminator::Ret(_)))
            .count();
        assert_eq!(rets, 1);
        let mut g = retty("G", vec![vec![0]]);
        assert!(!single_exit_in_place(&mut g));
        assert_eq!(g.blocks.len(), 1);
        assert!(matches!(g.blocks[0].term, Terminator::Ret(_)));
        assert!(g.blocks[0].instrs.is_empty());
    }
}

pub fn rpo_order(func: &Function) -> Vec<BlockId> {
    // Backends track ownership flow-insensitively, so blocks must lower in
    // execution order. Numeric order breaks on backward control edges.
    let n = func.blocks.len();
    let mut pushed = vec![false; n];
    let mut seen = vec![false; n];
    let mut post = Vec::with_capacity(n);
    let mut stack = Vec::new();
    if n > 0 {
        pushed[0] = true;
        stack.push((0usize, false));
    }
    while let Some((b, expanded)) = stack.pop() {
        if b >= n || seen[b] {
            continue;
        }
        if expanded {
            seen[b] = true;
            post.push(b);
            continue;
        }
        stack.push((b, true));
        for t in term_targets(&func.blocks[b].term) {
            if t < n && !pushed[t] {
                pushed[t] = true;
                stack.push((t, false));
            }
        }
    }
    post.reverse();
    for (i, s) in seen.iter().enumerate() {
        if !s {
            post.push(i);
        }
    }
    post
}

#[cfg(test)]
mod rpo_tests {
    use super::*;

    fn branched() -> Function {
        let block = |term| Block {
            instrs: Vec::new(),
            term,
        };
        Function {
            name: "F".into(),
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
            locals: Vec::new(),
            blocks: vec![
                block(Terminator::Br(2)),
                block(Terminator::Ret(vec![])),
                block(Terminator::BrIf {
                    span: UNKNOWN_SPAN,
                    cond: 0,
                    then_bb: 3,
                    else_bb: 1,
                }),
                block(Terminator::Br(1)),
            ],
        }
    }

    fn loopy() -> Function {
        let block = |term| Block {
            instrs: Vec::new(),
            term,
        };
        Function {
            name: "G".into(),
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
            locals: Vec::new(),
            blocks: vec![
                block(Terminator::Br(1)),
                block(Terminator::BrIf {
                    span: UNKNOWN_SPAN,
                    cond: 0,
                    then_bb: 1,
                    else_bb: 2,
                }),
                block(Terminator::Ret(vec![])),
            ],
        }
    }

    #[test]
    fn terminates_on_cycles() {
        let order = rpo_order(&loopy());
        assert_eq!(order.len(), 3);
        assert_eq!(order[0], 0);
    }

    #[test]
    fn respects_control_flow() {
        let order = rpo_order(&branched());
        assert_eq!(order[0], 0);
        let pos = |b: usize| order.iter().position(|x| *x == b).unwrap();
        assert!(pos(2) < pos(1));
        assert!(pos(2) < pos(3));
        assert!(pos(3) < pos(1));
        assert_eq!(order.len(), 4);
    }
}

pub fn optimize_lir_parallel(
    module: &mut Module,
    opt_level: u8,
    entry: &str,
    jobs: usize,
) -> OptTimings {
    optimize_lir_parallel_with_perf_scan(module, opt_level, entry, jobs, true)
}

pub fn optimize_lir_parallel_with_perf_scan(
    module: &mut Module,
    opt_level: u8,
    entry: &str,
    jobs: usize,
    perf_scan: bool,
) -> OptTimings {
    if jobs <= 1 {
        return optimize_lir_timed_with_perf_scan(module, opt_level, entry, perf_scan);
    }
    crate::parallel::with_pool(jobs, || {
        optimize_lir_impl_parallel(module, opt_level, entry, false, perf_scan)
    })
}

pub fn optimize_lir_lib_parallel(module: &mut Module, opt_level: u8, jobs: usize) -> OptTimings {
    if jobs <= 1 {
        return optimize_lir_lib_timed(module, opt_level);
    }
    crate::parallel::with_pool(jobs, || {
        optimize_lir_impl_parallel(module, opt_level, "", true, false)
    })
}

fn optimize_lir_impl_parallel(
    module: &mut Module,
    opt_level: u8,
    entry: &str,
    is_library: bool,
    perf_scan: bool,
) -> OptTimings {
    use rayon::prelude::*;
    let mut t = OptTimings::default();
    let mut step = stamp();
    crate::reach::shake_module(module, entry, is_library);
    t.deadfn += step.elapsed();
    if opt_level == 0 {
        return t;
    }
    step = stamp();
    inline_call_sites(module);
    t.inline = step.elapsed();
    step = stamp();
    let escape_blocked = crate::escape::blocked_classes(module);
    for fi in 0..module.functions.len() {
        crate::escape::optimize_stack_allocations_with_blocked(module, fi, &escape_blocked);
    }
    t.escape = step.elapsed();
    step = stamp();
    for fi in 0..module.functions.len() {
        crate::sroa::scalar_replace_aggregates(module, fi);
    }
    t.sroa = step.elapsed();
    let facts_cache: Vec<Mutex<Option<crate::licm::CfgFacts>>> = (0..module.functions.len())
        .map(|_| Mutex::new(None))
        .collect();
    step = stamp();
    let acc_out: Vec<(
        Option<(std::sync::Arc<str>, crate::perflint::ReceiptKind, diagnostics::Span)>,
        Option<crate::perflint::MissedReduction>,
    )> = module
        .functions
        .par_iter_mut()
        .enumerate()
        .map(|(fi, f)| {
            let (action, _, span, missed) = {
                let mut slot = facts_cache[fi].lock().unwrap_or_else(|e| e.into_inner());
                let facts = crate::licm::CfgFacts::ensure(&mut slot, f);
                crate::accum::accumulate_interchange_tracked_with_dom(f, facts.dom())
            };
            let kind = match (action, span) {
                (crate::accum::AccumAction::V1, Some(span)) => {
                    Some((crate::perflint::ReceiptKind::AccumV1, span))
                }
                (crate::accum::AccumAction::Peel, Some(span)) => {
                    Some((crate::perflint::ReceiptKind::AccumPeel, span))
                }
                _ => None,
            };
            let receipt = kind.map(|(kind, span)| (f.name.clone(), kind, span));
            let missed =
                missed.map(
                    |(reason, span, inner_trip, alloc)| crate::perflint::MissedReduction {
                        func: f.name.clone(),
                        reason,
                        span,
                        inner_trip,
                        alloc,
                    },
                );
            (receipt, missed)
        })
        .collect();
    t.accum = step.elapsed();
    for (receipt, missed) in acc_out {
        if let Some((func, kind, span)) = receipt {
            module
                .transform_receipts
                .push(crate::perflint::TransformReceipt { func, kind, span });
        }
        if let Some(missed) = missed {
            module.missed_reductions.push(missed);
        }
    }
    step = stamp();
    module
        .functions
        .par_iter_mut()
        .enumerate()
        .for_each(|(fi, f)| {
            let mut slot = facts_cache[fi].lock().unwrap_or_else(|e| e.into_inner());
            crate::licm::loop_invariant_code_motion_with_facts(f, &mut slot);
        });
    t.licm = step.elapsed();
    step = stamp();
    let bce_receipts: Vec<Option<(std::sync::Arc<str>, Vec<diagnostics::Span>)>> = module
        .functions
        .par_iter_mut()
        .enumerate()
        .map(|(fi, f)| {
            let mut slot = facts_cache[fi].lock().unwrap_or_else(|e| e.into_inner());
            let (_, spans) = crate::bce::version_counted_loops_tracked_with_facts(f, &mut slot);
            (!spans.is_empty()).then(|| (f.name.clone(), spans))
        })
        .collect();
    t.bce += step.elapsed();
    for (func, spans) in bce_receipts.into_iter().flatten() {
        for span in spans {
            module
                .transform_receipts
                .push(crate::perflint::TransformReceipt {
                    func: func.clone(),
                    kind: crate::perflint::ReceiptKind::BceVersioned,
                    span,
                });
        }
    }
    step = stamp();
    let dom_times: Vec<Duration> = module
        .functions
        .par_iter_mut()
        .enumerate()
        .map(|(fi, f)| {
            let started = stamp();
            let mut slot = facts_cache[fi].lock().unwrap_or_else(|e| e.into_inner());
            let facts = crate::licm::CfgFacts::ensure(&mut slot, f);
            let took = started.elapsed();
            crate::bce::eliminate_bounds_checks(f, facts.dom(), facts.loops());
            took
        })
        .collect();
    t.dom += dom_times.iter().sum();
    t.bce += step.elapsed();
    step = stamp();
    let arc_eligible: Vec<BTreeSet<Local>> = module
        .functions
        .par_iter()
        .map(|f| crate::arc_opt::analyze_arc(module, f))
        .collect();
    module
        .functions
        .par_iter_mut()
        .enumerate()
        .for_each(|(fi, f)| {
            let mut slot = facts_cache[fi].lock().unwrap_or_else(|e| e.into_inner());
            let facts = crate::licm::CfgFacts::ensure(&mut slot, f);
            crate::arc_opt::apply_arc(f, facts.dom(), &arc_eligible[fi]);
        });
    t.arc += step.elapsed();
    step = stamp();
    module
        .functions
        .par_iter_mut()
        .enumerate()
        .for_each(|(fi, f)| {
            crate::tco::optimize_tail_calls(f, fi);
        });
    t.tco = step.elapsed();
    step = stamp();
    module
        .functions
        .par_iter_mut()
        .for_each(|f| fixpoint_function(f));
    t.fixpoint += step.elapsed();
    step = stamp();
    let dom_times: Vec<Duration> = module
        .functions
        .par_iter_mut()
        .enumerate()
        .map(|(fi, f)| {
            let started = stamp();
            let ran = {
                let mut slot = facts_cache[fi].lock().unwrap_or_else(|e| e.into_inner());
                let facts = crate::licm::CfgFacts::ensure(&mut slot, f);
                let took = started.elapsed();
                let ran = fma_reassoc_loops(f, facts.loops());
                (ran, took)
            };
            if ran.0 {
                dce(f);
            }
            ran.1
        })
        .collect();
    t.dom += dom_times.iter().sum();
    t.fixpoint += step.elapsed();
    step = stamp();
    {
        let shared = crate::temp_sweep::SweepShared::from_parts(
            &module.classes,
            &module.class_index,
            &module.functions,
        );
        module
            .functions
            .par_iter_mut()
            .enumerate()
            .for_each(|(fi, f)| {
                let mut slot = facts_cache[fi].lock().unwrap_or_else(|e| e.into_inner());
                crate::temp_sweep::sweep_temps_inner_with_facts(&shared, f, &mut slot);
            });
    }
    t.sweep = step.elapsed();
    crate::escape::mark_local_arc(module);
    step = stamp();
    eliminate_dead_functions(module, entry, is_library);
    t.deadfn += step.elapsed();
    step = stamp();
    retain_live_records(module);
    let lints = crate::perflint::lint_module_with_cache_gated(module, &facts_cache, perf_scan);
    module.perf_lints = lints;
    t.perflint = step.elapsed();
    t
}
