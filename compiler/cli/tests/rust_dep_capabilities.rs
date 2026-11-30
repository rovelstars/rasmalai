#![cfg(all(unix, target_os = "linux"))]

#[path = "../../testkit/scratch.rs"]
mod scratch;

use std::path::Path;
use std::process::Command;

fn run(command: &str, args: &[&str], dir: &Path) -> Option<String> {
    let output = Command::new(command).args(args).current_dir(dir).output().ok()?;
    if !output.status.success() {
        return None;
    }
    Some(String::from_utf8_lossy(&output.stdout).into_owned())
}

#[test]
fn rust_interop_capabilities_run_on_the_release_llvm_path() {
    let here = std::env::current_dir().unwrap();
    if run("git", &["--version"], &here).is_none() {
        return;
    }
    let base = scratch::dir("rust-dep-capabilities");
    let crate_dir = base.join("crate");
    std::fs::create_dir_all(crate_dir.join("src")).unwrap();
    std::fs::write(
        crate_dir.join("Cargo.toml"),
        "[package]\nname = \"capabilities_dep\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n[profile.release]\npanic = \"abort\"\n\n[workspace]\n",
    )
    .unwrap();
    std::fs::write(
        crate_dir.join("src/lib.rs"),
        "/// A counter that owns a heap value.\n\
         pub struct Counter {\n    value: i64,\n}\n\n\
         impl Counter {\n    /// Read the stored value.\n    pub fn value(&self) -> i64 { self.value }\n}\n\n\
         impl Drop for Counter {\n    fn drop(&mut self) { self.value = 0 }\n}\n\n\
         /// Build a counter.\n\
         pub fn create_counter(value: i64) -> Counter { Counter { value } }\n\n\
         /// Divide two integers.\n\
         pub fn divide(a: i64, b: i64) -> Result<i64, i64> {\n    if b == 0 { Err(-1) } else { Ok(a / b) }\n}\n\n\
         /// A shape with payloads.\n\
         pub enum Shape {\n    /// No data.\n    Empty,\n    /// One number.\n    Num(i64),\n    /// Two numbers.\n    Pair(i64, i64),\n}\n\n\
         /// Build a shape.\n\
         pub fn make_shape(kind: i64) -> Shape {\n    match kind {\n        0 => Shape::Empty,\n        1 => Shape::Num(7),\n        _ => Shape::Pair(3, 4),\n    }\n}\n\n\
         /// Total of a shape.\n\
         pub fn sum_shape(shape: Shape) -> i64 {\n    match shape {\n        Shape::Empty => 0,\n        Shape::Num(v) => v,\n        Shape::Pair(a, b) => a + b,\n    }\n}\n\n\
         /// Greet by name.\n\
         pub fn greet(name: &str) -> String { format!(\"hello {name}\") }\n\n\
",
    )
    .unwrap();
    assert!(run("git", &["init", "-q"], &crate_dir).is_some());
    assert!(run("git", &["add", "."], &crate_dir).is_some());
    let commit = [
        "-c",
        "user.email=test@example.invalid",
        "-c",
        "user.name=test",
        "commit",
        "-qm",
        "init",
    ];
    assert!(run("git", &commit, &crate_dir).is_some());
    let rev = run("git", &["rev-parse", "HEAD"], &crate_dir)
        .unwrap()
        .trim()
        .to_string();

    let app = base.join("app");
    std::fs::create_dir_all(app.join("src")).unwrap();
    std::fs::write(
        app.join("Project.config"),
        format!(
            "export default {{\n    project: {{ name: \"capabilities-app\", version: \"0.1.0\" }},\n    entries: {{ main: \"src/main.rnx\" }},\n    permissions: [\"term:write\", \"unsafe:ffi\", \"unsafe:raw_memory\"],\n    dependencies: {{ probe: {{ rust: {{ git: \"file://{}\", rev: \"{}\" }}, package: \"capabilities_dep\" }} }}\n}}\n",
            crate_dir.display(),
            rev
        ),
    )
    .unwrap();
    std::fs::write(
        app.join("src/main.rnx"),
        "import { createCounter, divide, makeShape, sumShape, greet, Counter, Shape } from \"probe\"\n\n\
         fn Main(): Int {\n\
             let c = createCounter(21)\n\
             assert(c.value() == 21, \"counter\")\n\
             let ok = divide(10, 2)\n\
             assert(ok.isOk(), \"ok\")\n\
             assert(ok.unwrap() == 5, \"divide\")\n\
             let err = divide(1, 0)\n\
             assert(err.isErr(), \"err\")\n\
             assert(sumShape(makeShape(0)) == 0, \"empty\")\n\
             assert(sumShape(makeShape(1)) == 7, \"num\")\n\
             assert(sumShape(makeShape(2)) == 7, \"pair\")\n\
             assert(sumShape(Shape.Pair(3, 4)) == 7, \"literal\")\n\
             assert(greet(\"world\") == \"hello world\", \"greet\")\n\
             return 42\n\
         }\n",
    )
    .unwrap();

    let rnx = env!("CARGO_BIN_EXE_rnx");
    let lock = Command::new(rnx).arg("lock").current_dir(&app).output().unwrap();
    assert!(lock.status.success(), "{}", String::from_utf8_lossy(&lock.stderr));
    let wrapper = std::fs::read_to_string(app.join(".rnx-cache/rust-bridge/wrappers/probe.rnx")).unwrap();
    assert!(wrapper.contains("export class Counter {"), "{}", wrapper);
    assert!(wrapper.contains("fn value(): Int {"), "{}", wrapper);
    assert!(wrapper.contains("fn divide(a: Int, b: Int): Result<Int, Int> {"), "{}", wrapper);
    assert!(wrapper.contains("fn greet(name: String): String {"), "{}", wrapper);

    let build = Command::new(rnx).arg("build").current_dir(&app).output().unwrap();
    assert!(
        build.status.success(),
        "build failed: {}",
        String::from_utf8_lossy(&build.stderr)
    );
    let exe = app.join(".rnx-cache/build/release/capabilities-app");
    let output = Command::new(&exe).output().unwrap();
    assert_eq!(
        output.status.code(),
        Some(42),
        "status: {:?}\nstdout: {}\nstderr: {}",
        output.status,
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}
