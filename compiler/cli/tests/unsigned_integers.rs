#[cfg(test)]
#[path = "../../testkit/scratch.rs"]
mod scratch;

const U64_MAX: &str = "18446744073709551615";

const U64_MAX_PRINT: &str = "fn Main(): Int {
    let max: UInt = 18446744073709551615
    println!(max)
    return 0
}
";

const UNSIGNED_OPERATIONS: &str = "fn Main(): Int {
    let max: UInt = 18446744073709551615
    let two: UInt = 2
    let half = max / two
    if half == 9223372036854775807 {
        if max > two { return 42 }
    }
    return 0
}
";

const NARROW_CAST: &str = "fn Main(): Int {
    let v = 4294967296 as UInt8
    println!(v)
    if v == 0 { return 0 }
    return 1
}
";

const BAD_RANGE: &str = "fn Main(): Int {
    let v: UInt8 = 300
    return 0
}
";

fn write_src(tag: &str, src: &str) -> crate::scratch::Scratch {
    let dir = crate::scratch::dir(tag);
    std::fs::write(dir.join("main.rnx"), src).unwrap();
    dir
}

fn rnx(dir: &std::path::Path, args: &[&str]) -> std::process::Output {
    let rnx = env!("CARGO_BIN_EXE_rnx");
    let mut cmd = std::process::Command::new(rnx);
    cmd.current_dir(dir);
    cmd.env("NO_COLOR", "1");
    for a in args {
        cmd.arg(a);
    }
    cmd.output().unwrap()
}

fn combined(out: &std::process::Output) -> String {
    String::from_utf8_lossy(&out.stdout).into_owned() + &String::from_utf8_lossy(&out.stderr)
}

fn assert_success(tag: &str, src: &str, expected: &str) {
    let dir = write_src(tag, src);
    let main = dir.join("main.rnx");
    let main = main.to_str().unwrap();
    for backend in ["interpreter", "cranelift", "llvm"] {
        let out = rnx(&dir, &["run", main, "--backend", backend]);
        assert!(out.status.success(), "{backend}: {}", combined(&out));
        assert_eq!(
            String::from_utf8(out.stdout).unwrap(),
            expected,
            "{backend} stdout"
        );
    }
}

fn assert_exit(tag: &str, src: &str, code: i32) {
    let dir = write_src(tag, src);
    let main = dir.join("main.rnx");
    let main = main.to_str().unwrap();
    for backend in ["interpreter", "cranelift", "llvm"] {
        let out = rnx(&dir, &["run", main, "--backend", backend]);
        assert_eq!(out.status.code(), Some(code), "{backend}: {}", combined(&out));
    }
}

#[test]
fn u64_max_literal_prints_on_every_backend() {
    assert_success("uintmax", U64_MAX_PRINT, &format!("{U64_MAX}\n"));
}

#[test]
fn unsigned_division_and_comparison_agree_on_every_backend() {
    assert_exit("uintops", UNSIGNED_OPERATIONS, 42);
}

#[test]
fn narrow_unsigned_cast_truncates_on_every_backend() {
    assert_success("uinttrunc", NARROW_CAST, "0\n");
}

#[test]
fn out_of_range_unsigned_literal_is_rejected() {
    let dir = write_src("uintrange", BAD_RANGE);
    let main = dir.join("main.rnx");
    let main = main.to_str().unwrap();
    let checked = rnx(&dir, &["check", main]);
    assert!(!checked.status.success(), "check must reject the literal");
    assert!(combined(&checked).contains("E306"), "{}", combined(&checked));
    for backend in ["interpreter", "cranelift", "llvm"] {
        let out = rnx(&dir, &["run", main, "--backend", backend]);
        assert!(!out.status.success(), "{backend} must reject the literal");
        assert!(combined(&out).contains("E306"), "{}", combined(&out));
    }
}
