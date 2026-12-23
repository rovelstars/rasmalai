#[cfg(test)]
#[path = "../../testkit/scratch.rs"]
mod scratch;

#[path = "../src/test_support.rs"]
mod support;

use lir::{lower, verify};

fn compile(src: &str) -> lir::instr::Module {
    let m = support::resolve_for_lowering(src);
    let out = lower::lower(&m).unwrap_or_else(|e| panic!("{e}"));
    let v = verify::verify(&out);
    assert!(v.is_empty(), "{v:?}");
    out
}

fn is_user_function(name: &str) -> bool {
    !name.starts_with("std.")
        && !name.starts_with("__ext_")
        && !name.starts_with("__arrdtor_")
        && !name.starts_with("__enum_dtor_")
        && !name.starts_with("__dtor_std.")
}

fn count_instrs(m: &lir::instr::Module, pred: impl Fn(&lir::instr::Instr) -> bool) -> usize {
    m.functions
        .iter()
        .filter(|f| is_user_function(&f.name))
        .flat_map(|f| f.blocks.iter())
        .flat_map(|b| b.instrs.iter())
        .filter(|i| pred(i))
        .count()
}

#[test]
fn arithmetic_fn() {
    let m = compile("fn Add(a: Int, b: Int): Int { return a + b }");
    let add = m.functions.iter().find(|f| &*f.name == "Add").expect("Add");
    assert_eq!(add.blocks.len(), 1);
}

#[test]
fn while_and_for() {
    let m = compile(
        "fn Sum(n: Int): Int { let t = 0 for i in 0..n { t += i } while t > 100 { t -= 10 } return t }",
    );
    assert!(m.functions[0].blocks.len() > 3);
}

#[test]
fn switch_try_defer() {
    let m = compile(
        r#"fn F(x: Int): Int {
  defer { println!("out") }
  try { switch x { case 0..=5: return 1 default: return 2 } }
  catch (err) { return 0 }
}"#,
    );
    assert!(m.functions[0].blocks.len() >= 4);
}

#[test]
fn defer_rejects_checked_call_control_flow() {
    let m = support::resolve_for_lowering(
        r#"fn fail(): Void throws { throw "deferred"; }
fn Main(): Int {
    defer { fail(); }
    return 0;
}"#,
    );
    let err = lower::lower(&m).expect_err("a defer body cannot keep the checked call's CFG");
    assert_eq!(err.code, diagnostics::Code::E108);
    assert_eq!(err.message, "return/throw/branch inside `defer` pending");
}

#[test]
fn class_init_fields() {
    let m = compile(
        "class P { let x: Int let y: Int = 7 init(x: Int) { this.x = x } fn get(): Int { return this.x } }",
    );
    let class = m.classes.iter().find(|c| &*c.name == "P").expect("P");
    assert_eq!(class.fields.len(), 2);
    assert!(m.fn_index.contains_key("P.init"));
    assert!(m.fn_index.contains_key("P.get"));
}

#[test]
fn closure_decay_lowes() {
    let m = compile("class B { let cb: fn() init() { this.cb = fn decay(this) { return 1 } } }");
    assert!(m.functions.iter().any(|f| f.name.contains("closure#")));
}

#[test]
fn e305_float_mix_fails() {
    let mut m = frontend::parser::Parser::parse_module(
        "fn F(a: Float, b: FastFloat): Float { return a * b }",
    )
    .unwrap();
    frontend::desugar::desugar(&mut m);
    let e = lower::lower(&m).expect_err("E305");
    assert_eq!(e.code.as_str(), "E305");
}

fn lower_err(src: &str) -> diagnostics::Code {
    let m = support::resolve_for_lowering(src);
    lower::lower(&m).expect_err("must fail").code
}

#[test]
fn record_value_type() {
    let m = compile("record Point(x: Float, y: Float) fn F(): Int { return 0 }");
    let point = m.classes.iter().find(|c| &*c.name == "Point").expect("Point");
    assert!(point.is_struct);
    assert_eq!(point.fields.len(), 2);
}

#[test]
fn enum_table() {
    let m = compile("enum Option<T> { None, Some(T) } fn F(): Int { return 0 }");
    let e = m.enums.iter().find(|e| &*e.name == "Option").unwrap();
    assert_eq!(e.variants.len(), 2);
    assert_eq!(e.variants[1].payload.len(), 1);
}

#[test]
fn enum_exhaustive_no_default() {
    compile(
        "enum Color { Red, Green } fn F(c: Color): Int { switch c { case .Red: return 1 case .Green: return 2 } }",
    );
}

#[test]
fn enum_default_skips_exhaustiveness() {
    compile(
        "enum Color { Red, Green, Blue } fn F(c: Color): Int { switch c { case .Red: return 1 default: return 0 } }",
    );
}

#[test]
fn switch_over_handle_obj_emits_no_mixed_obj_enum_copy() {
    let src = r#"
pub enum Act { Click, Focus, SetValue }
pub class Hdl {
    let handle: Int
    init(h: Int) { this.handle = h }
}
pub class Req {
    let handle: Int
    init(h: Int) { this.handle = h }
    fn actionKind(): Hdl { return new Hdl(this.handle) }
}
fn Main(): Int {
    let req = new Req(0)
    let f = (): Void => {
        let act = -1
        switch req.actionKind() {
            case .Click:
                act = 0
                pass;
            case .Focus:
                act = 1
                pass;
            case .SetValue:
                act = 4
                pass;
            default:
                act = -1
                pass;
        }
        println!(act)
    }
    f()
    return 0
}
"#;
    let m = compile(src);
    let closure = m
        .functions
        .iter()
        .find(|f| f.name.contains("closure#"))
        .expect("closure function");
    let has_enum_switch = closure.blocks.iter().any(|b| {
        matches!(b.term, lir::instr::Terminator::Switch { ref cases, .. } if cases
            .iter()
            .any(|(p, _)| matches!(p, lir::instr::SwitchPat::Enum { .. })))
    });
    assert!(has_enum_switch, "closure switch over enum patterns missing");
    let mut offenders = Vec::new();
    for f in &m.functions {
        for b in &f.blocks {
            for ins in &b.instrs {
                if let lir::instr::Instr::Copy { dst, src, .. } = ins {
                    let dt = f.locals.get(*dst as usize);
                    let st = f.locals.get(*src as usize);
                    let mixed = matches!((dt, st), (Some(lir::instr::LirType::Enum(_)), Some(lir::instr::LirType::Obj(_))))
                        || matches!((dt, st), (Some(lir::instr::LirType::Obj(_)), Some(lir::instr::LirType::Enum(_))));
                    if mixed {
                        offenders.push(format!("{}: Copy {dt:?} <- {st:?}", f.name));
                    }
                }
            }
        }
    }
    assert!(
        offenders.is_empty(),
        "mixed Obj/Enum copies emitted: {offenders:?}"
    );
}

#[test]
fn pending_action_from_handle_obj_emits_no_mixed_copy() {
    let src = r#"
pub class StrHdl {
    let handle: Int
    init(h: Int) { this.handle = h }
}
pub class PendingAction {
    let node: Int
    let act: Int
    let text: String
    init(nodeId: Int, action: Int, value: String) {
        this.node = nodeId
        this.act = action
        this.text = value
    }
}
pub class Holder {
    let pendingActions: Array<PendingAction> = []
}
pub class Req {
    let handle: Int
    init(h: Int) { this.handle = h }
    fn dataText(): StrHdl { return new StrHdl(this.handle) }
    fn targetNodeId(): Int { return this.handle }
}
fn make(req: Req, holder: Holder): Void {
    let f = (request: Req): Void => {
        let node = request.targetNodeId() - 1
        holder.pendingActions.push(new PendingAction(node, 0, request.dataText()))
    }
    f(req)
}
fn Main(): Int {
    make(new Req(0), new Holder())
    return 0
}
"#;
    let mut m = compile(src);
    lir::opt::optimize_lir(&mut m, 1, "Main");
    let mut offenders = Vec::new();
    for f in &m.functions {
        for b in &f.blocks {
            for ins in &b.instrs {
                if let lir::instr::Instr::Copy { dst, src, .. } = ins {
                    let dt = f.locals.get(*dst as usize);
                    let st = f.locals.get(*src as usize);
                    let is_obj = |t: Option<&lir::instr::LirType>| {
                        matches!(t, Some(lir::instr::LirType::Obj(_)))
                    };
                    let ok_other = |t: Option<&lir::instr::LirType>| {
                        matches!(
                            t,
                            Some(lir::instr::LirType::Obj(_))
                                | Some(lir::instr::LirType::Any)
                                | Some(lir::instr::LirType::Null)
                                | None
                        )
                    };
                    if (is_obj(dt) && !ok_other(st)) || (is_obj(st) && !ok_other(dt)) {
                        offenders.push(format!("{}: Copy {dt:?} <- {st:?}", f.name));
                    }
                }
            }
        }
    }
    assert!(
        offenders.is_empty(),
        "mixed object copies emitted: {offenders:?}"
    );
}

#[test]
fn unqualified_variant_uses_scrutinee_enum() {
    compile(
        "enum Status { Ok, Failed } enum Outcome { Ok(Int), Err(String) } fn F(o: Outcome): Int { switch o { case .Ok(v): return v case .Err(e): return 0 } }",
    );
}

#[test]
fn unqualified_variant_uses_scrutinee_enum_in_expression_switch() {
    compile(
        "enum Status { Ok, Failed } enum Outcome { Ok(Int), Err(String) } fn F(o: Outcome): Int { let n = switch o { case .Ok(v): v case .Err(e): 0 } return n }",
    );
}

#[test]
fn unqualified_variant_construction_uses_expected_enum() {
    compile(
        "enum Status { Ok, Failed } enum Outcome { Ok(Int), Failed(String) } fn Make(): Outcome { return Ok(7) } fn Main(): Int { let o: Outcome = Ok(3) return take(Ok(4)) } fn take(o: Outcome): Int { switch o { case .Ok(v): return v case .Failed(e): return 0 } }",
    );
}

#[test]
fn mangled_qualifier_variant_pattern_resolves_to_owning_enum() {
    let mut m = support::resolve_for_lowering(
        "enum First { Wait, Other } enum Second { Idle, Wait(Int) } fn F(s: Second): Int { switch s { case Second.Idle: return 0 case Second.Wait(v): return v } }",
    );
    let mut mutated = 0;
    for decl in std::sync::Arc::make_mut(&mut m.decls).iter_mut() {
        let decl = std::sync::Arc::make_mut(decl);
        let frontend::ast::Decl::Fn(f) = &mut decl.node else {
            continue;
        };
        let frontend::ast::FnBody::Block(block) = &mut f.body else {
            continue;
        };
        for stmt in &mut block.stmts {
            let frontend::ast::Stmt::Switch { cases, .. } = &mut stmt.node else {
                continue;
            };
            for case in cases.iter_mut() {
                if let frontend::ast::Pattern::Enum { path, .. } = &mut case.pattern {
                    if path.len() > 1 {
                        path[0] = "/.home.ren..cache.rnx.bridge-builds.deadbeef.bridge.Second".into();
                        mutated += 1;
                    }
                }
            }
        }
    }
    assert_eq!(mutated, 2);
    let out = lower::lower(&m).unwrap_or_else(|e| panic!("{e}"));
    let v = verify::verify(&out);
    assert!(v.is_empty(), "{v:?}");
    let second = out
        .enums
        .iter()
        .position(|e| e.name.rsplit('.').next() == Some("Second"))
        .expect("Second enum");
    let wait = out.enums[second]
        .variant_index
        .get("Wait")
        .copied()
        .expect("Second.Wait");
    let f = out.functions.iter().find(|f| &*f.name == "F").expect("F");
    let resolved = f.blocks.iter().any(|b| {
        matches!(
            &b.term,
            lir::instr::Terminator::Switch { cases, .. }
                if cases.iter().any(|(p, _)| matches!(
                    p,
                    lir::instr::SwitchPat::Enum { enu, variant }
                        if *enu == second && *variant == wait
                ))
        )
    });
    assert!(resolved, "switch did not resolve to Second.Wait");
    let payload_is_int = f.blocks.iter().flat_map(|b| b.instrs.iter()).any(|i| {
        matches!(i, lir::instr::Instr::EnumPayload { dst, .. } if f.locals[*dst as usize] == lir::instr::LirType::I64)
    });
    assert!(payload_is_int, "payload did not bind as Int");
}

#[test]
fn any_to_string_unbox_retains_payload() {
    let m = compile("fn F(a: Array<Any>): Int { let s = a[0] as String return s.length() }");
    let found = m
        .functions
        .iter()
        .flat_map(|f| f.blocks.iter())
        .flat_map(|b| b.instrs.iter())
        .any(|i| {
            matches!(
                i,
                lir::instr::Instr::Call(call)
                    if matches!(
                        &call.target,
                        lir::instr::CallTarget::Builtin(name) if &**name == "__rnx_any_unbox_heap"
                    )
            )
        });
    assert!(found, "string unbox did not retain the payload");
}

#[test]
fn foreign_same_name_without_alias_is_e108() {
    let code = lower_err(
        "import { fn kill(pid: Int, sig: Int): Int } from native \"c\"; fn kill(pid: Int, sig: Int): Int { unsafe { return kill(pid, sig); } }",
    );
    assert_eq!(code, diagnostics::Code::E108);
}

#[test]
fn foreign_same_name_with_alias_registers_foreign_symbol() {
    let m = compile(
        "import { fn kill(pid: Int, sig: Int): Int as cKill } from native \"c\"; fn kill(pid: Int, sig: Int): Int { unsafe { return cKill(pid, sig); } }",
    );
    let f = m
        .foreign
        .iter()
        .find(|f| &*f.local == "cKill")
        .expect("aliased foreign");
    assert_eq!(&*f.symbol, "kill");
    assert!(m.functions.iter().any(|u| &*u.name == "kill"));
}

#[test]
fn enum_nonexhaustive_fails() {
    let code = lower_err(
        "enum Color { Red, Green } fn F(c: Color): Int { switch c { case .Red: return 1 } }",
    );
    assert_eq!(code, diagnostics::Code::E108);
}

#[test]
fn enum_arity_checked() {
    let code =
        lower_err("enum Option<T> { None, Some(T) } fn F(): Int { let x = Some(1, 2) return 0 }");
    assert_eq!(code, diagnostics::Code::E108);
}

#[test]
fn tuple_for_lowes() {
    let m = compile("fn F(p: Array): Int { let t = 0 for (a, b) in p { t += 1 } return t }");
    assert!(m.functions[0].blocks.len() > 3);
}

#[test]
fn tuple_for_over_range_fails() {
    let code = lower_err("fn F(): Int { for (a, b) in 0..10 { } return 0 }");
    assert_eq!(code, diagnostics::Code::E108);
}

#[test]
fn e201_unsafe_call() {
    let code = lower_err("unsafe fn R(): Int { return 1 } fn F(): Int { return R() }");
    assert_eq!(code, diagnostics::Code::E201);
}

#[test]
fn e201_allowed_in_unsafe() {
    compile("unsafe fn R(): Int { return 1 } fn F(): Int { unsafe { return R() } }");
    compile("unsafe fn R(): Int { return 1 } unsafe fn S(): Int { return R() }");
}

#[test]
fn e202_address_of() {
    let code = lower_err("fn F(): Int { let x = 1 let p = &x return 0 }");
    assert_eq!(code, diagnostics::Code::E202);
}

#[test]
fn unsafe_pointer_arith_compiles() {
    compile("fn F(): Int { unsafe { let x = 1 let p = &x let q = p + 1 return 0 } }");
}

#[test]
fn pointer_mul_rejected() {
    let code = lower_err("fn F(): Int { unsafe { let x = 1 let p = &x let q = p * 2 return 0 } }");
    assert_eq!(code, diagnostics::Code::E108);
}

#[test]
fn e202_pointer_param_arith() {
    let code = lower_err("fn F(p: Pointer): Int { let q = p + 1 return 0 }");
    assert_eq!(code, diagnostics::Code::E202);
}

const SECRET: &str = "class Point { let x: Int; private let secret: Int; init(x: Int, s: Int) { this.x = x; this.secret = s; } fn get(): Int { return this.secret; } }";

#[test]
fn internal_access_needs_no_modifier() {
    compile(&format!(
        "{SECRET} fn Main(): Int {{ let pt = new Point(1, 2); return pt.x; }}"
    ));
}

#[test]
fn private_read_inside_class_ok() {
    compile(&format!(
        "{SECRET} fn Main(): Int {{ let pt = new Point(1, 2); return pt.get(); }}"
    ));
}

#[test]
fn private_field_read_outside_fails() {
    let code = lower_err(&format!(
        "{SECRET} fn Main(): Int {{ let pt = new Point(1, 2); return pt.secret; }}"
    ));
    assert_eq!(code, diagnostics::Code::E203);
}

#[test]
fn private_field_write_outside_fails() {
    let code = lower_err(&format!(
        "{SECRET} fn Main(): Int {{ let pt = new Point(1, 2); pt.secret = 9; return 0; }}"
    ));
    assert_eq!(code, diagnostics::Code::E203);
}

#[test]
fn private_method_call_outside_fails() {
    let code = lower_err(
        "class A { private fn hid(): Int { return 1 } } fn Main(): Int { let a = new A(); return a.hid(); }",
    );
    assert_eq!(code, diagnostics::Code::E203);
}

#[test]
fn private_method_call_inside_ok() {
    compile(
        "class A { private fn hid(): Int { return 1 } fn show(): Int { return this.hid(); } } fn Main(): Int { let a = new A(); return a.show(); }",
    );
}

#[test]
fn public_member_access_ok() {
    compile("class A { public let x: Int; } fn Main(): Int { let a = new A(); return a.x; }");
}

#[test]
fn unknown_static_member_names_type_and_member() {
    let src = "pub struct Features { let a: Int; let b: Int } fn Main(): Int { let f = Features.default_(); return f.a; }";
    let m = support::resolve_for_lowering(src);
    let e = lower::lower(&m).expect_err("missing static member must fail");
    assert_eq!(e.code, diagnostics::Code::E108);
    assert!(e.message.contains("default_"), "{}", e.message);
    assert!(e.message.contains("Features"), "{}", e.message);
    assert!(!e.message.contains("unknown `"), "{}", e.message);
    let span = e.span.expect("diagnostic span");
    let member_start = src.find("default_").expect("member in source") as u32;
    assert_eq!(span.start, member_start, "{}", e.message);
    assert_eq!(span.end, member_start + "default_".len() as u32);
}

#[test]
fn static_member_call_on_struct_lowers() {
    compile(
        "pub struct Features { let a: Int; let b: Int; static fn default_(): Features { return Features(3, 4); } } fn Main(): Int { let f = Features.default_(); return f.a; }",
    );
}

#[test]
fn array_literal_typed() {
    use lir::instr::{Instr, LirType};
    let m = compile("fn F(): Int { let a = [10, 20]; return 0; }");
    let mut saw_new = false;
    let mut pushes = 0;
    for b in &m.functions[0].blocks {
        for i in &b.instrs {
            match i {
                Instr::ArrayNew {
                    dst: _,
                    cap,
                    elem_size,
                    ..
                } => {
                    saw_new = true;
                    assert_eq!((*cap, *elem_size), (2, 8));
                }
                Instr::ArrayPush { elem_size, .. } => {
                    pushes += 1;
                    assert_eq!(*elem_size, 8);
                }
                _ => {}
            }
        }
    }
    assert!(saw_new && pushes == 2);
    assert!(matches!(
        m.functions[0].locals.iter().find(|t| matches!(t, LirType::Array(_))),
        Some(LirType::Array(inner)) if **inner == LirType::I64
    ));
}

#[test]
fn nested_literal_leading_empty_keeps_concrete_elem_ty() {
    use lir::instr::LirType;
    let m = compile(
        "fn F(): Int { let t: Array<Array<String>> = [[], [\"gammaField\"]]; return t[1][0].length(); }",
    );
    let want = LirType::Array(std::sync::Arc::new(LirType::Array(std::sync::Arc::new(
        LirType::Str,
    ))));
    assert!(
        m.functions[0].locals.contains(&want),
        "leading empty inner literal must not pin the outer element type to Array<Any>: {:?}",
        m.functions[0].locals
    );
    let m3 = compile(
        "fn F(): Int { let t: Array<Array<Array<String>>> = [[[]], [[\"deepField\"]]]; return t[0][0].length(); }",
    );
    let want3 = LirType::Array(std::sync::Arc::new(LirType::Array(std::sync::Arc::new(
        LirType::Array(std::sync::Arc::new(LirType::Str)),
    ))));
    assert!(
        m3.functions[0].locals.contains(&want3),
        "three-level leading empty must merge recursively: {:?}",
        m3.functions[0].locals
    );
}

#[test]
fn array_annotation_parameterized() {
    use lir::instr::LirType;
    let m = compile("fn F(a: Array<Int>): Int { return 0; }");
    assert!(matches!(&m.functions[0].params[0], LirType::Array(inner) if **inner == LirType::I64));
}

#[test]
fn array_length_and_push_lower() {
    use lir::instr::Instr;
    let m = compile("fn F(): Int { let a = [1]; a.push(2); return a.length; }");
    let mut saw_push = false;
    let mut saw_len = false;
    for b in &m.functions[0].blocks {
        for i in &b.instrs {
            match i {
                Instr::ArrayPush { .. } => saw_push = true,
                Instr::ArrayLen { .. } => saw_len = true,
                _ => {}
            }
        }
    }
    assert!(saw_push && saw_len);
}

#[test]
fn array_index_get_set() {
    use lir::instr::Instr;
    let m = compile("fn F(): Int { let a = [1, 2]; a[0] = 9; return a[0]; }");
    let mut saw_get = false;
    let mut saw_set = false;
    for b in &m.functions[0].blocks {
        for i in &b.instrs {
            match i {
                Instr::ArrayGet { elem_size, .. } => {
                    saw_get = true;
                    assert_eq!(*elem_size, 8);
                }
                Instr::ArraySet { elem_size, .. } => {
                    saw_set = true;
                    assert_eq!(*elem_size, 8);
                }
                _ => {}
            }
        }
    }
    assert!(saw_get && saw_set);
}

#[test]
fn array_dtor_synthesized_for_objects() {
    let m = compile(
        "class B { let v: Int; init(v: Int) { this.v = v; } } fn F(): Int { let a = [new B(1)]; return 0; }",
    );
    assert!(
        m.array_dtors
            .values()
            .any(|id| m.functions[*id].name.starts_with("__arrdtor_"))
    );
}

#[test]
fn array_no_dtor_for_ints() {
    let m = compile("fn F(): Int { let a = [1, 2]; return 0; }");
    assert!(!m.array_dtors.contains_key("i64"));
}

#[test]
fn for_over_array_uses_len_check() {
    use lir::instr::{Instr, Terminator};
    let m = compile("fn F(a: Array<Int>): Int { let t = 0; for x in a { t = t + x; } return t; }");
    let mut saw_len = false;
    let mut saw_get = false;
    for b in &m.functions[0].blocks {
        for i in &b.instrs {
            match i {
                Instr::ArrayLen { .. } => saw_len = true,
                Instr::ArrayGet { .. } => saw_get = true,
                _ => {}
            }
        }
        let _ = &b.term as &Terminator;
    }
    assert!(saw_len && saw_get);
}

#[test]
fn float_strict_fast_casts_are_copies() {
    use lir::instr::{FloatKind, Instr, LirType};
    let m = compile("fn F(c: Float): Float { let f = c.asFast(); return f.asStrict(); }");
    let mut copies = 0;
    for b in &m.functions[0].blocks {
        for i in &b.instrs {
            if matches!(i, Instr::Copy { .. }) {
                copies += 1;
            }
        }
    }
    assert!(copies >= 2);
    assert!(matches!(
        m.functions[0].locals.as_slice(),
        _ if m.functions[0].locals.contains(&LirType::F64(FloatKind::Fast))
            && m.functions[0].locals.contains(&LirType::F64(FloatKind::Strict))
    ));
}

#[test]
fn float_int_conversions() {
    use lir::instr::{ConvertKind, FloatKind, Instr};
    let m = compile("fn F(x: Int, y: Float): Int { let f = Float(x); return Int(y); }");
    let mut saw_to_float = false;
    let mut saw_to_int = false;
    for b in &m.functions[0].blocks {
        for i in &b.instrs {
            match i {
                Instr::Convert {
                    kind: ConvertKind::IntToFloat(FloatKind::Strict),
                    ..
                } => saw_to_float = true,
                Instr::Convert {
                    kind: ConvertKind::FloatToInt,
                    ..
                } => saw_to_int = true,
                _ => {}
            }
        }
    }
    assert!(saw_to_float && saw_to_int);
}

#[test]
fn float_fast_mix_rejected() {
    assert_eq!(
        lower_err("fn F(a: Float, b: FastFloat): Float { return a + b }"),
        diagnostics::Code::E305
    );
}

#[test]
fn float_literal_method_base() {
    let m = compile("fn F(): Float { return 2.0.asFast(); }");
    assert!(
        m.functions[0]
            .blocks
            .iter()
            .flat_map(|b| b.instrs.iter())
            .any(|i| matches!(i, lir::instr::Instr::Copy { .. }))
    );
}

#[test]
fn enum_dtor_synthesized_for_owned_payload() {
    let m = compile("enum Msg { Blank, Text(Str) } fn F(): Int { return 0; }");
    let ei = m.enums.iter().position(|e| &*e.name == "Msg").unwrap();
    let id = m.enums[ei]
        .dtor
        .expect("enum with Str payload needs a dtor");
    assert!(m.functions[id].name.starts_with("__enum_dtor_"));
}

#[test]
fn enum_dtor_skipped_for_plain_payload() {
    let m = compile("enum Shape { None, Circle(Int) } fn F(): Int { return 0; }");
    let ei = m.enums.iter().position(|e| &*e.name == "Shape").unwrap();
    assert!(m.enums[ei].dtor.is_none());
}

#[test]
fn enum_tag_and_payload_lowered() {
    use lir::instr::Instr;
    let m = compile(
        "enum Msg { Blank, Text(Str) } fn Len(m: Msg): Int { switch m { case .Blank: return 0; case .Text(t): return 1; } }",
    );
    let f = m.functions.iter().find(|f| &*f.name == "Len").unwrap();
    assert!(
        f.blocks
            .iter()
            .flat_map(|b| b.instrs.iter())
            .any(|i| matches!(i, Instr::EnumPayload { .. }))
    );
    let ei = m.enums.iter().position(|e| &*e.name == "Msg").unwrap();
    let dtor = &m.functions[m.enums[ei].dtor.unwrap()];
    assert!(
        dtor.blocks
            .iter()
            .flat_map(|b| b.instrs.iter())
            .any(|i| matches!(i, Instr::EnumTag { .. }))
    );
}

#[test]
fn float_field_arith_stays_float() {
    use lir::instr::{ArithOp, Instr, NumKind};
    let m = compile("record Vec2(x: Float, y: Float) fn F(v: Vec2): Float { return v.x + v.y; }");
    let f = m.functions.iter().find(|f| &*f.name == "F").unwrap();
    let mut saw_float_add = false;
    for b in &f.blocks {
        for i in &b.instrs {
            if let Instr::Arith {
                op: ArithOp::Add,
                kind: NumKind::Float(_),
                ..
            } = i
            {
                saw_float_add = true;
            }
        }
    }
    assert!(saw_float_add);
}

#[test]
fn thread_spawn_join_lower() {
    use lir::instr::Instr;
    let dir = crate::scratch::dir("lir");
    std::fs::write(dir.join("main.rnx"), "fn worker(): Int { return 1; } fn Main(): Int { let h = Thread.spawn(worker); return h.join().unwrap(); }").unwrap();
    let g = frontend::modules::ModuleGraph::build(&dir.join("main.rnx"))
        .unwrap_or_else(|e| panic!("{e}"));
    let mut m = g.resolve().unwrap_or_else(|e| panic!("{e}"));
    let d = frontend::desugar::desugar(&mut m);
    assert!(d.is_empty(), "{d:?}");
    let m = lower::lower(&m).unwrap_or_else(|e| panic!("{e}"));
    let f = m.functions.iter().find(|f| &*f.name == "Main").unwrap();
    let mut saw_spawn = false;
    let mut saw_enum = false;
    let mut saw_worker_closure = false;
    for b in &f.blocks {
        for i in &b.instrs {
            match i {
                Instr::ClosureNew { func, .. } => {
                    if &*m.functions[*func].name == "worker" {
                        saw_worker_closure = true;
                    }
                }
                Instr::ThreadSpawn { closure, .. } => {
                    saw_spawn = true;
                    assert!(closure.is_some());
                }
                Instr::EnumNew { .. } => saw_enum = true,
                _ => {}
            }
        }
    }
    assert!(saw_spawn && saw_enum && saw_worker_closure);
}

fn lower_graph(src: &str, tag: &str) -> lir::instr::Module {
    let dir = crate::scratch::dir(tag);
    std::fs::write(dir.join("main.rnx"), src).unwrap();
    let g = frontend::modules::ModuleGraph::build(&dir.join("main.rnx"))
        .unwrap_or_else(|e| panic!("{e}"));
    let mut m = g.resolve().unwrap_or_else(|e| panic!("{e}"));
    let d = frontend::desugar::desugar(&mut m);
    assert!(d.is_empty(), "{d:?}");
    lower::lower(&m).unwrap_or_else(|e| panic!("{e}"))
}

fn main_dyns(m: &lir::instr::Module) -> Vec<String> {
    let f = m.functions.iter().find(|f| &*f.name == "Main").unwrap();
    f.blocks
        .iter()
        .flat_map(|b| b.instrs.iter())
        .filter_map(|i| match i {
            lir::instr::Instr::Call(call) => match &call.target {
                lir::instr::CallTarget::Dyn { method, .. } => Some(method.to_string()),
                _ => None,
            },
            _ => None,
        })
        .collect()
}

fn main_array_locals(m: &lir::instr::Module) -> Vec<lir::instr::LirType> {
    let f = m.functions.iter().find(|f| &*f.name == "Main").unwrap();
    f.locals
        .iter()
        .filter(|t| matches!(t, lir::instr::LirType::Array(_)))
        .cloned()
        .collect()
}

#[test]
fn pushed_thread_array_element_join_is_static() {
    use lir::instr::LirType;
    let m = lower_graph(
        "fn worker(): Int { return 1; }\nfn Main(): Int {\n    let hs: Array<Thread> = [];\n    hs.push(Thread.spawn((): Int => worker()));\n    let r = hs[0].join();\n    return 0;\n}\n",
        "lir-thread-array",
    );
    assert!(
        main_dyns(&m).is_empty(),
        "array element join must not stay dynamic"
    );
    assert!(
        main_array_locals(&m).contains(&LirType::Array(std::sync::Arc::new(LirType::I64))),
        "bare `Thread` names the raw handle: {:?}",
        main_array_locals(&m)
    );
}

#[test]
fn imported_thread_array_element_join_is_static() {
    use lir::instr::LirType;
    let m = lower_graph(
        "import { Thread } from \"@std/sync\";\nfn worker(): Int { return 1; }\nfn Main(): Int {\n    let hs: Array<Thread> = [];\n    hs.push(Thread.spawn(worker));\n    let r = hs[0].join();\n    return 0;\n}\n",
        "lir-imported-thread-array",
    );
    assert!(
        main_dyns(&m).is_empty(),
        "imported Thread array element join must not stay dynamic"
    );
    assert!(
        main_array_locals(&m).contains(&LirType::Array(std::sync::Arc::new(LirType::Obj(
            "std.sync.Thread".into()
        )))),
        "imported `Thread` names the class: {:?}",
        main_array_locals(&m)
    );
}

#[test]
fn class_array_element_method_is_static() {
    use lir::instr::LirType;
    let m = lower_graph(
        "class Box { let n: Int = 0; fn get(): Int { return this.n; } }\nfn Main(): Int {\n    let xs: Array<Box> = [];\n    xs.push(new Box());\n    let i = 0;\n    return xs[i].get();\n}\n",
        "lir-class-array",
    );
    assert!(
        main_dyns(&m).is_empty(),
        "class array element method must not stay dynamic"
    );
    assert!(
        main_array_locals(&m).contains(&LirType::Array(std::sync::Arc::new(LirType::Obj("Box".into())))),
        "{:?}",
        main_array_locals(&m)
    );
}

#[test]
fn untyped_empty_array_element_call_stays_dynamic() {
    let m = lower_graph(
        "class Box { let n: Int = 0; fn get(): Int { return this.n; } }\nfn Main(): Int {\n    let xs = [];\n    xs.push(new Box());\n    return xs[0].get();\n}\n",
        "lir-untyped-array",
    );
    assert_eq!(
        main_dyns(&m),
        vec!["get".to_string()],
        "bare `[]` stays `Array<Any>`"
    );
}

#[test]
fn enum_eq_compares_tags() {
    use lir::instr::{CmpOp, Instr, NumKind};
    let m = compile("enum M { Read, Write } fn F(a: M, b: M): Bool { return a == b; }");
    let f = m.functions.iter().find(|f| &*f.name == "F").unwrap();
    let mut saw_tag = 0;
    let mut saw_cmp = false;
    for b in &f.blocks {
        for i in &b.instrs {
            match i {
                Instr::EnumTag { .. } => saw_tag += 1,
                Instr::Cmp {
                    op: CmpOp::Eq,
                    kind: NumKind::Int,
                    ..
                } => saw_cmp = true,
                _ => {}
            }
        }
    }
    assert_eq!(saw_tag, 2);
    assert!(saw_cmp);
}

#[test]
fn void_fn_implicit_return_terminates_cleanly() {
    let m = compile("fn Main() { println!(\"hi\") }");
    let f = m.functions.iter().find(|f| &*f.name == "Main").unwrap();
    assert!(!f.blocks.is_empty());
    assert!(
        f.blocks
            .iter()
            .all(|b| matches!(b.term, lir::instr::Terminator::Ret(_)))
    );
    assert!(
        f.blocks
            .iter()
            .all(|b| !matches!(b.term, lir::instr::Terminator::Unreachable { .. }))
    );
}

#[test]
fn throw_terminated_fn_has_no_synthetic_trap() {
    let m = compile("fn Main() { throw 0 }");
    let f = m.functions.iter().find(|f| &*f.name == "Main").unwrap();
    assert!(
        f.blocks
            .iter()
            .all(|b| !matches!(b.term, lir::instr::Terminator::Unreachable { .. }))
    );
}

#[test]
fn missing_return_on_value_fn_fails_compile() {
    let code = lower_err("fn F(): Int { let x = 1 }");
    assert_eq!(code, diagnostics::Code::E108);
}

#[test]
fn value_fn_both_branches_return_compiles() {
    let m = compile("fn F(c: Bool): Int { if c { return 1 } else { return 2 } }");
    let f = m.functions.iter().find(|f| &*f.name == "F").unwrap();
    assert!(f.blocks.iter().all(|b| match &b.term {
        lir::instr::Terminator::Unreachable { span } => *span != lir::instr::UNKNOWN_SPAN,
        _ => true,
    }));
}

#[test]
fn verify_rejects_spanless_unreachable() {
    use lir::instr::{Block, Function, LirType, Terminator, UNKNOWN_SPAN};
    let f = Function {
        name: "F".into(),
        params: std::sync::Arc::from(vec![]),
        sig_params: std::sync::Arc::from(vec![]),
        ret: LirType::Void,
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
        locals: vec![],
        blocks: vec![Block {
            instrs: vec![],
            term: Terminator::Unreachable { span: UNKNOWN_SPAN },
        }],
    };
    let m = lir::instr::Module {
        functions: vec![f],
        ..Default::default()
    };
    let diags = verify::verify(&m);
    assert!(diags.iter().any(|d| d.code == diagnostics::Code::E108));
}

#[test]
fn target_feature_attrs_accumulate_in_order() {
    let m = compile(
        "#[TargetFeature(\"avx2\", \"fma\")]\n#[TargetFeature(\"bmi2\")]\nfn F(): Int { return 1 }",
    );
    let f = m.functions.iter().find(|f| &*f.name == "F").expect("F");
    let got: Vec<&str> = f.target_features.iter().map(|s| &**s).collect();
    assert_eq!(got, vec!["avx2", "fma", "bmi2"]);
}

#[test]
fn nested_submodule_import_lowers_under_mangled_name() {
    let src = "import { statusCode, isSuccess } from \"@std/net/http\";\nfn Main(): Int { let code = statusCode(\"HTTP/1.1 200 OK\"); if (isSuccess(code)) { return code; } return 0 - 1; }\n";
    let mut m = frontend::modules::ModuleGraph::from_source(src).unwrap_or_else(|e| panic!("{e}"));
    let d = frontend::desugar::desugar(&mut m);
    assert!(d.is_empty(), "{d:?}");
    let out = lower::lower(&m).unwrap_or_else(|e| panic!("{e}"));
    let v = verify::verify(&out);
    assert!(v.is_empty(), "{v:?}");
    let names: Vec<&str> = out.functions.iter().map(|f| &*f.name).collect();
    assert!(names.contains(&"std.net.http.statusCode"), "{names:?}");
    assert!(names.contains(&"std.net.http.isSuccess"), "{names:?}");
    assert!(names.contains(&"Main"), "{names:?}");
}

#[test]
fn block_void_statement_fails() {
    let code = lower_err(
        "class Box { fn addChild(c: Box) {} fn make(): Box { return this } fn noise(): Void {} } fn F(b: Box) { b.make() { b.noise() } }",
    );
    assert_eq!(code, diagnostics::Code::E108);
}

#[test]
fn block_add_child_statement_is_allowed() {
    compile(
        "class Box { fn addChild(c: Box) {} fn make(): Box { return this } } fn F(b: Box) { let c = b b.make() { b.addChild(c) } }",
    );
}

#[test]
fn collection_block_lowers_to_array() {
    let m = compile(
        r#"fn F(children: Array<Int>): Int { return children.length() }
fn Main(): Int {
  let n = F {
    1
    2
    for i in 0..3 { i }
  }
  return n
}"#,
    );
    let mut new = 0;
    let mut push = 0;
    for f in &m.functions {
        for b in &f.blocks {
            for i in &b.instrs {
                match i {
                    lir::instr::Instr::ArrayNew { .. } => new += 1,
                    lir::instr::Instr::ArrayPush { .. } => push += 1,
                    _ => {}
                }
            }
        }
    }
    assert!(new >= 1, "collection block allocates an array");
    assert!(push >= 3, "block elements and loop bodies push");
}

#[test]
fn collection_block_slots_lower() {
    let m = compile(
        r#"fn F(title: Array<Int>, children: Array<Int>): Int {
  return title.length() + children.length()
}
fn Main(): Int {
  let n = F {
    title: { 1 2 }
    3
  }
  return n
}"#,
    );
    let arrays = count_instrs(&m, |i| matches!(i, lir::instr::Instr::ArrayNew { .. }));
    let pushes = count_instrs(&m, |i| matches!(i, lir::instr::Instr::ArrayPush { .. }));
    assert_eq!(arrays, 2, "title and children each allocate an array");
    assert_eq!(pushes, 3, "two title slots plus one child");
}

#[test]
fn collection_block_rejects_wrong_element_type() {
    let mut m = frontend::parser::Parser::parse_module(
        r#"fn F(children: Array<String>): Int { return children.length() }
fn Main(): Int { let n = F { 1 } return n }"#,
    )
    .expect("parse");
    let d = frontend::desugar::desugar(&mut m);
    assert!(d.is_empty(), "{d:?}");
    assert!(lower::lower(&m).is_err(), "Int is not a String element");
}

#[test]
fn collection_block_rejects_return() {
    let mut m = frontend::parser::Parser::parse_module(
        r#"fn F(children: Array<Int>): Int { return children.length() }
fn Main(): Int { let n = F { return 1 } return n }"#,
    )
    .expect("parse");
    let d = frontend::desugar::desugar(&mut m);
    assert!(d.is_empty(), "{d:?}");
    assert!(
        lower::lower(&m).is_err(),
        "return cannot leave a collection block"
    );
}

#[test]
fn collection_block_rejects_defer() {
    let mut m = frontend::parser::Parser::parse_module(
        r#"fn F(children: Array<Int>): Int { return children.length() }
fn Main(): Int { let n = F { defer { } 1 } return n }"#,
    )
    .expect("parse");
    let d = frontend::desugar::desugar(&mut m);
    assert!(d.is_empty(), "{d:?}");
    assert!(
        lower::lower(&m).is_err(),
        "defer cannot live in a collection block"
    );
}

#[test]
fn collection_block_rejects_throw() {
    let mut m = frontend::parser::Parser::parse_module(
        r#"fn F(children: Array<Int>): Int { return children.length() }
fn Main(): Int { let n = F { throw 1 } return n }"#,
    )
    .expect("parse");
    let d = frontend::desugar::desugar(&mut m);
    assert!(d.is_empty(), "{d:?}");
    assert!(
        lower::lower(&m).is_err(),
        "throw cannot leave a collection block"
    );
}

#[test]
fn collection_slots_use_their_own_element_type() {
    let m = compile(
        r#"fn F(title: Array<String>, children: Array<Int>): Int {
  return title.length() + children.length()
}
fn Main(): Int {
  let n = F {
    title: { "a" "b" }
    3
  }
  return n
}"#,
    );
    let arrays = count_instrs(&m, |i| matches!(i, lir::instr::Instr::ArrayNew { .. }));
    let pushes = count_instrs(&m, |i| matches!(i, lir::instr::Instr::ArrayPush { .. }));
    assert_eq!(arrays, 2, "title and children each allocate an array");
    assert_eq!(pushes, 3, "two title slots plus one child");
}

#[test]
fn collection_slot_rejects_wrong_element_type() {
    let mut m = frontend::parser::Parser::parse_module(
        r#"fn F(title: Array<String>, children: Array<Int>): Int {
  return title.length() + children.length()
}
fn Main(): Int { let n = F { title: { 1 } 2 } return n }"#,
    )
    .expect("parse");
    let d = frontend::desugar::desugar(&mut m);
    assert!(d.is_empty(), "{d:?}");
    assert!(
        lower::lower(&m).is_err(),
        "slot element must match its own array"
    );
}

#[test]
fn collection_spread_rejects_boxed_any_into_concrete() {
    let mut m = frontend::parser::Parser::parse_module(
        r#"fn F(children: Array<String>): Int { return children.length() }
fn Main(): Int {
  let any: Array<Any> = [1]
  let n = F { ...any }
  return n
}"#,
    )
    .expect("parse");
    let d = frontend::desugar::desugar(&mut m);
    assert!(d.is_empty(), "{d:?}");
    assert!(
        lower::lower(&m).is_err(),
        "Array<Any> cannot be spread into Array<String>"
    );
}

#[test]
fn collection_blocks_work_on_instance_and_this_methods() {
    let m = compile(
        r#"class C {
  fn make(children: Array<Int>): Int { return children.length() }
  fn run(): Int { return this.make { 1 2 } }
}
fn Main(): Int {
  let c = new C()
  let n = c.make { 1 2 3 }
  return n + c.run()
}"#,
    );
    assert!(m.functions.iter().any(|f| f.name.contains("C.make")));
}

#[test]
fn collection_slot_rejects_non_array_parameter() {
    let mut m = frontend::parser::Parser::parse_module(
        r#"fn F(title: String, children: Array<Int>): Int { return children.length() }
fn Main(): Int { let n = F { title: { "a" } 1 } return n }"#,
    )
    .expect("parse");
    let d = frontend::desugar::desugar(&mut m);
    assert!(d.is_empty(), "{d:?}");
    assert!(
        lower::lower(&m).is_err(),
        "a slot must name an array parameter"
    );
}

#[test]
fn collection_slot_rejects_children_duplicate() {
    let mut m = frontend::parser::Parser::parse_module(
        r#"fn F(children: Array<Int>): Int { return children.length() }
fn Main(): Int { let n = F { children: { 1 } 2 } return n }"#,
    )
    .expect("parse");
    let d = frontend::desugar::desugar(&mut m);
    assert!(d.is_empty(), "{d:?}");
    assert!(
        lower::lower(&m).is_err(),
        "children cannot be both unnamed and named"
    );
}

#[test]
fn collection_block_rejects_generic_array_parameter() {
    let mut m = frontend::parser::Parser::parse_module(
        r#"fn F<T>(children: Array<T>): Int { return children.length() }
fn Main(): Int { let n = F { 1 } return n }"#,
    )
    .expect("parse");
    let d = frontend::desugar::desugar(&mut m);
    assert!(d.is_empty(), "{d:?}");
    assert!(
        lower::lower(&m).is_err(),
        "generic collection arrays are rejected"
    );
}

#[test]
fn collection_block_rejects_throwing_calls() {
    let mut m = frontend::parser::Parser::parse_module(
        r#"fn risky(): Int throws { throw 1 }
fn F(children: Array<Int>): Int { return children.length() }
fn Main(): Int { let n = F { risky() } return n }"#,
    )
    .expect("parse");
    let d = frontend::desugar::desugar(&mut m);
    assert!(d.is_empty(), "{d:?}");
    assert!(
        lower::lower(&m).is_err(),
        "throwing calls are rejected in collection blocks"
    );
}

#[test]
fn collection_block_allows_non_throwing_local_closure() {
    let m = compile(
        r#"fn F(children: Array<Any>): Int { return children.length() }
fn Main(): Int {
  let f: fn(Int): Int = (x: Int): Int => x + 1
  let n = F { f(1) }
  return n
}"#,
    );
    assert!(m.functions.iter().any(|f| f.name.contains("F")));
}

#[test]
fn collection_block_generic_non_array_uses_legacy_child_sink() {
    let m = compile(
        r#"class Box {
  fn addChild(c: Box) {}
}
fn wrap<T>(v: T): Box { return new Box() }
fn Main(): Int {
  let b = wrap(1) { new Box() }
  return 0
}"#,
    );
    assert!(m.functions.iter().any(|f| f.name.contains("wrap")));
}

fn constructed_classes(m: &lir::instr::Module, function: &str) -> Vec<String> {
    m.functions
        .iter()
        .find(|f| &*f.name == function)
        .expect(function)
        .blocks
        .iter()
        .flat_map(|b| b.instrs.iter())
        .filter_map(|instr| match instr {
            lir::instr::Instr::ObjNew { class, .. } => Some(m.classes[*class].name.to_string()),
            _ => None,
        })
        .collect()
}

const GENERIC_COUNTING: &str = r#"class Counting<T> {
  let value: T
  init(value: T) { this.value = value }
  fn value(): T { return this.value }
}
#[RustSpecialization(Counting, Int64)]
class CountingInt64 {
  let value: Int
  init(value: Int) { this.value = value }
  fn value(): Int { return this.value }
}
"#;

#[test]
fn generic_construction_selects_specialized_class() {
    let m = compile(&format!(
        "{GENERIC_COUNTING}fn Main(): Int {{
  let c = new Counting(5)
  let d = new Counting<Int>(7)
  if c.value() != 5 {{ return 1 }}
  if d.value() != 7 {{ return 2 }}
  return 0
}}"
    ));
    assert_eq!(
        constructed_classes(&m, "Main"),
        ["CountingInt64", "CountingInt64"]
    );
}

#[test]
fn explicit_type_name_selects_the_monomorph_with_the_same_slot() {
    let m = compile(&format!(
        "{GENERIC_COUNTING}#[RustSpecialization(Counting, Int32)]
class CountingInt32 {{
  let value: Int
  init(value: Int) {{ this.value = value }}
  fn value(): Int {{ return this.value }}
}}
fn Main(): Int {{
  let small = new Counting<Int32>(5)
  let wide = new Counting<Int64>(7)
  let plain = new Counting(9)
  if small.value() != 5 {{ return 1 }}
  if wide.value() != 7 {{ return 2 }}
  if plain.value() != 9 {{ return 3 }}
  return 0
}}"
    ));
    assert_eq!(
        constructed_classes(&m, "Main"),
        ["CountingInt32", "CountingInt64", "CountingInt64"]
    );
}

#[test]
fn annotated_local_uses_the_specialized_class() {
    let m = compile(&format!(
        "{GENERIC_COUNTING}fn Main(): Int {{
  let c: Counting<Int> = new Counting(5)
  if c.value() != 5 {{ return 1 }}
  return 0
}}"
    ));
    assert_eq!(constructed_classes(&m, "Main"), ["CountingInt64"]);
    let main = m.functions.iter().find(|f| &*f.name == "Main").expect("Main");
    let calls: Vec<String> = main
        .blocks
        .iter()
        .flat_map(|b| b.instrs.iter())
        .filter_map(|instr| match instr {
            lir::instr::Instr::Call(call) => match &call.target {
                lir::instr::CallTarget::Fn(index) => {
                    m.functions.get(*index).map(|f| f.name.to_string())
                }
                _ => None,
            },
            _ => None,
        })
        .collect();
    assert!(
        calls
            .iter()
            .any(|name| name.contains("CountingInt64.value")),
        "{calls:?}"
    );
}

#[test]
fn annotated_bridge_return_uses_the_specialized_class() {
    let m = compile(&format!(
        "{GENERIC_COUNTING}fn wrap(handle: Int, tag: Int): Counting<Int> {{ return new Counting(handle) }}
fn Main(): Int {{
  let c: Counting<Int> = wrap(1, 0)
  if c.value() != 1 {{ return 1 }}
  return 0
}}"
    ));
    let main = m.functions.iter().find(|f| &*f.name == "Main").expect("Main");
    let calls: Vec<String> = main
        .blocks
        .iter()
        .flat_map(|b| b.instrs.iter())
        .filter_map(|instr| match instr {
            lir::instr::Instr::Call(call) => match &call.target {
                lir::instr::CallTarget::Fn(index) => {
                    m.functions.get(*index).map(|f| f.name.to_string())
                }
                _ => None,
            },
            _ => None,
        })
        .collect();
    assert!(
        calls
            .iter()
            .any(|name| name.contains("CountingInt64.value")),
        "{calls:?}"
    );
}

#[test]
fn untagged_class_is_not_a_specialization() {
    let m = compile(&format!(
        "{GENERIC_COUNTING}class CountingInt32 {{
  let value: Int
  init(value: Int) {{ this.value = value }}
  fn value(): Int {{ return this.value }}
}}
fn Main(): Int {{
  let c = new Counting<Int32>(5)
  return c.value()
}}"
    ));
    assert_eq!(constructed_classes(&m, "Main"), ["Counting"]);
}

#[test]
fn generic_construction_keeps_erased_class_without_a_specialization() {
    let m = compile(
        r#"class Counting<T> {
  let value: T
  init(value: T) { this.value = value }
  fn value(): T { return this.value }
}
fn Main(): Int {
  let c = new Counting(5)
  let base: Int = c.value()
  return base
}"#,
    );
    assert_eq!(constructed_classes(&m, "Main"), ["Counting"]);
}

#[test]
fn collection_block_rejects_throwing_constructor() {
    let mut m = frontend::parser::Parser::parse_module(
        r#"class C { init() { throw 1 } }
fn F(children: Array<Int>): Int { return children.length() }
fn Main(): Int { let n = F { new C() } return n }"#,
    )
    .expect("parse");
    let d = frontend::desugar::desugar(&mut m);
    assert!(d.is_empty(), "{d:?}");
    assert!(
        lower::lower(&m).is_err(),
        "throwing constructors are rejected"
    );
}

#[test]
fn collection_block_rejects_break_leaving_the_block() {
    let mut m = frontend::parser::Parser::parse_module(
        r#"fn F(children: Array<Int>): Int { return children.length() }
fn Main(): Int {
  while true {
    let n = F { break }
    return n
  }
  return 0
}"#,
    )
    .expect("parse");
    let d = frontend::desugar::desugar(&mut m);
    assert!(d.is_empty(), "{d:?}");
    assert!(
        lower::lower(&m).is_err(),
        "break cannot leave a collection block"
    );
}

#[test]
fn collection_any_box_releases_temporaries() {
    let m = compile(
        r#"fn F(children: Array<Any>): Int { return children.length() }
fn Main(): Int {
  let n = F { 1 2 3 }
  return n
}"#,
    );
    let f = m
        .functions
        .iter()
        .find(|f| f.name.contains("Main"))
        .expect("Main lowered");
    let releases = f
        .blocks
        .iter()
        .flat_map(|b| b.instrs.iter())
        .filter(|i| matches!(i, lir::instr::Instr::Release { .. }))
        .count();
    assert!(
        releases >= 3,
        "boxed Any elements release their temporaries"
    );
}

#[test]
fn collection_block_rejects_throwing_extension_method() {
    let mut m = frontend::parser::Parser::parse_module(
        r#"class Box { init() {} }
extension Box {
  fn boom(): Int throws { throw 1 }
}
fn F(children: Array<Int>): Int { return children.length() }
fn Main(): Int { let b = new Box(); let n = F { b.boom() }; return n }"#,
    )
    .expect("parse");
    let d = frontend::desugar::desugar(&mut m);
    assert!(d.is_empty(), "{d:?}");
    assert!(
        lower::lower(&m).is_err(),
        "throwing extensions are rejected"
    );
}

#[test]
fn collection_block_allows_non_throwing_extension_method() {
    let m = compile(
        r#"class Box { init() {} }
extension Box {
  fn size(): Int { return 7 }
}
fn F(children: Array<Int>): Int { return children.length() }
fn Main(): Int { let b = new Box(); let n = F { b.size() }; return n }"#,
    );
    assert!(m.functions.iter().any(|f| f.name.contains("Main")));
}

#[test]
fn collection_block_rejects_throwing_optional_call() {
    let mut m = frontend::parser::Parser::parse_module(
        r#"class Box {
  init() {}
  fn boom(): Int throws { throw 1 }
}
fn F(children: Array<Int>): Int { return children.length() }
fn Main(): Int { let b: Box? = new Box(); let n = F { b?.boom() }; return n }"#,
    )
    .expect("parse");
    let d = frontend::desugar::desugar(&mut m);
    assert!(d.is_empty(), "{d:?}");
    assert!(
        lower::lower(&m).is_err(),
        "throwing optional calls are rejected"
    );
}

#[test]
fn collection_block_rejects_throwing_super_call() {
    let mut m = frontend::parser::Parser::parse_module(
        r#"class Base {
  init() {}
  fn go(): Int throws { throw 1 }
}
class Sub extends Base {
  init() { super() }
  fn run(): Int { return 1 }
}
fn F(children: Array<Int>): Int { return children.length() }
fn Main(): Int { let s = new Sub(); let n = F { s.go() }; return n }"#,
    )
    .expect("parse");
    let d = frontend::desugar::desugar(&mut m);
    assert!(d.is_empty(), "{d:?}");
    assert!(
        lower::lower(&m).is_err(),
        "throwing inherited calls are rejected"
    );
}

#[test]
fn collection_spread_lowers_into_the_target_array() {
    let m = compile(
        r#"fn F(children: Array<Int>): Int { return children.length() }
fn Main(): Int {
  let xs: Array<Int> = [1, 2]
  let n = F { ...xs 3 }
  return n
}"#,
    );
    let lens = count_instrs(&m, |i| matches!(i, lir::instr::Instr::ArrayLen { .. }));
    let pushes = count_instrs(&m, |i| matches!(i, lir::instr::Instr::ArrayPush { .. }));
    assert!(lens >= 1, "spread reads the source length");
    assert!(
        pushes >= 3,
        "spread loop and explicit element push into the block array"
    );
}

#[test]
fn collection_block_rejects_throwing_interface_method() {
    let mut m = frontend::parser::Parser::parse_module(
        r#"interface Op { fn run(): Int throws; }
class Add : Op {
  init() {}
  fn run(): Int throws { throw 1 }
}
fn F(children: Array<Int>): Int { return children.length() }
fn Main(): Int { let o: Op = new Add(); let n = F { o.run() }; return n }"#,
    )
    .expect("parse");
    let d = frontend::desugar::desugar(&mut m);
    assert!(d.is_empty(), "{d:?}");
    assert!(
        lower::lower(&m).is_err(),
        "throwing interface calls are rejected"
    );
}

#[test]
fn collection_block_allows_non_throwing_interface_method() {
    let m = compile(
        r#"interface Op { fn run(): Int; }
class Add : Op {
  init() {}
  fn run(): Int { return 1 }
}
fn F(children: Array<Int>): Int { return children.length() }
fn Main(): Int { let o: Op = new Add(); let n = F { o.run() }; return n }"#,
    );
    assert!(m.functions.iter().any(|f| f.name.contains("Main")));
}

#[test]
fn function_shadows_enum_variant_in_call_position() {
    let m = compile(
        r#"enum E { screen, other }
fn screen(a: Int, b: Int): Int { return a + b }
fn Main(): Int { return screen(1, 2) }"#,
    );
    assert!(m.functions.iter().any(|f| &*f.name == "screen"));
}

#[test]
fn bare_enum_variant_still_lowers() {
    let m = compile(
        r#"enum E { screen, other }
fn Main(): Int { let e: E = E.screen; return 0 }"#,
    );
    assert!(m.functions.iter().any(|f| &*f.name == "Main"));
}

#[test]
fn enum_variant_resolves_when_class_twin_exists() {
    let m = compile(
        r#"enum NokhwaBufferSize { Fixed(Int), Other }
class NokhwaBufferSize {
    let handle: Int
    init() { this.handle = 0 }
    static fn wrap(handle: Int): NokhwaBufferSize { return new NokhwaBufferSize() }
}
fn Main(): Int { let size = NokhwaBufferSize.Fixed(3); return 0 }"#,
    );
    assert!(m.functions.iter().any(|f| &*f.name == "Main"));
}

#[test]
fn class_dtor_releases_owned_fields() {
    let m = compile(
        "class Inner { let n: Int = 1 } class Outer { let i: Inner = new Inner() } fn Main(): Int { let o = new Outer(); return 0 }",
    );
    let dtor = m
        .functions
        .iter()
        .find(|f| &*f.name == "__dtor_Outer")
        .expect("Outer dtor");
    let releases = dtor
        .blocks
        .iter()
        .flat_map(|b| b.instrs.iter())
        .filter(|i| matches!(i, lir::instr::Instr::ReleaseField { .. }))
        .count();
    assert_eq!(releases, 1, "Outer dtor must release its Inner field");
}

#[test]
fn static_let_lowers_to_persistent_cell() {
    let m = compile(
        "fn Counter(): Int { static let n: Int = 10 n = n + 1 return n }",
    );
    assert_eq!(m.statics.len(), 2, "value cell plus init flag cell");
    assert_eq!(m.statics[0], lir::instr::LirType::I64);
    assert_eq!(m.statics[1], lir::instr::LirType::I64);
    let f = m
        .functions
        .iter()
        .find(|f| &*f.name == "Counter")
        .expect("Counter");
    assert!(f.blocks.len() >= 4, "blocks={}", f.blocks.len());
    let instrs: Vec<&lir::instr::Instr> = f
        .blocks
        .iter()
        .flat_map(|b| b.instrs.iter())
        .collect();
    assert!(
        instrs
            .iter()
            .any(|i| matches!(i, lir::instr::Instr::StaticLoad { slot: 0, .. })),
        "load branch must read the value cell"
    );
    assert!(
        instrs
            .iter()
            .any(|i| matches!(i, lir::instr::Instr::StaticStore { slot: 0, .. })),
        "initializer must store into the value cell"
    );
    assert!(
        instrs
            .iter()
            .any(|i| matches!(i, lir::instr::Instr::StaticStore { slot: 1, .. })),
        "initializer must set the init flag cell"
    );
}

#[test]
fn static_let_lowers_to_once_init_protocol() {
    let m = compile(
        "fn Counter(): Int { static let n: Int = 10 n = n + 1 return n }",
    );
    let f = m
        .functions
        .iter()
        .find(|f| &*f.name == "Counter")
        .expect("Counter");
    let instrs: Vec<&lir::instr::Instr> = f
        .blocks
        .iter()
        .flat_map(|b| b.instrs.iter())
        .collect();
    let names: Vec<&str> = instrs
        .iter()
        .filter_map(|i| match i {
            lir::instr::Instr::Call(call) => match &call.target {
                lir::instr::CallTarget::Builtin(n) => Some(&**n),
                _ => None,
            },
            _ => None,
        })
        .collect();
    for want in [
        "__rnx_sync_atomic_get",
        "__rnx_sync_atomic_cas",
        "__rnx_sync_atomic_set",
    ] {
        assert!(names.contains(&want), "missing {want}: {names:?}");
    }
    let once_id = 4_611_686_018_427_387_904i64 + 1;
    assert!(
        instrs.iter().any(|i| matches!(
            i,
            lir::instr::Instr::Const {
                lit: lir::instr::Lit::Int(n),
                ..
            } if *n == once_id
        )),
        "once-state id must derive from the flag slot"
    );
}

#[test]
fn plain_let_has_no_static_cells() {
    let m = compile("fn Plain(): Int { let n: Int = 10 n = n + 1 return n }");
    assert!(m.statics.is_empty());
    let f = m
        .functions
        .iter()
        .find(|f| &*f.name == "Plain")
        .expect("Plain");
    assert!(!f.blocks.iter().flat_map(|b| b.instrs.iter()).any(|i| matches!(
        i,
        lir::instr::Instr::StaticLoad { .. } | lir::instr::Instr::StaticStore { .. }
    )));
}

#[test]
fn static_tuple_let_is_rejected() {
    let code = lower_err("fn F(): Int { static let p = (1, 2) return 0 }");
    assert_eq!(code.as_str(), "E108");
}

#[test]
fn threadlocal_let_lowers_to_tls_cells() {
    let m = compile(
        "fn Counter(): Int { threadlocal let n: Int = 10 n = n + 1 return n }",
    );
    assert_eq!(m.statics.len(), 2, "value cell plus init flag cell");
    let f = m
        .functions
        .iter()
        .find(|f| &*f.name == "Counter")
        .expect("Counter");
    let instrs: Vec<&lir::instr::Instr> = f
        .blocks
        .iter()
        .flat_map(|b| b.instrs.iter())
        .collect();
    assert!(
        instrs
            .iter()
            .any(|i| matches!(i, lir::instr::Instr::TlsLoad { slot: 0, .. })),
        "load branch must read the tls value cell"
    );
    assert!(
        instrs
            .iter()
            .any(|i| matches!(i, lir::instr::Instr::TlsStore { slot: 0, .. })),
        "initializer and assignment must store into the tls value cell"
    );
    assert!(
        instrs
            .iter()
            .any(|i| matches!(i, lir::instr::Instr::TlsStore { slot: 1, .. })),
        "initializer must set the tls init flag cell"
    );
    assert!(
        !instrs.iter().any(|i| matches!(
            i,
            lir::instr::Instr::StaticLoad { .. } | lir::instr::Instr::StaticStore { .. }
        )),
        "threadlocal lowering must not touch the shared static cells"
    );
    assert!(
        !instrs.iter().any(|i| matches!(
            i,
            lir::instr::Instr::Call(call)
                if matches!(&call.target, lir::instr::CallTarget::Builtin(n) if n.starts_with("__rnx_sync_atomic"))
        )),
        "threadlocal lowering is per-thread and needs no once protocol"
    );
}

#[test]
fn threadlocal_tuple_let_is_rejected() {
    let code = lower_err("fn F(): Int { threadlocal let p = (1, 2) return 0 }");
    assert_eq!(code.as_str(), "E108");
}

fn dtor_invalidates(m: &lir::instr::Module, class_name: &str) -> bool {
    let class = m
        .classes
        .iter()
        .find(|c| &*c.name == class_name)
        .unwrap_or_else(|| panic!("class {class_name} missing"));
    let id = class.dtor.unwrap_or_else(|| panic!("{class_name} has no dtor"));
    m.functions[id]
        .blocks
        .iter()
        .flat_map(|b| b.instrs.iter())
        .any(|i| matches!(i, lir::instr::Instr::GenRefInvalidate { .. }))
}

#[test]
fn plain_classes_elide_genref_invalidate() {
    let m = compile(
        r#"class Point { let x: Int = 3 let y: Int = 4 }
class Inner { let v: Int = 5 }
class Outer {
    let inner: Inner
    let s: String = "x"
    init() { this.inner = new Inner() }
}
fn Main(): Int {
    let acc = 0
    let i = 0
    while i < 10 {
        let p = new Point()
        let o = new Outer()
        acc += p.x + o.inner.v
        i += 1
    }
    return acc
}"#,
    );
    for name in ["Point", "Inner", "Outer"] {
        assert!(
            !dtor_invalidates(&m, name),
            "{name} dtor must elide GenRefInvalidate when no GenRef exists"
        );
    }
}

#[test]
fn genref_target_and_only_target_keep_invalidate() {
    let m = compile(
        r#"class Widget { let n: Int = 42 }
class Point { let x: Int = 3 }
class Holder {
    let g: GenRef<Widget>
    init(g: GenRef<Widget>) { this.g = g }
}
fn makeRef(): GenRef<Widget> {
    let w = new Widget()
    return GenRef.of(w)
}
fn Main(): Int {
    let holder = new Holder(makeRef())
    let v = holder.g.get()
    if v == null { return 42 }
    return v.n
}"#,
    );
    assert!(dtor_invalidates(&m, "Widget"), "GenRef target must invalidate");
    assert!(
        !dtor_invalidates(&m, "Point"),
        "unrelated plain class must elide even in a GenRef program"
    );
    assert!(
        !dtor_invalidates(&m, "Holder"),
        "GenRef holder is not itself a target"
    );
}

#[test]
fn genref_in_array_container_keeps_invalidate() {
    let m = compile(
        r#"class Widget { let n: Int = 42 }
class Registry {
    let refs: Array<GenRef<Widget>> = []
    fn add(w: Widget) { this.refs.push(GenRef.of(w)) }
}
fn Main(): Int {
    let r = new Registry()
    r.add(new Widget())
    return r.refs.length()
}"#,
    );
    assert!(dtor_invalidates(&m, "Widget"));
    assert!(!dtor_invalidates(&m, "Registry"));
}

#[test]
fn genref_in_map_container_keeps_invalidate() {
    let m = compile(
        r#"class Widget { let n: Int = 42 }
class Registry {
    let refs: Map<String, GenRef<Widget>> = new Map<String, GenRef<Widget>>()
    fn add(w: Widget) { this.refs.set("w", GenRef.of(w)) }
}
fn Main(): Int {
    let r = new Registry()
    r.add(new Widget())
    return 0
}"#,
    );
    assert!(dtor_invalidates(&m, "Widget"));
}

#[test]
fn genref_of_subtype_keeps_base_and_subtype() {
    let m = compile(
        r#"class Base { let n: Int = 1 }
class Child extends Base { let m: Int = 2 }
class Point { let x: Int = 3 }
fn hold(b: Base): GenRef<Base> {
    return GenRef.of(b)
}
fn Main(): Int {
    let g = hold(new Child())
    return g.get() == null ? 1 : 0
}"#,
    );
    assert!(dtor_invalidates(&m, "Base"), "GenRef<Base> operand target");
    assert!(
        dtor_invalidates(&m, "Child"),
        "Child instance flows into GenRef<Base>"
    );
    assert!(!dtor_invalidates(&m, "Point"));
}

#[test]
fn erased_genref_operand_keeps_every_dtor() {
    let m = compile(
        r#"class Widget { let n: Int = 42 }
class Point { let x: Int = 3 }
fn holdAny(a: Any): Any {
    return GenRef.of(a)
}
fn Main(): Int {
    let p = new Point()
    let _g = holdAny(p)
    return 0
}"#,
    );
    assert!(dtor_invalidates(&m, "Widget"), "erased operand taints all");
    assert!(dtor_invalidates(&m, "Point"), "erased operand taints all");
}

#[test]
fn erased_genref_field_keeps_target() {
    let m = compile(
        r#"class Widget { let n: Int = 42 }
class Point { let x: Int = 3 }
class Holder {
    let g: GenRef
    init(g: GenRef) { this.g = g }
}
fn Main(): Int {
    let p = new Point()
    let _w = new Widget()
    let _h = new Holder(GenRef.empty())
    return p.x
}"#,
    );
    assert!(dtor_invalidates(&m, "Widget"), "erased GenRef field taints all");
    assert!(dtor_invalidates(&m, "Point"), "erased GenRef field taints all");
}

fn layout_consts(m: &lir::instr::Module, function: &str) -> Vec<i64> {
    m.functions
        .iter()
        .find(|f| &*f.name == function)
        .unwrap_or_else(|| panic!("{function} missing"))
        .blocks
        .iter()
        .flat_map(|b| b.instrs.iter())
        .filter_map(|instr| match instr {
            lir::instr::Instr::Const {
                lit: lir::instr::Lit::Int(n),
                ..
            } => Some(*n),
            _ => None,
        })
        .collect()
}

fn layout_fold(src: &str) -> Vec<i64> {
    let m = compile(src);
    layout_consts(&m, "Main")
}

#[test]
fn layout_intrinsics_fold_primitives() {
    assert_eq!(
        layout_fold("fn Main(): Int { return sizeof<Int>() }"),
        [8]
    );
    assert_eq!(
        layout_fold("fn Main(): Int { return sizeof(Int) }"),
        [8],
        "value form folds the same type"
    );
    assert_eq!(
        layout_fold("fn Main(): Int { return alignof<Int>() }"),
        [8]
    );
    assert_eq!(
        layout_fold("fn Main(): Int { return sizeof<Float32>() + alignof<Float32>() }"),
        [4, 4]
    );
    assert_eq!(
        layout_fold("fn Main(): Int { return sizeof<Bool>() + sizeof<Byte>() + sizeof<Float>() + sizeof<String>() }"),
        [8, 8, 8, 8]
    );
    assert_eq!(
        layout_fold("fn Main(): Int { return sizeof<Array<Float32>>() + sizeof<Pointer<Int>>() }"),
        [8, 8],
        "array and pointer values fold to the reference size"
    );
}

#[test]
fn layout_intrinsics_fold_classes_records_and_enums() {
    let mixed = r#"struct Mixed {
  let b: Byte
  let i: Int
  let f: Float32
  let s: String
}
fn Main(): Int {
  return sizeof<Mixed>() + offsetof<Mixed>("b") + offsetof<Mixed>("i")
    + offsetof<Mixed>("f") + offsetof<Mixed>("s") + alignof<Mixed>()
}"#;
    assert_eq!(
        layout_fold(mixed),
        [48, 16, 24, 32, 40, 8],
        "header 16 plus one 8-byte slot per field, in source order"
    );
    let nested = r#"struct Inner { let v: Int }
struct Outer { let inner: Inner let n: Int }
fn Main(): Int { return sizeof<Outer>() + offsetof<Outer>("inner") + offsetof<Outer>("n") }"#;
    assert_eq!(layout_fold(nested), [32, 16, 24]);
    assert_eq!(
        layout_fold("record PairRec(x: Int, y: Int)\nfn Main(): Int { return sizeof<PairRec>() + offsetof<PairRec>(\"y\") }"),
        [32, 24]
    );
    let inherited = r#"class Base {
  let a: Int
  let c: Float32
  init(a: Int, c: Float32) { this.a = a this.c = c }
}
class Child extends Base {
  let d: Bool
  init(a: Int, c: Float32, d: Bool) { super(a, c) this.d = d }
}
fn Main(): Int { return sizeof<Child>() + offsetof<Child>("d") + offsetof<Child>("a") }"#;
    assert_eq!(layout_fold(inherited), [40, 32, 16]);
    assert_eq!(
        layout_fold("enum Color { Red, Green(Int) }\nfn Main(): Int { return sizeof<Color>() + alignof<Color>() }"),
        [32, 8]
    );
}

#[test]
fn layout_intrinsics_reject_invalid_uses() {
    let cases: &[(&str, &str)] = &[
        ("fn Main(): Int { return sizeof<Nope>() }", "unknown type `Nope`"),
        ("fn Main(): Int { return sizeof(42) }", "needs a type argument"),
        (
            "fn Main(): Int { let v = 3 return sizeof(v) }",
            "not the variable `v`",
        ),
        (
            "struct P { let x: Int }\nfn Main(): Int { return offsetof<P>(\"z\") }",
            "has no field `z`",
        ),
        (
            "fn Main(): Int { return offsetof<Int>(\"x\") }",
            "needs a class or record type",
        ),
        (
            "fn Main(): Int { return sizeof<Int, Float>() }",
            "exactly 1 type argument",
        ),
        (
            "fn F<T>(x: T): Int { return sizeof<T>() }\nfn Main(): Int { return F(1) }",
            "type parameter `T`",
        ),
        (
            "fn Main(): Int { return sizeof<Int>(1) }",
            "takes 0 argument",
        ),
    ];
    for (src, needle) in cases {
        let m = support::resolve_for_lowering(src);
        let diag = lower::lower(&m).expect_err(src);
        assert_eq!(diag.code.as_str(), "E108", "{src}: {diag:?}");
        if !needle.is_empty() {
            assert!(
                diag.message.contains(needle),
                "{src}: message `{}` lacks `{needle}`",
                diag.message
            );
        }
    }
}

#[test]
fn global_allocator_synthesizes_registration_fn() {
    let src = "#[GlobalAllocator]\nclass Counting {\n    static fn alloc(size: Int, align: Int): Int { return 0; }\n    static fn free(ptr: Int, size: Int, align: Int): Void {}\n}\nfn Main(): Int { return 0; }\n";
    let m = compile(src);
    let init = m
        .functions
        .iter()
        .find(|f| &*f.name == "__rnx_global_allocator_init")
        .expect("registration fn");
    assert!(init.is_pub);
    let mut funcs = Vec::new();
    for block in &init.blocks {
        for ins in &block.instrs {
            if let lir::instr::Instr::ClosureNew { func, .. } = ins {
                funcs.push(m.functions[*func].name.to_string());
            }
        }
    }
    assert_eq!(funcs, vec!["Counting.alloc".to_string(), "Counting.free".to_string()]);
}

#[test]
fn panic_handler_synthesizes_registration_fn() {
    let src = "#[PanicHandler]\nfn onPanic(msg: String): Void {}\nfn Main(): Int { return 0; }\n";
    let m = compile(src);
    let init = m
        .functions
        .iter()
        .find(|f| &*f.name == "__rnx_panic_handler_init")
        .expect("registration fn");
    assert!(init.is_pub);
    let mut funcs = Vec::new();
    for block in &init.blocks {
        for ins in &block.instrs {
            if let lir::instr::Instr::ClosureNew { func, .. } = ins {
                funcs.push(m.functions[*func].name.to_string());
            }
        }
    }
    assert_eq!(funcs, vec!["onPanic".to_string()]);
}

#[test]
fn no_panic_handler_no_registration_fn() {
    let m = compile("fn Main(): Int { return 0; }\n");
    assert!(m.functions.iter().all(|f| &*f.name != "__rnx_panic_handler_init"));
}

#[test]
fn no_global_allocator_no_registration_fn() {
    let m = compile("fn Main(): Int { return 0; }\n");
    assert!(m.functions.iter().all(|f| &*f.name != "__rnx_global_allocator_init"));
}
