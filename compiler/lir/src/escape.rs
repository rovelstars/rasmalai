use crate::instr::*;
use crate::opt::{instr_dst, instr_reads, term_reads};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EscapeState {
    NoEscape,
    Escapes,
}

fn union_alias(alias: &mut BTreeMap<Local, Local>, a: Local, b: Local) {
    let ra = find_root(alias, a);
    let rb = find_root(alias, b);
    if ra != rb {
        alias.insert(ra, rb);
    }
}

fn find_root(alias: &mut BTreeMap<Local, Local>, x: Local) -> Local {
    let mut path: Vec<Local> = Vec::new();
    let mut cur = x;
    let root = loop {
        match alias.get(&cur) {
            Some(&p) if p != cur => {
                path.push(cur);
                cur = p;
            }
            _ => break cur,
        }
    };
    for node in path {
        alias.insert(node, root);
    }
    root
}

fn find_root_ref(alias: &BTreeMap<Local, Local>, mut x: Local) -> Local {
    while let Some(&p) = alias.get(&x) {
        if p == x {
            break;
        }
        x = p;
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
            Instr::Call { target, args, .. } => match target {
                CallTarget::Fn(id) => {
                    for (i, a) in args.iter().enumerate() {
                        if member(*a) && !self.param_safe(*id, i) {
                            return true;
                        }
                    }
                    false
                }
                _ => args.iter().any(|a| member(*a)),
            },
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
            | Instr::PtrLoad { .. }
            | Instr::ObjNew { .. }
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
            | Instr::ThreadSpawn { .. }
            | Instr::ThreadJoin { .. }
            | Instr::PoolInit { .. }
            | Instr::PoolSubmit { .. }
            | Instr::PoolParallelFor { .. }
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
            | Instr::Panic { .. } => false,
        }
    }

    fn roots(&mut self, func: &Function) -> BTreeSet<Local> {
        let mut alias = collect_aliases(func);
        let mut out: BTreeSet<Local> = BTreeSet::new();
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
            Instr::Call { target, args, .. } => match target {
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
            },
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
            Instr::Defer { body, .. } => {
                for nested in body {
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
            | Instr::ThreadSpawn { .. }
            | Instr::ThreadJoin { .. }
            | Instr::PoolInit { .. }
            | Instr::PoolSubmit { .. }
            | Instr::PoolParallelFor { .. }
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
            | Instr::Panic { .. } => {}
        }
    }
}

pub fn compute_escape_states(module: &Module, func: &Function) -> BTreeMap<Local, EscapeState> {
    let mut ctx = EscapeCtx {
        module,
        memo: BTreeMap::new(),
        visiting: Vec::new(),
    };
    let roots = ctx.roots(func);
    let mut alias = collect_aliases(func);
    let mut states: BTreeMap<Local, EscapeState> = BTreeMap::new();
    for block in &func.blocks {
        for ins in &block.instrs {
            if let Instr::ObjNew { dst, .. } = ins {
                let state = if roots.contains(&find_root(&mut alias, *dst)) {
                    EscapeState::Escapes
                } else {
                    EscapeState::NoEscape
                };
                states.insert(*dst, state);
            }
        }
    }
    states
}

fn all_locals(func: &Function) -> BTreeSet<Local> {
    let mut out: BTreeSet<Local> = BTreeSet::new();
    let mut tmp: Vec<Local> = Vec::new();
    for block in &func.blocks {
        for ins in &block.instrs {
            if let Some(dst) = instr_dst(ins) {
                out.insert(dst);
            }
            tmp.clear();
            instr_reads(ins, &mut tmp);
            out.extend(tmp.iter().copied());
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

fn real_def_counts(func: &Function) -> BTreeMap<Local, usize> {
    let mut counts: BTreeMap<Local, usize> = BTreeMap::new();
    let bump = |counts: &mut BTreeMap<Local, usize>, local: Local| {
        *counts.entry(local).or_default() += 1;
    };
    for block in &func.blocks {
        for ins in &block.instrs {
            if let Some(dst) = instr_dst(ins) {
                if !is_transparent_def(ins) {
                    bump(&mut counts, dst);
                }
            }
            if let Instr::Call { dsts, err, .. } = ins {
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
                for nested in body {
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
    promotable: BTreeSet<Local>,
    blocked_classes: BTreeSet<usize>,
    group: BTreeSet<Local>,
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
    if states.is_empty() {
        return None;
    }
    let mut alias = collect_aliases(func);
    let universe = all_locals(func);
    let def_counts = real_def_counts(func);
    let mut promotable: BTreeSet<Local> = BTreeSet::new();
    for (local, state) in &states {
        if *state != EscapeState::NoEscape {
            continue;
        }
        if def_counts.get(local).copied().unwrap_or(0) != 1 {
            continue;
        }
        promotable.insert(*local);
    }
    if promotable.is_empty() {
        return None;
    }
    let mut promoted: BTreeSet<Local> = BTreeSet::new();
    for block in &func.blocks {
        for ins in &block.instrs {
            if let Instr::ObjNew { dst, class, .. } = ins {
                if !promotable.contains(dst) || blocked_classes.contains(class) {
                    continue;
                }
                promoted.insert(*dst);
            }
        }
    }
    if promoted.is_empty() {
        return None;
    }
    let promoted_roots: BTreeSet<Local> =
        promoted.iter().map(|l| find_root(&mut alias, *l)).collect();
    let group: BTreeSet<Local> = universe
        .into_iter()
        .filter(|l| promoted_roots.contains(&find_root(&mut alias, *l)))
        .collect();
    Some(EscapePlan {
        promotable,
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
                if !plan.promotable.contains(dst) || plan.blocked_classes.contains(class) {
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
            | Instr::ReleaseAs { obj, .. } => !plan.group.contains(obj),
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

pub fn fresh_array_roots(func: &Function) -> BTreeMap<Local, Local> {
    let mut alias = collect_aliases(func);
    let mut tainted: BTreeSet<Local> = BTreeSet::new();
    let mut has_new: BTreeSet<Local> = BTreeSet::new();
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
    let mut out: BTreeMap<Local, Local> = BTreeMap::new();
    for local in all_locals(func) {
        let root = find_root(&mut alias, local);
        if has_new.contains(&root) && !tainted.contains(&root) {
            out.insert(local, root);
        }
    }
    out
}

fn walk_def(ins: &Instr, note: &mut impl FnMut(Local, bool)) {
    crate::instr::walk_instrs(std::slice::from_ref(ins), &mut |nested| match nested {
        Instr::ArrayNew { dst, .. } => note(*dst, true),
        Instr::Copy { .. } | Instr::Cast { .. } => {}
        Instr::Call { dsts, err, .. } => {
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
            name: "f".to_string(),
            params: Vec::new(),
            sig_params: Vec::new(),
            ret: LirType::I64,
            throws: false,
            is_unsafe: false,
            method_self: false,
            is_pub: false,
            is_closure: false,
            locals: vec![LirType::Obj("C".to_string()); 4],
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
                        obj: 0,
                    },
                    Instr::Release {
                        span: UNKNOWN_SPAN,
                        obj: 1,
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
            name: "C".to_string(),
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
        assert_eq!(states.get(&0), Some(&EscapeState::NoEscape));
    }

    #[test]
    fn escapes_on_return() {
        let mut module = test_module(obj_func());
        module.functions[0].blocks[0].term = Terminator::Ret(vec![0]);
        let states = compute_escape_states(&module, &module.functions[0]);
        assert_eq!(states.get(&0), Some(&EscapeState::Escapes));
    }

    #[test]
    fn escapes_on_call_arg() {
        let mut module = test_module(obj_func());
        module.functions[0].blocks[0].instrs.push(Instr::Call {
            span: UNKNOWN_SPAN,
            dsts: vec![],
            err: None,
            target: CallTarget::Builtin("__rnx_io_pretty".to_string()),
            args: vec![1],
        });
        let states = compute_escape_states(&module, &module.functions[0]);
        assert_eq!(states.get(&0), Some(&EscapeState::Escapes));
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
            .position(|f| f.name == entry)
            .expect("entry");
        (module, fi)
    }

    fn roots_of(src: &str, entry: &str) -> (Vec<LirType>, BTreeMap<Local, Local>) {
        let (module, fi) = lowered_func(src, entry);
        let func = &module.functions[fi];
        (func.locals.clone(), fresh_array_roots(func))
    }

    const FRESH_SRC: &str = "fn F(a: Array<Int>): Int {\n    let b = [1, 2];\n    let c = [3];\n    let d = b;\n    return a[0] + b[0] + c[0] + d[1];\n}\n";

    #[test]
    fn fresh_arrays_get_distinct_roots() {
        let (locals, roots) = roots_of(FRESH_SRC, "F");
        let distinct: BTreeSet<Local> = roots.values().copied().collect();
        assert_eq!(distinct.len(), 2);
        for (local, _) in roots.iter() {
            assert!(
                (*local as usize) >= 1,
                "param local {local} must never be fresh"
            );
            assert!(matches!(locals[*local as usize], LirType::Array(_)));
        }
    }

    #[test]
    fn copy_shares_fresh_root() {
        let (_, roots) = roots_of(FRESH_SRC, "F");
        let mut by_root: BTreeMap<Local, usize> = BTreeMap::new();
        for root in roots.values() {
            *by_root.entry(*root).or_default() += 1;
        }
        assert!(by_root.values().any(|n| *n >= 2), "{by_root:?}");
    }

    #[test]
    fn call_result_array_is_not_fresh() {
        let src = "fn G(x: Array<Int>): Array<Int> {\n    return x;\n}\nfn F(): Int {\n    let b = [1, 2];\n    let c = G(b);\n    return c[0];\n}\n";
        let (module, fi) = lowered_func(src, "F");
        let roots = fresh_array_roots(&module.functions[fi]);
        let distinct: BTreeSet<Local> = roots.values().copied().collect();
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
            .position(|f| f.name == "F")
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
        assert!(roots.is_empty(), "{roots:?}");
    }

    #[test]
    fn params_only_gives_no_roots() {
        let src = "fn F(a: Array<Int>, b: Array<Int>): Int {\n    return a[0] + b[0];\n}\n";
        let (_, roots) = roots_of(src, "F");
        assert!(roots.is_empty(), "{roots:?}");
    }
}
