#![cfg(all(unix, target_os = "linux"))]

#[path = "../../testkit/scratch.rs"]
mod scratch;

use std::path::{Path, PathBuf};
use std::process::Command;

fn vendor() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(|path| path.parent())
        .map(|path| path.join("compiler/stdlib/src"))
        .expect("repo stdlib")
}

fn run(command: &str, args: &[&str], dir: &Path) -> Option<String> {
    let output = Command::new(command).args(args).current_dir(dir).output().ok()?;
    if !output.status.success() {
        return None;
    }
    Some(String::from_utf8_lossy(&output.stdout).into_owned())
}

fn rnx(dir: &Path, args: &[&str]) -> std::process::Output {
    let mut command = Command::new(env!("CARGO_BIN_EXE_rnx"));
    command.args(args).current_dir(dir).env("NO_COLOR", "1").env("RNX_VENDOR_DIR", vendor());
    command.output().unwrap()
}

fn setup(base: &Path, lib: &str, monomorphs: &str) -> (PathBuf, String) {
    let crate_dir = base.join("crate");
    std::fs::create_dir_all(crate_dir.join("src")).unwrap();
    std::fs::write(
        crate_dir.join("Cargo.toml"),
        "[package]\nname = \"result_shapes_dep\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n[profile.release]\npanic = \"abort\"\n\n[workspace]\n",
    )
    .unwrap();
    std::fs::write(crate_dir.join("src/lib.rs"), lib).unwrap();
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
            "export default {{\n    project: {{ name: \"result-shapes-app\", version: \"0.1.0\" }},\n    entries: {{ main: \"src/main.rnx\" }},\n    permissions: [\"term:write\", \"unsafe:ffi\", \"unsafe:raw_memory\"],\n    dependencies: {{ probe: {{ rust: {{ git: \"file://{}\", rev: \"{}\" }}, package: \"result_shapes_dep\"{monomorphs} }} }}\n}}\n",
            crate_dir.display(),
            rev
        ),
    )
    .unwrap();
    (app, rev)
}

fn build_and_run(app: &Path, source: &str) -> std::process::Output {
    std::fs::write(app.join("src/main.rnx"), source).unwrap();
    let lock = rnx(app, &["lock"]);
    assert!(lock.status.success(), "{}", String::from_utf8_lossy(&lock.stderr));
    let build = rnx(app, &["build"]);
    assert!(build.status.success(), "{}", String::from_utf8_lossy(&build.stderr));
    let exe = app.join(".rnx-cache/build/release/result-shapes-app");
    Command::new(exe).output().unwrap()
}

#[test]
fn option_result_with_payload_enum_runs_on_llvm() {
    let here = std::env::current_dir().unwrap();
    if run("git", &["--version"], &here).is_none() {
        return;
    }
    let base = scratch::dir("rust-dep-option-result");
    let (app, _) = setup(
        &base,
        "/// A break record.\npub struct BreakData {\n    pub advance: f64,\n    pub lines: i32,\n}\n\n/// Why a break happened.\npub enum Yield {\n    Line(BreakData),\n    Empty,\n}\n\n/// Yields a break when present.\npub fn next(present: bool) -> Option<Yield> {\n    if present { Some(Yield::Line(BreakData { advance: 12.5, lines: 3 })) } else { None }\n}\n",
        "",
    );
    let output = build_and_run(
        &app,
        "import { next } from \"probe\"\n\n\
         fn Main(): Int {\n\
             if next(false) != null { return 1 }\n\
             let present = next(true)\n\
             if present == null { return 2 }\n\
             return 0\n\
         }\n",
    );
    assert_eq!(output.status.code(), Some(0), "{}", String::from_utf8_lossy(&output.stderr));
    let wrapper = std::fs::read_to_string(app.join(".rnx-cache/rust-bridge/wrappers/probe.rnx")).unwrap();
    assert!(wrapper.contains("fn next(present: Bool): Yield?"), "{}", &wrapper[..wrapper.len().min(2000)]);
}

#[test]
fn tuple_result_with_opaque_and_string_runs_on_llvm() {
    let here = std::env::current_dir().unwrap();
    if run("git", &["--version"], &here).is_none() {
        return;
    }
    let base = scratch::dir("rust-dep-tuple-result");
    let (app, _) = setup(
        &base,
        "/// A token.\npub struct Token { secret: i32 }\n\nimpl Token {\n    /// Reads the secret.\n    pub fn secret(&self) -> i32 { self.secret }\n}\n\n/// Builds a token and a label.\npub fn pair(secret: i32) -> (Token, String) {\n    (Token { secret }, format!(\"token-{secret}\"))\n}\n",
        "",
    );
    let output = build_and_run(
        &app,
        "import { pair } from \"probe\"\n\n\
         fn Main(): Int {\n\
             let (token, label) = pair(21)\n\
             if token.secret() != 21 { return 1 }\n\
             if label != \"token-21\" { return 2 }\n\
             return 0\n\
         }\n",
    );
    assert_eq!(output.status.code(), Some(0), "{}", String::from_utf8_lossy(&output.stderr));
    let wrapper = std::fs::read_to_string(app.join(".rnx-cache/rust-bridge/wrappers/probe.rnx")).unwrap();
    assert!(wrapper.contains("fn pair(secret: Int): (Token, String)"), "{}", &wrapper[..wrapper.len().min(2000)]);
}

#[test]
fn method_level_monomorph_runs_on_llvm() {
    let here = std::env::current_dir().unwrap();
    if run("git", &["--version"], &here).is_none() {
        return;
    }
    let base = scratch::dir("rust-dep-method-monomorph");
    // The probe method has no Rust default; inference supplies i32 from its bound.
    let (app, _) = setup(
        &base,
        "/// A converter.\npub struct Converter { hidden: i32 }\n\nimpl Converter {\n    /// Creates a converter.\n    pub fn new() -> Self { Converter { hidden: 0 } }\n\n    /// Returns the value unchanged.\n    pub fn convert<U: Copy>(&self, value: U) -> U { value }\n}\n",
        "",
    );
    let output = build_and_run(
        &app,
        "import { Converter } from \"probe/Converter\"\n\n\
         fn Main(): Int {\n\
             let c = new Converter()\n\
             if c.convert(37) != 37 { return 1 }\n\
             return 0\n\
         }\n",
    );
    assert_eq!(output.status.code(), Some(0), "{}", String::from_utf8_lossy(&output.stderr));
    let wrapper = std::fs::read_to_string(app.join(".rnx-cache/rust-bridge/wrappers/probe.rnx")).unwrap();
    assert!(wrapper.contains("fn convert(value: Int): Int"), "{}", &wrapper[..wrapper.len().min(2000)]);
}

#[test]
fn tuple_method_result_runs_on_llvm() {
    let here = std::env::current_dir().unwrap();
    if run("git", &["--version"], &here).is_none() {
        return;
    }
    let base = scratch::dir("rust-dep-tuple-method");
    let (app, _) = setup(
        &base,
        "/// A token.\npub struct Token { secret: i32 }\n\nimpl Token {\n    /// Reads the secret.\n    pub fn secret(&self) -> i32 { self.secret }\n}\n\n/// A token builder.\npub struct Builder { seed: i32 }\n\nimpl Builder {\n    /// Creates a builder.\n    pub fn new(seed: i32) -> Self { Builder { seed } }\n\n    /// Builds a token and its label.\n    pub fn build(&self) -> (Token, String) {\n        (Token { secret: self.seed }, format!(\"token-{}\", self.seed))\n    }\n}\n",
        "",
    );
    let output = build_and_run(
        &app,
        "import { Builder, BuildResult } from \"probe\"\n\n\
         fn Main(): Int {\n\
             let builder = new Builder(21)\n\
             let built = builder.build()\n\
             if built.field0.secret() != 21 { return 1 }\n\
             if built.field1 != \"token-21\" { return 2 }\n\
             return 0\n\
         }\n",
    );
    assert_eq!(output.status.code(), Some(0), "{}", String::from_utf8_lossy(&output.stderr));
    let wrapper = std::fs::read_to_string(app.join(".rnx-cache/rust-bridge/wrappers/probe.rnx")).unwrap();
    assert!(wrapper.contains("fn build(): BuildResult"), "{}", &wrapper[..wrapper.len().min(2000)]);
    assert!(wrapper.contains("pub struct BuildResult {"), "{}", &wrapper[..wrapper.len().min(2000)]);
}

#[test]
fn tagged_parameters_with_complex_payloads_run_on_llvm() {
    let here = std::env::current_dir().unwrap();
    if run("git", &["--version"], &here).is_none() {
        return;
    }
    let base = scratch::dir("rust-dep-tagged-params");
    let (app, _) = setup(
        &base,
        "/// A line.\npub struct LineData { pub advance: f64, pub lines: i32 }\n\n/// Describes a string result.\npub fn describe(value: Result<String, i32>) -> i32 {\n    match value { Ok(text) => text.len() as i32, Err(code) => -code }\n}\n\n/// Reads a line result.\npub fn read_line(value: Result<LineData, i32>) -> i32 {\n    match value { Ok(line) => (line.advance as i32) + line.lines, Err(code) => -code }\n}\n\n/// Reads a nested result.\npub fn read_nested(value: Result<Result<String, i32>, i32>) -> i32 {\n    match value {\n        Ok(inner) => match inner { Ok(text) => text.len() as i32, Err(code) => -code },\n        Err(code) => -code * 2,\n    }\n}\n",
        "",
    );
    let output = build_and_run(
        &app,
        "import { describe, readLine, readNested, LineData } from \"probe\"\n\n\
         fn Main(): Int {\n\
             if describe(Result.Ok<String, Int>(\"hello\")) != 5 { return 1 }\n\
             if describe(Result.Err<String, Int>(7)) != -7 { return 2 }\n\
             if readLine(Result.Ok<LineData, Int>(LineData(12.0, 3))) != 15 { return 3 }\n\
             if readLine(Result.Err<LineData, Int>(4)) != -4 { return 4 }\n\
             let nested = Result.Ok<Result<String, Int>, Int>(Result.Ok<String, Int>(\"hi\"))\n\
             if readNested(nested) != 2 { return 5 }\n\
             return 0\n\
         }\n",
    );
    assert_eq!(output.status.code(), Some(0), "{}", String::from_utf8_lossy(&output.stderr));
    let wrapper = std::fs::read_to_string(app.join(".rnx-cache/rust-bridge/wrappers/probe.rnx")).unwrap();
    assert!(wrapper.contains("fn describe(value: Result<String, Int>): Int"), "{}", &wrapper[..wrapper.len().min(2000)]);
    assert!(wrapper.contains("fn readLine(value: Result<LineData, Int>): Int"), "{}", &wrapper[..wrapper.len().min(2000)]);
    assert!(wrapper.contains("fn readNested(value: Result<Result<String, Int>, Int>): Int"), "{}", &wrapper[..wrapper.len().min(2000)]);
}
