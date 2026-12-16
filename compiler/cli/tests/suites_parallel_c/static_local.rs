use std::path::Path;
use std::process::Command;

fn rnx() -> String {
    env!("CARGO_BIN_EXE_rnx").to_string()
}

const REPRO: &str = r#"class Box {
    let n: Int
    init(n: Int) { this.n = n }
    fn bump(): Int {
        this.n = this.n + 1
        return this.n
    }
}

fn counter(): Int {
    static let n: Int = 10
    n = n + 1
    return n
}

fn counterPlain(): Int {
    let n: Int = 10
    n = n + 1
    return n
}

fn boxStatic(): Int {
    static let b: Box = new Box(0)
    return b.bump()
}

fn shadowTest(): Int {
    static let n: Int = 1
    if true {
        let n: Int = 50
        n = n + 1
    }
    n = n + 1
    return n
}

fn closureCounter(): Int {
    let f = (): Int => {
        static let n: Int = 100
        n = n + 1
        return n
    }
    let a = f()
    let b = f()
    assert(a == 101, "closure first call")
    return b
}

fn floatCounter(): Float {
    static let x: Float = 0.5
    x = x + 0.5
    return x
}

fn strStatic(): String {
    static let s: String = "a"
    s = s + "b"
    return s
}

fn Main(): Int {
    assert(counter() == 11, "static counter first")
    assert(counter() == 12, "static counter second")
    assert(counterPlain() == 11, "plain counter first")
    assert(counterPlain() == 11, "plain counter second")
    assert(boxStatic() == 1, "static box first")
    assert(boxStatic() == 2, "static box second")
    assert(shadowTest() == 2, "shadow first")
    assert(shadowTest() == 3, "shadow second")
    assert(closureCounter() == 102, "static in closure")
    assert(floatCounter() == 1.0, "static float first")
    assert(floatCounter() == 1.5, "static float second")
    assert(strStatic() == "ab", "static str first")
    assert(strStatic() == "abb", "static str second")
    println!("static-ok")
    return 0
}
"#;

fn fresh_src(tag: &str) -> (crate::scratch::Scratch, std::path::PathBuf) {
    let dir = crate::scratch::dir(&format!("staticlocal-{tag}"));
    let main = dir.join("main.rnx");
    std::fs::write(&main, REPRO).unwrap();
    (dir, main)
}

fn run_backend(main: &Path, backend: &str) -> std::process::Output {
    Command::new(rnx())
        .arg("run")
        .arg("--backend")
        .arg(backend)
        .arg(main)
        .output()
        .unwrap()
}

fn assert_ok(out: &std::process::Output) {
    assert!(
        out.status.success(),
        "stdout: {}\nstderr: {}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(
        String::from_utf8_lossy(&out.stdout).contains("static-ok"),
        "stdout: {}",
        String::from_utf8_lossy(&out.stdout)
    );
}

#[test]
fn static_local_interpreter() {
    let (_g, main) = fresh_src("interp");
    assert_ok(&run_backend(&main, "interpreter"));
}

#[test]
fn static_local_cranelift() {
    let (_g, main) = fresh_src("cl");
    assert_ok(&run_backend(&main, "cranelift"));
}

#[test]
fn static_local_llvm() {
    let (_g, main) = fresh_src("ll");
    assert_ok(&run_backend(&main, "llvm"));
}

#[test]
fn static_local_aot() {
    let (_g, main) = fresh_src("aot");
    let build = Command::new(rnx())
        .arg("build")
        .arg(&main)
        .output()
        .unwrap();
    assert!(
        build.status.success(),
        "{}",
        String::from_utf8_lossy(&build.stderr)
    );
    let bin = String::from_utf8_lossy(&build.stdout)
        .lines()
        .rev()
        .find_map(|l| l.strip_prefix("artifact: "))
        .map(|s| s.trim().trim_end_matches(" (fresh)").to_string())
        .expect("build prints artifact path");
    let run = Command::new(&bin).output().unwrap();
    assert_ok(&run);
}
