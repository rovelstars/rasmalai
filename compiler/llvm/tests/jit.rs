#[cfg(test)]
#[path = "../../testkit/scratch.rs"]
mod scratch;

#[cfg(test)]
#[path = "../../testkit/source.rs"]
mod source;

use inkwell::context::Context;

use llvm::codegen::{Jit, OptLevel, emit_object, release_ir};

// Scratch names must be per-run. A fixed name lets two concurrent runs share
// one directory, and each run wipes it on entry and exit, so the slower run
// watches its own files disappear and fails on values it never got wrong.
fn scratch_dir(tag: &str) -> crate::scratch::Scratch {
    crate::scratch::dir(&format!("llvm-{tag}"))
}

fn module_of(src: &str, tag: &str) -> lir::instr::Module {
    let dir = crate::scratch::dir(&format!("harness-{tag}"));
    std::fs::write(dir.join("main.rnx"), src).unwrap();
    let m = crate::source::resolve_file(&dir.join("main.rnx"));
    let out = lir::lower::lower(&m).unwrap_or_else(|e| panic!("{e}"));
    out
}

fn lir_of(src: &str) -> lir::instr::Module {
    module_of(src, "ll")
}

const FIB: &str = "fn Fib(n: Int): Int { let a = 0 let b = 1 let i = 0 while i < n { let t = a + b a = b b = t i += 1 } return a }";

#[test]
fn llvm_fib_executes() {
    let context = Context::create();
    let lir = lir_of(FIB);
    let jit = Jit::compile(&context, &lir, "fib").unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(jit.call("Fib", &[10]).unwrap(), 55);
    assert_eq!(jit.call("Fib", &[20]).unwrap(), 6765);
}

#[test]
fn llvm_nested_literal_leading_empty() {
    let context = Context::create();
    let lir = lir_of(
        "fn Main(): Int { let t: Array<Array<Int>> = [[], [7]]; let u: Array<Array<String>> = [[], [\"gammaField\"]]; if t[1][0] != 7 { return 1; } if t[0].length() != 0 { return 2; } if u[1][0].length() != 10 { return 3; } return 0; }",
    );
    let jit = Jit::compile(&context, &lir, "nested-empty").unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(jit.call("Main", &[]).unwrap(), 0);
}

#[test]
fn llvm_calls_and_branches() {
    let context = Context::create();
    let lir = lir_of(
        "fn Double(x: Int): Int { return x * 2 }
         fn Pick(a: Int, b: Int): Int { return (a > b ? a : b) + Double(1) }",
    );
    let jit = Jit::compile(&context, &lir, "pick").unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(jit.call("Pick", &[3, 9]).unwrap(), 11);
    assert_eq!(jit.call("Double", &[21]).unwrap(), 42);
}

#[test]
fn llvm_accepts_heap_capture() {
    let context = Context::create();
    let lir = lir_of("fn Main(): Int { let a = [1]; let f = () => a; return 0; }");
    let jit = Jit::compile(&context, &lir, "heap").unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(jit.call("Main", &[]).unwrap(), 0);
}

#[test]
fn llvm_closure_pure_and_capturing() {
    let context = Context::create();
    let lir = lir_of("fn Main(): Int { let f = (): Int => 42; let factor = 10; let mult = (x: Int): Int => x * factor; return f() + mult(5); }");
    let jit = Jit::compile(&context, &lir, "clo").unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(jit.call("Main", &[]).unwrap(), 92);
}

#[test]
fn llvm_closure_table_stride_matches_pointer_width() {
    let lir = lir_of("fn Main(): Int { let a = 10; let inner = (x: Int): Int => x + a; let f = (): Int => 42; return f() + inner(1); }");
    let host = sysroot::target::Target::host().unwrap();
    sysroot::target::set_active_target(host.clone());
    let host_ir = release_ir(&lir, "clo_stride_host", None).unwrap_or_else(|e| panic!("{e}"));
    assert!(
        host_ir.contains("mul i64 %fidlo, 8"),
        "host closure table stride missing:\n{host_ir}"
    );
    let wasm = sysroot::target::Target::parse("wasm32-unknown-wasi").unwrap();
    assert_eq!(wasm.pointer_width, 32);
    sysroot::target::set_active_target(wasm);
    let wasm_ir = release_ir(&lir, "clo_stride_wasm", None).unwrap_or_else(|e| panic!("{e}"));
    sysroot::target::set_active_target(host);
    assert!(
        wasm_ir.contains("mul i64 %fidlo, 4"),
        "wasm32 closure table stride missing:\n{wasm_ir}"
    );
    assert!(
        !wasm_ir.contains("mul i64 %fidlo, 8"),
        "wasm32 closure table still uses the 64-bit stride:\n{wasm_ir}"
    );
}

#[test]
fn llvm_wasm32_dtor_adapters_emitted() {
    let lir = lir_of(
        "class P { let s: String; init(s: String) { this.s = s; } } fn Main(): Int { let a = [\"s\"]; let b = [(y: Int): Int => y]; let c = [new P(\"q\")]; let d: Array<Any> = [1]; return a[0].length() + b[0](2) + c[0].s.length() + 1; }",
    );
    let host = sysroot::target::Target::host().unwrap();
    sysroot::target::set_active_target(host.clone());
    let host_ir = release_ir(&lir, "dtor_adapter_host", None).unwrap_or_else(|e| panic!("{e}"));
    let wasm = sysroot::target::Target::parse("wasm32-unknown-wasi").unwrap();
    sysroot::target::set_active_target(wasm);
    let wasm_ir = release_ir(&lir, "dtor_adapter_wasm", None).unwrap_or_else(|e| panic!("{e}"));
    sysroot::target::set_active_target(host);
    for name in [
        "@__rnx_dtor_adapter_rnx_release_str",
        "@__rnx_dtor_adapter_rnx_closure_release",
        "@__rnx_dtor_adapter_rnx_any_release",
    ] {
        assert!(
            wasm_ir.contains(name),
            "wasm32 dtor adapter {name} missing:\n{wasm_ir}"
        );
        assert!(
            !host_ir.contains(name),
            "host dtor adapter {name} leaked:\n{host_ir}"
        );
    }
    assert!(
        wasm_ir.contains("define internal i64 @__rnx_dtor_adapter_rnx_release_str(i64 "),
        "wasm32 release_str adapter shape missing:\n{wasm_ir}"
    );
    assert!(
        wasm_ir.contains("__rnx_dtor_adapter_f"),
        "wasm32 product dtor adapter missing:\n{wasm_ir}"
    );
    assert!(
        !host_ir.contains("__rnx_dtor_adapter_"),
        "host dtor adapter leaked:\n{host_ir}"
    );
}

#[test]
fn llvm_array_len_call_form() {
    let context = Context::create();
    let lir = lir_of("fn Main(): Int { let xs = [1, 2]; return xs.len(); }");
    let jit = Jit::compile(&context, &lir, "len").unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(jit.call("Main", &[]).unwrap(), 2);
}

#[test]
fn llvm_print_i64_via_runtime_symbol() {
    let context = Context::create();
    let lir = lir_of("fn Main(): Int { println!(42) return 7 }");
    let jit = Jit::compile(&context, &lir, "print_test").unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(jit.call("Main", &[]).unwrap(), 7);
}

#[test]
fn llvm_class_point() {
    let context = Context::create();
    let lir = lir_of(
        "class Point { let x: Int; let y: Int; init(x: Int, y: Int) { this.x = x; this.y = y; } } fn Main(): Int { let pt = new Point(10, 32); return pt.x + pt.y; }",
    );
    let jit = Jit::compile(&context, &lir, "point_test").unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(jit.call("Main", &[]).unwrap(), 42);
}

const POINT_PROG: &str = "class Point { let x: Int; let y: Int; init(x: Int, y: Int) { this.x = x; this.y = y; } } fn Main(): Int { let pt = new Point(10, 32); println!(pt.x + pt.y); return pt.x + pt.y; }";

#[test]
fn llvm_point_print_and_return() {
    let context = Context::create();
    let lir = lir_of(POINT_PROG);
    let jit = Jit::compile(&context, &lir, "point_verify").unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(jit.call("Main", &[]).unwrap(), 42);
}

#[test]
fn llvm_overwrite_releases_old() {
    let context = Context::create();
    let lir = lir_of(
        "class Point { let x: Int; let y: Int; init(x: Int, y: Int) { this.x = x; this.y = y; } } fn Main(): Int { let a = new Point(1, 2); let b = new Point(3, 4); b = a; return b.x + b.y; }",
    );
    let jit = Jit::compile(&context, &lir, "overwrite_verify").unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(jit.call("Main", &[]).unwrap(), 3);
}

#[test]
fn llvm_loop_carried_overwrite_no_leak() {
    let dir = scratch_dir("loopoverwrite");
    let main = dir.join("main.rnx");
    std::fs::write(
        &main,
        "import { liveCount } from \"@std/testing\";\nclass P { let x: Int; init(x: Int) { this.x = x; } }\nfn Main(): Int { let fails = 0; let b0 = liveCount(); let p = new P(0); let i = 0; while i < 500 { p = new P(i); i = i + 1; } if liveCount() - b0 > 3 || p.x != 499 { fails = fails + 1; } let b1 = liveCount(); let s = \"a\"; let j = 0; while j < 500 { s = \"v\" + \"x\"; j = j + 1; } if liveCount() - b1 > 3 || s.length() != 2 { fails = fails + 1; } let b2 = liveCount(); let arr: Array<Int> = [0]; let k = 0; while k < 500 { arr = [k, k + 1]; k = k + 1; } if liveCount() - b2 > 3 || arr[0] != 499 { fails = fails + 1; } return fails; }\n",
    )
    .unwrap();
    let context = Context::create();
    let g = frontend::modules::ModuleGraph::build(&main).unwrap();
    let mut m = g.resolve().unwrap();
    assert!(frontend::desugar::desugar(&mut m).is_empty());
    let lir = lir::lower::lower(&m).unwrap_or_else(|e| panic!("{e}"));
    let jit = Jit::compile(&context, &lir, "loop_overwrite").unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(jit.call("Main", &[]).unwrap(), 0);
}

const POP_MATRIX_PROG: &str = r#"class P { let x: Int; init(x: Int) { this.x = x; } }
fn checkInt(v: Int): Int { let xs: Array<Int> = [v]; let got = xs.pop(); if got == v { return 1; } return 0; }
fn Main(): Int {
    let fails = 0;
    if checkInt(42) == 0 { fails = fails + 1; }
    if checkInt(18014398509481984) == 0 { fails = fails + 1; }
    if checkInt(131941395333127) == 0 { fails = fails + 1; }
    if checkInt(1099511627776) == 0 { fails = fails + 1; }
    if checkInt(281474976710655) == 0 { fails = fails + 1; }
    let killer: Array<Int> = [131941395333120];
    let kv = killer.pop();
    if kv != 131941395333120 { fails = fails + 1; }
    let stmt: Array<Int> = [131941395333120, 7];
    stmt.pop();
    if stmt.len() != 1 { fails = fails + 1; }
    let bs: Array<Bool> = [true];
    let b = bs.pop();
    if !b { fails = fails + 1; }
    let fs: Array<Float> = [1.5];
    let fv = fs.pop();
    if fv != 1.5 { fails = fails + 1; }
    let ps: Array<P> = [new P(41), new P(42)];
    let p = ps.pop();
    if p.x != 42 { fails = fails + 1; }
    let i = 0;
    while i < 100 {
        let arr: Array<P> = [new P(i)];
        let q = arr.pop();
        if q.x != i { fails = fails + 1; }
        i = i + 1;
    }
    let ss: Array<String> = ["hello"];
    let s = ss.pop();
    if s != "hello" { fails = fails + 1; }
    let anys: Array<Any> = ["world"];
    let a = anys.pop();
    println!(a);
    let j = 0;
    while j < 100 {
        let aa: Array<Any> = [new P(j)];
        let got2 = aa.pop();
        j = j + 1;
    }
    return fails;
}"#;

#[test]
fn llvm_array_pop_scalar_and_managed() {
    let context = Context::create();
    let lir = lir_of(POP_MATRIX_PROG);
    let jit = Jit::compile(&context, &lir, "pop_matrix").unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(jit.call("Main", &[]).unwrap(), 0);
}

fn static_race_prog(base: i64) -> String {
    format!(
        r#"import {{ AtomicInt, Barrier, Thread }} from "@std/sync";
class Box {{ let id: Int; init(id: Int) {{ this.id = id; }} }}
fn makeBox(): Box {{
    let n = AtomicInt.byId({base}001).fetchAdd(1);
    let spin = 0;
    while spin < 200000 {{ spin = spin + 1; }}
    return new Box(n);
}}
fn sharedBox(): Box {{ static let box: Box = makeBox(); return box; }}
fn worker(): Int {{
    Barrier.byId({base}002, 8).wait();
    let b = sharedBox();
    AtomicInt.byId({base}010 + AtomicInt.byId({base}003).fetchAdd(1)).set(b.id);
    return b.id;
}}
fn Main(): Int {{
    AtomicInt.byId({base}001).set(0);
    AtomicInt.byId({base}003).set(0);
    let i = 0;
    while i < 8 {{ AtomicInt.byId({base}010 + i).set(-1); i = i + 1; }}
    let t0 = Thread.spawn(worker);
    let t1 = Thread.spawn(worker);
    let t2 = Thread.spawn(worker);
    let t3 = Thread.spawn(worker);
    let t4 = Thread.spawn(worker);
    let t5 = Thread.spawn(worker);
    let t6 = Thread.spawn(worker);
    let t7 = Thread.spawn(worker);
    t0.join().unwrap();
    t1.join().unwrap();
    t2.join().unwrap();
    t3.join().unwrap();
    t4.join().unwrap();
    t5.join().unwrap();
    t6.join().unwrap();
    t7.join().unwrap();
    if AtomicInt.byId({base}001).get() != 1 {{ return 1; }}
    let first = AtomicInt.byId({base}010).get();
    let j = 1;
    while j < 8 {{
        if AtomicInt.byId({base}010 + j).get() != first {{ return 2; }}
        j = j + 1;
    }}
    return 0;
}}"#
    )
}

#[test]
fn llvm_static_let_once_init_race() {
    for rep in 0..3i64 {
        let dir = scratch_dir(&format!("staticrace{rep}"));
        let main = dir.join("main.rnx");
        std::fs::write(&main, static_race_prog(991000 + rep * 1000)).unwrap();
        let context = Context::create();
        let g = frontend::modules::ModuleGraph::build(&main).unwrap();
        let mut m = g.resolve().unwrap();
        assert!(frontend::desugar::desugar(&mut m).is_empty());
        let lir = lir::lower::lower(&m).unwrap_or_else(|e| panic!("{e}"));
        let jit = Jit::compile(&context, &lir, &format!("static_race_{rep}"))
            .unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(jit.call("Main", &[]).unwrap(), 0, "rep {rep}");
    }
}

#[test]
fn llvm_recursive_release() {
    let context = Context::create();
    let lir = lir_of("class B { let v: Int; init(v: Int) { this.v = v; } } class A { let b: B; init(b: B) { this.b = b; } fn sum(): Int { return this.b.v + 1; } } fn Main(): Int { let a = new A(new B(41)); return a.sum(); }");
    let jit = Jit::compile(&context, &lir, "recursive_test").unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(jit.call("Main", &[]).unwrap(), 42);
}

const GENREF_PROG: &str = "class Node { let value: Int; init(v: Int) { this.value = v; } } fn testGenRef(): Int { let weakRef: GenRef<Node>? = null; do { let temp = new Node(99); weakRef = GenRef(temp); guard let active = weakRef.get() else { return 0; } } while false guard let stale = weakRef.get() else { return 42; } return stale.value; }";

#[test]
fn llvm_genref_expires() {
    let context = Context::create();
    let lir = lir_of(GENREF_PROG);
    let jit = Jit::compile(&context, &lir, "genref_test").unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(jit.call("testGenRef", &[]).unwrap(), 42);
}

#[test]
fn llvm_strings_concat_eq_print() {
    let context = Context::create();
    let lir = lir_of(r#"fn Main(): Int { let greeting = "Hello"; let target = "World"; let msg = greeting + ", " + target + "!"; println!(msg, 42); if msg == "Hello, World!" { return 42; } return 0; }"#);
    let jit = Jit::compile(&context, &lir, "str_test").unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(jit.call("Main", &[]).unwrap(), 42);
}

#[test]
fn llvm_string_interp_int() {
    let context = Context::create();
    let lir = lir_of(r#"fn Main(): Int { let s = "n={40 + 2}!"; println!(s); if s == "n=42!" { return 42; } return 0; }"#);
    let jit = Jit::compile(&context, &lir, "interp_test").unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(jit.call("Main", &[]).unwrap(), 42);
}

#[test]
fn llvm_string_neq() {
    let context = Context::create();
    let lir = lir_of(r#"fn Main(): Int { if "a" != "b" { return 7; } return 0; }"#);
    let jit = Jit::compile(&context, &lir, "neq_test").unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(jit.call("Main", &[]).unwrap(), 7);
}

#[test]
fn llvm_string_inner_scope() {
    let context = Context::create();
    let lir = lir_of(r#"fn Main(): Int { let t = 0; if t == 0 { let s = "a" + "b"; println!(s); } return 7; }"#);
    let jit = Jit::compile(&context, &lir, "inner_test").unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(jit.call("Main", &[]).unwrap(), 7);
}

#[test]
fn llvm_string_field() {
    let context = Context::create();
    let lir = lir_of(r#"class C { let s: String; init(s: String) { this.s = s; } fn get(): String { return this.s; } } fn Main(): Int { let c = new C("xy"); println!(c.get()); if c.get() == "xy" { return 9; } return 0; }"#);
    let jit = Jit::compile(&context, &lir, "field_test").unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(jit.call("Main", &[]).unwrap(), 9);
}

#[test]
fn llvm_bool_interp() {
    let context = Context::create();
    let lir = lir_of(r#"fn Main(): Int { let s = "v={1 == 1}!"; println!(s); if s == "v=true!" { return 5; } return 0; }"#);
    let jit = Jit::compile(&context, &lir, "bool_test").unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(jit.call("Main", &[]).unwrap(), 5);
}

#[test]
fn llvm_arrays_basic_flow() {
    let context = Context::create();
    let lir = lir_of("fn Main(): Int { let list = [10, 20, 30]; list.push(40); let sum = 0; for x in list { sum = sum + x; } if sum == 100 && list.length == 4 { return 42; } return 0; }");
    let jit = Jit::compile(&context, &lir, "arr_test").unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(jit.call("Main", &[]).unwrap(), 42);
}

#[test]
fn llvm_nested_arrays() {
    let context = Context::create();
    let lir = lir_of("fn Main(): Int { let outer = [[1, 2], [3, 4]]; let t = 0; for row in outer { for v in row { t = t + v; } } if t == 10 { return 42; } return 0; }");
    let jit = Jit::compile(&context, &lir, "nested_test").unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(jit.call("Main", &[]).unwrap(), 42);
}

#[test]
fn llvm_array_set_get() {
    let context = Context::create();
    let lir = lir_of("fn Main(): Int { let a = [1, 2, 3]; a[1] = 20; return a[0] + a[1] + a[2]; }");
    let jit = Jit::compile(&context, &lir, "setget_test").unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(jit.call("Main", &[]).unwrap(), 24);
}

const FLOAT_TASK: &str = "fn Main(): Int { let a: Float = 10.5; let b: Float = 20.25; let c = a * 2.0 + b; let fast_c = c.asFast(); let scaled = fast_c * 2.0.asFast(); let result = Int(scaled.asStrict()) / 2; if result == 41 { return 42; } return 0; }";

#[test]
fn llvm_float_task_program() {
    let context = Context::create();
    let lir = lir_of(FLOAT_TASK);
    let jit = Jit::compile(&context, &lir, "float_task").unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(jit.call("Main", &[]).unwrap(), 42);
}

#[test]
fn llvm_float_bits_roundtrip_and_convert() {
    let context = Context::create();
    let lir = lir_of("fn Id(x: Float): Float { return x } fn ToI(x: Float): Int { return Int(x) } fn ToF(x: Int): Float { return Float(x) }");
    let jit = Jit::compile(&context, &lir, "float_conv").unwrap_or_else(|e| panic!("{e}"));
    let bits = 41.25f64.to_bits() as i64;
    assert_eq!(jit.call("Id", &[bits]).unwrap(), bits);
    assert_eq!(jit.call("ToI", &[bits]).unwrap(), 41);
    assert_eq!(jit.call("ToF", &[41]).unwrap(), 41.0f64.to_bits() as i64);
}

#[test]
fn llvm_fast_float_ops_match_strict() {
    let context = Context::create();
    let lir = lir_of("fn S(a: Float, b: Float): Float { return a * b + a } fn F(a: FastFloat, b: FastFloat): FastFloat { return a * b + a }");
    let jit = Jit::compile(&context, &lir, "fast_ops").unwrap_or_else(|e| panic!("{e}"));
    let (a, b) = (1.5f64.to_bits() as i64, 2.0f64.to_bits() as i64);
    assert_eq!(jit.call("S", &[a, b]).unwrap(), jit.call("F", &[a, b]).unwrap());
    assert_eq!(f64::from_bits(jit.call("S", &[a, b]).unwrap() as u64), 4.5);
}

#[test]
fn llvm_int_switch_dispatch() {
    let context = Context::create();
    let lir = lir_of("fn F(x: Int): Int { switch x { case 1: return 10; case 2: return 20; default: return 0; } }");
    let jit = Jit::compile(&context, &lir, "int_switch").unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(jit.call("F", &[1]).unwrap(), 10);
    assert_eq!(jit.call("F", &[2]).unwrap(), 20);
    assert_eq!(jit.call("F", &[9]).unwrap(), 0);
}

#[test]
fn llvm_enum_construct_switch_payload() {
    let context = Context::create();
    let lir = lir_of("enum Shape { None, Circle(Int) } fn Eval(s: Shape): Int { switch s { case .None: return 0; case .Circle(v): return v * 2; } } fn Main(): Int { return Eval(Circle(21)); }");
    let jit = Jit::compile(&context, &lir, "enum_basic").unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(jit.call("Main", &[]).unwrap(), 42);
}

#[test]
fn llvm_enum_str_payload_drops() {
    let context = Context::create();
    let lir = lir_of("enum Msg { Blank, Text(String) } fn Len(m: Msg): Int { switch m { case .Blank: return 0; case .Text(t): return 7; } } fn Main(): Int { let i = 0 let t = 0 while i < 100 { let m = Text(\"hi\"); t = t + Len(m); i = i + 1; } return t; }");
    let jit = Jit::compile(&context, &lir, "enum_drop").unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(jit.call("Main", &[]).unwrap(), 700);
}

#[test]
fn llvm_nested_result_unwrap_or_chain() {
    let context = Context::create();
    let lir = lir_of(
        "fn inner(ok: Bool): Result<Int, String> { if ok { return Result.Ok<Int, String>(42); } return Result.Err<Int, String>(\"bad\"); } \
         fn outer(ok: Bool): Result<Result<Int, String>, Int> { if ok { return Result.Ok<Result<Int, String>, Int>(inner(true)); } return Result.Err<Result<Int, String>, Int>(3); } \
         fn Main(): Int { let a = outer(true).unwrapOr(Result.Err<Int, String>(\"fb\")); let b = outer(false).unwrapOr(Result.Err<Int, String>(\"fb\")); if a.unwrapOr(0) == 42 && b.unwrapOr(7) == 7 { return 42; } return 0; }",
    );
    let jit = Jit::compile(&context, &lir, "nested_unwrap_or").unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(jit.call("Main", &[]).unwrap(), 42);
}

#[test]
fn llvm_nested_result_unwrap_after_unwrap_or() {
    let context = Context::create();
    let lir = lir_of(
        "fn outer(ok: Bool): Result<Result<Int, String>, Int> { if ok { return Result.Ok<Result<Int, String>, Int>(Result.Ok<Int, String>(42)); } return Result.Err<Result<Int, String>, Int>(3); } \
         fn Main(): Int { let a = outer(true).unwrapOr(Result.Err<Int, String>(\"fb\")); if a.unwrap() == 42 { return 42; } return 0; }",
    );
    let jit = Jit::compile(&context, &lir, "nested_unwrap").unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(jit.call("Main", &[]).unwrap(), 42);
}

#[test]
fn llvm_triple_nested_result_unwrap_or_chain() {
    let context = Context::create();
    let lir = lir_of(
        "fn outer(ok: Bool): Result<Result<Result<Int, String>, Int>, Int> { if ok { return Result.Ok<Result<Result<Int, String>, Int>, Int>(Result.Ok<Result<Int, String>, Int>(Result.Ok<Int, String>(42))); } return Result.Err<Result<Result<Int, String>, Int>, Int>(3); } \
         fn Main(): Int { let a = outer(true).unwrapOr(Result.Err<Result<Int, String>, Int>(9)); let b = a.unwrapOr(Result.Err<Int, String>(\"fb\")); if b.unwrapOr(0) == 42 { return 42; } return 0; }",
    );
    let jit = Jit::compile(&context, &lir, "triple_unwrap_or").unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(jit.call("Main", &[]).unwrap(), 42);
}

#[test]
fn llvm_nested_result_switch_binds_int_payload() {
    let context = Context::create();
    let lir = lir_of(
        "fn outer(ok: Bool): Result<Result<Int, String>, Int> { if ok { return Result.Ok<Result<Int, String>, Int>(Result.Ok<Int, String>(42)); } return Result.Err<Result<Int, String>, Int>(3); } \
         fn Main(): Int { let a = outer(true).unwrapOr(Result.Err<Int, String>(\"fb\")); let n = switch a { case .Ok(v): v case .Err(e): 0 } return n; }",
    );
    let jit = Jit::compile(&context, &lir, "nested_switch").unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(jit.call("Main", &[]).unwrap(), 42);
}

#[test]
fn llvm_nested_result_emits_object_dev_and_release() {
    let src = "fn inner(ok: Bool): Result<Int, String> { if ok { return Result.Ok<Int, String>(42); } return Result.Err<Int, String>(\"bad\"); } \
         fn outer(ok: Bool): Result<Result<Int, String>, Int> { if ok { return Result.Ok<Result<Int, String>, Int>(inner(true)); } return Result.Err<Result<Int, String>, Int>(3); } \
         fn Main(): Int { let a = outer(true).unwrapOr(Result.Err<Int, String>(\"fb\")); if a.unwrapOr(0) == 42 { return 42; } return 0; }";
    let dev = lir_of(src);
    let bytes = emit_object(&dev, "nested_dev", "Main", OptLevel::Dev, None).unwrap_or_else(|e| panic!("{e}"));
    assert!(bytes.len() > 4 && &bytes[..4] == b"\x7fELF");
    let mut release = lir_of(src);
    let diags = runtime::lir_pipeline::optimize_for_release(&mut release, "Main");
    assert!(diags.is_empty(), "{diags:?}");
    let bytes = emit_object(&release, "nested_release", "Main", OptLevel::Release, None).unwrap_or_else(|e| panic!("{e}"));
    assert!(bytes.len() > 4 && &bytes[..4] == b"\x7fELF");
}

#[test]
fn llvm_thread_spawn_join() {
    let context = Context::create();
    let dir = crate::scratch::dir("llvm");
    std::fs::write(dir.join("main.rnx"), "fn worker(): Int { let sum = 0 let i = 0 while i < 1000 { sum = sum + 1 i = i + 1 } return sum } fn Main(): Int { let handle = Thread.spawn(worker) let res = handle.join().unwrap() if res == 1000 { return 42 } return 0 }").unwrap();
    let g = frontend::modules::ModuleGraph::build(&dir.join("main.rnx")).unwrap_or_else(|e| panic!("{e}"));
    let mut m = g.resolve().unwrap_or_else(|e| panic!("{e}"));
    let d = frontend::desugar::desugar(&mut m);
    assert!(d.is_empty(), "{d:?}");
    let lir = lir::lower::lower(&m).unwrap_or_else(|e| panic!("{e}"));
    let jit = Jit::compile(&context, &lir, "thread").unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(jit.call("Main", &[]).unwrap(), 42);
}

#[test]
fn llvm_async_await_promise() {
    let context = Context::create();
    let src = "async fn sub(x: Int): Int { return x + 1; } async fn compute(): Int { let b = await sub(20); return b + 21; } fn Main(): Int { let r: Int = compute().wait().unwrap(); return r; }";
    let lir = lir_of(src);
    let jit = Jit::compile(&context, &lir, "async_sm").unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(jit.call("Main", &[]).unwrap(), 42);
}

#[test]
fn llvm_async_main_driver() {
    let context = Context::create();
    let lir = lir_of("async fn Main(): Int { let x = 40; return x + 2; }");
    let jit = Jit::compile(&context, &lir, "async_main").unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(jit.call("Main", &[]).unwrap(), 42);
}

#[test]
fn llvm_async_recursion_with_await() {
    let context = Context::create();
    let lir = lir_of("async fn worker(d: Int): Int { if d <= 0 { return 1; } let n = await worker(d - 1); return n + 10; } async fn Main(): Int { let r = await worker(3); return r + 11; }");
    let jit = Jit::compile(&context, &lir, "async_rec").unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(jit.call("Main", &[]).unwrap(), 42);
}

#[test]
fn llvm_std_time_virtual_and_mono() {
    let dir = scratch_dir("stdtime");
    let main = dir.join("main.rnx");
    std::fs::write(&main, "import { Clock } from \"@std/time\";\nfn Main(): Int { let v = Clock.virtual(1000000); v.tick(500000); let d = v.now(); let t0 = Clock.mono(); let t1 = Clock.mono(); if d.nanos == 1500000 && d.toMillis() == 1 && t1.nanos >= t0.nanos { return 42; } return 0; }\n").unwrap();
    let context = Context::create();
    let g = frontend::modules::ModuleGraph::build(&main).unwrap();
    let mut m = g.resolve().unwrap();
    assert!(frontend::desugar::desugar(&mut m).is_empty());
    let lir = lir::lower::lower(&m).unwrap_or_else(|e| panic!("{e}"));
    let jit = Jit::compile(&context, &lir, "std_time").unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(jit.call("Main", &[]).unwrap(), 42);
}

#[test]
fn llvm_std_random_determinism() {
    let dir = scratch_dir("stdrandom");
    let main = dir.join("main.rnx");
    std::fs::write(&main, "import { Rng, CryptoRng } from \"@std/random\";\nfn Main(): Int { let r1 = Rng.seeded(1337); let r2 = Rng.seeded(1337); if r1.next() != r2.next() { return 0; } if r1.next() != r2.next() { return 0; } let b = r1.int(10, 20); if b < 10 || b > 20 { return 0; } let c = CryptoRng.int(); let d = c == c; if d { return 42; } return 0; }\n").unwrap();
    let context = Context::create();
    let g = frontend::modules::ModuleGraph::build(&main).unwrap();
    let mut m = g.resolve().unwrap();
    assert!(frontend::desugar::desugar(&mut m).is_empty());
    let lir = lir::lower::lower(&m).unwrap();
    let jit = Jit::compile(&context, &lir, "std_random").unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(jit.call("Main", &[]).unwrap(), 42);
}

#[test]
fn llvm_std_fs_roundtrip() {
    let dir = scratch_dir("stdfs");
    let main = dir.join("main.rnx");
    let target = dir.join("t.txt");
    let src = format!("import fs, {{ File, OpenMode, Path }} from \"@std/fs\";\nfn Main(): Int {{ let p = \"{}\"; let w = File.open(p, OpenMode.Write); w.writeText(\"abc\"); w.close(); if !Path.exists(p) {{ return 0; }} let r = File.open(p, OpenMode.Read); let c = r.readText().unwrapOr(\"\"); r.close(); let j = Path.join(\"a\", \"b\"); if c == \"abc\" && j == \"a/b\" && fs.remove(p).unwrapOr(false) && !Path.exists(p) {{ return 42; }} return 0; }}\n", target.to_string_lossy());
    std::fs::write(&main, src).unwrap();
    let context = Context::create();
    let g = frontend::modules::ModuleGraph::build(&main).unwrap();
    let mut m = g.resolve().unwrap();
    assert!(frontend::desugar::desugar(&mut m).is_empty());
    let lir = lir::lower::lower(&m).unwrap();
    let jit = Jit::compile(&context, &lir, "std_fs").unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(jit.call("Main", &[]).unwrap(), 42);
}

#[test]
fn llvm_std_env_roundtrip() {
    let dir = scratch_dir("stdenv");
    let main = dir.join("main.rnx");
    std::fs::write(&main, "import { Env } from \"@std/env\";\nfn Main(): Int { Env.set(\"RNX_LLVM_ENV_KEY\", \"v42\"); let v = Env.get(\"RNX_LLVM_ENV_KEY\"); let c = Env.cwd(); let n = Env.args().length; if v == \"v42\" && c != \"\" && n >= 1 { return 42; } return 0; }\n").unwrap();
    let context = Context::create();
    let g = frontend::modules::ModuleGraph::build(&main).unwrap();
    let mut m = g.resolve().unwrap();
    assert!(frontend::desugar::desugar(&mut m).is_empty());
    let lir = lir::lower::lower(&m).unwrap();
    let jit = Jit::compile(&context, &lir, "std_env").unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(jit.call("Main", &[]).unwrap(), 42);
}

#[test]
fn llvm_std_math_scalar_and_vec() {
    let dir = scratch_dir("stdmath");
    let main = dir.join("main.rnx");
    std::fs::write(&main, "import { Math, Vec2 } from \"@std/math\";\nfn Main(): Int { if Math.sqrt(16.0) != 4.0 { return 0; } if Math.ceil(2.3) != 3.0 { return 0; } if Math.cos(0.0) != 1.0 { return 0; } let v = new Vec2(3.0, 4.0); if v.dot(new Vec2(2.0, 3.0)) != 18.0 { return 0; } if Int(Math.E() * 1000000.0) != 2718281 { return 0; } return 42; }\n").unwrap();
    let context = Context::create();
    let g = frontend::modules::ModuleGraph::build(&main).unwrap();
    let mut m = g.resolve().unwrap();
    assert!(frontend::desugar::desugar(&mut m).is_empty());
    let lir = lir::lower::lower(&m).unwrap();
    let jit = Jit::compile(&context, &lir, "std_math").unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(jit.call("Main", &[]).unwrap(), 42);
}

#[test]
fn llvm_std_collections_map_set() {
    let dir = scratch_dir("stdcol");
    let main = dir.join("main.rnx");
    std::fs::write(&main, "import { Map, Set } from \"@std/collections\";\nfn Main(): Int { let m = new Map(); m.set(\"a\", 1); m.set(\"b\", 2); if !m.has(\"a\") { return 0; } if (m.get(\"b\") ?? -1) != 2 { return 0; } m.delete(\"a\"); if m.len() != 1 { return 0; } let k = m.keys(); if k.length != 1 || k[0] != \"b\" { return 0; } let v = m.values(); let vv: Int = v[0]; if vv != 2 { return 0; } m.clear(); if m.len() != 0 { return 0; } let s = new Set(); s.add(\"x\"); if !s.has(\"x\") || s.len() != 1 { return 0; } if s.delete(\"x\") != true { return 0; } s.clear(); return 42; }\n").unwrap();
    let context = Context::create();
    let g = frontend::modules::ModuleGraph::build(&main).unwrap();
    let mut m = g.resolve().unwrap();
    assert!(frontend::desugar::desugar(&mut m).is_empty());
    let lir = lir::lower::lower(&m).unwrap();
    let jit = Jit::compile(&context, &lir, "std_col").unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(jit.call("Main", &[]).unwrap(), 42);
}

#[test]
fn llvm_std_sync_atomic_channel() {
    let dir = scratch_dir("stdsync");
    let main = dir.join("main.rnx");
    std::fs::write(&main, "import { AtomicInt, Channel } from \"@std/sync\";\nfn worker(): Int { let c = AtomicInt.byId(42); c.fetchAdd(10); let ch = Channel.byId(42); ch.send(32); return 0; }\nfn Main(): Int { let c = AtomicInt.byId(42); c.set(0); let ch = Channel.byId(42); if ch.tryRecv() != -1 { return 0; } if !c.cas(0, 0) { return 0; } let h = Thread.spawn(worker); let r = ch.recv(); h.join(); if ch.len() != 0 { return 0; } if r + c.get() == 42 { return 42; } return 0; }\n").unwrap();
    let context = Context::create();
    let g = frontend::modules::ModuleGraph::build(&main).unwrap();
    let mut m = g.resolve().unwrap();
    assert!(frontend::desugar::desugar(&mut m).is_empty());
    let lir = lir::lower::lower(&m).unwrap();
    let jit = Jit::compile(&context, &lir, "std_sync").unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(jit.call("Main", &[]).unwrap(), 42);
}

#[test]
fn llvm_stdlib_grand_tour() {
    std::fs::create_dir_all("target").unwrap();
    let main = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../cli/tests/fixtures/grand_tour/src/main.rnx");
    let context = Context::create();
    let g = frontend::modules::ModuleGraph::build(&main).unwrap();
    let mut m = g.resolve().unwrap();
    assert!(frontend::desugar::desugar(&mut m).is_empty());
    let lir = lir::lower::lower(&m).unwrap();
    let jit = Jit::compile(&context, &lir, "grand_tour").unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(jit.call("Main", &[]).unwrap(), 42);
    assert!(!std::path::Path::new("target/grand_tour_tmp.txt").exists());
    let _ = std::fs::remove_dir("target");
}

#[test]
fn llvm_multi_package_deps() {
    let main = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../cli/tests/fixtures/multi_package/app/src/main.rnx");
    let context = Context::create();
    let g = frontend::modules::ModuleGraph::build(&main).unwrap();
    let mut m = g.resolve().unwrap();
    assert!(frontend::desugar::desugar(&mut m).is_empty());
    let lir = lir::lower::lower(&m).unwrap_or_else(|e| panic!("{e}"));
    let jit = Jit::compile(&context, &lir, "multi_package").unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(jit.call("Main", &[]).unwrap(), 42);
}

#[test]
fn llvm_namespace_print() {
    let dir = crate::scratch::dir("llvm");
    std::fs::write(dir.join("lib.rnx"), "const K: Int = 7;\nfn helper(x: Int): Int { return x * 6; }\n").unwrap();
    std::fs::write(dir.join("main.rnx"), "import ns from \"./lib\";\nfn Main(): Int { println!(ns); let alias = ns; println!(alias.K); return alias.helper(7); }\n").unwrap();
    let context = Context::create();
    let m = crate::source::resolve_file(&dir.join("main.rnx"));
    let lir = lir::lower::lower(&m).unwrap_or_else(|e| panic!("{e}"));
    let jit = Jit::compile(&context, &lir, "ns_print").unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(jit.call("Main", &[]).unwrap(), 42);
}

#[test]
fn llvm_div_zero_reports_fatal_with_span() {
    let context = Context::create();
    let lir = lir_of("fn Half(x: Int): Int { return x / 0 } fn Main(): Int { return Half(3) }");
    let jit = Jit::compile(&context, &lir, "divzero").unwrap_or_else(|e| panic!("{e}"));
    let e = jit.call("Main", &[]).unwrap_err();
    assert!(e.message.contains("division by zero"), "{}", e.message);
    let span = e.span.expect("fatal must carry source span");
    assert!(span.start < span.end, "{span:?}");
}

#[test]
fn llvm_int_div_mod_match_interpreter() {
    let context = Context::create();
    let lir = lir_of(
        "fn Q(a: Int, b: Int): Int { return a / b }
         fn R(a: Int, b: Int): Int { return a % b }
         fn MinNeg1Div(): Int { let m = -9223372036854775807 - 1; return m / -1 }
         fn MinNeg1Mod(): Int { let m = -9223372036854775807 - 1; return m % -1 }
         fn Main(): Int { return 0 }",
    );
    let jit = Jit::compile(&context, &lir, "divmod").unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(jit.call("Q", &[7, 3]).unwrap(), 2);
    assert_eq!(jit.call("R", &[7, 3]).unwrap(), 1);
    assert_eq!(jit.call("Q", &[-7, 3]).unwrap(), -2);
    assert_eq!(jit.call("R", &[-7, 3]).unwrap(), -1);
    assert_eq!(jit.call("MinNeg1Div", &[]).unwrap(), i64::MIN);
    assert_eq!(jit.call("MinNeg1Mod", &[]).unwrap(), 0);
}

#[test]
fn llvm_layout_intrinsics_fold() {
    let context = Context::create();
    let lir = lir_of(
        "struct Mixed { let b: Byte; let i: Int; let f: Float32; let s: String; } \
         record PairRec(x: Int, y: Float32) \
         fn Main(): Int { return sizeof<Mixed>() + offsetof<Mixed>(\"i\") + offsetof<Mixed>(\"f\") + alignof<Float32>() + sizeof<Int>() + sizeof<Array<Float32>>() + sizeof<PairRec>() + offsetof<PairRec>(\"y\") + sizeof<Pointer<Float32>>() }",
    );
    let jit = Jit::compile(&context, &lir, "layout").unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(jit.call("Main", &[]).unwrap(), 188);
}

#[test]
fn llvm_threadlocal_persists_on_one_thread() {
    let context = Context::create();
    let lir = lir_of(
        "fn Bump(): Int { threadlocal let n: Int = 10 n = n + 1 return n } \
         fn Main(): Int { return Bump() * 100 + Bump() }",
    );
    let jit = Jit::compile(&context, &lir, "tls").unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(jit.call("Main", &[]).unwrap(), 1112);
    assert_eq!(jit.call("Main", &[]).unwrap(), 1314);
}

const COUNTING_ALLOCATOR: &str = r##"import {
    fn malloc(n: Int): Int,
    fn free(p: Int): Void
} from native "c";
import { AtomicInt } from "@std/sync";

#[GlobalAllocator]
class Counting {
    static fn bump(mode: Int): Int {
        static let armed: Int = 0;
        static let cell: AtomicInt? = null;
        if (mode == 9001) {
            armed = 1;
            if (cell == null) {
                cell = AtomicInt.byId(910010001);
            }
            return 0;
        }
        if (armed == 0 || cell == null) {
            return -1;
        }
        if (mode == 9002) {
            return cell.get();
        }
        return cell.fetchAdd(mode);
    }

    static fn arm(): Void {
        Counting.bump(9001);
    }

    static fn allocCount(): Int {
        let packed = Counting.bump(9002);
        if (packed < 0) {
            return 0;
        }
        return packed % 4294967296;
    }

    static fn freeCount(): Int {
        let packed = Counting.bump(9002);
        if (packed < 0) {
            return 0;
        }
        return packed / 4294967296;
    }

    static fn rawAlloc(size: Int, align: Int): Int {
        let want = align;
        if (want < 8) {
            want = 8;
        }
        let p: Int = 0;
        unsafe {
            p = malloc(size + want + 16);
        }
        if (p == 0) {
            return 0;
        }
        let aligned = (p + want + 15) / want * want;
        unsafe {
            let slot = Pointer.fromAddress<Int>(aligned - 8);
            slot.write(p);
        }
        return aligned;
    }

    static fn alloc(size: Int, align: Int): Int {
        let p = Counting.rawAlloc(size, align);
        if (p != 0) {
            Counting.bump(1);
        }
        return p;
    }

    static fn free(ptr: Int, size: Int, align: Int): Void {
        Counting.bump(4294967296);
        unsafe {
            let slot = Pointer.fromAddress<Int>(ptr - 8);
            free(slot.read());
        }
    }
}

class Box {
    let v: Int;
    init(v: Int) {
        this.v = v;
    }
}

fn work(): Int {
    let s = "allocator work string";
    let b = new Box(41);
    return s.length() + b.v;
}

fn Main(): Int {
    Counting.arm();
    let a0 = Counting.allocCount();
    let f0 = Counting.freeCount();
    let n = work();
    let a1 = Counting.allocCount();
    let f1 = Counting.freeCount();
    if (n != 62) {
        return 11;
    }
    if (a1 - a0 <= 0) {
        return 12;
    }
    if (f1 - f0 <= 0) {
        return 13;
    }
    if (a1 - a0 != f1 - f0) {
        return 14;
    }
    return 0;
}
"##;

const UNSAFE_EXPR_FOREIGN: &str = r##"import {
    fn malloc(n: Int): Int,
    fn free(p: Int): Void
} from native "c";

fn Main(): Int {
    let n: Int = 64;
    let p = unsafe { malloc(n) };
    if (p == 0) {
        return 1;
    }
    unsafe {
        let slot = Pointer.fromAddress<Int>(p);
        slot.write(12345);
        if (slot.read() != 12345) {
            return 2;
        }
        free(p);
    }
    let q: Int = 0;
    unsafe { q = malloc(32); }
    if (q == 0) {
        return 3;
    }
    free(q);
    let v = unsafe {
        let base: Int = 40;
        base + 2
    };
    if (v != 42) {
        return 4;
    }
    return 0;
}
"##;

#[test]
fn llvm_unsafe_expr_foreign_result() {
    let context = Context::create();
    let lir = lir_of(UNSAFE_EXPR_FOREIGN);
    let jit = Jit::compile(&context, &lir, "unsafe-expr").unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(jit.call("Main", &[]).unwrap(), 0);
}

const FOREIGN_IDENTITY: &str = r##"import {
    fn getpid(): Int,
    fn kill(pid: Int, sig: Int): Int as cKill
} from native "c";

fn kill(pid: Int, sig: Int): Int {
    unsafe { return cKill(pid, sig); }
}
fn wrapKill(pid: Int, sig: Int): Int {
    unsafe { return cKill(pid, sig); }
}
fn Main(): Int {
    let pid = unsafe { getpid() };
    let a = kill(pid, 0);
    let b = wrapKill(pid, 0);
    if (a != 0) { return 1; }
    if (b != 0) { return 2; }
    return 0;
}
"##;

#[test]
fn llvm_foreign_identity_same_name_alias_reaches_libc() {
    let context = Context::create();
    let lir = lir_of(FOREIGN_IDENTITY);
    let jit = Jit::compile(&context, &lir, "foreign-identity").unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(jit.call("Main", &[]).unwrap(), 0);
}

#[test]
fn llvm_foreign_identity_library_object_defers_symbol_to_libc() {
    let lir = lir_of(
        "import { fn kill(pid: Int, sig: Int): Int as cKill } from native \"c\"; \
         export fn kill(pid: Int, sig: Int): Int { unsafe { return cKill(pid, sig); } }",
    );
    let bytes = llvm::codegen::emit_library(&lir, "foreign-identity-lib", OptLevel::Release, None)
        .unwrap_or_else(|e| panic!("{e}"));
    let has = |needle: &[u8]| bytes.windows(needle.len()).any(|w| w == needle);
    assert!(has(b"kill.__rnx_wrap"), "uniquified wrapper symbol missing ({} bytes)", bytes.len());
    assert!(has(b"kill\0"), "external kill symbol missing ({} bytes)", bytes.len());
}

#[test]
#[cfg(target_os = "linux")]
fn llvm_duplicate_foreign_aliases_reference_one_object_symbol() {
    let mut lir = lir_of(
        "import { fn bridge_probe(): Int as firstProbe } from native \"bridge\"; \
         fn Main(): Int { unsafe { return firstProbe(); } }",
    );
    assert_eq!(lir.foreign.len(), 1);
    let mut alias = lir.foreign[0].clone();
    alias.local = "secondProbe".into();
    lir.foreign.push(alias);

    let bytes = emit_object(&lir, "foreign-aliases", "Main", OptLevel::Dev, None).unwrap();
    let dir = scratch_dir("foreign-aliases");
    let path = dir.join("foreign-aliases.o");
    std::fs::write(&path, bytes).unwrap();
    let output = ["objdump", "llvm-objdump"]
        .iter()
        .find_map(|tool| {
            std::process::Command::new(tool)
                .args(["-t", "-r"])
                .arg(&path)
                .output()
                .ok()
                .filter(|output| output.status.success())
        })
        .expect("objdump or llvm-objdump must read the emitted object");
    let dump = String::from_utf8(output.stdout).unwrap();
    let undefined: Vec<_> = dump
        .lines()
        .filter(|line| line.contains("*UND*"))
        .filter_map(|line| line.split_whitespace().last())
        .filter(|name| name.starts_with("bridge_probe"))
        .collect();
    assert_eq!(undefined, ["bridge_probe"]);
    assert!(dump.lines().any(|line| {
        let mut columns = line.split_whitespace();
        columns.next();
        columns.next().is_some_and(|kind| kind.starts_with("R_"))
            && columns.next().is_some_and(|target| {
                target.split(['+', '-']).next() == Some("bridge_probe")
            })
    }), "{dump}");
}

#[test]
fn llvm_foreign_identity_ir_calls_external_declaration() {
    let lir = lir_of(FOREIGN_IDENTITY);
    let ir = release_ir(&lir, "foreign-identity-ir", None).unwrap_or_else(|e| panic!("{e}"));
    assert!(ir.contains("declare i64 @kill(i64"), "foreign declaration missing:\n{ir}");
    assert!(ir.contains("@kill.__rnx_user"), "renamed user function missing:\n{ir}");
    assert!(ir.contains("call i64 @kill("), "user body must call the foreign declaration:\n{ir}");
}

#[test]
fn llvm_global_allocator_counting() {
    runtime::native::reset_allocator();
    let context = Context::create();
    let lir = lir_of(COUNTING_ALLOCATOR);
    let jit = Jit::compile(&context, &lir, "galloc").unwrap_or_else(|e| panic!("{e}"));
    let result = jit.call("Main", &[]);
    runtime::native::reset_allocator();
    assert_eq!(result.unwrap(), 0);
}

const FAIL_ALLOCATOR_BODY: &str = r##"import {
    fn malloc(n: Int): Int,
    fn free(p: Int): Void
} from native "c";
import { AtomicInt } from "@std/sync";

#[GlobalAllocator]
class Counting {
    static fn bump(mode: Int): Int {
        static let armed: Int = 0;
        static let cell: AtomicInt? = null;
        static let failOnce: Int = 0;
        static let failAlways: Int = 0;
        if (mode == 9001 || mode == 9003 || mode == 9004) {
            armed = 1;
            if (cell == null) {
                cell = AtomicInt.byId(910010001);
            }
            if (mode == 9003) {
                failOnce = 1;
            }
            if (mode == 9004) {
                failAlways = 1;
            }
            return 0;
        }
        if (armed == 0 || cell == null) {
            return -1;
        }
        if (mode == 9005) {
            if (failAlways == 1) {
                return 1;
            }
            if (failOnce == 1) {
                failOnce = 0;
                return 1;
            }
            return 0;
        }
        return cell.fetchAdd(mode);
    }

    static fn armFailOnce(): Void {
        Counting.bump(9003);
    }

    static fn armFailAlways(): Void {
        Counting.bump(9004);
    }

    static fn rawAlloc(size: Int, align: Int): Int {
        let want = align;
        if (want < 8) {
            want = 8;
        }
        let p: Int = 0;
        unsafe {
            p = malloc(size + want + 16);
        }
        if (p == 0) {
            return 0;
        }
        let aligned = (p + want + 15) / want * want;
        unsafe {
            let slot = Pointer.fromAddress<Int>(aligned - 8);
            slot.write(p);
        }
        return aligned;
    }

    static fn alloc(size: Int, align: Int): Int {
        if (Counting.bump(9005) == 1) {
            return 0;
        }
        let p = Counting.rawAlloc(size, align);
        if (p != 0) {
            Counting.bump(1);
        }
        return p;
    }

    static fn free(ptr: Int, size: Int, align: Int): Void {
        Counting.bump(4294967296);
        unsafe {
            let slot = Pointer.fromAddress<Int>(ptr - 8);
            free(slot.read());
        }
    }
}

class Box {
    let v: Int;
    init(v: Int) {
        this.v = v;
    }
}

fn work(): Int {
    let s = "allocator work string";
    let b = new Box(41);
    return s.length() + b.v;
}

"##;

#[test]
fn llvm_alloc_failure_child() {
    let mode = std::env::var("RNX_ALLOC_FAIL_CHILD").unwrap_or_default();
    if !mode.is_empty() {
        let main_src = if mode == "handler-always" {
            "fn Main(): Int {\n    Counting.armFailAlways();\n    let a = [1, 2, 3];\n    return a[0] + work();\n}\n"
        } else {
            "fn Main(): Int {\n    Counting.armFailOnce();\n    let a = [1, 2, 3];\n    return a[0] + work();\n}\n"
        };
        let src = if mode == "none" {
            format!("{FAIL_ALLOCATOR_BODY}{main_src}")
        } else {
            format!("{PANIC_HANDLER_SRC}{FAIL_ALLOCATOR_BODY}{main_src}")
        };
        let context = Context::create();
        let lir = lir_of(&src);
        let jit = Jit::compile(&context, &lir, "alloc-fail").unwrap_or_else(|e| panic!("{e}"));
        let _ = jit.call("Main", &[]);
        return;
    }
    let exe = std::env::current_exe().unwrap();
    for (mode, expect_marker) in [("handler", 1usize), ("handler-always", 0), ("none", 0)] {
        let out = std::process::Command::new(&exe)
            .args(["--exact", "llvm_alloc_failure_child", "--nocapture"])
            .env("RNX_ALLOC_FAIL_CHILD", mode)
            .output()
            .unwrap();
        let stdout = String::from_utf8_lossy(&out.stdout).into_owned();
        let stderr = String::from_utf8_lossy(&out.stderr).into_owned();
        assert!(!out.status.success(), "{mode}: child recovered: stdout `{stdout}` stderr `{stderr}`");
        #[cfg(unix)]
        {
            use std::os::unix::process::ExitStatusExt;
            assert_eq!(out.status.signal(), Some(6), "{mode}: expected SIGABRT, stdout `{stdout}` stderr `{stderr}`");
        }
        let markers = stdout.matches("PANIC-HANDLER: rnx_alloc out of memory").count();
        assert_eq!(markers, expect_marker, "{mode}: markers in stdout `{stdout}` stderr `{stderr}`");
        assert!(stderr.contains("rnx panic: rnx_alloc out of memory"), "{mode}: stderr `{stderr}`");
    }
    runtime::native::reset_allocator();
    runtime::native::reset_panic_handler();
}

const PANIC_BOOM: &str = r##"fn boom(): Int {
    let a = [1, 2];
    let s = 0;
    let i = 0;
    while i < 5 {
        s = s + a[i];
        i = i + 1;
    }
    return s;
}
fn Main(): Int { return boom(); }
"##;

const PANIC_HANDLER_SRC: &str = r##"#[PanicHandler]
fn onPanic(msg: String): Void {
    println!("PANIC-HANDLER: {}", msg);
}
"##;

const PANIC_HANDLER_PANICS_SRC: &str = r##"#[PanicHandler]
fn onPanic(msg: String): Void {
    println!("PANIC-HANDLER: {}", msg);
    boom();
}
"##;

#[test]
fn llvm_panic_handler_dispatch_child() {
    let mode = std::env::var("RNX_PANIC_HANDLER_CHILD").unwrap_or_default();
    if !mode.is_empty() {
        let src = match mode.as_str() {
            "handler" => format!("{PANIC_HANDLER_SRC}{PANIC_BOOM}"),
            "handler-panics" => format!("{PANIC_HANDLER_PANICS_SRC}{PANIC_BOOM}"),
            _ => PANIC_BOOM.to_string(),
        };
        let context = Context::create();
        let lir = lir_of(&src);
        let jit = Jit::compile(&context, &lir, "panic-handler").unwrap_or_else(|e| panic!("{e}"));
        let _ = jit.call("Main", &[]);
        return;
    }
    let exe = std::env::current_exe().unwrap();
    for (mode, expect_marker) in [("handler", 1usize), ("handler-panics", 1), ("none", 0)] {
        let out = std::process::Command::new(&exe)
            .args(["--exact", "llvm_panic_handler_dispatch_child", "--nocapture"])
            .env("RNX_PANIC_HANDLER_CHILD", mode)
            .output()
            .unwrap();
        assert!(!out.status.success(), "{mode}: child recovered from panic: {}", String::from_utf8_lossy(&out.stdout));
        let stdout = String::from_utf8_lossy(&out.stdout).into_owned();
        let stderr = String::from_utf8_lossy(&out.stderr).into_owned();
        let markers = stdout.matches("PANIC-HANDLER: index out of bounds").count();
        assert_eq!(markers, expect_marker, "{mode}: markers in stdout `{stdout}` stderr `{stderr}`");
        assert!(stderr.contains("rnx panic: index out of bounds"), "{mode}: stderr `{stderr}`");
    }
    runtime::native::reset_panic_handler();
}
