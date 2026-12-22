#[cfg(test)]
#[path = "../../testkit/scratch.rs"]
mod scratch;

#[cfg(test)]
#[path = "../../testkit/source.rs"]
mod source;

use cranelift::jit::Jit;

// Scratch names must be per-run. A fixed name lets two concurrent runs share
// one directory, and each run wipes it on entry and exit, so the slower run
// watches its own files disappear and fails on values it never got wrong.
fn scratch_dir(tag: &str) -> crate::scratch::Scratch {
    crate::scratch::dir(&format!("jit-{tag}"))
}

fn module_of(src: &str, tag: &str) -> lir::instr::Module {
    let dir = crate::scratch::dir(&format!("harness-{tag}"));
    std::fs::write(dir.join("main.rnx"), src).unwrap();
    let m = crate::source::resolve_file(&dir.join("main.rnx"));
    let out = lir::lower::lower(&m).unwrap_or_else(|e| panic!("{e}"));
    out
}

fn jit_of(src: &str) -> lir::instr::Module {
    module_of(src, "cl")
}

const FIB: &str = "fn Fib(n: Int): Int { let a = 0 let b = 1 let i = 0 while i < n { let t = a + b a = b b = t i += 1 } return a }";

#[test]
fn jit_fib_matches_interpreter() {
    let lir = jit_of(FIB);
    let mut jit = Jit::compile(&lir).unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(jit.call("Fib", &[10]).unwrap(), 55);
    assert_eq!(jit.call("Fib", &[0]).unwrap(), 0);
    assert_eq!(jit.call("Fib", &[1]).unwrap(), 1);
    assert_eq!(jit.call("Fib", &[20]).unwrap(), 6765);
}

#[test]
fn jit_arith_branches_calls() {
    let lir = jit_of(
        "fn Double(x: Int): Int { return x * 2 }
         fn Pick(a: Int, b: Int): Int { return (a > b ? a : b) + Double(1) }
         fn Main(): Int { return Pick(3, 9) + Double(4) }",
    );
    let mut jit = Jit::compile(&lir).unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(jit.call("Main", &[]).unwrap(), 9 + 2 + 8);
    assert_eq!(jit.call("Double", &[21]).unwrap(), 42);
}

#[test]
fn jit_accepts_heap_capture() {
    let lir = jit_of("fn Main(): Int { let a = [1]; let f = () => a; return 0; }");
    let mut jit = Jit::compile(&lir).unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(jit.call("Main", &[]).unwrap(), 0);
}

#[test]
fn jit_closure_pure_and_capturing() {
    let lir = jit_of("fn Main(): Int { let f = (): Int => 42; let factor = 10; let mult = (x: Int): Int => x * factor; return f() + mult(5); }");
    let mut jit = Jit::compile(&lir).unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(jit.call("Main", &[]).unwrap(), 92);
}

#[test]
fn jit_array_len_call_form() {
    let lir = jit_of("fn Main(): Int { let xs = [1, 2]; return xs.len(); }");
    let mut jit = Jit::compile(&lir).unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(jit.call("Main", &[]).unwrap(), 2);
}

#[test]
fn jit_nested_literal_leading_empty() {
    let lir = jit_of(
        "fn Main(): Int { let t: Array<Array<Int>> = [[], [7]]; let u: Array<Array<String>> = [[], [\"gammaField\"]]; if t[1][0] != 7 { return 1; } if t[0].length() != 0 { return 2; } if u[1][0].length() != 10 { return 3; } return 0; }",
    );
    let mut jit = Jit::compile(&lir).unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(jit.call("Main", &[]).unwrap(), 0);
}

#[test]
fn jit_print_i64_via_runtime_symbol() {
    let lir = jit_of("fn Main(): Int { println!(42) return 7 }");
    let mut jit = Jit::compile(&lir).unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(jit.call("Main", &[]).unwrap(), 7);
}

#[test]
fn jit_class_point() {
    let lir = jit_of(
        "class Point { let x: Int; let y: Int; init(x: Int, y: Int) { this.x = x; this.y = y; } } fn Main(): Int { let pt = new Point(10, 32); return pt.x + pt.y; }",
    );
    let mut jit = Jit::compile(&lir).unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(jit.call("Main", &[]).unwrap(), 42);
}

const POINT_PROG: &str = "class Point { let x: Int; let y: Int; init(x: Int, y: Int) { this.x = x; this.y = y; } } fn Main(): Int { let pt = new Point(10, 32); println!(pt.x + pt.y); return pt.x + pt.y; }";

#[test]
fn jit_point_print_and_return() {
    let lir = jit_of(POINT_PROG);
    let mut jit = Jit::compile(&lir).unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(jit.call("Main", &[]).unwrap(), 42);
}

#[test]
fn jit_overwrite_releases_old() {
    let lir = jit_of(
        "class Point { let x: Int; let y: Int; init(x: Int, y: Int) { this.x = x; this.y = y; } } fn Main(): Int { let a = new Point(1, 2); let b = new Point(3, 4); b = a; return b.x + b.y; }",
    );
    let mut jit = Jit::compile(&lir).unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(jit.call("Main", &[]).unwrap(), 3);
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
fn jit_array_pop_scalar_and_managed() {
    let lir = jit_of(POP_MATRIX_PROG);
    let mut jit = Jit::compile(&lir).unwrap_or_else(|e| panic!("{e}"));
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
fn jit_static_let_once_init_race() {
    for rep in 0..3i64 {
        let dir = scratch_dir(&format!("staticrace{rep}"));
        let main = dir.join("main.rnx");
        std::fs::write(&main, static_race_prog(991000 + rep * 1000)).unwrap();
        let g = frontend::modules::ModuleGraph::build(&main).unwrap();
        let mut m = g.resolve().unwrap();
        assert!(frontend::desugar::desugar(&mut m).is_empty());
        let lir = lir::lower::lower(&m).unwrap_or_else(|e| panic!("{e}"));
        let mut jit = Jit::compile(&lir).unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(jit.call("Main", &[]).unwrap(), 0, "rep {rep}");
    }
}

#[test]
fn jit_loop_carried_overwrite_no_leak() {
    let dir = scratch_dir("loopoverwrite");
    let main = dir.join("main.rnx");
    std::fs::write(
        &main,
        "import { liveCount } from \"@std/testing\";\nclass P { let x: Int; init(x: Int) { this.x = x; } }\nfn Main(): Int { let fails = 0; let b0 = liveCount(); let p = new P(0); let i = 0; while i < 500 { p = new P(i); i = i + 1; } if liveCount() - b0 > 3 || p.x != 499 { fails = fails + 1; } let b1 = liveCount(); let s = \"a\"; let j = 0; while j < 500 { s = \"v\" + \"x\"; j = j + 1; } if liveCount() - b1 > 3 || s.length() != 2 { fails = fails + 1; } let b2 = liveCount(); let arr: Array<Int> = [0]; let k = 0; while k < 500 { arr = [k, k + 1]; k = k + 1; } if liveCount() - b2 > 3 || arr[0] != 499 { fails = fails + 1; } return fails; }\n",
    )
    .unwrap();
    let g = frontend::modules::ModuleGraph::build(&main).unwrap();
    let mut m = g.resolve().unwrap();
    assert!(frontend::desugar::desugar(&mut m).is_empty());
    let lir = lir::lower::lower(&m).unwrap_or_else(|e| panic!("{e}"));
    let mut jit = Jit::compile(&lir).unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(jit.call("Main", &[]).unwrap(), 0);
}

#[test]
fn jit_recursive_release() {
    let lir = jit_of("class B { let v: Int; init(v: Int) { this.v = v; } } class A { let b: B; init(b: B) { this.b = b; } fn sum(): Int { return this.b.v + 1; } } fn Main(): Int { let a = new A(new B(41)); return a.sum(); }");
    let mut jit = Jit::compile(&lir).unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(jit.call("Main", &[]).unwrap(), 42);
}

const GENREF_PROG: &str = "class Node { let value: Int; init(v: Int) { this.value = v; } } fn testGenRef(): Int { let weakRef: GenRef<Node>? = null; do { let temp = new Node(99); weakRef = GenRef(temp); guard let active = weakRef.get() else { return 0; } } while false guard let stale = weakRef.get() else { return 42; } return stale.value; }";

#[test]
fn jit_genref_expires() {
    let lir = jit_of(GENREF_PROG);
    let mut jit = Jit::compile(&lir).unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(jit.call("testGenRef", &[]).unwrap(), 42);
}

#[test]
fn jit_strings_concat_eq_print() {
    let lir = jit_of(r#"fn Main(): Int { let greeting = "Hello"; let target = "World"; let msg = greeting + ", " + target + "!"; println!(msg, 42); if msg == "Hello, World!" { return 42; } return 0; }"#);
    let mut jit = Jit::compile(&lir).unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(jit.call("Main", &[]).unwrap(), 42);
}

#[test]
fn jit_string_interp_int() {
    let lir = jit_of(r#"fn Main(): Int { let s = "n={40 + 2}!"; println!(s); if s == "n=42!" { return 42; } return 0; }"#);
    let mut jit = Jit::compile(&lir).unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(jit.call("Main", &[]).unwrap(), 42);
}

#[test]
fn jit_string_neq() {
    let lir = jit_of(r#"fn Main(): Int { if "a" != "b" { return 7; } return 0; }"#);
    let mut jit = Jit::compile(&lir).unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(jit.call("Main", &[]).unwrap(), 7);
}

#[test]
fn jit_string_inner_scope() {
    let lir = jit_of(r#"fn Main(): Int { let t = 0; if t == 0 { let s = "a" + "b"; println!(s); } return 7; }"#);
    let mut jit = Jit::compile(&lir).unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(jit.call("Main", &[]).unwrap(), 7);
}

#[test]
fn jit_string_field() {
    let lir = jit_of(r#"class C { let s: String; init(s: String) { this.s = s; } fn get(): String { return this.s; } } fn Main(): Int { let c = new C("xy"); println!(c.get()); if c.get() == "xy" { return 9; } return 0; }"#);
    let mut jit = Jit::compile(&lir).unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(jit.call("Main", &[]).unwrap(), 9);
}

#[test]
fn jit_bool_interp() {
    let lir = jit_of(r#"fn Main(): Int { let s = "v={1 == 1}!"; println!(s); if s == "v=true!" { return 5; } return 0; }"#);
    let mut jit = Jit::compile(&lir).unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(jit.call("Main", &[]).unwrap(), 5);
}

#[test]
fn jit_arrays_basic_flow() {
    let lir = jit_of("fn Main(): Int { let list = [10, 20, 30]; list.push(40); let sum = 0; for x in list { sum = sum + x; } if sum == 100 && list.length == 4 { return 42; } return 0; }");
    let mut jit = Jit::compile(&lir).unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(jit.call("Main", &[]).unwrap(), 42);
}

#[test]
fn jit_nested_arrays() {
    let lir = jit_of("fn Main(): Int { let outer = [[1, 2], [3, 4]]; let t = 0; for row in outer { for v in row { t = t + v; } } if t == 10 { return 42; } return 0; }");
    let mut jit = Jit::compile(&lir).unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(jit.call("Main", &[]).unwrap(), 42);
}

#[test]
fn jit_array_set_get() {
    let lir = jit_of("fn Main(): Int { let a = [1, 2, 3]; a[1] = 20; return a[0] + a[1] + a[2]; }");
    let mut jit = Jit::compile(&lir).unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(jit.call("Main", &[]).unwrap(), 24);
}

const FLOAT_TASK: &str = "fn Main(): Int { let a: Float = 10.5; let b: Float = 20.25; let c = a * 2.0 + b; let fast_c = c.asFast(); let scaled = fast_c * 2.0.asFast(); let result = Int(scaled.asStrict()) / 2; if result == 41 { return 42; } return 0; }";

#[test]
fn jit_float_task_program() {
    let lir = jit_of(FLOAT_TASK);
    let mut jit = Jit::compile(&lir).unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(jit.call("Main", &[]).unwrap(), 42);
}

#[test]
fn jit_float_bits_roundtrip() {
    let lir = jit_of("fn Id(x: Float): Float { return x }");
    let mut jit = Jit::compile(&lir).unwrap_or_else(|e| panic!("{e}"));
    let bits = 41.25f64.to_bits() as i64;
    assert_eq!(jit.call("Id", &[bits]).unwrap(), bits);
}

#[test]
fn jit_float_cmp_and_neg() {
    let lir = jit_of("fn Cmp(a: Float, b: Float): Int { if a < b { return 1; } if a == b { return 2; } return 3; } fn Neg(x: Float): Float { return 0.0 - x }");
    let mut jit = Jit::compile(&lir).unwrap_or_else(|e| panic!("{e}"));
    let (a, b) = (1.5f64.to_bits() as i64, 2.5f64.to_bits() as i64);
    assert_eq!(jit.call("Cmp", &[a, b]).unwrap(), 1);
    assert_eq!(jit.call("Cmp", &[b, b]).unwrap(), 2);
    assert_eq!(jit.call("Cmp", &[b, a]).unwrap(), 3);
    assert_eq!(f64::from_bits(jit.call("Neg", &[a]).unwrap() as u64), -1.5);
}

#[test]
fn jit_int_switch_dispatch() {
    let lir = jit_of("fn F(x: Int): Int { switch x { case 1: return 10; case 2: return 20; default: return 0; } }");
    let mut jit = Jit::compile(&lir).unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(jit.call("F", &[1]).unwrap(), 10);
    assert_eq!(jit.call("F", &[2]).unwrap(), 20);
    assert_eq!(jit.call("F", &[9]).unwrap(), 0);
}

#[test]
fn jit_enum_construct_switch_payload() {
    let lir = jit_of("enum Shape { None, Circle(Int) } fn Eval(s: Shape): Int { switch s { case .None: return 0; case .Circle(v): return v * 2; } } fn Main(): Int { return Eval(Circle(21)); }");
    let mut jit = Jit::compile(&lir).unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(jit.call("Main", &[]).unwrap(), 42);
}

#[test]
fn jit_enum_str_payload_drops() {
    let lir = jit_of("enum Msg { Blank, Text(String) } fn Len(m: Msg): Int { switch m { case .Blank: return 0; case .Text(t): return 7; } } fn Main(): Int { let i = 0 let t = 0 while i < 100 { let m = Text(\"hi\"); t = t + Len(m); i = i + 1; } return t; }");
    let mut jit = Jit::compile(&lir).unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(jit.call("Main", &[]).unwrap(), 700);
}

#[test]
fn jit_thread_spawn_join() {
    let dir = crate::scratch::dir("jit");
    std::fs::write(dir.join("main.rnx"), "fn worker(): Int { let sum = 0 let i = 0 while i < 1000 { sum = sum + 1 i = i + 1 } return sum } fn Main(): Int { let handle = Thread.spawn(worker) let res = handle.join().unwrap() if res == 1000 { return 42 } return 0 }").unwrap();
    let g = frontend::modules::ModuleGraph::build(&dir.join("main.rnx")).unwrap_or_else(|e| panic!("{e}"));
    let mut m = g.resolve().unwrap_or_else(|e| panic!("{e}"));
    let d = frontend::desugar::desugar(&mut m);
    assert!(d.is_empty(), "{d:?}");
    let lir = lir::lower::lower(&m).unwrap_or_else(|e| panic!("{e}"));
    let mut jit = Jit::compile(&lir).unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(jit.call("Main", &[]).unwrap(), 42);
}

#[test]
fn jit_async_await_promise() {
    let src = "async fn sub(x: Int): Int { return x + 1; } async fn compute(): Int { let b = await sub(20); return b + 21; } fn Main(): Int { let r: Int = compute().wait().unwrap(); return r; }";
    let lir = jit_of(src);
    let mut jit = Jit::compile(&lir).unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(jit.call("Main", &[]).unwrap(), 42);
}

#[test]
fn jit_async_main_driver() {
    let src = "async fn Main(): Int { let x = 40; return x + 2; }";
    let lir = jit_of(src);
    let mut jit = Jit::compile(&lir).unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(jit.call("Main", &[]).unwrap(), 42);
}

#[test]
fn jit_async_recursion_with_await() {
    let src = "async fn worker(d: Int): Int { if d <= 0 { return 1; } let n = await worker(d - 1); return n + 10; } async fn Main(): Int { let r = await worker(3); return r + 11; }";
    let lir = jit_of(src);
    let mut jit = Jit::compile(&lir).unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(jit.call("Main", &[]).unwrap(), 42);
}

#[test]
fn jit_std_time_virtual_and_mono() {
    let dir = scratch_dir("stdtime");
    let main = dir.join("main.rnx");
    std::fs::write(&main, "import { Clock } from \"@std/time\";\nfn Main(): Int { let v = Clock.virtual(1000000); v.tick(500000); let d = v.now(); let t0 = Clock.mono(); let t1 = Clock.mono(); if d.nanos == 1500000 && d.toMillis() == 1 && t1.nanos >= t0.nanos { return 42; } return 0; }\n").unwrap();
    let g = frontend::modules::ModuleGraph::build(&main).unwrap();
    let mut m = g.resolve().unwrap();
    assert!(frontend::desugar::desugar(&mut m).is_empty());
    let lir = lir::lower::lower(&m).unwrap();
    let mut jit = Jit::compile(&lir).unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(jit.call("Main", &[]).unwrap(), 42);
}

#[test]
fn jit_std_random_determinism() {
    let dir = scratch_dir("stdrandom");
    let main = dir.join("main.rnx");
    std::fs::write(&main, "import { Rng, CryptoRng } from \"@std/random\";\nfn Main(): Int { let r1 = Rng.seeded(1337); let r2 = Rng.seeded(1337); if r1.next() != r2.next() { return 0; } if r1.next() != r2.next() { return 0; } let b = r1.int(10, 20); if b < 10 || b > 20 { return 0; } let c = CryptoRng.int(); let d = c == c; if d { return 42; } return 0; }\n").unwrap();
    let g = frontend::modules::ModuleGraph::build(&main).unwrap();
    let mut m = g.resolve().unwrap();
    assert!(frontend::desugar::desugar(&mut m).is_empty());
    let lir = lir::lower::lower(&m).unwrap();
    let mut jit = Jit::compile(&lir).unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(jit.call("Main", &[]).unwrap(), 42);
}

#[test]
fn jit_std_fs_roundtrip() {
    let dir = scratch_dir("stdfs");
    let main = dir.join("main.rnx");
    let target = dir.join("t.txt");
    let src = format!("import fs, {{ File, OpenMode, Path }} from \"@std/fs\";\nfn Main(): Int {{ let p = \"{}\"; let w = File.open(p, OpenMode.Write); w.writeText(\"abc\"); w.close(); if !Path.exists(p) {{ return 0; }} let r = File.open(p, OpenMode.Read); let c = r.readText().unwrapOr(\"\"); r.close(); let j = Path.join(\"a\", \"b\"); if c == \"abc\" && j == \"a/b\" && fs.remove(p).unwrapOr(false) && !Path.exists(p) {{ return 42; }} return 0; }}\n", target.to_string_lossy());
    std::fs::write(&main, src).unwrap();
    let g = frontend::modules::ModuleGraph::build(&main).unwrap();
    let mut m = g.resolve().unwrap();
    assert!(frontend::desugar::desugar(&mut m).is_empty());
    let lir = lir::lower::lower(&m).unwrap();
    let mut jit = Jit::compile(&lir).unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(jit.call("Main", &[]).unwrap(), 42);
}

#[test]
fn jit_std_env_roundtrip() {
    let dir = scratch_dir("stdenv");
    let main = dir.join("main.rnx");
    std::fs::write(&main, "import { Env } from \"@std/env\";\nfn Main(): Int { Env.set(\"RNX_JIT_ENV_KEY\", \"v42\"); let v = Env.get(\"RNX_JIT_ENV_KEY\"); let c = Env.cwd(); let n = Env.args().length; if v == \"v42\" && c != \"\" && n >= 1 { return 42; } return 0; }\n").unwrap();
    let g = frontend::modules::ModuleGraph::build(&main).unwrap();
    let mut m = g.resolve().unwrap();
    assert!(frontend::desugar::desugar(&mut m).is_empty());
    let lir = lir::lower::lower(&m).unwrap();
    let mut jit = Jit::compile(&lir).unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(jit.call("Main", &[]).unwrap(), 42);
}

#[test]
fn jit_std_math_scalar_and_vec() {
    let dir = scratch_dir("stdmath");
    let main = dir.join("main.rnx");
    std::fs::write(&main, "import { Math, Vec2 } from \"@std/math\";\nfn Main(): Int { if Math.sqrt(16.0) != 4.0 { return 0; } if Math.floor(2.7) != 2.0 { return 0; } if Math.sin(0.0) != 0.0 { return 0; } let v = new Vec2(3.0, 4.0); if v.length() != 5.0 { return 0; } if Int(Math.PI() * 1000000.0) != 3141592 { return 0; } return 42; }\n").unwrap();
    let g = frontend::modules::ModuleGraph::build(&main).unwrap();
    let mut m = g.resolve().unwrap();
    assert!(frontend::desugar::desugar(&mut m).is_empty());
    let lir = lir::lower::lower(&m).unwrap();
    let mut jit = Jit::compile(&lir).unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(jit.call("Main", &[]).unwrap(), 42);
}

#[test]
fn jit_std_collections_map_set() {
    let dir = scratch_dir("stdcol");
    let main = dir.join("main.rnx");
    std::fs::write(&main, "import { Map, Set } from \"@std/collections\";\nfn Main(): Int { let m = new Map(); m.set(\"a\", 1); m.set(\"b\", 2); if !m.has(\"a\") { return 0; } if (m.get(\"b\") ?? -1) != 2 { return 0; } m.delete(\"a\"); if m.len() != 1 { return 0; } let k = m.keys(); if k.length != 1 || k[0] != \"b\" { return 0; } let v = m.values(); let vv: Int = v[0]; if vv != 2 { return 0; } m.clear(); if m.len() != 0 { return 0; } let s = new Set(); s.add(\"x\"); if !s.has(\"x\") || s.len() != 1 { return 0; } if s.delete(\"x\") != true { return 0; } s.clear(); return 42; }\n").unwrap();
    let g = frontend::modules::ModuleGraph::build(&main).unwrap();
    let mut m = g.resolve().unwrap();
    assert!(frontend::desugar::desugar(&mut m).is_empty());
    let lir = lir::lower::lower(&m).unwrap();
    let mut jit = Jit::compile(&lir).unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(jit.call("Main", &[]).unwrap(), 42);
}

#[test]
fn jit_std_sync_atomic_channel() {
    let dir = scratch_dir("stdsync");
    let main = dir.join("main.rnx");
    std::fs::write(&main, "import { AtomicInt, Channel } from \"@std/sync\";\nfn worker(): Int { let c = AtomicInt.byId(41); c.fetchAdd(10); let ch = Channel.byId(41); ch.send(32); return 0; }\nfn Main(): Int { let c = AtomicInt.byId(41); c.set(0); let ch = Channel.byId(41); if ch.tryRecv() != -1 { return 0; } if !c.cas(0, 0) { return 0; } let h = Thread.spawn(worker); let r = ch.recv(); h.join(); if ch.len() != 0 { return 0; } if r + c.get() == 42 { return 42; } return 0; }\n").unwrap();
    let g = frontend::modules::ModuleGraph::build(&main).unwrap();
    let mut m = g.resolve().unwrap();
    assert!(frontend::desugar::desugar(&mut m).is_empty());
    let lir = lir::lower::lower(&m).unwrap();
    let mut jit = Jit::compile(&lir).unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(jit.call("Main", &[]).unwrap(), 42);
}

#[test]
fn jit_stdlib_grand_tour() {
    std::fs::create_dir_all("target").unwrap();
    let main = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../cli/tests/fixtures/grand_tour/src/main.rnx");
    let g = frontend::modules::ModuleGraph::build(&main).unwrap();
    let mut m = g.resolve().unwrap();
    assert!(frontend::desugar::desugar(&mut m).is_empty());
    let lir = lir::lower::lower(&m).unwrap();
    let mut jit = Jit::compile(&lir).unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(jit.call("Main", &[]).unwrap(), 42);
    assert!(!std::path::Path::new("target/grand_tour_tmp.txt").exists());
    let _ = std::fs::remove_dir("target");
}

#[test]
fn jit_multi_package_deps() {
    let main = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../cli/tests/fixtures/multi_package/app/src/main.rnx");
    let g = frontend::modules::ModuleGraph::build(&main).unwrap();
    let mut m = g.resolve().unwrap();
    assert!(frontend::desugar::desugar(&mut m).is_empty());
    let lir = lir::lower::lower(&m).unwrap_or_else(|e| panic!("{e}"));
    let mut jit = Jit::compile(&lir).unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(jit.call("Main", &[]).unwrap(), 42);
}

#[test]
fn jit_is_const_false_arm_no_host_abort() {
    let lir = jit_of(
        "fn Kind(x: Int): Int { switch x { case is String: return 1; default: return 0; } }
         fn Main(): Int { return Kind(7); }",
    );
    let mut jit = Jit::compile(&lir).unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(jit.call("Kind", &[7]).unwrap(), 0);
    assert_eq!(jit.call("Main", &[]).unwrap(), 0);
}

#[test]
fn jit_is_class_check_no_host_abort() {
    let lir = jit_of(
        "class Box { let v: Int; init(v: Int) { this.v = v; } }
         fn IsBox(v: Any): Int { switch v { case is Box: return 1; default: return 0; } }
         fn Main(): Int { let b = new Box(41); return IsBox(b) + IsBox(7); }",
    );
    let mut jit = Jit::compile(&lir).unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(jit.call("Main", &[]).unwrap(), 1);
}

#[test]
fn jit_div_zero_reports_fatal_with_span() {
    let lir = jit_of("fn Half(x: Int): Int { return x / 0 } fn Main(): Int { return Half(3) }");
    let mut jit = Jit::compile(&lir).unwrap_or_else(|e| panic!("{e}"));
    let e = jit.call("Main", &[]).unwrap_err();
    assert!(e.message.contains("division by zero"), "{}", e.message);
    let span = e.span.expect("fatal must carry source span");
    assert!(span.start < span.end, "{span:?}");
}

#[test]
fn jit_int_div_mod_match_interpreter() {
    let lir = jit_of(
        "fn Q(a: Int, b: Int): Int { return a / b }
         fn R(a: Int, b: Int): Int { return a % b }
         fn MinNeg1Div(): Int { let m = -9223372036854775807 - 1; return m / -1 }
         fn MinNeg1Mod(): Int { let m = -9223372036854775807 - 1; return m % -1 }
         fn Main(): Int { return 0 }",
    );
    let mut jit = Jit::compile(&lir).unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(jit.call("Q", &[7, 3]).unwrap(), 2);
    assert_eq!(jit.call("R", &[7, 3]).unwrap(), 1);
    assert_eq!(jit.call("Q", &[-7, 3]).unwrap(), -2);
    assert_eq!(jit.call("R", &[-7, 3]).unwrap(), -1);
    assert_eq!(jit.call("MinNeg1Div", &[]).unwrap(), i64::MIN);
    assert_eq!(jit.call("MinNeg1Mod", &[]).unwrap(), 0);
}

#[test]
fn jit_array_reduce_int_println() {
    let lir = jit_of("fn Main(): Int { let xs = [1, 2, 3, 4, 5, 6, 7, 8]; println!(xs.reduce(0, (acc: Int, x: Int): Int => acc + x)); println!([4, 9, 16].reduce<Int>(0, (acc: Int, x: Int): Int => acc + x)); return 7; }");
    let mut jit = Jit::compile(&lir).unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(jit.call("Main", &[]).unwrap(), 7);
}

#[test]
fn jit_array_reduce_float_and_bool_println() {
    let lir = jit_of("fn Main(): Int { println!([1.5, 2.5].reduce(0.0, (acc: Float, x: Float): Float => acc + x)); println!([true, true].reduce(true, (acc: Bool, x: Bool): Bool => acc && x)); return 7; }");
    let mut jit = Jit::compile(&lir).unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(jit.call("Main", &[]).unwrap(), 7);
}

#[test]
fn jit_arrayiter_strings_from_helper() {
    let lir = jit_of("fn make(): ArrayIter<String> { return new ArrayIter<String>([\"a\", \"b\", \"c\"]); } fn Main(): Int { let it = make(); let a = it.next() ?? \"\"; let b = it.next() ?? \"\"; let c = it.next() ?? \"\"; if a == \"a\" && b == \"b\" && c == \"c\" { return 42; } return 0; }");
    let mut jit = Jit::compile(&lir).unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(jit.call("Main", &[]).unwrap(), 42);
}

#[test]
fn jit_chunks_guide_last_chunk() {
    let lir = jit_of("class Chunks with Iterable<String> { let text: String; let size: Int; init(text: String, size: Int) { this.text = text; this.size = size; } fn iterator(): Iterator<String> { let parts: Array<String> = []; let i = 0; while i < this.text.length() { parts.push(this.text.slice(i, i + this.size)); i = i + this.size; } return new ArrayIter<String>(parts); } } fn Main(): Int { let last = \"\"; let n = 0; for part in new Chunks(\"abcdefg\", 3) { last = part; n = n + 1; } if n == 3 && last == \"g\" { return 42; } return 0; }");
    let mut jit = Jit::compile(&lir).unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(jit.call("Main", &[]).unwrap(), 42);
}

#[test]
fn jit_local_arc_ops_execute_plain_retain_release() {
    use lir::instr::Instr;
    let mut lir = jit_of("class Point { let x: Int; let y: Int; init(x: Int, y: Int) { this.x = x; this.y = y; } } fn Main(): Int { let a = new Point(1, 2); let b = new Point(3, 4); b = a; return b.x + b.y; }");
    let mut flagged = 0usize;
    for f in &mut lir.functions {
        for block in &mut f.blocks {
            for ins in &mut block.instrs {
                match ins {
                    Instr::Retain { local, .. }
                    | Instr::Release { local, .. }
                    | Instr::ReleaseAs { local, .. } => {
                        *local = true;
                        flagged += 1;
                    }
                    _ => {}
                }
            }
        }
    }
    assert!(flagged > 0, "lowered module has no arc ops to flag");
    let mut jit = Jit::compile(&lir).unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(jit.call("Main", &[]).unwrap(), 3);
}

#[test]
fn jit_layout_intrinsics_fold() {
    let lir = jit_of(
        "struct Mixed { let b: Byte; let i: Int; let f: Float32; let s: String; } \
         record PairRec(x: Int, y: Float32) \
         fn Main(): Int { return sizeof<Mixed>() + offsetof<Mixed>(\"i\") + offsetof<Mixed>(\"f\") + alignof<Float32>() + sizeof<Int>() + sizeof<Array<Float32>>() + sizeof<PairRec>() + offsetof<PairRec>(\"y\") + sizeof<Pointer<Float32>>() }",
    );
    let mut jit = Jit::compile(&lir).unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(jit.call("Main", &[]).unwrap(), 188);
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
fn jit_foreign_identity_same_name_alias_reaches_libc() {
    let lir = jit_of(FOREIGN_IDENTITY);
    let mut jit = Jit::compile(&lir).unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(jit.call("Main", &[]).unwrap(), 0);
}

#[test]
fn jit_threadlocal_persists_on_one_thread() {
    let lir = jit_of(
        "fn Bump(): Int { threadlocal let n: Int = 10 n = n + 1 return n } \
         fn Main(): Int { return Bump() * 100 + Bump() }",
    );
    let mut jit = Jit::compile(&lir).unwrap_or_else(|e| panic!("{e}"));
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
fn jit_unsafe_expr_foreign_result() {
    let lir = jit_of(UNSAFE_EXPR_FOREIGN);
    let mut jit = Jit::compile(&lir).unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(jit.call("Main", &[]).unwrap(), 0);
}

#[test]
fn jit_global_allocator_counting() {
    runtime::native::reset_allocator();
    let lir = jit_of(COUNTING_ALLOCATOR);
    let mut jit = Jit::compile(&lir).unwrap_or_else(|e| panic!("{e}"));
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
fn jit_alloc_failure_child() {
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
        let lir = jit_of(&src);
        let mut jit = Jit::compile(&lir).unwrap_or_else(|e| panic!("{e}"));
        let _ = jit.call("Main", &[]);
        return;
    }
    let exe = std::env::current_exe().unwrap();
    for (mode, expect_marker) in [("handler", 1usize), ("handler-always", 0), ("none", 0)] {
        let out = std::process::Command::new(&exe)
            .args(["--exact", "jit_alloc_failure_child", "--nocapture"])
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
fn jit_panic_handler_dispatch_child() {
    let mode = std::env::var("RNX_PANIC_HANDLER_CHILD").unwrap_or_default();
    if !mode.is_empty() {
        let src = match mode.as_str() {
            "handler" => format!("{PANIC_HANDLER_SRC}{PANIC_BOOM}"),
            "handler-panics" => format!("{PANIC_HANDLER_PANICS_SRC}{PANIC_BOOM}"),
            _ => PANIC_BOOM.to_string(),
        };
        let lir = jit_of(&src);
        let mut jit = Jit::compile(&lir).unwrap_or_else(|e| panic!("{e}"));
        let _ = jit.call("Main", &[]);
        return;
    }
    let exe = std::env::current_exe().unwrap();
    for (mode, expect_marker) in [("handler", 1usize), ("handler-panics", 1), ("none", 0)] {
        let out = std::process::Command::new(&exe)
            .args(["--exact", "jit_panic_handler_dispatch_child", "--nocapture"])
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
