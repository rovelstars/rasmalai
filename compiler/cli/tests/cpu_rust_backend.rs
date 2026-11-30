#![cfg(all(unix, target_os = "linux"))]

#[path = "../../testkit/scratch.rs"]
mod scratch;

use std::path::{Path, PathBuf};
use std::process::Command;

fn repo() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(|path| path.parent())
        .map(|path| path.to_path_buf())
        .expect("repository root")
}

fn vendor() -> PathBuf {
    repo().join("compiler/stdlib/src")
}

fn rnx(dir: &Path, args: &[&str]) -> std::process::Output {
    let mut command = Command::new(env!("CARGO_BIN_EXE_rnx"));
    command.args(args).current_dir(dir).env("NO_COLOR", "1").env("RNX_VENDOR_DIR", vendor());
    command.output().unwrap()
}

#[test]
fn cpu_renderer_matches_the_golden_frame_on_llvm() {
    let base = scratch::dir("cpu-rust-backend");
    let app = base.join("app");
    let crates = app.join("crates");
    for name in ["cpu", "scene"] {
        let src = vendor().join("app/wrappers").join(name);
        let dst = crates.join(name);
        std::fs::create_dir_all(dst.join("src")).unwrap();
        std::fs::copy(src.join("Cargo.toml"), dst.join("Cargo.toml")).unwrap();
        for entry in std::fs::read_dir(src.join("src")).unwrap() {
            let entry = entry.unwrap();
            if entry.path().extension().is_some_and(|ext| ext == "rs") {
                std::fs::copy(entry.path(), dst.join("src").join(entry.file_name())).unwrap();
            }
        }
    }
    std::fs::create_dir_all(app.join("src")).unwrap();
    std::fs::write(
        app.join("Project.config"),
        "export default {\n    project: { name: \"cpu-rust-backend\", version: \"0.1.0\" },\n    entries: { main: \"src/main.rnx\" },\n    permissions: [\"term:write\", \"unsafe:ffi\", \"unsafe:raw_memory\"],\n    dependencies: {\n        fontconfig: { native: \"fontconfig\", system: true },\n        cpu: { rust: { path: \"crates/cpu\" }, package: \"cpu-cabi\" },\n    }\n}\n",
    )
    .unwrap();
    std::fs::write(
        app.join("src/main.rnx"),
        "import { ByteBuffer, UInt8View } from \"@std/bytes\"\n\
         import { Canvas, DisplayList, Theme, rgba } from \"@std/ui\"\n\
         import { render as cpuRender, imagePending, waitImages, abiVersion } from \"cpu\"\n\n\
         fn Main(): Int {\n\
             let list: DisplayList = DisplayList.createDefault()\n\
             let cv = new Canvas(list, 0.0, 0.0, 160.0, 120.0, Theme.dark())\n\
             cv.fill(rgba(20, 22, 26, 255))\n\
             cv.roundRect(rgba(40, 48, 60, 255), 12.0, 12.0, 136.0, 40.0, 8.0)\n\
             cv.rect(rgba(91, 141, 239, 255), 20.0, 64.0, 80.0, 16.0)\n\
             cv.polygon(rgba(200, 80, 80, 255), [100.0, 64.0, 130.0, 64.0, 115.0, 92.0])\n\
             cv.line(rgba(230, 231, 235, 255), 20.0, 100.0, 140.0, 100.0, 2.0)\n\
             let bytes = list.finish(160, 120)\n\
             let px = ByteBuffer.allocate(160 * 120 * 4)\n\
             let rc = cpuRender(160, 120, UInt8View.wrap(bytes), UInt8View.wrap(px))\n\
             if rc != 0 { return 1 }\n\
             let hash = 2166136261\n\
             let i = 0\n\
             while i < px.length() {\n\
                 hash = ((hash ^ px.readUInt8(i)) * 16777619) & 0xFFFFFFFF\n\
                 i += 1\n\
             }\n\
             if hash != 2094535685 { return 2 }\n\
             if abiVersion() != 1 { return 3 }\n\
             if imagePending() < 0 { return 4 }\n\
             if waitImages(0) < 0 { return 5 }\n\
             println!(\"cpu golden ok\")\n\
             return 0\n\
         }\n",
    )
    .unwrap();

    let lock = rnx(&app, &["lock"]);
    assert!(lock.status.success(), "{}", String::from_utf8_lossy(&lock.stderr));
    let deplock = std::fs::read_to_string(app.join("Project.deplock")).unwrap();
    assert!(deplock.contains("source: \"path:crates/cpu\""), "deplock must record the relative Rust path");
    assert!(!deplock.to_ascii_lowercase().contains("cpu_cabi"), "no native cpu_cabi may be locked");

    let wrapper = std::fs::read_to_string(app.join(".rnx-cache/rust-bridge/wrappers/cpu.rnx")).unwrap();
    assert!(wrapper.contains("fn render(w: Int, h: Int, list: UInt8View, out: UInt8View): Int"));
    let build = rnx(&app, &["build"]);
    assert!(build.status.success(), "{}", String::from_utf8_lossy(&build.stderr));
    let bridge_root = app.join(".rnx-cache/rust-bridge");
    let mut bridge_source = String::new();
    for entry in std::fs::read_dir(bridge_root).unwrap() {
        let path = entry.unwrap().path().join("src/lib.rs");
        if path.is_file() {
            bridge_source.push_str(&std::fs::read_to_string(path).unwrap());
        }
    }
    assert!(bridge_source.contains("crate::cpu::render("), "the bridge must call the local crate directly");

    let exe = app.join(".rnx-cache/build/release/cpu-rust-backend");
    let output = Command::new(&exe).output().unwrap();
    assert_eq!(output.status.code(), Some(0), "{}", String::from_utf8_lossy(&output.stderr));
    assert_eq!(String::from_utf8_lossy(&output.stdout).trim(), "cpu golden ok");
}
