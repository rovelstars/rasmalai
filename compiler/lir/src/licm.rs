use crate::instr::*;
use crate::opt::{instr_dst, instr_reads, term_reads};
use std::sync::Arc;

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
        for_each_term_target(&block.term, &mut |t| {
            if t < n {
                preds[t].push(i);
            }
        });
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

fn for_each_term_target<F: FnMut(BlockId)>(term: &Terminator, f: &mut F) {
    match term {
        Terminator::Ret(_) | Terminator::Unreachable { .. } => {}
        Terminator::Br(t) => f(*t),
        Terminator::BrIf {
            then_bb, else_bb, ..
        } => {
            f(*then_bb);
            f(*else_bb);
        }
        Terminator::BrErr {
            catch_bb, next_bb, ..
        } => {
            f(*catch_bb);
            f(*next_bb);
        }
        Terminator::Switch { cases, default, .. } => {
            for (_, b) in cases.iter() {
                f(*b);
            }
            f(*default);
        }
        Terminator::Throw { catch, .. } => {
            if let Some((b, _, _)) = catch {
                f(*b);
            }
        }
        Terminator::Rethrow { catch_bb, .. } => f(*catch_bb),
    }
}

pub fn term_targets(term: &Terminator) -> Vec<BlockId> {
    let mut out: Vec<BlockId> = Vec::new();
    for_each_term_target(term, &mut |t| out.push(t));
    out
}

#[derive(Clone, Debug)]
pub struct NaturalLoop {
    pub header: BlockId,
    pub blocks: Arc<BlockSet>,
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

pub struct BlockSetIntoIter {
    words: Vec<u64>,
    word: usize,
    bits: u64,
}

impl Iterator for BlockSetIntoIter {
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

impl IntoIterator for BlockSet {
    type Item = BlockId;
    type IntoIter = BlockSetIntoIter;

    fn into_iter(self) -> BlockSetIntoIter {
        BlockSetIntoIter {
            bits: self.words.first().copied().unwrap_or(0),
            words: self.words,
            word: 0,
        }
    }
}

impl FromIterator<BlockId> for BlockSet {
    fn from_iter<T: IntoIterator<Item = BlockId>>(iter: T) -> BlockSet {
        let mut out = BlockSet::default();
        out.extend(iter);
        out
    }
}

impl Extend<BlockId> for BlockSet {
    fn extend<T: IntoIterator<Item = BlockId>>(&mut self, iter: T) {
        for b in iter {
            self.insert(b);
        }
    }
}

impl BlockSet {
    pub fn insert(&mut self, b: BlockId) -> bool {
        let w = b / 64;
        if w >= self.words.len() {
            self.words.resize(w + 1, 0);
        }
        let bit = 1u64 << (b % 64);
        let was = self.words[w] & bit != 0;
        if !was {
            self.words[w] |= bit;
            self.len += 1;
        }
        !was
    }

    pub fn union_with(&mut self, other: &BlockSet) {
        for (i, word) in other.words.iter().enumerate() {
            if i >= self.words.len() {
                self.words.resize(i + 1, 0);
            }
            let merged = self.words[i] | word;
            self.len += (merged & !self.words[i]).count_ones() as usize;
            self.words[i] = merged;
        }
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

}

pub fn find_natural_loops(func: &Function, dom: &DominatorTree) -> Vec<NaturalLoop> {
    let n = func.blocks.len();
    let mut preds: Vec<Vec<BlockId>> = vec![Vec::new(); n];
    for (i, block) in func.blocks.iter().enumerate() {
        for_each_term_target(&block.term, &mut |t| {
            if t < n {
                preds[t].push(i);
            }
        });
    }
    let mut by_header: Vec<Vec<BlockId>> = vec![Vec::new(); n];
    for (latch, block) in func.blocks.iter().enumerate() {
        for_each_term_target(&block.term, &mut |t| {
            if t < n && dom.dominates(t, latch) {
                by_header[t].push(latch);
            }
        });
    }
    let mut loops: Vec<NaturalLoop> = Vec::new();
    for (header, latches) in by_header.into_iter().enumerate() {
        if latches.is_empty() {
            continue;
        }
        let mut blocks: BlockSet = BlockSet::default();
        blocks.insert(header);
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
        loops.push(NaturalLoop {
            header,
            blocks: Arc::new(blocks),
        });
    }
    loops.sort_by_key(|l| l.blocks.len());
    loops
}

fn bump_count(counts: &mut Vec<usize>, local: Local) {
    if (local as usize) >= counts.len() {
        counts.resize(local as usize + 1, 0);
    }
    counts[local as usize] += 1;
}

fn push_site(sites: &mut Vec<Vec<(BlockId, usize)>>, local: Local, site: (BlockId, usize)) {
    if (local as usize) >= sites.len() {
        sites.resize(local as usize + 1, Vec::new());
    }
    sites[local as usize].push(site);
}

fn loop_defs(func: &Function, blocks: &BlockSet) -> Vec<usize> {
    let mut defs: Vec<usize> = Vec::new();
    for b in blocks.iter() {
        for ins in &func.blocks[b].instrs {
            if let Some(dst) = instr_dst(ins) {
                bump_count(&mut defs, dst);
            }
            if let Instr::Call(call) = ins { let dsts = &call.dsts; let err = &call.err; 
                for d in dsts {
                    bump_count(&mut defs, *d);
                }
                if let Some(e) = err {
                    bump_count(&mut defs, *e);
                }
            }
            if let Instr::Defer { body, .. } = ins {
                for nested in body.iter() {
                    if let Some(dst) = instr_dst(nested) {
                        bump_count(&mut defs, dst);
                    }
                }
            }
        }
        if let Terminator::BrErr { catch_bind, .. } = &func.blocks[b].term {
            bump_count(&mut defs, *catch_bind);
        }
    }
    defs
}

fn divisor_nonzero_map(func: &Function, blocks: &BlockSet) -> Vec<bool> {
    let mut count: Vec<usize> = Vec::new();
    let mut nonzero: LocalSet = LocalSet::with_capacity(func.locals.len());
    for (bi, block) in func.blocks.iter().enumerate() {
        for ins in &block.instrs {
            if let Some(dst) = instr_dst(ins) {
                bump_count(&mut count, dst);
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
        .enumerate()
        .map(|(local, c)| c == 1 && nonzero.contains(local as Local))
        .collect()
}

pub fn proven_nonzero_locals(func: &Function) -> Vec<bool> {
    divisor_nonzero_map(func, &BlockSet::default())
}

fn invariant_candidates(
    func: &Function,
    blocks: &BlockSet,
    defs: &[usize],
) -> Vec<(BlockId, usize)> {
    let divisors = divisor_nonzero_map(func, blocks);
    let mut def_sites: Vec<Vec<(BlockId, usize)>> = Vec::new();
    let mut users: Vec<Vec<(BlockId, usize)>> = Vec::new();
    let mut queue: std::collections::VecDeque<(BlockId, usize)> = std::collections::VecDeque::new();
    for b in blocks.iter() {
        for (i, ins) in func.blocks[b].instrs.iter().enumerate() {
            queue.push_back((b, i));
            if let Some(dst) = instr_dst(ins) {
                push_site(&mut def_sites, dst, (b, i));
            }
            match ins {
                Instr::Copy { src, .. } => {
                    push_site(&mut users, *src, (b, i));
                }
                Instr::Arith { lhs, rhs, .. } => {
                    push_site(&mut users, *lhs, (b, i));
                    if *rhs != *lhs {
                        push_site(&mut users, *rhs, (b, i));
                    }
                }
                _ => {}
            }
        }
    }
    let mut marked: Vec<Vec<bool>> = func
        .blocks
        .iter()
        .map(|b| vec![false; b.instrs.len()])
        .collect();
    let mut in_queue: Vec<Vec<bool>> = func
        .blocks
        .iter()
        .map(|b| vec![false; b.instrs.len()])
        .collect();
    for &(qb, qi) in queue.iter() {
        in_queue[qb][qi] = true;
    }
    while let Some((bi, ii)) = queue.pop_front() {
        in_queue[bi][ii] = false;
        if marked[bi][ii] {
            continue;
        }
        let ins = &func.blocks[bi].instrs[ii];
        if is_invariant(func, defs, &def_sites, &marked, &divisors, bi, ii, ins) {
            marked[bi][ii] = true;
            if let Some(dst) = instr_dst(ins) {
                if let Some(us) = users.get(dst as usize) {
                    for &u in us {
                        if !marked[u.0][u.1] && !in_queue[u.0][u.1] {
                            in_queue[u.0][u.1] = true;
                            queue.push_back(u);
                        }
                    }
                }
            }
        }
    }
    let mut result: Vec<(BlockId, usize)> = Vec::new();
    for (bi, row) in marked.iter().enumerate() {
        for (ii, m) in row.iter().enumerate() {
            if *m {
                result.push((bi, ii));
            }
        }
    }
    result
}

fn operands_defined_outside(
    defs: &[usize],
    def_sites: &[Vec<(BlockId, usize)>],
    marked: &[Vec<bool>],
    bi: BlockId,
    ii: usize,
    operands: &[Local],
) -> bool {
    for o in operands {
        if defs.get(*o as usize).copied().unwrap_or(0) > 0 {
            let ok = def_sites.get(*o as usize).is_some_and(|sites| {
                sites.iter().any(|site| {
                    marked
                        .get(site.0)
                        .and_then(|row| row.get(site.1))
                        .copied()
                        .unwrap_or(false)
                        && *site < (bi, ii)
                })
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
    defs: &[usize],
    def_sites: &[Vec<(BlockId, usize)>],
    marked: &[Vec<bool>],
    divisors: &[bool],
    bi: BlockId,
    ii: usize,
    ins: &Instr,
) -> bool {
    match ins {
        Instr::Const { dst, .. } => defs.get(*dst as usize).copied().unwrap_or(0) == 1,
        Instr::Copy { dst, src, .. } => {
            // A copy that moves a heap reference performs a retain (and may
            // release the old value), so hoisting it out of a loop changes
            // retain counts while the balancing release stays behind. Only
            // pure value copies are loop-invariant.
            if copy_carries_ownership(func, *dst, *src) {
                return false;
            }
            defs.get(*dst as usize).copied().unwrap_or(0) <= 1
                && operands_defined_outside(defs, def_sites, marked, bi, ii, &[*src])
        }
        Instr::Arith {
            op, dst, lhs, rhs, ..
        } => {
            if defs.get(*dst as usize).copied().unwrap_or(0) != 1 {
                return false;
            }
            if matches!(op, ArithOp::Div | ArithOp::Mod)
                && !divisors.get(*rhs as usize).copied().unwrap_or(false)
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

fn hoist_block(func: &mut Function, header: BlockId, blocks: &BlockSet) -> Option<BlockId> {
    let mut external: Vec<BlockId> = Vec::new();
    for (p, block) in func.blocks.iter().enumerate() {
        for_each_term_target(&block.term, &mut |t| {
            if t == header && !blocks.contains(&p) {
                external.push(p);
            }
        });
    }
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

fn all_uses_dominated(
    func: &Function,
    blocks: &BlockSet,
    local: Local,
    scratch: &mut Vec<Local>,
    dom: &DominatorTree,
    def_block: BlockId,
) -> bool {
    for b in blocks.iter() {
        let mut found = false;
        for ins in &func.blocks[b].instrs {
            scratch.clear();
            instr_reads(ins, scratch);
            if scratch.contains(&local) {
                found = true;
                break;
            }
        }
        if !found {
            scratch.clear();
            term_reads(&func.blocks[b].term, scratch);
            if scratch.contains(&local) {
                found = true;
            }
        }
        if found && !dom.dominates(def_block, b) {
            return false;
        }
    }
    true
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
        if self.edges.len() != func.blocks.len() {
            return false;
        }
        for (block, expected) in func.blocks.iter().zip(self.edges.iter()) {
            let mut idx = 0usize;
            let mut ok = true;
            for_each_term_target(&block.term, &mut |t| {
                if ok && (idx >= expected.len() || expected[idx] != t) {
                    ok = false;
                }
                idx += 1;
            });
            if !ok || idx != expected.len() {
                return false;
            }
        }
        true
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

fn defined_outside(func: &Function, blocks: &BlockSet) -> LocalSet {
    let mut out: LocalSet = LocalSet::with_capacity(func.locals.len());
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
    let pre = match hoist_block(func, lp.header, &lp.blocks) {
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
        if outside.contains(dst) {
            continue;
        }
        let dominated =
            all_uses_dominated(func, &lp.blocks, dst, &mut scratch, dom, bi);
        if dominated {
            hoisted.push((bi, ii));
        }
    }
    if hoisted.is_empty() {
        return false;
    }
    hoisted.sort();
    let mut moving: Vec<Vec<usize>> = vec![Vec::new(); func.blocks.len()];
    for (bi, ii) in hoisted {
        moving[bi].push(ii);
    }
    let mut stash: Vec<Instr> = Vec::new();
    for (bi, indices) in moving.iter().enumerate().rev() {
        for ii in indices.iter().rev() {
            stash.push(func.blocks[bi].instrs.remove(*ii));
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
            locals: vec![
                LirType::I64,
                LirType::I64,
                LirType::I64,
                LirType::Obj("C".into()),
                LirType::Obj("C".into()),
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
