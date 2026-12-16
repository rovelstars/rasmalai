#[path = "../src/test_support.rs"]
mod support;

use lir::instr::{ArithOp, Instr, LirType, Lit, NumKind};

fn lower_src(src: &str) -> Result<lir::instr::Module, diagnostics::Diagnostic> {
    let m = support::resolve_for_lowering(src);
    lir::lower::lower(&m)
}

fn compile(src: &str) -> lir::instr::Module {
    let m = lower_src(src).unwrap_or_else(|e| panic!("{e:?}"));
    let v = lir::verify::verify(&m);
    assert!(v.is_empty(), "{v:?}");
    m
}

fn main_instrs(m: &lir::instr::Module) -> Vec<&Instr> {
    m.functions
        .iter()
        .find(|f| &*f.name == "Main")
        .expect("Main")
        .blocks
        .iter()
        .flat_map(|b| b.instrs.iter())
        .collect()
}

#[test]
fn u64_max_literal_lowers_to_uint_const() {
    let m = compile("fn Main(): Int { let a: UInt = 18446744073709551615 return 0 }");
    let has = main_instrs(&m)
        .iter()
        .any(|ins| matches!(ins, Instr::Const { lit: Lit::UInt(v), .. } if *v == u64::MAX));
    assert!(has, "missing UInt literal in LIR");
}

#[test]
fn i64_max_literal_lowers_to_int_const() {
    let m = compile("fn Main(): Int { let a = 9223372036854775807 return 0 }");
    let has = main_instrs(&m)
        .iter()
        .any(|ins| matches!(ins, Instr::Const { lit: Lit::Int(v), .. } if *v == i64::MAX));
    assert!(has, "missing Int(i64::MAX) literal in LIR");
}

#[test]
fn negated_i64_min_magnitude_lowers_as_uint_neg() {
    let m = compile("fn Main(): Int { let a = -9223372036854775808 return 0 }");
    let instrs = main_instrs(&m);
    let has_const = instrs.iter().any(|ins| {
        matches!(ins, Instr::Const { lit: Lit::UInt(v), .. } if *v == 9223372036854775808)
    });
    let has_neg = instrs.iter().any(|ins| {
        matches!(
            ins,
            Instr::Neg {
                kind: NumKind::UInt,
                ..
            }
        )
    });
    assert!(has_const && has_neg, "negated i64::MIN magnitude must stay UInt const + Neg");
}

#[test]
fn unsigned_division_and_comparison_keep_uint_kind() {
    let m = compile(
        "fn Main(): Int {
            let a: UInt = 18446744073709551615
            let b: UInt = 2
            let q = a / b
            let big = a > b
            return 0
        }",
    );
    let instrs = main_instrs(&m);
    let div = instrs.iter().any(|ins| {
        matches!(
            ins,
            Instr::Arith {
                op: ArithOp::Div,
                kind: NumKind::UInt,
                ..
            }
        )
    });
    let cmp = instrs.iter().any(|ins| {
        matches!(
            ins,
            Instr::Cmp {
                kind: NumKind::UInt,
                ..
            }
        )
    });
    assert!(div, "division must lower with NumKind::UInt");
    assert!(cmp, "comparison must lower with NumKind::UInt");
}

#[test]
fn narrow_unsigned_cast_truncates_with_mask() {
    let m = compile("fn Main(): Int { let v = 4294967296 as UInt8 return 0 }");
    let masked = main_instrs(&m).iter().any(|ins| {
        matches!(
            ins,
            Instr::Arith {
                op: ArithOp::BitAnd,
                kind: NumKind::UInt,
                ..
            }
        )
    });
    let mask_const = main_instrs(&m).iter().any(|ins| {
        matches!(
            ins,
            Instr::Const {
                lit: Lit::UInt(255),
                ..
            }
        )
    });
    assert!(masked, "narrow cast must emit an unsigned BitAnd");
    assert!(mask_const, "narrow cast must emit the 0xff mask");
}

#[test]
fn out_of_range_narrow_literal_is_rejected() {
    let e = lower_src("fn Main(): Int { let a: UInt8 = 300 return 0 }")
        .expect_err("UInt8 literal must be range checked");
    assert_eq!(e.code.as_str(), "E306", "{e:?}");
}

#[test]
fn signed_and_unsigned_values_do_not_mix_implicitly() {
    let e = lower_src("fn Main(): Int { let s: Int = 3 let u: UInt = 4 let v = s + u return 0 }")
        .expect_err("implicit signed/unsigned mix must be rejected");
    assert_eq!(e.code.as_str(), "E306", "{e:?}");
}

#[test]
fn unsigned_local_type_is_u64() {
    let m = compile("fn Main(): Int { let a: UInt = 1 let b: UInt8 = 2 return 0 }");
    let f = m.functions.iter().find(|f| &*f.name == "Main").expect("Main");
    assert!(
        f.locals.iter().filter(|t| **t == LirType::U64).count() >= 2,
        "both UInt and UInt8 must lower to U64 locals"
    );
}
