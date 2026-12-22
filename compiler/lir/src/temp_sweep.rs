use crate::instr::*;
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


pub fn fresh_builtin(name: &str) -> bool {
    matches!(
        name,
        "__rnx_json_parse"
            | "__rnx_json_parse_err"
            | "__rnx_json_parse_typed"
            | "__rnx_json_stringify"
            | "__rnx_string_concat"
            | "__rnx_string_slice"
            | "__rnx_string_trim"
            | "__rnx_string_split"
            | "__rnx_string_from_char_code"
            | "__rnx_array_slice"
            | "__rnx_bytes_to_array"
            | "__rnx_any_to_str"
            | "__rnx_int_to_str"
            | "__rnx_uint_to_str"
            | "__rnx_float_to_str"
            | "__rnx_bool_to_str"
            | "__rnx_array_pop"
            | "__rnx_bytes_read_string"
            | "__rnx_file_read_text"
            | "__rnx_fs_read_text_err"
            | "__rnx_io_read_line"
            | "__rnx_env_cwd"
            | "__rnx_env_args_get"
            | "__rnx_os_tmpdir"
            | "__rnx_os_homedir"
            | "__rnx_process_all_env_get"
            | "__rnx_net_recv_array"
            | "__rnx_net_error_text"
            | "__rnx_dns_lookup_get"
            | "__rnx_dns_lookup_error"
            | "__rnx_map_keys"
            | "__rnx_map_values"
            | "__rnx_gmap_keys"
            | "__rnx_gmap_values"
            | "__rnx_sync_channel_recv"
            | "__rnx_thread_join_val"
            | "__rnx_thread_join_err"
            | "__rnx_task_await_val"
            | "__rnx_task_await_err"
            | "__rnx_any_unbox_heap"
            | "__rnx_regex_error"
            | "__rnx_regex_escape"
            | "__rnx_regex_group_names"
            | "__rnx_regex_captures_spans"
            | "__rnx_regex_capture_texts"
            | "__rnx_regex_replace"
            | "__rnx_regex_split"
            // Boxing a value for an `Any` slot always hands the caller a fresh
            // reference: either a newly allocated box or a retained existing
            // box. Releasing an inline (unboxed) passthrough is a no-op on
            // every backend, so treating the result as fresh is exact.
            | "__rnx_any_box"
    )
}

fn pop_scalar_source(func: &Function, local: Local) -> bool {
    fn scalar_elem(func: &Function, arr: Local) -> bool {
        matches!(
            func.locals.get(arr as usize),
            Some(LirType::Array(inner))
                if matches!(
                    inner.as_ref(),
                    LirType::I64
                        | LirType::I8
                        | LirType::U64
                        | LirType::Bool
                        | LirType::F64(_)
                        | LirType::F32(_)
                )
        )
    }
    let mut found = false;
    let mut dsts = Vec::new();
    for block in &func.blocks {
        for ins in &block.instrs {
            dsts.clear();
            crate::opt::instr_dsts(ins, &mut dsts);
            if !dsts.contains(&local) {
                continue;
            }
            let is_pop = match ins {
                Instr::Call(call)
                    if matches!(&call.target, CallTarget::Builtin(n) if &**n == "__rnx_array_pop") =>
                {
                    call.args.first().is_some_and(|a| scalar_elem(func, *a))
                }
                Instr::ArrayPop { arr, .. } => scalar_elem(func, *arr),
                _ => false,
            };
            if !is_pop {
                return false;
            }
            found = true;
        }
    }
    found
}

pub(crate) fn alias_root(func: &Function, mut local: Local) -> Option<Local> {
    let mut seen: LocalSet = LocalSet::with_capacity(func.locals.len());
    loop {
        if !seen.insert(local) {
            return None;
        }
        let mut found = None;
        for block in &func.blocks {
            for ins in &block.instrs {
                match ins {
                    Instr::Copy { dst, src, .. } | Instr::Cast { dst, src, .. } => {
                        if *dst == local {
                            if found.is_some() {
                                return None;
                            }
                            found = Some(*src);
                        }
                    }
                    _ => {}
                }
            }
        }
        match found {
            Some(src) => local = src,
            None => return Some(local),
        }
    }
}

pub struct SweepShared<'a> {
    classes: &'a [ClassDesc],
    class_index: &'a BTreeMap<std::sync::Arc<str>, usize>,
    fn_rets: Vec<LirType>,
    fn_flat_ret_lens: Vec<usize>,
    fn_method_self: Vec<bool>,
    fn_may_consume: Vec<bool>,
    fn_returns_fresh: Vec<bool>,
}

fn flat_ret_len(ty: &LirType) -> usize {
    match ty {
        LirType::Tuple(items) => items.iter().map(flat_ret_len).sum(),
        LirType::Range => 4,
        _ => 1,
    }
}

impl<'a> SweepShared<'a> {
    pub fn from_parts(
        classes: &'a [ClassDesc],
        class_index: &'a BTreeMap<std::sync::Arc<str>, usize>,
        functions: &[Function],
    ) -> Self {
        let fn_rets: Vec<LirType> = functions.iter().map(|f| f.ret.clone()).collect();
        let fn_flat_ret_lens: Vec<usize> = functions.iter().map(|f| flat_ret_len(&f.ret)).collect();
        let fn_method_self: Vec<bool> = functions.iter().map(|f| f.method_self).collect();
        let fn_may_consume: Vec<bool> = functions.iter().map(callee_may_consume_func).collect();
        let mut memo: BTreeMap<usize, bool> = BTreeMap::new();
        let mut fn_returns_fresh: Vec<bool> = Vec::with_capacity(functions.len());
        for fi in 0..functions.len() {
            fn_returns_fresh.push(returns_fresh_orig(
                functions,
                fi,
                &mut memo,
                &mut Vec::new(),
            ));
        }
        SweepShared {
            classes,
            class_index,
            fn_rets,
            fn_flat_ret_lens,
            fn_method_self,
            fn_may_consume,
            fn_returns_fresh,
        }
    }
}

fn fresh_def(shared: &SweepShared, ins: &Instr, local: Local) -> bool {
    match ins {
        Instr::Concat { dst, .. } | Instr::ToStr { dst, .. } => *dst == local,
        Instr::ObjNew { dst, .. }
        | Instr::ArrayNew { dst, .. }
        | Instr::EnumNew { dst, .. }
        | Instr::ClosureNew { dst, .. } => *dst == local,
        Instr::GetField { dst, .. }
        | Instr::GetFieldByName { dst, .. }
        | Instr::ArrayGet { dst, .. } => *dst == local,
        Instr::Call(call) => { let dsts = &call.dsts; let target = &call.target; 
            if !dsts.contains(&local) {
                return false;
            }
            match target {
                CallTarget::Fn(id) => {
                    let didx = dsts.iter().position(|d| *d == local).unwrap_or(usize::MAX);
                    let flat_len = shared.fn_flat_ret_lens.get(*id).copied().unwrap_or(0);
                    if didx >= flat_len {
                        return false;
                    }
                    // Every function return is an owned value in this
                    // language. The retain pass makes a borrowed return
                    // owned before the call, so the return slot is enough.
                    let _ = id;
                    true
                }
                CallTarget::Builtin(n) => fresh_builtin(n),
                _ => false,
            }
        }
        _ => false,
    }
}

fn heap_type(func: &Function, local: Local) -> bool {
    matches!(
        func.locals.get(local as usize),
        Some(LirType::Str)
            | Some(LirType::Array(_))
            | Some(LirType::Enum(_))
            | Some(LirType::Any)
            | Some(LirType::Error)
            | Some(LirType::Obj(_))
    )
}

fn term_reads(term: &Terminator, out: &mut Vec<Local>) {
    match term {
        Terminator::Ret(v) => out.extend(v.iter().copied()),
        Terminator::Br(_) => {}
        Terminator::BrIf { cond, .. } => out.push(*cond),
        Terminator::BrErr { err, .. } => out.push(*err),
        Terminator::Switch { scrut, .. } => out.push(*scrut),
        Terminator::Throw { src, .. } => out.push(*src),
        Terminator::Rethrow { err, .. } => out.push(*err),
        _ => {}
    }
}

pub(crate) fn consuming_builtin(name: &str) -> bool {
    matches!(
        name,
        "__rnx_any_release_box"
            | "__rnx_json_unwrap"
            | "__rnx_gmap_free"
            | "__rnx_bytes_free"
            | "__rnx_regex_free"
            | "__rnx_sync_channel_drop"
    )
}

fn param_aliases(func: &Function, local: Local, nparams: usize) -> bool {
    if (local as usize) < nparams {
        return true;
    }
    let mut seen: LocalSet = LocalSet::with_capacity(func.locals.len());
    let mut cur = local;
    loop {
        if !seen.insert(cur) {
            return false;
        }
        let mut found = None;
        let mut multi = false;
        for block in &func.blocks {
            for ins in &block.instrs {
                match ins {
                    Instr::Copy { dst, src, .. } | Instr::Cast { dst, src, .. } => {
                        if *dst == cur {
                            if found.is_some() {
                                multi = true;
                                break;
                            }
                            found = Some(*src);
                        }
                    }
                    _ => {}
                }
            }
            if multi {
                break;
            }
        }
        if multi {
            return false;
        }
        match found {
            Some(src) => {
                if (src as usize) < nparams {
                    return true;
                }
                cur = src;
            }
            None => return false,
        }
    }
}

fn walk_all_instrs(func: &Function, f: &mut impl FnMut(&Instr)) {
    for block in &func.blocks {
        for ins in &block.instrs {
            f(ins);
            if let Instr::Defer { body, .. } = ins {
                for nested in body.iter() {
                    f(nested);
                }
            }
        }
    }
}

pub fn callee_may_consume(module: &Module, fi: usize) -> bool {
    match module.functions.get(fi) {
        Some(f) => callee_may_consume_func(f),
        None => true,
    }
}

fn callee_may_consume_func(func: &Function) -> bool {
    let nparams = func.params.len();
    let mut escapes = false;
    walk_all_instrs(func, &mut |ins| {
        if escapes {
            return;
        }
        if let Instr::Call(call) = ins { let target = &call.target; let args = &call.args; 
            if let CallTarget::Builtin(n) = target {
                if consuming_builtin(n) && args.iter().any(|a| param_aliases(func, *a, nparams)) {
                    escapes = true;
                }
            }
        }
    });
    escapes
}

fn last_owning_use(
    shared: &SweepShared,
    func: &Function,
    bi: usize,
    local: Local,
    defs: &[Option<(usize, usize)>],
    def_count: &[Option<usize>],
) -> Option<usize> {
    if !heap_type(func, local) || vec_get(def_count, local).copied().unwrap_or(0) != 1 {
        return None;
    }
    let (dbi, dii) = *vec_get(defs, local)?;
    if dbi != bi {
        return None;
    }
    if !fresh_def(shared, &func.blocks[bi].instrs[dii], local) {
        return None;
    }
    for (b, block) in func.blocks.iter().enumerate() {
        for ins in &block.instrs {
            if let Instr::Release { obj, .. } = ins {
                if *obj == local {
                    return None;
                }
            }
            if b == bi {
                continue;
            }
            let mut reads = Vec::new();
            crate::opt::instr_reads(ins, &mut reads);
            if reads.contains(&local) {
                return None;
            }
        }
        if b != bi {
            let mut treads = Vec::new();
            term_reads(&block.term, &mut treads);
            if treads.contains(&local) {
                return None;
            }
        }
    }
    let block = &func.blocks[bi];
    let mut last = None;
    for (ii, ins) in block.instrs.iter().enumerate() {
        let mut reads = Vec::new();
        crate::opt::instr_reads(ins, &mut reads);
        if !reads.contains(&local) {
            continue;
        }
        if !matches!(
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
        ) {
            return None;
        }
        last = Some(ii);
    }
    let mut treads = Vec::new();
    term_reads(&block.term, &mut treads);
    if treads.contains(&local) {
        return None;
    }
    match last {
        Some(ii) if ii >= dii => Some(ii),
        _ => None,
    }
}

fn own_copy_group(func: &Function, root: Local) -> Vec<Local> {
    let n = func.locals.len();
    if (root as usize) >= n {
        return Vec::new();
    }
    let mut parent: Vec<usize> = (0..n).collect();
    fn find(parent: &mut [usize], mut x: usize) -> usize {
        while parent[x] != x {
            let p = parent[x];
            parent[x] = parent[p];
            x = p;
        }
        x
    }
    for block in &func.blocks {
        crate::instr::walk_instrs(&block.instrs, &mut |ins| {
            if let Instr::Copy { dst, src, .. } | Instr::Cast { dst, src, .. } = ins {
                let (a, b) = (*dst as usize, *src as usize);
                if a < n && b < n {
                    let (ra, rb) = (find(&mut parent, a), find(&mut parent, b));
                    if ra != rb {
                        parent[ra] = rb;
                    }
                }
            }
        });
    }
    let rr = find(&mut parent, root as usize);
    (0..n)
        .filter(|&i| find(&mut parent, i) == rr)
        .map(|i| i as Local)
        .collect()
}

fn return_local_owned(func: &Function, local: Local) -> bool {
    let group = own_copy_group(func, local);
    if group.is_empty() {
        return false;
    }
    if group.iter().any(|m| (*m as usize) < func.params.len()) {
        return false;
    }
    for block in &func.blocks {
        for ins in &block.instrs {
            if matches!(ins, Instr::Copy { .. } | Instr::Cast { .. }) {
                continue;
            }
            let mut dsts = Vec::new();
            crate::opt::instr_dsts(ins, &mut dsts);
            if let Instr::Call(call) = ins && let Some(e) = &call.err {
                dsts.push(*e);
            }
            if !dsts.iter().any(|d| group.contains(d)) {
                continue;
            }
            let owned_producer = matches!(
                ins,
                Instr::ObjNew { .. }
                    | Instr::ArrayNew { .. }
                    | Instr::EnumNew { .. }
                    | Instr::ClosureNew { .. }
                    | Instr::Concat { .. }
                    | Instr::ToStr { .. }
                    | Instr::ArrayPop { .. }
                    | Instr::GetField { .. }
                    | Instr::GetFieldByName { .. }
                    | Instr::ArrayGet { .. }
                    | Instr::EnumPayload { .. }
                    | Instr::GenRefGet { .. }
                    | Instr::Call(_)
                    | Instr::Const { lit: Lit::Null, .. }
                    | Instr::Const { lit: Lit::Str(_), .. }
            );
            if !owned_producer {
                return false;
            }
        }
    }
    true
}

fn retain_borrowed_returns_shared(shared: &SweepShared, func: &mut Function) -> bool {
    let _ = shared;
    if func.name.ends_with(".init") {
        return false;
    }
    let mut inserts: Vec<(usize, Vec<Local>)> = Vec::new();
    for (bi, block) in func.blocks.iter().enumerate() {
        let Terminator::Ret(vals) = &block.term else {
            continue;
        };
        let mut existing: LocalSet = LocalSet::with_capacity(func.locals.len());
        for ins in block.instrs.iter().rev().take_while(|ins| matches!(ins, Instr::Retain { .. })) {
            if let Instr::Retain { obj, .. } = ins {
                existing.insert(*obj);
            }
        }
        let mut borrows = Vec::new();
        for v in vals {
            if existing.contains(*v) {
                continue;
            }
            if !matches!(
                func.locals.get(*v as usize),
                Some(
                    LirType::Obj(_)
                        | LirType::Str
                        | LirType::Array(_)
                        | LirType::Enum(_)
                        | LirType::Any
                        | LirType::Closure
                )
            ) {
                continue;
            }
            if !return_local_owned(func, *v) {
                borrows.push(*v);
            }
        }
        if !borrows.is_empty() {
            inserts.push((bi, borrows));
        }
    }
    if inserts.is_empty() {
        return false;
    }
    for (bi, borrows) in inserts {
        for obj in borrows {
            func.blocks[bi].instrs.push(Instr::Retain {
                span: UNKNOWN_SPAN,
                obj, local: false,
            });
        }
    }
    true
}

pub fn sweep_temps(module: &mut Module, fi: usize) -> bool {
    let shared = SweepShared::from_parts(&module.classes, &module.class_index, &module.functions);
    sweep_temps_inner(&shared, &mut module.functions[fi])
}

pub fn sweep_temps_inner(shared: &SweepShared, func: &mut Function) -> bool {
    sweep_temps_inner_with_facts(shared, func, &mut None)
}

pub fn sweep_temps_inner_with_facts(
    shared: &SweepShared,
    func: &mut Function,
    slot: &mut Option<crate::licm::CfgFacts>,
) -> bool {
    retain_borrowed_returns_shared(shared, func);
    let mut defs: Vec<Option<(usize, usize)>> = vec![None; func.locals.len()];
    let mut def_count: Vec<Option<usize>> = vec![None; func.locals.len()];
    for (bi, block) in func.blocks.iter().enumerate() {
        for (ii, ins) in block.instrs.iter().enumerate() {
            let mut dsts = Vec::new();
            crate::opt::instr_dsts(ins, &mut dsts);
            if let Instr::Call(call) = ins && let Some(e) = &call.err { 
                dsts.push(*e);
            }
            for d in dsts {
                *vec_entry(&mut def_count, d) += 1;
                if vec_get(&defs, d).is_none() {
                    vec_insert(&mut defs, d, (bi, ii));
                }
            }
        }
        if let Terminator::BrErr { catch_bind, .. } = &block.term {
            *vec_entry(&mut def_count, *catch_bind) += 1;
        }
    }
    let mut uses: Vec<Option<usize>> = vec![None; func.locals.len()];
    let mut released: LocalSet = LocalSet::with_capacity(func.locals.len());
    let mut reads = Vec::new();
    for block in &func.blocks {
        for ins in &block.instrs {
            if let Instr::Release { obj, .. } = ins {
                released.insert(*obj);
            }
            reads.clear();
            crate::opt::instr_reads(ins, &mut reads);
            for r in reads.drain(..) {
                *vec_entry(&mut uses, r) += 1;
            }
        }
        reads.clear();
        term_reads(&block.term, &mut reads);
        for r in reads.drain(..) {
            *vec_entry(&mut uses, r) += 1;
        }
    }

    let releasable = |func: &Function, bi: usize, local: Local, expect_uses: usize| -> bool {
        if !heap_type(func, local) || released.contains(local) {
            return false;
        }
        if vec_get(&uses, local).copied().unwrap_or(0) != expect_uses {
            return false;
        }
        if vec_get(&def_count, local).copied().unwrap_or(0) != 1 {
            return false;
        }
        match vec_get(&defs, local) {
            Some((dbi, dii)) if *dbi == bi => {
                fresh_def(shared, &func.blocks[*dbi].instrs[*dii], local)
            }
            _ => false,
        }
    };

    let mut insert: Vec<(usize, usize, Local)> = Vec::new();
    for (bi, block) in func.blocks.iter().enumerate() {
        for (ii, ins) in block.instrs.iter().enumerate() {
            match ins {
                Instr::Copy { dst, src, .. } => {
                    if dst != src
                        && matches!(func.locals.get(*dst as usize), Some(LirType::Any))
                        && releasable(func, bi, *src, 1)
                    {
                        insert.push((bi, ii, *src));
                    }
                }
                Instr::Concat { dst, lhs, rhs, .. } => {
                    for op in [*lhs, *rhs] {
                        if releasable(func, bi, op, 1) {
                            insert.push((bi, ii, op));
                        }
                    }
                    if releasable(func, bi, *dst, 0) {
                        insert.push((bi, ii, *dst));
                    }
                }
                Instr::ToStr { dst, src, .. } => {
                    if releasable(func, bi, *src, 1) {
                        insert.push((bi, ii, *src));
                    }
                    if releasable(func, bi, *dst, 0) {
                        insert.push((bi, ii, *dst));
                    }
                }
                Instr::Call(call) => { let dsts = &call.dsts; let target = &call.target; let args = &call.args; let err = &call.err;
                    for d in dsts.iter() {
                        if releasable(func, bi, *d, 0) {
                            insert.push((bi, ii, *d));
                        }
                    }
                    if let CallTarget::Fn(id) = target {
                        if let Some(recv) = args.first() {
                            if shared.fn_method_self.get(*id).copied().unwrap_or(false)
                                && releasable(func, bi, *recv, 1)
                            {
                                let recv_ty = func.locals.get(*recv as usize);
                                let ret = shared.fn_rets.get(*id);
                                let same_class = matches!(
                                    (recv_ty, ret),
                                    (Some(LirType::Obj(a)), Some(LirType::Obj(b))) if a == b
                                );
                                if !same_class {
                                    insert.push((bi, ii, *recv));
                                }
                            }
                        }
                        if !shared.fn_may_consume.get(*id).copied().unwrap_or(true) {
                            let ret = shared.fn_rets.get(*id);
                            for a in args.iter() {
                                if dsts.contains(a) || *err == Some(*a) {
                                    continue;
                                }
                                if !releasable(func, bi, *a, 1) {
                                    continue;
                                }
                                let aty = func.locals.get(*a as usize);
                                let aliases_ret = match (aty, ret) {
                                    (Some(LirType::Obj(x)), Some(LirType::Obj(y))) => x == y,
                                    (Some(LirType::Str), Some(LirType::Str)) => true,
                                    (Some(LirType::Array(x)), Some(LirType::Array(y))) => x == y,
                                    (Some(LirType::Enum(x)), Some(LirType::Enum(y))) => x == y,
                                    (Some(LirType::Closure), Some(LirType::Closure)) => true,
                                    (Some(LirType::Error), Some(LirType::Error)) => true,
                                    // An `Any` return may carry the argument
                                    // itself (identity closures, boxing
                                    // passthroughs), so releasing the argument
                                    // would free memory the result aliases.
                                    (Some(LirType::Any), Some(LirType::Any)) => true,
                                    (Some(LirType::Any), Some(LirType::Error))
                                    | (Some(LirType::Error), Some(LirType::Any)) => true,
                                    _ => false,
                                };
                                if !aliases_ret {
                                    insert.push((bi, ii, *a));
                                }
                            }
                        }
                    } else if matches!(
                        target,
                        CallTarget::Method { .. } | CallTarget::Dyn { .. } | CallTarget::Value(_)
                    ) {
                        let ret = dsts
                            .first()
                            .and_then(|d| func.locals.get(*d as usize));
                        for a in args.iter() {
                            if dsts.contains(a) || *err == Some(*a) {
                                continue;
                            }
                            if !releasable(func, bi, *a, 1) {
                                continue;
                            }
                            let aty = func.locals.get(*a as usize);
                            let aliases_ret = match (aty, ret) {
                                (Some(LirType::Obj(x)), Some(LirType::Obj(y))) => x == y,
                                (Some(LirType::Str), Some(LirType::Str)) => true,
                                (Some(LirType::Array(x)), Some(LirType::Array(y))) => x == y,
                                (Some(LirType::Enum(x)), Some(LirType::Enum(y))) => x == y,
                                (Some(LirType::Closure), Some(LirType::Closure)) => true,
                                (Some(LirType::Error), Some(LirType::Error)) => true,
                                // An `Any` return may carry the argument
                                // itself (identity closures, boxing
                                // passthroughs), so releasing the argument
                                // would free memory the result aliases.
                                (Some(LirType::Any), Some(LirType::Any)) => true,
                                (Some(LirType::Any), Some(LirType::Error))
                                | (Some(LirType::Error), Some(LirType::Any)) => true,
                                _ => false,
                            };
                            if !aliases_ret {
                                insert.push((bi, ii, *a));
                            }
                        }
                    } else if let CallTarget::Builtin(name) = target {
                        if !consuming_builtin(name) {
                            let ret = dsts
                                .first()
                                .and_then(|d| func.locals.get(*d as usize));
                            for a in args.iter() {
                                if dsts.contains(a) || *err == Some(*a) {
                                    continue;
                                }
                                if &**name == "__rnx_any_box" && pop_scalar_source(func, *a) {
                                    continue;
                                }
                                if !releasable(func, bi, *a, 1) {
                                    continue;
                                }
                                let aty = func.locals.get(*a as usize);
                                let aliases_ret = match (aty, ret) {
                                    (Some(LirType::Obj(x)), Some(LirType::Obj(y))) => x == y,
                                    (Some(LirType::Str), Some(LirType::Str)) => true,
                                    (Some(LirType::Array(x)), Some(LirType::Array(y))) => x == y,
                                    (Some(LirType::Enum(x)), Some(LirType::Enum(y))) => x == y,
                                    (Some(LirType::Closure), Some(LirType::Closure)) => true,
                                    (Some(LirType::Error), Some(LirType::Error)) => true,
                                    (Some(LirType::Any), Some(LirType::Any)) => true,
                                    (Some(LirType::Any), Some(LirType::Error))
                                    | (Some(LirType::Error), Some(LirType::Any)) => true,
                                    _ => false,
                                };
                                if !aliases_ret {
                                    insert.push((bi, ii, *a));
                                }
                            }
                        }
                    }
                }
                Instr::SetField { obj, value, .. } | Instr::SetFieldByName { obj, value, .. } => {
                    for l in [*obj, *value] {
                        if releasable(func, bi, l, 1) {
                            insert.push((bi, ii, l));
                        } else if let Some(last) =
                            last_owning_use(shared, func, bi, l, &defs, &def_count)
                        {
                            insert.push((bi, last, l));
                        }
                    }
                }
                Instr::ArraySet { arr, value, .. } | Instr::ArrayPush { arr, value, .. } => {
                    for l in [*arr, *value] {
                        if releasable(func, bi, l, 1) {
                            insert.push((bi, ii, l));
                        } else if let Some(last) =
                            last_owning_use(shared, func, bi, l, &defs, &def_count)
                        {
                            insert.push((bi, last, l));
                        }
                    }
                }
                Instr::GetField { obj, .. } | Instr::GetFieldByName { obj, .. } => {
                    if releasable(func, bi, *obj, 1) {
                        insert.push((bi, ii, *obj));
                    }
                }
                Instr::ArrayGet { arr, .. }
                | Instr::ArrayLen { arr, .. }
                | Instr::ArrayPop { arr, .. } => {
                    if releasable(func, bi, *arr, 1) {
                        insert.push((bi, ii, *arr));
                    }
                }
                Instr::EnumNew { payload, .. } => {
                    for p in payload {
                        if releasable(func, bi, *p, 1) {
                            insert.push((bi, ii, *p));
                        }
                    }
                }
                Instr::ClosureNew { captures, .. } => {
                    for c in captures {
                        if releasable(func, bi, *c, 1) {
                            insert.push((bi, ii, *c));
                        }
                    }
                }
                _ => {}
            }
        }
    }
    let mut changed = false;
    if !insert.is_empty() {
        insert.sort();
        insert.dedup();
        for (bi, ii, local) in insert.into_iter().rev() {
            func.blocks[bi].instrs.insert(
                ii + 1,
                Instr::Release {
                    span: UNKNOWN_SPAN,
                    obj: local, local: false,
                },
            );
        }
        changed = true;
    }
    changed |= release_dead_temps_shared(shared, func);
    changed |= release_overwrites_shared(shared, func, slot);
    changed
}

fn death_owned_ty(func: &Function, shared: &SweepShared, local: Local) -> bool {
    match func.locals.get(local as usize) {
        Some(LirType::Obj(name)) => match shared.class_index.get(&**name) {
            Some(ci) => !shared.classes[*ci].is_struct,
            None => false,
        },
        Some(LirType::Str)
        | Some(LirType::Array(_))
        | Some(LirType::Enum(_))
        | Some(LirType::Closure) => true,
        _ => false,
    }
}

fn group_union(parent: &mut Vec<Option<Local>>, a: Local, b: Local) {
    let ra = group_find(parent, a);
    let rb = group_find(parent, b);
    if ra != rb {
        vec_insert(parent, ra, rb);
    }
}

fn group_find(parent: &[Option<Local>], mut x: Local) -> Local {
    while let Some(p) = vec_get(parent, x) {
        if *p == x {
            break;
        }
        x = *p;
    }
    x
}

fn death_int_ptr_ty(func: &Function, local: Local) -> bool {
    matches!(
        func.locals.get(local as usize),
        Some(LirType::I64) | Some(LirType::I8) | Some(LirType::Pointer(_))
    )
}

fn returns_fresh_orig(
    functions: &[Function],
    fi: usize,
    memo: &mut BTreeMap<usize, bool>,
    stack: &mut Vec<usize>,
) -> bool {
    if let Some(v) = memo.get(&fi) {
        return *v;
    }
    if stack.contains(&fi) {
        // Coinductive assumption: a recursive call returns whatever the
        // function returns. Every non-recursive return is still checked
        // below, so a function that ever returns a borrowed value stays
        // ineligible.
        return true;
    }
    let func = match functions.get(fi) {
        Some(f) => f,
        None => return false,
    };
    stack.push(fi);
    let heap_ret = matches!(
        func.ret,
        LirType::Obj(_) | LirType::Str | LirType::Array(_) | LirType::Enum(_) | LirType::Closure
    );
    let mut ok = true;
    let mut seen_ret = false;
    for block in &func.blocks {
        if let Terminator::Ret(v) = &block.term {
            if v.is_empty() {
                if heap_ret {
                    ok = false;
                    break;
                }
                continue;
            }
            seen_ret = true;
            let mut retained: Vec<Local> = Vec::new();
            for ins in block.instrs.iter().rev().take_while(|ins| matches!(ins, Instr::Retain { .. })) {
                if let Instr::Retain { obj, .. } = ins {
                    retained.push(*obj);
                }
            }
            for r in v {
                let will_retain = !func.name.ends_with(".init")
                    && matches!(
                        func.locals.get(*r as usize),
                        Some(
                            LirType::Obj(_)
                                | LirType::Str
                                | LirType::Array(_)
                                | LirType::Enum(_)
                                | LirType::Any
                                | LirType::Closure
                        )
                    )
                    && !return_local_owned(func, *r);
                let fresh = retained.contains(r)
                    || will_retain
                    || match alias_root(func, *r) {
                        Some(root) => fresh_return_root_orig(functions, func, root, memo, stack),
                        None => false,
                    };
                if !fresh {
                    ok = false;
                    break;
                }
            }
            if !ok {
                break;
            }
        }
    }
    if !seen_ret {
        ok = false;
    }
    stack.pop();
    memo.insert(fi, ok);
    ok
}

fn fresh_return_root_orig(
    functions: &[Function],
    func: &Function,
    root: Local,
    memo: &mut BTreeMap<usize, bool>,
    stack: &mut Vec<usize>,
) -> bool {
    let mut count = 0;
    let mut site = None;
    for (bi, block) in func.blocks.iter().enumerate() {
        for (ii, ins) in block.instrs.iter().enumerate() {
            let mut dsts = Vec::new();
            crate::opt::instr_dsts(ins, &mut dsts);
            if let Instr::Call(call) = ins && let Some(e) = &call.err { 
                dsts.push(*e);
            }
            if dsts.contains(&root) {
                count += 1;
                site = Some((bi, ii));
            }
        }
        if let Terminator::BrErr { catch_bind, .. } = &block.term {
            if *catch_bind == root {
                count += 1;
            }
        }
    }
    if count != 1 {
        return false;
    }
    let (bi, ii) = match site {
        Some(s) => s,
        None => return false,
    };
    match &func.blocks[bi].instrs[ii] {
        Instr::ObjNew { .. }
        | Instr::ArrayNew { .. }
        | Instr::EnumNew { .. }
        | Instr::ClosureNew { .. }
        | Instr::Concat { .. }
        | Instr::ToStr { .. }
        | Instr::ArrayPop { .. }
        | Instr::GetField { .. }
        | Instr::GetFieldByName { .. }
        | Instr::ArrayGet { .. }
        | Instr::EnumPayload { .. }
        | Instr::GenRefGet { .. } => true,
        Instr::Call(call) => match &call.target {
            CallTarget::Fn(id) => returns_fresh_orig(functions, *id, memo, stack),
            CallTarget::Method { method, .. } => {
                returns_fresh_orig(functions, *method, memo, stack)
            }
            CallTarget::Builtin(n) => fresh_builtin(n),
            _ => false,
        },
        _ => false,
    }
}

fn own_def_fresh(shared: &SweepShared, func: &Function, bi: usize, ii: usize) -> bool {
    match &func.blocks[bi].instrs[ii] {
        Instr::ObjNew { .. }
        | Instr::ArrayNew { .. }
        | Instr::EnumNew { .. }
        | Instr::ClosureNew { .. }
        | Instr::Concat { .. }
        | Instr::ToStr { .. }
        | Instr::ArrayPop { .. } => true,
        Instr::Call(call) => match &call.target {
            CallTarget::Fn(id) => shared.fn_returns_fresh.get(*id).copied().unwrap_or(false),
            CallTarget::Method { method, .. } => shared
                .fn_returns_fresh
                .get(*method)
                .copied()
                .unwrap_or(false),
            CallTarget::Builtin(n) => fresh_builtin(n),
            _ => false,
        },
        _ => false,
    }
}

fn term_successors_into(term: &Terminator, out: &mut Vec<BlockId>) {
    out.clear();
    match term {
        Terminator::Ret(_) | Terminator::Unreachable { .. } => {}
        Terminator::Br(t) => out.push(*t),
        Terminator::BrIf {
            then_bb, else_bb, ..
        } => {
            out.push(*then_bb);
            out.push(*else_bb);
        }
        Terminator::BrErr {
            catch_bb, next_bb, ..
        } => {
            out.push(*catch_bb);
            out.push(*next_bb);
        }
        Terminator::Switch { cases, default, .. } => {
            out.extend(cases.iter().map(|(_, b)| *b));
            out.push(*default);
        }
        Terminator::Throw { catch, .. } => {
            if let Some((b, _, _)) = catch {
                out.push(*b);
            }
        }
        Terminator::Rethrow { catch_bb, .. } => out.push(*catch_bb),
    }
}

fn walk_defer_defs(ins: &Instr, out: &mut Vec<Local>) {
    if let Instr::Defer { body, .. } = ins {
        for nested in body.iter() {
            crate::opt::instr_dsts(nested, out);
            if let Instr::Call(call) = nested && let Some(e) = &call.err { 
                out.push(*e);
            }
            walk_defer_defs(nested, out);
        }
    }
}

fn release_dead_temps_shared(shared: &SweepShared, func: &mut Function) -> bool {
    if !func.locals.iter().any(|t| {
        matches!(
            t,
            LirType::Obj(_)
                | LirType::Str
                | LirType::Array(_)
                | LirType::Enum(_)
                | LirType::Closure
        )
    }) {
        return false;
    }
    let mut parent: Vec<Option<Local>> = vec![None; func.locals.len()];
    for block in &func.blocks {
        for ins in &block.instrs {
            match ins {
                Instr::Copy { dst, src, .. } | Instr::Cast { dst, src, .. } => {
                    group_union(&mut parent, *dst, *src);
                }
                Instr::Defer { body, .. } => {
                    for nested in body.iter() {
                        if let Instr::Copy { dst, src, .. } | Instr::Cast { dst, src, .. } = nested
                        {
                            group_union(&mut parent, *dst, *src);
                        }
                    }
                }
                _ => {}
            }
        }
    }
    let mut mentioned: LocalSet = LocalSet::with_capacity(func.locals.len());
    let mut reads_buf: Vec<Local> = Vec::new();
    for block in &func.blocks {
        for ins in &block.instrs {
            let mut dsts = Vec::new();
            crate::opt::instr_dsts(ins, &mut dsts);
            walk_defer_defs(ins, &mut dsts);
            mentioned.extend(dsts.iter().copied());
            if let Instr::Call(call) = ins { let dsts = &call.dsts; let err = &call.err; 
                mentioned.extend(dsts.iter().copied());
                if let Some(e) = err {
                    mentioned.insert(*e);
                }
            }
            reads_buf.clear();
            crate::opt::instr_reads(ins, &mut reads_buf);
            mentioned.extend(reads_buf.iter().copied());
        }
        reads_buf.clear();
        crate::opt::term_reads(&block.term, &mut reads_buf);
        mentioned.extend(reads_buf.iter().copied());
        if let Terminator::BrErr { catch_bind, .. } = &block.term {
            mentioned.insert(*catch_bind);
        }
    }
    let mut groups: Vec<Option<Vec<Local>>> = vec![None; func.locals.len()];
    for l in mentioned.iter() {
        let r = group_find(&parent, l);
        vec_entry(&mut groups, r).push(l);
    }
    let mut defs: Vec<Option<Vec<(usize, usize, bool)>>> = vec![None; func.locals.len()];
    let mut defer_touched: LocalSet = LocalSet::with_capacity(func.locals.len());
    let mut managed: LocalSet = LocalSet::with_capacity(func.locals.len());
    for (bi, block) in func.blocks.iter().enumerate() {
        for (ii, ins) in block.instrs.iter().enumerate() {
            let mut dsts = Vec::new();
            crate::opt::instr_dsts(ins, &mut dsts);
            if let Instr::Call(call) = ins { let cd = &call.dsts; let err = &call.err; 
                for d in cd {
                    if !dsts.contains(d) {
                        dsts.push(*d);
                    }
                }
                if let Some(e) = err {
                    if !dsts.contains(e) {
                        dsts.push(*e);
                    }
                }
            }
            let copying = matches!(ins, Instr::Copy { .. } | Instr::Cast { .. });
            for d in dsts {
                vec_entry(&mut defs, d).push((bi, ii, copying));
            }
            let mut nested_dsts = Vec::new();
            walk_defer_defs(ins, &mut nested_dsts);
            for d in nested_dsts {
                defer_touched.insert(d);
                vec_entry(&mut defs, d).push((bi, ii, false));
            }
            match ins {
                Instr::Retain { obj, .. }
                | Instr::Release { obj, .. }
                | Instr::ReleaseAs { obj, .. } => {
                    managed.insert(*obj);
                }
                _ => {}
            }
        }
        if let Terminator::BrErr { catch_bind, .. } = &block.term {
            vec_entry(&mut defs, *catch_bind).push((bi, usize::MAX, false));
        }
    }
    let mut pinned_roots: LocalSet = LocalSet::with_capacity(func.locals.len());
    let mut pin_members = |l: &Local| {
        let root = group_find(&parent, *l);
        if vec_get(&groups, root).map_or(false, |ms| ms.contains(l)) {
            pinned_roots.insert(root);
        }
    };
    for block in &func.blocks {
        for ins in &block.instrs {
            let nested: &[Instr] = match ins {
                Instr::Defer { body, .. } => body,
                _ => &[],
            };
            for t in std::iter::once(ins).chain(nested.iter()) {
                match t {
                    Instr::AddrOf { src, .. } => pin_members(src),
                    Instr::Call(call) => { let dsts = &call.dsts; let target = &call.target; let args = &call.args;
                        let mut pin = matches!(target, CallTarget::Foreign { .. });
                        if !pin {
                            for d in dsts {
                                if death_int_ptr_ty(func, *d) {
                                    pin = true;
                                    break;
                                }
                            }
                        }
                        if pin {
                            for a in args {
                                pin_members(a);
                            }
                        }
                    }
                    Instr::ThreadSpawn { closure, .. } => {
                        if let Some(c) = closure {
                            pin_members(c);
                        }
                    }
                    Instr::PoolSubmit { closure, arg, .. } => {
                        if let Some(c) = closure {
                            pin_members(c);
                        }
                        if let Some(a) = arg {
                            pin_members(a);
                        }
                    }
                    Instr::PoolParallelFor { closure, .. } => {
                        if let Some(c) = closure {
                            pin_members(c);
                        }
                    }
                    _ => {}
                }
            }
        }
    }
    let mut pinned: LocalSet = LocalSet::with_capacity(func.locals.len());
    for r in pinned_roots.iter() {
        if let Some(ms) = vec_get(&groups, r) {
            pinned.extend(ms.iter().copied());
        }
    }
    let mut eligible: Vec<Option<Vec<Local>>> = vec![None; func.locals.len()];
    for (root_idx, members_opt) in groups.into_iter().enumerate() {
        let (root, members) = match members_opt {
            Some(ms) => (root_idx as Local, ms),
            None => continue,
        };
        if members.iter().any(|m| pinned.contains(*m)) {
            continue;
        }
        if members.iter().any(|m| defer_touched.contains(*m)) {
            continue;
        }
        if members.iter().any(|m| managed.contains(*m)) {
            continue;
        }
        if !members.iter().all(|m| death_owned_ty(func, shared, *m)) {
            continue;
        }
        if members.iter().any(|m| (*m as usize) < func.params.len()) {
            continue;
        }
        let mut real: Option<(Local, usize, usize)> = None;
        let mut ok = true;
        for m in &members {
            match vec_get(&defs, *m).map(|v| v.as_slice()) {
                Some([(_, _, true)]) => continue,
                Some([(bi, ii, false)]) => {
                    if real.is_some() {
                        ok = false;
                        break;
                    }
                    real = Some((*m, *bi, *ii));
                }
                _ => {
                    ok = false;
                    break;
                }
            }
        }
        if !ok {
            continue;
        }
        let (_, bi, ii) = match real {
            Some(r) => r,
            None => continue,
        };
        if ii == usize::MAX {
            continue;
        }
        if !own_def_fresh(shared, func, bi, ii) {
            continue;
        }
        vec_insert(&mut eligible, root, members);
    }
    if !eligible.iter().any(|m| m.is_some()) {
        return false;
    }
    let mut member_group: Vec<Option<Local>> = vec![None; func.locals.len()];
    for (r_idx, ms_opt) in eligible.iter().enumerate() {
        if let Some(ms) = ms_opt {
            for m in ms {
                vec_insert(&mut member_group, *m, r_idx as Local);
            }
        }
    }
    let nblocks = func.blocks.len();
    let mut gen_set: Vec<LocalSet> = (0..nblocks).map(|_| LocalSet::with_capacity(func.locals.len())).collect();
    let mut kill_set: Vec<LocalSet> = (0..nblocks).map(|_| LocalSet::with_capacity(func.locals.len())).collect();
    let mut entry_defs: Vec<LocalSet> = (0..nblocks).map(|_| LocalSet::with_capacity(func.locals.len())).collect();
    for (bi, block) in func.blocks.iter().enumerate() {
        for ins in &block.instrs {
            reads_buf.clear();
            crate::opt::instr_reads(ins, &mut reads_buf);
            for r in reads_buf.drain(..) {
                if !kill_set[bi].contains(r) {
                    gen_set[bi].insert(r);
                }
            }
            let mut dsts = Vec::new();
            crate::opt::instr_dsts(ins, &mut dsts);
            if let Instr::Call(call) = ins { let cd = &call.dsts; let err = &call.err; 
                for d in cd {
                    if !dsts.contains(d) {
                        dsts.push(*d);
                    }
                }
                if let Some(e) = err {
                    if !dsts.contains(e) {
                        dsts.push(*e);
                    }
                }
            }
            walk_defer_defs(ins, &mut dsts);
            for d in dsts {
                kill_set[bi].insert(d);
            }
        }
        reads_buf.clear();
        crate::opt::term_reads(&block.term, &mut reads_buf);
        for r in reads_buf.drain(..) {
            if !kill_set[bi].contains(r) {
                gen_set[bi].insert(r);
            }
        }
        match &block.term {
            Terminator::BrErr {
                catch_bb,
                catch_bind,
                ..
            } => {
                if *catch_bb < nblocks {
                    entry_defs[*catch_bb].insert(*catch_bind);
                }
            }
            Terminator::Throw {
                catch: Some((bb, bind, _)),
                ..
            } => {
                if *bb < nblocks {
                    entry_defs[*bb].insert(*bind);
                }
            }
            _ => {}
        }
    }
    let max_local = gen_set
        .iter()
        .chain(kill_set.iter())
        .chain(entry_defs.iter())
        .flat_map(|s| s.iter())
        .max()
        .unwrap_or(0);
    let words = ((max_local as usize) + 1).div_ceil(64).max(1);
    let to_bits = |set: &LocalSet| -> Vec<u64> {
        let mut row = vec![0u64; words];
        for l in set.iter() {
            row[l as usize / 64] |= 1u64 << (l as usize % 64);
        }
        row
    };
    let gen_bits: Vec<Vec<u64>> = gen_set.iter().map(to_bits).collect();
    let kill_bits: Vec<Vec<u64>> = kill_set.iter().map(to_bits).collect();
    let entry_bits: Vec<Vec<u64>> = entry_defs.iter().map(to_bits).collect();
    let mut live_in: Vec<Vec<u64>> = vec![vec![0u64; words]; nblocks];
    let mut live_out: Vec<Vec<u64>> = vec![vec![0u64; words]; nblocks];
    let mut changed_live = true;
    let mut succ: Vec<BlockId> = Vec::new();
    let mut out = vec![0u64; words];
    let mut inn = vec![0u64; words];
    while changed_live {
        changed_live = false;
        for bi in (0..nblocks).rev() {
            out.fill(0);
            term_successors_into(&func.blocks[bi].term, &mut succ);
            for &s in &succ {
                if s < nblocks {
                    for w in 0..words {
                        out[w] |= live_in[s][w] & !entry_bits[s][w];
                    }
                }
            }
            inn.copy_from_slice(&gen_bits[bi]);
            for w in 0..words {
                inn[w] |= out[w] & !kill_bits[bi][w];
            }
            if out != live_out[bi] {
                live_out[bi].copy_from_slice(&out);
                changed_live = true;
            }
            if inn != live_in[bi] {
                live_in[bi].copy_from_slice(&inn);
                changed_live = true;
            }
        }
    }
    let bit_is_set = |set: &[u64], local: Local| -> bool {
        let idx = local as usize;
        idx / 64 < set.len() && set[idx / 64] & (1u64 << (idx % 64)) != 0
    };
    let mut insert: Vec<(usize, usize, Local)> = Vec::new();
    let mut group_reads: Vec<Option<bool>> = vec![None; func.locals.len()];
    for (r_idx, ms) in eligible.iter().enumerate() {
        if ms.is_some() {
            vec_insert(&mut group_reads, r_idx as Local, false);
        }
    }
    let mut live = vec![0u64; words];
    for (bi, block) in func.blocks.iter().enumerate() {
        live.copy_from_slice(&live_out[bi]);
        reads_buf.clear();
        crate::opt::term_reads(&block.term, &mut reads_buf);
        for r in reads_buf.drain(..) {
            if (r as usize) / 64 < words {
                live[r as usize / 64] |= 1u64 << (r as usize % 64);
            }
        }
        for ii in (0..block.instrs.len()).rev() {
            let ins = &block.instrs[ii];
            reads_buf.clear();
            crate::opt::instr_reads(ins, &mut reads_buf);
            if !matches!(ins, Instr::Panic { .. }) {
                for gi in 0..reads_buf.len() {
                    let m = reads_buf[gi];
                    let gid = match vec_get(&member_group, m) {
                        Some(g) => *g,
                        None => continue,
                    };
                    if vec_get(&group_reads, gid).is_some() {
                        *vec_entry(&mut group_reads, gid) = true;
                    }
                    if matches!(ins, Instr::Copy { src, .. } | Instr::Cast { src, .. } if *src == m)
                    {
                        continue;
                    }
                    let members = match vec_get(&eligible, gid) {
                        Some(ms) => ms,
                        None => continue,
                    };
                    if members.iter().any(|x| bit_is_set(&live, *x)) {
                        continue;
                    }
                    insert.push((bi, ii, m));
                }
            }
            let mut dsts = Vec::new();
            crate::opt::instr_dsts(ins, &mut dsts);
            if let Instr::Call(call) = ins { let cd = &call.dsts; let err = &call.err; 
                for d in cd {
                    if !dsts.contains(d) {
                        dsts.push(*d);
                    }
                }
                if let Some(e) = err {
                    if !dsts.contains(e) {
                        dsts.push(*e);
                    }
                }
            }
            for r in reads_buf.drain(..) {
                if !dsts.contains(&r) && (r as usize) / 64 < words {
                    live[r as usize / 64] |= 1u64 << (r as usize % 64);
                }
            }
            for d in dsts {
                if (d as usize) / 64 < words {
                    live[d as usize / 64] &= !(1u64 << (d as usize % 64));
                }
            }
        }
        reads_buf.clear();
        crate::opt::term_reads(&block.term, &mut reads_buf);
        let term_diverges = matches!(
            block.term,
            Terminator::Ret(_) | Terminator::Throw { .. } | Terminator::Rethrow { .. }
        );
        if !term_diverges {
            for m in reads_buf.iter().copied() {
                if let Some(gid) = vec_get(&member_group, m).copied() {
                    if vec_get(&group_reads, gid).is_some() {
                        *vec_entry(&mut group_reads, gid) = true;
                    }
                }
            }
        } else {
            for m in reads_buf.iter().copied() {
                if let Some(gid) = vec_get(&member_group, m).copied() {
                    if vec_get(&group_reads, gid).is_some() {
                        *vec_entry(&mut group_reads, gid) = true;
                    }
                }
            }
        }
    }
    for (root_idx, members_opt) in eligible.iter().enumerate() {
        let (root, members) = match members_opt {
            Some(ms) => (root_idx as Local, ms),
            None => continue,
        };
        if vec_get(&group_reads, root).copied().unwrap_or(true) {
            continue;
        }
        let real = members.iter().find_map(|m| {
            vec_get(&defs, *m).and_then(|v| match v.as_slice() {
                [(bi, ii, false)] => Some((*m, *bi, *ii)),
                _ => None,
            })
        });
        if let Some((m, bi, ii)) = real {
            if ii != usize::MAX {
                insert.push((bi, ii, m));
            }
        }
    }
    if insert.is_empty() {
        return false;
    }
    insert.sort();
    insert.dedup();
    for (bi, ii, local) in insert.into_iter().rev() {
        let rel = Instr::Release {
            span: UNKNOWN_SPAN,
            obj: local, local: false,
        };
        if ii >= func.blocks[bi].instrs.len() {
            func.blocks[bi].instrs.push(rel);
        } else {
            func.blocks[bi].instrs.insert(ii + 1, rel);
        }
    }
    let changed = true;
    changed
}

fn overwrite_owned_ty(func: &Function, shared: &SweepShared, local: Local) -> bool {
    match func.locals.get(local as usize) {
        Some(LirType::Obj(name)) => shared.class_index.contains_key(&**name),
        Some(LirType::Str)
        | Some(LirType::Array(_))
        | Some(LirType::Enum(_))
        | Some(LirType::Closure) => true,
        _ => false,
    }
}

fn instr_dominates(
    dom: &crate::licm::DominatorTree,
    def_pos: (usize, usize),
    use_pos: (usize, usize),
) -> bool {
    if def_pos.0 == use_pos.0 {
        def_pos.1 < use_pos.1
    } else {
        dom.dominates(def_pos.0, use_pos.0)
    }
}

fn block_preds(func: &Function) -> Vec<Vec<BlockId>> {
    let mut preds: Vec<Vec<BlockId>> = vec![Vec::new(); func.blocks.len()];
    let mut succ: Vec<BlockId> = Vec::new();
    for (bi, block) in func.blocks.iter().enumerate() {
        term_successors_into(&block.term, &mut succ);
        for &s in &succ {
            if s < preds.len() {
                preds[s].push(bi);
            }
        }
    }
    preds
}

fn collect_def_dsts(ins: &Instr, out: &mut Vec<Local>) {
    crate::opt::instr_dsts(ins, out);
    if let Instr::Call(call) = ins {
        for d in &call.dsts {
            if !out.contains(d) {
                out.push(*d);
            }
        }
        if let Some(e) = &call.err {
            if !out.contains(e) {
                out.push(*e);
            }
        }
    }
}

struct ReachingInfo {
    in_bits: Vec<Vec<u64>>,
    site_local: Vec<Local>,
    site_pos: Vec<(usize, usize)>,
    block_dsts: Vec<Vec<Vec<Local>>>,
}

impl ReachingInfo {
    fn build(func: &Function, preds: &[Vec<BlockId>]) -> ReachingInfo {
        let n = func.blocks.len();
        let mut site_local: Vec<Local> = Vec::new();
        let mut site_pos: Vec<(usize, usize)> = Vec::new();
        let mut sites_by_local: Vec<Vec<u32>> = vec![Vec::new(); func.locals.len()];
        let mut block_dsts: Vec<Vec<Vec<Local>>> = Vec::with_capacity(n);
        let mut gen_sites: Vec<Vec<u32>> = Vec::with_capacity(n);
        let mut kill: Vec<LocalSet> = Vec::with_capacity(n);
        for (bi, block) in func.blocks.iter().enumerate() {
            let mut kill_b = LocalSet::with_capacity(func.locals.len());
            let mut row: Vec<Vec<Local>> = Vec::with_capacity(block.instrs.len());
            let mut gens: Vec<u32> = Vec::new();
            for (ii, ins) in block.instrs.iter().enumerate() {
                let mut dsts = Vec::new();
                collect_def_dsts(ins, &mut dsts);
                if !dsts.is_empty() {
                    let site_id = site_pos.len() as u32;
                    let first = dsts[0];
                    site_local.push(first);
                    site_pos.push((bi, ii));
                    if first as usize >= sites_by_local.len() {
                        sites_by_local.resize_with(first as usize + 1, Vec::new);
                    }
                    sites_by_local[first as usize].push(site_id);
                    gens.push(site_id);
                    for d in &dsts {
                        kill_b.insert(*d);
                    }
                }
                row.push(dsts);
            }
            block_dsts.push(row);
            gen_sites.push(gens);
            kill.push(kill_b);
        }
        let words = site_pos.len().div_ceil(64).max(1);
        let mut gen_bits: Vec<Vec<u64>> = vec![vec![0u64; words]; n];
        for (bi, gens) in gen_sites.iter().enumerate() {
            for sid in gens {
                gen_bits[bi][*sid as usize / 64] |= 1u64 << (*sid as usize % 64);
            }
        }
        let mut kill_bits: Vec<Vec<u64>> = vec![vec![0u64; words]; n];
        for (bi, kill_b) in kill.iter().enumerate() {
            for local in kill_b.iter() {
                if (local as usize) < sites_by_local.len() {
                    for sid in &sites_by_local[local as usize] {
                        kill_bits[bi][*sid as usize / 64] |= 1u64 << (*sid as usize % 64);
                    }
                }
            }
        }
        let mut in_bits: Vec<Vec<u64>> = vec![vec![0u64; words]; n];
        let mut inn = vec![0u64; words];
        let mut changed = true;
        while changed {
            changed = false;
            for bi in 0..n {
                inn.fill(0);
                for p in &preds[bi] {
                    if *p < n {
                        for w in 0..words {
                            inn[w] |= gen_bits[*p][w] | (in_bits[*p][w] & !kill_bits[*p][w]);
                        }
                    }
                }
                if inn != in_bits[bi] {
                    in_bits[bi].copy_from_slice(&inn);
                    changed = true;
                }
            }
        }
        ReachingInfo {
            in_bits,
            site_local,
            site_pos,
            block_dsts,
        }
    }
}

fn unique_reaching_def(
    reaching: &ReachingInfo,
    local: Local,
    pos: (usize, usize),
) -> Option<(usize, usize)> {
    let row = reaching.block_dsts.get(pos.0)?;
    let upto = pos.1.min(row.len());
    let mut last = None;
    for ii in 0..upto {
        if row[ii].contains(&local) {
            last = Some((pos.0, ii));
        }
    }
    if let Some(site) = last {
        return Some(site);
    }
    let bits = reaching.in_bits.get(pos.0)?;
    let mut found: Option<(usize, usize)> = None;
    for (wi, word0) in bits.iter().enumerate() {
        let mut word = *word0;
        while word != 0 {
            let bit = word.trailing_zeros() as usize;
            word &= word - 1;
            let sid = wi * 64 + bit;
            if sid >= reaching.site_local.len() {
                continue;
            }
            if reaching.site_local[sid] == local {
                if found.is_some() {
                    return None;
                }
                found = Some(reaching.site_pos[sid]);
            }
        }
    }
    found
}

fn overwrite_int_ptr_ty(func: &Function, local: Local) -> bool {
    matches!(
        func.locals.get(local as usize),
        Some(LirType::I64) | Some(LirType::I8) | Some(LirType::Pointer(_))
    )
}

fn chain_fresh(
    shared: &SweepShared,
    func: &Function,
    reaching: &ReachingInfo,
    dom: &crate::licm::DominatorTree,
    innermost: &[Option<usize>],
    target: (usize, usize),
) -> bool {
    let mut cur = target;
    let mut seen: BTreeSet<(usize, usize)> = BTreeSet::new();
    loop {
        if !seen.insert(cur) {
            return false;
        }
        if cur != target {
            if innermost[cur.0] != innermost[target.0] {
                return false;
            }
            if !instr_dominates(dom, cur, target) {
                return false;
            }
        }
        let ins = &func.blocks[cur.0].instrs[cur.1];
        match ins {
            Instr::ObjNew { .. }
            | Instr::ArrayNew { .. }
            | Instr::EnumNew { .. }
            | Instr::ClosureNew { .. }
            | Instr::Concat { .. }
            | Instr::ToStr { .. }
            | Instr::ArrayPop { .. } => return true,
            Instr::Call(_) => {
                return own_def_fresh(shared, func, cur.0, cur.1);
            }
            Instr::Copy { dst, src, .. } | Instr::Cast { dst, src, .. } => {
                if !overwrite_owned_ty(func, shared, *dst)
                    || !overwrite_owned_ty(func, shared, *src)
                {
                    return false;
                }
                let next = match unique_reaching_def(reaching, *src, cur) {
                    Some(n) => n,
                    None => return false,
                };
                cur = next;
            }
            _ => return false,
        }
    }
}

fn release_overwrites_shared(
    shared: &SweepShared,
    func: &mut Function,
    slot: &mut Option<crate::licm::CfgFacts>,
) -> bool {
    if !func.locals.iter().any(|t| {
        matches!(
            t,
            LirType::Obj(_)
                | LirType::Str
                | LirType::Array(_)
                | LirType::Enum(_)
                | LirType::Closure
        )
    }) {
        return false;
    }
    let facts = crate::licm::CfgFacts::ensure(slot, func);
    let dom = facts.dom();
    let loops = facts.loops();
    if loops.is_empty() {
        return false;
    }
    let mut in_loop = vec![false; func.blocks.len()];
    let mut inner: Vec<Option<usize>> = vec![None; func.blocks.len()];
    for (i, lp) in loops.iter().enumerate() {
        for b in lp.blocks.iter() {
            in_loop[b] = true;
            let replace = match inner[b] {
                None => true,
                Some(j) => loops[j].blocks.len() > lp.blocks.len(),
            };
            if replace {
                inner[b] = Some(i);
            }
        }
    }
    let preds = block_preds(func);
    let reaching = ReachingInfo::build(func, &preds);
    let mut defs: Vec<Option<Vec<(usize, usize)>>> = vec![None; func.locals.len()];
    let mut copy_src: LocalSet = LocalSet::with_capacity(func.locals.len());
    let mut managed: LocalSet = LocalSet::with_capacity(func.locals.len());
    let mut defer_touched: LocalSet = LocalSet::with_capacity(func.locals.len());
    let mut pinned: LocalSet = LocalSet::with_capacity(func.locals.len());
    let mut reads_buf: Vec<Local> = Vec::new();
    for (bi, block) in func.blocks.iter().enumerate() {
        for (ii, ins) in block.instrs.iter().enumerate() {
            for d in &reaching.block_dsts[bi][ii] {
                vec_entry(&mut defs, *d).push((bi, ii));
            }
            match ins {
                Instr::Copy { dst: _, src, .. } | Instr::Cast { dst: _, src, .. } => {
                    copy_src.insert(*src);
                }
                Instr::Retain { obj, .. }
                | Instr::Release { obj, .. }
                | Instr::ReleaseAs { obj, .. } => {
                    managed.insert(*obj);
                }
                Instr::AddrOf { src, .. } => {
                    pinned.insert(*src);
                }
                Instr::Call(call) => { let dsts = &call.dsts; let target = &call.target; let args = &call.args;
                    let mut pin = matches!(target, CallTarget::Foreign { .. });
                    if !pin {
                        for d in dsts {
                            if overwrite_int_ptr_ty(func, *d) {
                                pin = true;
                                break;
                            }
                        }
                    }
                    if pin {
                        for a in args {
                            pinned.insert(*a);
                        }
                    }
                }
                Instr::ThreadSpawn { closure, .. } => {
                    if let Some(c) = closure {
                        pinned.insert(*c);
                    }
                }
                Instr::PoolSubmit { closure, arg, .. } => {
                    if let Some(c) = closure {
                        pinned.insert(*c);
                    }
                    if let Some(a) = arg {
                        pinned.insert(*a);
                    }
                }
                Instr::PoolParallelFor { closure, .. } => {
                    if let Some(c) = closure {
                        pinned.insert(*c);
                    }
                }
                Instr::Defer { body, .. } => {
                    for nested in body.iter() {
                        reads_buf.clear();
                        crate::opt::instr_reads(nested, &mut reads_buf);
                        for r in reads_buf.drain(..) {
                            defer_touched.insert(r);
                        }
                        if let Instr::Copy { dst, src, .. } | Instr::Cast { dst, src, .. } = nested
                        {
                            copy_src.insert(*src);
                            defer_touched.insert(*dst);
                        } else {
                            let mut dsts = Vec::new();
                            crate::opt::instr_dsts(nested, &mut dsts);
                            for d in dsts {
                                defer_touched.insert(d);
                            }
                        }
                    }
                }
                _ => {}
            }
        }
    }
    let mut reads_of: Vec<Vec<(usize, usize)>> = vec![Vec::new(); func.locals.len()];
    let mut reads_buf2: Vec<Local> = Vec::new();
    for (rbi, block) in func.blocks.iter().enumerate() {
        reads_buf2.clear();
        crate::opt::term_reads(&block.term, &mut reads_buf2);
        for r in reads_buf2.drain(..) {
            if r as usize >= reads_of.len() {
                reads_of.resize_with(r as usize + 1, Vec::new);
            }
            reads_of[r as usize].push((rbi, block.instrs.len()));
        }
        for (rii, ins) in block.instrs.iter().enumerate() {
            reads_buf2.clear();
            crate::opt::instr_reads(ins, &mut reads_buf2);
            for r in reads_buf2.drain(..) {
                if r as usize >= reads_of.len() {
                    reads_of.resize_with(r as usize + 1, Vec::new);
                }
                reads_of[r as usize].push((rbi, rii));
            }
        }
    }
    let mut insert: Vec<(usize, usize, Local)> = Vec::new();
    for (m_idx, dsites_opt) in defs.iter().enumerate() {
        let (m, dsites) = match dsites_opt {
            Some(ds) => (m_idx as Local, ds),
            None => continue,
        };
        if !overwrite_owned_ty(func, shared, m) {
            continue;
        }
        if (m as usize) < func.params.len() {
            continue;
        }
        if copy_src.contains(m) {
            continue;
        }
        if managed.contains(m) || pinned.contains(m) || defer_touched.contains(m) {
            continue;
        }
        for (bi, ii) in dsites {
            let (bi, ii) = (*bi, *ii);
            if !in_loop[bi] {
                continue;
            }
            let def_ins = &func.blocks[bi].instrs[ii];
            match def_ins {
                Instr::Copy { .. } | Instr::Cast { .. } => {}
                _ => continue,
            }
            if !chain_fresh(shared, func, &reaching, &dom, &inner, (bi, ii)) {
                continue;
            }
            let ok = match reads_of.get(m as usize) {
                Some(reads) => reads
                    .iter()
                    .all(|&pos| instr_dominates(&dom, (bi, ii), pos)),
                None => true,
            };
            if !ok {
                continue;
            }
            insert.push((bi, ii, m));
        }
    }
    if insert.is_empty() {
        return false;
    }
    insert.sort();
    insert.dedup();
    for (bi, ii, local) in insert.into_iter().rev() {
        func.blocks[bi].instrs.insert(
            ii,
            Instr::Release {
                span: UNKNOWN_SPAN,
                obj: local, local: false,
            },
        );
    }
    true
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum OwnCat {
    Top,
    Unsafe,
    Null,
    Immortal,
    Owned,
    SafeMix,
}

impl OwnCat {
    fn safe(self) -> bool {
        matches!(self, OwnCat::Null | OwnCat::Immortal | OwnCat::Owned | OwnCat::SafeMix)
    }
}

fn own_meet(a: OwnCat, b: OwnCat) -> OwnCat {
    if a == b {
        return a;
    }
    if a == OwnCat::Top {
        return b;
    }
    if b == OwnCat::Top {
        return a;
    }
    if a.safe() && b.safe() {
        OwnCat::SafeMix
    } else {
        OwnCat::Unsafe
    }
}

fn own_ty(func: &Function, l: Local, hold: bool) -> bool {
    match func.locals.get(l as usize) {
        Some(LirType::Obj(_)) | Some(LirType::Str) | Some(LirType::Array(_)) | Some(LirType::Enum(_)) | Some(LirType::Closure) => true,
        Some(LirType::Error) => hold,
        _ => false,
    }
}

fn own_heap_ty(func: &Function, l: Local) -> bool {
    matches!(
        func.locals.get(l as usize),
        Some(LirType::Obj(_))
            | Some(LirType::Str)
            | Some(LirType::Array(_))
            | Some(LirType::Enum(_))
            | Some(LirType::Any)
            | Some(LirType::Closure)
            | Some(LirType::Error)
    )
}

fn own_returns_fresh_or_null(
    functions: &[Function],
    fi: usize,
    memo: &mut BTreeMap<usize, bool>,
    stack: &mut Vec<usize>,
) -> bool {
    if let Some(v) = memo.get(&fi) {
        return *v;
    }
    if stack.contains(&fi) {
        return true;
    }
    let Some(func) = functions.get(fi) else {
        return false;
    };
    stack.push(fi);
    let mut ok = true;
    let mut seen_ret = false;
    for block in &func.blocks {
        if let Terminator::Ret(v) = &block.term {
            seen_ret = true;
            let mut retained: Vec<Local> = Vec::new();
            for ins in block.instrs.iter().rev().take_while(|ins| matches!(ins, Instr::Retain { .. })) {
                if let Instr::Retain { obj, .. } = ins {
                    retained.push(*obj);
                }
            }
            for r in v {
                if !retained.contains(r) && !own_fresh_root(functions, func, *r, memo, stack) {
                    ok = false;
                    break;
                }
            }
            if !ok {
                break;
            }
        }
    }
    if !seen_ret {
        ok = false;
    }
    stack.pop();
    memo.insert(fi, ok);
    ok
}

fn own_fresh_root(
    functions: &[Function],
    func: &Function,
    root: Local,
    memo: &mut BTreeMap<usize, bool>,
    stack: &mut Vec<usize>,
) -> bool {
    let n = func.locals.len();
    let mut parent: Vec<usize> = (0..n).collect();
    fn find(parent: &mut [usize], mut x: usize) -> usize {
        while parent[x] != x {
            let p = parent[x];
            parent[x] = parent[p];
            x = p;
        }
        x
    }
    for block in &func.blocks {
        crate::instr::walk_instrs(&block.instrs, &mut |ins| {
            if let Instr::Copy { dst, src, .. } | Instr::Cast { dst, src, .. } = ins {
                let (a, b) = (*dst as usize, *src as usize);
                if a < n && b < n {
                    let (ra, rb) = (find(&mut parent, a), find(&mut parent, b));
                    if ra != rb {
                        parent[ra] = rb;
                    }
                }
            }
        });
    }
    if (root as usize) >= n {
        return false;
    }
    let rr = find(&mut parent, root as usize);
    let mut group: Vec<Local> = Vec::new();
    for i in 0..n {
        if find(&mut parent, i) == rr {
            if i < func.params.len() {
                return false;
            }
            group.push(i as Local);
        }
    }
    for (bi, block) in func.blocks.iter().enumerate() {
        if let Terminator::BrErr { catch_bind, .. } = &block.term {
            if group.contains(catch_bind) {
                continue;
            }
        }
        for ins in &block.instrs {
            if matches!(ins, Instr::Copy { .. } | Instr::Cast { .. }) {
                continue;
            }
            let _ = bi;
            let mut dsts = Vec::new();
            crate::opt::instr_dsts(ins, &mut dsts);
            if let Instr::Call(call) = ins {
                if let Some(e) = &call.err {
                    dsts.push(*e);
                }
            }
            if !dsts.iter().any(|d| group.contains(d)) {
                continue;
            }
            let producer_fresh = match ins {
                Instr::ObjNew { .. }
                | Instr::ArrayNew { .. }
                | Instr::EnumNew { .. }
                | Instr::ClosureNew { .. }
                | Instr::Concat { .. }
                | Instr::ToStr { .. }
                | Instr::ArrayPop { .. }
                | Instr::GetField { .. }
                | Instr::GetFieldByName { .. }
                | Instr::ArrayGet { .. }
                | Instr::EnumPayload { .. }
                | Instr::GenRefGet { .. } => true,
                Instr::Const { lit: Lit::Null, .. } => true,
                Instr::Const { lit: Lit::Str(_), .. } => true,
                Instr::Call(call) => match &call.target {
                    CallTarget::Fn(id) => own_returns_fresh_or_null(functions, *id, memo, stack),
                    CallTarget::Method { method, .. } => {
                        own_returns_fresh_or_null(functions, *method, memo, stack)
                    }
                    CallTarget::Builtin(n) => own_fresh_builtin(n),
                    _ => false,
                },
                _ => false,
            };
            if !producer_fresh {
                return false;
            }
        }
    }
    true
}

fn own_fresh_builtin(name: &str) -> bool {
    fresh_builtin(name)
}

fn own_set(state: &mut [OwnCat], l: Local, cat: OwnCat) {
    if let Some(slot) = state.get_mut(l as usize) {
        *slot = cat;
    }
}

fn own_force(state: &mut [OwnCat], forced: &[bool], l: Local) {
    if forced.get(l as usize).copied().unwrap_or(false) {
        own_set(state, l, OwnCat::Unsafe);
    }
}

fn own_transfer(
    func: &Function,
    fresh: &BTreeMap<usize, bool>,
    in_enum_dtor: bool,
    forced: &[bool],
    exit_slot_from: usize,
    pos: (usize, usize),
    later: &BTreeMap<(usize, usize), bool>,
    escaping: &[bool],
    state: &mut [OwnCat],
    ins: &Instr,
) {
    let ty = |l: Local| func.locals.get(l as usize).cloned().unwrap_or(LirType::Any);
    match ins {
        Instr::Const { dst, lit, .. } => {
            let cat = match lit {
                Lit::Str(_) => OwnCat::Immortal,
                Lit::Null => OwnCat::Null,
                _ => {
                    if matches!(ty(*dst), LirType::Any) {
                        OwnCat::Owned
                    } else {
                        OwnCat::Unsafe
                    }
                }
            };
            own_set(state, *dst, cat);
        }
        Instr::Copy { dst, src, .. } => {
            if dst != src && (*dst as usize) >= exit_slot_from {
                let c = state.get(*src as usize).copied().unwrap_or(OwnCat::Unsafe);
                own_set(state, *dst, c);
                own_set(state, *src, OwnCat::Unsafe);
            } else if dst != src {
                let (dt, st) = (ty(*dst), ty(*src));
                if matches!(dt, LirType::Any) {
                    own_set(state, *dst, OwnCat::SafeMix);
                } else if own_ty(func, *dst, true) && own_ty(func, *src, true) {
                    let c0 = state.get(*src as usize).copied().unwrap_or(OwnCat::Unsafe);
                    let param_alias = (*dst as usize) < func.params.len()
                        || (*src == 0 && !escaping.get(*dst as usize).copied().unwrap_or(true));
                    let retained = !param_alias
                        && (c0 == OwnCat::Unsafe || later.get(&pos).copied().unwrap_or(false));
                    let c = if retained { OwnCat::Owned } else { c0 };
                    own_set(state, *dst, c);
                    if !retained {
                        let zeroed = own_ty(func, *dst, false)
                            && own_ty(func, *src, false)
                            && !forced.get(*dst as usize).copied().unwrap_or(false)
                            && !forced.get(*src as usize).copied().unwrap_or(false);
                        own_set(state, *src, if zeroed { OwnCat::Null } else { OwnCat::Unsafe });
                    }
                } else if own_ty(func, *dst, true) && matches!(st, LirType::Any) {
                    own_set(state, *dst, OwnCat::SafeMix);
                } else if own_ty(func, *dst, true) && matches!(st, LirType::Null) {
                    let c = state.get(*src as usize).copied().unwrap_or(OwnCat::Unsafe);
                    own_set(state, *dst, if c == OwnCat::Null { OwnCat::Null } else { OwnCat::Unsafe });
                } else if own_ty(func, *dst, true) {
                    own_set(state, *dst, OwnCat::Unsafe);
                } else {
                    let c = state.get(*src as usize).copied().unwrap_or(OwnCat::Unsafe);
                    own_set(state, *dst, c);
                }
            }
        }
        Instr::Cast { dst, src, .. } => {
            if dst != src {
                let (dt, st) = (ty(*dst), ty(*src));
                if own_ty(func, *dst, false) && own_ty(func, *src, false) {
                    let c0 = state.get(*src as usize).copied().unwrap_or(OwnCat::Unsafe);
                    let param_alias = (*dst as usize) < func.params.len()
                        || (*src == 0 && !escaping.get(*dst as usize).copied().unwrap_or(true));
                    let retained = !param_alias
                        && (c0 == OwnCat::Unsafe || later.get(&pos).copied().unwrap_or(false));
                    own_set(state, *dst, if retained { OwnCat::Owned } else { c0 });
                    if !retained {
                        let zeroed = !forced.get(*dst as usize).copied().unwrap_or(false)
                            && !forced.get(*src as usize).copied().unwrap_or(false);
                        own_set(state, *src, if zeroed { OwnCat::Null } else { OwnCat::Unsafe });
                    }
                } else if own_ty(func, *dst, false) && matches!(st, LirType::Any) {
                    let c0 = state.get(*src as usize).copied().unwrap_or(OwnCat::Unsafe);
                    let param_alias = (*dst as usize) < func.params.len()
                        || (*src == 0 && !escaping.get(*dst as usize).copied().unwrap_or(true));
                    let retained = !param_alias
                        && (c0 == OwnCat::Unsafe || later.get(&pos).copied().unwrap_or(false));
                    own_set(state, *dst, if retained { OwnCat::Owned } else { c0 });
                    if !retained {
                        let zeroed = !forced.get(*dst as usize).copied().unwrap_or(false)
                            && !forced.get(*src as usize).copied().unwrap_or(false);
                        own_set(state, *src, if zeroed { OwnCat::Null } else { OwnCat::Unsafe });
                    }
                } else if own_ty(func, *dst, false) && matches!(st, LirType::Null) {
                    let c = state.get(*src as usize).copied().unwrap_or(OwnCat::Unsafe);
                    own_set(state, *dst, if c == OwnCat::Null { OwnCat::Null } else { OwnCat::Unsafe });
                    own_set(state, *src, OwnCat::Unsafe);
                } else if own_ty(func, *dst, true) {
                    own_set(state, *dst, OwnCat::Unsafe);
                    own_set(state, *src, OwnCat::Unsafe);
                } else if matches!(dt, LirType::Any) {
                    let c = state.get(*src as usize).copied().unwrap_or(OwnCat::Unsafe);
                    own_set(
                        state,
                        *dst,
                        match c {
                            OwnCat::Null => OwnCat::Null,
                            OwnCat::Immortal => OwnCat::Immortal,
                            _ => OwnCat::Unsafe,
                        },
                    );
                } else {
                    let c = state.get(*src as usize).copied().unwrap_or(OwnCat::Unsafe);
                    own_set(state, *dst, c);
                }
            }
        }
        Instr::Concat { dst, .. } | Instr::ToStr { dst, .. } | Instr::ObjNew { dst, .. } | Instr::ArrayNew { dst, .. } | Instr::EnumNew { dst, .. } | Instr::ClosureNew { dst, .. } => {
            own_set(state, *dst, OwnCat::Owned);
        }
        Instr::ArrayPop { dst, .. } => {
            own_set(state, *dst, if own_heap_ty(func, *dst) { OwnCat::Owned } else { OwnCat::Unsafe });
        }
        Instr::GetField { dst, .. } => {
            let dt = ty(*dst);
            own_set(
                state,
                *dst,
                if own_ty(func, *dst, false) || matches!(dt, LirType::Any) {
                    OwnCat::Owned
                } else {
                    OwnCat::Unsafe
                },
            );
        }
        Instr::GetFieldByName { dst, .. } => {
            own_set(
                state,
                *dst,
                if own_ty(func, *dst, false) {
                    OwnCat::Owned
                } else {
                    OwnCat::Unsafe
                },
            );
        }
        Instr::ArrayGet { dst, .. } => {
            let dt = ty(*dst);
            own_set(
                state,
                *dst,
                if own_ty(func, *dst, false) || matches!(dt, LirType::Any) {
                    OwnCat::Owned
                } else {
                    OwnCat::Unsafe
                },
            );
        }
        Instr::EnumPayload { dst, .. } => {
            let dt = ty(*dst);
            let cat = if own_ty(func, *dst, false) {
                OwnCat::Owned
            } else if matches!(dt, LirType::Any) && !in_enum_dtor {
                OwnCat::Owned
            } else {
                OwnCat::Unsafe
            };
            own_set(state, *dst, cat);
        }
        Instr::GenRefGet { dst, .. } => {
            own_set(
                state,
                *dst,
                if matches!(ty(*dst), LirType::Obj(_)) {
                    OwnCat::Owned
                } else {
                    OwnCat::Unsafe
                },
            );
        }
        Instr::GenRefEmpty { dst, .. } => {
            own_set(state, *dst, OwnCat::Null);
        }
        Instr::Call(call) => {
            if let CallTarget::Builtin(n) = &call.target {
                if consuming_builtin(n) {
                    for a in &call.args {
                        own_set(state, *a, OwnCat::Unsafe);
                    }
                }
                if &**n == "__rnx_any_box" {
                    for a in &call.args {
                        if pop_scalar_source(func, *a) {
                            own_set(state, *a, OwnCat::Unsafe);
                        }
                    }
                }
            }
            for d in &call.dsts {
                let cat = match &call.target {
                    CallTarget::Fn(id) | CallTarget::Method { method: id, .. } => {
                        if fresh.get(id).copied().unwrap_or(false) {
                            OwnCat::Owned
                        } else {
                            OwnCat::Unsafe
                        }
                    }
                    CallTarget::Builtin(n) => {
                        if own_fresh_builtin(n) {
                            OwnCat::Owned
                        } else {
                            OwnCat::Unsafe
                        }
                    }
                    CallTarget::Value(_) => match func.locals.get(*d as usize) {
                        Some(LirType::Obj(_))
                        | Some(LirType::Str)
                        | Some(LirType::Array(_))
                        | Some(LirType::Enum(_))
                        | Some(LirType::Any)
                        | Some(LirType::Closure) => OwnCat::Owned,
                        _ => OwnCat::Unsafe,
                    },
                    _ => OwnCat::Unsafe,
                };
                own_set(state, *d, cat);
            }
            if let Some(e) = &call.err {
                let cat = if matches!(&call.target, CallTarget::Builtin(_)) {
                    OwnCat::Owned
                } else {
                    OwnCat::Unsafe
                };
                own_set(state, *e, cat);
            }
        }
        Instr::Retain { obj, .. } => {
            own_set(state, *obj, OwnCat::SafeMix);
        }
        Instr::Release { obj, .. } | Instr::ReleaseAs { obj, .. } => {
            own_set(state, *obj, OwnCat::Null);
        }
        Instr::ArrayPush { .. }
        | Instr::ArraySet { .. }
        | Instr::SetField { .. }
        | Instr::SetFieldByName { .. }
        | Instr::StaticStore { .. } | Instr::TlsStore { .. }
        | Instr::PtrStore { .. }
        | Instr::GenRefInvalidate { .. }
        | Instr::ReleaseField { .. }
        | Instr::Assert { .. }
        | Instr::Panic { .. }
        | Instr::Defer { .. }
        | Instr::RunDefers { .. }
        | Instr::PoolParallelFor { .. }
        | Instr::PoolJoin { .. }
        | Instr::PoolShutdown { .. } => {}
        _ => {
            let mut dsts = Vec::new();
            crate::opt::instr_dsts(ins, &mut dsts);
            if let Instr::PoolSubmit { dst, .. } = ins {
                dsts.push(*dst);
            }
            for d in dsts {
                own_set(state, d, OwnCat::Unsafe);
            }
        }
    }
    let mut dsts = Vec::new();
    crate::opt::instr_dsts(ins, &mut dsts);
    if let Instr::Call(call) = ins {
        if let Some(e) = &call.err {
            dsts.push(*e);
        }
    }
    if let Instr::PoolSubmit { dst, .. } = ins {
        dsts.push(*dst);
    }
    if let Instr::Retain { obj, .. } | Instr::Release { obj, .. } | Instr::ReleaseAs { obj, .. } = ins {
        dsts.push(*obj);
    }
    if let Instr::Copy { dst, src, .. } | Instr::Cast { dst, src, .. } = ins {
        dsts.push(*dst);
        dsts.push(*src);
    }
    for d in dsts {
        own_force(state, forced, d);
    }
    let _ = ty;
}

fn own_read_before_def(func: &Function, from_bi: usize, from_ii: usize, src: Local) -> bool {
    let nblocks = func.blocks.len();
    let mut visited: Vec<BTreeSet<usize>> = vec![BTreeSet::new(); nblocks];
    let mut stack: Vec<(usize, usize)> = vec![(from_bi, from_ii + 1)];
    let mut reads_buf: Vec<Local> = Vec::new();
    let mut dsts_buf: Vec<Local> = Vec::new();
    while let Some((bi, start)) = stack.pop() {
        if bi >= nblocks || !visited[bi].insert(start) {
            continue;
        }
        let block = &func.blocks[bi];
        let mut stopped = false;
        for ins in block.instrs.iter().skip(start) {
            reads_buf.clear();
            crate::opt::instr_reads(ins, &mut reads_buf);
            if reads_buf.contains(&src) {
                return true;
            }
            dsts_buf.clear();
            crate::opt::instr_dsts(ins, &mut dsts_buf);
            if let Instr::Call(call) = ins {
                if let Some(e) = &call.err {
                    dsts_buf.push(*e);
                }
            }
            if let Instr::PoolSubmit { dst, .. } = ins {
                dsts_buf.push(*dst);
            }
            if dsts_buf.contains(&src) {
                stopped = true;
                break;
            }
        }
        if stopped {
            continue;
        }
        reads_buf.clear();
        term_reads(&block.term, &mut reads_buf);
        if reads_buf.contains(&src) {
            return true;
        }
        if matches!(block.term, Terminator::BrErr { catch_bind, .. } if catch_bind == src) {
            continue;
        }
        if matches!(block.term, Terminator::Throw { catch: Some((_, bind, _)), .. } if bind == src) {
            continue;
        }
        let mut succs: Vec<BlockId> = Vec::new();
        term_successors_into(&block.term, &mut succs);
        for s in succs {
            stack.push((s, 0));
        }
    }
    false
}

fn escaping_locals(func: &Function, nlocals: usize) -> Vec<bool> {
    let mut escaping = vec![false; nlocals];
    let mut mark = |l: Local, escaping: &mut Vec<bool>| {
        if (l as usize) < nlocals {
            escaping[l as usize] = true;
        }
    };
    let mut reads_buf: Vec<Local> = Vec::new();
    for block in &func.blocks {
        match &block.term {
            Terminator::Ret(vals) => {
                for v in vals {
                    mark(*v, &mut escaping);
                }
            }
            Terminator::Throw { src, .. } => mark(*src, &mut escaping),
            _ => {}
        }
        crate::instr::walk_instrs(&block.instrs, &mut |ins| {
            match ins {
                Instr::Copy { src, .. }
                | Instr::Cast { src, .. }
                | Instr::GetField { obj: src, .. }
                | Instr::GetFieldByName { obj: src, .. }
                | Instr::ReleaseField { obj: src, .. } => {}
                Instr::SetField { value, .. } | Instr::SetFieldByName { value, .. } => {
                    mark(*value, &mut escaping);
                }
                Instr::ThreadSpawn { closure, .. } => {
                    if let Some(c) = closure {
                        mark(*c, &mut escaping);
                    }
                }
                Instr::PoolSubmit { closure, .. } | Instr::PoolParallelFor { closure, .. } => {
                    if let Some(c) = closure {
                        mark(*c, &mut escaping);
                    }
                }
                _ => {
                    reads_buf.clear();
                    crate::opt::instr_reads(ins, &mut reads_buf);
                    for l in reads_buf.drain(..) {
                        mark(l, &mut escaping);
                    }
                }
            }
        });
    }
    escaping
}

pub fn release_old_sites(
    module: &Module,
    func: &Function,
    stack: &[bool],
    exit_slot_from: usize,
) -> (
    BTreeMap<(usize, usize, Local), bool>,
    BTreeMap<(usize, usize), bool>,
    BTreeMap<usize, bool>,
    BTreeSet<Local>,
    BTreeMap<usize, BTreeSet<Local>>,
    BTreeSet<Local>,
) {
    let empty = (
        BTreeMap::new(),
        BTreeMap::new(),
        BTreeMap::new(),
        BTreeSet::new(),
        BTreeMap::new(),
        BTreeSet::new(),
    );
    let nblocks = func.blocks.len();
    let nlocals = func.locals.len();
    if nblocks == 0 || nlocals == 0 {
        return empty;
    }
    let mut forced: Vec<bool> = vec![false; nlocals];
    for (i, on) in forced.iter_mut().enumerate() {
        *on = i < func.params.len() || stack.get(i).copied().unwrap_or(false);
    }
    let stack_forced: Vec<bool> = forced.clone();
    let mut reads_buf: Vec<Local> = Vec::new();
    for block in &func.blocks {
        for ins in &block.instrs {
            if let Instr::Defer { body, .. } = ins {
                crate::instr::walk_instrs(body, &mut |nested| {
                    crate::opt::instr_dsts(nested, &mut reads_buf);
                    match nested {
                        Instr::Release { obj, .. } | Instr::ReleaseAs { obj, .. } => {
                            reads_buf.push(*obj);
                        }
                        Instr::Call(call) => {
                            if let Some(e) = &call.err {
                                reads_buf.push(*e);
                            }
                        }
                        _ => {}
                    }
                });
                for l in reads_buf.drain(..) {
                    if (l as usize) < nlocals {
                        forced[l as usize] = true;
                    }
                }
            }
        }
    }
    let mut fresh: BTreeMap<usize, bool> = BTreeMap::new();
    {
        let mut memo: BTreeMap<usize, bool> = BTreeMap::new();
        let mut targets: Vec<usize> = Vec::new();
        for block in &func.blocks {
            crate::instr::walk_instrs(&block.instrs, &mut |ins| {
                if let Instr::Call(call) = ins {
                    let id = match &call.target {
                        CallTarget::Fn(id) => Some(*id),
                        CallTarget::Method { method, .. } => Some(*method),
                        _ => None,
                    };
                    if let Some(id) = id {
                        if !targets.contains(&id) {
                            targets.push(id);
                        }
                    }
                }
            });
        }
        for id in targets {
            let v = own_returns_fresh_or_null(&module.functions, id, &mut memo, &mut Vec::new());
            fresh.insert(id, v);
        }
    }
    let in_enum_dtor = func.name.starts_with("__enum_dtor_");
    let entry_cat: Vec<OwnCat> = (0..nlocals)
        .map(|i| {
            if forced[i] || !own_heap_ty(func, i as Local) {
                OwnCat::Unsafe
            } else {
                OwnCat::Null
            }
        })
        .collect();
    let mut preds: Vec<Vec<usize>> = vec![Vec::new(); nblocks];
    let mut succs: Vec<Vec<BlockId>> = vec![Vec::new(); nblocks];
    for (i, block) in func.blocks.iter().enumerate() {
        term_successors_into(&block.term, &mut succs[i]);
        for s in &succs[i] {
            if *s < nblocks {
                preds[*s].push(i);
            }
        }
    }
    let escaping = escaping_locals(func, nlocals);
    let mut later: BTreeMap<(usize, usize), bool> = BTreeMap::new();
    for (bi, block) in func.blocks.iter().enumerate() {
        for (ii, ins) in block.instrs.iter().enumerate() {
            let src = match ins {
                Instr::Copy { dst, src, .. } | Instr::Cast { dst, src, .. } if dst != src => *src,
                _ => continue,
            };
            later.insert((bi, ii), own_read_before_def(func, bi, ii, src));
        }
    }
    let transfer_block = |state_in: &[OwnCat], bi: usize| -> Vec<OwnCat> {
        let mut state = state_in.to_vec();
        for (ii, ins) in func.blocks[bi].instrs.iter().enumerate() {
            own_transfer(func, &fresh, in_enum_dtor, &stack_forced, exit_slot_from, (bi, ii), &later, &escaping, &mut state, ins);
        }
        state
    };
    let edge_out = |from: usize, to: usize, out: &mut Vec<OwnCat>| {
        match &func.blocks[from].term {
            Terminator::BrErr {
                catch_bb,
                catch_bind,
                next_bb,
                ..
            } => {
                if to == *catch_bb {
                    own_set(out, *catch_bind, OwnCat::SafeMix);
                    own_force(out, &forced, *catch_bind);
                } else if to == *next_bb {
                    own_set(out, *catch_bind, OwnCat::Null);
                    own_force(out, &forced, *catch_bind);
                }
            }
            Terminator::Throw {
                catch: Some((bb, bind, _)),
                ..
            } => {
                if to == *bb {
                    own_set(out, *bind, OwnCat::SafeMix);
                    own_force(out, &forced, *bind);
                }
            }
            _ => {}
        }
    };
    let mut in_cats: Vec<Vec<OwnCat>> = vec![vec![OwnCat::Top; nlocals]; nblocks];
    let mut order = crate::opt::rpo_order(func);
    for i in 0..nblocks {
        if !order.contains(&i) {
            order.push(i);
        }
    }
    let cap = 2 * nblocks + 16;
    let converged = 'outer: {
        for _ in 0..cap {
            let mut changed = false;
            for &bi in &order {
                let mut new_in: Vec<OwnCat> = if bi == 0 {
                    entry_cat.clone()
                } else {
                    vec![OwnCat::Top; nlocals]
                };
                for &p in &preds[bi] {
                    let mut out = transfer_block(&in_cats[p], p);
                    edge_out(p, bi, &mut out);
                    for i in 0..nlocals {
                        new_in[i] = own_meet(new_in[i], out[i]);
                    }
                }
                if new_in != in_cats[bi] {
                    in_cats[bi] = new_in;
                    changed = true;
                }
            }
            if !changed {
                break 'outer true;
            }
        }
        false
    };
    if !converged {
        return empty;
    }
    let mut ret_safe: BTreeMap<usize, BTreeSet<Local>> = BTreeMap::new();
    let mut ever_union: BTreeSet<Local> = BTreeSet::new();
    let mut any_str: BTreeSet<Local> = BTreeSet::new();
    for block in &func.blocks {
        for ins in &block.instrs {
            match ins {
                Instr::Call(call)
                    if matches!(&call.target, CallTarget::Builtin(n) if &**n == "__rnx_array_pop") =>
                {
                    if let (Some(d), Some(a)) = (call.dsts.first(), call.args.first()) {
                        if matches!(func.locals.get(*d as usize), Some(LirType::Any))
                            && matches!(func.locals.get(*a as usize), Some(LirType::Array(inner)) if matches!(inner.as_ref(), LirType::Str))
                        {
                            any_str.insert(*d);
                        }
                    }
                }
                Instr::ArrayPop { dst, arr, .. } => {
                    if matches!(func.locals.get(*dst as usize), Some(LirType::Any))
                        && matches!(func.locals.get(*arr as usize), Some(LirType::Array(inner)) if matches!(inner.as_ref(), LirType::Str))
                    {
                        any_str.insert(*dst);
                    }
                }
                _ => {}
            }
        }
    }
    let mut sites: BTreeMap<(usize, usize, Local), bool> = BTreeMap::new();
    let mut retains: BTreeMap<(usize, usize), bool> = BTreeMap::new();
    let mut dsts: Vec<Local> = Vec::new();
    for bi in 0..nblocks {
        let mut state = in_cats[bi].clone();
        for (ii, ins) in func.blocks[bi].instrs.iter().enumerate() {
            dsts.clear();
            crate::opt::instr_dsts(ins, &mut dsts);
            if let Instr::Call(call) = ins {
                if let Some(e) = &call.err {
                    dsts.push(*e);
                }
            }
            if let Instr::PoolSubmit { dst, .. } = ins {
                dsts.push(*dst);
            }
            for d in &dsts {
                if own_heap_ty(func, *d) {
                    let cat = state.get(*d as usize).copied().unwrap_or(OwnCat::Unsafe);
                    let safe = matches!(cat, OwnCat::Owned | OwnCat::SafeMix);
                    sites.insert((bi, ii, *d), safe);
                }
            }
            match ins {
                Instr::Copy { dst, src, .. } if dst != src && (*dst as usize) >= exit_slot_from => {
                    retains.insert((bi, ii), false);
                }
                Instr::Copy { dst, src, .. } if dst != src => {
                    if own_ty(func, *dst, true)
                        && own_ty(func, *src, true)
                        && !stack.get(*src as usize).copied().unwrap_or(false)
                        && !stack.get(*dst as usize).copied().unwrap_or(false)
                    {
                        let c = state.get(*src as usize).copied().unwrap_or(OwnCat::Unsafe);
                        let param_alias = (*dst as usize) < func.params.len()
                        || (*src == 0 && !escaping.get(*dst as usize).copied().unwrap_or(true));
                        let retained = !param_alias
                            && (c == OwnCat::Unsafe || later.get(&(bi, ii)).copied().unwrap_or(false));
                        retains.insert((bi, ii), retained);
                    }
                }
                Instr::Cast { dst, src, .. } if dst != src => {
                    if own_ty(func, *dst, false)
                        && !stack.get(*src as usize).copied().unwrap_or(false)
                        && !stack.get(*dst as usize).copied().unwrap_or(false)
                    {
                        let c = state.get(*src as usize).copied().unwrap_or(OwnCat::Unsafe);
                        let param_alias = (*dst as usize) < func.params.len()
                        || (*src == 0 && !escaping.get(*dst as usize).copied().unwrap_or(true));
                        let retained = !param_alias
                            && (c == OwnCat::Unsafe || later.get(&(bi, ii)).copied().unwrap_or(false));
                        retains.insert((bi, ii), retained);
                    }
                }
                _ => {}
            }
            own_transfer(func, &fresh, in_enum_dtor, &stack_forced, exit_slot_from, (bi, ii), &later, &escaping, &mut state, ins);
            for d in &dsts {
                if own_heap_ty(func, *d)
                    && matches!(
                        state.get(*d as usize).copied().unwrap_or(OwnCat::Unsafe),
                        OwnCat::Owned | OwnCat::SafeMix
                    )
                {
                    ever_union.insert(*d);
                }
            }
        }
        match &func.blocks[bi].term {
            Terminator::BrErr { catch_bind, .. } => {
                if own_heap_ty(func, *catch_bind) {
                    ever_union.insert(*catch_bind);
                }
            }
            Terminator::Throw {
                catch: Some((_, bind, _)),
                ..
            } => {
                if own_heap_ty(func, *bind) {
                    ever_union.insert(*bind);
                }
            }
            _ => {}
        }
        if let Terminator::Ret(vals) = &func.blocks[bi].term {
            let mut set: BTreeSet<Local> = BTreeSet::new();
            for l in 0..nlocals {
                if own_heap_ty(func, l as Local)
                    && matches!(
                        state.get(l).copied().unwrap_or(OwnCat::Unsafe),
                        OwnCat::Owned | OwnCat::SafeMix
                    )
                    && !vals.contains(&(l as Local))
                {
                    set.insert(l as Local);
                }
            }
            ret_safe.insert(bi, set);
        }
    }
    (sites, retains, fresh, any_str, ret_safe, ever_union)
}
