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

fn bridge_source(dir: &Path) -> String {
    let root = dir.join(".rnx-cache/rust-bridge");
    let mut paths: Vec<PathBuf> = std::fs::read_dir(root)
        .unwrap()
        .filter_map(|entry| entry.ok().map(|entry| entry.path().join("src/lib.rs")))
        .filter(|path| path.is_file())
        .collect();
    paths.sort();
    assert!(!paths.is_empty(), "no generated bridge source");
    let mut out = String::new();
    for path in paths {
        out.push_str(&std::fs::read_to_string(path).unwrap());
    }
    out
}

#[test]
fn generic_impl_with_lifetime_and_type_parameter_runs_on_llvm() {
    let here = std::env::current_dir().unwrap();
    if run("git", &["--version"], &here).is_none() {
        return;
    }
    let base = scratch::dir("rust-dep-generic-impl");
    let crate_dir = base.join("crate");
    std::fs::create_dir_all(crate_dir.join("src")).unwrap();
    std::fs::write(
        crate_dir.join("Cargo.toml"),
        "[package]\nname = \"probe_dep\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
    )
    .unwrap();
    std::fs::write(
        crate_dir.join("src/lib.rs"),
        "use std::marker::PhantomData;\nuse std::ops::Add;\n\n\
         pub struct Counting<'a, T: Copy + Add<Output = T>> { value: T, marker: PhantomData<&'a ()> }\n\n\
         impl<'a, T: Copy + Add<Output = T>> Counting<'a, T> {\n\
             pub fn new(value: T) -> Self { Counting { value, marker: PhantomData } }\n\
             pub fn value(&self) -> T { self.value }\n\
             pub fn add(&self, other: T) -> T { self.value + other }\n\
         }\n",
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
    // Counting has no default type parameter; this test checks i32 and f64 specialization names.
    std::fs::write(
        app.join("Project.config"),
        format!(
            "export default {{\n    project: {{ name: \"probe-app\", version: \"0.1.0\" }},\n    entries: {{ main: \"src/main.rnx\" }},\n    permissions: [\"term:write\", \"unsafe:ffi\", \"unsafe:raw_memory\"],\n    dependencies: {{ probe: {{ rust: {{ git: \"file://{}\", rev: \"{}\" }}, package: \"probe_dep\" }} }}\n}}\n",
            crate_dir.display(),
            rev
        ),
    )
    .unwrap();
    std::fs::write(
        app.join("src/main.rnx"),
        "import { Counting } from \"probe/Counting\"\n\n\
         fn Main(): Int {\n\
             let c = new Counting(5)\n\
             if c.value() != 5 { return 1 }\n\
             if c.add(3) != 8 { return 2 }\n\
             let d = new Counting<Int>(7)\n\
             if d.value() != 7 { return 3 }\n\
             let f = new Counting(1.5)\n\
             if f.value() != 1.5 { return 4 }\n\
             if f.add(0.5) != 2.0 { return 5 }\n\
             println!(\"generic impl ok\")\n\
             return 0\n\
         }\n",
    )
    .unwrap();

    let lock = rnx(&app, &["lock"]);
    assert!(lock.status.success(), "{}", String::from_utf8_lossy(&lock.stderr));
    let wrapper = std::fs::read_to_string(app.join(".rnx-cache/rust-bridge/wrappers/Counting.rnx")).unwrap();
    assert!(wrapper.contains("export class Counting<T> {"), "{wrapper}");
    assert!(!wrapper.contains("export class CountingI32"), "{wrapper}");
    assert!(!wrapper.contains("export class CountingF64"), "{wrapper}");
    assert!(wrapper.contains("init(value: T) {"), "{wrapper}");
    assert!(wrapper.contains("fn value(): T {"), "{wrapper}");
    assert!(wrapper.contains("fn add(other: T): T {"), "{wrapper}");
    assert!(wrapper.contains("export class CountingInt32 {"), "{wrapper}");
    assert!(wrapper.contains("export class CountingFloat {"), "{wrapper}");
    assert!(wrapper.contains("#[RustSpecialization(Counting, Int32)]"), "{wrapper}");
    assert!(wrapper.contains("#[RustSpecialization(Counting, Float)]"), "{wrapper}");
    assert!(wrapper.contains("init(value: Int) {"), "{wrapper}");
    assert!(wrapper.contains("init(value: Float) {"), "{wrapper}");
    assert!(wrapper.contains("fn value(): Int {"), "{wrapper}");
    assert!(wrapper.contains("fn value(): Float {"), "{wrapper}");
    assert!(wrapper.contains("fn add(other: Float): Float {"), "{wrapper}");
    let specialized = wrapper
        .split("export class CountingInt32 {")
        .nth(1)
        .unwrap_or("")
        .split("\n\n")
        .next()
        .unwrap_or("");
    assert!(!specialized.contains("let tag"), "{specialized}");
    assert!(!specialized.contains(" is Int"), "{specialized}");

    let build = rnx(&app, &["build"]);
    assert!(build.status.success(), "{}", String::from_utf8_lossy(&build.stderr));
    let bridge = bridge_source(&app);
    for call in [
        "crate::probe::Counting::<'static, i32>::new",
        "crate::probe::Counting::<'static, i32>::value",
        "crate::probe::Counting::<'static, i32>::add",
        "crate::probe::Counting::<'static, f64>::new",
        "crate::probe::Counting<'static, i32>",
    ] {
        assert!(bridge.contains(call), "bridge does not call `{call}`");
    }

    let exe = app.join(".rnx-cache/build/release/probe-app");
    assert!(exe.is_file(), "missing release executable at {}", exe.display());
    let output = Command::new(&exe).output().unwrap();
    assert_eq!(output.status.code(), Some(0), "{}", String::from_utf8_lossy(&output.stderr));
    assert_eq!(String::from_utf8_lossy(&output.stdout).trim(), "generic impl ok");
}

#[test]
fn integer_monomorphs_resolve_by_explicit_type_name() {
    let here = std::env::current_dir().unwrap();
    if run("git", &["--version"], &here).is_none() {
        return;
    }
    let base = scratch::dir("rust-dep-generic-int-monomorphs");
    let crate_dir = base.join("crate");
    std::fs::create_dir_all(crate_dir.join("src")).unwrap();
    std::fs::write(
        crate_dir.join("Cargo.toml"),
        "[package]\nname = \"probe_dep\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
    )
    .unwrap();
    std::fs::write(
        crate_dir.join("src/lib.rs"),
        "use std::ops::Add;\n\n\
         pub struct Counting<T: Copy + Add<Output = T>> { value: T }\n\n\
         impl<T: Copy + Add<Output = T>> Counting<T> {\n\
             pub fn new(value: T) -> Self { Counting { value } }\n\
             pub fn value(&self) -> T { self.value }\n\
             pub fn add(&self, other: T) -> T { self.value + other }\n\
         }\n\n\
         pub fn make_counting<T: Copy + Add<Output = T>>(value: T) -> Counting<T> { Counting::new(value) }\n",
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
    // No Rust defaults here; the test checks explicit i32 and i64 type arguments and specialization names.
    std::fs::write(
        app.join("Project.config"),
        format!(
            "export default {{\n    project: {{ name: \"probe-app\", version: \"0.1.0\" }},\n    entries: {{ main: \"src/main.rnx\" }},\n    permissions: [\"term:write\", \"unsafe:ffi\", \"unsafe:raw_memory\"],\n    dependencies: {{ probe: {{ rust: {{ git: \"file://{}\", rev: \"{}\" }}, package: \"probe_dep\" }} }}\n}}\n",
            crate_dir.display(),
            rev
        ),
    )
    .unwrap();
    std::fs::write(
        app.join("src/main.rnx"),
        "import { Counting, makeCountingI32, makeCountingI64 } from \"probe\"\n\n\
         fn Main(): Int {\n\
             let small = new Counting<Int32>(5)\n\
             if small.value() != 5 { return 1 }\n\
             let wide = new Counting(7)\n\
             if wide.value() != 7 { return 2 }\n\
             let annotated: Counting<Int32> = new Counting(9)\n\
             if annotated.value() != 9 { return 3 }\n\
             let from_bridge = makeCountingI32(11)\n\
             if from_bridge.value() != 11 { return 4 }\n\
             let from_bridge_wide = makeCountingI64(13)\n\
             if from_bridge_wide.value() != 13 { return 5 }\n\
             println!(\"integer monomorphs ok\")\n\
             return 0\n\
         }\n",
    )
    .unwrap();

    let lock = rnx(&app, &["lock"]);
    assert!(lock.status.success(), "{}", String::from_utf8_lossy(&lock.stderr));
    let wrapper = std::fs::read_to_string(app.join(".rnx-cache/rust-bridge/wrappers/Counting.rnx")).unwrap();
    assert!(wrapper.contains("export class Counting<T> {"), "{wrapper}");
    assert!(wrapper.contains("export class CountingInt32 {"), "{wrapper}");
    assert!(wrapper.contains("export class CountingInt64 {"), "{wrapper}");
    assert!(!wrapper.contains("export class CountingInt {"), "{wrapper}");
    assert!(wrapper.contains("#[RustSpecialization(Counting, Int32)]"), "{wrapper}");
    assert!(wrapper.contains("#[RustSpecialization(Counting, Int64)]"), "{wrapper}");
    let unsupported = unsupported_text(&app);
    assert!(!unsupported.contains("map to rnx type"), "{unsupported}");
    let module = std::fs::read_to_string(app.join(".rnx-cache/rust-bridge/wrappers/probe.rnx")).unwrap();
    assert!(module.contains("CountingInt32.wrap(result)"), "{module}");
    assert!(module.contains("CountingInt64.wrap(result)"), "{module}");

    let build = rnx(&app, &["build"]);
    assert!(build.status.success(), "{}", String::from_utf8_lossy(&build.stderr));
    let bridge = bridge_source(&app);
    for call in [
        "crate::probe::Counting::<i32>::new",
        "crate::probe::Counting::<i64>::new",
        "crate::probe::make_counting::<i32>",
        "crate::probe::make_counting::<i64>",
    ] {
        assert!(bridge.contains(call), "bridge does not call `{call}`");
    }
    let exe = app.join(".rnx-cache/build/release/probe-app");
    assert!(exe.is_file(), "missing release executable at {}", exe.display());
    let output = Command::new(&exe).output().unwrap();
    assert_eq!(output.status.code(), Some(0), "{}", String::from_utf8_lossy(&output.stderr));
    assert_eq!(String::from_utf8_lossy(&output.stdout).trim(), "integer monomorphs ok");
}

fn unsupported_text(dir: &Path) -> String {
    let root = dir.join(".rnx-cache/rust-bridge");
    let mut paths: Vec<PathBuf> = std::fs::read_dir(root)
        .unwrap()
        .filter_map(|entry| entry.ok().map(|entry| entry.path()))
        .flat_map(|path| collect_unsupported(&path))
        .collect();
    paths.sort();
    let mut out = String::new();
    for path in paths {
        out.push_str(&std::fs::read_to_string(path).unwrap());
    }
    out
}

fn collect_unsupported(dir: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let Ok(entries) = std::fs::read_dir(dir) else {
        return out;
    };
    for entry in entries.filter_map(|entry| entry.ok()) {
        let path = entry.path();
        if path.is_dir() {
            out.extend(collect_unsupported(&path));
        } else if path.file_name().is_some_and(|name| name.to_string_lossy().ends_with(".unsupported.md")) {
            out.push(path);
        }
    }
    out
}
