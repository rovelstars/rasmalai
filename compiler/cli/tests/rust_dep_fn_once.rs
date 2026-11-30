#![cfg(all(unix, target_os = "linux"))]

#[path = "../../testkit/scratch.rs"]
mod scratch;

use std::path::Path;
use std::process::Command;

fn write(path: &Path, text: &str) {
    std::fs::write(path, text).unwrap();
}

fn project(app: &Path, package: &str) {
    std::fs::create_dir_all(app.join("src")).unwrap();
    write(
        &app.join("Project.config"),
        &format!(
            "export default {{\n    project: {{ name: \"{package}-app\", version: \"0.1.0\" }},\n    entries: {{ main: \"src/main.rnx\" }},\n    permissions: [\"term:write\", \"unsafe:ffi\", \"unsafe:raw_memory\"],\n    dependencies: {{ probe: {{ rust: {{ path: \"crate\" }}, package: \"{package}\" }} }}\n}}\n"
        ),
    );
}

fn crate_dir(app: &Path, package: &str, source: &str) {
    let dir = app.join("crate");
    std::fs::create_dir_all(dir.join("src")).unwrap();
    write(
        &dir.join("Cargo.toml"),
        &format!("[package]\nname = \"{package}\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n[workspace]\n"),
    );
    write(&dir.join("src/lib.rs"), source);
}

fn build(app: &Path, package: &str) {
    let rnx = env!("CARGO_BIN_EXE_rnx");
    let lock = Command::new(rnx).arg("lock").current_dir(app).output().unwrap();
    assert!(lock.status.success(), "{}", String::from_utf8_lossy(&lock.stderr));
    let build = Command::new(rnx).arg("build").current_dir(app).output().unwrap();
    assert!(build.status.success(), "build failed: {}", String::from_utf8_lossy(&build.stderr));
    let exe = app.join(".rnx-cache/build/release").join(format!("{package}-app"));
    let output = Command::new(&exe).output().unwrap();
    assert_eq!(output.status.code(), Some(0), "{}", String::from_utf8_lossy(&output.stderr));
}

#[test]
fn fn_once_callback_is_consumed_exactly_once() {
    let base = scratch::dir("rust-dep-fn-once");
    let app = base.join("app");
    crate_dir(
        &app,
        "once_dep",
        "/// Runs a one-shot callback with no arguments.\n\
         pub fn consume(cb: impl FnOnce() -> i32) -> i32 { cb() }\n\
         \n\
         /// Runs a one-shot callback with one argument.\n\
         pub fn consume_with(cb: impl FnOnce(i32) -> i32, value: i32) -> i32 { cb(value) }\n",
    );
    project(&app, "once_dep");
    write(
        &app.join("src/main.rnx"),
        "import { consume, consumeWith } from \"probe\"\n\
         import { liveCount } from \"@std/testing\"\n\
         \n\
         class Counter { let value: Int init() { this.value = 0 } }\n\
         \n\
         fn runOnce(counter: Counter, base: Int): Int {\n\
             let closure = (): Int => { counter.value = counter.value + 1; return base + 5 }\n\
             return consume(closure)\n\
         }\n\
         \n\
         fn runWith(counter: Counter, base: Int): Int {\n\
             let closure = (n: Int): Int => { counter.value = counter.value + 1; return n + base }\n\
             return consumeWith(closure, base)\n\
         }\n\
         \n\
         fn Main(): Int {\n\
             let counter = new Counter()\n\
             let index = 0\n\
             while index < 10 {\n\
                 if runOnce(counter, 1) != 6 { return 1 }\n\
                 if runWith(counter, 2) != 4 { return 2 }\n\
                 index = index + 1\n\
             }\n\
             if counter.value != 20 { return 3 }\n\
             let before = liveCount()\n\
             let again = runOnce(counter, 7)\n\
             if again != 12 { return 4 }\n\
             if liveCount() != before { return 5 }\n\
             return 0\n\
         }\n",
    );

    let rnx = env!("CARGO_BIN_EXE_rnx");
    let lock = Command::new(rnx).arg("lock").current_dir(&app).output().unwrap();
    assert!(lock.status.success(), "{}", String::from_utf8_lossy(&lock.stderr));
    let wrapper = std::fs::read_to_string(app.join(".rnx-cache/rust-bridge/wrappers/probe.rnx")).unwrap();
    assert!(wrapper.contains("fn consume(cb: fn(): Int): Int"), "{wrapper}");
    assert!(wrapper.contains("fn consumeWith(cb: fn(Int): Int, value: Int): Int"), "{wrapper}");

    build(&app, "once_dep");
    let mut paths: Vec<_> = std::fs::read_dir(app.join(".rnx-cache/rust-bridge"))
        .unwrap()
        .filter_map(Result::ok)
        .map(|entry| entry.path().join("src/lib.rs"))
        .filter(|path| path.is_file())
        .collect();
    paths.sort();
    let mut bridge = String::new();
    for path in paths {
        bridge.push_str(&std::fs::read_to_string(path).unwrap());
    }
    assert!(bridge.contains("let __cb0 = move || -> i32"), "{bridge}");
    assert!(bridge.contains("let __cb0 = move |__a0: i32| -> i32"), "{bridge}");
    assert_eq!(bridge.matches("RnxCallbackGuard::enter(cb_ctx)").count(), 2, "{bridge}");
}
