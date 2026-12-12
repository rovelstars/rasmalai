use crate::instr::*;
use crate::licm::{BlockSet, DominatorTree, NaturalLoop};
use crate::opt::instr_dst;
use diagnostics::Span;
use std::collections::{BTreeMap, BTreeSet};

pub(crate) struct DefMap {
    by_local: Vec<Vec<(BlockId, usize)>>,
}

impl DefMap {
    pub(crate) fn build(func: &Function) -> DefMap {
        let mut entries: Vec<(Local, BlockId, usize)> = Vec::new();
        let mut widest = func.locals.len();
        for (bi, block) in func.blocks.iter().enumerate() {
            for (ii, ins) in block.instrs.iter().enumerate() {
                if let Some(dst) = instr_dst(ins) {
                    entries.push((dst, bi, ii));
                    widest = widest.max(dst as usize + 1);
                }
                if let Instr::Call { dsts, err, .. } = ins {
                    let mut seen_here: Vec<Local> = Vec::new();
                    for dst in dsts.iter().chain(err.iter()) {
                        if !seen_here.contains(dst) {
                            seen_here.push(*dst);
                            entries.push((*dst, bi, ii));
                            widest = widest.max(*dst as usize + 1);
                        }
                    }
                }
                if let Instr::Defer { body, .. } = ins {
                    for nested in body {
                        if let Some(dst) = instr_dst(nested) {
                            entries.push((dst, bi, ii));
                            widest = widest.max(dst as usize + 1);
                        }
                    }
                }
            }
            if let Terminator::BrErr { catch_bind, .. } = &block.term {
                entries.push((*catch_bind, bi, usize::MAX));
                widest = widest.max(*catch_bind as usize + 1);
            }
        }
        let mut by_local: Vec<Vec<(BlockId, usize)>> = vec![Vec::new(); widest];
        for (local, bi, ii) in entries {
            if (local as usize) < by_local.len() {
                by_local[local as usize].push((bi, ii));
            }
        }
        DefMap { by_local }
    }

    pub(crate) fn get(&self, local: Local) -> &[(BlockId, usize)] {
        match self.by_local.get(local as usize) {
            Some(defs) => defs,
            None => &[],
        }
    }
}

pub(crate) fn all_defs(func: &Function, local: Local) -> Vec<(BlockId, usize)> {
    DefMap::build(func).get(local).to_vec()
}

pub(crate) struct AliasClasses {
    parent: Vec<Local>,
    members: Vec<Vec<Local>>,
    canon: Vec<Local>,
}

impl AliasClasses {
    pub(crate) fn build(func: &Function) -> AliasClasses {
        let mut widest = func.locals.len();
        for block in &func.blocks {
            for ins in &block.instrs {
                let pair = match ins {
                    Instr::Copy { dst, src, .. } | Instr::Cast { dst, src, .. } => {
                        Some((*dst, *src))
                    }
                    _ => None,
                };
                if let Some((dst, src)) = pair {
                    widest = widest.max(dst as usize + 1).max(src as usize + 1);
                }
            }
        }
        let mut uf = AliasClasses {
            parent: (0..widest as Local).collect(),
            members: Vec::new(),
            canon: Vec::new(),
        };
        uf.members = (0..widest).map(|i| vec![i as Local]).collect();
        uf.canon = (0..widest as Local).collect();
        for block in &func.blocks {
            for ins in &block.instrs {
                if let Instr::Copy { dst, src, .. } | Instr::Cast { dst, src, .. } = ins {
                    uf.union(*dst, *src);
                }
            }
        }
        uf
    }

    fn find(&mut self, mut x: Local) -> Local {
        let mut root = x;
        while self.parent[root as usize] != root {
            root = self.parent[root as usize];
        }
        while self.parent[x as usize] != x {
            let next = self.parent[x as usize];
            self.parent[x as usize] = root;
            x = next;
        }
        root
    }

    fn union(&mut self, a: Local, b: Local) {
        let (ra, rb) = (self.find(a), self.find(b));
        if ra == rb {
            return;
        }
        let (root, other) = if ra < rb { (ra, rb) } else { (rb, ra) };
        self.parent[other as usize] = root;
        let moved = std::mem::take(&mut self.members[other as usize]);
        let mut all = std::mem::take(&mut self.members[root as usize]);
        all.extend(moved);
        all.sort_unstable();
        self.members[root as usize] = all;
        self.canon[root as usize] = self.members[root as usize][0];
    }

    pub(crate) fn aliases(&self, arr: Local) -> BTreeSet<Local> {
        match self.parent.get(arr as usize) {
            Some(_) => {
                let mut root = arr;
                while self.parent[root as usize] != root {
                    root = self.parent[root as usize];
                }
                self.members[root as usize].iter().copied().collect()
            }
            None => BTreeSet::from([arr]),
        }
    }

    pub(crate) fn root(&self, arr: Local) -> Local {
        match self.parent.get(arr as usize) {
            Some(_) => {
                let mut root = arr;
                while self.parent[root as usize] != root {
                    root = self.parent[root as usize];
                }
                self.canon[root as usize]
            }
            None => arr,
        }
    }

    pub(crate) fn same_class(&self, a: Local, b: Local) -> bool {
        if a == b {
            return true;
        }
        match (self.parent.get(a as usize), self.parent.get(b as usize)) {
            (Some(_), Some(_)) => self.root(a) == self.root(b),
            _ => false,
        }
    }
}

pub(crate) struct CleanCache {
    entries: std::collections::BTreeMap<(Option<BlockId>, BlockId, Local), (Vec<bool>, Vec<bool>)>,
}

impl CleanCache {
    pub(crate) fn new() -> CleanCache {
        CleanCache {
            entries: std::collections::BTreeMap::new(),
        }
    }

    fn sets(
        &mut self,
        func: &Function,
        start: BlockId,
        stop: Option<BlockId>,
        iv: Local,
    ) -> &(Vec<bool>, Vec<bool>) {
        let key = (stop, start, iv);
        self.entries.entry(key).or_insert_with(|| {
            let n = func.blocks.len();
            let mut clean = vec![false; n];
            let mut dirty = vec![false; n];
            let mut seen_clean = vec![false; n];
            let mut seen_dirty = vec![false; n];
            let mut stack: Vec<(BlockId, bool)> = vec![(start, false)];
            while let Some((b, d)) = stack.pop() {
                if b >= n || stop == Some(b) {
                    continue;
                }
                if d {
                    if seen_dirty[b] {
                        continue;
                    }
                    seen_dirty[b] = true;
                } else if seen_clean[b] {
                    continue;
                } else {
                    seen_clean[b] = true;
                }
                let dirty_here = d || defines_in(&func.blocks[b].instrs, iv);
                if dirty_here {
                    dirty[b] = true;
                } else {
                    clean[b] = true;
                }
                for t in term_targets(&func.blocks[b].term) {
                    stack.push((t, dirty_here));
                }
            }
            (clean, dirty)
        })
    }

    pub(crate) fn reachable(
        &mut self,
        func: &Function,
        header: BlockId,
        then_bb: BlockId,
        iv: Local,
        target: BlockId,
        prefix: usize,
    ) -> bool {
        if then_bb == header {
            return false;
        }
        self.query(
            func,
            then_bb,
            Some(header),
            iv,
            target,
            prefix,
            header,
            then_bb,
            true,
        )
    }

    pub(crate) fn reachable_entry(
        &mut self,
        func: &Function,
        header: BlockId,
        iv: Local,
        target: BlockId,
        prefix: usize,
    ) -> bool {
        self.query(
            func, header, None, iv, target, prefix, header, header, false,
        )
    }

    fn query(
        &mut self,
        func: &Function,
        start: BlockId,
        stop: Option<BlockId>,
        iv: Local,
        target: BlockId,
        prefix: usize,
        header: BlockId,
        then_bb: BlockId,
        gated: bool,
    ) -> bool {
        if target < func.blocks.len() && defines_in(&func.blocks[target].instrs, iv) {
            return clean_reachable_slow(func, stop, start, iv, target, prefix, gated);
        }
        let _ = (header, then_bb);
        let (clean, dirty) = self.sets(func, start, stop, iv);
        if target >= clean.len() || dirty[target] || !clean[target] {
            return false;
        }
        let instrs = &func.blocks[target].instrs;
        !defines_in(&instrs[..prefix.min(instrs.len())], iv)
    }
}

fn clean_reachable_slow(
    func: &Function,
    stop: Option<BlockId>,
    start: BlockId,
    iv: Local,
    target: BlockId,
    prefix: usize,
    gated: bool,
) -> bool {
    if gated && start == stop.unwrap_or(usize::MAX) {
        return false;
    }
    let n = func.blocks.len();
    let mut clean: BTreeSet<BlockId> = BTreeSet::new();
    let mut dirty: BTreeSet<BlockId> = BTreeSet::new();
    let mut stack: Vec<(BlockId, bool)> = vec![(start, false)];
    let mut seen: BTreeSet<(BlockId, bool)> = BTreeSet::new();
    while let Some((b, d)) = stack.pop() {
        if b >= n || stop == Some(b) || !seen.insert((b, d)) {
            continue;
        }
        let mut dirty_here = d;
        if b != target && defines_in(&func.blocks[b].instrs, iv) {
            dirty_here = true;
        }
        if dirty_here {
            dirty.insert(b);
        } else {
            clean.insert(b);
        }
        for t in term_targets(&func.blocks[b].term) {
            stack.push((t, dirty_here));
        }
    }
    if dirty.contains(&target) || !clean.contains(&target) {
        return false;
    }
    let instrs = &func.blocks[target].instrs;
    !defines_in(&instrs[..prefix.min(instrs.len())], iv)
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

fn header_check(func: &Function, header: BlockId) -> Option<(Local, Local, BlockId, bool)> {
    let block = func.blocks.get(header)?;
    let Terminator::BrIf { cond, then_bb, .. } = &block.term else {
        return None;
    };
    for ins in &block.instrs {
        match ins {
            Instr::Cmp {
                op: CmpOp::Lt,
                lhs,
                rhs,
                dst,
                ..
            } if *dst == *cond => {
                return Some((*lhs, *rhs, *then_bb, false));
            }
            Instr::Cmp {
                op: CmpOp::Gt,
                lhs,
                rhs,
                dst,
                ..
            } if *dst == *cond => {
                return Some((*rhs, *lhs, *then_bb, false));
            }
            Instr::Cmp {
                op: CmpOp::LtEq,
                lhs,
                rhs,
                dst,
                ..
            } if *dst == *cond => {
                return Some((*lhs, *rhs, *then_bb, true));
            }
            Instr::Cmp {
                op: CmpOp::GtEq,
                lhs,
                rhs,
                dst,
                ..
            } if *dst == *cond => {
                return Some((*rhs, *lhs, *then_bb, true));
            }
            _ => {}
        }
    }
    None
}

fn header_check_rotated(
    func: &Function,
    lp: &NaturalLoop,
) -> Option<(Local, Local, BlockId, BlockId, bool)> {
    let mut found: Option<(Local, Local, BlockId, BlockId, bool)> = None;
    for &b in &lp.blocks {
        let Terminator::BrIf {
            cond,
            then_bb,
            else_bb,
            ..
        } = &func.blocks[b].term
        else {
            continue;
        };
        if *then_bb != lp.header || lp.blocks.contains(else_bb) {
            continue;
        }
        for ins in &func.blocks[b].instrs {
            let cand = match ins {
                Instr::Cmp {
                    op: CmpOp::Lt,
                    lhs,
                    rhs,
                    dst,
                    ..
                } if *dst == *cond => Some((*lhs, *rhs, false)),
                Instr::Cmp {
                    op: CmpOp::Gt,
                    lhs,
                    rhs,
                    dst,
                    ..
                } if *dst == *cond => Some((*rhs, *lhs, false)),
                Instr::Cmp {
                    op: CmpOp::LtEq,
                    lhs,
                    rhs,
                    dst,
                    ..
                } if *dst == *cond => Some((*lhs, *rhs, true)),
                Instr::Cmp {
                    op: CmpOp::GtEq,
                    lhs,
                    rhs,
                    dst,
                    ..
                } if *dst == *cond => Some((*rhs, *lhs, true)),
                _ => None,
            };
            if let Some((iv, bound, le)) = cand {
                if found.is_some() {
                    return None;
                }
                found = Some((iv, bound, b, *else_bb, le));
            }
        }
    }
    found
}

fn resolve_init(
    func: &Function,
    defs: &DefMap,
    blocks: &BTreeSet<BlockId>,
    iv: Local,
) -> Option<(BlockId, i64)> {
    let mut outside: Vec<(BlockId, usize)> = defs
        .get(iv)
        .iter()
        .copied()
        .filter(|(bi, _)| !blocks.contains(bi))
        .collect();
    if outside.len() != 1 {
        return None;
    }
    let mut seen: BTreeSet<Local> = BTreeSet::from([iv]);
    let (mut bi, mut ii) = outside.pop().unwrap();
    loop {
        match func.blocks.get(bi)?.instrs.get(ii)? {
            Instr::Const {
                lit: Lit::Int(n), ..
            } => {
                return if *n >= 0 { Some((bi, *n)) } else { None };
            }
            Instr::Copy { src, .. } => {
                if !seen.insert(*src) {
                    return None;
                }
                let src_defs = defs.get(*src);
                if src_defs.len() != 1 || blocks.contains(&src_defs[0].0) {
                    return None;
                }
                bi = src_defs[0].0;
                ii = src_defs[0].1;
            }
            _ => return None,
        }
    }
}

fn const_positive(func: &Function, defs: &DefMap, local: Local) -> bool {
    let local_defs = defs.get(local);
    if local_defs.len() != 1 {
        return false;
    }
    let (bi, ii) = local_defs[0];
    match func.blocks.get(bi).and_then(|b| b.instrs.get(ii)) {
        Some(Instr::Const {
            lit: Lit::Int(n), ..
        }) => *n > 0,
        _ => false,
    }
}

fn increment_at(defs: &DefMap, blocks: &BTreeSet<BlockId>, iv: Local) -> Option<(BlockId, usize)> {
    let iv_defs = defs.get(iv);
    if iv_defs.len() != 2 {
        return None;
    }
    let in_loop: Vec<(BlockId, usize)> = iv_defs
        .iter()
        .copied()
        .filter(|(bi, _)| blocks.contains(bi))
        .collect();
    if in_loop.len() != 1 {
        return None;
    }
    Some(in_loop[0])
}

fn increment_ok(func: &Function, defs: &DefMap, bi: BlockId, ii: usize, iv: Local) -> bool {
    let block = match func.blocks.get(bi) {
        Some(b) => b,
        None => return false,
    };
    match block.instrs.get(ii) {
        Some(Instr::Copy { dst, src, .. }) if *dst == iv => {
            let tdefs = defs.get(*src);
            if tdefs.len() != 1 {
                return false;
            }
            let (tbi, tii) = tdefs[0];
            match func.blocks.get(tbi).and_then(|b| b.instrs.get(tii)) {
                Some(Instr::Arith {
                    op: ArithOp::Add,
                    lhs,
                    rhs,
                    ..
                }) => {
                    (*lhs == iv && const_positive(func, defs, *rhs))
                        || (*rhs == iv && const_positive(func, defs, *lhs))
                }
                _ => false,
            }
        }
        Some(Instr::Arith {
            op: ArithOp::Add,
            lhs,
            rhs,
            dst,
            ..
        }) if *dst == iv => {
            (*lhs == iv && const_positive(func, defs, *rhs))
                || (*rhs == iv && const_positive(func, defs, *lhs))
        }
        _ => false,
    }
}

fn resolve_len(func: &Function, map: &DefMap, mut local: Local) -> Option<Local> {
    let mut seen: BTreeSet<Local> = BTreeSet::new();
    loop {
        if !seen.insert(local) {
            return None;
        }
        let defs = map.get(local);
        if defs.len() != 1 {
            return None;
        }
        let (bi, ii) = defs[0];
        match func.blocks.get(bi).and_then(|b| b.instrs.get(ii)) {
            Some(Instr::ArrayLen { arr, .. }) => return Some(*arr),
            Some(Instr::Copy { src, .. }) => local = *src,
            _ => return None,
        }
    }
}

fn defines_in(instrs: &[Instr], local: Local) -> bool {
    for ins in instrs {
        if instr_dst(ins) == Some(local) {
            return true;
        }
        if let Instr::Call { dsts, err, .. } = ins {
            if dsts.contains(&local) || *err == Some(local) {
                return true;
            }
        }
        if let Instr::Defer { body, .. } = ins {
            if defines_in(body, local) {
                return true;
            }
        }
    }
    false
}

pub(crate) fn external_preds(
    func: &Function,
    header: BlockId,
    blocks: &BTreeSet<BlockId>,
) -> Vec<BlockId> {
    let n = func.blocks.len();
    let mut out: Vec<BlockId> = Vec::new();
    for (i, block) in func.blocks.iter().enumerate() {
        if blocks.contains(&i) {
            continue;
        }
        if i < n && term_targets(&block.term).contains(&header) {
            out.push(i);
        }
    }
    out.sort();
    out.dedup();
    out
}

fn elide_loop(func: &mut Function, defs: &DefMap, dom: &DominatorTree, lp: &NaturalLoop) -> bool {
    let header = lp.header;
    let (iv, bound, then_bb, le) = match header_check(func, header) {
        Some(v) => v,
        None => {
            return false;
        }
    };
    if le {
        return false;
    }
    let then_preds: Vec<BlockId> = {
        let n = func.blocks.len();
        let mut out: Vec<BlockId> = Vec::new();
        for (i, block) in func.blocks.iter().enumerate() {
            if i < n && term_targets(&block.term).contains(&then_bb) {
                out.push(i);
            }
        }
        out
    };
    if then_preds != vec![header] {
        return false;
    }
    let arr = match resolve_len(func, defs, bound) {
        Some(a) => a,
        None => {
            return false;
        }
    };
    for b in &lp.blocks {
        for ins in &func.blocks[*b].instrs {
            if let Instr::ArrayPush { .. } | Instr::ArrayPop { .. } = ins {
                return false;
            }
        }
    }
    if defs.get(arr).iter().any(|(bi, _)| lp.blocks.contains(bi)) {
        return false;
    }
    let (inc_bi, inc_ii) = match increment_at(defs, &lp.blocks, iv) {
        Some(v) => v,
        None => {
            return false;
        }
    };
    if !increment_ok(func, defs, inc_bi, inc_ii, iv) {
        return false;
    }
    let (init_block, _) = match resolve_init(func, defs, &lp.blocks, iv) {
        Some(v) => v,
        None => {
            return false;
        }
    };
    let externals = external_preds(func, header, &lp.blocks);
    if externals.is_empty() {
        return false;
    }
    if !externals.iter().all(|e| dom.dominates(init_block, *e)) {
        return false;
    }
    let mut targets: Vec<(BlockId, usize)> = Vec::new();
    let mut clean_cache = CleanCache::new();
    for b in &lp.blocks {
        if *b == header {
            continue;
        }
        if !dom.dominates(then_bb, *b) {
            continue;
        }
        for (ii, ins) in func.blocks[*b].instrs.iter().enumerate() {
            let is_access = match ins {
                Instr::ArrayGet {
                    arr: a, index: x, ..
                } => *a == arr && *x == iv,
                Instr::ArraySet {
                    arr: a, index: x, ..
                } => *a == arr && *x == iv,
                _ => false,
            };
            if !is_access {
                continue;
            }
            if !clean_cache.reachable(func, header, then_bb, iv, *b, ii) {
                continue;
            }
            targets.push((*b, ii));
        }
    }
    let mut changed = false;
    for (b, ii) in targets {
        let block = &mut func.blocks[b];
        match &mut block.instrs[ii] {
            Instr::ArrayGet { unchecked, .. } => *unchecked = true,
            Instr::ArraySet { unchecked, .. } => *unchecked = true,
            _ => {}
        }
        changed = true;
    }
    changed
}

pub fn eliminate_bounds_checks(
    func: &mut Function,
    dom: &DominatorTree,
    loops: &[NaturalLoop],
) -> bool {
    let defs = DefMap::build(func);
    let mut ordered: Vec<&NaturalLoop> = loops.iter().collect();
    ordered.sort_by_key(|l| l.blocks.len());
    let mut changed = false;
    for lp in ordered {
        if elide_loop(func, &defs, dom, lp) {
            changed = true;
        }
    }
    changed |= elide_affine_loops(func, &defs, dom, loops);
    changed
}

fn const_of(func: &Function, defs: &DefMap, local: Local) -> Option<i64> {
    let mut seen: BTreeSet<Local> = BTreeSet::new();
    let mut cur = local;
    loop {
        if !seen.insert(cur) {
            return None;
        }
        let defs = defs.get(cur);
        if defs.len() != 1 {
            return None;
        }
        let (bi, ii) = defs[0];
        match func.blocks.get(bi)?.instrs.get(ii)? {
            Instr::Const {
                lit: Lit::Int(n), ..
            } => return Some(*n),
            Instr::Copy { src, .. } => cur = *src,
            _ => return None,
        }
    }
}

#[derive(Clone, Debug)]
pub(crate) enum InitExpr {
    Const(i64),
    OuterAdd { outer: Local, add: i64 },
}

fn init_shape(func: &Function, defs: &DefMap, local: Local, depth: usize) -> Option<InitExpr> {
    if depth > 8 {
        return None;
    }
    if let Some(c) = const_of(func, defs, local) {
        return Some(InitExpr::Const(c));
    }
    let local_defs = defs.get(local);
    if local_defs.len() != 1 {
        return Some(InitExpr::OuterAdd {
            outer: local,
            add: 0,
        });
    }
    let (bi, ii) = local_defs[0];
    match func.blocks.get(bi)?.instrs.get(ii)? {
        Instr::Const {
            lit: Lit::Int(c), ..
        } => Some(InitExpr::Const(*c)),
        Instr::Copy { src, .. } => init_shape(func, defs, *src, depth + 1),
        Instr::Arith {
            op: ArithOp::Add,
            lhs,
            rhs,
            ..
        } => {
            if let Some(c) = const_of(func, defs, *lhs) {
                Some(InitExpr::OuterAdd {
                    outer: *rhs,
                    add: c,
                })
            } else {
                const_of(func, defs, *rhs).map(|c| InitExpr::OuterAdd {
                    outer: *lhs,
                    add: c,
                })
            }
        }
        _ => None,
    }
}

#[derive(Clone, Debug)]
pub(crate) struct CountedLoop {
    pub(crate) header: BlockId,
    pub(crate) then_bb: BlockId,
    pub(crate) iv: Local,
    pub(crate) init: InitExpr,
    pub(crate) bound: i64,
    pub(crate) blocks: BlockSet,
    pub(crate) rotated: bool,
}

fn loop_step_value(
    func: &Function,
    defs: &DefMap,
    blocks: &BTreeSet<BlockId>,
    iv: Local,
) -> Option<i64> {
    let iv_defs = defs.get(iv);
    if iv_defs.len() != 2 {
        return None;
    }
    let in_loop: Vec<(BlockId, usize)> = iv_defs
        .iter()
        .copied()
        .filter(|(bi, _)| blocks.contains(bi))
        .collect();
    if in_loop.len() != 1 {
        return None;
    }
    let (bi, ii) = in_loop[0];
    let step_of = |l: Local| const_of(func, defs, l);
    match func.blocks.get(bi)?.instrs.get(ii)? {
        Instr::Copy { dst, src, .. } if *dst == iv => {
            let tdefs = defs.get(*src);
            if tdefs.len() != 1 {
                return None;
            }
            let (tbi, tii) = tdefs[0];
            match func.blocks.get(tbi)?.instrs.get(tii)? {
                Instr::Arith {
                    op: ArithOp::Add,
                    lhs,
                    rhs,
                    ..
                } => {
                    if *lhs == iv {
                        step_of(*rhs)
                    } else if *rhs == iv {
                        step_of(*lhs)
                    } else {
                        None
                    }
                }
                _ => None,
            }
        }
        Instr::Arith {
            op: ArithOp::Add,
            lhs,
            rhs,
            dst,
            ..
        } if *dst == iv => {
            if *lhs == iv {
                step_of(*rhs)
            } else if *rhs == iv {
                step_of(*lhs)
            } else {
                None
            }
        }
        _ => None,
    }
}

pub(crate) fn analyze_counted(func: &Function, lp: &NaturalLoop) -> Option<CountedLoop> {
    analyze_counted_d(func, &DefMap::build(func), lp)
}

fn analyze_counted_d(func: &Function, defs: &DefMap, lp: &NaturalLoop) -> Option<CountedLoop> {
    let (iv, bound_local, then_bb, rotated, bound_le) = match header_check(func, lp.header) {
        Some((iv, bound, then_bb, le)) => (iv, bound, then_bb, false, le),
        None => match header_check_rotated(func, lp) {
            Some((iv, bound, _latch, _exit, le)) => (iv, bound, lp.header, true, le),
            None => {
                return None;
            }
        },
    };
    let n = func.blocks.len();
    let mut then_preds: Vec<BlockId> = Vec::new();
    for (i, block) in func.blocks.iter().enumerate() {
        if i < n && term_targets(&block.term).contains(&then_bb) {
            then_preds.push(i);
        }
    }
    if !rotated && then_preds != vec![lp.header] {
        return None;
    }
    let bound_raw = const_of(func, defs, bound_local)?;
    let bound = if bound_le {
        bound_raw.checked_add(1)?
    } else {
        bound_raw
    };
    if bound <= 0 {
        return None;
    }
    if loop_step_value(func, defs, &lp.blocks, iv)? != 1 {
        return None;
    }
    let outside: Vec<(BlockId, usize)> = defs
        .get(iv)
        .iter()
        .copied()
        .filter(|(bi, _)| !lp.blocks.contains(bi))
        .collect();
    if outside.len() != 1 {
        return None;
    }
    let (bi, ii) = outside[0];
    let init = match func.blocks.get(bi)?.instrs.get(ii)? {
        Instr::Const {
            lit: Lit::Int(c), ..
        } => InitExpr::Const(*c),
        Instr::Copy { src, .. } => init_shape(func, defs, *src, 0)?,
        Instr::Arith {
            op: ArithOp::Add,
            lhs,
            rhs,
            ..
        } => {
            if let Some(c) = const_of(func, defs, *lhs) {
                InitExpr::OuterAdd {
                    outer: *rhs,
                    add: c,
                }
            } else {
                let c = const_of(func, defs, *rhs)?;
                InitExpr::OuterAdd {
                    outer: *lhs,
                    add: c,
                }
            }
        }
        _ => return None,
    };
    Some(CountedLoop {
        header: lp.header,
        then_bb,
        iv,
        init,
        bound,
        blocks: BlockSet::from_btree(&lp.blocks),
        rotated,
    })
}

pub(crate) fn iv_range(nest: &[&CountedLoop], iv: Local) -> Option<(i128, i128)> {
    iv_range_depth(nest, iv, 0)
}

fn iv_range_depth(nest: &[&CountedLoop], iv: Local, depth: usize) -> Option<(i128, i128)> {
    if depth > 16 {
        return None;
    }
    let pos = nest.iter().rposition(|l| l.iv == iv)?;
    let l = nest[pos];
    let lo = match &l.init {
        InitExpr::Const(c) => *c as i128,
        InitExpr::OuterAdd { outer, add } => {
            let (olo, _) = iv_range_depth(&nest[..pos], *outer, depth + 1)?;
            olo.checked_add(*add as i128)?
        }
    };
    let hi = l.bound as i128 - 1;
    if lo > hi {
        return None;
    }
    Some((lo, hi))
}

pub(crate) fn idx_interval(
    func: &Function,
    nest: &[&CountedLoop],
    dom: &DominatorTree,
    access_b: BlockId,
    access_ii: usize,
    local: Local,
    depth: usize,
) -> Option<(i128, i128, BTreeSet<Local>)> {
    idx_interval_d(
        func,
        &DefMap::build(func),
        nest,
        dom,
        access_b,
        access_ii,
        local,
        depth,
    )
}

fn idx_interval_d(
    func: &Function,
    defs: &DefMap,
    nest: &[&CountedLoop],
    dom: &DominatorTree,
    access_b: BlockId,
    access_ii: usize,
    local: Local,
    depth: usize,
) -> Option<(i128, i128, BTreeSet<Local>)> {
    if depth > 32 {
        return None;
    }
    if let Some((lo, hi)) = iv_range(nest, local) {
        return Some((lo, hi, BTreeSet::from([local])));
    }
    let local_defs = defs.get(local);
    if local_defs.len() != 1 {
        return None;
    }
    let (bi, ii) = local_defs[0];
    let dominates =
        (bi == access_b && ii < access_ii) || (bi != access_b && dom.dominates(bi, access_b));
    if !dominates {
        return None;
    }
    match func.blocks.get(bi)?.instrs.get(ii)? {
        Instr::Const {
            lit: Lit::Int(c), ..
        } => Some((*c as i128, *c as i128, BTreeSet::new())),
        Instr::Copy { src, .. } => {
            idx_interval_d(func, defs, nest, dom, access_b, access_ii, *src, depth + 1)
        }
        Instr::Arith {
            op: ArithOp::Add,
            lhs,
            rhs,
            ..
        } => {
            let (a_lo, a_hi, mut a_ivs) =
                idx_interval_d(func, defs, nest, dom, access_b, access_ii, *lhs, depth + 1)?;
            let (b_lo, b_hi, b_ivs) =
                idx_interval_d(func, defs, nest, dom, access_b, access_ii, *rhs, depth + 1)?;
            a_ivs.extend(b_ivs);
            Some((a_lo.checked_add(b_lo)?, a_hi.checked_add(b_hi)?, a_ivs))
        }
        Instr::Arith {
            op: ArithOp::Sub,
            lhs,
            rhs,
            ..
        } => {
            let (a_lo, a_hi, mut a_ivs) =
                idx_interval_d(func, defs, nest, dom, access_b, access_ii, *lhs, depth + 1)?;
            let (b_lo, b_hi, b_ivs) =
                idx_interval_d(func, defs, nest, dom, access_b, access_ii, *rhs, depth + 1)?;
            if !b_ivs.is_empty() {
                return None;
            }
            a_ivs.extend(b_ivs);
            Some((a_lo.checked_sub(b_hi)?, a_hi.checked_sub(b_lo)?, a_ivs))
        }
        Instr::Arith {
            op: ArithOp::Mul,
            lhs,
            rhs,
            ..
        } => {
            let (a_lo, a_hi, mut a_ivs) =
                idx_interval_d(func, defs, nest, dom, access_b, access_ii, *lhs, depth + 1)?;
            let (b_lo, b_hi, b_ivs) =
                idx_interval_d(func, defs, nest, dom, access_b, access_ii, *rhs, depth + 1)?;
            if a_lo < 0 || b_lo < 0 {
                return None;
            }
            a_ivs.extend(b_ivs);
            let corners = [
                a_lo.checked_mul(b_lo)?,
                a_lo.checked_mul(b_hi)?,
                a_hi.checked_mul(b_lo)?,
                a_hi.checked_mul(b_hi)?,
            ];
            Some((*corners.iter().min()?, *corners.iter().max()?, a_ivs))
        }
        _ => None,
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AffineForm {
    pub c0: i128,
    pub coeffs: BTreeMap<Local, i128>,
}

impl AffineForm {
    fn constant(c: i128) -> AffineForm {
        AffineForm {
            c0: c,
            coeffs: BTreeMap::new(),
        }
    }

    fn add(&self, other: &AffineForm) -> Option<AffineForm> {
        let mut coeffs = self.coeffs.clone();
        for (v, c) in &other.coeffs {
            let e = coeffs.entry(*v).or_insert(0);
            *e = e.checked_add(*c)?;
            if *e == 0 {
                coeffs.remove(v);
            }
        }
        Some(AffineForm {
            c0: self.c0.checked_add(other.c0)?,
            coeffs,
        })
    }

    fn sub(&self, other: &AffineForm) -> Option<AffineForm> {
        let mut coeffs = self.coeffs.clone();
        for (v, c) in &other.coeffs {
            let e = coeffs.entry(*v).or_insert(0);
            *e = e.checked_sub(*c)?;
            if *e == 0 {
                coeffs.remove(v);
            }
        }
        Some(AffineForm {
            c0: self.c0.checked_sub(other.c0)?,
            coeffs,
        })
    }

    fn scale(&self, k: i128) -> Option<AffineForm> {
        let mut coeffs = BTreeMap::new();
        for (v, c) in &self.coeffs {
            let s = c.checked_mul(k)?;
            if s != 0 {
                coeffs.insert(*v, s);
            }
        }
        Some(AffineForm {
            c0: self.c0.checked_mul(k)?,
            coeffs,
        })
    }
}

pub(crate) fn idx_affine(
    func: &Function,
    nest: &[&CountedLoop],
    dom: &DominatorTree,
    access_b: BlockId,
    access_ii: usize,
    local: Local,
    depth: usize,
) -> Option<AffineForm> {
    idx_affine_d(
        func,
        &DefMap::build(func),
        nest,
        dom,
        access_b,
        access_ii,
        local,
        depth,
    )
}

fn idx_affine_d(
    func: &Function,
    defs: &DefMap,
    nest: &[&CountedLoop],
    dom: &DominatorTree,
    access_b: BlockId,
    access_ii: usize,
    local: Local,
    depth: usize,
) -> Option<AffineForm> {
    if depth > 32 {
        return None;
    }
    if nest.iter().any(|l| l.iv == local) {
        return Some(AffineForm {
            c0: 0,
            coeffs: BTreeMap::from([(local, 1)]),
        });
    }
    let local_defs = defs.get(local);
    if local_defs.len() != 1 {
        return None;
    }
    let (bi, ii) = local_defs[0];
    let dominates =
        (bi == access_b && ii < access_ii) || (bi != access_b && dom.dominates(bi, access_b));
    if !dominates {
        return None;
    }
    match func.blocks.get(bi)?.instrs.get(ii)? {
        Instr::Const {
            lit: Lit::Int(c), ..
        } => Some(AffineForm::constant(*c as i128)),
        Instr::Copy { src, .. } => {
            idx_affine_d(func, defs, nest, dom, access_b, access_ii, *src, depth + 1)
        }
        Instr::Arith {
            op: ArithOp::Add,
            kind: NumKind::Int,
            lhs,
            rhs,
            ..
        } => {
            let a = idx_affine_d(func, defs, nest, dom, access_b, access_ii, *lhs, depth + 1)?;
            let b = idx_affine_d(func, defs, nest, dom, access_b, access_ii, *rhs, depth + 1)?;
            a.add(&b)
        }
        Instr::Arith {
            op: ArithOp::Sub,
            kind: NumKind::Int,
            lhs,
            rhs,
            ..
        } => {
            let a = idx_affine_d(func, defs, nest, dom, access_b, access_ii, *lhs, depth + 1)?;
            let b = idx_affine_d(func, defs, nest, dom, access_b, access_ii, *rhs, depth + 1)?;
            a.sub(&b)
        }
        Instr::Arith {
            op: ArithOp::Mul,
            kind: NumKind::Int,
            lhs,
            rhs,
            ..
        } => {
            let a = idx_affine_d(func, defs, nest, dom, access_b, access_ii, *lhs, depth + 1)?;
            let b = idx_affine_d(func, defs, nest, dom, access_b, access_ii, *rhs, depth + 1)?;
            if a.coeffs.is_empty() {
                b.scale(a.c0)
            } else if b.coeffs.is_empty() {
                a.scale(b.c0)
            } else {
                None
            }
        }
        _ => None,
    }
}

pub(crate) fn loop_latches(
    func: &Function,
    lp_blocks: &BTreeSet<BlockId>,
    header: BlockId,
) -> Vec<BlockId> {
    let mut out = Vec::new();
    for b in lp_blocks {
        if *b == header {
            continue;
        }
        if let Some(block) = func.blocks.get(*b)
            && term_targets(&block.term).contains(&header)
        {
            out.push(*b);
        }
    }
    out.sort();
    out.dedup();
    out
}

pub(crate) fn nest_has_exits(
    func: &Function,
    union_blocks: &BTreeSet<BlockId>,
    headers: &BTreeSet<BlockId>,
) -> bool {
    for b in union_blocks {
        let block = match func.blocks.get(*b) {
            Some(x) => x,
            None => return true,
        };
        match &block.term {
            Terminator::Ret(_)
            | Terminator::Throw { .. }
            | Terminator::Rethrow { .. }
            | Terminator::Unreachable { .. }
            | Terminator::BrErr { .. } => return true,
            _ => {}
        }
        for t in term_targets(&block.term) {
            if union_blocks.contains(&t) {
                continue;
            }
            if headers.contains(b) {
                continue;
            }
            return true;
        }
    }
    false
}

fn call_passes_array(
    func: &Function,
    union_blocks: &BTreeSet<BlockId>,
    classes: &AliasClasses,
) -> bool {
    let mut arrays: BTreeSet<Local> = BTreeSet::new();
    for (i, t) in func.locals.iter().enumerate() {
        if matches!(t, LirType::Array(_)) {
            arrays.insert(i as Local);
        }
    }
    for b in union_blocks {
        let block = match func.blocks.get(*b) {
            Some(x) => x,
            None => continue,
        };
        for ins in &block.instrs {
            if let Instr::Call { args, .. } = ins {
                for a in args {
                    if arrays.contains(a) {
                        return true;
                    }
                    if classes.aliases(*a).iter().any(|arr| arrays.contains(arr)) {
                        return true;
                    }
                }
            }
        }
    }
    false
}

fn elide_affine_loops(
    func: &mut Function,
    defs: &DefMap,
    dom: &DominatorTree,
    loops: &[NaturalLoop],
) -> bool {
    let classes = AliasClasses::build(func);
    let mut clean_cache = CleanCache::new();
    let infos: Vec<CountedLoop> = loops
        .iter()
        .filter_map(|lp| analyze_counted_d(func, defs, lp))
        .collect();
    if infos.is_empty() {
        return false;
    }

    let mut ordered: Vec<&CountedLoop> = infos.iter().collect();
    ordered.sort_by_key(|l| l.blocks.len());
    let mut changed = false;
    let mut guarded: BTreeSet<(Local, BlockId, i64)> = BTreeSet::new();
    let mut dummies: BTreeSet<(BlockId, usize)> = BTreeSet::new();
    for lp in ordered {
        let mut nest: Vec<&CountedLoop> = infos
            .iter()
            .filter(|o| o.blocks.is_superset(&lp.blocks))
            .collect();
        nest.sort_by_key(|l| std::cmp::Reverse(l.blocks.len()));
        let union_blocks: BTreeSet<BlockId> =
            nest.iter().flat_map(|l| l.blocks.iter()).collect();
        let headers: BTreeSet<BlockId> = nest.iter().map(|l| l.header).collect();
        if nest_has_exits(func, &union_blocks, &headers) {
            continue;
        }
        let mut bad = false;
        for b in &union_blocks {
            for ins in &func.blocks[*b].instrs {
                if let Instr::ArrayPush { .. } | Instr::ArrayPop { .. } = ins {
                    bad = true;
                }
            }
        }
        if bad || call_passes_array(func, &union_blocks, &classes) {
            continue;
        }
        let mut cands: Vec<(BlockId, usize, Local, usize, i64)> = Vec::new();
        for b in &lp.blocks {
            if headers.contains(&b) && !(b == lp.header && lp.rotated) {
                continue;
            }
            if !dom.dominates(lp.then_bb, b) {
                continue;
            }
            let latches = loop_latches(func, &lp.blocks.to_btree_set(), lp.header);
            if latches.is_empty() || !latches.iter().all(|l| dom.dominates(b, *l)) {
                continue;
            }
            for (ii, ins) in func.blocks[b].instrs.iter().enumerate() {
                if dummies.contains(&(b, ii)) {
                    continue;
                }
                let (arr, idx, size) = match ins {
                    Instr::ArrayGet {
                        arr,
                        index,
                        elem_size,
                        unchecked: false,
                        ..
                    } => (*arr, *index, *elem_size),
                    Instr::ArraySet {
                        arr,
                        index,
                        elem_size,
                        unchecked: false,
                        ..
                    } => (*arr, *index, *elem_size),
                    _ => continue,
                };
                if !matches!(func.locals.get(arr as usize), Some(LirType::Array(_))) {
                    continue;
                }
                if defs
                    .get(arr)
                    .iter()
                    .any(|(db, _)| union_blocks.contains(db))
                {
                    continue;
                }
                let (lo, hi, ivs) = match idx_interval_d(func, defs, &nest, dom, b, ii, idx, 0) {
                    Some(v) => v,
                    None => {
                        continue;
                    }
                };
                if lo < 0 {
                    continue;
                }
                if ivs.len() >= 2 {
                    let mut ok = true;
                    for v in &ivs {
                        let mut found = false;
                        for l in nest.iter() {
                            if l.iv == *v {
                                found = true;
                                if !matches!(l.init, InitExpr::Const(_)) {
                                    ok = false;
                                }
                            }
                        }
                        if !found {
                            ok = false;
                        }
                    }
                    if !ok {
                        continue;
                    }
                }
                let k = match hi.checked_add(1) {
                    Some(k) if k > 0 && k <= i64::MAX as i128 => k as i64,
                    _ => continue,
                };
                let mut reach_ok = true;
                for v in &ivs {
                    let mut done = false;
                    for l in nest.iter() {
                        if l.iv == *v {
                            let reachable = if l.rotated {
                                clean_cache.reachable_entry(func, l.header, *v, b, ii)
                            } else {
                                clean_cache.reachable(func, l.header, l.then_bb, *v, b, ii)
                            };
                            if !reachable {
                                reach_ok = false;
                            }
                            done = true;
                            break;
                        }
                    }
                    if !done {
                        reach_ok = false;
                    }
                    if !reach_ok {
                        break;
                    }
                }
                if !reach_ok {
                    continue;
                }
                cands.push((b, ii, arr, size, k));
            }
        }
        if cands.is_empty() {
            continue;
        }
        let mut by_arr: BTreeMap<Local, (i64, usize)> = BTreeMap::new();
        for (_, _, arr, size, k) in &cands {
            let e = by_arr.entry(*arr).or_insert((0, *size));
            if *k > e.0 {
                e.0 = *k;
            }
        }
        let externals = external_preds(func, lp.header, &lp.blocks.to_btree_set());
        if externals.len() != 1 {
            continue;
        }
        let pred = externals[0];
        let pred_ok = match func.blocks.get(pred).map(|b| &b.term) {
            Some(Terminator::Br(t)) => *t == lp.header,
            _ => false,
        };
        if !pred_ok {
            continue;
        }
        for (arr, (k, size)) in &by_arr {
            if *k <= 0 {
                continue;
            }
            if !guarded.insert((*arr, pred, *k)) {
                continue;
            }
            let kc = func.locals.len() as Local;
            func.locals.push(LirType::I64);
            let dummy = func.locals.len() as Local;
            let inner = match func.locals.get(*arr as usize) {
                Some(LirType::Array(b)) => (**b).clone(),
                _ => LirType::Any,
            };
            func.locals.push(inner);
            if let Some(block) = func.blocks.get_mut(pred) {
                block.instrs.push(Instr::Const {
                    span: UNKNOWN_SPAN,
                    dst: kc,
                    lit: Lit::Int(k - 1),
                });
                block.instrs.push(Instr::ArrayGet {
                    span: UNKNOWN_SPAN,
                    dst: dummy,
                    arr: *arr,
                    index: kc,
                    elem_size: *size,
                    unchecked: false,
                });
                dummies.insert((pred, block.instrs.len() - 1));
            }
        }

        for (b, ii, _, _, _) in cands {
            let block = match func.blocks.get_mut(b) {
                Some(x) => x,
                None => continue,
            };
            match block.instrs.get_mut(ii) {
                Some(Instr::ArrayGet { unchecked, .. }) => *unchecked = true,
                Some(Instr::ArraySet { unchecked, .. }) => *unchecked = true,
                _ => {}
            }
            changed = true;
        }
    }
    changed
}

fn version_call_passes_array(
    func: &Function,
    blocks: &BTreeSet<BlockId>,
    classes: &AliasClasses,
) -> bool {
    let mut arrays: BTreeSet<Local> = BTreeSet::new();
    for (i, t) in func.locals.iter().enumerate() {
        if matches!(t, LirType::Array(_)) {
            arrays.insert(i as Local);
        }
    }
    for b in blocks {
        let block = match func.blocks.get(*b) {
            Some(x) => x,
            None => continue,
        };
        let mut hit = false;
        crate::instr::walk_instrs(&block.instrs, &mut |ins| {
            if hit {
                return;
            }
            if let Instr::Call { args, .. } = ins {
                for a in args {
                    if arrays.contains(a) {
                        hit = true;
                        return;
                    }
                    if classes.aliases(*a).iter().any(|arr| arrays.contains(arr)) {
                        hit = true;
                        return;
                    }
                }
            }
        });
        if hit {
            return true;
        }
    }
    false
}

struct VersionCandidate {
    header: BlockId,
    pred: BlockId,
    exit_bb: BlockId,
    iv: Local,
    bound: Local,
    arr: Local,
    blocks: BTreeSet<BlockId>,
    accesses: Vec<(BlockId, usize)>,
    init: i64,
    rotated: bool,
    latch: Option<BlockId>,
}

fn is_param(func: &Function, local: Local) -> bool {
    (local as usize) < func.params.len()
}

fn defs_outside_loop(
    defs: &DefMap,
    local: Local,
    blocks: &BTreeSet<BlockId>,
) -> Vec<(BlockId, usize)> {
    defs.get(local)
        .iter()
        .copied()
        .filter(|(bi, _)| !blocks.contains(bi))
        .collect()
}

fn analyze_versionable(
    func: &Function,
    defs: &DefMap,
    dom: &DominatorTree,
    lp: &NaturalLoop,
    classes: &AliasClasses,
    clean_cache: &mut CleanCache,
) -> Option<VersionCandidate> {
    let header = lp.header;
    let (iv, bound, then_bb, rotated, latch, exit_bb, bound_le) = match header_check(func, header) {
        Some((iv, bound, then_bb, le)) => {
            let exit_bb = match func.blocks.get(header).map(|b| &b.term) {
                Some(Terminator::BrIf {
                    then_bb: t,
                    else_bb: e,
                    ..
                }) if *t == then_bb => *e,
                _ => return None,
            };
            (iv, bound, then_bb, false, None, exit_bb, le)
        }
        None => match header_check_rotated(func, lp) {
            Some((iv, bound, latch, exit_bb, le)) => {
                (iv, bound, header, true, Some(latch), exit_bb, le)
            }
            None => return None,
        },
    };
    if bound_le {
        return None;
    }
    if lp.blocks.contains(&exit_bb) || !lp.blocks.contains(&then_bb) {
        return None;
    }
    let then_preds: Vec<BlockId> = {
        let n = func.blocks.len();
        let mut out: Vec<BlockId> = Vec::new();
        for (i, block) in func.blocks.iter().enumerate() {
            if i < n && term_targets(&block.term).contains(&then_bb) {
                out.push(i);
            }
        }
        out
    };
    if !rotated && then_preds != vec![header] {
        return None;
    }
    if const_of(func, defs, bound).is_some() {
        return None;
    }
    if resolve_len(func, defs, bound).is_some() {
        return None;
    }
    for b in &lp.blocks {
        let mut bad = false;
        crate::instr::walk_instrs(&func.blocks[*b].instrs, &mut |ins| {
            if matches!(ins, Instr::ArrayPush { .. } | Instr::ArrayPop { .. }) {
                bad = true;
            }
        });
        if bad {
            return None;
        }
    }
    if version_call_passes_array(func, &lp.blocks, classes) {
        return None;
    }
    for b in &lp.blocks {
        match &func.blocks[*b].term {
            Terminator::Ret(_)
            | Terminator::Throw { .. }
            | Terminator::Rethrow { .. }
            | Terminator::Unreachable { .. }
            | Terminator::BrErr { .. } => return None,
            Terminator::Br(t) => {
                let exit_edge = (*b == header || Some(*b) == latch) && *t == exit_bb;
                if !lp.blocks.contains(t) && !exit_edge {
                    return None;
                }
            }
            Terminator::BrIf {
                then_bb: t,
                else_bb: e,
                ..
            } => {
                for target in [*t, *e] {
                    let exit_edge = (*b == header || Some(*b) == latch) && target == exit_bb;
                    if !lp.blocks.contains(&target) && !exit_edge {
                        return None;
                    }
                }
            }
            Terminator::Switch { cases, default, .. } => {
                for (_, t) in cases {
                    if !lp.blocks.contains(t) {
                        return None;
                    }
                }
                if !lp.blocks.contains(default) {
                    return None;
                }
            }
        }
    }
    if loop_latches(func, &lp.blocks, header).is_empty() {
        return None;
    }
    let externals = external_preds(func, header, &lp.blocks);
    if externals.len() != 1 {
        return None;
    }
    let pred = externals[0];
    if !matches!(func.blocks.get(pred).map(|b| &b.term), Some(Terminator::Br(t)) if *t == header) {
        return None;
    }
    let (inc_bi, inc_ii) = increment_at(defs, &lp.blocks, iv)?;
    if !increment_ok(func, defs, inc_bi, inc_ii, iv) {
        return None;
    }
    let (_init_block, init) = resolve_init(func, defs, &lp.blocks, iv)?;
    let bound_defs = defs.get(bound);
    if bound_defs.iter().any(|(bi, _)| lp.blocks.contains(bi)) {
        return None;
    }
    if bound_defs.is_empty() {
        if !is_param(func, bound) {
            return None;
        }
    } else if !bound_defs.iter().all(|(bi, _)| dom.dominates(*bi, pred)) {
        return None;
    }
    let mut arrs: BTreeSet<Local> = BTreeSet::new();
    let mut accesses: Vec<(BlockId, usize, Local)> = Vec::new();
    for b in &lp.blocks {
        if *b == header && !rotated {
            continue;
        }
        if !dom.dominates(then_bb, *b) {
            continue;
        }
        for (ii, ins) in func.blocks[*b].instrs.iter().enumerate() {
            let (arr, idx) = match ins {
                Instr::ArrayGet {
                    arr,
                    index,
                    unchecked: false,
                    ..
                } => (*arr, *index),
                Instr::ArraySet {
                    arr,
                    index,
                    unchecked: false,
                    ..
                } => (*arr, *index),
                _ => continue,
            };
            if idx != iv {
                continue;
            }
            if !matches!(func.locals.get(arr as usize), Some(LirType::Array(_))) {
                continue;
            }
            let arr_defs = defs.get(arr);
            if arr_defs.iter().any(|(bi, _)| lp.blocks.contains(bi)) {
                continue;
            }
            if arr_defs.is_empty() {
                if !is_param(func, arr) {
                    continue;
                }
            } else if !arr_defs.iter().all(|(bi, _)| dom.dominates(*bi, pred)) {
                continue;
            }
            let reachable = if rotated {
                clean_cache.reachable_entry(func, header, iv, *b, ii)
            } else {
                clean_cache.reachable(func, header, then_bb, iv, *b, ii)
            };
            if !reachable {
                continue;
            }
            arrs.insert(arr);
            accesses.push((*b, ii, arr));
        }
    }
    if arrs.len() != 1 {
        return None;
    }
    let arr = *arrs.iter().next()?;
    let mut flat: Vec<(BlockId, usize)> = accesses
        .into_iter()
        .filter(|(_, _, a)| *a == arr)
        .map(|(b, ii, _)| (b, ii))
        .collect();
    if flat.is_empty() {
        return None;
    }
    flat.sort();
    flat.dedup();
    Some(VersionCandidate {
        header,
        pred,
        exit_bb,
        iv,
        bound,
        arr,
        blocks: lp.blocks.clone(),
        accesses: flat,
        init,
        rotated,
        latch,
    })
}

fn version_one(func: &mut Function, cand: &VersionCandidate) -> bool {
    let sorted: BTreeSet<BlockId> = cand.blocks.clone();
    if !sorted.contains(&cand.header) {
        return false;
    }
    let mut old_to_new: BTreeMap<BlockId, BlockId> = BTreeMap::new();
    let base = func.blocks.len();
    for (i, b) in sorted.iter().enumerate() {
        old_to_new.insert(*b, base + i);
    }
    let clone_header = match old_to_new.get(&cand.header) {
        Some(h) => *h,
        None => return false,
    };
    let zero_t = func.locals.len() as Local;
    func.locals.push(LirType::I64);
    let notnull_t = func.locals.len() as Local;
    func.locals.push(LirType::I64);
    let len_t = func.locals.len() as Local;
    func.locals.push(LirType::I64);
    let le_t = func.locals.len() as Local;
    func.locals.push(LirType::I64);
    let ok_t = func.locals.len() as Local;
    func.locals.push(LirType::I64);
    let mut new_blocks: Vec<Block> = Vec::with_capacity(sorted.len());
    for b in &sorted {
        let src = match func.blocks.get(*b) {
            Some(x) => x.clone(),
            None => return false,
        };
        let mut instrs = src.instrs;
        if cand.accesses.iter().any(|(ab, _)| ab == b) {
            for (ab, ii) in &cand.accesses {
                if ab != b {
                    continue;
                }
                match instrs.get_mut(*ii) {
                    Some(Instr::ArrayGet {
                        unchecked,
                        arr,
                        index,
                        ..
                    }) if *arr == cand.arr && *index == cand.iv => {
                        *unchecked = true;
                    }
                    Some(Instr::ArraySet {
                        unchecked,
                        arr,
                        index,
                        ..
                    }) if *arr == cand.arr && *index == cand.iv => {
                        *unchecked = true;
                    }
                    _ => return false,
                }
            }
        }
        let term = match src.term {
            Terminator::Br(t) => {
                if t == cand.header {
                    Terminator::Br(clone_header)
                } else if sorted.contains(&t) {
                    Terminator::Br(old_to_new[&t])
                } else if (*b == cand.header || Some(*b) == cand.latch) && t == cand.exit_bb {
                    Terminator::Br(cand.exit_bb)
                } else {
                    return false;
                }
            }
            Terminator::BrIf {
                span,
                cond,
                then_bb,
                else_bb,
            } => {
                let map = |t: BlockId| -> Option<BlockId> {
                    if sorted.contains(&t) {
                        Some(if t == cand.header {
                            clone_header
                        } else {
                            old_to_new[&t]
                        })
                    } else if (*b == cand.header || Some(*b) == cand.latch) && t == cand.exit_bb {
                        Some(cand.exit_bb)
                    } else {
                        None
                    }
                };
                match (map(then_bb), map(else_bb)) {
                    (Some(t), Some(e)) => Terminator::BrIf {
                        span,
                        cond,
                        then_bb: t,
                        else_bb: e,
                    },
                    _ => return false,
                }
            }
            Terminator::Switch {
                span,
                scrut,
                mut cases,
                default,
            } => {
                if !sorted.contains(&default) {
                    return false;
                }
                for (_, t) in cases.iter_mut() {
                    if !sorted.contains(t) {
                        return false;
                    }
                    *t = if *t == cand.header {
                        clone_header
                    } else {
                        old_to_new[t]
                    };
                }
                let default = if default == cand.header {
                    clone_header
                } else {
                    old_to_new[&default]
                };
                Terminator::Switch {
                    span,
                    scrut,
                    cases,
                    default,
                }
            }
            _ => return false,
        };
        new_blocks.push(Block { instrs, term });
    }
    let pred = match func.blocks.get_mut(cand.pred) {
        Some(b) => b,
        None => return false,
    };
    if !matches!(pred.term, Terminator::Br(t) if t == cand.header) {
        return false;
    }
    pred.instrs.push(Instr::Const {
        span: UNKNOWN_SPAN,
        dst: zero_t,
        lit: Lit::Int(0),
    });
    pred.instrs.push(Instr::Cmp {
        span: UNKNOWN_SPAN,
        op: CmpOp::NotEq,
        kind: NumKind::Int,
        dst: notnull_t,
        lhs: cand.arr,
        rhs: zero_t,
    });
    pred.instrs.push(Instr::ArrayLen {
        span: UNKNOWN_SPAN,
        dst: len_t,
        arr: cand.arr,
    });
    pred.instrs.push(Instr::Cmp {
        span: UNKNOWN_SPAN,
        op: CmpOp::LtEq,
        kind: NumKind::Int,
        dst: le_t,
        lhs: cand.bound,
        rhs: len_t,
    });
    pred.instrs.push(Instr::Arith {
        span: UNKNOWN_SPAN,
        op: ArithOp::BitAnd,
        kind: NumKind::Int,
        dst: ok_t,
        lhs: notnull_t,
        rhs: le_t,
    });
    let mut guard_cond = ok_t;
    if cand.rotated {
        let init_t = func.locals.len() as Local;
        func.locals.push(LirType::I64);
        let lt_t = func.locals.len() as Local;
        func.locals.push(LirType::I64);
        let ok2_t = func.locals.len() as Local;
        func.locals.push(LirType::I64);
        pred.instrs.push(Instr::Const {
            span: UNKNOWN_SPAN,
            dst: init_t,
            lit: Lit::Int(cand.init),
        });
        pred.instrs.push(Instr::Cmp {
            span: UNKNOWN_SPAN,
            op: CmpOp::Lt,
            kind: NumKind::Int,
            dst: lt_t,
            lhs: init_t,
            rhs: cand.bound,
        });
        pred.instrs.push(Instr::Arith {
            span: UNKNOWN_SPAN,
            op: ArithOp::BitAnd,
            kind: NumKind::Int,
            dst: ok2_t,
            lhs: ok_t,
            rhs: lt_t,
        });
        guard_cond = ok2_t;
    }
    pred.term = Terminator::BrIf {
        span: UNKNOWN_SPAN,
        cond: guard_cond,
        then_bb: clone_header,
        else_bb: cand.header,
    };
    func.blocks.extend(new_blocks);
    true
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum DefKind {
    New,
    Copy(Local),
    Other,
}

pub fn nonnull_locals(func: &Function) -> BTreeSet<Local> {
    let mut kinds: BTreeMap<Local, Vec<DefKind>> = BTreeMap::new();
    for block in &func.blocks {
        crate::instr::walk_instrs(&block.instrs, &mut |ins| match ins {
            Instr::ArrayNew { dst, .. } => kinds.entry(*dst).or_default().push(DefKind::New),
            Instr::Copy { dst, src, .. } => {
                kinds.entry(*dst).or_default().push(DefKind::Copy(*src))
            }
            Instr::Call { dsts, err, .. } => {
                for d in dsts {
                    kinds.entry(*d).or_default().push(DefKind::Other);
                }
                if let Some(e) = err {
                    kinds.entry(*e).or_default().push(DefKind::Other);
                }
            }
            _ => {
                if let Some(d) = instr_dst(ins) {
                    kinds.entry(d).or_default().push(DefKind::Other);
                }
            }
        });
        if let Terminator::BrErr { catch_bind, .. } = &block.term {
            kinds.entry(*catch_bind).or_default().push(DefKind::Other);
        }
    }
    let mut nn: BTreeSet<Local> = BTreeSet::new();
    for (l, ks) in &kinds {
        if !ks.is_empty() && ks.iter().all(|k| *k == DefKind::New) {
            nn.insert(*l);
        }
    }
    loop {
        let mut grown = false;
        for (l, ks) in &kinds {
            if nn.contains(l) || ks.is_empty() {
                continue;
            }
            if ks.iter().any(|k| *k == DefKind::Other) {
                continue;
            }
            if ks.iter().all(|k| {
                matches!(k, DefKind::New) || matches!(k, DefKind::Copy(s) if nn.contains(s))
            }) {
                nn.insert(*l);
                grown = true;
            }
        }
        if !grown {
            break;
        }
    }
    nn
}

pub fn version_counted_loops(func: &mut Function) -> bool {
    version_counted_loops_tracked(func).0
}

pub(crate) fn version_counted_loops_tracked(func: &mut Function) -> (bool, Vec<Span>) {
    version_counted_loops_tracked_with_facts(func, &mut None)
}

pub(crate) fn version_counted_loops_tracked_with_facts(
    func: &mut Function,
    slot: &mut Option<crate::licm::CfgFacts>,
) -> (bool, Vec<Span>) {
    let mut changed = false;
    let mut spans: Vec<Span> = Vec::new();
    loop {
        let defs = DefMap::build(func);
        let classes = AliasClasses::build(func);
        let mut clean_cache = CleanCache::new();
        let mut cands: Vec<(usize, VersionCandidate)> = {
            let facts = crate::licm::CfgFacts::ensure(slot, func);
            let dom = facts.dom();
            facts
                .loops()
                .iter()
                .filter_map(|lp| {
                    analyze_versionable(func, &defs, dom, lp, &classes, &mut clean_cache)
                        .map(|c| (lp.blocks.len(), c))
                })
                .collect()
        };
        if cands.is_empty() {
            break;
        }
        cands.sort_by_key(|(n, _)| *n);
        let mut fired = false;
        let mut claimed: BTreeSet<BlockId> = BTreeSet::new();
        for (_, cand) in cands {
            let mut footprint: BTreeSet<BlockId> = cand.blocks.clone();
            footprint.insert(cand.pred);
            footprint.insert(cand.exit_bb);
            if footprint.iter().any(|b| claimed.contains(b)) {
                continue;
            }
            let span = header_span(func, cand.header);
            if version_one(func, &cand) {
                if span != UNKNOWN_SPAN {
                    spans.push(span);
                }
                fired = true;
                changed = true;
                claimed.extend(footprint);
            }
        }
        if !fired {
            break;
        }
    }
    (changed, spans)
}

fn header_span(func: &Function, header: BlockId) -> Span {
    if let Some(block) = func.blocks.get(header) {
        for ins in &block.instrs {
            let span = ins.span();
            if span != UNKNOWN_SPAN {
                return span;
            }
        }
    }
    UNKNOWN_SPAN
}

pub struct ExactCountLoop {
    pub header: BlockId,
    pub latch: BlockId,
    pub blocks: BTreeSet<BlockId>,
    pub iv: Local,
    pub init: i64,
    pub bound: i64,
    pub add_block: BlockId,
    pub add_idx: usize,
    pub add_dst: Local,
    pub add_lhs: Local,
    pub add_rhs: Local,
}

fn induction_add(
    func: &Function,
    defs: &DefMap,
    blocks: &BTreeSet<BlockId>,
    iv: Local,
) -> Option<(BlockId, usize, Local, Local, Local, i64)> {
    let iv_defs = defs.get(iv);
    if iv_defs.len() != 2 {
        return None;
    }
    let in_loop: Vec<(BlockId, usize)> = iv_defs
        .iter()
        .copied()
        .filter(|(bi, _)| blocks.contains(bi))
        .collect();
    if in_loop.len() != 1 {
        return None;
    }
    let (bi, ii) = in_loop[0];
    if ii == usize::MAX {
        return None;
    }
    let step_of = |l: Local| const_of(func, defs, l);
    match func.blocks.get(bi)?.instrs.get(ii)? {
        Instr::Copy { dst, src, .. } if *dst == iv => {
            let tdefs = defs.get(*src);
            if tdefs.len() != 1 {
                return None;
            }
            let (tbi, tii) = tdefs[0];
            if tii == usize::MAX {
                return None;
            }
            match func.blocks.get(tbi)?.instrs.get(tii)? {
                Instr::Arith {
                    op: ArithOp::Add,
                    lhs,
                    rhs,
                    dst,
                    ..
                } if *dst == *src => {
                    if *lhs == iv {
                        Some((tbi, tii, *dst, *lhs, *rhs, step_of(*rhs)?))
                    } else if *rhs == iv {
                        Some((tbi, tii, *dst, *lhs, *rhs, step_of(*lhs)?))
                    } else {
                        None
                    }
                }
                _ => None,
            }
        }
        Instr::Arith {
            op: ArithOp::Add,
            lhs,
            rhs,
            dst,
            ..
        } if *dst == iv => {
            if *lhs == iv {
                Some((bi, ii, *dst, *lhs, *rhs, step_of(*rhs)?))
            } else if *rhs == iv {
                Some((bi, ii, *dst, *lhs, *rhs, step_of(*lhs)?))
            } else {
                None
            }
        }
        _ => None,
    }
}

fn const_init(
    func: &Function,
    defs: &DefMap,
    blocks: &BTreeSet<BlockId>,
    local: Local,
) -> Option<(BlockId, i64)> {
    let mut seen: BTreeSet<Local> = BTreeSet::new();
    let mut cur = local;
    loop {
        if !seen.insert(cur) {
            return None;
        }
        let defs = defs.get(cur);
        if defs.len() != 1 {
            return None;
        }
        let (bi, ii) = defs[0];
        if ii == usize::MAX || blocks.contains(&bi) {
            return None;
        }
        match func.blocks.get(bi)?.instrs.get(ii)? {
            Instr::Const {
                lit: Lit::Int(c), ..
            } => return Some((bi, *c)),
            Instr::Copy { src, .. } => cur = *src,
            _ => return None,
        }
    }
}

fn loop_cfg_preds(func: &Function) -> Vec<Vec<BlockId>> {
    let n = func.blocks.len();
    let mut preds: Vec<Vec<BlockId>> = vec![Vec::new(); n];
    for (i, block) in func.blocks.iter().enumerate() {
        for t in term_targets(&block.term) {
            if t < n {
                preds[t].push(i);
            }
        }
    }
    preds
}

fn analyze_exact(
    func: &Function,
    defs: &DefMap,
    dom: &DominatorTree,
    lp: &NaturalLoop,
    loops: &[NaturalLoop],
) -> Option<ExactCountLoop> {
    let (iv, bound_local, then_bb, bound_le) = header_check(func, lp.header)?;
    if bound_le || then_bb == lp.header {
        return None;
    }
    let cond = match func.blocks.get(lp.header).map(|b| &b.term) {
        Some(Terminator::BrIf { cond, .. }) => *cond,
        _ => return None,
    };
    let int_cmp = func
        .blocks
        .get(lp.header)?
        .instrs
        .iter()
        .any(|ins| matches!(ins, Instr::Cmp { kind: NumKind::Int, dst, .. } if *dst == cond));
    if !int_cmp {
        return None;
    }
    let n = func.blocks.len();
    let mut then_preds: Vec<BlockId> = Vec::new();
    for (i, block) in func.blocks.iter().enumerate() {
        if i < n && term_targets(&block.term).contains(&then_bb) {
            then_preds.push(i);
        }
    }
    if then_preds != vec![lp.header] {
        return None;
    }
    let bound = const_of(func, defs, bound_local)?;
    if bound <= 0 {
        return None;
    }
    let (add_block, add_idx, add_dst, add_lhs, add_rhs, step) =
        induction_add(func, defs, &lp.blocks, iv)?;
    if step != 1 || add_block == lp.header {
        return None;
    }
    let outside: Vec<(BlockId, usize)> = defs
        .get(iv)
        .iter()
        .copied()
        .filter(|(bi, _)| !lp.blocks.contains(bi))
        .collect();
    if outside.len() != 1 {
        return None;
    }
    let (obi, oii) = outside[0];
    if oii == usize::MAX {
        return None;
    }
    let (init_block, init) = match func.blocks.get(obi)?.instrs.get(oii)? {
        Instr::Const {
            lit: Lit::Int(c), ..
        } => (obi, *c),
        Instr::Copy { src, .. } => const_init(func, defs, &lp.blocks, *src)?,
        _ => return None,
    };
    let externals = external_preds(func, lp.header, &lp.blocks);
    if externals.len() != 1 {
        return None;
    }
    let pred = externals[0];
    if !matches!(func.blocks.get(pred).map(|b| &b.term), Some(Terminator::Br(t)) if *t == lp.header)
    {
        return None;
    }
    if !dom.dominates(init_block, pred) {
        return None;
    }
    let preds = loop_cfg_preds(func);
    for b in &lp.blocks {
        for p in preds.get(*b).cloned().unwrap_or_default() {
            if !lp.blocks.contains(&p) && p != pred {
                return None;
            }
        }
    }
    let latches = loop_latches(func, &lp.blocks, lp.header);
    if latches.len() != 1 {
        return None;
    }
    let latch = latches[0];
    let exit_bb = match func.blocks.get(lp.header).map(|b| &b.term) {
        Some(Terminator::BrIf {
            then_bb: t,
            else_bb: e,
            ..
        }) if *t == then_bb => *e,
        _ => return None,
    };
    if lp.blocks.contains(&exit_bb) {
        return None;
    }
    for b in &lp.blocks {
        match &func.blocks[*b].term {
            Terminator::Br(t) => {
                if !lp.blocks.contains(t) && !(*b == lp.header && *t == exit_bb) {
                    return None;
                }
            }
            Terminator::BrIf {
                then_bb: t,
                else_bb: e,
                ..
            } => {
                for target in [*t, *e] {
                    if !lp.blocks.contains(&target) && !(*b == lp.header && target == exit_bb) {
                        return None;
                    }
                }
            }
            _ => return None,
        }
    }
    for other in loops {
        if other.blocks.contains(&add_block) && !other.blocks.is_superset(&lp.blocks) {
            return None;
        }
    }
    let mut stack: Vec<BlockId> = vec![then_bb];
    let mut seen: BTreeSet<BlockId> = BTreeSet::new();
    while let Some(b) = stack.pop() {
        if b == add_block || b == lp.header || !seen.insert(b) {
            continue;
        }
        if b == latch {
            return None;
        }
        if !lp.blocks.contains(&b) {
            continue;
        }
        for t in term_targets(&func.blocks[b].term) {
            stack.push(t);
        }
    }
    Some(ExactCountLoop {
        header: lp.header,
        latch,
        blocks: lp.blocks.clone(),
        iv,
        init,
        bound,
        add_block,
        add_idx,
        add_dst,
        add_lhs,
        add_rhs,
    })
}

pub struct IndexStrideFacts {
    defs: DefMap,
    dom: crate::licm::DominatorTree,
    counted: Vec<CountedLoop>,
}

pub fn index_stride_facts(func: &Function) -> IndexStrideFacts {
    let defs = DefMap::build(func);
    let dom = crate::licm::compute_dominators(func);
    let loops = crate::licm::find_natural_loops(func, &dom);
    let counted: Vec<CountedLoop> = loops
        .iter()
        .filter_map(|lp| analyze_counted_d(func, &defs, lp))
        .collect();
    IndexStrideFacts { defs, dom, counted }
}

pub fn index_unit_stride_with_facts(
    func: &Function,
    facts: &IndexStrideFacts,
    iv: Local,
    access_b: BlockId,
    access_ii: usize,
    index: Local,
) -> bool {
    if iv == index {
        return true;
    }
    let counted = &facts.counted;
    if counted.iter().all(|l| l.iv != iv) {
        return false;
    }
    let mut nest: Vec<&CountedLoop> = counted
        .iter()
        .filter(|l| l.blocks.contains(&access_b))
        .collect();
    if nest.is_empty() {
        return false;
    }
    nest.sort_by_key(|l| std::cmp::Reverse(l.blocks.len()));
    match idx_affine_d(
        func,
        &facts.defs,
        &nest,
        &facts.dom,
        access_b,
        access_ii,
        index,
        0,
    ) {
        Some(form) => form.coeffs.get(&iv) == Some(&1),
        None => false,
    }
}

pub fn index_unit_stride(
    func: &Function,
    iv: Local,
    access_b: BlockId,
    access_ii: usize,
    index: Local,
) -> bool {
    if iv == index {
        return true;
    }
    let facts = index_stride_facts(func);
    index_unit_stride_with_facts(func, &facts, iv, access_b, access_ii, index)
}

pub fn exact_count_loops(func: &Function) -> Vec<ExactCountLoop> {
    let dom = crate::licm::compute_dominators(func);
    let loops = crate::licm::find_natural_loops(func, &dom);
    exact_count_loops_with_dom(func, &dom, &loops)
}

pub fn exact_count_loops_with_dom(
    func: &Function,
    dom: &crate::licm::DominatorTree,
    loops: &[crate::licm::NaturalLoop],
) -> Vec<ExactCountLoop> {
    let defs = DefMap::build(func);
    let mut out: Vec<ExactCountLoop> = loops
        .iter()
        .filter_map(|lp| analyze_exact(func, &defs, dom, lp, loops))
        .collect();
    out.sort_by_key(|l| (l.header, l.latch));
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn header_check_fixture() -> Function {
        Function {
            name: "Main".to_string(),
            params: Vec::new(),
            sig_params: Vec::new(),
            ret: LirType::I64,
            throws: false,
            is_unsafe: false,
            method_self: false,
            is_pub: false,
            is_closure: false,
            locals: vec![LirType::I64; 6],
            blocks: vec![
                Block {
                    instrs: vec![Instr::Const {
                        span: UNKNOWN_SPAN,
                        dst: 1,
                        lit: Lit::Int(0),
                    }],
                    term: Terminator::Br(1),
                },
                Block {
                    instrs: vec![
                        Instr::Const {
                            span: UNKNOWN_SPAN,
                            dst: 2,
                            lit: Lit::Int(4),
                        },
                        Instr::Const {
                            span: UNKNOWN_SPAN,
                            dst: 5,
                            lit: Lit::Int(1),
                        },
                        Instr::Cmp {
                            span: UNKNOWN_SPAN,
                            op: CmpOp::Lt,
                            kind: NumKind::Int,
                            dst: 3,
                            lhs: 1,
                            rhs: 2,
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
                    instrs: vec![
                        Instr::Arith {
                            span: UNKNOWN_SPAN,
                            op: ArithOp::Add,
                            kind: NumKind::Int,
                            dst: 4,
                            lhs: 1,
                            rhs: 5,
                        },
                        Instr::Copy {
                            span: UNKNOWN_SPAN,
                            dst: 1,
                            src: 4,
                        },
                    ],
                    term: Terminator::Br(1),
                },
                Block {
                    instrs: Vec::new(),
                    term: Terminator::Ret(vec![1]),
                },
            ],
        }
    }

    #[test]
    fn detects_header_check() {
        let f = header_check_fixture();
        let (iv, bound, then_bb, _le) = header_check(&f, 1).unwrap();
        assert_eq!((iv, bound, then_bb), (1, 2, 2));
        let defs = DefMap::build(&f);
        let inc = increment_at(&defs, &BTreeSet::from([1, 2]), 1).unwrap();
        assert!(increment_ok(&f, &defs, inc.0, inc.1, 1));
    }

    #[test]
    fn rejects_missing_check() {
        let mut f = header_check_fixture();
        f.blocks[1].term = Terminator::Br(2);
        assert!(header_check(&f, 1).is_none());
    }

    fn unchecked_flags(src: &str, entry: &str) -> Vec<bool> {
        collect_flags(src, entry, false)
    }

    fn collect_flags(src: &str, entry: &str, version: bool) -> Vec<bool> {
        let mut m = frontend::parser::Parser::parse_module(src).expect("parse");
        assert!(frontend::desugar::desugar(&mut m).is_empty());
        let mut module = crate::lower::lower(&m).expect("lower");
        let f = module
            .functions
            .iter_mut()
            .find(|f| f.name == entry)
            .expect("entry");
        if version {
            version_counted_loops(f);
        }
        let dom = crate::licm::compute_dominators(f);
        let loops = crate::licm::find_natural_loops(f, &dom);
        eliminate_bounds_checks(f, &dom, &loops);
        let mut out = Vec::new();
        for b in &f.blocks {
            for ins in &b.instrs {
                match ins {
                    Instr::ArrayGet { unchecked, .. } | Instr::ArraySet { unchecked, .. } => {
                        out.push(*unchecked)
                    }
                    _ => {}
                }
            }
        }
        out
    }

    fn versioned_shape(src: &str, entry: &str) -> (Vec<bool>, usize, usize, usize) {
        let mut m = frontend::parser::Parser::parse_module(src).expect("parse");
        assert!(frontend::desugar::desugar(&mut m).is_empty());
        let mut module = crate::lower::lower(&m).expect("lower");
        let f = module
            .functions
            .iter_mut()
            .find(|f| f.name == entry)
            .expect("entry");
        let before_blocks = f.blocks.len();
        version_counted_loops(f);
        let after_blocks = f.blocks.len();
        let dom = crate::licm::compute_dominators(f);
        let loops = crate::licm::find_natural_loops(f, &dom);
        eliminate_bounds_checks(f, &dom, &loops);
        let mut out = Vec::new();
        let mut lens = 0;
        for b in &f.blocks {
            for ins in &b.instrs {
                match ins {
                    Instr::ArrayGet { unchecked, .. } | Instr::ArraySet { unchecked, .. } => {
                        out.push(*unchecked)
                    }
                    Instr::ArrayLen { .. } => lens += 1,
                    _ => {}
                }
            }
        }
        (out, before_blocks, after_blocks, lens)
    }

    #[test]
    fn const_bound_plain_index_elided() {
        let flags = unchecked_flags(
            "fn Main(): Int {\n    let a = [1, 2, 3, 4, 5];\n    let s = 0;\n    let i = 0;\n    while i < 5 {\n        s = s + a[i];\n        i = i + 1;\n    }\n    return s;\n}\n",
            "Main",
        );
        let mut sorted = flags.clone();
        sorted.sort();
        assert_eq!(sorted, vec![false, true]);
        assert_eq!(flags.iter().filter(|u| **u).count(), 1);
    }

    #[test]
    fn nested_offset_index_elided() {
        let flags = unchecked_flags(
            "fn Main(): Int {\n    let a = [1, 2, 3, 4, 5];\n    let s = 0;\n    let i = 0;\n    while i < 5 {\n        let j = i + 1;\n        while j < 5 {\n            s = s + a[j];\n            j = j + 1;\n        }\n        i = i + 1;\n    }\n    return s;\n}\n",
            "Main",
        );
        let mut sorted = flags.clone();
        sorted.sort();
        assert_eq!(sorted, vec![false, true]);
        assert_eq!(flags.iter().filter(|u| **u).count(), 1);
    }

    #[test]
    fn affine_index_elided() {
        let flags = unchecked_flags(
            "fn Main(): Int {\n    let n = 8;\n    let a: Array<Int> = [];\n    let r = 0;\n    while r < n {\n        let j = 0;\n        while j < n {\n            a[r * n + j] = r;\n            j = j + 1;\n        }\n        r = r + 1;\n    }\n    return 0;\n}\n",
            "Main",
        );
        let mut sorted = flags.clone();
        sorted.sort();
        assert_eq!(sorted, vec![false, true]);
        assert_eq!(flags.iter().filter(|u| **u).count(), 1);
    }

    #[test]
    fn push_in_loop_keeps_checks() {
        let flags = unchecked_flags(
            "fn Main(): Int {\n    let a = [1, 2, 3];\n    let s = 0;\n    let i = 0;\n    while i < 5 {\n        s = s + a[i];\n        a.push(9);\n        i = i + 1;\n    }\n    return s;\n}\n",
            "Main",
        );
        assert_eq!(flags, vec![false]);
    }

    #[test]
    fn conditional_access_keeps_checks() {
        let flags = unchecked_flags(
            "fn Main(): Int {\n    let a = [1, 2, 3];\n    let s = 0;\n    let i = 0;\n    while i < 5 {\n        if i > 10 {\n            s = s + a[i];\n        }\n        i = i + 1;\n    }\n    return s;\n}\n",
            "Main",
        );
        assert_eq!(flags, vec![false]);
    }

    #[test]
    fn len_bound_still_elided() {
        let flags = unchecked_flags(
            "fn Main(): Int {\n    let a = [1, 2, 3, 4, 5];\n    let s = 0;\n    let i = 0;\n    let n = a.length;\n    while i < n {\n        s = s + a[i];\n        i = i + 1;\n    }\n    return s;\n}\n",
            "Main",
        );
        assert_eq!(flags, vec![true]);
    }

    #[test]
    fn param_bound_keeps_checks() {
        let flags = unchecked_flags(
            "fn f(a: Array<Int>, n: Int): Int {\n    let s = 0;\n    let i = 0;\n    while i < n {\n        s = s + a[i];\n        i = i + 1;\n    }\n    return s;\n}\nfn Main(): Int {\n    return 0;\n}\n",
            "f",
        );
        assert!(!flags.is_empty());
        assert!(flags.iter().all(|u| !u));
    }

    #[test]
    fn param_bound_versions_with_checked_fallback() {
        let src = "fn f(a: Array<Int>, n: Int): Int {\n    let s = 0;\n    let i = 0;\n    while i < n {\n        s = s + a[i];\n        i = i + 1;\n    }\n    return s;\n}\nfn Main(): Int {\n    return 0;\n}\n";
        let (flags, before, after, lens) = versioned_shape(src, "f");
        assert!(after > before, "versioning must clone the loop");
        assert_eq!(lens, 1, "exactly one guard length probe, got {lens}");
        assert!(
            flags.contains(&false),
            "original checked loop must survive, got {flags:?}"
        );
        assert!(
            flags.contains(&true),
            "unchecked clone must exist, got {flags:?}"
        );
    }

    #[test]
    fn versioned_guard_selects_clone_or_fallback() {
        let src = "fn f(a: Array<Int>, n: Int): Int {\n    let s = 0;\n    let i = 0;\n    while i < n {\n        s = s + a[i];\n        i = i + 1;\n    }\n    return s;\n}\nfn Main(): Int {\n    return 0;\n}\n";
        let mut m = frontend::parser::Parser::parse_module(src).expect("parse");
        assert!(frontend::desugar::desugar(&mut m).is_empty());
        let mut module = crate::lower::lower(&m).expect("lower");
        let f = module
            .functions
            .iter_mut()
            .find(|f| f.name == "f")
            .expect("entry");
        assert!(version_counted_loops(f));
        let mut checked = 0;
        let mut unchecked = 0;
        let mut guard_branches = 0;
        for b in &f.blocks {
            for ins in &b.instrs {
                match ins {
                    Instr::ArrayGet {
                        unchecked: false, ..
                    } => checked += 1,
                    Instr::ArrayGet {
                        unchecked: true, ..
                    } => unchecked += 1,
                    _ => {}
                }
            }
            if let Terminator::BrIf { .. } = &b.term {
                if b.instrs
                    .iter()
                    .any(|ins| matches!(ins, Instr::ArrayLen { .. }))
                {
                    guard_branches += 1;
                }
            }
        }
        assert_eq!(
            (checked, unchecked),
            (1, 1),
            "original checked access plus one unchecked clone"
        );
        assert_eq!(
            guard_branches, 1,
            "exactly one guard branch on the length probe"
        );
    }

    #[test]
    fn versioning_skips_push_loop() {
        let src = "fn Main(): Int {\n    let a = [1, 2, 3];\n    let s = 0;\n    let i = 0;\n    while i < 5 {\n        s = s + a[i];\n        a.push(9);\n        i = i + 1;\n    }\n    return s;\n}\n";
        let (flags, before, after, _) = versioned_shape(src, "Main");
        assert_eq!(before, after, "mutating loop must not be cloned");
        assert!(flags.iter().all(|u| !u), "{flags:?}");
    }

    #[test]
    fn versioning_skips_conditional_access() {
        let src = "fn Main(): Int {\n    let a = [1, 2, 3];\n    let s = 0;\n    let i = 0;\n    while i < 5 {\n        if i > 10 {\n            s = s + a[i];\n        }\n        i = i + 1;\n    }\n    return s;\n}\n";
        let (flags, before, after, _) = versioned_shape(src, "Main");
        assert_eq!(before, after, "conditional access must not be cloned");
        assert_eq!(flags, vec![false]);
    }

    #[test]
    fn versioning_skips_multi_array_loop() {
        let src = "fn f(a: Array<Int>, b: Array<Int>, n: Int): Int {\n    let s = 0;\n    let i = 0;\n    while i < n {\n        s = s + a[i] + b[i];\n        i = i + 1;\n    }\n    return s;\n}\nfn Main(): Int {\n    return 0;\n}\n";
        let (flags, before, after, _) = versioned_shape(src, "f");
        assert_eq!(before, after, "multi-array loop must not be cloned");
        assert!(flags.iter().all(|u| !u), "{flags:?}");
    }

    #[test]
    fn nested_param_loops_version_inner() {
        let src = "fn f(a: Array<Int>, n: Int): Int {\n    let s = 0;\n    let i = 0;\n    while i < n {\n        let j = 0;\n        while j < n {\n            s = s + a[j];\n            j = j + 1;\n        }\n        i = i + 1;\n    }\n    return s;\n}\nfn Main(): Int {\n    return 0;\n}\n";
        let (flags, before, after, _) = versioned_shape(src, "f");
        assert!(after > before, "inner loop must be cloned");
        assert!(flags.contains(&false), "{flags:?}");
        assert!(flags.contains(&true), "{flags:?}");
    }

    #[test]
    fn nonnull_finds_fresh_arrays_only() {
        let mut m = frontend::parser::Parser::parse_module(
            "fn f(a: Array<Int>): Int {\n    let b: Array<Int> = [];\n    let c = b;\n    return b[0] + c[0] + a[0];\n}\nfn Main(): Int {\n    return 0;\n}\n",
        )
        .expect("parse");
        assert!(frontend::desugar::desugar(&mut m).is_empty());
        let module = crate::lower::lower(&m).expect("lower");
        let f = module
            .functions
            .iter()
            .find(|f| f.name == "f")
            .expect("entry");
        let nn = nonnull_locals(f);
        let fresh: Vec<Local> = f
            .blocks
            .iter()
            .flat_map(|b| b.instrs.iter())
            .filter_map(|ins| match ins {
                Instr::ArrayNew { dst, .. } => Some(*dst),
                _ => None,
            })
            .collect();
        assert_eq!(fresh.len(), 1, "one fresh array expected");
        assert!(nn.contains(&fresh[0]), "ArrayNew result must be non-null");
        assert!(!nn.contains(&0), "parameter array stays nullable");
        assert_eq!(nn.len(), 3, "fresh array plus its two copies, got {nn:?}");
    }

    #[test]
    fn nonnull_excludes_reassigned() {
        let mut m = frontend::parser::Parser::parse_module(
            "fn f(a: Array<Int>, b: Array<Int>): Int {\n    let c: Array<Int> = [];\n    c = a;\n    return c[0];\n}\nfn Main(): Int {\n    return 0;\n}\n",
        )
        .expect("parse");
        assert!(frontend::desugar::desugar(&mut m).is_empty());
        let module = crate::lower::lower(&m).expect("lower");
        let f = module
            .functions
            .iter()
            .find(|f| f.name == "f")
            .expect("entry");
        let nn = nonnull_locals(f);
        let reassigned: Local = f
            .blocks
            .iter()
            .flat_map(|b| b.instrs.iter())
            .find_map(|ins| match ins {
                Instr::ArrayGet { arr, .. } => Some(*arr),
                _ => None,
            })
            .expect("one array read");
        assert!(
            !nn.contains(&reassigned),
            "reassigned array must not be non-null, got {nn:?}"
        );
    }

    fn exact_of(src: &str, entry: &str) -> Vec<(i64, i64)> {
        let mut m = frontend::parser::Parser::parse_module(src).expect("parse");
        assert!(frontend::desugar::desugar(&mut m).is_empty());
        let module = crate::lower::lower(&m).expect("lower");
        let f = module
            .functions
            .iter()
            .find(|f| f.name == entry)
            .expect("entry");
        exact_count_loops(f)
            .iter()
            .map(|l| (l.init, l.bound))
            .collect()
    }

    #[test]
    fn exact_count_fires_on_const_bound() {
        let trips = exact_of(
            "fn Main(): Int {\n    let s = 0;\n    let i = 0;\n    while i < 5 {\n        s = s + i;\n        i = i + 1;\n    }\n    return s;\n}\n",
            "Main",
        );
        assert_eq!(trips, vec![(0, 5)], "{trips:?}");
    }

    #[test]
    fn exact_count_rejects_param_bound() {
        let trips = exact_of(
            "fn f(n: Int): Int {\n    let s = 0;\n    let i = 0;\n    while i < n {\n        s = s + i;\n        i = i + 1;\n    }\n    return s;\n}\nfn Main(): Int {\n    return 0;\n}\n",
            "f",
        );
        assert!(trips.is_empty(), "{trips:?}");
    }

    #[test]
    fn exact_count_rejects_step_two() {
        let trips = exact_of(
            "fn Main(): Int {\n    let s = 0;\n    let i = 0;\n    while i < 8 {\n        s = s + i;\n        i = i + 2;\n    }\n    return s;\n}\n",
            "Main",
        );
        assert!(trips.is_empty(), "{trips:?}");
    }

    #[test]
    fn exact_count_rejects_early_exit() {
        let trips = exact_of(
            "fn Main(): Int {\n    let s = 0;\n    let i = 0;\n    while i < 8 {\n        if i == 3 {\n            break;\n        }\n        s = s + i;\n        i = i + 1;\n    }\n    return s;\n}\n",
            "Main",
        );
        assert!(trips.is_empty(), "{trips:?}");
    }

    #[test]
    fn exact_count_covers_nested_loops() {
        let mut trips = exact_of(
            "fn Main(): Int {\n    let s = 0;\n    let i = 0;\n    while i < 3 {\n        let j = 0;\n        while j < 4 {\n            s = s + i + j;\n            j = j + 1;\n        }\n        i = i + 1;\n    }\n    return s;\n}\n",
            "Main",
        );
        trips.sort();
        assert_eq!(trips, vec![(0, 3), (0, 4)], "{trips:?}");
    }

    #[test]
    fn exact_count_covers_zero_trip_shape() {
        let trips = exact_of(
            "fn Main(): Int {\n    let s = 7;\n    let i = 10;\n    while i < 5 {\n        s = s + i;\n        i = i + 1;\n    }\n    return s;\n}\n",
            "Main",
        );
        assert_eq!(trips, vec![(10, 5)], "{trips:?}");
    }
}
