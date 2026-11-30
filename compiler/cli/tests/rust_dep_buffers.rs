#![cfg(all(unix, target_os = "linux"))]

#[path = "../../testkit/scratch.rs"]
mod scratch;

use std::path::{Path, PathBuf};
use std::process::Command;

fn run(command: &str, args: &[&str], dir: &Path) -> Option<String> {
    let output = Command::new(command).args(args).current_dir(dir).output().ok()?;
    if !output.status.success() {
        return None;
    }
    Some(String::from_utf8_lossy(&output.stdout).into_owned())
}

fn vendor() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(|p| p.parent())
        .map(|p| p.join("compiler/stdlib/src"))
        .expect("repo stdlib")
}

fn rnx(dir: &Path, args: &[&str]) -> std::process::Output {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_rnx"));
    cmd.args(args)
        .current_dir(dir)
        .env("NO_COLOR", "1")
        .env("RNX_VENDOR_DIR", vendor());
    cmd.output().unwrap()
}

#[test]
fn rust_slices_and_vecs_cross_as_typed_buffers() {
    let here = std::env::current_dir().unwrap();
    if run("git", &["--version"], &here).is_none() {
        return;
    }
    let base = scratch::dir("rust-dep-buffers");
    let crate_dir = base.join("crate");
    std::fs::create_dir_all(crate_dir.join("src")).unwrap();
    std::fs::write(
        crate_dir.join("Cargo.toml"),
        "[package]\nname = \"buffers_dep\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n[profile.release]\npanic = \"abort\"\n\n[workspace]\n",
    )
    .unwrap();
    std::fs::write(
        crate_dir.join("src/lib.rs"),
        "/// Sum all bytes.\npub fn sum_bytes(data: &[u8]) -> u64 { data.iter().map(|b| *b as u64).sum() }\n\n\
         /// Scale and add values.\npub fn scale(values: &[f64], factor: f64) -> f64 { values.iter().map(|v| v * factor).sum() }\n\n\
         /// Build a vector of values.\npub fn make_values() -> Vec<u32> { vec![10, 20, 30] }\n\n\
         /// Sum an owned vector.\npub fn total(values: Vec<i32>) -> i32 { values.iter().sum() }\n",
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
    std::fs::write(
        app.join("Project.config"),
        format!(
            "export default {{\n    project: {{ name: \"buffers-app\", version: \"0.1.0\" }},\n    entries: {{ main: \"src/main.rnx\" }},\n    permissions: [\"term:write\", \"unsafe:ffi\", \"unsafe:raw_memory\"],\n    dependencies: {{ probe: {{ rust: {{ git: \"file://{}\", rev: \"{}\" }}, package: \"buffers_dep\" }} }}\n}}\n",
            crate_dir.display(),
            rev
        ),
    )
    .unwrap();
    std::fs::write(
        app.join("src/main.rnx"),
        "import { ByteBuffer, UInt8View, UInt32View, Float64View } from \"@std/bytes\";\n\
         import { sumBytes, scale, makeValues, total } from \"probe\";\n\n\
         fn Main(): Int {\n\
             let bytes = UInt8View.wrap(ByteBuffer.fromArray([1, 2, 3, 4]));\n\
             if sumBytes(bytes) != 10 { return 1 }\n\n\
             let floats = Float64View.wrap(ByteBuffer.allocate(16));\n\
             floats.set(0, 1.5);\n\
             floats.set(1, 2.5);\n\
             if scale(floats, 2.0) != 8.0 { return 2 }\n\n\
             let made = makeValues();\n\
             if made.length() != 3 || made.byteLength() != 12 { return 3 }\n\
             if made.get(1) != 20 || made.get(2) != 30 { return 4 }\n\n\
             let ints = UInt32View.wrap(ByteBuffer.allocate(12));\n\
             ints.set(0, 1);\n\
             ints.set(1, 2);\n\
             ints.set(2, 3);\n\
             if total(ints) != 6 { return 5 }\n\n\
             println!(\"interop-ok\");\n\
             return 0\n\
         }\n",
    )
    .unwrap();

    let lock = rnx(&app, &["lock"]);
    assert!(lock.status.success(), "{}", String::from_utf8_lossy(&lock.stderr));
    let wrapper = std::fs::read_to_string(app.join(".rnx-cache/rust-bridge/wrappers/probe.rnx")).unwrap();
    assert!(wrapper.contains("import { Float64View, UInt32View, UInt8View } from \"@std/bytes\";"));
    assert!(wrapper.contains("fn sumBytes(data: UInt8View): Int"));
    assert!(wrapper.contains("fn scale(values: Float64View, factor: Float): Float"));
    assert!(wrapper.contains("fn makeValues(): UInt32View"));
    assert!(wrapper.contains("fn total(values: UInt32View): Int"));
    assert!(wrapper.contains("let data_handle: Int = data.handle()"));
    assert!(wrapper.contains("return UInt32View.fromHandle(result)"));
    assert!(!wrapper.contains("data_len"), "wrapper must not expose pointer and length slots");

    let build = rnx(&app, &["build"]);
    assert!(
        build.status.success(),
        "build failed: {}",
        String::from_utf8_lossy(&build.stderr)
    );
    let exe = app.join(".rnx-cache/build/release/buffers-app");
    let output = Command::new(&exe).output().unwrap();
    assert_eq!(output.status.code(), Some(0), "{}", String::from_utf8_lossy(&output.stderr));
    assert_eq!(String::from_utf8_lossy(&output.stdout).trim(), "interop-ok");
}
