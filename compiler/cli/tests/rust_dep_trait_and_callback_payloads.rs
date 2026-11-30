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
fn foreign_trait_forwards_to_persistent_callbacks() {
    let base = scratch::dir("rust-dep-trait-impl");
    let app = base.join("app");
    crate_dir(
        &app,
        "trait_dep",
        "/// A handler trait.\n\
         pub trait Handler {\n\
             /// Starts the handler.\n\
             fn on_start(&mut self, count: i32);\n\
             /// Processes one tick.\n\
             fn on_tick(&mut self, count: i32) -> i32;\n\
         }\n\n\
         /// Drives a handler through both methods.\n\
         pub fn drive<H: Handler>(handler: &mut H, times: i32) -> i32 {\n\
             let mut total = 0;\n\
             handler.on_start(times);\n\
             let mut index = 0;\n\
             while index < times { total += handler.on_tick(index); index += 1; }\n\
             total\n\
         }\n",
    );
    project(&app, "trait_dep");
    write(
        &app.join("src/main.rnx"),
        "import { drive, HandlerImpl } from \"probe\"\n\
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
             let handler = new HandlerImpl(onStart, onTick)\n\
             return drive(handler, times)\n\
         }\n\
         \n\
         fn Main(): Int {\n\
             let acc = new Acc()\n\
             let before = liveCount()\n\
             let roundNo = 0\n\
             while roundNo < 20 {\n\
                 if round(5, acc) != 20 { return 1 }\n\
                 roundNo = roundNo + 1\n\
             }\n\
             let after = liveCount()\n\
             if after != before { return 2 }\n\
             if acc.start != 5 { return 3 }\n\
             if acc.ticks != 200 { return 4 }\n\
             return 0\n\
         }\n",
    );

    let rnx = env!("CARGO_BIN_EXE_rnx");
    let lock = Command::new(rnx).arg("lock").current_dir(&app).output().unwrap();
    assert!(lock.status.success(), "{}", String::from_utf8_lossy(&lock.stderr));
    let wrapper = std::fs::read_to_string(app.join(".rnx-cache/rust-bridge/wrappers/probe.rnx")).unwrap();
    assert!(wrapper.contains("export class HandlerImpl {"), "{wrapper}");
    assert!(wrapper.contains("init(onStart: fn(Int): Void, onTick: fn(Int): Int)"), "{wrapper}");
    assert!(wrapper.contains("fn drive(handler: HandlerImpl, times: Int): Int"), "{wrapper}");
    build(&app, "trait_dep");
}

#[test]
fn callback_takes_an_opaque_handle_and_returns_a_value_struct() {
    let base = scratch::dir("rust-dep-callback-struct");
    let app = base.join("app");
    crate_dir(
        &app,
        "shape_dep",
        "/// A token with a hidden field.\n\
         pub struct Token { value: u64 }\n\
         \n\
         /// A point with public fields.\n\
         pub struct Point { pub x: i32, pub y: i32 }\n\
         \n\
         /// Makes a token.\n\
         pub fn make_token(value: u64) -> Token { Token { value } }\n\
         \n\
         /// Hands a token to a callback and returns its answer.\n\
         pub fn locate(token: &Token, cb: impl Fn(&Token) -> Point) -> Point { cb(token) }\n",
    );
    project(&app, "shape_dep");
    write(
        &app.join("src/main.rnx"),
        "import { makeToken, locate, Point } from \"probe\"\n\
         import { UInt64View } from \"@std/bytes\"\n\
         \n\
         fn Main(): Int {\n\
             let token = makeToken(7)\n\
             let bias = 10\n\
             let cb = (handle: Int, outSlots: Int): Void => {\n\
                 if handle == 0 { return }\n\
                 let slots = new UInt64View(outSlots, 16, null)\n\
                 slots.set(0, bias + 1)\n\
                 slots.set(1, 7)\n\
             }\n\
             let point = locate(token, cb)\n\
             if point.x != 11 { return 1 }\n\
             if point.y != 7 { return 2 }\n\
             return 0\n\
         }\n",
    );
    build(&app, "shape_dep");
    let wrapper = std::fs::read_to_string(app.join(".rnx-cache/rust-bridge/wrappers/probe.rnx")).unwrap();
    assert!(wrapper.contains("cb: fn(Int, Int): Void"), "{wrapper}");
    assert!(wrapper.contains("fn locate(token: Token, cb: fn(Int, Int): Void): Point"), "{wrapper}");
}

#[test]
fn callback_enum_payloads_use_tagged_slots() {
    let base = scratch::dir("rust-dep-callback-enum");
    let app = base.join("app");
    crate_dir(
        &app,
        "command_dep",
        "/// A command with a payload variant.\n\
         pub enum Command { Nop, Add(i32, i32) }\n\
         \n\
         /// An answer with a payload variant.\n\
         pub enum Answer { No, Yes(i32) }\n\
         \n\
         /// Dispatches a command through a callback.\n\
         pub fn dispatch(command: Command, cb: impl Fn(Command) -> i32) -> i32 { cb(command) }\n\
         \n\
         /// Asks a callback for an answer.\n\
         pub fn ask(cb: impl Fn(i32) -> Answer) -> i32 {\n\
             match cb(3) { Answer::Yes(value) => value, Answer::No => -1 }\n\
         }\n",
    );
    project(&app, "command_dep");
    write(
        &app.join("src/main.rnx"),
        "import { dispatch, ask, Command } from \"probe\"\n\
         import { UInt64View } from \"@std/bytes\"\n\
         \n\
         fn Main(): Int {\n\
             let readCommand = (handle: Int): Int => {\n\
                 let slots = new UInt64View(handle, 24, null)\n\
                 let tag = slots.get(0)\n\
                 if tag == 0 { return 100 }\n\
                 if tag == 1 { return slots.get(1) + slots.get(2) }\n\
                 return -1\n\
             }\n\
             if dispatch(Command.Add(3, 4), readCommand) != 7 { return 1 }\n\
             if dispatch(Command.Nop, readCommand) != 100 { return 2 }\n\
         \n\
             let writeAnswer = (value: Int, outSlots: Int): Void => {\n\
                 let slots = new UInt64View(outSlots, 16, null)\n\
                 slots.set(0, 1)\n\
                 slots.set(1, value + 5)\n\
             }\n\
             if ask(writeAnswer) != 8 { return 3 }\n\
             return 0\n\
         }\n",
    );
    build(&app, "command_dep");
    let wrapper = std::fs::read_to_string(app.join(".rnx-cache/rust-bridge/wrappers/probe.rnx")).unwrap();
    assert!(wrapper.contains("fn dispatch(command: Command, cb: fn(Int): Int): Int"), "{wrapper}");
    assert!(wrapper.contains("fn ask(cb: fn(Int, Int): Void): Int"), "{wrapper}");
}
