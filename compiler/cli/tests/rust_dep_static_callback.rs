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

#[test]
fn static_callback_outlives_the_call_that_registers_it() {
    let base = scratch::dir("rust-dep-static-callback");
    let app = base.join("app");
    crate_dir(
        &app,
        "deferred_dep",
        "use std::cell::RefCell;\n\
         thread_local! {\n\
             static PENDING: RefCell<Option<Box<dyn FnOnce(i32) -> i32 + 'static>>> = RefCell::new(None);\n\
         }\n\
         /// Stores a one-shot callback for a later call to flush.\n\
         pub fn store(cb: impl FnOnce(i32) -> i32 + 'static) {\n\
             PENDING.with(|pending| *pending.borrow_mut() = Some(Box::new(cb)));\n\
         }\n\
         /// Invokes and clears the stored callback.\n\
         pub fn flush(value: i32) -> i32 {\n\
             PENDING.with(|pending| {\n\
                 let cb = pending.borrow_mut().take().expect(\"no stored callback\");\n\
                 cb(value)\n\
             })\n\
         }\n",
    );
    project(&app, "deferred_dep");
    write(
        &app.join("src/main.rnx"),
        "import { store, flush } from \"probe\"\n\
         \n\
         fn Main(): Int {\n\
             let index = 0\n\
             while index < 10 {\n\
                 let base = index * 3\n\
                 store((n: Int): Int => { return n + base + 7 })\n\
                 let result = flush(5)\n\
                 if result != base + 12 { return 1 }\n\
                 index = index + 1\n\
             }\n\
             return 0\n\
         }\n",
    );

    let rnx = env!("CARGO_BIN_EXE_rnx");
    let lock = Command::new(rnx).arg("lock").current_dir(&app).output().unwrap();
    assert!(lock.status.success(), "{}", String::from_utf8_lossy(&lock.stderr));
    let wrapper = std::fs::read_to_string(app.join(".rnx-cache/rust-bridge/wrappers/probe.rnx")).unwrap();
    assert!(wrapper.contains("fn store(cb: fn(Int): Int): Void"), "{wrapper}");

    let build = Command::new(rnx).arg("build").current_dir(&app).output().unwrap();
    assert!(build.status.success(), "build failed: {}", String::from_utf8_lossy(&build.stderr));
    let exe = app.join(".rnx-cache/build/release").join("deferred_dep-app");
    let output = Command::new(&exe).output().unwrap();
    assert_eq!(output.status.code(), Some(0), "{}", String::from_utf8_lossy(&output.stderr));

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
    assert!(bridge.contains("let __cb_guard0 = RnxPersistentCallback::new(cb_ctx)"), "{bridge}");
    assert!(bridge.contains("let _ = &__cb_guard0;"), "{bridge}");
    assert!(bridge.contains("rnx_closure_invoke_many(__cb_guard0.ptr()"), "{bridge}");
    assert!(!bridge.contains("RnxCallbackGuard::enter(cb_ctx)"), "{bridge}");
}
