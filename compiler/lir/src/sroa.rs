use crate::instr::*;
use crate::opt::{instr_dst, instr_reads, term_reads};
use std::collections::{BTreeMap, BTreeSet};

fn is_scalar_field(ty: &LirType) -> bool {
    matches!(
        ty,
        LirType::I64 | LirType::U64 | LirType::I8 | LirType::F64(_) | LirType::Bool | LirType::Null
    )
}

fn zero_lit(ty: &LirType) -> Option<Lit> {
    match ty {
        LirType::I64 | LirType::I8 => Some(Lit::Int(0)),
        LirType::U64 => Some(Lit::UInt(0)),
        LirType::F64(kind) => Some(Lit::Float(0.0, *kind)),
        LirType::Bool => Some(Lit::Bool(false)),
        LirType::Null => Some(Lit::Null),
        _ => None,
    }
}

enum ObjField {
    Index(usize),
    Name(String),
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
        ObjField::Name(name) => desc.field_index.get(name.as_str()).copied(),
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

fn union_alias(alias: &mut BTreeMap<Local, Local>, a: Local, b: Local) {
    let ra = find_root(alias, a);
    let rb = find_root(alias, b);
    if ra != rb {
        alias.insert(ra, rb);
    }
}

fn find_root(alias: &BTreeMap<Local, Local>, mut x: Local) -> Local {
    while let Some(p) = alias.get(&x) {
        if *p == x {
            break;
        }
        x = *p;
    }
    x
}

fn collect_aliases(func: &Function) -> BTreeMap<Local, Local> {
    let mut alias: BTreeMap<Local, Local> = BTreeMap::new();
    let mut copies: Vec<(Local, Local)> = Vec::new();
    for block in &func.blocks {
        for ins in &block.instrs {
            if let Instr::Copy { dst, src, .. } | Instr::Cast { dst, src, .. } = ins {
                copies.push((*dst, *src));
            }
            if let Instr::Defer { body, .. } = ins {
                for nested in body {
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
    if let Instr::Call { err, .. } = ins {
        if let Some(e) = err {
            out.push(*e);
        }
    }
    if let Instr::Defer { body, .. } = ins {
        for nested in body {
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
    alias: BTreeMap<Local, Local>,
    groups: BTreeMap<Local, BTreeSet<Local>>,
    defs: BTreeMap<Local, Vec<DefKind>>,
    instr_facts: Vec<Vec<InstrFact>>,
    term_bad: Vec<Vec<Local>>,
    defer_access_roots: BTreeSet<Local>,
    affected: BTreeMap<Local, BTreeSet<usize>>,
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
    alias: &BTreeMap<Local, Local>,
    defs: &mut BTreeMap<Local, Vec<DefKind>>,
    top: bool,
) {
    match ins {
        Instr::StackAlloc { dst, .. } => {
            defs.entry(*dst).or_default().push(DefKind::Alloc);
        }
        Instr::Copy { dst, src, .. } => {
            let kind = if top && find_root(alias, *dst) == find_root(alias, *src) {
                DefKind::AliasCopy
            } else {
                DefKind::Other
            };
            defs.entry(*dst).or_default().push(kind);
        }
        Instr::Call { dsts, err, .. } => {
            for d in dsts {
                defs.entry(*d).or_default().push(DefKind::Other);
            }
            if let Some(e) = err {
                defs.entry(*e).or_default().push(DefKind::Other);
            }
        }
        _ => {
            if let Some(dst) = instr_dst(ins) {
                defs.entry(dst).or_default().push(DefKind::Other);
            }
        }
    }
}

fn collect_sroa_facts(func: &Function) -> SroaFacts {
    let alias = collect_aliases(func);
    let mut groups: BTreeMap<Local, BTreeSet<Local>> = BTreeMap::new();
    let mut defs: BTreeMap<Local, Vec<DefKind>> = BTreeMap::new();
    let mut instr_facts: Vec<Vec<InstrFact>> = Vec::with_capacity(func.blocks.len());
    let mut term_bad: Vec<Vec<Local>> = Vec::with_capacity(func.blocks.len());
    let mut defer_access_roots: BTreeSet<Local> = BTreeSet::new();
    let mut affected: BTreeMap<Local, BTreeSet<usize>> = BTreeMap::new();
    let mut tmp: Vec<Local> = Vec::new();
    for (bi, block) in func.blocks.iter().enumerate() {
        let mut facts: Vec<InstrFact> = Vec::with_capacity(block.instrs.len());
        for ins in &block.instrs {
            facts.push(fact_of(ins));
            record_def_once(ins, &alias, &mut defs, true);
            if let Instr::StackAlloc { dst, .. } = ins {
                affected
                    .entry(find_root(&alias, *dst))
                    .or_default()
                    .insert(bi);
            }
            if let Some((obj, _)) = access_field(ins) {
                affected
                    .entry(find_root(&alias, obj))
                    .or_default()
                    .insert(bi);
            }
            tmp.clear();
            mentioned(ins, &mut tmp);
            for l in tmp.drain(..) {
                groups.entry(find_root(&alias, l)).or_default().insert(l);
            }
            if let Instr::Defer { body, .. } = ins {
                for nested in body {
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
            groups.entry(find_root(&alias, l)).or_default().insert(l);
        }
        if let Terminator::BrErr { catch_bind, .. } = &block.term {
            groups
                .entry(find_root(&alias, *catch_bind))
                .or_default()
                .insert(*catch_bind);
            defs.entry(*catch_bind).or_default().push(DefKind::Other);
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
    let mut group: BTreeSet<Local> = facts.groups.get(&root).cloned().unwrap_or_default();
    group.insert(alloc);
    let mut defs_ok = true;
    for member in &group {
        match facts.defs.get(member).map(|v| v.as_slice()) {
            Some([DefKind::Alloc]) if *member == alloc => {}
            Some([DefKind::Alloc, rest @ ..])
                if *member == alloc && rest.iter().all(|k| *k == DefKind::AliasCopy) => {}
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
                InstrFact::RetainRelease(obj) => !group.contains(obj),
                InstrFact::Access { obj, field, value } => {
                    if group.contains(obj) {
                        field_of(classes, class, field).is_some()
                    } else if let Some(v) = value {
                        !group.contains(v)
                    } else {
                        true
                    }
                }
                InstrFact::Generic(locals) => !locals.iter().any(|l| group.contains(l)),
            };
            if !ok {
                return false;
            }
        }
    }
    for bad in &facts.term_bad {
        if bad.iter().any(|l| group.contains(l)) {
            return false;
        }
    }
    if facts.defer_access_roots.contains(&root) {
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
    let affected: Vec<usize> = facts
        .affected
        .get(&root)
        .map(|s| s.iter().copied().collect())
        .unwrap_or_default();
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
                } if group.contains(obj) => match field_locals.get(*field).copied().flatten() {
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
                } if group.contains(obj) => {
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
                } if group.contains(obj) => match field_locals.get(*field).copied().flatten() {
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
                } if group.contains(obj) => {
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
            name: "C".to_string(),
            type_params: Vec::new(),
            is_struct: false,
            fields: vec![
                FieldDesc {
                    name: "x".to_string(),
                    ty: LirType::I64,
                    private: false,
                    owner: "C".to_string(),
                },
                FieldDesc {
                    name: "y".to_string(),
                    ty: LirType::I64,
                    private: false,
                    owner: "C".to_string(),
                },
            ],
            field_index: BTreeMap::from([("x".to_string(), 0), ("y".to_string(), 1)]),
            methods: BTreeMap::new(),
            deinit: None,
            dtor: None,
            ifaces: Vec::new(),
            parent: None,
        });
        module.functions.push(Function {
            name: "Main".to_string(),
            params: Vec::new(),
            sig_params: Vec::new(),
            ret: LirType::I64,
            throws: false,
            is_unsafe: false,
            method_self: false,
            is_pub: false,
            is_closure: false,
            locals: vec![LirType::Obj("C".to_string()), LirType::I64, LirType::I64],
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
                        field: "x".to_string(),
                        value: 1,
                    },
                    Instr::GetFieldByName {
                        span: UNKNOWN_SPAN,
                        dst: 2,
                        obj: 0,
                        field: "x".to_string(),
                    },
                ],
                term: Terminator::Ret(vec![2]),
            }],
        });
        module.fn_index.insert("Main".to_string(), 0);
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
        module.functions[0].blocks[0].instrs.push(Instr::Call {
            span: UNKNOWN_SPAN,
            dsts: vec![],
            err: None,
            target: CallTarget::Builtin("__rnx_io_pretty".to_string()),
            args: vec![0],
        });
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
        module.classes[0].fields[0].ty = LirType::Obj("D".to_string());
        module.classes[0].fields[1].ty = LirType::Obj("D".to_string());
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
            name: "r".to_string(),
            ty: LirType::Obj("D".to_string()),
            private: false,
            owner: "C".to_string(),
        });
        module.classes[0].field_index.insert("r".to_string(), 2);
        module.functions[0].blocks[0]
            .instrs
            .push(Instr::SetFieldByName {
                span: UNKNOWN_SPAN,
                obj: 0,
                field: "y".to_string(),
                value: 1,
            });
        module.functions[0].blocks[0]
            .instrs
            .push(Instr::SetFieldByName {
                span: UNKNOWN_SPAN,
                obj: 0,
                field: "r".to_string(),
                value: 1,
            });
        module.functions[0].blocks[0]
            .instrs
            .push(Instr::GetFieldByName {
                span: UNKNOWN_SPAN,
                dst: 2,
                obj: 0,
                field: "r".to_string(),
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
                .any(|i| { matches!(i, Instr::SetFieldByName { field, ..} if field == "r") })
        );
        assert!(
            f.blocks
                .iter()
                .flat_map(|b| b.instrs.iter())
                .any(|i| { matches!(i, Instr::GetFieldByName { field, ..} if field == "r") })
        );
        assert!(!f.blocks.iter().flat_map(|b| b.instrs.iter()).any(|i| {
            matches!(i, Instr::SetFieldByName { field, ..} if field == "x" || field == "y")
        }));
        assert!(
            !f.blocks
                .iter()
                .flat_map(|b| b.instrs.iter())
                .any(|i| { matches!(i, Instr::GetFieldByName { field, ..} if field == "x") })
        );
        assert!(
            f.blocks
                .iter()
                .flat_map(|b| b.instrs.iter())
                .any(|i| { matches!(i, Instr::Copy { .. }) })
        );
    }
}
