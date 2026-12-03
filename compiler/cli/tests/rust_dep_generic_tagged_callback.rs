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
fn generic_tagged_payload_carries_an_opaque_handle_and_a_value_struct() {
    let base = scratch::dir("rust-dep-generic-tagged");
    let app = base.join("app");
    crate_dir(
        &app,
        "tagged_dep",
        "/// A handle with hidden fields.\n\
         pub struct Token { value: u64 }\n\
         \n\
         /// A point with public fields.\n\
         pub struct Point { pub x: i32, pub y: i32 }\n\
         \n\
         /// An event whose payload may be generic.\n\
         pub enum Event<T> { Nop, Tick(i32), Token(T), Point(Point) }\n\
         \n\
         /// Sends a token event to a callback.\n\
         pub fn send_token(cb: impl Fn(Event<Token>) -> i32) -> i32 {\n\
             cb(Event::Token(Token { value: 7 }))\n\
         }\n\
         \n\
         /// Sends a point event to a callback.\n\
         pub fn send_point(cb: impl Fn(Event<Token>) -> i32) -> i32 {\n\
             cb(Event::Point(Point { x: 3, y: 4 }))\n\
         }\n",
    );
    project(&app, "tagged_dep");
    write(
        &app.join("src/main.rnx"),
        "import { sendToken, sendPoint } from \"probe\"\n\
         import { UInt64View } from \"@std/bytes\"\n\
         \n\
         fn Main(): Int {\n\
             let readToken = (handle: Int): Int => {\n\
                 let slots = new UInt64View(handle, 24, null)\n\
                 let tag = slots.get(0)\n\
                 if tag != 2 { return -1 }\n\
                 if slots.get(1) == 0 { return -2 }\n\
                 return tag\n\
             }\n\
             if sendToken(readToken) != 2 { return 1 }\n\
         \n\
             let readPoint = (handle: Int): Int => {\n\
                 let slots = new UInt64View(handle, 24, null)\n\
                 let tag = slots.get(0)\n\
                 if tag != 3 { return -1 }\n\
                 return slots.get(1) + slots.get(2)\n\
             }\n\
             if sendPoint(readPoint) != 7 { return 2 }\n\
             return 0\n\
         }\n",
    );

    let rnx = env!("CARGO_BIN_EXE_rnx");
    let lock = Command::new(rnx).arg("lock").current_dir(&app).output().unwrap();
    assert!(lock.status.success(), "{}", String::from_utf8_lossy(&lock.stderr));
    let wrapper = std::fs::read_to_string(app.join(".rnx-cache/rust-bridge/wrappers/probe.rnx")).unwrap();
    assert!(wrapper.contains("pub enum Event<T> {"), "{wrapper}");
    assert!(wrapper.contains("    Token(T),"), "{wrapper}");
    assert!(wrapper.contains("fn sendToken(cb: fn(Int): Int): Int"), "{wrapper}");

    build(&app, "tagged_dep");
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
    assert!(bridge.contains("crate::probe::Event<crate::probe::Token>"), "{bridge}");
    assert!(bridge.contains("crate::probe::Event::Token(__a0_0)"), "{bridge}");
    assert!(bridge.contains("Box::into_raw(Box::new(__a0_0)) as *mut u8 as i64"), "{bridge}");
    assert!(bridge.contains("crate::probe::Event::Point(__a0_0)"), "{bridge}");
}
