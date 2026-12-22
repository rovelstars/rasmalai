use crate::instr::*;
use crate::opt::{instr_reads, term_reads};
use diagnostics::{Code, Diagnostic};

pub fn verify(module: &Module) -> Vec<Diagnostic> {
    let mut diags = Vec::new();
    for (fi, f) in module.functions.iter().enumerate() {
        if f.blocks.is_empty() {
            diags.push(Diagnostic::new(
                Code::E108,
                format!("function `{}` has no blocks", f.name),
            ));
            continue;
        }
        for b in f.blocks.iter() {
            for ins in &b.instrs {
                check_instr(module, fi, ins, f.locals.len(), &mut diags);
            }
            check_term(module, f, &b.term, &mut diags);
        }
        check_no_tuple_escape(f, &mut diags);
    }
    diags
}

fn local_ok(n: usize, l: Local, ctx: &str, fname: &str, diags: &mut Vec<Diagnostic>) {
    if (l as usize) >= n {
        diags.push(Diagnostic::new(
            Code::E108,
            format!("local %{l} out of range in {ctx}`{fname}`"),
        ));
    }
}

fn block_ok(f: &Function, bb: BlockId, fname: &str, diags: &mut Vec<Diagnostic>) {
    if bb >= f.blocks.len() {
        diags.push(Diagnostic::new(
            Code::E108,
            format!("block {bb} out of range in terminator in `{fname}` of `{fname}`"),
        ));
    }
}

fn check_instr(
    module: &Module,
    fi: usize,
    ins: &Instr,
    nlocals: usize,
    diags: &mut Vec<Diagnostic>,
) {
    let fname = &module.functions[fi].name;

    match ins {
        Instr::Const { dst, .. } => local_ok(nlocals, *dst, "", fname, diags),
        Instr::Copy { dst, src, .. } => {
            local_ok(nlocals, *dst, "", fname, diags);
            local_ok(nlocals, *src, "", fname, diags);
        }
        Instr::Cast { dst, src, .. } => {
            local_ok(nlocals, *dst, "", fname, diags);
            local_ok(nlocals, *src, "", fname, diags);
        }
        Instr::Arith { dst, lhs, rhs, .. } | Instr::Cmp { dst, lhs, rhs, .. } => {
            local_ok(nlocals, *dst, "", fname, diags);
            local_ok(nlocals, *lhs, "", fname, diags);
            local_ok(nlocals, *rhs, "", fname, diags);
        }
        Instr::Fma { dst, a, b, c, .. } => {
            local_ok(nlocals, *dst, "", fname, diags);
            local_ok(nlocals, *a, "", fname, diags);
            local_ok(nlocals, *b, "", fname, diags);
            local_ok(nlocals, *c, "", fname, diags);
        }
        Instr::Not { dst, src, .. }
        | Instr::Neg { dst, src, .. }
        | Instr::ToStr { dst, src, .. } => {
            local_ok(nlocals, *dst, "", fname, diags);
            local_ok(nlocals, *src, "", fname, diags);
        }
        Instr::Convert { dst, src, .. } => {
            local_ok(nlocals, *dst, "", fname, diags);
            local_ok(nlocals, *src, "", fname, diags);
        }
        Instr::Concat { dst, lhs, rhs, .. } => {
            local_ok(nlocals, *dst, "", fname, diags);
            local_ok(nlocals, *lhs, "", fname, diags);
            local_ok(nlocals, *rhs, "", fname, diags);
        }
        Instr::Range { dst, lo, hi, .. } => {
            local_ok(nlocals, *dst, "", fname, diags);
            local_ok(nlocals, *lo, "", fname, diags);
            local_ok(nlocals, *hi, "", fname, diags);
        }
        Instr::Stride {
            dst, range, step, ..
        } => {
            local_ok(nlocals, *dst, "", fname, diags);
            local_ok(nlocals, *range, "", fname, diags);
            local_ok(nlocals, *step, "", fname, diags);
        }
        Instr::ArrayNew { dst, .. } => local_ok(nlocals, *dst, "", fname, diags),
        Instr::ArrayPush { arr, value, .. } => {
            local_ok(nlocals, *arr, "", fname, diags);
            local_ok(nlocals, *value, "", fname, diags);
        }
        Instr::ArrayPop { dst, arr, .. } => {
            local_ok(nlocals, *dst, "", fname, diags);
            local_ok(nlocals, *arr, "", fname, diags);
        }
        Instr::ArrayLen { dst, arr, .. } => {
            local_ok(nlocals, *dst, "", fname, diags);
            local_ok(nlocals, *arr, "", fname, diags);
        }
        Instr::ArrayGet {
            dst, arr, index, ..
        } => {
            local_ok(nlocals, *dst, "", fname, diags);
            local_ok(nlocals, *arr, "", fname, diags);
            local_ok(nlocals, *index, "", fname, diags);
        }
        Instr::ArraySet {
            arr, index, value, ..
        } => {
            local_ok(nlocals, *arr, "", fname, diags);
            local_ok(nlocals, *index, "", fname, diags);
            local_ok(nlocals, *value, "", fname, diags);
        }
        Instr::EnumNew {
            dst,
            enu,
            variant,
            payload,
            ..
        } => {
            local_ok(nlocals, *dst, "", fname, diags);
            match module.enums.get(*enu) {
                Some(e) if *variant < e.variants.len() => {
                    if payload.len() != e.variants[*variant].payload.len() {
                        diags.push(Diagnostic::new(Code::E108, "enum payload arity mismatch"));
                    }
                }
                _ => diags.push(Diagnostic::new(Code::E108, "enum id out of range")),
            }
            for c in payload {
                local_ok(nlocals, *c, "", fname, diags);
            }
        }
        Instr::EnumPayload { dst, scrut, .. } => {
            local_ok(nlocals, *dst, "", fname, diags);
            local_ok(nlocals, *scrut, "", fname, diags);
        }
        Instr::EnumTag { dst, scrut, .. } => {
            local_ok(nlocals, *dst, "", fname, diags);
            local_ok(nlocals, *scrut, "", fname, diags);
        }
        Instr::Extract { dst, base, .. } => {
            local_ok(nlocals, *dst, "", fname, diags);
            local_ok(nlocals, *base, "", fname, diags);
        }
        Instr::AddrOf { dst, src, .. } => {
            local_ok(nlocals, *dst, "", fname, diags);
            local_ok(nlocals, *src, "", fname, diags);
        }
        Instr::PtrLoad { dst, ptr, .. } => {
            local_ok(nlocals, *dst, "", fname, diags);
            local_ok(nlocals, *ptr, "", fname, diags);
        }
        Instr::PtrStore { ptr, val, .. } => {
            local_ok(nlocals, *ptr, "", fname, diags);
            local_ok(nlocals, *val, "", fname, diags);
        }
        Instr::ObjNew {
            dst,
            class,
            instance_size: size,
            ..
        } => {
            local_ok(nlocals, *dst, "", fname, diags);
            match module.classes.get(*class) {
                None => diags.push(Diagnostic::new(Code::E108, "class id out of range")),
                Some(c) => {
                    if *size != instance_size(c.fields.len()) {
                        diags.push(Diagnostic::new(Code::E108, "instance size mismatch"));
                    }
                }
            }
        }
        Instr::ObjNewArena {
            dst,
            arena,
            class,
            instance_size: size,
            ..
        } => {
            local_ok(nlocals, *dst, "", fname, diags);
            local_ok(nlocals, *arena, "", fname, diags);
            match module.classes.get(*class) {
                None => diags.push(Diagnostic::new(Code::E108, "class id out of range")),
                Some(c) => {
                    if *size != instance_size(c.fields.len()) {
                        diags.push(Diagnostic::new(Code::E108, "instance size mismatch"));
                    }
                }
            }
        }
        Instr::StackAlloc {
            dst,
            class,
            instance_size: size,
            ..
        } => {
            local_ok(nlocals, *dst, "", fname, diags);
            match module.classes.get(*class) {
                None => diags.push(Diagnostic::new(Code::E108, "class id out of range")),
                Some(c) => {
                    if *size != instance_size(c.fields.len()) {
                        diags.push(Diagnostic::new(Code::E108, "instance size mismatch"));
                    }
                }
            }
        }
        Instr::RangeLo { dst, range, .. }
        | Instr::RangeHi { dst, range, .. }
        | Instr::RangeStep { dst, range, .. } => {
            local_ok(nlocals, *dst, "", fname, diags);
            local_ok(nlocals, *range, "", fname, diags);
        }
        Instr::GetField { dst, obj, .. } => {
            local_ok(nlocals, *dst, "", fname, diags);
            local_ok(nlocals, *obj, "", fname, diags);
        }
        Instr::GetFieldByName { dst, obj, .. } => {
            local_ok(nlocals, *dst, "", fname, diags);
            local_ok(nlocals, *obj, "", fname, diags);
        }
        Instr::SetField { obj, value, .. } => {
            local_ok(nlocals, *obj, "", fname, diags);
            local_ok(nlocals, *value, "", fname, diags);
        }
        Instr::SetFieldByName { obj, value, .. } => {
            local_ok(nlocals, *obj, "", fname, diags);
            local_ok(nlocals, *value, "", fname, diags);
        }
        Instr::ClosureNew {
            dst,
            func,
            captures,
            ..
        } => {
            local_ok(nlocals, *dst, "", fname, diags);
            if *func >= module.functions.len() {
                diags.push(Diagnostic::new(Code::E108, "closure func out of range"));
            }
            for c in captures {
                local_ok(nlocals, *c, "", fname, diags);
            }
        }
        Instr::Call(call) => { let dsts = &call.dsts; let err = &call.err; let target = &call.target; let args = &call.args;
            for d in dsts {
                local_ok(nlocals, *d, "", fname, diags);
            }
            if let Some(e) = err {
                local_ok(nlocals, *e, "", fname, diags);
            }
            match target {
                CallTarget::Fn(id) => {
                    if *id >= module.functions.len() {
                        diags.push(Diagnostic::new(Code::E108, "call target out of range"));
                    }
                }
                CallTarget::Method { class, .. } => {
                    if *class >= module.classes.len() {
                        diags.push(Diagnostic::new(Code::E108, "method class out of range"));
                    }
                }
                CallTarget::Value(v) => local_ok(nlocals, *v, "", fname, diags),
                CallTarget::Dyn { obj, .. } => local_ok(nlocals, *obj, "", fname, diags),
                CallTarget::Builtin(_) => {}
                CallTarget::Foreign { .. } => {}
            }
            for a in args {
                local_ok(nlocals, *a, "", fname, diags);
            }
        }
        Instr::GenRefOf { dst, obj, .. } => {
            local_ok(nlocals, *dst, "", fname, diags);
            local_ok(nlocals, *obj, "", fname, diags);
        }
        Instr::GenRefEmpty { dst, .. } => local_ok(nlocals, *dst, "", fname, diags),
        Instr::GenRefGet { dst, gref, .. } => {
            local_ok(nlocals, *dst, "", fname, diags);
            local_ok(nlocals, *gref, "", fname, diags);
        }
        Instr::Retain { obj, .. } | Instr::Release { obj, .. } | Instr::ReleaseAs { obj, .. } => {
            local_ok(nlocals, *obj, "", fname, diags)
        }
        Instr::GenRefInvalidate { obj, .. } => local_ok(nlocals, *obj, "", fname, diags),
        Instr::ThreadSpawn { dst, .. } => local_ok(nlocals, *dst, "", fname, diags),
        Instr::ThreadJoin { dst, handle, .. } => {
            local_ok(nlocals, *dst, "", fname, diags);
            local_ok(nlocals, *handle, "", fname, diags);
        }
        Instr::PoolInit {
            dst, id, workers, ..
        } => {
            local_ok(nlocals, *dst, "", fname, diags);
            local_ok(nlocals, *id, "", fname, diags);
            local_ok(nlocals, *workers, "", fname, diags);
        }
        Instr::PoolSubmit { pool, arg, .. } => {
            local_ok(nlocals, *pool, "", fname, diags);
            if let Some(a) = arg {
                local_ok(nlocals, *a, "", fname, diags);
            }
        }
        Instr::PoolParallelFor {
            pool,
            start,
            end,
            chunk,
            ..
        } => {
            local_ok(nlocals, *pool, "", fname, diags);
            local_ok(nlocals, *start, "", fname, diags);
            local_ok(nlocals, *end, "", fname, diags);
            local_ok(nlocals, *chunk, "", fname, diags);
        }
        Instr::PoolJoin { pool, .. } | Instr::PoolShutdown { pool, .. } => {
            local_ok(nlocals, *pool, "", fname, diags);
        }
        Instr::VecNew {
            dst, x, y, z, w, ..
        } => {
            local_ok(nlocals, *dst, "", fname, diags);
            local_ok(nlocals, *x, "", fname, diags);
            local_ok(nlocals, *y, "", fname, diags);
            local_ok(nlocals, *z, "", fname, diags);
            local_ok(nlocals, *w, "", fname, diags);
        }
        Instr::VecSplat { dst, val, .. } => {
            local_ok(nlocals, *dst, "", fname, diags);
            local_ok(nlocals, *val, "", fname, diags);
        }
        Instr::VecExtract { dst, vec, lane, .. } => {
            local_ok(nlocals, *dst, "", fname, diags);
            local_ok(nlocals, *vec, "", fname, diags);
            local_ok(nlocals, *lane, "", fname, diags);
        }
        Instr::VecInsert { dst, vec, val, .. } => {
            local_ok(nlocals, *dst, "", fname, diags);
            local_ok(nlocals, *vec, "", fname, diags);
            local_ok(nlocals, *val, "", fname, diags);
        }
        Instr::VecArith { dst, lhs, rhs, .. } => {
            local_ok(nlocals, *dst, "", fname, diags);
            local_ok(nlocals, *lhs, "", fname, diags);
            local_ok(nlocals, *rhs, "", fname, diags);
        }
        Instr::VecUnary { dst, src, .. } => {
            local_ok(nlocals, *dst, "", fname, diags);
            local_ok(nlocals, *src, "", fname, diags);
        }
        Instr::VecDot { dst, lhs, rhs, .. } => {
            local_ok(nlocals, *dst, "", fname, diags);
            local_ok(nlocals, *lhs, "", fname, diags);
            local_ok(nlocals, *rhs, "", fname, diags);
        }
        Instr::ReleaseField { obj, .. } => local_ok(nlocals, *obj, "", fname, diags),
        Instr::Defer { body, .. } => {
            for ins in body.iter() {
                check_instr(module, fi, ins, nlocals, diags);
            }
        }
        Instr::RunDefers { .. } => {}
        Instr::Assert { cond, message, .. } => {
            local_ok(nlocals, *cond, "", fname, diags);
            local_ok(nlocals, *message, "", fname, diags);
        }
        Instr::Panic { message, .. } => local_ok(nlocals, *message, "", fname, diags),
        Instr::StaticLoad { dst, slot, .. } => {
            local_ok(nlocals, *dst, "", fname, diags);
            if *slot >= module.statics.len() {
                diags.push(Diagnostic::new(Code::E108, "static slot out of range"));
            }
        }
        Instr::StaticStore { slot, src, .. } => {
            local_ok(nlocals, *src, "", fname, diags);
            if *slot >= module.statics.len() {
                diags.push(Diagnostic::new(Code::E108, "static slot out of range"));
            }
        }
        Instr::TlsLoad { dst, slot, .. } => {
            local_ok(nlocals, *dst, "", fname, diags);
            if *slot >= module.statics.len() {
                diags.push(Diagnostic::new(Code::E108, "tls slot out of range"));
            }
        }
        Instr::TlsStore { slot, src, .. } => {
            local_ok(nlocals, *src, "", fname, diags);
            if *slot >= module.statics.len() {
                diags.push(Diagnostic::new(Code::E108, "tls slot out of range"));
            }
        }
        Instr::InlineAsm(data) => {
            for op in &data.operands {
                match op {
                    AsmOperand::Reg { idx, src, out, .. } => {
                        local_ok(nlocals, *idx, "", fname, diags);
                        local_ok(nlocals, *src, "", fname, diags);
                        local_ok(nlocals, *out, "", fname, diags);
                    }
                    AsmOperand::Imm { src } => local_ok(nlocals, *src, "", fname, diags),
                    AsmOperand::Mem { addr } => local_ok(nlocals, *addr, "", fname, diags),
                    AsmOperand::Sym { .. } | AsmOperand::Label { .. } => {}
                }
            }
        }
        Instr::AsmLabel { .. } => {}
    }
}

fn check_term(_module: &Module, f: &Function, term: &Terminator, diags: &mut Vec<Diagnostic>) {
    let fname = &f.name;
    let n = f.locals.len();

    match term {
        Terminator::Ret(v) => {
            for l in v {
                local_ok(n, *l, "terminator in ", fname, diags);
            }
        }
        Terminator::Br(bb) => block_ok(f, *bb, fname, diags),
        Terminator::BrIf {
            span: _,
            cond,
            then_bb,
            else_bb,
        } => {
            local_ok(n, *cond, "terminator in ", fname, diags);
            block_ok(f, *then_bb, fname, diags);
            block_ok(f, *else_bb, fname, diags);
        }
        Terminator::BrErr {
            err,
            catch_bb,
            catch_bind,
            next_bb,
            ..
        } => {
            local_ok(n, *err, "terminator in ", fname, diags);
            local_ok(n, *catch_bind, "terminator in ", fname, diags);
            block_ok(f, *catch_bb, fname, diags);
            block_ok(f, *next_bb, fname, diags);
        }
        Terminator::Switch {
            span: _,
            scrut,
            cases,
            default,
        } => {
            local_ok(n, *scrut, "terminator in ", fname, diags);
            for (pat, bb) in cases {
                if let SwitchPat::Is { source, .. } = pat {
                    local_ok(n, *source, "terminator in ", fname, diags);
                }
                block_ok(f, *bb, fname, diags);
            }
            block_ok(f, *default, fname, diags);
        }
        Terminator::Throw {
            span: _,
            src,
            catch,
        } => {
            local_ok(n, *src, "terminator in ", fname, diags);
            if let Some((bb, e, _)) = catch {
                block_ok(f, *bb, fname, diags);
                local_ok(n, *e, "terminator in ", fname, diags);
            }
        }
        Terminator::Rethrow { catch_bb, err, .. } => {
            block_ok(f, *catch_bb, fname, diags);
            local_ok(n, *err, "terminator in ", fname, diags);
        }
        Terminator::Unreachable { span } => {
            if *span == UNKNOWN_SPAN {
                diags.push(Diagnostic::new(
                    Code::E108,
                    format!(
                        "unreachable terminator without a source span in `{}`",
                        f.name
                    ),
                ));
            }
        }
    }
}

fn check_no_tuple_escape(f: &Function, diags: &mut Vec<Diagnostic>) {
    let mut tmp = Vec::new();
    let check = |l: Local, diags: &mut Vec<Diagnostic>| {
        if matches!(f.locals.get(l as usize), Some(LirType::Tuple(_))) {
            diags.push(Diagnostic::new(
                Code::E108,
                "tuple value cannot be used here; destructure it or index an element first",
            ));
        }
    };
    for b in f.blocks.iter() {
        for ins in &b.instrs {
            tmp.clear();
            instr_reads(ins, &mut tmp);
            for l in tmp.drain(..) {
                check(l, diags);
            }
        }
        tmp.clear();
        term_reads(&b.term, &mut tmp);
        for l in tmp.drain(..) {
            check(l, diags);
        }
    }
}

pub fn verify_parallel(module: &Module, jobs: usize) -> Vec<Diagnostic> {
    if jobs <= 1 {
        return verify(module);
    }
    crate::parallel::with_pool(jobs, || {
        use rayon::prelude::*;
        let per: Vec<Vec<Diagnostic>> = (0..module.functions.len())
            .into_par_iter()
            .map(|fi| verify_one(module, fi))
            .collect();
        let mut diags = Vec::new();
        for mut d in per {
            diags.append(&mut d);
        }
        diags
    })
}

fn verify_one(module: &Module, fi: usize) -> Vec<Diagnostic> {
    let mut diags = Vec::new();
    let f = &module.functions[fi];
    if f.blocks.is_empty() {
        diags.push(Diagnostic::new(
            Code::E108,
            format!("function `{}` has no blocks", f.name),
        ));
        return diags;
    }
    for b in f.blocks.iter() {
        for ins in &b.instrs {
            check_instr(module, fi, ins, f.locals.len(), &mut diags);
        }
        check_term(module, f, &b.term, &mut diags);
    }
    check_no_tuple_escape(f, &mut diags);
    diags
}
