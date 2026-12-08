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
fn foreign_trait_callback_returns_optional_struct() {
    let base = scratch::dir("rust-dep-trait-out-slot");
    let app = base.join("app");
    crate_dir(
        &app,
        "slot_dep",
        "/// A point with public fields.\n\
         #[derive(Clone, Copy)]\n\
         pub struct Point { pub x: i64, pub y: i64 }\n\
         \n\
         /// Finds points.\n\
         pub trait Finder {\n\
             /// Finds a point, or nothing.\n\
             fn find(&self, ok: bool) -> Option<Point>;\n\
         }\n\
         \n\
         /// Drives a finder through both outcomes.\n\
         pub fn drive(finder: &impl Finder) -> i64 {\n\
             let found = finder.find(true).unwrap_or(Point { x: -1, y: -1 });\n\
             let missing = finder.find(false).is_none();\n\
             if !missing { return -100 }\n\
             found.x * 10 + found.y\n\
         }\n",
    );
    project(&app, "slot_dep");
    write(
        &app.join("src/main.rnx"),
        "import { drive, FinderImpl, Point } from \"probe\"\n\
         \n\
         fn Main(): Int {\n\
             let finder = new FinderImpl((ok: Bool): Point? => {\n\
                 if ok { return Point(3, 4) }\n\
                 return null\n\
             })\n\
             let result = drive(finder)\n\
             if result != 34 { return 1 }\n\
             return 0\n\
         }\n",
    );

    let rnx = env!("CARGO_BIN_EXE_rnx");
    let lock = Command::new(rnx).arg("lock").current_dir(&app).output().unwrap();
    assert!(lock.status.success(), "{}", String::from_utf8_lossy(&lock.stderr));
    let wrapper = std::fs::read_to_string(app.join(".rnx-cache/rust-bridge/wrappers/probe.rnx")).unwrap();
    assert!(wrapper.contains("init(find: fn(Bool): Point?)"), "{wrapper}");
    assert!(wrapper.contains("let __result_find = find(__raw0)"), "{wrapper}");
    let build = Command::new(rnx).arg("build").current_dir(&app).output().unwrap();
    assert!(build.status.success(), "build failed: {}", String::from_utf8_lossy(&build.stderr));
    let exe = app.join(".rnx-cache/build/release").join("slot_dep-app");
    let output = Command::new(&exe).output().unwrap();
    assert_eq!(output.status.code(), Some(0), "stdout={} stderr={}", String::from_utf8_lossy(&output.stdout), String::from_utf8_lossy(&output.stderr));
}
