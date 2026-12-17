use crate::scratch;
use std::path::Path;
use std::process::Command;

fn write(path: &Path, text: &str) {
    std::fs::write(path, text).unwrap();
}

const RUST_CRATE: &str = "/// Panic inside a future so the rejection carries a native record.\n\
pub async fn boom() -> i32 { panic!(\"async boom\") }\n\
\n\
/// Reject with a plain Rust error and no native frames.\n\
pub async fn plain() -> Result<i32, String> { Err(\"plain reason\".to_string()) }\n";

const MAIN: &str = "import { boom, plain } from \"probe\"\n\
\n\
async fn Main(): Int {\n    \
let v = await boom()\n    \
if v != 0 { return 1 }\n    \
let reason: String = await plain().catchReject<String>((e: String): String => e)\n    \
if reason != \"plain reason\" { return 2 }\n    \
return 0\n}\n";

const CAUGHT_MAIN: &str = "import { boom } from \"probe\"\n\
\n\
async fn Main(): Int {\n    \
let reason: String = await boom().catchReject<String>((e: String): String => e)\n    \
if reason != \"async boom\" { return 1 }\n    \
println!(\"caught: \" + reason)\n    \
return 0\n}\n";

fn make_project(tag: &str, main_src: &str) -> scratch::Scratch {
    let base = scratch::dir(tag);
    let app = base.join("app");
    let crate_dir = app.join("crate");
    std::fs::create_dir_all(crate_dir.join("src")).unwrap();
    write(
        &crate_dir.join("Cargo.toml"),
        "[package]\nname = \"async_native_trace_dep\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n[workspace]\n",
    );
    write(&crate_dir.join("src/lib.rs"), RUST_CRATE);
    std::fs::create_dir_all(app.join("src")).unwrap();
    write(
        &app.join("Project.config"),
        "export default {\n    project: { name: \"async-native-trace-app\", version: \"0.1.0\" },\n    entries: { main: \"src/main.rnx\" },\n    permissions: [\"term:write\", \"c-ffi:rnx_rust_bridge\", \"raw-pointers\"],\n    dependencies: { probe: { rust: { path: \"crate\" }, package: \"async_native_trace_dep\", \"async\": \"promise\" } }\n}\n",
    );
    write(&app.join("src/main.rnx"), main_src);
    base
}

fn generated_text(app: &Path, suffix: &str, marker: &str) -> String {
    let root = app.join(".rnx-cache/rust-bridge");
    let candidates: Vec<_> = std::fs::read_dir(&root)
        .unwrap()
        .filter_map(|entry| entry.ok().map(|entry| entry.path().join(suffix)))
        .filter(|path| path.is_file())
        .collect();
    candidates
        .into_iter()
        .filter_map(|path| std::fs::read_to_string(path).ok())
        .find(|text| text.contains(marker))
        .unwrap_or_default()
}

fn rnx_command() -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_rnx"));
    // The non-LTO static linker resolves the runtime's panic=abort symbols,
    // so panic=unwind bridges stay on the thin-LTO lld path in these probes.
    command
        .env_remove("RNX_RUST_LTO")
        .env("RNX_RUST_LTO_MODE", "thin");
    command
}

#[test]
fn async_panic_appends_native_frames_and_keeps_string_reason() {
    let base = make_project("rust-async-native-trace", MAIN);
    let app = base.join("app");
    let lock = rnx_command().arg("lock").current_dir(&app).output().unwrap();
    assert!(lock.status.success(), "lock failed: {}", String::from_utf8_lossy(&lock.stderr));

    let wrapper = std::fs::read_to_string(app.join(".rnx-cache/rust-bridge/wrappers/probe.rnx")).unwrap();
    assert!(wrapper.contains("let done = (payload: Any, flag: Int, error: Int): Void =>"), "{wrapper}");
    assert!(wrapper.contains("settle.rejectForeign(payload as String, error)"), "{wrapper}");

    let build = rnx_command().arg("build").current_dir(&app).output().unwrap();
    assert!(build.status.success(), "build failed: {}", String::from_utf8_lossy(&build.stderr));

    let bridge = generated_text(&app, "src/lib.rs", "(*out).error = rnx_ingest_panic");
    assert!(bridge.contains("rnx_ingest_panic(&reason)"), "{bridge}");
    assert!(bridge.contains("(*out).error = rnx_ingest_panic(&reason);"), "{bridge}");
    assert!(bridge.contains("Backtrace::force_capture()"), "{bridge}");

    for backend in ["cranelift", "llvm"] {
        let output = rnx_command()
            .args(["run", "--backend", backend])
            .arg(app.join("src/main.rnx"))
            .current_dir(&app)
            .env("NO_COLOR", "1")
            .env("RNX_BACKTRACE", "on")
            .output()
            .unwrap();
        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert_eq!(output.status.code(), Some(1), "{backend}: {stderr}{stdout}");
        assert!(stderr.contains("Uncaught exception: unwrap of Err: async boom"), "{backend}: {stderr}");
        let native_frames = stderr.matches("[native]").count();
        assert!(native_frames >= 1, "{backend}: expected a native location frame: {stderr}");
        assert!(!stderr.contains("plain reason"), "{backend}: caught rejection leaked: {stderr}");
    }

    let exe = app.join(".rnx-cache/build/release/async-native-trace-app");
    let output = Command::new(&exe).env("NO_COLOR", "1").env("RNX_BACKTRACE", "on").output().unwrap();
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert_eq!(output.status.code(), Some(1), "aot: {stderr}{stdout}");
    assert!(stderr.contains("Uncaught exception: unwrap of Err: async boom"), "aot: {stderr}");
    assert!(stderr.matches("[native]").count() >= 1, "aot native frame: {stderr}");
}

#[test]
fn caught_rust_panic_keeps_the_original_string_reason() {
    let base = make_project("rust-async-native-trace-caught", CAUGHT_MAIN);
    let app = base.join("app");
    let lock = rnx_command().arg("lock").current_dir(&app).output().unwrap();
    assert!(lock.status.success(), "lock failed: {}", String::from_utf8_lossy(&lock.stderr));
    let build = rnx_command().arg("build").current_dir(&app).output().unwrap();
    assert!(build.status.success(), "build failed: {}", String::from_utf8_lossy(&build.stderr));

    for backend in ["cranelift", "llvm"] {
        let output = rnx_command()
            .args(["run", "--backend", backend])
            .arg(app.join("src/main.rnx"))
            .current_dir(&app)
            .env("NO_COLOR", "1")
            .output()
            .unwrap();
        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(output.status.success(), "{backend}: {stderr}{stdout}");
        assert_eq!(stdout.trim(), "caught: async boom", "{backend}: {stdout}");
        assert!(!stderr.contains("Uncaught exception"), "{backend}: {stderr}");
        assert!(!stderr.contains("[native]"), "{backend}: {stderr}");
    }
}
