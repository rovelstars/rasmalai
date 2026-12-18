use crate::instr::*;
use crate::opt::{instr_dst, instr_reads, term_reads};
use std::collections::BTreeSet;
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


fn is_scalar_field(ty: &LirType) -> bool {
    matches!(
        ty,
        LirType::I64 | LirType::U64 | LirType::I8 | LirType::F64(_) | LirType::F32(_) | LirType::Bool | LirType::Null
    )
}

fn zero_lit(ty: &LirType) -> Option<Lit> {
    match ty {
        LirType::I64 | LirType::I8 => Some(Lit::Int(0)),
        LirType::U64 => Some(Lit::UInt(0)),
        LirType::F64(kind) | LirType::F32(kind) => Some(Lit::Float(0.0, *kind)),
        LirType::Bool => Some(Lit::Bool(false)),
        LirType::Null => Some(Lit::Null),
        _ => None,
    }
}

enum ObjField {
    Index(usize),
    Name(Arc<str>),
}

fn field_of(classes: &[ClassDesc], class: usize, field: &ObjField) -> Option<usize> {
    let desc = classes.get(class)?;
    match field {
        ObjField::Index(i) => {
            if *i < desc.fields.len() {
                Some(*i)
            } else {
                None
            }
        }
        ObjField::Name(name) => desc.field_index.get(&**name).copied(),
    }
}

fn access_field(ins: &Instr) -> Option<(Local, ObjField)> {
    match ins {
        Instr::GetField { obj, field, .. } => Some((*obj, ObjField::Index(*field))),
        Instr::GetFieldByName { obj, field, .. } => Some((*obj, ObjField::Name(field.clone()))),
        Instr::SetField { obj, field, .. } => Some((*obj, ObjField::Index(*field))),
        Instr::SetFieldByName { obj, field, .. } => Some((*obj, ObjField::Name(field.clone()))),
        _ => None,
    }
}

fn union_alias(alias: &mut Vec<Option<Local>>, a: Local, b: Local) {
    let ra = find_root(alias, a);
    let rb = find_root(alias, b);
    if ra != rb {
        vec_insert(alias, ra, rb);
    }
}

fn find_root(alias: &[Option<Local>], mut x: Local) -> Local {
    while let Some(p) = vec_get(alias, x) {
        if *p == x {
            break;
        }
        x = *p;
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

fn mentioned(ins: &Instr, out: &mut Vec<Local>) {
    let mut tmp: Vec<Local> = Vec::new();
    crate::opt::instr_dsts(ins, &mut tmp);
    out.extend(tmp.iter().copied());
    tmp.clear();
    instr_reads(ins, &mut tmp);
    out.extend(tmp.iter().copied());
    if let Instr::Call(call) = ins { let err = &call.err; 
        if let Some(e) = err {
            out.push(*e);
        }
    }
    if let Instr::Defer { body, .. } = ins {
        for nested in body.iter() {
            if let Some(dst) = instr_dst(nested) {
                out.push(dst);
            }
            let mut tmp: Vec<Local> = Vec::new();
            instr_reads(nested, &mut tmp);
            out.extend(tmp.iter().copied());
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum DefKind {
    Alloc,
    AliasCopy,
    Other,
}

enum InstrFact {
    AlwaysOk,
    RetainRelease(Local),
    Access {
        obj: Local,
        field: ObjField,
        value: Option<Local>,
    },
    Generic(Vec<Local>),
}

struct SroaFacts {
    alias: Vec<Option<Local>>,
    groups: Vec<Option<LocalSet>>,
    defs: Vec<Option<Vec<DefKind>>>,
    instr_facts: Vec<Vec<InstrFact>>,
    term_bad: Vec<Vec<Local>>,
    defer_access_roots: LocalSet,
    affected: Vec<Option<Vec<usize>>>,
}

fn fact_of(ins: &Instr) -> InstrFact {
    match ins {
        Instr::StackAlloc { .. } | Instr::Copy { .. } => InstrFact::AlwaysOk,
        Instr::Retain { obj, .. } | Instr::Release { obj, .. } => InstrFact::RetainRelease(*obj),
        _ => match access_field(ins) {
            Some((obj, field)) => {
                let value = match ins {
                    Instr::SetField { value, .. } | Instr::SetFieldByName { value, .. } => {
                        Some(*value)
                    }
                    _ => None,
                };
                InstrFact::Access { obj, field, value }
            }
            None => {
                let mut locals: Vec<Local> = Vec::new();
                mentioned(ins, &mut locals);
                InstrFact::Generic(locals)
            }
        },
    }
}

fn record_def_once(
    ins: &Instr,
    alias: &[Option<Local>],
    defs: &mut Vec<Option<Vec<DefKind>>>,
    top: bool,
) {
    match ins {
        Instr::StackAlloc { dst, .. } => {
            vec_entry(defs, *dst).push(DefKind::Alloc);
        }
        Instr::Copy { dst, src, .. } => {
            let kind = if top && find_root(alias, *dst) == find_root(alias, *src) {
                DefKind::AliasCopy
            } else {
                DefKind::Other
            };
            vec_entry(defs, *dst).push(kind);
        }
        Instr::Call(call) => { let dsts = &call.dsts; let err = &call.err; 
            for d in dsts {
                vec_entry(defs, *d).push(DefKind::Other);
            }
            if let Some(e) = err {
                vec_entry(defs, *e).push(DefKind::Other);
            }
        }
        _ => {
            if let Some(dst) = instr_dst(ins) {
                vec_entry(defs, dst).push(DefKind::Other);
            }
        }
    }
}

fn collect_sroa_facts(func: &Function) -> SroaFacts {
    let alias = collect_aliases(func);
    let mut groups: Vec<Option<LocalSet>> = vec![None; func.locals.len()];
    let mut defs: Vec<Option<Vec<DefKind>>> = vec![None; func.locals.len()];
    let mut instr_facts: Vec<Vec<InstrFact>> = Vec::with_capacity(func.blocks.len());
    let mut term_bad: Vec<Vec<Local>> = Vec::with_capacity(func.blocks.len());
    let mut defer_access_roots: LocalSet = LocalSet::with_capacity(func.locals.len());
    let mut affected: Vec<Option<Vec<usize>>> = vec![None; func.locals.len()];
    let mut tmp: Vec<Local> = Vec::new();
    for (bi, block) in func.blocks.iter().enumerate() {
        let mut facts: Vec<InstrFact> = Vec::with_capacity(block.instrs.len());
        for ins in &block.instrs {
            facts.push(fact_of(ins));
            record_def_once(ins, &alias, &mut defs, true);
            if let Instr::StackAlloc { dst, .. } = ins {
                let v = vec_entry(&mut affected, find_root(&alias, *dst));
                if !v.contains(&bi) {
                    v.push(bi);
                }
            }
            if let Some((obj, _)) = access_field(ins) {
                let v = vec_entry(&mut affected, find_root(&alias, obj));
                if !v.contains(&bi) {
                    v.push(bi);
                }
            }
            tmp.clear();
            mentioned(ins, &mut tmp);
            for l in tmp.drain(..) {
                vec_entry(&mut groups, find_root(&alias, l)).insert(l);
            }
            if let Instr::Defer { body, .. } = ins {
                for nested in body.iter() {
                    record_def_once(nested, &alias, &mut defs, false);
                    if let Some((obj, _)) = access_field(nested) {
                        defer_access_roots.insert(find_root(&alias, obj));
                    }
                }
            }
        }
        instr_facts.push(facts);
        tmp.clear();
        term_reads(&block.term, &mut tmp);
        for l in tmp.drain(..) {
            vec_entry(&mut groups, find_root(&alias, l)).insert(l);
        }
        if let Terminator::BrErr { catch_bind, .. } = &block.term {
            vec_entry(&mut groups, find_root(&alias, *catch_bind)).insert(*catch_bind);
            vec_entry(&mut defs, *catch_bind).push(DefKind::Other);
        }
        let bad: Vec<Local> = match &block.term {
            Terminator::Ret(v) => v.clone(),
            Terminator::Throw { src, .. } => vec![*src],
            Terminator::Rethrow { err, .. } => vec![*err],
            Terminator::BrErr {
                err, catch_bind, ..
            } => vec![*err, *catch_bind],
            _ => Vec::new(),
        };
        term_bad.push(bad);
    }
    SroaFacts {
        alias,
        groups,
        defs,
        instr_facts,
        term_bad,
        defer_access_roots,
        affected,
    }
}

pub fn sroa_blocked_classes(module: &Module) -> BTreeSet<usize> {
    let mut blocked: BTreeSet<usize> = BTreeSet::new();
    for (ci, class) in module.classes.iter().enumerate() {
        if class.deinit.is_some()
            || class
                .dtor
                .is_some_and(|id| !crate::escape::is_trivial_dtor(&module.functions, id))
        {
            blocked.insert(ci);
        }
    }
    blocked
}

pub fn scalar_replace_aggregates(module: &mut Module, fi: usize) -> bool {
    let blocked = sroa_blocked_classes(module);
    scalar_replace_aggregates_p(&module.classes, &blocked, &mut module.functions[fi])
}

pub fn scalar_replace_aggregates_p(
    classes: &[ClassDesc],
    blocked: &BTreeSet<usize>,
    func: &mut Function,
) -> bool {
    let mut candidates: Vec<(Local, usize)> = Vec::new();
    for block in &func.blocks {
        for ins in &block.instrs {
            if let Instr::StackAlloc { dst, class, .. } = ins {
                candidates.push((*dst, *class));
            }
        }
    }
    // Facts are computed once from the pre-rewrite function. Rewriting one
    // candidate only removes its own accesses and alloc and inserts copies
    // and consts that mention fresh field locals, so a fact from the
    // original function can only stay disqualifying for another candidate
    // where the per-candidate recompute would have qualified it (a set
    // field on the rewritten object stops disqualifying the value's group
    // once it becomes a copy). It never qualifies a candidate that the
    // recompute would disqualify, so the batch result is a subset of the
    // sequential result and every rewrite applied is one the sequential
    // pass would also have applied.
    let facts = collect_sroa_facts(func);
    let mut changed = false;
    for (alloc, class) in candidates {
        if scalar_replace_one(classes, blocked, func, &facts, alloc, class) {
            changed = true;
        }
    }
    changed
}

fn scalar_replace_one(
    classes: &[ClassDesc],
    blocked: &BTreeSet<usize>,
    func: &mut Function,
    facts: &SroaFacts,
    alloc: Local,
    class: usize,
) -> bool {
    if blocked.contains(&class) {
        return false;
    }
    let (field_types, all_scalar) = {
        let desc = match classes.get(class) {
            Some(d) => d,
            None => return false,
        };
        if !desc.fields.iter().any(|f| is_scalar_field(&f.ty)) {
            return false;
        }
        let all_scalar = desc.fields.iter().all(|f| is_scalar_field(&f.ty));
        (
            desc.fields.iter().map(|f| f.ty.clone()).collect::<Vec<_>>(),
            all_scalar,
        )
    };
    let root = find_root(&facts.alias, alloc);
    let mut group: LocalSet = vec_get(&facts.groups, root).cloned().unwrap_or_default();
    group.insert(alloc);
    let mut defs_ok = true;
    for member in &group {
        match vec_get(&facts.defs, member).map(|v| v.as_slice()) {
            Some([DefKind::Alloc]) if member == alloc => {}
            Some([DefKind::Alloc, rest @ ..])
                if member == alloc && rest.iter().all(|k| *k == DefKind::AliasCopy) => {}
            Some([DefKind::AliasCopy]) => {}
            _ => {
                defs_ok = false;
                break;
            }
        }
    }
    if !defs_ok {
        return false;
    }
    for block_facts in &facts.instr_facts {
        for fact in block_facts {
            let ok = match fact {
                InstrFact::AlwaysOk => true,
                InstrFact::RetainRelease(obj) => !group.contains(*obj),
                InstrFact::Access { obj, field, value } => {
                    if group.contains(*obj) {
                        field_of(classes, class, field).is_some()
                    } else if let Some(v) = value {
                        !group.contains(*v)
                    } else {
                        true
                    }
                }
                InstrFact::Generic(locals) => !locals.iter().any(|l| group.contains(*l)),
            };
            if !ok {
                return false;
            }
        }
    }
    for bad in &facts.term_bad {
        if bad.iter().any(|l| group.contains(*l)) {
            return false;
        }
    }
    if facts.defer_access_roots.contains(root) {
        return false;
    }
    let mut field_locals: Vec<Option<Local>> = Vec::with_capacity(field_types.len());
    for ty in &field_types {
        if is_scalar_field(ty) {
            let id = func.locals.len() as Local;
            func.locals.push(ty.clone());
            field_locals.push(Some(id));
        } else {
            field_locals.push(None);
        }
    }
    let affected: Vec<usize> = vec_get(&facts.affected, root).cloned().unwrap_or_default();
    for bi in affected {
        let block = match func.blocks.get_mut(bi) {
            Some(b) => b,
            None => continue,
        };
        for i in (0..block.instrs.len()).rev() {
            enum Act {
                None,
                Remove,
                InsertConsts(Vec<Instr>),
                Replace(Instr),
            }
            let act = match &block.instrs[i] {
                Instr::StackAlloc { span, dst, .. } if *dst == alloc => {
                    if all_scalar {
                        Act::Remove
                    } else {
                        let mut consts: Vec<Instr> = Vec::new();
                        for (idx, ty) in field_types.iter().enumerate() {
                            if let Some(local) = field_locals[idx] {
                                if let Some(lit) = zero_lit(ty) {
                                    consts.push(Instr::Const {
                                        span: *span,
                                        dst: local,
                                        lit,
                                    });
                                }
                            }
                        }
                        Act::InsertConsts(consts)
                    }
                }
                Instr::GetField {
                    span,
                    dst,
                    obj,
                    field,
                } if group.contains(*obj) => match field_locals.get(*field).copied().flatten() {
                    Some(src) => Act::Replace(Instr::Copy {
                        span: *span,
                        dst: *dst,
                        src,
                    }),
                    None => Act::None,
                },
                Instr::GetFieldByName {
                    span,
                    dst,
                    obj,
                    field,
                } if group.contains(*obj) => {
                    let by_name = ObjField::Name(field.clone());
                    match field_of(classes, class, &by_name)
                        .and_then(|idx| field_locals.get(idx).copied().flatten())
                    {
                        Some(src) => Act::Replace(Instr::Copy {
                            span: *span,
                            dst: *dst,
                            src,
                        }),
                        None => Act::None,
                    }
                }
                Instr::SetField {
                    span,
                    obj,
                    field,
                    value,
                } if group.contains(*obj) => match field_locals.get(*field).copied().flatten() {
                    Some(dst) => Act::Replace(Instr::Copy {
                        span: *span,
                        dst,
                        src: *value,
                    }),
                    None => Act::None,
                },
                Instr::SetFieldByName {
                    span,
                    obj,
                    field,
                    value,
                } if group.contains(*obj) => {
                    let by_name = ObjField::Name(field.clone());
                    match field_of(classes, class, &by_name)
                        .and_then(|idx| field_locals.get(idx).copied().flatten())
                    {
                        Some(dst) => Act::Replace(Instr::Copy {
                            span: *span,
                            dst,
                            src: *value,
                        }),
                        None => Act::None,
                    }
                }
                _ => Act::None,
            };
            match act {
                Act::None => {}
                Act::Remove => {
                    block.instrs.remove(i);
                }
                Act::InsertConsts(consts) => {
                    block.instrs.splice(i + 1..i + 1, consts);
                }
                Act::Replace(ins) => {
                    block.instrs[i] = ins;
                }
            }
        }
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_module() -> Module {
        let mut module = Module::default();
        module.classes.push(ClassDesc {
            name: "C".into(),
            type_params: Vec::new(),
            is_struct: false,
            fields: vec![
                FieldDesc {
                    name: "x".into(),
                    ty: LirType::I64,
                    private: false,
                    owner: "C".into(),
                },
                FieldDesc {
                    name: "y".into(),
                    ty: LirType::I64,
                    private: false,
                    owner: "C".into(),
                },
            ],
            field_index: std::collections::BTreeMap::from([("x".into(), 0), ("y".into(), 1)]),
            methods: std::collections::BTreeMap::new(),
            deinit: None,
            dtor: None,
            ifaces: Vec::new(),
            parent: None,
        });
        module.functions.push(Function {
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
            locals: vec![LirType::Obj("C".into()), LirType::I64, LirType::I64],
            blocks: vec![Block {
                instrs: vec![
                    Instr::StackAlloc {
                        span: UNKNOWN_SPAN,
                        dst: 0,
                        class: 0,
                        instance_size: 32,
                    },
                    Instr::Const {
                        span: UNKNOWN_SPAN,
                        dst: 1,
                        lit: Lit::Int(10),
                    },
                    Instr::SetFieldByName {
                        span: UNKNOWN_SPAN,
                        obj: 0,
                        field: "x".into(),
                        value: 1,
                    },
                    Instr::GetFieldByName {
                        span: UNKNOWN_SPAN,
                        dst: 2,
                        obj: 0,
                        field: "x".into(),
                    },
                ],
                term: Terminator::Ret(vec![2]),
            }],
        });
        module.fn_index.insert("Main".into(), 0);
        module
    }

    #[test]
    fn decomposes_field_accesses() {
        let mut module = test_module();
        assert!(scalar_replace_aggregates(&mut module, 0));
        let f = &module.functions[0];
        assert!(
            !f.blocks
                .iter()
                .flat_map(|b| b.instrs.iter())
                .any(|i| { matches!(i, Instr::StackAlloc { .. } | Instr::ObjNew { .. }) })
        );
        assert!(!f.blocks.iter().flat_map(|b| b.instrs.iter()).any(|i| {
            matches!(
                i,
                Instr::GetField { .. }
                    | Instr::GetFieldByName { .. }
                    | Instr::SetField { .. }
                    | Instr::SetFieldByName { .. }
            )
        }));
        assert!(
            f.blocks
                .iter()
                .flat_map(|b| b.instrs.iter())
                .any(|i| { matches!(i, Instr::Copy { .. }) })
        );
    }

    #[test]
    fn disqualifies_on_call_arg() {
        let mut module = test_module();
        module.functions[0].blocks[0].instrs.push(Instr::Call(Box::new(CallData {
            span: UNKNOWN_SPAN,
            dsts: vec![],
            err: None,
            target: CallTarget::Builtin("__rnx_io_pretty".into()),
            args: vec![0],
        })));
        assert!(!scalar_replace_aggregates(&mut module, 0));
        assert!(
            module.functions[0]
                .blocks
                .iter()
                .flat_map(|b| b.instrs.iter())
                .any(|i| matches!(i, Instr::StackAlloc { .. }))
        );
    }

    #[test]
    fn disqualifies_ref_fields() {
        let mut module = test_module();
        module.classes[0].fields[0].ty = LirType::Obj("D".into());
        module.classes[0].fields[1].ty = LirType::Obj("D".into());
        assert!(!scalar_replace_aggregates(&mut module, 0));
    }

    #[test]
    fn decomposes_u64_and_i8_fields() {
        let mut module = test_module();
        module.classes[0].fields[0].ty = LirType::U64;
        module.classes[0].fields[1].ty = LirType::I8;
        module.functions[0].locals[1] = LirType::U64;
        assert!(scalar_replace_aggregates(&mut module, 0));
        let f = &module.functions[0];
        assert!(!f.blocks.iter().flat_map(|b| b.instrs.iter()).any(|i| {
            matches!(
                i,
                Instr::StackAlloc { .. }
                    | Instr::GetFieldByName { .. }
                    | Instr::SetFieldByName { .. }
            )
        }));
    }

    #[test]
    fn splits_scalar_subset_with_ref_field() {
        let mut module = test_module();
        module.classes[0].fields[1].ty = LirType::U64;
        module.classes[0].fields.push(FieldDesc {
            name: "r".into(),
            ty: LirType::Obj("D".into()),
            private: false,
            owner: "C".into(),
        });
        module.classes[0].field_index.insert("r".into(), 2);
        module.functions[0].blocks[0]
            .instrs
            .push(Instr::SetFieldByName {
                span: UNKNOWN_SPAN,
                obj: 0,
                field: "y".into(),
                value: 1,
            });
        module.functions[0].blocks[0]
            .instrs
            .push(Instr::SetFieldByName {
                span: UNKNOWN_SPAN,
                obj: 0,
                field: "r".into(),
                value: 1,
            });
        module.functions[0].blocks[0]
            .instrs
            .push(Instr::GetFieldByName {
                span: UNKNOWN_SPAN,
                dst: 2,
                obj: 0,
                field: "r".into(),
            });
        assert!(scalar_replace_aggregates(&mut module, 0));
        let f = &module.functions[0];
        assert!(
            f.blocks
                .iter()
                .flat_map(|b| b.instrs.iter())
                .any(|i| { matches!(i, Instr::StackAlloc { .. }) })
        );
        assert!(
            f.blocks
                .iter()
                .flat_map(|b| b.instrs.iter())
                .any(|i| { matches!(i, Instr::SetFieldByName { field, ..} if &**field == "r") })
        );
        assert!(
            f.blocks
                .iter()
                .flat_map(|b| b.instrs.iter())
                .any(|i| { matches!(i, Instr::GetFieldByName { field, ..} if &**field == "r") })
        );
        assert!(!f.blocks.iter().flat_map(|b| b.instrs.iter()).any(|i| {
            matches!(i, Instr::SetFieldByName { field, ..} if &**field == "x" || &**field == "y")
        }));
        assert!(
            !f.blocks
                .iter()
                .flat_map(|b| b.instrs.iter())
                .any(|i| { matches!(i, Instr::GetFieldByName { field, ..} if &**field == "x") })
        );
        assert!(
            f.blocks
                .iter()
                .flat_map(|b| b.instrs.iter())
                .any(|i| { matches!(i, Instr::Copy { .. }) })
        );
    }
}
