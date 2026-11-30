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
fn generic_foreign_trait_uses_call_site_and_default_bindings() {
    let base = scratch::dir("rust-dep-generic-trait");
    let app = base.join("app");
    crate_dir(
        &app,
        "generic_trait_dep",
        "/// A handler with a type parameter and a default.\n\
         pub trait Handler<T = ()> {\n\
             /// Receives the generic value.\n\
             fn on_start(&mut self, value: T);\n\
             /// Processes one tick.\n\
             fn on_tick(&mut self, value: i32) -> i32;\n\
         }\n\n\
         /// Drives a handler bound to i32.\n\
         pub fn drive<H: Handler<i32>>(handler: &mut H, times: i32) -> i32 {\n\
             let mut total = 0;\n\
             let mut index = 0;\n\
             while index < times { handler.on_start(index); total += handler.on_tick(index); index += 1; }\n\
             total\n\
         }\n\n\
         /// Drives a handler with the default unit binding.\n\
         pub fn drive_default<H: Handler>(handler: &mut H) -> i32 { handler.on_start(()); 1 }\n",
    );
    project(&app, "generic_trait_dep");
    write(
        &app.join("src/main.rnx"),
        "import { drive, driveDefault, HandlerImpl, HandlerImplI32 } from \"probe\"\n\
         import { liveCount } from \"@std/testing\"\n\
         \n\
         class Acc {\n\
             let start: Int\n\
             let ticks: Int\n\
             init() { this.start = 0; this.ticks = 0 }\n\
         }\n\
         \n\
         fn round(times: Int, acc: Acc): Int {\n\
             let onStart = (n: Int): Void => { acc.start = n }\n\
             let onTick = (n: Int): Int => { acc.ticks = acc.ticks + n; return n * 2 }\n\
             let handler = new HandlerImplI32(onStart, onTick)\n\
             return drive(handler, times)\n\
         }\n\
         \n\
         fn Main(): Int {\n\
             let acc = new Acc()\n\
             let before = liveCount()\n\
             let index = 0\n\
             while index < 20 {\n\
                 if round(5, acc) != 20 { return 1 }\n\
                 index = index + 1\n\
             }\n\
             if acc.start != 4 { return 2 }\n\
             if acc.ticks != 200 { return 3 }\n\
             let after = liveCount()\n\
             if after != before { return 4 }\n\
             let onStartUnit = (): Void => { let unused = 1 }\n\
             let onTick = (n: Int): Int => { return n }\n\
             let unitHandler = new HandlerImpl(onStartUnit, onTick)\n\
             if driveDefault(unitHandler) != 1 { return 5 }\n\
             return 0\n\
         }\n",
    );

    let rnx = env!("CARGO_BIN_EXE_rnx");
    let lock = Command::new(rnx).arg("lock").current_dir(&app).output().unwrap();
    assert!(lock.status.success(), "{}", String::from_utf8_lossy(&lock.stderr));
    let wrapper = std::fs::read_to_string(app.join(".rnx-cache/rust-bridge/wrappers/probe.rnx")).unwrap();
    assert!(wrapper.contains("export class HandlerImplI32 {"), "{wrapper}");
    assert!(wrapper.contains("init(onStart: fn(Int): Void, onTick: fn(Int): Int)"), "{wrapper}");
    assert!(wrapper.contains("export class HandlerImpl {"), "{wrapper}");
    assert!(wrapper.contains("init(onStart: fn(Void): Void, onTick: fn(Int): Int)"), "{wrapper}");
    assert!(wrapper.contains("fn drive(handler: HandlerImplI32, times: Int): Int"), "{wrapper}");
    assert!(wrapper.contains("fn driveDefault(handler: HandlerImpl): Int"), "{wrapper}");

    build(&app, "generic_trait_dep");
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
    assert!(bridge.contains("impl crate::probe::Handler<i32> for RnxHandlerImplI32"), "{bridge}");
    assert!(bridge.contains("impl crate::probe::Handler<()> for RnxHandlerImpl"), "{bridge}");
}
