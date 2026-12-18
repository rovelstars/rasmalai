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
