//! Text dump mirror of compiler/selfhost/lir/dump.rnx, format string for
//! format string. Uses the crate's own `type_key` / `pretty_namespace_desc`.
//! Header and string escaping follow REQ-LIR-05 (SRS section 3.1).

use crate::instr::*;
use std::collections::BTreeMap;

pub const LIR_HEADER: &str = "lir 1.0 target=x86_64-linux-gnu";

pub fn span_text(s: diagnostics::Span) -> String {
    format!("{}..{}", s.start, s.end)
}

fn b(b: bool) -> String {
    if b { "true".into() } else { "false".into() }
}

fn loc(v: u32) -> String {
    format!("%{v}")
}

fn loc_list(xs: &[u32]) -> String {
    let parts: Vec<String> = xs.iter().map(|v| loc(*v)).collect();
    format!("[{}]", parts.join(","))
}

fn int_list(xs: &[usize]) -> String {
    let parts: Vec<String> = xs.iter().map(|v| v.to_string()).collect();
    format!("[{}]", parts.join(","))
}

fn str_list(xs: &[std::sync::Arc<str>]) -> String {
    format!("[{}]", xs.iter().map(|s| s.to_string()).collect::<Vec<_>>().join(","))
}

fn type_list(xs: &[LirType]) -> String {
    let parts: Vec<String> = xs.iter().map(type_key).collect();
    format!("[{}]", parts.join(","))
}

fn str_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 8);
    for ch in s.chars() {
        let c = ch as u32;
        if c == 92 {
            out.push_str("\\\\");
        } else if c == 34 {
            out.push_str("\\\"");
        } else if c == 10 {
            out.push_str("\\n");
        } else if c == 9 {
            out.push_str("\\t");
        } else if c == 13 {
            out.push_str("\\r");
        } else if c < 32 || c == 127 {
            out.push_str(&format!("\\x{:02x}", c));
        } else {
            out.push(ch);
        }
    }
    out
}

fn lit_dump(lit: &Lit) -> String {
    match lit {
        Lit::Int(v) => format!("Int({v})"),
        Lit::UInt(v) => format!("UInt({v})"),
        Lit::Float(v, k) => format!("Float({},{:?})", v.to_bits(), k),
        Lit::Bool(v) => format!("Bool({})", b(*v)),
        Lit::Str(v) => format!("Str(\"{}\")", str_escape(v)),
        Lit::Null => "Null".into(),
    }
}

fn num_kind(k: &NumKind) -> String {
    match k {
        NumKind::Int => "Int".into(),
        NumKind::UInt => "UInt".into(),
        NumKind::Float(fk) => format!("Float({fk:?})"),
    }
}

fn convert_kind(k: &ConvertKind) -> String {
    match k {
        ConvertKind::IntToFloat(fk) => format!("IntToFloat({fk:?})"),
        ConvertKind::FloatToInt => "FloatToInt".into(),
        ConvertKind::F32ToF64 => "F32ToF64".into(),
        ConvertKind::F64ToF32 => "F64ToF32".into(),
    }
}

fn opt_loc(v: &Option<u32>) -> String {
    match v {
        Some(x) => loc(*x),
        None => "-".into(),
    }
}

fn opt_int(v: &Option<usize>) -> String {
    match v {
        Some(x) => x.to_string(),
        None => "-1".into(),
    }
}

fn call_target_dump(t: &CallTarget) -> String {
    match t {
        CallTarget::Fn(id) => format!("Fn({id})"),
        CallTarget::Method { class, method } => format!("Method({class},{method})"),
        CallTarget::Dyn { obj, method } => format!("Dyn({},{method})", loc(*obj)),
        CallTarget::Builtin(name) => format!("Builtin({name})"),
        CallTarget::Value(v) => format!("Value({})", loc(*v)),
        CallTarget::Foreign { lib, symbol } => format!("Foreign({lib},{symbol})"),
    }
}

fn call_dump(c: &CallData) -> String {
    format!(
        "Call span={} dsts={} err={} target={} args={}",
        span_text(c.span),
        loc_list(&c.dsts),
        opt_loc(&c.err),
        call_target_dump(&c.target),
        loc_list(&c.args)
    )
}

fn asm_operand_dump(op: &AsmOperand) -> String {
    match op {
        AsmOperand::Reg { idx, reg, src, out, kind } => format!(
            "Reg(idx={},reg={reg},src={},out={},kind={kind:?})",
            loc(*idx),
            loc(*src),
            loc(*out)
        ),
        AsmOperand::Imm { src } => format!("Imm({})", loc(*src)),
        AsmOperand::Mem { addr } => format!("Mem({})", loc(*addr)),
        AsmOperand::Sym { name } => format!("Sym({name})"),
        AsmOperand::Label { name } => format!("Label({name})"),
    }
}

fn inline_asm_dump(d: &InlineAsmData) -> String {
    let parts: Vec<String> = d.operands.iter().map(asm_operand_dump).collect();
    format!(
        "InlineAsm span={} arch={} mnemonic={} operands=[{}] tail={}",
        span_text(d.span),
        d.arch,
        d.mnemonic,
        parts.join(","),
        d.implicit_tail
    )
}

pub fn instr_dump(ins: &Instr) -> String {
    match ins {
        Instr::Const { span, dst, lit } => format!("Const span={} dst={} lit={}", span_text(*span), loc(*dst), lit_dump(lit)),
        Instr::Copy { span, dst, src } => format!("Copy span={} dst={} src={}", span_text(*span), loc(*dst), loc(*src)),
        Instr::Cast { span, dst, src } => format!("Cast span={} dst={} src={}", span_text(*span), loc(*dst), loc(*src)),
        Instr::Convert { span, dst, src, kind } => format!("Convert span={} dst={} src={} kind={}", span_text(*span), loc(*dst), loc(*src), convert_kind(kind)),
        Instr::Arith { span, op, kind, dst, lhs, rhs } => format!("Arith span={} op={op:?} kind={} dst={} lhs={} rhs={}", span_text(*span), num_kind(kind), loc(*dst), loc(*lhs), loc(*rhs)),
        Instr::Fma { span, dst, a, b, c } => format!("Fma span={} dst={} a={} b={} c={}", span_text(*span), loc(*dst), loc(*a), loc(*b), loc(*c)),
        Instr::Cmp { span, op, kind, dst, lhs, rhs } => format!("Cmp span={} op={op:?} kind={} dst={} lhs={} rhs={}", span_text(*span), num_kind(kind), loc(*dst), loc(*lhs), loc(*rhs)),
        Instr::Not { span, dst, src } => format!("Not span={} dst={} src={}", span_text(*span), loc(*dst), loc(*src)),
        Instr::Neg { span, kind, dst, src } => format!("Neg span={} kind={} dst={} src={}", span_text(*span), num_kind(kind), loc(*dst), loc(*src)),
        Instr::Concat { span, dst, lhs, rhs } => format!("Concat span={} dst={} lhs={} rhs={}", span_text(*span), loc(*dst), loc(*lhs), loc(*rhs)),
        Instr::ToStr { span, dst, src } => format!("ToStr span={} dst={} src={}", span_text(*span), loc(*dst), loc(*src)),
        Instr::Range { span, dst, lo, hi, inclusive } => format!("Range span={} dst={} lo={} hi={} inclusive={}", span_text(*span), loc(*dst), loc(*lo), loc(*hi), b(*inclusive)),
        Instr::Stride { span, dst, range, step } => format!("Stride span={} dst={} range={} step={}", span_text(*span), loc(*dst), loc(*range), loc(*step)),
        Instr::ArrayNew { span, dst, cap, elem_size } => format!("ArrayNew span={} dst={} cap={cap} elem_size={elem_size}", span_text(*span), loc(*dst)),
        Instr::ArrayPush { span, arr, value, elem_size } => format!("ArrayPush span={} arr={} value={} elem_size={elem_size}", span_text(*span), loc(*arr), loc(*value)),
        Instr::ArrayPop { span, dst, arr } => format!("ArrayPop span={} dst={} arr={}", span_text(*span), loc(*dst), loc(*arr)),
        Instr::ArrayLen { span, dst, arr } => format!("ArrayLen span={} dst={} arr={}", span_text(*span), loc(*dst), loc(*arr)),
        Instr::ArrayGet { span, dst, arr, index, elem_size, unchecked } => format!("ArrayGet span={} dst={} arr={} index={} elem_size={elem_size} unchecked={}", span_text(*span), loc(*dst), loc(*arr), loc(*index), b(*unchecked)),
        Instr::ArraySet { span, arr, index, value, elem_size, unchecked } => format!("ArraySet span={} arr={} index={} value={} elem_size={elem_size} unchecked={}", span_text(*span), loc(*arr), loc(*index), loc(*value), b(*unchecked)),
        Instr::ObjNew { span, dst, class, instance_size } => format!("ObjNew span={} dst={} class={class} size={instance_size}", span_text(*span), loc(*dst)),
        Instr::ObjNewArena { span, dst, arena, class, instance_size } => format!("ObjNewArena span={} dst={} arena={} class={class} size={instance_size}", span_text(*span), loc(*dst), loc(*arena)),
        Instr::StackAlloc { span, dst, class, instance_size } => format!("StackAlloc span={} dst={} class={class} size={instance_size}", span_text(*span), loc(*dst)),
        Instr::EnumNew { span, dst, enu, variant, payload } => format!("EnumNew span={} dst={} enum={enu} variant={variant} payload={}", span_text(*span), loc(*dst), loc_list(payload)),
        Instr::EnumPayload { span, dst, scrut, index } => format!("EnumPayload span={} dst={} scrut={} index={index}", span_text(*span), loc(*dst), loc(*scrut)),
        Instr::EnumTag { span, dst, scrut } => format!("EnumTag span={} dst={} scrut={}", span_text(*span), loc(*dst), loc(*scrut)),
        Instr::Extract { span, dst, base, index, field } => format!("Extract span={} dst={} base={} index={index} field={field}", span_text(*span), loc(*dst), loc(*base)),
        Instr::AddrOf { span, dst, src } => format!("AddrOf span={} dst={} src={}", span_text(*span), loc(*dst), loc(*src)),
        Instr::PtrLoad { span, dst, ptr, volatile } => format!("PtrLoad span={} dst={} ptr={} volatile={}", span_text(*span), loc(*dst), loc(*ptr), b(*volatile)),
        Instr::PtrStore { span, ptr, val, volatile } => format!("PtrStore span={} ptr={} val={} volatile={}", span_text(*span), loc(*ptr), loc(*val), b(*volatile)),
        Instr::RangeLo { span, dst, range } => format!("RangeLo span={} dst={} range={}", span_text(*span), loc(*dst), loc(*range)),
        Instr::RangeHi { span, dst, range } => format!("RangeHi span={} dst={} range={}", span_text(*span), loc(*dst), loc(*range)),
        Instr::RangeStep { span, dst, range } => format!("RangeStep span={} dst={} range={}", span_text(*span), loc(*dst), loc(*range)),
        Instr::GetField { span, dst, obj, field } => format!("GetField span={} dst={} obj={} field={field}", span_text(*span), loc(*dst), loc(*obj)),
        Instr::GetFieldByName { span, dst, obj, field } => format!("GetFieldByName span={} dst={} obj={} field={field}", span_text(*span), loc(*dst), loc(*obj)),
        Instr::SetField { span, obj, field, value } => format!("SetField span={} obj={} field={field} value={}", span_text(*span), loc(*obj), loc(*value)),
        Instr::SetFieldByName { span, obj, field, value } => format!("SetFieldByName span={} obj={} field={field} value={}", span_text(*span), loc(*obj), loc(*value)),
        Instr::ClosureNew { span, dst, func, captures, decay, decay_this } => format!("ClosureNew span={} dst={} func={func} captures={} decay={} decay_this={}", span_text(*span), loc(*dst), loc_list(captures), b(*decay), b(*decay_this)),
        Instr::Call(call) => call_dump(call),
        Instr::GenRefOf { span, dst, obj } => format!("GenRefOf span={} dst={} obj={}", span_text(*span), loc(*dst), loc(*obj)),
        Instr::GenRefEmpty { span, dst } => format!("GenRefEmpty span={} dst={}", span_text(*span), loc(*dst)),
        Instr::GenRefGet { span, dst, gref } => format!("GenRefGet span={} dst={} gref={}", span_text(*span), loc(*dst), loc(*gref)),
        Instr::GenRefInvalidate { span, obj } => format!("GenRefInvalidate span={} obj={}", span_text(*span), loc(*obj)),
        Instr::ThreadSpawn { span, dst, func, closure, ret_tag } => format!("ThreadSpawn span={} dst={} func={func} closure={} ret_tag={ret_tag}", span_text(*span), loc(*dst), opt_loc(closure)),
        Instr::ThreadJoin { span, dst, handle } => format!("ThreadJoin span={} dst={} handle={}", span_text(*span), loc(*dst), loc(*handle)),
        Instr::PoolInit { span, dst, id, workers } => format!("PoolInit span={} dst={} id={} workers={}", span_text(*span), loc(*dst), loc(*id), loc(*workers)),
        Instr::PoolSubmit { span, dst, pool, func, arg, closure, ret_tag } => format!("PoolSubmit span={} dst={} pool={} func={func} arg={} closure={} ret_tag={ret_tag}", span_text(*span), loc(*dst), loc(*pool), opt_loc(arg), opt_loc(closure)),
        Instr::PoolParallelFor { span, pool, start, end, chunk, func, closure } => format!("PoolParallelFor span={} pool={} start={} end={} chunk={} func={func} closure={}", span_text(*span), loc(*pool), loc(*start), loc(*end), loc(*chunk), opt_loc(closure)),
        Instr::PoolJoin { span, pool } => format!("PoolJoin span={} pool={}", span_text(*span), loc(*pool)),
        Instr::PoolShutdown { span, pool } => format!("PoolShutdown span={} pool={}", span_text(*span), loc(*pool)),
        Instr::VecNew { span, dst, kind, x, y, z, w } => format!("VecNew span={} dst={} kind={kind:?} x={} y={} z={} w={}", span_text(*span), loc(*dst), loc(*x), loc(*y), loc(*z), loc(*w)),
        Instr::VecSplat { span, dst, kind, val } => format!("VecSplat span={} dst={} kind={kind:?} val={}", span_text(*span), loc(*dst), loc(*val)),
        Instr::VecExtract { span, dst, vec, lane } => format!("VecExtract span={} dst={} vec={} lane={}", span_text(*span), loc(*dst), loc(*vec), loc(*lane)),
        Instr::VecInsert { span, dst, vec, lane, val } => format!("VecInsert span={} dst={} vec={} lane={lane} val={}", span_text(*span), loc(*dst), loc(*vec), loc(*val)),
        Instr::VecArith { span, dst, op, kind, lhs, rhs } => format!("VecArith span={} dst={} op={op:?} kind={kind:?} lhs={} rhs={}", span_text(*span), loc(*dst), loc(*lhs), loc(*rhs)),
        Instr::VecUnary { span, dst, op, src } => format!("VecUnary span={} dst={} op={op:?} src={}", span_text(*span), loc(*dst), loc(*src)),
        Instr::VecDot { span, dst, lhs, rhs } => format!("VecDot span={} dst={} lhs={} rhs={}", span_text(*span), loc(*dst), loc(*lhs), loc(*rhs)),
        Instr::ReleaseField { span, obj, field, local } => format!("ReleaseField span={} obj={} field={field} local={}", span_text(*span), loc(*obj), b(*local)),
        Instr::Retain { span, obj, local } => format!("Retain span={} obj={} local={}", span_text(*span), loc(*obj), b(*local)),
        Instr::Release { span, obj, local } => format!("Release span={} obj={} local={}", span_text(*span), loc(*obj), b(*local)),
        Instr::ReleaseAs { span, obj, class, local } => format!("ReleaseAs span={} obj={} class={class} local={}", span_text(*span), loc(*obj), b(*local)),
        Instr::Defer { span, body } => {
            let parts: Vec<String> = body.iter().map(instr_dump).collect();
            format!("Defer span={} body=[{}]", span_text(*span), parts.join(" | "))
        }
        Instr::RunDefers { span, keep } => format!("RunDefers span={} keep={keep}", span_text(*span)),
        Instr::Assert { span, cond, message } => format!("Assert span={} cond={} message={}", span_text(*span), loc(*cond), loc(*message)),
        Instr::Panic { span, message } => format!("Panic span={} message={}", span_text(*span), loc(*message)),
        Instr::StaticLoad { span, dst, slot } => format!("StaticLoad span={} dst={} slot={slot}", span_text(*span), loc(*dst)),
        Instr::StaticStore { span, slot, src } => format!("StaticStore span={} slot={slot} src={}", span_text(*span), loc(*src)),
        Instr::TlsLoad { span, dst, slot } => format!("TlsLoad span={} dst={} slot={slot}", span_text(*span), loc(*dst)),
        Instr::TlsStore { span, slot, src } => format!("TlsStore span={} slot={slot} src={}", span_text(*span), loc(*src)),
        Instr::InlineAsm(d) => inline_asm_dump(d),
        Instr::AsmLabel { span, name } => format!("AsmLabel span={} name={name}", span_text(*span)),
    }
}

fn switch_pat_dump(p: &SwitchPat) -> String {
    match p {
        SwitchPat::Int(v) => format!("Int({v})"),
        SwitchPat::Is { tag, source, check } => format!("Is({tag},{},{})", loc(*source), is_decision_dump(check)),
        SwitchPat::Range { lo, hi, inclusive } => format!("Range({lo},{hi},{})", b(*inclusive)),
        SwitchPat::Enum { enu, variant } => format!("Enum({enu},{variant})"),
    }
}

fn is_decision_dump(d: &IsDecision) -> String {
    match d {
        IsDecision::Const(v) => format!("Const({})", b(*v)),
        IsDecision::Tag(t) => format!("Tag({t})"),
        IsDecision::Class(c) => format!("Class({c})"),
        IsDecision::Iface(c) => format!("Iface({c})"),
        IsDecision::EnumVar { enu, variant } => format!("EnumVar({enu},{variant})"),
    }
}

fn catch_dump(c: &Option<(usize, u32, usize)>) -> String {
    match c {
        Some((bb, l, d)) => format!("({bb},{},{d})", loc(*l)),
        None => "-".into(),
    }
}

pub fn term_dump(t: &Terminator) -> String {
    match t {
        Terminator::Ret(v) => format!("Ret {}", loc_list(v)),
        Terminator::Br(bb) => format!("Br {bb}"),
        Terminator::BrIf { span, cond, then_bb, else_bb } => format!("BrIf span={} cond={} then={then_bb} else={else_bb}", span_text(*span), loc(*cond)),
        Terminator::BrErr { span, err, catch_bb, catch_bind, next_bb, depth } => format!("BrErr span={} err={} catch={catch_bb} bind={} next={next_bb} depth={depth}", span_text(*span), loc(*err), loc(*catch_bind)),
        Terminator::Switch { span, scrut, cases, default } => {
            let parts: Vec<String> = cases.iter().map(|(p, bb)| format!("{}->{bb}", switch_pat_dump(p))).collect();
            format!("Switch span={} scrut={} cases=[{}] default={default}", span_text(*span), loc(*scrut), parts.join(","))
        }
        Terminator::Throw { span, src, catch } => format!("Throw span={} src={} catch={}", span_text(*span), loc(*src), catch_dump(catch)),
        Terminator::Rethrow { span, catch_bb, err, depth } => format!("Rethrow span={} catch={catch_bb} err={} depth={depth}", span_text(*span), loc(*err)),
        Terminator::Unreachable { span } => format!("Unreachable span={}", span_text(*span)),
    }
}

fn int_map_text(map: &BTreeMap<std::sync::Arc<str>, usize>) -> String {
    let parts: Vec<String> = map.iter().map(|(k, v)| format!("{k}={v}")).collect();
    format!("{{{}}}", parts.join(","))
}

fn type_list_semi(xs: &[LirType]) -> String {
    xs.iter().map(type_key).collect::<Vec<_>>().join(";")
}

fn class_dump(i: usize, c: &ClassDesc) -> String {
    let fields: Vec<String> = c.fields.iter().map(|f| format!("{}:{}:{}:{}", f.name, type_key(&f.ty), b(f.private), f.owner)).collect();
    let methods: Vec<String> = c.methods.iter().map(|(k, m)| format!("{k}={}:{}:{}", m.id, b(m.private), m.owner)).collect();
    format!(
        "class {i} name={} struct={} tparams={} fields=[{}] field_index={} methods={{{}}} deinit={} dtor={} ifaces={} parent={}",
        c.name,
        b(c.is_struct),
        str_list(&c.type_params),
        fields.join(","),
        int_map_text(&c.field_index),
        methods.join(","),
        opt_int(&c.deinit),
        opt_int(&c.dtor),
        int_list(&c.ifaces),
        opt_int(&c.parent)
    )
}

fn iface_dump(i: usize, it: &InterfaceDesc) -> String {
    let methods: Vec<String> = it.methods.iter().map(|m| format!("{}:({})->{}:{}", m.name, type_list_semi(&m.params), type_key(&m.ret), b(m.throws))).collect();
    format!(
        "interface {i} name={} tparams={} methods=[{}] method_index={}",
        it.name,
        str_list(&it.type_params),
        methods.join(","),
        int_map_text(&it.method_index)
    )
}

fn enum_dump(i: usize, e: &EnumDesc) -> String {
    let vars: Vec<String> = e.variants.iter().map(|v| format!("{}:({})", v.name, type_list_semi(&v.payload))).collect();
    format!(
        "enum {i} name={} variants=[{}] variant_index={} dtor={}",
        e.name,
        vars.join(","),
        int_map_text(&e.variant_index),
        opt_int(&e.dtor)
    )
}

fn fn_dump(i: usize, f: &Function) -> String {
    let asm_export = f.asm_export.as_ref().map(|s| s.to_string()).unwrap_or_else(|| "-".into());
    let mut out = format!(
        "fn {i} name={} params={} sig_params={} ret={} throws={} unsafe={} self={} pub={} closure={} features={} naked={} section={} align={} asm_export={asm_export} locals={}",
        f.name,
        type_list(&f.params),
        type_list(&f.sig_params),
        type_key(&f.ret),
        b(f.throws),
        b(f.is_unsafe),
        b(f.method_self),
        b(f.is_pub),
        b(f.is_closure),
        str_list(&f.target_features),
        b(f.naked),
        f.section,
        f.align,
        type_list(&f.locals)
    );
    for (bi, blk) in f.blocks.iter().enumerate() {
        out.push_str(&format!("\n block {bi}:"));
        for ins in &blk.instrs {
            out.push_str(&format!("\n  {}", instr_dump(ins)));
        }
        out.push_str(&format!("\n  term {}", term_dump(&blk.term)));
    }
    out
}

pub fn dump_module(m: &Module) -> String {
    let mut lines: Vec<String> = vec![LIR_HEADER.into()];
    for (i, c) in m.classes.iter().enumerate() {
        lines.push(class_dump(i, c));
    }
    for (i, c) in m.interfaces.iter().enumerate() {
        lines.push(iface_dump(i, c));
    }
    for (i, c) in m.enums.iter().enumerate() {
        lines.push(enum_dump(i, c));
    }
    for (i, f) in m.functions.iter().enumerate() {
        lines.push(fn_dump(i, f));
    }
    for (i, f) in m.foreign.iter().enumerate() {
        lines.push(format!(
            "foreign {i} local={} lib={} symbol={} params={} ret={}",
            f.local,
            f.lib,
            f.symbol,
            type_list(&f.params),
            type_key(&f.ret)
        ));
    }
    lines.push(format!("class_index={}", int_map_text(&m.class_index)));
    lines.push(format!("interface_index={}", int_map_text(&m.interface_index)));
    lines.push(format!("enum_index={}", int_map_text(&m.enum_index)));
    lines.push(format!("fn_index={}", int_map_text(&m.fn_index)));
    lines.push(format!("foreign_index={}", int_map_text(&m.foreign_index)));
    lines.push(format!("array_dtors={}", int_map_text(&m.array_dtors)));
    let specs: Vec<String> = m.specializations.iter().map(|((a, bb), v)| format!("{a}={bb}->{v}")).collect();
    lines.push(format!("specializations={{{}}}", specs.join(",")));
    lines.push(format!("statics={}", type_list(&m.statics)));
    for (k, ns) in &m.namespaces {
        lines.push(format!("namespace {k}:{}", pretty_namespace_desc(ns)));
    }
    for r in &m.transform_receipts {
        lines.push(format!("receipt func={} kind={:?} span={}", r.func, r.kind, span_text(r.span)));
    }
    for r in &m.missed_reductions {
        let alloc = match &r.alloc {
            Some(s) => span_text(*s),
            None => "-".into(),
        };
        lines.push(format!(
            "missed func={} reason={:?} span={} trip={} alloc={alloc}",
            r.func,
            r.reason,
            span_text(r.span),
            r.inner_trip
        ));
    }
    for r in &m.perf_lints {
        lines.push(format!(
            "perf func={} code={:?} span={} msg={} hint={}",
            r.func,
            r.code,
            span_text(r.span),
            r.message,
            r.hint
        ));
    }
    lines.push("end".into());
    format!("{}\n", lines.join("\n"))
}

pub fn dump_diags(diags: &[diagnostics::Diagnostic]) -> String {
    if diags.is_empty() {
        return String::new();
    }
    let parts: Vec<String> = diags.iter().map(|d| d.to_string()).collect();
    format!("{}\n", parts.join("\n"))
}