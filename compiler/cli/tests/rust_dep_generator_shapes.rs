#![cfg(all(unix, target_os = "linux"))]

#[path = "../../testkit/scratch.rs"]
mod scratch;

use std::path::Path;
use std::process::Command;

fn write(path: &Path, text: &str) {
    std::fs::write(path, text).unwrap();
}

fn setup(base: &Path, package: &str, lib: &str, monomorphs: &str) -> std::path::PathBuf {
    let app = base.join("app");
    let crate_dir = app.join("crate");
    std::fs::create_dir_all(crate_dir.join("src")).unwrap();
    write(
        &crate_dir.join("Cargo.toml"),
        &format!("[package]\nname = \"{package}\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n[profile.release]\npanic = \"abort\"\n\n[workspace]\n"),
    );
    write(&crate_dir.join("src/lib.rs"), lib);
    std::fs::create_dir_all(app.join("src")).unwrap();
    write(
        &app.join("Project.config"),
        &format!(
            "export default {{\n    project: {{ name: \"{package}-app\", version: \"0.1.0\" }},\n    entries: {{ main: \"src/main.rnx\" }},\n    permissions: [\"term:write\", \"unsafe:ffi\", \"unsafe:raw_memory\"],\n    dependencies: {{ probe: {{ rust: {{ path: \"crate\" }}, package: \"{package}\"{monomorphs} }} }}\n}}\n"
        ),
    );
    app
}

fn build(app: &Path, package: &str) -> String {
    let rnx = env!("CARGO_BIN_EXE_rnx");
    let lock = Command::new(rnx).arg("lock").current_dir(app).output().unwrap();
    assert!(lock.status.success(), "{}", String::from_utf8_lossy(&lock.stderr));
    let wrapper = std::fs::read_to_string(app.join(".rnx-cache/rust-bridge/wrappers/probe.rnx")).unwrap();
    let build = Command::new(rnx).arg("build").current_dir(app).output().unwrap();
    assert!(build.status.success(), "build failed: {}", String::from_utf8_lossy(&build.stderr));
    let exe = app.join(".rnx-cache/build/release").join(format!("{package}-app"));
    let output = Command::new(&exe).output().unwrap();
    assert_eq!(output.status.code(), Some(0), "{}", String::from_utf8_lossy(&output.stderr));
    wrapper
}

#[test]
fn std_scalar_and_handle_shapes_lower() {
    let base = scratch::dir("rust-dep-std-shapes");
    let app = setup(
        &base,
        "std_shapes_dep",
        "/// Return the current instant.\npub fn now() -> std::time::Instant { std::time::Instant::now() }\n\n\
         /// Check two instants.\npub fn ordered(a: std::time::Instant, b: std::time::Instant) -> bool { a <= b }\n\n\
         /// Return a dangling pointer handle.\npub fn dangling() -> std::ptr::NonNull<std::ffi::c_void> { std::ptr::NonNull::dangling() }\n\n\
         /// Check a pointer handle.\npub fn valid(value: std::ptr::NonNull<std::ffi::c_void>) -> bool { !value.as_ptr().is_null() }\n",
        "",
    );
    write(
        &app.join("src/main.rnx"),
        "import { now, ordered, dangling, valid } from \"probe\"\n\n\
         fn Main(): Int {\n\
             let a = now()\n\
             let b = now()\n\
             if a.handle == 0 { return 2 }\n\
             if !ordered(a, b) { return 3 }\n\
             let p = dangling()\n\
             if !valid(p) { return 4 }\n\
             return 0\n\
         }\n",
    );
    let wrapper = build(&app, "std_shapes_dep");
    assert!(wrapper.contains("Instant"), "{wrapper}");
    assert!(!wrapper.contains("NonZero"), "{wrapper}");
}

#[test]
fn nonzero_zero_argument_fails_at_runtime() {
    let base = scratch::dir("rust-dep-nonzero-zero");
    let app = setup(
        &base,
        "nonzero_dep",
        "/// Bump a non-zero integer.\npub fn bump(value: std::num::NonZeroU32) -> u32 { value.get() }\n",
        "",
    );
    write(
        &app.join("src/main.rnx"),
        "import { bump } from \"probe\"\n\n\
         fn Main(): Int {\n\
             if bump(0) != 0 { return 1 }\n\
             return 0\n\
         }\n",
    );
    let rnx = env!("CARGO_BIN_EXE_rnx");
    let lock = Command::new(rnx).arg("lock").current_dir(&app).output().unwrap();
    assert!(lock.status.success(), "{}", String::from_utf8_lossy(&lock.stderr));
    let build = Command::new(rnx).arg("build").current_dir(&app).output().unwrap();
    assert!(build.status.success(), "{}", String::from_utf8_lossy(&build.stderr));
    let exe = app.join(".rnx-cache/build/release/nonzero_dep-app");
    let output = Command::new(exe).output().unwrap();
    assert!(!output.status.success(), "zero was accepted silently");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("rnx panic:"), "{stderr}");
    assert!(stderr.contains("parameter `value`"), "{stderr}");
    assert!(stderr.contains("NonZeroU32"), "{stderr}");
    assert!(stderr.contains("must be non-zero"), "{stderr}");
}

#[test]
fn nonzero_valid_argument_passes_through() {
    let base = scratch::dir("rust-dep-nonzero-valid");
    let app = setup(
        &base,
        "nonzero_valid_dep",
        "/// Bump a non-zero integer.\npub fn bump(value: std::num::NonZeroU32) -> u32 { value.get() + 1 }\n",
        "",
    );
    write(
        &app.join("src/main.rnx"),
        "import { bump } from \"probe\"\n\n\
         fn Main(): Int {\n\
             if bump(7) != 8 { return 1 }\n\
             return 0\n\
         }\n",
    );
    let wrapper = build(&app, "nonzero_valid_dep");
    assert!(wrapper.contains("fn bump(value: Int): Int"), "{wrapper}");
    assert!(!wrapper.contains("NonZero"), "{wrapper}");
}

#[test]
fn async_rust_function_becomes_a_promise_by_default() {
    let base = scratch::dir("rust-dep-async-promise-default");
    let app = setup(
        &base,
        "async_default_dep",
        "/// Returns a value asynchronously.\npub async fn answer() -> i32 { 42 }\n",
        "",
    );
    write(
        &app.join("src/main.rnx"),
        "import { answer } from \"probe\"\n\nfn Main(): Int {\n    let p = answer()\n    return p.wait().unwrapOr(0)\n}\n",
    );
    let rnx = env!("CARGO_BIN_EXE_rnx");
    let lock = Command::new(rnx).arg("lock").current_dir(&app).output().unwrap();
    assert!(lock.status.success(), "{}", String::from_utf8_lossy(&lock.stderr));
    let build = Command::new(rnx).arg("build").current_dir(&app).output().unwrap();
    assert!(build.status.success(), "{}", String::from_utf8_lossy(&build.stderr));
    let root = app.join(".rnx-cache/rust-bridge");
    let wrapper = std::fs::read_dir(&root)
        .unwrap()
        .filter_map(|entry| entry.ok())
        .map(|entry| entry.path().join("wrappers/probe.rnx"))
        .find(|path| path.is_file())
        .and_then(|path| std::fs::read_to_string(path).ok())
        .unwrap_or_default();
    assert!(wrapper.contains("fn answer(): Promise<Int>"), "{wrapper}");
    assert!(wrapper.contains("Promise.withResolvers<Int>()"), "{wrapper}");
    assert!(!wrapper.contains("block_on"), "{wrapper}");
}
