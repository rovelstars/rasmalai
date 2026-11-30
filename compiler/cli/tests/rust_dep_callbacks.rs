#![cfg(all(unix, target_os = "linux"))]

#[path = "../../testkit/scratch.rs"]
mod scratch;

use std::path::Path;
use std::process::Command;

fn write(path: &Path, text: &str) {
    std::fs::write(path, text).unwrap();
}

#[test]
fn callbacks_cross_the_boundary_and_release_their_context() {
    let base = scratch::dir("rust-dep-callbacks");
    let app = base.join("app");
    let crate_dir = app.join("crate");
    std::fs::create_dir_all(crate_dir.join("src")).unwrap();
    write(
        &crate_dir.join("Cargo.toml"),
        "[package]\nname = \"callback_dep\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n[workspace]\n",
    );
    write(
        &crate_dir.join("src/lib.rs"),
        "/// Applies a shared callback.\n\
         pub fn apply(value: i32, cb: impl Fn(i32) -> i32) -> i32 { cb(value) }\n\n\
         /// Visits every item with a mutable callback.\n\
         pub fn for_each(values: &[i32], mut cb: impl FnMut(i32)) { for value in values { cb(*value) } }\n\n\
         /// Runs a callback that transforms an owned string.\n\
         pub fn transform(value: String, cb: impl Fn(String) -> String) -> String { cb(value) }\n\n\
         /// Runs a generic callback bound.\n\
         pub fn generic<F: FnMut(i32) -> i32>(value: i32, mut cb: F) -> i32 { cb(value) }\n\n\
         /// Calls a C function pointer.\n\
         pub fn call_extern(cb: extern \"C\" fn(i32) -> i32) -> i32 { cb(7) }\n",
    );

    std::fs::create_dir_all(app.join("src")).unwrap();
    write(
        &app.join("Project.config"),
        "export default {\n    project: { name: \"callback-app\", version: \"0.1.0\" },\n    entries: { main: \"src/main.rnx\" },\n    permissions: [\"term:write\", \"unsafe:ffi\", \"unsafe:raw_memory\"],\n    dependencies: { probe: { rust: { path: \"crate\" }, package: \"callback_dep\" } }\n}\n",
    );
    write(
        &app.join("src/main.rnx"),
        "import { apply, forEach, transform, generic, callExtern } from \"probe\"\n\
         import { ByteBuffer, UInt32View } from \"@std/bytes\"\n\
         import { liveCount } from \"@std/testing\"\n\
         \n\
         class Acc {\n\
             let value: Int\n\
             init(v: Int) { this.value = v }\n\
         }\n\
         \n\
         fn Main(): Int {\n\
             let doubled = apply(21, (x: Int): Int => x * 2)\n\
             if doubled != 42 { return 1 }\n\
         \n\
             let acc = new Acc(0)\n\
             let add = (x: Int): Void => { acc.value = acc.value + x }\n\
             let bytes = ByteBuffer.allocate(12)\n\
             bytes.writeInt32LE(0, 1)\n\
             bytes.writeInt32LE(4, 2)\n\
             bytes.writeInt32LE(8, 3)\n\
             let values = UInt32View.wrap(bytes)\n\
             forEach(values, add)\n\
             if acc.value != 6 { return 2 }\n\
         \n\
             let shout = (s: String): String => s + \"!\"\n\
             if transform(\"hi\", shout) != \"hi!\" { return 3 }\n\
         \n\
             let triple = (x: Int): Int => x * 3\n\
             if generic(5, triple) != 15 { return 4 }\n\
             if callExtern((x: Int): Int => x + 1) != 8 { return 5 }\n\
         \n\
             let captured = \"capture\"\n\
             let cb = (x: Int): Int => x + captured.length()\n\
             let before = liveCount()\n\
             let round = 0\n\
             while round < 20 {\n\
                 if apply(round, cb) != round + captured.length() { return 6 }\n\
                 round = round + 1\n\
             }\n\
             let after = liveCount()\n\
             if after != before { return 7 }\n\
             return 0\n\
         }\n",
    );

    let rnx = env!("CARGO_BIN_EXE_rnx");
    let lock = Command::new(rnx).arg("lock").current_dir(&app).output().unwrap();
    assert!(lock.status.success(), "{}", String::from_utf8_lossy(&lock.stderr));

    let wrapper = std::fs::read_to_string(app.join(".rnx-cache/rust-bridge/wrappers/probe.rnx")).unwrap();
    assert!(wrapper.contains("fn apply(value: Int, cb: fn(Int): Int): Int"), "{wrapper}");
    assert!(wrapper.contains("fn transform(value: String, cb: fn(String): String): String"), "{wrapper}");
    assert!(wrapper.contains("fn generic(value: Int, cb: fn(Int): Int): Int"), "{wrapper}");
    assert!(wrapper.contains("cb_ctx: Any"), "{wrapper}");

    let build = Command::new(rnx).arg("build").current_dir(&app).output().unwrap();
    assert!(build.status.success(), "build failed: {}", String::from_utf8_lossy(&build.stderr));

    let root = app.join(".rnx-cache/rust-bridge");
    let candidates: Vec<_> = std::fs::read_dir(&root)
        .unwrap()
        .filter_map(|entry| entry.ok())
        .map(|entry| entry.path().join("src/lib.rs"))
        .filter(|path| path.is_file())
        .collect();
    let bridge = candidates
        .into_iter()
        .filter_map(|path| std::fs::read_to_string(path).ok())
        .find(|text| text.contains("_cb0"))
        .expect("generated bridge source with callback trampoline");
    assert!(bridge.contains("struct RnxCallbackGuard"), "{}", bridge.len());
    assert!(bridge.contains("rnx_closure_invoke_many"), "{}", bridge.len());
    assert!(bridge.contains("_cb0"), "{}", bridge.len());

    let exe = app.join(".rnx-cache/build/release/callback-app");
    let output = Command::new(&exe).output().unwrap();
    assert_eq!(output.status.code(), Some(0), "{}", String::from_utf8_lossy(&output.stderr));
}

#[test]
fn fn_once_callbacks_are_generated() {
    let base = scratch::dir("rust-dep-callbacks-fnonce");
    let app = base.join("app");
    let crate_dir = app.join("crate");
    std::fs::create_dir_all(crate_dir.join("src")).unwrap();
    write(
        &crate_dir.join("Cargo.toml"),
        "[package]\nname = \"fn_once_dep\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n[workspace]\n",
    );
    write(
        &crate_dir.join("src/lib.rs"),
        "/// Consumes the callback.\npub fn consume(cb: impl FnOnce(i32) -> i32) -> i32 { cb(1) }\n",
    );
    std::fs::create_dir_all(app.join("src")).unwrap();
    write(
        &app.join("Project.config"),
        "export default {\n    project: { name: \"fn-once-app\", version: \"0.1.0\" },\n    entries: { main: \"src/main.rnx\" },\n    dependencies: { probe: { rust: { path: \"crate\" }, package: \"fn_once_dep\" } }\n}\n",
    );
    write(&app.join("src/main.rnx"), "fn Main(): Int { return 0 }\n");

    let rnx = env!("CARGO_BIN_EXE_rnx");
    let lock = Command::new(rnx).arg("lock").current_dir(&app).output().unwrap();
    assert!(lock.status.success(), "{}", String::from_utf8_lossy(&lock.stderr));
    let wrapper = std::fs::read_to_string(app.join(".rnx-cache/rust-bridge/wrappers/probe.rnx")).unwrap();
    assert!(wrapper.contains("fn consume(cb: fn(Int): Int): Int"), "{wrapper}");
    let unsupported = app.join(".rnx-cache/rust-bridge/wrappers/probe.unsupported.md");
    if unsupported.is_file() {
        let text = std::fs::read_to_string(&unsupported).unwrap();
        assert!(!text.contains("FnOnce"), "{text}");
    }
}

#[test]
fn callback_result_shapes_that_do_not_lower_are_reported() {
    let base = scratch::dir("rust-dep-callbacks-result");
    let app = base.join("app");
    let crate_dir = app.join("crate");
    std::fs::create_dir_all(crate_dir.join("src")).unwrap();
    write(
        &crate_dir.join("Cargo.toml"),
        "[package]\nname = \"callback_result_dep\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n[workspace]\n",
    );
    write(
        &crate_dir.join("src/lib.rs"),
        "/// Runs a callback that returns a tuple.\npub fn try_it(cb: impl Fn(i32) -> (i32, i32)) -> i32 { cb(1).0 }\n",
    );
    std::fs::create_dir_all(app.join("src")).unwrap();
    write(
        &app.join("Project.config"),
        "export default {\n    project: { name: \"callback-result-app\", version: \"0.1.0\" },\n    entries: { main: \"src/main.rnx\" },\n    dependencies: { probe: { rust: { path: \"crate\" }, package: \"callback_result_dep\" } }\n}\n",
    );
    write(&app.join("src/main.rnx"), "fn Main(): Int { return 0 }\n");

    let rnx = env!("CARGO_BIN_EXE_rnx");
    let lock = Command::new(rnx).arg("lock").current_dir(&app).output().unwrap();
    assert!(lock.status.success(), "{}", String::from_utf8_lossy(&lock.stderr));
    let wrapper = std::fs::read_to_string(app.join(".rnx-cache/rust-bridge/wrappers/probe.rnx")).unwrap();
    assert!(wrapper.contains("fn tryIt(cb: fn(Int, Int): Void): Int"), "{wrapper}");
    let unsupported = app.join(".rnx-cache/rust-bridge/wrappers/probe.unsupported.md");
    if unsupported.is_file() {
        let text = std::fs::read_to_string(&unsupported).unwrap();
        assert!(!text.contains("callback payload in `cb` does not lower"), "{text}");
    }
}
