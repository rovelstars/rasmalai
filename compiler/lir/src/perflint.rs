use crate::accum::{self, LoopFacts};
use crate::instr::*;
use crate::licm::{BlockSet, DominatorTree};
use crate::opt::{instr_dst, instr_reads, term_reads};
use diagnostics::{Code, Diagnostic, Span};
use std::collections::BTreeMap;
use std::sync::Arc;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ReceiptKind {
    AccumV1,
    AccumPeel,
    BceVersioned,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TransformReceipt {
    pub func: Arc<str>,
    pub kind: ReceiptKind,
    pub span: Span,
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
pub enum PerfCode {
    P101,
    P102,
    P201,
    P202,
    P203,
}

pub const P202_SCALE_PRODUCT: i64 = 1024;
pub const P202_LARGE_TRIP: i64 = 256;
pub const P202_MIN_TRIP: i64 = 4;
pub const P202_INDEXOF_MIN_OUTER: i64 = 64;
const P202_MAX_BODY_INSTRS: usize = 128;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum MissedReason {
    Alias,
    ZeroInit,
    CostGate,
    SubscriptRole,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MissedReduction {
    pub func: Arc<str>,
    pub reason: MissedReason,
    pub span: Span,
    pub inner_trip: i64,
    pub alloc: Option<Span>,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum PerfFail {
    Alias,
    ZeroInit,
    CostGate,
    SubscriptRole,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PerfLint {
    pub func: Arc<str>,
    pub code: PerfCode,
    pub span: Span,
    pub message: String,
    pub hint: String,
}

pub fn lint_module(module: &Module) -> Vec<PerfLint> {
    let cache: Vec<std::sync::Mutex<Option<crate::licm::CfgFacts>>> = (0..module.functions.len())
        .map(|_| std::sync::Mutex::new(None))
        .collect();
    lint_module_with_cache(module, &cache)
}

pub fn lint_module_with_cache(
    module: &Module,
    cache: &[std::sync::Mutex<Option<crate::licm::CfgFacts>>],
) -> Vec<PerfLint> {
    lint_module_with_cache_gated(module, cache, true)
}

pub fn lint_module_with_cache_gated(
    module: &Module,
    cache: &[std::sync::Mutex<Option<crate::licm::CfgFacts>>],
    expensive_scan: bool,
) -> Vec<PerfLint> {
    let mut receipts_by_func: BTreeMap<&str, Vec<&TransformReceipt>> = BTreeMap::new();
    for receipt in &module.transform_receipts {
        receipts_by_func
            .entry(&*receipt.func)
            .or_default()
            .push(receipt);
    }
    let mut missed_by_func: BTreeMap<&str, Vec<&MissedReduction>> = BTreeMap::new();
    for missed in &module.missed_reductions {
        missed_by_func
            .entry(&*missed.func)
            .or_default()
            .push(missed);
    }
    let mut out: Vec<PerfLint> = Vec::new();
    for (fi, func) in module.functions.iter().enumerate() {
        let func_receipts: &[&TransformReceipt] = receipts_by_func
            .get(&*func.name)
            .map(|v| v.as_slice())
            .unwrap_or(&[]);
        for receipt in func_receipts.iter().copied() {
            match receipt.kind {
                ReceiptKind::AccumV1 => out.push(note(
                    &func.name,
                    PerfCode::P101,
                    receipt.span,
                    "this ijk-style reduction nest was restructured to ikj-style accumulation (zero-init) by the compiler; inner loop is now unit-stride and vectorizer-friendly. No action needed.",
                    "variant: V1 zero-init",
                )),
                ReceiptKind::AccumPeel => out.push(note(
                    &func.name,
                    PerfCode::P101,
                    receipt.span,
                    "this ijk-style reduction nest was restructured to ikj-style accumulation (peeled) by the compiler; inner loop is now unit-stride and vectorizer-friendly. No action needed.",
                    "variant: peel",
                )),
                ReceiptKind::BceVersioned => out.push(note(
                    &func.name,
                    PerfCode::P102,
                    receipt.span,
                    "bounds checks in this loop were versioned (fast path runs unchecked after a hoisted guard). No action needed.",
                    "versioned loop keeps a hoisted guard; fast path is unchecked",
                )),
            }
        }
        let func_missed: &[&MissedReduction] = missed_by_func
            .get(&*func.name)
            .map(|v| v.as_slice())
            .unwrap_or(&[]);
        for missed in func_missed.iter().copied() {
            if missed.inner_trip < accum::MIN_ACCUM_TRIP {
                continue;
            }
            let fail = match missed.reason {
                MissedReason::Alias => PerfFail::Alias,
                MissedReason::ZeroInit => PerfFail::ZeroInit,
                MissedReason::CostGate => PerfFail::CostGate,
                MissedReason::SubscriptRole => PerfFail::SubscriptRole,
            };
            let extra = match missed.alloc {
                Some(s) => format!("{}..{}", s.start, s.end),
                None => String::new(),
            };
            let (message, hint) = fail_text(fail, &extra);
            out.push(PerfLint {
                func: func.name.clone(),
                code: PerfCode::P201,
                span: missed.span,
                message,
                hint,
            });
        }
        if expensive_scan {
            let search_lints = match cache.get(fi) {
                Some(slot) => {
                    let mut guard = slot.lock().unwrap_or_else(|e| e.into_inner());
                    let facts = crate::licm::CfgFacts::ensure(&mut guard, func);
                    lint_search_and_accum(func, facts)
                }
                None => lint_search_and_accum(func, &crate::licm::CfgFacts::compute(func)),
            };
            out.extend(search_lints);
        }
    }
    out.sort_by(|a, b| {
        a.func
            .cmp(&b.func)
            .then(a.span.start.cmp(&b.span.start))
            .then(a.span.end.cmp(&b.span.end))
            .then(a.code.cmp(&b.code))
    });
    out
}

fn note(func: &Arc<str>, code: PerfCode, span: Span, message: &str, hint: &str) -> PerfLint {
    PerfLint {
        func: func.clone(),
        code,
        span,
        message: message.to_string(),
        hint: hint.to_string(),
    }
}

fn fail_text(fail: PerfFail, extra: &str) -> (String, String) {
    match fail {
        PerfFail::Alias => (
            "reduction nest kept scalar (ijx order) because the input and output arrays may alias; the compiler cannot hoist the load. If aliasing is intended, ignore this. Otherwise use distinct arrays (or copy) so each input is read-only in the nest.".to_string(),
            "give each input array a distinct allocation, or copy the input before the nest".to_string(),
        ),
        PerfFail::ZeroInit => {
            let mut message = "reduction nest kept scalar order because zero-initialization of the output could not be proven".to_string();
            if extra.is_empty() {
                message.push_str("; the allocation site is not provably zero-filled");
            } else {
                message.push_str(&format!(" (allocation site at {extra} not provably zero-filled)"));
            }
            message.push_str(". Zero-fill the output before the nest (or fill it in a counted loop) to enable accumulation form.");
            (
                message,
                "zero-fill the output array in a counted loop immediately before the nest".to_string(),
            )
        }
        PerfFail::CostGate => (
            format!(
                "reduction nest kept scalar order because the inner loop is not provably unit-stride after interchange / trip count below {}. If the trip count is a larger constant, hoist it to a named constant.",
                accum::MIN_ACCUM_TRIP
            ),
            "make the middle-loop trip a constant of at least 16 with unit-stride access after interchange".to_string(),
        ),
        PerfFail::SubscriptRole => (
            "nest looks like a reduction but an operand index varies along an unexpected loop; interchange is not legal. No action available; reported so the missed optimization is visible.".to_string(),
            "no source change enables this transform; the nest shape itself blocks interchange".to_string(),
        ),
    }
}

fn is_indexof_builtin(name: &str) -> bool {
    name == "__rnx_string_index_of" || name == "__rnx_string_index_of_from"
}

fn counted_trip(cl: &crate::bce::CountedLoop) -> Option<i64> {
    match &cl.init {
        crate::bce::InitExpr::Const(c) => {
            let trip = cl.bound.checked_sub(*c)?;
            if trip >= 1 { Some(trip) } else { None }
        }
        _ => None,
    }
}

fn block_instr_count(func: &Function, blocks: &BlockSet) -> usize {
    let mut n = 0usize;
    for b in blocks {
        n += func.blocks.get(b).map(|x| x.instrs.len()).unwrap_or(0);
    }
    n
}

fn has_conditional_exit(func: &Function, inner: &crate::bce::CountedLoop) -> bool {
    for b in inner.blocks.iter() {
        if b == inner.header {
            continue;
        }
        let block = match func.blocks.get(b) {
            Some(x) => x,
            None => return false,
        };
        if let Terminator::BrIf {
            then_bb, else_bb, ..
        } = &block.term
            && (!inner.blocks.contains(then_bb) || !inner.blocks.contains(else_bb))
        {
            return true;
        }
    }
    false
}

fn scan_side(
    func: &Function,
    maps: &FuncMaps,
    dom: &DominatorTree,
    inner: &crate::bce::CountedLoop,
    operand: Local,
    cmp_block: BlockId,
    cmp_idx: usize,
) -> Option<Local> {
    let (db, di) = single_def_uniq(maps, operand)?;
    if !inner.blocks.contains(&db) {
        return None;
    }
    let dominates =
        (db == cmp_block && di < cmp_idx) || (db != cmp_block && dom.dominates(db, cmp_block));
    if !dominates {
        return None;
    }
    match func.blocks.get(db)?.instrs.get(di)? {
        Instr::ArrayGet { arr, index, .. } => {
            let nest = [inner];
            let form = crate::bce::idx_affine(func, &nest, dom, db, di, *index, 0)?;
            if form.coeffs.is_empty() {
                return None;
            }
            if form.coeffs.iter().all(|(k, _)| *k == inner.iv) {
                Some(*arr)
            } else {
                None
            }
        }
        _ => None,
    }
}

fn invariant_side(
    func: &Function,
    maps: &FuncMaps,
    dom: &DominatorTree,
    inner: &crate::bce::CountedLoop,
    operand: Local,
) -> bool {
    let (db, di) = match single_def_uniq(maps, operand) {
        Some(x) => x,
        None => return false,
    };
    match func.blocks.get(db).and_then(|b| b.instrs.get(di)) {
        Some(Instr::Const {
            lit: Lit::Int(_), ..
        }) => true,
        Some(_) => {
            if inner.blocks.contains(&db) {
                return false;
            }
            dom.dominates(db, inner.header)
        }
        None => false,
    }
}

struct ScanCompare {
    span: Span,
    site: (BlockId, usize),
    lhs: Local,
    rhs: Local,
    is_str: bool,
}

fn inner_scan_compare(func: &Function, inner: &crate::bce::CountedLoop) -> Option<ScanCompare> {
    let mut found: Option<ScanCompare> = None;
    let mut ordered: Vec<BlockId> = inner.blocks.iter().collect();
    ordered.sort();
    for b in ordered {
        let count = func.blocks.get(b).map(|x| x.instrs.len()).unwrap_or(0);
        for ii in 0..count {
            let ins = func.blocks.get(b)?.instrs.get(ii)?;
            let cand = match ins {
                Instr::Cmp {
                    span,
                    op: CmpOp::Eq,
                    kind: NumKind::Int,
                    lhs,
                    rhs,
                    ..
                } => Some(ScanCompare {
                    span: *span,
                    site: (b, ii),
                    lhs: *lhs,
                    rhs: *rhs,
                    is_str: false,
                }),
                Instr::Cmp { op: CmpOp::Eq, .. } => return None,
                Instr::Call(call)
                    if matches!(&call.target, CallTarget::Builtin(n) if &**n == "streq")
                        && call.args.len() == 2
                        && call.dsts.len() == 1 =>
                {
                    Some(ScanCompare {
                        span: call.span,
                        site: (b, ii),
                        lhs: call.args[0],
                        rhs: call.args[1],
                        is_str: true,
                    })
                }
                _ => None,
            };
            if cand.is_some() {
                if found.is_some() {
                    return None;
                }
                found = cand;
            }
        }
    }
    found
}

fn inner_scan_veto(func: &Function, inner: &crate::bce::CountedLoop) -> bool {
    let mut ordered: Vec<BlockId> = inner.blocks.iter().collect();
    ordered.sort();
    for b in ordered {
        let count = func.blocks.get(b).map(|x| x.instrs.len()).unwrap_or(0);
        for ii in 0..count {
            match func.blocks.get(b).and_then(|x| x.instrs.get(ii)) {
                Some(Instr::Call(call))
                    if matches!(&call.target, CallTarget::Builtin(n) if &**n == "streq" || is_indexof_builtin(n)) => {}
                Some(Instr::Call(_)) => return true,
                _ => {}
            }
        }
    }
    false
}

fn match_inner_scan(
    func: &Function,
    maps: &FuncMaps,
    dom: &DominatorTree,
    inner: &crate::bce::CountedLoop,
    outer_trip: i64,
    inner_trip: i64,
) -> Option<PerfLint> {
    let product = (outer_trip as i128).checked_mul(inner_trip as i128)?;
    let big_enough = product >= P202_SCALE_PRODUCT as i128
        || (outer_trip >= P202_LARGE_TRIP && inner_trip >= P202_MIN_TRIP)
        || (inner_trip >= P202_LARGE_TRIP && outer_trip >= P202_MIN_TRIP);
    if !big_enough {
        return None;
    }
    if block_instr_count(func, &inner.blocks) > P202_MAX_BODY_INSTRS {
        return None;
    }
    if inner_scan_veto(func, inner) {
        return None;
    }
    let cmp = inner_scan_compare(func, inner)?;
    if cmp.span == UNKNOWN_SPAN {
        return None;
    }
    let (cb, ci) = cmp.site;
    let left_scan = scan_side(func, maps, dom, inner, cmp.lhs, cb, ci);
    let right_scan = scan_side(func, maps, dom, inner, cmp.rhs, cb, ci);
    let left_inv = invariant_side(func, maps, dom, inner, cmp.lhs);
    let right_inv = invariant_side(func, maps, dom, inner, cmp.rhs);
    let arr = match (left_scan, right_scan, left_inv, right_inv) {
        (Some(a), None, _, true) => a,
        (None, Some(a), true, _) => a,
        _ => return None,
    };
    if !has_conditional_exit(func, inner) {
        return None;
    }
    let what = if cmp.is_str {
        "string"
    } else {
        match func.locals.get(arr as usize) {
            Some(LirType::Array(inner_ty)) if matches!(inner_ty.as_ref(), LirType::Str) => "string",
            _ => "array",
        }
    };
    Some(PerfLint {
        func: func.name.clone(),
        code: PerfCode::P202,
        span: cmp.span,
        message: format!(
            "linear scan over {what} of length {inner_trip} inside loop of {outer_trip} iterations (~{} comparisons); this is quadratic.",
            product
        ),
        hint: "Hoist the scan out of the loop, or build a lookup table (object/dictionary keyed by the compared field) once before the loop and probe it inside.".to_string(),
    })
}

fn iv_forward_reach(func: &Function, outer: &crate::bce::CountedLoop) -> Vec<bool> {
    let mut set = vec![false; func.locals.len()];
    let mut set_len = 0usize;
    if (outer.iv as usize) < set.len() {
        set[outer.iv as usize] = true;
        set_len = 1;
    }
    let mut ordered: Vec<BlockId> = outer.blocks.iter().collect();
    ordered.sort();
    let mut tmp: Vec<Local> = Vec::new();
    let mut dsts: Vec<Local> = Vec::new();
    loop {
        let before = set_len;
        for b in &ordered {
            let count = func.blocks.get(*b).map(|x| x.instrs.len()).unwrap_or(0);
            for ii in 0..count {
                let ins = match func.blocks.get(*b).and_then(|x| x.instrs.get(ii)) {
                    Some(x) => x,
                    None => continue,
                };
                tmp.clear();
                instr_reads(ins, &mut tmp);
                if tmp.iter().any(|l| (*l as usize) < set.len() && set[*l as usize]) {
                    dsts.clear();
                    match ins {
                        Instr::Call(call) => { let d = &call.dsts; let err = &call.err; 
                            dsts.extend(d.iter().copied());
                            dsts.extend(err.iter().copied());
                        }
                        _ => {
                            if let Some(d) = instr_dst(ins) {
                                dsts.push(d);
                            }
                        }
                    }
                    for d in &dsts {
                        if (*d as usize) < set.len() && !set[*d as usize] {
                            set[*d as usize] = true;
                            set_len += 1;
                        }
                    }
                }
            }
        }
        if set_len == before {
            break;
        }
    }
    set
}

fn match_indexof(
    func: &Function,
    outer: &crate::bce::CountedLoop,
    outer_trip: i64,
    skip_blocks: &[bool],
) -> Vec<PerfLint> {
    let mut out = Vec::new();
    if outer_trip < P202_INDEXOF_MIN_OUTER {
        return out;
    }
    let varying = iv_forward_reach(func, outer);
    let mut ordered: Vec<BlockId> = outer.blocks.iter().collect();
    ordered.sort();
    for b in ordered {
        if b < skip_blocks.len() && skip_blocks[b] {
            continue;
        }
        let count = func.blocks.get(b).map(|x| x.instrs.len()).unwrap_or(0);
        for ii in 0..count {
            match func.blocks.get(b).and_then(|x| x.instrs.get(ii)) {
                Some(Instr::Call(call))
                    if matches!(&call.target, CallTarget::Builtin(n) if is_indexof_builtin(n)) => { let span = &call.span; let args = &call.args;
                    if *span == UNKNOWN_SPAN {
                        continue;
                    }
                    if args.iter().any(|a| (*a as usize) < varying.len() && varying[*a as usize]) {
                        out.push(PerfLint {
                            func: func.name.clone(),
                            code: PerfCode::P202,
                            span: *span,
                            message: format!(
                                "string search (indexOf) inside loop of {outer_trip} iterations; each call scans the haystack, so total work grows with the trip count times the haystack length."
                            ),
                            hint: "replace per-iteration indexOf with a precomputed position table or a single pass.".to_string(),
                        });
                    }
                }
                _ => {}
            }
        }
    }
    out
}

fn concat_rebuild_span(
    func: &Function,
    maps: &FuncMaps,
    blocks: &BlockSet,
    acc: Local,
    start: Local,
) -> Option<Span> {
    let mut cur = start;
    for _ in 0..8 {
        let (db, di) = single_def_uniq(maps, cur)?;
        let ins = func.blocks.get(db)?.instrs.get(di)?;
        match ins {
            Instr::Copy { dst, src, .. } if *dst == cur => {
                cur = *src;
            }
            Instr::Concat {
                span,
                dst,
                lhs,
                rhs,
                ..
            } if *dst == cur => {
                if !blocks.contains(&db) || *span == UNKNOWN_SPAN {
                    return None;
                }
                if *lhs == acc || *rhs == acc {
                    return Some(*span);
                }
                return None;
            }
            Instr::Call(call)
                if matches!(&call.target, CallTarget::Builtin(n) if &**n == "__rnx_string_concat")
                    && call.dsts.len() == 1
                    && call.dsts[0] == cur =>
            { let span = &call.span; let args = &call.args;
                if !blocks.contains(&db) || *span == UNKNOWN_SPAN {
                    return None;
                }
                if args.contains(&acc) {
                    return Some(*span);
                }
                return None;
            }
            _ => return None,
        }
    }
    None
}

fn used_outside(maps: &FuncMaps, local: Local, blocks: &BlockSet) -> bool {
    sites_of(&maps.uses, local)
        .iter()
        .any(|(b, _)| !blocks.contains(b))
}

fn match_concat_accum(
    func: &Function,
    maps: &FuncMaps,
    dom: &DominatorTree,
    counted: &crate::bce::CountedLoop,
    trip: i64,
) -> Vec<PerfLint> {
    let mut out = Vec::new();
    if trip < accum::MIN_ACCUM_TRIP {
        return out;
    }
    for (acc, sites) in maps.defs.iter().enumerate() {
        let acc = acc as Local;
        let mut defs: Vec<(BlockId, usize)> = Vec::with_capacity(2);
        for (b, ii) in sites {
            if *ii != usize::MAX && !defs.contains(&(*b, *ii)) {
                defs.push((*b, *ii));
            }
        }
        if defs.len() != 2 {
            continue;
        }
        let in_idx = defs.iter().position(|(b, _)| counted.blocks.contains(b));
        let oi = match in_idx {
            Some(0) => 1,
            Some(1) => 0,
            _ => continue,
        };
        let (ob, _) = defs[oi];
        let (ib, ii) = defs[in_idx.expect("in_idx")];
        if counted.blocks.contains(&ob) {
            continue;
        }
        if !dom.dominates(ob, counted.header) {
            continue;
        }
        let start = match func.blocks.get(ib).and_then(|b| b.instrs.get(ii)) {
            Some(Instr::Copy { dst, src, .. }) if *dst == acc => *src,
            Some(Instr::Concat { dst, .. }) if *dst == acc => acc,
            Some(Instr::Call(call))
                if matches!(&call.target, CallTarget::Builtin(n) if &**n == "__rnx_string_concat")
                    && call.dsts.len() == 1
                    && call.dsts[0] == acc =>
            {
                acc
            }
            _ => continue,
        };
        let span = match concat_rebuild_span(func, maps, &counted.blocks, acc, start) {
            Some(s) => s,
            None => continue,
        };
        if !used_outside(maps, acc, &counted.blocks) {
            continue;
        }
        out.push(PerfLint {
            func: func.name.clone(),
            code: PerfCode::P203,
            span,
            message: format!(
                "string accumulator is rebuilt by concatenation on every iteration ({trip} iterations, each copying the prefix)."
            ),
            hint: "Collect pieces into an array with push and join once after the loop, or pre-size a buffer.".to_string(),
        });
    }
    out
}

fn match_inner_alloc(
    func: &Function,
    maps: &FuncMaps,
    dom: &DominatorTree,
    counted: &crate::bce::CountedLoop,
    trip: i64,
) -> Vec<PerfLint> {
    let mut out = Vec::new();
    if trip < accum::MIN_ACCUM_TRIP {
        return out;
    }
    let mut ordered: Vec<BlockId> = counted.blocks.iter().collect();
    ordered.sort();
    let mut copy_links: Vec<Vec<Local>> = vec![Vec::new(); func.locals.len()];
    let mut pushes: Vec<Local> = Vec::new();
    for b in &ordered {
        let count = func.blocks.get(*b).map(|x| x.instrs.len()).unwrap_or(0);
        for ii in 0..count {
            match func.blocks.get(*b).and_then(|x| x.instrs.get(ii)) {
                Some(Instr::Copy { dst, src, .. }) => {
                    if (*src as usize) < copy_links.len() {
                        copy_links[*src as usize].push(*dst);
                    }
                }
                Some(Instr::ArrayPush { arr, .. }) => {
                    pushes.push(*arr);
                }
                _ => {}
            }
        }
    }
    for b in &ordered {
        let count = func.blocks.get(*b).map(|x| x.instrs.len()).unwrap_or(0);
        for ii in 0..count {
            let (dst, span) = match func.blocks.get(*b).and_then(|x| x.instrs.get(ii)) {
                Some(Instr::ArrayNew { span, dst, .. }) => (*dst, *span),
                _ => continue,
            };
            if span == UNKNOWN_SPAN {
                continue;
            }
            if !dom.dominates(counted.header, *b) || dom.dominates(*b, counted.header) {
                continue;
            }
            let mut arrs: Vec<Local> = vec![dst];
            if let Some(linked) = copy_links.get(dst as usize) {
                arrs.extend(linked.iter().copied());
            }
            arrs.sort();
            arrs.dedup();
            if !arrs.iter().any(|a| pushes.contains(a)) {
                continue;
            }
            if !arrs.iter().any(|a| used_outside(maps, *a, &counted.blocks)) {
                continue;
            }
            out.push(PerfLint {
                func: func.name.clone(),
                code: PerfCode::P203,
                span,
                message: format!(
                    "array accumulator is reallocated on every iteration ({trip} iterations; created inside the loop, then grown)."
                ),
                hint: "Move the creation before the loop and push into the same array, or collect per-iteration arrays and concatenate once after the loop.".to_string(),
            });
        }
    }
    out
}

fn scan_could_fire(trips: &[Option<i64>]) -> bool {
    for trip in trips.iter().flatten() {
        if *trip >= accum::MIN_ACCUM_TRIP {
            return true;
        }
    }
    for (oi, outer_trip) in trips.iter().enumerate() {
        let outer_trip = match outer_trip {
            Some(t) => *t,
            None => continue,
        };
        for (ii, inner_trip) in trips.iter().enumerate() {
            if ii == oi {
                continue;
            }
            let inner_trip = match inner_trip {
                Some(t) => *t,
                None => continue,
            };
            let product = (outer_trip as i128) * (inner_trip as i128);
            if product >= P202_SCALE_PRODUCT as i128
                || (outer_trip >= P202_LARGE_TRIP && inner_trip >= P202_MIN_TRIP)
                || (inner_trip >= P202_LARGE_TRIP && outer_trip >= P202_MIN_TRIP)
            {
                return true;
            }
        }
    }
    false
}

fn lint_search_and_accum(func: &Function, facts: &crate::licm::CfgFacts) -> Vec<PerfLint> {
    let mut out = Vec::new();
    let dom = facts.dom();
    let loops = facts.loops();
    if loops.is_empty() {
        return out;
    }
    let mut counted: Vec<crate::bce::CountedLoop> = loops
        .iter()
        .filter_map(|lp| crate::bce::analyze_counted(func, lp))
        .collect();
    if counted.is_empty() {
        return out;
    }
    counted.sort_by_key(|l| (l.header, l.iv));
    let trips: Vec<Option<i64>> = counted.iter().map(counted_trip).collect();
    if !scan_could_fire(&trips) {
        return out;
    }
    let maps = func_maps(func);
    if maps.truncated {
        return out;
    }
    let mut scan_inner_blocks = vec![false; func.blocks.len()];
    for (oi, outer) in counted.iter().enumerate() {
        let outer_trip = match trips[oi] {
            Some(t) => t,
            None => continue,
        };
        let mut inners: Vec<usize> = Vec::new();
        for (ii, inner) in counted.iter().enumerate() {
            if ii != oi && inner.blocks.is_subset(&outer.blocks) && inner.blocks != outer.blocks {
                inners.push(ii);
            }
        }
        inners.sort_by_key(|ii| counted[*ii].blocks.len());
        for ii in inners {
            if counted[ii]
                .blocks
                .iter()
                .any(|b| b < scan_inner_blocks.len() && scan_inner_blocks[b])
            {
                continue;
            }
            let inner_trip = match trips[ii] {
                Some(t) => t,
                None => continue,
            };
            if let Some(lint) =
                match_inner_scan(func, &maps, &dom, &counted[ii], outer_trip, inner_trip)
            {
                for b in counted[ii].blocks.iter() {
                    if b < scan_inner_blocks.len() {
                        scan_inner_blocks[b] = true;
                    }
                }
                out.push(lint);
                break;
            }
        }
    }
    for (oi, outer) in counted.iter().enumerate() {
        let outer_trip = match trips[oi] {
            Some(t) => t,
            None => continue,
        };
        let mut lints = match_indexof(func, outer, outer_trip, &scan_inner_blocks);
        for lint in lints.drain(..) {
            out.push(lint);
        }
    }
    for (ci, cl) in counted.iter().enumerate() {
        let trip = match trips[ci] {
            Some(t) => t,
            None => continue,
        };
        let mut lints = match_concat_accum(func, &maps, &dom, cl, trip);
        lints.extend(match_inner_alloc(func, &maps, &dom, cl, trip));
        for lint in lints {
            out.push(lint);
        }
    }
    out
}

struct FuncMaps {
    uses: Vec<Vec<(BlockId, usize)>>,
    defs: Vec<Vec<(BlockId, usize)>>,
    truncated: bool,
}

const MAX_INDEXED_LOCAL: u32 = 1_000_000;

fn maps_push(
    vecs: &mut Vec<Vec<(BlockId, usize)>>,
    truncated: &mut bool,
    local: Local,
    site: (BlockId, usize),
) {
    if local >= MAX_INDEXED_LOCAL {
        *truncated = true;
        return;
    }
    let idx = local as usize;
    if vecs.len() <= idx {
        vecs.resize(idx + 1, Vec::new());
    }
    vecs[idx].push(site);
}

fn func_maps(func: &Function) -> FuncMaps {
    let mut maps = FuncMaps {
        uses: Vec::new(),
        defs: Vec::new(),
        truncated: false,
    };
    let mut tmp: Vec<Local> = Vec::new();
    for (bi, block) in func.blocks.iter().enumerate() {
        for (ii, ins) in block.instrs.iter().enumerate() {
            if let Some(dst) = instr_dst(ins) {
                maps_push(&mut maps.defs, &mut maps.truncated, dst, (bi, ii));
            }
            if let Instr::Call(call) = ins { let dsts = &call.dsts; let err = &call.err; 
                for d in dsts.iter().chain(err.iter()) {
                    maps_push(&mut maps.defs, &mut maps.truncated, *d, (bi, ii));
                }
            }
            if let Instr::Defer { body, .. } = ins {
                for nested in body.iter() {
                    if let Some(dst) = instr_dst(nested) {
                        maps_push(&mut maps.defs, &mut maps.truncated, dst, (bi, ii));
                    }
                }
            }
            tmp.clear();
            instr_reads(ins, &mut tmp);
            for l in tmp.iter() {
                maps_push(&mut maps.uses, &mut maps.truncated, *l, (bi, ii));
            }
        }
        tmp.clear();
        term_reads(&block.term, &mut tmp);
        for l in tmp.iter() {
            maps_push(&mut maps.uses, &mut maps.truncated, *l, (bi, usize::MAX));
        }
        if let Terminator::BrErr { catch_bind, .. } = &block.term {
            maps_push(
                &mut maps.defs,
                &mut maps.truncated,
                *catch_bind,
                (bi, usize::MAX),
            );
        }
    }
    maps
}

fn sites_of(vecs: &[Vec<(BlockId, usize)>], local: Local) -> &[(BlockId, usize)] {
    vecs.get(local as usize)
        .map(|v| v.as_slice())
        .unwrap_or(&[])
}

fn single_def_in(maps: &FuncMaps, local: Local) -> Option<(BlockId, usize)> {
    match sites_of(&maps.defs, local) {
        [(bi, ii)] if *ii != usize::MAX => Some((*bi, *ii)),
        _ => None,
    }
}

fn single_def_uniq(maps: &FuncMaps, local: Local) -> Option<(BlockId, usize)> {
    let mut sites = def_sites(maps, local);
    sites.sort();
    sites.dedup();
    match sites.as_slice() {
        [(bi, ii)] if *ii != usize::MAX => Some((*bi, *ii)),
        _ => None,
    }
}

fn use_count_in(maps: &FuncMaps, local: Local) -> usize {
    sites_of(&maps.uses, local).len()
}

fn def_sites(maps: &FuncMaps, local: Local) -> Vec<(BlockId, usize)> {
    sites_of(&maps.defs, local).to_vec()
}

fn single_use_get(
    func: &Function,
    maps: &FuncMaps,
    local: Local,
    z_body: &BlockSet,
) -> Option<(BlockId, usize, Local, Local)> {
    if use_count_in(maps, local) != 1 {
        return None;
    }
    let (db, di) = single_def_in(maps, local)?;
    if !z_body.contains(&db) {
        return None;
    }
    match func.blocks.get(db)?.instrs.get(di)? {
        Instr::ArrayGet {
            dst, arr, index, ..
        } if *dst == local => Some((db, di, *arr, *index)),
        _ => None,
    }
}

fn is_array_i64(func: &Function, local: Local) -> bool {
    matches!(func.locals.get(local as usize), Some(LirType::Array(inner)) if matches!(inner.as_ref(), LirType::I64))
}

struct RoleSkeleton {
    store_span: Span,
}

fn role_skeleton(
    func: &Function,
    dom: &DominatorTree,
    nest: &[LoopFacts; 3],
    maps: &FuncMaps,
) -> Option<RoleSkeleton> {
    let (x, y, z) = (&nest[0], &nest[1], &nest[2]);
    let nest_refs = [&x.counted, &y.counted, &z.counted];
    let union_blocks: BlockSet =
        nest.iter().flat_map(|l| l.blocks.iter()).collect();
    let z_body: BlockSet = z
        .blocks
        .iter()
        .filter(|b| *b != z.header)
        .collect();
    let y_outer: BlockSet = y
        .blocks
        .iter()
        .filter(|b| !z.blocks.contains(b))
        .collect();
    let mut ordered_body: Vec<BlockId> = z_body.iter().collect();
    ordered_body.sort();
    for ab in ordered_body {
        let count = func.blocks.get(ab).map(|b| b.instrs.len()).unwrap_or(0);
        for ai in 0..count {
            let (t, lhs, rhs) = match func.blocks.get(ab).and_then(|b| b.instrs.get(ai)) {
                Some(Instr::Arith {
                    op: ArithOp::Add,
                    kind: NumKind::Int,
                    dst,
                    lhs,
                    rhs,
                    ..
                }) => (*dst, *lhs, *rhs),
                _ => continue,
            };
            for (s_cand, m) in [(lhs, rhs), (rhs, lhs)] {
                if let Some(skel) = check_roles(
                    func,
                    dom,
                    &nest_refs,
                    x,
                    y,
                    z,
                    &union_blocks,
                    &z_body,
                    &y_outer,
                    maps,
                    ab,
                    ai,
                    t,
                    s_cand,
                    m,
                ) {
                    return Some(skel);
                }
            }
        }
    }
    None
}

#[allow(clippy::too_many_arguments)]
fn check_roles(
    func: &Function,
    dom: &DominatorTree,
    nest: &[&crate::bce::CountedLoop],
    x: &LoopFacts,
    y: &LoopFacts,
    z: &LoopFacts,
    union_blocks: &BlockSet,
    z_body: &BlockSet,
    y_outer: &BlockSet,
    maps: &FuncMaps,
    ab: BlockId,
    ai: usize,
    t: Local,
    s_cand: Local,
    m: Local,
) -> Option<RoleSkeleton> {
    if !matches!(func.locals.get(s_cand as usize), Some(LirType::I64)) {
        return None;
    }
    let (mb, mi) = single_def_in(maps, m)?;
    if !z_body.contains(&mb) {
        return None;
    }
    match func.blocks.get(mb)?.instrs.get(mi)? {
        Instr::Arith {
            op: ArithOp::Mul,
            kind: NumKind::Int,
            dst,
            ..
        } if *dst == m => {}
        _ => return None,
    }
    if ab != mb {
        return None;
    }
    if use_count_in(maps, m) != 1 {
        return None;
    }
    if t != s_cand && use_count_in(maps, t) != 1 {
        return None;
    }
    let (p, q) = match func.blocks.get(mb)?.instrs.get(mi)? {
        Instr::Arith {
            op: ArithOp::Mul,
            kind: NumKind::Int,
            lhs,
            rhs,
            ..
        } => (*lhs, *rhs),
        _ => return None,
    };
    let (la_block, la_idx, arr_a, idx_a) = single_use_get(func, maps, p, z_body)?;
    let (lb_block, lb_idx, arr_b, idx_b) = single_use_get(func, maps, q, z_body)?;
    if la_block != ab || lb_block != ab {
        return None;
    }
    if !is_array_i64(func, arr_a) || !is_array_i64(func, arr_b) {
        return None;
    }
    let s_defs: Vec<(BlockId, usize)> = def_sites(maps, s_cand);
    if s_defs.len() != 2 || s_defs.iter().any(|(_, ii)| *ii == usize::MAX) {
        return None;
    }
    let mut update_def: Option<(BlockId, usize)> = None;
    if t == s_cand {
        update_def = Some((ab, ai));
    } else {
        for (db, di) in &s_defs {
            match func.blocks.get(*db)?.instrs.get(*di)? {
                Instr::Copy { dst, src, .. } if *dst == s_cand && *src == t => {
                    if update_def.is_some() {
                        return None;
                    }
                    update_def = Some((*db, *di));
                }
                _ => {}
            }
        }
    }
    let update_def = update_def?;
    let mut init_def: Option<(BlockId, usize)> = None;
    for (db, di) in &s_defs {
        if (*db, *di) == update_def {
            continue;
        }
        if init_def.is_some() {
            return None;
        }
        match func.blocks.get(*db)?.instrs.get(*di)? {
            Instr::Const {
                lit: Lit::Int(0),
                dst,
                ..
            } if *dst == s_cand => {
                init_def = Some((*db, *di));
            }
            Instr::Copy { dst, src, .. } if *dst == s_cand => {
                let (tb, ti) = single_def_in(maps, *src)?;
                match func.blocks.get(tb)?.instrs.get(ti)? {
                    Instr::Const {
                        lit: Lit::Int(0), ..
                    } => {
                        if use_count_in(maps, *src) != 1 {
                            return None;
                        }
                        if tb != *db {
                            return None;
                        }
                        init_def = Some((*db, *di));
                    }
                    _ => return None,
                }
            }
            _ => return None,
        }
    }
    let init_def = init_def?;
    if !y_outer.contains(&init_def.0) {
        return None;
    }
    if !dom.dominates(init_def.0, z.header) {
        return None;
    }
    let mut store_site: Option<(BlockId, usize, Span, Local, Local)> = None;
    let mut ordered_outer: Vec<BlockId> = y_outer.iter().collect();
    ordered_outer.sort();
    for sb in ordered_outer {
        let count = func.blocks.get(sb).map(|b| b.instrs.len()).unwrap_or(0);
        for si in 0..count {
            match func.blocks.get(sb)?.instrs.get(si)? {
                Instr::ArraySet {
                    arr,
                    index,
                    value,
                    span,
                    ..
                } if *value == s_cand => {
                    if store_site.is_some() {
                        return None;
                    }
                    store_site = Some((sb, si, *span, *arr, *index));
                }
                _ => {}
            }
        }
    }
    let (store_block, store_idx, store_span, arr_c, idx_c) = store_site?;
    if !is_array_i64(func, arr_c) {
        return None;
    }
    if !dom.dominates(z.exit_bb, store_block) {
        return None;
    }
    if !dom.dominates(store_block, y.latch) {
        return None;
    }
    let mut s_use_sites: Vec<(BlockId, usize)> = sites_of(&maps.uses, s_cand).to_vec();
    if s_use_sites.iter().any(|(_, ui)| *ui == usize::MAX) {
        return None;
    }
    s_use_sites.sort();
    s_use_sites.dedup();
    let mut expected: Vec<(BlockId, usize)> = vec![(ab, ai), (store_block, store_idx)];
    expected.sort();
    expected.dedup();
    if s_use_sites != expected {
        return None;
    }
    let mut sites: Vec<(BlockId, usize)> = Vec::new();
    let mut ordered: Vec<BlockId> = union_blocks.iter().collect();
    ordered.sort();
    for b in ordered {
        if let Some(block) = func.blocks.get(b) {
            for (ii, ins) in block.instrs.iter().enumerate() {
                if ins.span() == UNKNOWN_SPAN {
                    continue;
                }
                if matches!(ins, Instr::ArrayGet { .. } | Instr::ArraySet { .. }) {
                    sites.push((b, ii));
                }
            }
        }
    }
    sites.sort();
    let mut triple_sites = vec![
        (la_block, la_idx),
        (lb_block, lb_idx),
        (store_block, store_idx),
    ];
    triple_sites.sort();
    if sites != triple_sites {
        return None;
    }
    let form_a = crate::bce::idx_affine(func, nest, dom, la_block, la_idx, idx_a, 0)?;
    let form_b = crate::bce::idx_affine(func, nest, dom, lb_block, lb_idx, idx_b, 0)?;
    let form_c = crate::bce::idx_affine(func, nest, dom, store_block, store_idx, idx_c, 0)?;
    let allowed_a = [x.iv, z.iv];
    let allowed_b = [z.iv, y.iv];
    let allowed_c = [x.iv, y.iv];
    let bad = !form_a.coeffs.iter().all(|(k, _)| allowed_a.contains(k))
        || !form_b.coeffs.iter().all(|(k, _)| allowed_b.contains(k))
        || !form_c.coeffs.iter().all(|(k, _)| allowed_c.contains(k));
    if !bad {
        return None;
    }
    Some(RoleSkeleton { store_span })
}

pub(crate) fn subscript_missed(
    func: &Function,
    dom: &DominatorTree,
    located: &[[LoopFacts; 3]],
) -> Option<(MissedReason, Span, i64, Option<Span>)> {
    if !plausible_shape(func) {
        return None;
    }
    if located.is_empty() {
        return None;
    }
    let maps = func_maps(func);
    if maps.truncated {
        return None;
    }
    for nest in located {
        let trip = nest[2].bound_const - nest[2].init_const;
        if let Some(skel) = role_skeleton(func, dom, nest, &maps) {
            return Some((MissedReason::SubscriptRole, skel.store_span, trip, None));
        }
    }
    None
}

fn plausible_shape(func: &Function) -> bool {
    let mut has_mul = false;
    let mut has_set = false;
    for block in &func.blocks {
        for ins in &block.instrs {
            match ins {
                Instr::Arith {
                    op: ArithOp::Mul,
                    kind: NumKind::Int,
                    ..
                } => has_mul = true,
                Instr::ArraySet { .. } => has_set = true,
                _ => {}
            }
            if has_mul && has_set {
                return true;
            }
        }
    }
    false
}

pub fn to_diagnostics(lints: &[PerfLint]) -> Vec<Diagnostic> {
    lints
        .iter()
        .map(|l| {
            let code = match l.code {
                PerfCode::P101 => Code::P101,
                PerfCode::P102 => Code::P102,
                PerfCode::P201 => Code::P201,
                PerfCode::P202 => Code::P202,
                PerfCode::P203 => Code::P203,
            };
            Diagnostic::new(code, l.message.clone())
                .with_span(l.span)
                .with_hint(l.hint.clone())
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    fn lower_module(src: &str) -> Module {
        let m = crate::test_support::resolve_for_lowering(src);
        crate::lower::lower(&m).expect("lower")
    }

    fn opt_module(src: &str) -> Module {
        let mut module = lower_module(src);
        crate::opt::optimize_lir(&mut module, 1, "Main");
        module
    }

    fn matmul_src() -> String {
        std::fs::read_to_string(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../benches/compute/matmul/main.rnx"
        ))
        .expect("matmul bench")
    }

    fn variant(base: &str, from: &str, to: &str) -> String {
        let out = base.replacen(from, to, 1);
        assert_ne!(out, base, "variant anchor missing: {from}");
        assert!(
            base.matches(from).count() == 1,
            "variant anchor not unique: {from}"
        );
        out
    }

    fn lints_of(module: &Module) -> &[PerfLint] {
        &module.perf_lints
    }

    fn codes(module: &Module) -> Vec<PerfCode> {
        lints_of(module).iter().map(|l| l.code).collect()
    }

    fn receipt_kinds(module: &Module) -> Vec<ReceiptKind> {
        module.transform_receipts.iter().map(|r| r.kind).collect()
    }

    fn has_accum_receipt(module: &Module) -> bool {
        module
            .transform_receipts
            .iter()
            .any(|r| matches!(r.kind, ReceiptKind::AccumV1 | ReceiptKind::AccumPeel))
    }

    fn p201_lints(module: &Module) -> Vec<&PerfLint> {
        lints_of(module)
            .iter()
            .filter(|l| l.code == PerfCode::P201)
            .collect()
    }

    #[test]
    fn matmul_256_fires_p101_only() {
        let module = opt_module(&matmul_src());
        assert_eq!(
            receipt_kinds(&module),
            vec![ReceiptKind::AccumV1, ReceiptKind::BceVersioned]
        );
        assert_eq!(codes(&module), vec![PerfCode::P101, PerfCode::P102]);
    }

    #[test]
    fn alias_variant_fires_p201_alias() {
        let src = variant(&matmul_src(), "c[x * n + y] = s;", "a[x * n + y] = s;");
        let module = opt_module(&src);
        assert!(!has_accum_receipt(&module));
        let p201 = p201_lints(&module);
        assert_eq!(p201.len(), 1);
        assert!(p201[0].message.contains("may alias"));
        assert!(p201[0].message.contains("ignore this"));
    }

    #[test]
    fn garbage_variant_fires_p201_zeroinit_with_peel_note() {
        let src = variant(&matmul_src(), "c.push(0);", "c.push(7);");
        let module = opt_module(&src);
        let kinds = receipt_kinds(&module);
        assert!(kinds.contains(&ReceiptKind::AccumPeel));
        assert!(!kinds.contains(&ReceiptKind::AccumV1));
        let mut p101 = 0;
        let mut p102 = 0;
        let mut p201 = 0;
        for l in lints_of(&module) {
            match l.code {
                PerfCode::P101 => p101 += 1,
                PerfCode::P102 => p102 += 1,
                PerfCode::P201 => {
                    p201 += 1;
                    assert!(l.message.contains("zero-initialization"));
                }
                PerfCode::P202 | PerfCode::P203 => {
                    panic!("unexpected {:?} on garbage matmul variant: {l:?}", l.code)
                }
            }
        }
        assert_eq!(p101, 1);
        assert_eq!(p201, 1);
        assert!(p102 <= 1, "at most the checksum note");
    }

    #[test]
    fn smalltrip_variant_fires_p201_costgate() {
        let src = variant(&matmul_src(), "while y < n {", "while y < 4 {");
        let module = opt_module(&src);
        assert!(!has_accum_receipt(&module));
        let p201 = p201_lints(&module);
        assert_eq!(p201.len(), 1);
        assert!(p201[0].message.contains("trip count below"));
    }

    #[test]
    fn subscript_variant_fires_p201_subscript_role() {
        let src = variant(&matmul_src(), "a[x * n + z]", "a[y * n + z]");
        let module = opt_module(&src);
        assert!(!has_accum_receipt(&module));
        let p201 = p201_lints(&module);
        assert_eq!(p201.len(), 1);
        assert!(p201[0].message.contains("unexpected loop"));
    }

    #[test]
    fn tiny_nest_fires_no_p201() {
        let src = matmul_src().replace("let n = 256;", "let n = 4;");
        let module = opt_module(&src);
        assert!(!has_accum_receipt(&module));
        assert!(p201_lints(&module).is_empty());
    }

    const STENCIL: &str = "fn Main(): Int {\n    let n = 32;\n    let a: Array<Int> = [];\n    let b: Array<Int> = [];\n    let c: Array<Int> = [];\n    let i = 0;\n    while i < n * n {\n        a.push(0);\n        b.push(0);\n        c.push(0);\n        i = i + 1;\n    }\n    let x = 0;\n    while x < n {\n        let y = 0;\n        while y < n {\n            let z = 0;\n            while z < n {\n                c[(x * n + y + z) % (n * n)] = a[x * n + z] + b[z * n + y];\n                z = z + 1;\n            }\n            y = y + 1;\n        }\n        x = x + 1;\n    }\n    return c[0];\n}\n";

    const FLOAT_MM: &str = "fn Main(): Float {\n    let n = 32;\n    let a: Array<Float> = [];\n    let b: Array<Float> = [];\n    let c: Array<Float> = [];\n    let i = 0;\n    while i < n * n {\n        a.push(0.0);\n        b.push(0.0);\n        c.push(0.0);\n        i = i + 1;\n    }\n    let x = 0;\n    while x < n {\n        let y = 0;\n        while y < n {\n            let s = 0.0;\n            let z = 0;\n            while z < n {\n                s = s + a[x * n + z] * b[z * n + y];\n                z = z + 1;\n            }\n            c[x * n + y] = s;\n            y = y + 1;\n        }\n        x = x + 1;\n    }\n    return c[0];\n}\n";

    const NEST_CALL: &str = "fn Main(): Int {\n    let n = 32;\n    let a: Array<Int> = [];\n    let b: Array<Int> = [];\n    let c: Array<Int> = [];\n    let i = 0;\n    while i < n * n {\n        a.push(0);\n        b.push(0);\n        c.push(0);\n        i = i + 1;\n    }\n    let x = 0;\n    while x < n {\n        let y = 0;\n        while y < n {\n            let s = 0;\n            let z = 0;\n            while z < n {\n                s = s + a[x * n + z] * b[z * n + y];\n                println!(\"z:\", z);\n                z = z + 1;\n            }\n            c[x * n + y] = s;\n            y = y + 1;\n        }\n        x = x + 1;\n    }\n    return c[0];\n}\n";

    const NEST_EXIT: &str = "fn Main(): Int {\n    let n = 32;\n    let a: Array<Int> = [];\n    let b: Array<Int> = [];\n    let c: Array<Int> = [];\n    let i = 0;\n    while i < n * n {\n        a.push(0);\n        b.push(0);\n        c.push(0);\n        i = i + 1;\n    }\n    let x = 0;\n    while x < n {\n        let y = 0;\n        while y < n {\n            let s = 0;\n            let z = 0;\n            while z < n {\n                s = s + a[x * n + z] * b[z * n + y];\n                if s > 1000000 {\n                    return s;\n                }\n                z = z + 1;\n            }\n            c[x * n + y] = s;\n            y = y + 1;\n        }\n        x = x + 1;\n    }\n    return c[0];\n}\n";

    const SINGLE_SUM: &str = "fn Main(): Int {\n    let a = [10, 20, 30, 40];\n    let s = 0;\n    let i = 0;\n    while i < 4 {\n        s = s + a[i] * 2;\n        i = i + 1;\n    }\n    return s;\n}\n";

    const BUILDER: &str = "fn Main(): Int {\n    let out: Array<Int> = [];\n    let i = 0;\n    while i < 64 {\n        out.push(i * 2);\n        i = i + 1;\n    }\n    return out[3];\n}\n";

    #[test]
    fn near_miss_shapes_stay_silent() {
        for (name, src) in [
            ("stencil", STENCIL),
            ("float", FLOAT_MM),
            ("call", NEST_CALL),
            ("exit", NEST_EXIT),
            ("single", SINGLE_SUM),
            ("builder", BUILDER),
        ] {
            let module = opt_module(src);
            assert!(
                module.perf_lints.is_empty(),
                "{name} fired {:?}",
                module.perf_lints
            );
        }
    }

    const SCAN_NEST: &str = "fn Main(): Int {\n    let n = 64;\n    let m = 32;\n    let keys: Array<Int> = [];\n    let table: Array<Int> = [];\n    let out: Array<Int> = [];\n    let i = 0;\n    while i < 2048 {\n        keys.push(i % 97);\n        table.push((i * 3) % 101);\n        out.push(0);\n        i = i + 1;\n    }\n    let o = 0;\n    while o < n {\n        let needle = keys[o];\n        let found = -1;\n        let k = 0;\n        while k < m {\n            if table[k] == needle {\n                found = k;\n                break;\n            }\n            k = k + 1;\n        }\n        out[o] = found;\n        o = o + 1;\n    }\n    return out[0] + out[1];\n}\n";

    const SCAN_NEST_STR: &str = "fn Main(): Int {\n    let n = 64;\n    let m = 32;\n    let keys: Array<String> = [];\n    let table: Array<String> = [];\n    let out: Array<Int> = [];\n    let i = 0;\n    while i < 64 {\n        keys.push(\"k\");\n        table.push(\"v\");\n        out.push(0);\n        i = i + 1;\n    }\n    let o = 0;\n    while o < n {\n        let needle = keys[o];\n        let found = -1;\n        let k = 0;\n        while k < m {\n            if table[k] == needle {\n                found = k;\n                break;\n            }\n            k = k + 1;\n        }\n        out[o] = found;\n        o = o + 1;\n    }\n    return out[0];\n}\n";

    const INDEXOF_NEST: &str = "fn Main(): Int {\n    let n = 64;\n    let hay = \"abcdefghijklmnopqrstuvwxyz0123456789\";\n    let needles: Array<String> = [];\n    let outs: Array<Int> = [];\n    let q = 0;\n    while q < 32 {\n        needles.push(\"zz\");\n        outs.push(0);\n        q = q + 1;\n    }\n    let o = 0;\n    while o < n {\n        outs[o] = hay.indexOf(needles[o]);\n        o = o + 1;\n    }\n    return outs[0] + outs[1];\n}\n";

    const CONCAT_ACCUM: &str = "fn Main(): Int {\n    let n = 64;\n    let s = \"\";\n    let i = 0;\n    while i < n {\n        s = s + \"ab\";\n        i = i + 1;\n    }\n    println!(\"RESULT\", s);\n    return 0;\n}\n";

    const CONCAT_METHOD_ACCUM: &str = "fn Main(): Int {\n    let n = 64;\n    let s = \"\";\n    let i = 0;\n    while i < n {\n        s = s.concat(\"ab\");\n        i = i + 1;\n    }\n    println!(\"RESULT\", s);\n    return 0;\n}\n";

    const INNER_ALLOC: &str = "fn Main(): Int {\n    let n = 64;\n    let out: Array<Int> = [];\n    let buf: Array<Int> = [];\n    let i = 0;\n    while i < n {\n        buf = [];\n        buf.push(i);\n        buf.push(i * 2);\n        out.push(buf[0] + buf[1]);\n        i = i + 1;\n    }\n    return buf[0] + out[0];\n}\n";

    const SCAN_SINGLE: &str = "fn Main(): Int {\n    let table: Array<Int> = [];\n    let i = 0;\n    while i < 128 {\n        table.push(i * 3);\n        i = i + 1;\n    }\n    let needle = 42;\n    let found = -1;\n    let k = 0;\n    while k < 128 {\n        if table[k] == needle {\n            found = k;\n            break;\n        }\n        k = k + 1;\n    }\n    return found;\n}\n";

    const SCAN_NOEXIT: &str = "fn Main(): Int {\n    let n = 64;\n    let m = 32;\n    let table: Array<Int> = [];\n    let out: Array<Int> = [];\n    let i = 0;\n    while i < 2048 {\n        table.push(i % 5);\n        out.push(0);\n        i = i + 1;\n    }\n    let o = 0;\n    while o < n {\n        let c = 0;\n        let k = 0;\n        while k < m {\n            if table[k] == 3 {\n                c = c + 1;\n            }\n            k = k + 1;\n        }\n        out[o] = c;\n        o = o + 1;\n    }\n    return out[0];\n}\n";

    const SCAN_DISPATCH: &str = "fn Main(): Int {\n    let n = 64;\n    let ops: Array<Int> = [];\n    let keys: Array<Int> = [];\n    let i = 0;\n    while i < 4 {\n        ops.push(i);\n        i = i + 1;\n    }\n    let q = 0;\n    while q < 64 {\n        keys.push(q % 4);\n        q = q + 1;\n    }\n    let o = 0;\n    let acc = 0;\n    while o < n {\n        let needle = keys[o];\n        let k = 0;\n        while k < 4 {\n            if ops[k] == needle {\n                acc = acc + k;\n                break;\n            }\n            k = k + 1;\n        }\n        o = o + 1;\n    }\n    return acc;\n}\n";

    const SCAN_MAPFILTER: &str = "fn Main(): Int {\n    let a: Array<Int> = [];\n    let i = 0;\n    while i < 64 {\n        a.push(i);\n        i = i + 1;\n    }\n    let b = a.map((x) => x * 2);\n    let c = b.filter((x) => x == 4);\n    return c[0];\n}\n";

    const SCAN_DYNCALL: &str = "class Box {\n    fn get(self, i: Int): Int {\n        return i * 2;\n    }\n}\nfn Main(): Int {\n    let n = 64;\n    let m = 32;\n    let b = new Box();\n    let o = 0;\n    let acc = 0;\n    while o < n {\n        let k = 0;\n        while k < m {\n            if b.get(k) == o {\n                acc = acc + 1;\n                break;\n            }\n            k = k + 1;\n        }\n        o = o + 1;\n    }\n    return acc;\n}\n";

    const INDEXOF_CONST: &str = "fn Main(): Int {\n    let hay = \"abcdefghijklmnopqrstuvwxyz\";\n    let at = hay.indexOf(\"mn\");\n    return at;\n}\n";

    const CONCAT_SMALL: &str = "fn Main(): Int {\n    let s = \"\";\n    let i = 0;\n    while i < 3 {\n        s = s + \"ab\";\n        i = i + 1;\n    }\n    println!(\"RESULT\", s);\n    return 0;\n}\n";

    const CONCAT_DEAD: &str = "fn Main(): Int {\n    let n = 64;\n    let s = \"\";\n    let i = 0;\n    while i < n {\n        s = s + \"ab\";\n        i = i + 1;\n    }\n    return n;\n}\n";

    const CONCAT_FRESH: &str = "fn Main(): Int {\n    let n = 64;\n    let total = 0;\n    let i = 0;\n    while i < n {\n        let t = \"x\" + \"y\";\n        total = total + 1;\n        i = i + 1;\n    }\n    println!(\"RESULT\", total);\n    return 0;\n}\n";

    fn p202_lints(module: &Module) -> Vec<&PerfLint> {
        module
            .perf_lints
            .iter()
            .filter(|l| l.code == PerfCode::P202)
            .collect()
    }

    fn p203_lints(module: &Module) -> Vec<&PerfLint> {
        module
            .perf_lints
            .iter()
            .filter(|l| l.code == PerfCode::P203)
            .collect()
    }

    #[test]
    fn nested_scan_fires_p202() {
        let module = opt_module(SCAN_NEST);
        let fires = p202_lints(&module);
        assert_eq!(fires.len(), 1, "{:?}", module.perf_lints);
        assert!(
            fires[0]
                .message
                .contains("linear scan over array of length 32")
        );
        assert!(fires[0].message.contains("inside loop of 64 iterations"));
        assert!(fires[0].message.contains("2048 comparisons"));
        assert!(fires[0].hint.contains("lookup table"));
    }

    #[test]
    fn nested_str_scan_fires_p202() {
        let module = opt_module(SCAN_NEST_STR);
        let fires = p202_lints(&module);
        assert_eq!(fires.len(), 1, "{:?}", module.perf_lints);
        assert!(fires[0].message.contains("linear scan over string"));
    }

    #[test]
    fn indexof_in_loop_fires_p202() {
        let module = opt_module(INDEXOF_NEST);
        let fires = p202_lints(&module);
        assert_eq!(fires.len(), 1, "{:?}", module.perf_lints);
        assert!(fires[0].message.contains("indexOf"));
        assert!(fires[0].hint.contains("precomputed"));
    }

    #[test]
    fn concat_accum_fires_p203() {
        let module = opt_module(CONCAT_ACCUM);
        let fires = p203_lints(&module);
        assert_eq!(fires.len(), 1, "{:?}", module.perf_lints);
        assert!(fires[0].message.contains("rebuilt by concatenation"));
        assert!(fires[0].message.contains("64 iterations"));
        assert!(fires[0].hint.contains("push and join"));
    }

    #[test]
    fn concat_method_accum_fires_p203() {
        let module = opt_module(CONCAT_METHOD_ACCUM);
        let fires = p203_lints(&module);
        assert_eq!(fires.len(), 1, "{:?}", module.perf_lints);
    }

    #[test]
    fn inner_alloc_fires_p203() {
        let module = opt_module(INNER_ALLOC);
        let fires = p203_lints(&module);
        assert_eq!(fires.len(), 1, "{:?}", module.perf_lints);
        assert!(fires[0].message.contains("reallocated on every iteration"));
    }

    #[test]
    fn p202_p203_near_miss_shapes_stay_silent() {
        for (name, src) in [
            ("single", SCAN_SINGLE),
            ("noexit", SCAN_NOEXIT),
            ("dispatch", SCAN_DISPATCH),
            ("mapfilter", SCAN_MAPFILTER),
            ("dyncall", SCAN_DYNCALL),
            ("builder", BUILDER),
            ("small", CONCAT_SMALL),
            ("dead", CONCAT_DEAD),
            ("fresh", CONCAT_FRESH),
            ("constidx", INDEXOF_CONST),
        ] {
            let module = opt_module(src);
            let fires: Vec<&PerfLint> = module
                .perf_lints
                .iter()
                .filter(|l| matches!(l.code, PerfCode::P202 | PerfCode::P203))
                .collect();
            assert!(fires.is_empty(), "{name} fired {fires:?}");
        }
    }

    #[test]
    fn p202_p203_stream_matches_across_jobs() {
        for src in [SCAN_NEST, INDEXOF_NEST, CONCAT_ACCUM, INNER_ALLOC] {
            let seq = opt_module(src);
            let mut par = lower_module(src);
            crate::opt::optimize_lir_parallel(&mut par, 1, "Main", 4);
            let seq_lints: Vec<&PerfLint> = seq
                .perf_lints
                .iter()
                .filter(|l| matches!(l.code, PerfCode::P202 | PerfCode::P203))
                .collect();
            let par_lints: Vec<&PerfLint> = par
                .perf_lints
                .iter()
                .filter(|l| matches!(l.code, PerfCode::P202 | PerfCode::P203))
                .collect();
            assert_eq!(
                format!("{seq_lints:?}"),
                format!("{par_lints:?}"),
                "jobs diverge"
            );
        }
    }

    #[test]
    fn p202_p203_diagnostics_carry_warn_codes() {
        for (src, code) in [
            (SCAN_NEST, Code::P202),
            (INDEXOF_NEST, Code::P202),
            (CONCAT_ACCUM, Code::P203),
            (INNER_ALLOC, Code::P203),
        ] {
            let module = opt_module(src);
            let diags = to_diagnostics(&module.perf_lints);
            assert_eq!(diags.len(), 1, "{code:?}: {diags:?}");
            assert_eq!(diags[0].code, code);
            assert!(diags[0].code.is_warning());
            assert!(diags[0].code.is_perf_lint());
            assert!(!diags[0].code.is_perf_note());
            assert!(diags[0].hint.is_some());
        }
    }

    fn lower_bench(path: &str) -> Option<Module> {
        let dir = crate::scratch::dir("perflint");
        std::fs::create_dir_all(&dir).ok()?;
        let src = std::fs::read_to_string(path).ok()?;
        std::fs::write(dir.join("main.rnx"), &src).ok()?;
        let g = frontend::modules::ModuleGraph::build(&dir.join("main.rnx")).ok()?;
        let mut m = g.resolve().ok()?;
        if !frontend::desugar::desugar(&mut m).is_empty() {
            return None;
        }
        let mut out = crate::lower::lower(&m).ok()?;
        crate::opt::optimize_lir(&mut out, 1, "Main");
        Some(out)
    }

    #[test]
    fn corpus_receipt_note_audit() {
        let root = concat!(env!("CARGO_MANIFEST_DIR"), "/../../benches");
        let mut kinds: Vec<String> = Vec::new();
        for sub in ["compute", "memory"] {
            let dir = format!("{root}/{sub}");
            let mut subs: Vec<String> = Vec::new();
            for e in std::fs::read_dir(&dir).expect("read benches") {
                let e = e.expect("entry");
                if e.path().is_dir() {
                    subs.push(e.file_name().to_string_lossy().to_string());
                }
            }
            subs.sort();
            for kind in subs {
                kinds.push(format!("{sub}/{kind}"));
            }
        }
        kinds.sort();
        assert!(kinds.len() >= 7, "corpus too small: {kinds:?}");
        let mut p101 = 0usize;
        let mut p102 = 0usize;
        let mut p201: Vec<String> = Vec::new();
        let mut p202: Vec<String> = Vec::new();
        let mut p203: Vec<String> = Vec::new();
        for kind in &kinds {
            let module = lower_bench(&format!("{root}/{kind}/main.rnx")).expect("bench lowers");
            let mut notes: Vec<(ReceiptKind, Span)> = Vec::new();
            for lint in &module.perf_lints {
                match lint.code {
                    PerfCode::P101 => {
                        p101 += 1;
                        let kind = module
                            .transform_receipts
                            .iter()
                            .find(|r| r.func == lint.func && r.span == lint.span)
                            .map(|r| r.kind);
                        assert!(
                            matches!(
                                kind,
                                Some(ReceiptKind::AccumV1) | Some(ReceiptKind::AccumPeel)
                            ),
                            "{kind:?} P101 without receipt: {lint:?}"
                        );
                        notes.push((kind.expect("receipt"), lint.span));
                    }
                    PerfCode::P102 => {
                        p102 += 1;
                        assert!(
                            module.transform_receipts.iter().any(|r| r.func == lint.func
                                && r.kind == ReceiptKind::BceVersioned
                                && r.span == lint.span),
                            "{kind} P102 without receipt: {lint:?}"
                        );
                    }
                    PerfCode::P201 => p201.push(format!("{kind}:{}", lint.func)),
                    PerfCode::P202 => p202.push(format!(
                        "{kind}:{}@{}..{} {}",
                        lint.func, lint.span.start, lint.span.end, lint.message
                    )),
                    PerfCode::P203 => p203.push(format!(
                        "{kind}:{}@{}..{} {}",
                        lint.func, lint.span.start, lint.span.end, lint.message
                    )),
                }
            }
            for receipt in &module.transform_receipts {
                let covered = module.perf_lints.iter().any(|l| {
                    l.func == receipt.func
                        && l.span == receipt.span
                        && match receipt.kind {
                            ReceiptKind::AccumV1 | ReceiptKind::AccumPeel => {
                                l.code == PerfCode::P101
                            }
                            ReceiptKind::BceVersioned => l.code == PerfCode::P102,
                        }
                });
                assert!(covered, "{kind} receipt without note: {receipt:?}");
            }
            for missed in &module.missed_reductions {
                let gated = missed.inner_trip >= accum::MIN_ACCUM_TRIP;
                let covered = module.perf_lints.iter().any(|l| {
                    l.code == PerfCode::P201 && l.func == missed.func && l.span == missed.span
                });
                assert_eq!(
                    covered, gated,
                    "{kind} missed record coverage wrong: {missed:?}"
                );
            }
        }
        assert!(p201.is_empty(), "P201 fired on corpus: {p201:?}");
        assert!(p202.is_empty(), "P202 fired on corpus: {p202:?}");
        assert!(p203.is_empty(), "P203 fired on corpus: {p203:?}");
        eprintln!("corpus audit: kinds={kinds:?} p101={p101} p102={p102}");
    }

    #[test]
    fn lint_stream_matches_across_jobs() {
        let src = matmul_src();
        let seq = opt_module(&src);
        let mut par = lower_module(&src);
        crate::opt::optimize_lir_parallel(&mut par, 1, "Main", 4);
        assert_eq!(
            format!("{:?}", seq.transform_receipts),
            format!("{:?}", par.transform_receipts)
        );
        assert_eq!(
            format!("{:?}", seq.perf_lints),
            format!("{:?}", par.perf_lints)
        );
    }

    fn line_of(src: &str, offset: u32) -> String {
        let off = (offset as usize).min(src.len());
        let start = src[..off].rfind('\n').map(|i| i + 1).unwrap_or(0);
        let end = src[off..].find('\n').map(|i| off + i).unwrap_or(src.len());
        src[start..end].to_string()
    }

    #[test]
    fn receipt_spans_resolve_to_source_lines() {
        let src = matmul_src();
        let module = opt_module(&src);
        assert!(!module.transform_receipts.is_empty());
        for receipt in &module.transform_receipts {
            assert!(
                (receipt.span.start as usize) < src.len(),
                "receipt span out of range: {receipt:?}"
            );
            let line = line_of(&src, receipt.span.start);
            match receipt.kind {
                ReceiptKind::AccumV1 | ReceiptKind::AccumPeel => {
                    assert!(line.contains("c["), "store line: {line}");
                }
                ReceiptKind::BceVersioned => {
                    assert!(line.contains("while"), "header line: {line}");
                }
            }
        }
        for lint in &module.perf_lints {
            assert!((lint.span.start as usize) < src.len());
        }
    }

    #[test]
    fn perflint_row_present_and_bounded() {
        let mut module = lower_module(&matmul_src());
        let t = crate::opt::optimize_lir_timed(&mut module, 1, "Main");
        let rows = t.sub_rows();
        assert_eq!(rows.len(), 14);
        assert_eq!(rows[13].0, "opt_perflint");
        assert_eq!(rows.iter().map(|(_, d)| *d).sum::<Duration>(), t.total());
        assert!(
            t.perflint < Duration::from_millis(50),
            "perflint took {:?}",
            t.perflint
        );
        eprintln!("opt_perflint on matmul-256: {:?}", t.perflint);
    }

    const VERSION_PROBE: &str = "fn Main(n: Int, a: Array<Int>): Int {\n    let i = 0;\n    let s = 0;\n    while i < n {\n        s = s + a[i];\n        i = i + 1;\n    }\n    return s;\n}\n";

    #[test]
    fn versioned_loop_fires_p102_with_receipt() {
        let module = opt_module(VERSION_PROBE);
        let kinds = receipt_kinds(&module);
        assert!(
            kinds.contains(&ReceiptKind::BceVersioned),
            "no version receipt: {kinds:?}"
        );
        let p102: Vec<&PerfLint> = lints_of(&module)
            .iter()
            .filter(|l| l.code == PerfCode::P102)
            .collect();
        assert_eq!(
            p102.len(),
            kinds
                .iter()
                .filter(|k| **k == ReceiptKind::BceVersioned)
                .count()
        );
        assert!(p102.iter().all(|l| l.message.contains("versioned")));
    }

    const INLINE_VERSION_PROBE: &str = "fn Fill(n: Int, a: Array<Int>): Int {\n    let i = 0;\n    let s = 0;\n    while i < n {\n        s = s + a[i];\n        i = i + 1;\n    }\n    return s;\n}\nfn Main(): Int {\n    let a: Array<Int> = [];\n    a.push(1);\n    a.push(2);\n    a.push(3);\n    return Fill(3, a);\n}\n";

    #[test]
    fn gated_scan_off_drops_search_lints_keeps_receipt_notes() {
        let scan = opt_module(SCAN_NEST);
        let on = lint_module_with_cache_gated(&scan, &[], true);
        assert_eq!(on, scan.perf_lints);
        assert_eq!(
            on.iter()
                .filter(|l| l.code == PerfCode::P202)
                .count(),
            1,
            "{on:?}"
        );
        let off = lint_module_with_cache_gated(&scan, &[], false);
        let want_off: Vec<PerfLint> = on
            .iter()
            .filter(|l| !matches!(l.code, PerfCode::P202 | PerfCode::P203))
            .cloned()
            .collect();
        assert_eq!(off, want_off);
        let matmul = opt_module(&matmul_src());
        let matmul_off = lint_module_with_cache_gated(&matmul, &[], false);
        assert!(matmul_off.iter().any(|l| l.code == PerfCode::P101));
        assert!(matmul_off.iter().any(|l| l.code == PerfCode::P102));
        assert_eq!(matmul_off, matmul.perf_lints);
    }

    #[test]
    fn perf_scan_gate_in_opt_drops_search_lints_only() {
        let mut gated = lower_module(SCAN_NEST);
        crate::opt::optimize_lir_timed_with_perf_scan(&mut gated, 1, "Main", false);
        assert!(p202_lints(&gated).is_empty(), "{:?}", gated.perf_lints);
        assert!(p203_lints(&gated).is_empty(), "{:?}", gated.perf_lints);
        let mut full = lower_module(SCAN_NEST);
        crate::opt::optimize_lir_timed_with_perf_scan(&mut full, 1, "Main", true);
        assert_eq!(p202_lints(&full).len(), 1, "{:?}", full.perf_lints);
        let want: Vec<PerfLint> = full
            .perf_lints
            .iter()
            .filter(|l| !matches!(l.code, PerfCode::P202 | PerfCode::P203))
            .cloned()
            .collect();
        assert_eq!(gated.perf_lints, want);
        assert_eq!(gated.functions.len(), full.functions.len());
    }

    #[test]
    fn library_opt_skips_search_scan() {
        let mut lib = lower_module(SCAN_NEST);
        crate::opt::optimize_lir_lib(&mut lib, 1);
        assert!(!lib.functions.is_empty());
        assert!(
            lib.perf_lints
                .iter()
                .all(|l| !matches!(l.code, PerfCode::P202 | PerfCode::P203)),
            "{:?}",
            lib.perf_lints
        );
    }

    #[test]
    fn dead_function_records_are_dropped() {
        let module = opt_module(INLINE_VERSION_PROBE);
        assert_eq!(
            module.functions.iter().filter(|f| &*f.name == "Fill").count(),
            0
        );
        assert!(
            module.transform_receipts.iter().all(|r| &*r.func == "Main"),
            "{:?}",
            module.transform_receipts
        );
        assert!(module.missed_reductions.iter().all(|r| &*r.func == "Main"));
        for receipt in &module.transform_receipts {
            assert!(
                module
                    .perf_lints
                    .iter()
                    .any(|l| l.func == receipt.func && l.span == receipt.span),
                "receipt without note: {receipt:?}"
            );
        }
    }
}
