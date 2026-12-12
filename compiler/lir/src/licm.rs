use crate::instr::*;
use crate::opt::{instr_dst, instr_reads, term_reads};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone)]
pub struct DominatorTree {
    dom: Vec<Vec<u64>>,
    words: usize,
}

impl DominatorTree {
    pub fn dominates(&self, a: BlockId, b: BlockId) -> bool {
        match self.dom.get(b) {
            Some(row) => {
                let word = a / 64;
                word < self.words && row[word] & (1u64 << (a % 64)) != 0
            }
            None => false,
        }
    }
}

pub fn compute_dominators(func: &Function) -> DominatorTree {
    let n = func.blocks.len();
    let words = (n + 63) / 64;
    let mut preds: Vec<Vec<BlockId>> = vec![Vec::new(); n];
    for (i, block) in func.blocks.iter().enumerate() {
        for t in term_targets(&block.term) {
            if t < n {
                preds[t].push(i);
            }
        }
    }
    let mut dom: Vec<Vec<u64>> = vec![vec![!0u64; words]; n];
    if n > 0 {
        let mask = if n % 64 != 0 {
            (1u64 << (n % 64)) - 1
        } else {
            !0u64
        };
        for row in dom.iter_mut() {
            row[words - 1] &= mask;
        }
        dom[0].fill(0);
        dom[0][0] = 1;
    }
    let mut next = vec![0u64; words];
    let mut changed = true;
    while changed {
        changed = false;
        for b in 1..n {
            let mut first = true;
            for p in &preds[b] {
                if first {
                    next.copy_from_slice(&dom[*p]);
                    first = false;
                } else {
                    for (word, other) in next.iter_mut().zip(&dom[*p]) {
                        *word &= *other;
                    }
                }
            }
            if first {
                next.fill(0);
            }
            next[b / 64] |= 1u64 << (b % 64);
            if next != dom[b] {
                dom[b].copy_from_slice(&next);
                changed = true;
            }
        }
    }
    DominatorTree { dom, words }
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

#[derive(Clone, Debug)]
pub struct NaturalLoop {
    pub header: BlockId,
    pub blocks: BTreeSet<BlockId>,
}

#[derive(Clone, Debug, Default)]
pub struct BlockSet {
    words: Vec<u64>,
    len: usize,
}

impl PartialEq for BlockSet {
    fn eq(&self, other: &BlockSet) -> bool {
        if self.len != other.len {
            return false;
        }
        let n = self.words.len().max(other.words.len());
        (0..n).all(|i| {
            self.words.get(i).copied().unwrap_or(0) == other.words.get(i).copied().unwrap_or(0)
        })
    }
}

impl Eq for BlockSet {}

pub struct BlockIter<'a> {
    words: &'a [u64],
    word: usize,
    bits: u64,
}

impl Iterator for BlockIter<'_> {
    type Item = BlockId;

    fn next(&mut self) -> Option<BlockId> {
        loop {
            if self.bits != 0 {
                let bit = self.bits.trailing_zeros() as usize;
                self.bits &= self.bits - 1;
                return Some(self.word * 64 + bit);
            }
            self.word += 1;
            if self.word >= self.words.len() {
                return None;
            }
            self.bits = self.words[self.word];
        }
    }
}

impl<'a> IntoIterator for &'a BlockSet {
    type Item = BlockId;
    type IntoIter = BlockIter<'a>;

    fn into_iter(self) -> BlockIter<'a> {
        self.iter()
    }
}

impl BlockSet {
    pub fn from_btree(set: &BTreeSet<BlockId>) -> BlockSet {
        let top = set.iter().next_back().copied().unwrap_or(0);
        let mut out = BlockSet {
            words: vec![0; (top + 64) / 64],
            len: set.len(),
        };
        for &b in set {
            out.words[b / 64] |= 1u64 << (b % 64);
        }
        out
    }

    pub fn contains(&self, b: &BlockId) -> bool {
        match self.words.get(b / 64) {
            Some(word) => word & (1u64 << (b % 64)) != 0,
            None => false,
        }
    }

    pub fn len(&self) -> usize {
        self.len
    }

    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    pub fn iter(&self) -> BlockIter<'_> {
        BlockIter {
            words: &self.words,
            word: 0,
            bits: self.words.first().copied().unwrap_or(0),
        }
    }

    pub fn word(&self, i: usize) -> u64 {
        self.words.get(i).copied().unwrap_or(0)
    }

    pub fn word_count(&self) -> usize {
        self.words.len()
    }

    pub fn is_subset(&self, other: &BlockSet) -> bool {
        let n = self.words.len().max(other.words.len());
        (0..n).all(|i| self.word(i) & !other.word(i) == 0)
    }

    pub fn is_superset(&self, other: &BlockSet) -> bool {
        other.is_subset(self)
    }

    pub fn is_disjoint(&self, other: &BlockSet) -> bool {
        let n = self.words.len().max(other.words.len());
        (0..n).all(|i| self.word(i) & other.word(i) == 0)
    }

    pub fn to_btree_set(&self) -> BTreeSet<BlockId> {
        self.iter().collect()
    }
}

pub fn find_natural_loops(func: &Function, dom: &DominatorTree) -> Vec<NaturalLoop> {
    let n = func.blocks.len();
    let mut preds: Vec<Vec<BlockId>> = vec![Vec::new(); n];
    for (i, block) in func.blocks.iter().enumerate() {
        for t in term_targets(&block.term) {
            if t < n {
                preds[t].push(i);
            }
        }
    }
    let mut by_header: BTreeMap<BlockId, Vec<BlockId>> = BTreeMap::new();
    for (latch, block) in func.blocks.iter().enumerate() {
        for t in term_targets(&block.term) {
            if t < n && dom.dominates(t, latch) {
                by_header.entry(t).or_default().push(latch);
            }
        }
    }
    let mut loops: Vec<NaturalLoop> = Vec::new();
    for (header, latches) in by_header {
        let mut blocks: BTreeSet<BlockId> = BTreeSet::from([header]);
        let mut stack: Vec<BlockId> = Vec::new();
        for latch in latches {
            if blocks.insert(latch) {
                stack.push(latch);
            }
        }
        while let Some(b) = stack.pop() {
            for p in &preds[b] {
                if blocks.insert(*p) {
                    stack.push(*p);
                }
            }
        }
        loops.push(NaturalLoop { header, blocks });
    }
    loops.sort_by_key(|l| l.blocks.len());
    loops
}

fn loop_defs(func: &Function, blocks: &BTreeSet<BlockId>) -> BTreeMap<Local, usize> {
    let mut defs: BTreeMap<Local, usize> = BTreeMap::new();
    for b in blocks {
        for ins in &func.blocks[*b].instrs {
            if let Some(dst) = instr_dst(ins) {
                *defs.entry(dst).or_default() += 1;
            }
            if let Instr::Call { dsts, err, .. } = ins {
                for d in dsts {
                    *defs.entry(*d).or_default() += 1;
                }
                if let Some(e) = err {
                    *defs.entry(*e).or_default() += 1;
                }
            }
            if let Instr::Defer { body, .. } = ins {
                for nested in body {
                    if let Some(dst) = instr_dst(nested) {
                        *defs.entry(dst).or_default() += 1;
                    }
                }
            }
        }
        if let Terminator::BrErr { catch_bind, .. } = &func.blocks[*b].term {
            *defs.entry(*catch_bind).or_default() += 1;
        }
    }
    defs
}

fn divisor_nonzero_map(func: &Function, blocks: &BTreeSet<BlockId>) -> BTreeMap<Local, bool> {
    let mut count: BTreeMap<Local, usize> = BTreeMap::new();
    let mut nonzero: BTreeSet<Local> = BTreeSet::new();
    for (bi, block) in func.blocks.iter().enumerate() {
        for ins in &block.instrs {
            if let Some(dst) = instr_dst(ins) {
                *count.entry(dst).or_default() += 1;
                if !blocks.contains(&bi) {
                    if let Instr::Const {
                        lit: Lit::Int(n), ..
                    } = ins
                    {
                        if *n != 0 {
                            nonzero.insert(dst);
                        }
                    }
                }
            }
        }
    }
    count
        .into_iter()
        .map(|(local, c)| (local, c == 1 && nonzero.contains(&local)))
        .collect()
}

pub fn proven_nonzero_locals(func: &Function) -> BTreeSet<Local> {
    divisor_nonzero_map(func, &BTreeSet::new())
        .into_iter()
        .filter(|(_, nonzero)| *nonzero)
        .map(|(local, _)| local)
        .collect()
}

fn invariant_candidates(
    func: &Function,
    blocks: &BTreeSet<BlockId>,
    defs: &BTreeMap<Local, usize>,
) -> Vec<(BlockId, usize)> {
    let divisors = divisor_nonzero_map(func, blocks);
    let mut def_sites: BTreeMap<Local, Vec<(BlockId, usize)>> = BTreeMap::new();
    let mut users: BTreeMap<Local, Vec<(BlockId, usize)>> = BTreeMap::new();
    let mut queue: std::collections::VecDeque<(BlockId, usize)> = std::collections::VecDeque::new();
    for b in blocks {
        for (i, ins) in func.blocks[*b].instrs.iter().enumerate() {
            queue.push_back((*b, i));
            if let Some(dst) = instr_dst(ins) {
                def_sites.entry(dst).or_default().push((*b, i));
            }
            match ins {
                Instr::Copy { src, .. } => {
                    users.entry(*src).or_default().push((*b, i));
                }
                Instr::Arith { lhs, rhs, .. } => {
                    users.entry(*lhs).or_default().push((*b, i));
                    if *rhs != *lhs {
                        users.entry(*rhs).or_default().push((*b, i));
                    }
                }
                _ => {}
            }
        }
    }
    let mut marked: BTreeSet<(BlockId, usize)> = BTreeSet::new();
    let mut in_queue: BTreeSet<(BlockId, usize)> = queue.iter().copied().collect();
    while let Some((bi, ii)) = queue.pop_front() {
        in_queue.remove(&(bi, ii));
        if marked.contains(&(bi, ii)) {
            continue;
        }
        let ins = &func.blocks[bi].instrs[ii];
        if is_invariant(func, defs, &def_sites, &marked, &divisors, bi, ii, ins) {
            marked.insert((bi, ii));
            if let Some(dst) = instr_dst(ins) {
                if let Some(us) = users.get(&dst).cloned() {
                    for u in us {
                        if !marked.contains(&u) && in_queue.insert(u) {
                            queue.push_back(u);
                        }
                    }
                }
            }
        }
    }
    marked.into_iter().collect()
}

fn operands_defined_outside(
    defs: &BTreeMap<Local, usize>,
    def_sites: &BTreeMap<Local, Vec<(BlockId, usize)>>,
    marked: &BTreeSet<(BlockId, usize)>,
    bi: BlockId,
    ii: usize,
    operands: &[Local],
) -> bool {
    for o in operands {
        if defs.get(o).copied().unwrap_or(0) > 0 {
            let ok = def_sites.get(o).is_some_and(|sites| {
                sites
                    .iter()
                    .any(|site| marked.contains(site) && *site < (bi, ii))
            });
            if !ok {
                return false;
            }
        }
    }
    true
}

fn is_invariant(
    func: &Function,
    defs: &BTreeMap<Local, usize>,
    def_sites: &BTreeMap<Local, Vec<(BlockId, usize)>>,
    marked: &BTreeSet<(BlockId, usize)>,
    divisors: &BTreeMap<Local, bool>,
    bi: BlockId,
    ii: usize,
    ins: &Instr,
) -> bool {
    match ins {
        Instr::Const { dst, .. } => defs.get(dst).copied().unwrap_or(0) == 1,
        Instr::Copy { dst, src, .. } => {
            // A copy that moves a heap reference performs a retain (and may
            // release the old value), so hoisting it out of a loop changes
            // retain counts while the balancing release stays behind. Only
            // pure value copies are loop-invariant.
            if copy_carries_ownership(func, *dst, *src) {
                return false;
            }
            defs.get(dst).copied().unwrap_or(0) <= 1
                && operands_defined_outside(defs, def_sites, marked, bi, ii, &[*src])
        }
        Instr::Arith {
            op, dst, lhs, rhs, ..
        } => {
            if defs.get(dst).copied().unwrap_or(0) != 1 {
                return false;
            }
            if matches!(op, ArithOp::Div | ArithOp::Mod)
                && !divisors.get(rhs).copied().unwrap_or(false)
            {
                return false;
            }
            operands_defined_outside(defs, def_sites, marked, bi, ii, &[*lhs, *rhs])
        }
        _ => false,
    }
}

fn copy_carries_ownership(func: &Function, dst: Local, src: Local) -> bool {
    // Mirrors the backend Copy lowering: a retain (or release of the old
    // value) happens exactly when either side can hold a heap reference.
    fn heap(ty: Option<&LirType>) -> bool {
        matches!(
            ty,
            Some(
                LirType::Obj(_)
                    | LirType::Str
                    | LirType::Array(_)
                    | LirType::Enum(_)
                    | LirType::Any
                    | LirType::Error
                    | LirType::Closure
            )
        )
    }
    heap(func.locals.get(dst as usize)) || heap(func.locals.get(src as usize))
}

fn rewrite_target(term: &mut Terminator, from: BlockId, to: BlockId) -> bool {
    crate::opt::rewrite_target(term, from, to)
}

fn hoist_block(
    func: &mut Function,
    preds: &[Vec<BlockId>],
    header: BlockId,
    blocks: &BTreeSet<BlockId>,
) -> Option<BlockId> {
    let mut external: Vec<BlockId> = preds[header]
        .iter()
        .copied()
        .filter(|p| !blocks.contains(p))
        .collect();
    external.sort();
    external.dedup();
    if external.is_empty() {
        return None;
    }
    if external.len() == 1 {
        let p = external[0];
        let dedicated = match &func.blocks[p].term {
            Terminator::Br(t) => *t == header,
            _ => false,
        };
        if dedicated {
            return Some(p);
        }
    }
    if header == 0 {
        return None;
    }
    let pre = func.blocks.len();
    func.blocks.push(Block {
        instrs: Vec::new(),
        term: Terminator::Br(header),
    });
    for p in external {
        rewrite_target(&mut func.blocks[p].term, header, pre);
    }
    Some(pre)
}

fn uses_of(
    func: &Function,
    blocks: &BTreeSet<BlockId>,
    local: Local,
    scratch: &mut Vec<Local>,
) -> Vec<BlockId> {
    let mut out: Vec<BlockId> = Vec::new();
    for b in blocks {
        let mut found = false;
        for ins in &func.blocks[*b].instrs {
            scratch.clear();
            instr_reads(ins, scratch);
            if scratch.contains(&local) {
                found = true;
                break;
            }
        }
        if !found {
            scratch.clear();
            term_reads(&func.blocks[*b].term, scratch);
            if scratch.contains(&local) {
                found = true;
            }
        }
        if found {
            out.push(*b);
        }
    }
    out
}

pub struct CfgFacts {
    dom: DominatorTree,
    loops: Vec<NaturalLoop>,
    edges: Vec<Vec<BlockId>>,
}

impl CfgFacts {
    pub fn compute(func: &Function) -> CfgFacts {
        let dom = compute_dominators(func);
        let loops = find_natural_loops(func, &dom);
        CfgFacts {
            dom,
            loops,
            edges: cfg_edges(func),
        }
    }

    pub fn dom(&self) -> &DominatorTree {
        &self.dom
    }

    pub fn loops(&self) -> &[NaturalLoop] {
        &self.loops
    }

    pub fn valid_for(&self, func: &Function) -> bool {
        self.edges == cfg_edges(func)
    }

    pub fn ensure<'a>(slot: &'a mut Option<CfgFacts>, func: &Function) -> &'a CfgFacts {
        let stale = match slot {
            Some(facts) => !facts.valid_for(func),
            None => true,
        };
        if stale {
            *slot = Some(CfgFacts::compute(func));
        }
        slot.as_ref().unwrap()
    }
}

fn cfg_edges(func: &Function) -> Vec<Vec<BlockId>> {
    func.blocks.iter().map(|b| term_targets(&b.term)).collect()
}

pub fn loop_invariant_code_motion(func: &mut Function) -> bool {
    loop_invariant_code_motion_with_facts(func, &mut None)
}

pub fn loop_invariant_code_motion_with_facts(
    func: &mut Function,
    slot: &mut Option<CfgFacts>,
) -> bool {
    let facts = CfgFacts::ensure(slot, func);
    if facts.loops.is_empty() {
        return false;
    }
    let mut changed = false;
    for i in 0..facts.loops().len() {
        if hoist_loop(func, facts.dom(), &facts.loops()[i]) {
            changed = true;
        }
    }
    changed
}

fn defined_outside(func: &Function, blocks: &BTreeSet<BlockId>) -> BTreeSet<Local> {
    let mut out: BTreeSet<Local> = BTreeSet::new();
    for p in 0..func.params.len() {
        out.insert(p as Local);
    }
    for (bi, block) in func.blocks.iter().enumerate() {
        if blocks.contains(&bi) {
            continue;
        }
        for ins in &block.instrs {
            if let Some(dst) = instr_dst(ins) {
                out.insert(dst);
            }
            if let Instr::Call { dsts, err, .. } = ins {
                for d in dsts {
                    out.insert(*d);
                }
                if let Some(e) = err {
                    out.insert(*e);
                }
            }
            if let Instr::Defer { body, .. } = ins {
                for nested in body {
                    if let Some(dst) = instr_dst(nested) {
                        out.insert(dst);
                    }
                }
            }
        }
        if let Terminator::BrErr { catch_bind, .. } = &block.term {
            out.insert(*catch_bind);
        }
    }
    out
}

fn hoist_loop(func: &mut Function, dom: &DominatorTree, lp: &NaturalLoop) -> bool {
    let n = func.blocks.len();
    let mut preds: Vec<Vec<BlockId>> = vec![Vec::new(); n];
    for (i, block) in func.blocks.iter().enumerate() {
        for t in term_targets(&block.term) {
            if t < n {
                preds[t].push(i);
            }
        }
    }
    let pre = match hoist_block(func, &preds, lp.header, &lp.blocks) {
        Some(p) => p,
        None => return false,
    };
    let defs = loop_defs(func, &lp.blocks);
    let outside = defined_outside(func, &lp.blocks);
    let candidates = invariant_candidates(func, &lp.blocks, &defs);
    if candidates.is_empty() {
        return false;
    }
    let mut hoisted: Vec<(BlockId, usize)> = Vec::new();
    let mut scratch: Vec<Local> = Vec::new();
    for (bi, ii) in candidates {
        let dst = match instr_dst(&func.blocks[bi].instrs[ii]) {
            Some(d) => d,
            None => continue,
        };
        if outside.contains(&dst) {
            continue;
        }
        let dominated = uses_of(func, &lp.blocks, dst, &mut scratch)
            .iter()
            .all(|u| dom.dominates(bi, *u));
        if dominated {
            hoisted.push((bi, ii));
        }
    }
    if hoisted.is_empty() {
        return false;
    }
    hoisted.sort();
    let mut moving: BTreeMap<BlockId, Vec<usize>> = BTreeMap::new();
    for (bi, ii) in hoisted {
        moving.entry(bi).or_default().push(ii);
    }
    let mut stash: Vec<Instr> = Vec::new();
    for (bi, indices) in moving.iter().rev() {
        for ii in indices.iter().rev() {
            stash.push(func.blocks[*bi].instrs.remove(*ii));
        }
    }
    stash.reverse();
    let pos = func.blocks[pre].instrs.len();
    for (k, ins) in stash.into_iter().enumerate() {
        func.blocks[pre].instrs.insert(pos + k, ins);
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    fn loop_func() -> Function {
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

    #[test]
    fn finds_back_edge_loop() {
        let f = loop_func();
        let dom = compute_dominators(&f);
        assert!(dom.dominates(1, 2));
        assert!(!dom.dominates(2, 1));
        let loops = find_natural_loops(&f, &dom);
        assert_eq!(loops.len(), 1);
        assert_eq!(loops[0].header, 1);
        assert!(loops[0].blocks.contains(&2));
    }

    #[test]
    fn hoists_invariant_add() {
        let mut f = loop_func();
        assert!(loop_invariant_code_motion(&mut f));
        let hoisted = f.blocks[0].instrs.iter().any(|i| {
            matches!(
                i,
                Instr::Arith {
                    op: ArithOp::Add,
                    lhs: 2,
                    rhs: 3,
                    ..
                }
            )
        });
        assert!(hoisted);
        assert!(
            !f.blocks[2]
                .instrs
                .iter()
                .any(|i| { matches!(i, Instr::Arith { .. }) })
        );
    }

    #[test]
    fn keeps_guarded_div_in_loop() {
        let mut f = loop_func();
        f.blocks[2].instrs.push(Instr::Arith {
            span: UNKNOWN_SPAN,
            op: ArithOp::Div,
            kind: NumKind::Int,
            dst: 7,
            lhs: 6,
            rhs: 0,
        });
        assert!(loop_invariant_code_motion(&mut f));
        assert!(f.blocks[2].instrs.iter().any(|i| {
            matches!(
                i,
                Instr::Arith {
                    op: ArithOp::Div,
                    ..
                }
            )
        }));
    }

    #[test]
    fn keeps_heap_copy_in_loop() {
        // A copy of a heap reference performs a retain, so hoisting it out
        // of a loop changes retain counts while the balancing release stays
        // behind (use-after-free / size-mismatch at runtime). Pure value
        // copies remain hoistable.
        let mut f = Function {
            name: "Main".to_string(),
            params: Vec::new(),
            sig_params: Vec::new(),
            ret: LirType::I64,
            throws: false,
            is_unsafe: false,
            method_self: false,
            is_pub: false,
            is_closure: false,
            locals: vec![
                LirType::I64,
                LirType::I64,
                LirType::I64,
                LirType::Obj("C".to_string()),
                LirType::Obj("C".to_string()),
                LirType::I64,
                LirType::I64,
            ],
            blocks: vec![
                Block {
                    instrs: vec![Instr::Const {
                        span: UNKNOWN_SPAN,
                        dst: 1,
                        lit: Lit::Int(10),
                    }],
                    term: Terminator::Br(1),
                },
                Block {
                    instrs: vec![Instr::Const {
                        span: UNKNOWN_SPAN,
                        dst: 2,
                        lit: Lit::Int(0),
                    }],
                    term: Terminator::BrIf {
                        span: UNKNOWN_SPAN,
                        cond: 2,
                        then_bb: 2,
                        else_bb: 3,
                    },
                },
                Block {
                    instrs: vec![
                        Instr::Copy {
                            span: UNKNOWN_SPAN,
                            dst: 3,
                            src: 4,
                        },
                        Instr::Copy {
                            span: UNKNOWN_SPAN,
                            dst: 5,
                            src: 1,
                        },
                        Instr::Arith {
                            span: UNKNOWN_SPAN,
                            op: ArithOp::Add,
                            kind: NumKind::Int,
                            dst: 6,
                            lhs: 5,
                            rhs: 1,
                        },
                    ],
                    term: Terminator::Br(1),
                },
                Block {
                    instrs: Vec::new(),
                    term: Terminator::Ret(vec![]),
                },
            ],
        };
        assert!(loop_invariant_code_motion(&mut f));
        assert!(
            f.blocks[2]
                .instrs
                .iter()
                .any(|i| { matches!(i, Instr::Copy { dst: 3, src: 4, .. }) }),
            "heap copy was hoisted out of the loop"
        );
        assert!(
            !f.blocks[2]
                .instrs
                .iter()
                .any(|i| { matches!(i, Instr::Copy { dst: 5, .. }) }),
            "pure int copy was not hoisted"
        );
    }
}
