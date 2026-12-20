use crate::scratch;
use std::process::Command;

const BACKENDS: [&str; 3] = ["interpreter", "cranelift", "llvm"];

fn write_src(tag: &str, src: &str) -> (std::path::PathBuf, scratch::Scratch) {
    let dir = scratch::dir(tag);
    let main = dir.join("main.rnx");
    std::fs::write(&main, src).unwrap();
    (main, dir)
}

fn run(src_path: &std::path::Path, backend: &str) -> std::process::Output {
    Command::new(env!("CARGO_BIN_EXE_rnx"))
        .arg("run")
        .arg("-O")
        .arg("1")
        .arg("--backend")
        .arg(backend)
        .arg(src_path)
        .env("NO_COLOR", "1")
        .output()
        .unwrap()
}

fn stdout(output: &std::process::Output) -> String {
    String::from_utf8_lossy(&output.stdout).into_owned()
}

fn stderr(output: &std::process::Output) -> String {
    String::from_utf8_lossy(&output.stderr).into_owned()
}

fn assert_status(output: &std::process::Output, want: i32, backend: &str) {
    assert_eq!(
        output.status.code(),
        Some(want),
        "{backend}: unexpected status {:?}\n{}\n{}",
        output.status.code(),
        stdout(output),
        stderr(output)
    );
}

const FLOAT_TO_INT_SRC: &str = r#"fn Main(): Int {
    let hi = Int(1.0e30);
    let lo = Int(-1.0e30);
    let nan = Int(Float.nan());
    println!("conv:", hi, lo, nan);
    return 42;
}
"#;

#[test]
fn float_to_int_saturates_and_maps_nan_to_zero() {
    let (path, _dir) = write_src("f2i-parity", FLOAT_TO_INT_SRC);
    for backend in BACKENDS {
        let out = run(&path, backend);
        assert_status(&out, 42, backend);
        assert_eq!(
            stdout(&out),
            "conv: 9223372036854775807 -9223372036854775808 0\n",
            "{backend} float-to-int result"
        );
    }
}

const DOT_SRC: &str = r#"import { Vec4f } from "@std/simd";

fn Main(): Int {
    let a = new Vec4f(100000000.0, 1.0, -100000000.0, 1.0);
    let b = new Vec4f(1.0, 1.0, 1.0, 1.0);
    let n = Int(a.dot(b));
    println!("dot:", n);
    if n == 1 {
        return 42;
    }
    return 1;
}
"#;

#[test]
fn vec_dot_cancelling_lanes_agree() {
    let (path, _dir) = write_src("dot-parity", DOT_SRC);
    for backend in BACKENDS {
        let out = run(&path, backend);
        assert_status(&out, 42, backend);
        assert_eq!(stdout(&out), "dot: 1\n", "{backend} dot result");
    }
}

const OOB_SRC: &str = r#"import { Vec4f } from "@std/simd";

fn Main(): Int {
    let v = new Vec4f(1.0, 2.0, 3.0, 4.0);
    let i = 4;
    println!("before");
    println!(v.get(i));
    println!("after");
    return 42;
}
"#;

#[test]
fn vec_extract_oob_reports_a_span_without_aborting() {
    let (path, _dir) = write_src("vec-oob-parity", OOB_SRC);
    for backend in BACKENDS {
        let out = run(&path, backend);
        let combined = format!("{}{}", stdout(&out), stderr(&out));
        assert!(
            combined.contains("vector lane") && combined.contains("out of range"),
            "{backend}: missing located message: {combined}"
        );
        assert!(
            combined.contains("7:14"),
            "{backend}: missing source span: {combined}"
        );
        assert!(
            !combined.contains("rnx panic"),
            "{backend}: fell back to rnx_panic: {combined}"
        );
        assert_status(&out, 1, backend);
        assert!(
            !stdout(&out).contains("after"),
            "{backend}: continued after fatal error"
        );
    }
}

const ARC_SRC: &str = r#"import { liveCount } from "@std/testing";

class Box { let n: Int = 0 }

fn plain(b: Box): Int { return b.n + 1 }
fn throwing(b: Box): Int throws { throw "bad" }

fn callPlain(): Int {
    let b = new Box()
    return plain(b)
}

fn callThrowing(): Int {
    let b = new Box()
    let r = 0
    try {
        r = throwing(b)
    } catch (e) {
        r = 1
    }
    return r
}

fn Main(): Int {
    let before = liveCount()
    let a = callPlain()
    let d = callThrowing()
    let delta = liveCount() - before
    println!("live:", delta, "a:", a, "d:", d)
    if delta == 0 && a == 1 && d == 1 {
        return 42
    }
    return 1
}
"#;

const AUDIT_ARC_SRC: &str = r#"import { liveCount } from "@std/testing";
class Box { let n: Int = 0 }
fn boom(b: Box): Int { return 1 }
fn Main(): Int {
    let before = liveCount()
    let b = new Box()
    let x = boom(b)
    return liveCount() - before
}
"#;

#[test]
fn audit_arc_repro_reports_zero_live_delta() {
    let (path, _dir) = write_src("arc-audit-repro", AUDIT_ARC_SRC);
    for backend in BACKENDS {
        let out = run(&path, backend);
        assert_status(&out, 0, backend);
    }
}

#[test]
fn object_arguments_release_on_normal_and_throwing_paths() {
    let (path, _dir) = write_src("arc-parity", ARC_SRC);
    for backend in BACKENDS {
        let out = run(&path, backend);
        assert_status(&out, 42, backend);
        assert_eq!(stdout(&out), "live: 0 a: 1 d: 1\n", "{backend} live count");
    }
}

const GENREF_INVALIDATE_SRC: &str = r#"class Widget {
    let n: Int = 42
}

fn makeRef(): GenRef<Widget> {
    let w = new Widget()
    return GenRef.of(w)
}

class Holder {
    let g: GenRef<Widget>
    let bag: Array<GenRef<Widget>>
    init(g: GenRef<Widget>) {
        this.g = g
        this.bag = [g]
    }
    fn getN(): Int {
        let v = this.g.get()
        if v == null {
            return -1
        }
        return v.n
    }
}

fn Main(): Int {
    let holder = new Holder(makeRef())
    let live = holder.getN()
    let bagged = holder.bag[0].get()
    if live == -1 && bagged == null {
        println!("invalidated")
        return 42
    }
    println!("NOT-invalidated live:", live)
    return 1
}
"#;

#[test]
fn genref_invalidates_on_destroy_all_backends() {
    let (path, _dir) = write_src("genref-invalidate-parity", GENREF_INVALIDATE_SRC);
    for backend in BACKENDS {
        let out = run(&path, backend);
        assert_status(&out, 42, backend);
        assert_eq!(stdout(&out), "invalidated\n", "{backend} genref invalidation");
    }
}
// Regression for erased-payload ARC in Result/Promise helpers. Generic
// payloads are stored as `Any`; unwrap/unwrapOr used to retain the payload a
// second time, and a fresh fallback that only appeared on one branch of an
// unwrap could be stack-promoted alongside a heap payload alias. Both showed
// up as object leaks per iteration when the payload was created in a loop.
const ERASED_ARC_SRC: &str = r#"import { Promise } from "@std/async";
import { liveCount } from "@std/testing";

class P {
    let x: Int;
    init(x: Int) { this.x = x; }
}

class BoxAny {
    let v: Any;
    init(v: Any) { this.v = v; }
    fn get(): Any { return this.v; }
}

fn boxedCast(n: Int): Int {
    let sum = 0;
    let i = 0;
    while i < n {
        let p = new P(i);
        let b = new BoxAny(p);
        let g: P = b.get() as P;
        sum = sum + g.x;
        i = i + 1;
    }
    return sum;
}

fn promiseWait(n: Int): Int {
    let sum = 0;
    let i = 0;
    while i < n {
        let p = new P(i);
        let got: P = Promise.resolve<P>(p).wait().unwrapOr(p);
        sum = sum + got.x;
        i = i + 1;
    }
    return sum;
}

fn promiseUnwrap(n: Int): Int {
    let sum = 0;
    let i = 0;
    while i < n {
        let p = new P(i);
        let r: Result<P, String> = Promise.resolve<P>(p).wait();
        let got = r.unwrap();
        sum = sum + got.x;
        i = i + 1;
    }
    return sum;
}

fn promiseFreshFallback(n: Int): Int {
    let sum = 0;
    let i = 0;
    while i < n {
        let p = new P(i);
        let got: P = Promise.resolve<P>(p).wait().unwrapOr(new P(-1));
        sum = sum + got.x;
        i = i + 1;
    }
    return sum;
}

fn resultFreshFallback(n: Int): Int {
    let sum = 0;
    let i = 0;
    while i < n {
        let p = new P(i);
        let r: Result<P, String> = Result.Ok<P, String>(p);
        let got: P = r.unwrapOr(new P(-1));
        sum = sum + got.x;
        i = i + 1;
    }
    return sum;
}

fn resolverWait(n: Int): Int {
    let sum = 0;
    let i = 0;
    while i < n {
        let p = new P(i);
        let wr = Promise.withResolvers<P>();
        wr.resolve(p);
        let got: P = wr.promise.wait().unwrapOr(p);
        sum = sum + got.x;
        i = i + 1;
    }
    return sum;
}

fn Main(): Int {
    let before = liveCount();
    let n = 200;
    let sum = boxedCast(n) + promiseWait(n) + promiseUnwrap(n)
        + promiseFreshFallback(n) + resultFreshFallback(n) + resolverWait(n);
    let delta = liveCount() - before;
    println!("live:", delta, "sum:", sum);
    if delta == 0 && sum == 119400 {
        return 42;
    }
    return 1;
}
"#;

#[test]
fn erased_payload_loops_release_every_iteration() {
    let (path, _dir) = write_src("erased-arc-parity", ERASED_ARC_SRC);
    for backend in BACKENDS {
        let out = run(&path, backend);
        assert_status(&out, 42, backend);
        assert_eq!(
            stdout(&out),
            "live: 0 sum: 119400\n",
            "{backend} erased payload live count"
        );
    }
}

const GENERIC_ARRAY_MUTATION_SRC: &str = r#"import { liveCount } from "@std/testing";

fn pushPlain(xs: Array<Int>) { xs.push(99); }
fn pushGeneric<T>(xs: Array<T>) { xs.push(99); }
fn setFirstGeneric<T>(xs: Array<T>) { xs[0] = 42; }
fn mutateStrings<T>(xs: Array<T>) {
    xs[0] = "changed";
    xs.push("extra");
}
fn truncateGeneric<T>(xs: Array<T>) {
    xs.pop();
    xs.pop();
}
fn pushFloatGeneric<T>(xs: Array<T>) { xs.push(1.5); }

fn runLoops(n: Int): Int {
    let bad = 0;
    let i = 0;
    while i < n {
        let ss = ["a", "b"];
        mutateStrings(ss);
        if !(ss.length() == 3 && ss[0] == "changed" && ss[2] == "extra") { bad = bad + 1; }
        let ns = [1, 2, 3];
        pushGeneric(ns);
        if !(ns.length() == 4 && ns[3] == 99) { bad = bad + 1; }
        i = i + 1;
    }
    return bad;
}

fn Main(): Int {
    let bad = 0;
    let a = [1, 2, 3];
    pushPlain(a);
    if !(a.length() == 4 && a[3] == 99) { bad = bad + 1; }
    let b = [1, 2, 3];
    pushGeneric(b);
    if !(b.length() == 4 && b[3] == 99) { bad = bad + 1; }
    let b2 = [1, 2, 3];
    pushGeneric<Int>(b2);
    if !(b2.length() == 4 && b2[3] == 99) { bad = bad + 1; }
    let c = [1, 2, 3];
    setFirstGeneric(c);
    if c[0] != 42 { bad = bad + 1; }
    let fs = [0.5];
    pushFloatGeneric(fs);
    if !(fs.length() == 2 && fs[1] == 1.5) { bad = bad + 1; }
    let d = [1, 2, 3, 4];
    truncateGeneric(d);
    if !(d.length() == 2 && d[0] == 1 && d[1] == 2) { bad = bad + 1; }
    let before = liveCount();
    bad = bad + runLoops(200);
    let delta = liveCount() - before;
    println!("bad:", bad, "live:", delta);
    if bad == 0 && delta == 0 {
        return 42;
    }
    return 1;
}
"#;

#[test]
fn generic_array_mutation_propagates_to_caller() {
    let (path, _dir) = write_src("generic-array-mutation", GENERIC_ARRAY_MUTATION_SRC);
    for backend in BACKENDS {
        let out = run(&path, backend);
        assert_status(&out, 42, backend);
        assert_eq!(
            stdout(&out),
            "bad: 0 live: 0\n",
            "{backend} generic array mutation"
        );
    }
}

const FLOAT32_SRC: &str = r#"fn Main(): Int {
    let a: Float32 = 1.5;
    let b: Float32 = 2.25;
    let c: Float32 = a * b + 1.0;
    let big: Float32 = 16777217.0;
    let widened: Float = Float(big);
    let narrowed: Float32 = 0.1;
    let arr: Array<Float32> = [1.5, 2.5, 3.5];
    arr.push(4.5);
    arr[0] = 9.5;
    let bits = c.toBits();
    let back = Float32.fromBits(bits);
    let fast: FastFloat32 = a.asFast() * b.asFast();
    let mixed: Float = Float(a) + 2.5;
    let casted: Float32 = Float32(3);
    let from_int: Float32 = 7;
    println!("c:", c, c.toString());
    println!("big:", big, widened == 16777216.0);
    println!("narrowed:", narrowed > 0.09 && narrowed < 0.11, Float(narrowed) > 0.1);
    println!("arr:", arr.length(), arr[0], arr[3]);
    println!("bits:", back == c, Float32.isNaN(c), Float32.nan() != Float32.nan());
    println!("fast:", fast.asStrict(), fast.asStrict() == 3.375);
    println!("mixed:", mixed, casted, from_int, Int(from_int));
    if c == 4.375 && big == 16777216.0 && arr[0] == 9.5 && back == c && fast.asStrict() == 3.375 && mixed == 4.0 && casted == 3.0 {
        return 42;
    }
    return 1;
}
"#;

#[test]
fn float32_semantics_agree_across_backends() {
    let (path, _dir) = write_src("float32-parity", FLOAT32_SRC);
    for backend in BACKENDS {
        let out = run(&path, backend);
        assert_status(&out, 42, backend);
        assert_eq!(
            stdout(&out),
            "c: 4.375 4.375\nbig: 16777216.0 true\nnarrowed: true true\narr: 4 9.5 4.5\nbits: true false true\nfast: 3.375 true\nmixed: 4.0 3.0 7.0 7\n",
            "{backend} float32 semantics"
        );
    }
}

const FLOAT32_MIX_SRC: &str = r#"fn Main(): Int {
    let a: Float32 = 1.5;
    let b = a.asFast() + 2.5;
    println!(b);
    return 42;
}
"#;

const REDUCE_PRINT_SRC: &str = r#"fn Main(): Int {
    let xs = [1, 2, 3, 4, 5, 6, 7, 8];
    println!(xs.reduce(0, (acc: Int, x: Int): Int => acc + x));
    println!([4, 9, 16].reduce<Int>(0, (acc: Int, x: Int): Int => acc + x));
    return 42;
}
"#;

#[test]
fn array_reduce_prints_across_backends() {
    let (path, _dir) = write_src("reduce-parity", REDUCE_PRINT_SRC);
    for backend in BACKENDS {
        let out = run(&path, backend);
        assert_status(&out, 42, backend);
        assert_eq!(stdout(&out), "36\n29\n", "{backend} reduce result");
    }
}

const CHUNKS_GUIDE_SRC: &str = r#"class Chunks with Iterable<String> {
    let text: String;
    let size: Int;

    init(text: String, size: Int) {
        this.text = text;
        this.size = size;
    }

    fn iterator(): Iterator<String> {
        let parts: Array<String> = [];
        let i = 0;
        while i < this.text.length() {
            parts.push(this.text.slice(i, i + this.size));
            i = i + this.size;
        }
        return new ArrayIter<String>(parts);
    }
}

fn Main(): Int {
    for part in new Chunks("abcdefg", 3) {
        println!(part);
    }
    return 42;
}
"#;

#[test]
fn chunks_guide_prints_across_backends() {
    let (path, _dir) = write_src("chunks-guide-parity", CHUNKS_GUIDE_SRC);
    for backend in BACKENDS {
        let out = run(&path, backend);
        assert_status(&out, 42, backend);
        assert_eq!(stdout(&out), "abc\ndef\ng\n", "{backend} chunks result");
    }
}

#[test]
fn float32_strict_fast_mix_is_e305() {
    let (path, _dir) = write_src("float32-mix", FLOAT32_MIX_SRC);
    for backend in BACKENDS {
        let out = run(&path, backend);
        let combined = format!("{}{}", stdout(&out), stderr(&out));
        assert!(
            combined.contains("E305"),
            "{backend}: expected E305 for Float32/FastFloat32 mix, got: {combined}"
        );
    }
}
