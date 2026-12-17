use crate::scratch;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

fn write(path: &Path, text: &str) {
    std::fs::write(path, text).unwrap();
}

const RUST_CRATE: &str = "/// Panic from a synchronous Rust export.\n\
pub fn boom() -> i32 { panic!(\"sync boom\") }\n";

const MAIN: &str = "import { boom } from \"probe\"\n\
\n\
fn Main(): Int {\n    \
let value = boom()\n    \
if value != 0 { return 1 }\n    \
return 0\n}\n";

fn setup(tag: &str) -> (scratch::Scratch, PathBuf) {
    let base = scratch::dir(tag);
    let app = base.join("app");
    let _ = std::fs::remove_dir_all(app.join(".rnx-cache/rust-bridge"));
    let crate_dir = app.join("crate");
    std::fs::create_dir_all(crate_dir.join("src")).unwrap();
    write(
        &crate_dir.join("Cargo.toml"),
        "[package]\nname = \"sync_native_trace_dep\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n[workspace]\n",
    );
    write(&crate_dir.join("src/lib.rs"), RUST_CRATE);
    std::fs::create_dir_all(app.join("src")).unwrap();
    write(
        &app.join("Project.config"),
        "export default {\n    project: { name: \"sync-native-trace-app\", version: \"0.1.0\" },\n    entries: { main: \"src/main.rnx\" },\n    permissions: [\"term:write\", \"c-ffi:rnx_rust_bridge\", \"raw-pointers\"],\n    dependencies: { probe: { rust: { path: \"crate\" }, package: \"sync_native_trace_dep\" } }\n}\n",
    );
    write(&app.join("src/main.rnx"), MAIN);
    (base, app)
}

fn stderr(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).into_owned()
}

fn command(app: &Path, native_trace: bool) -> Command {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_rnx"));
    if native_trace {
        cmd.env("RNX_NATIVE_TRACE", "1");
    }
    // The non-LTO static linker resolves the runtime's panic=abort symbols,
    // so panic=unwind bridges stay on the thin-LTO lld path in these probes.
    cmd.current_dir(app)
        .env_remove("RNX_RUST_LTO")
        .env("RNX_RUST_LTO_MODE", "thin");
    cmd
}

fn assert_native_uncaught(output: &Output, label: &str) {
    let err = stderr(output);
    assert_eq!(output.status.code(), Some(1), "{label}: {err}");
    assert!(err.contains("Uncaught exception:"), "{label}: {err}");
    assert!(err.contains("sync boom"), "{label}: {err}");
    assert!(err.matches("[native]").count() >= 1, "{label}: {err}");
}

#[test]
fn native_trace_off_keeps_sync_abort() {
    let (_base, app) = setup("rust-sync-native-trace-off");
    let lock = command(&app, false).arg("lock").output().unwrap();
    assert!(lock.status.success(), "{}", stderr(&lock));
    let build = command(&app, false).arg("build").output().unwrap();
    assert!(build.status.success(), "{}", stderr(&build));
    let exe = app.join(".rnx-cache/build/release/sync-native-trace-app");
    let output = Command::new(&exe).env("NO_COLOR", "1").output().unwrap();
    let err = stderr(&output);
    assert!(!output.status.success(), "flag-off panic must abort: {err}");
    assert!(err.contains("sync boom"), "{err}");
    assert!(!err.contains("[native]"), "{err}");
}

#[test]
fn native_trace_on_reaches_sync_uncaught_trace() {
    let (_base, app) = setup("rust-sync-native-trace-on");
    let lock = command(&app, true).arg("lock").output().unwrap();
    assert!(lock.status.success(), "{}", stderr(&lock));
    let wrapper = std::fs::read_to_string(app.join(".rnx-cache/rust-bridge/wrappers/probe.rnx")).unwrap();
    assert!(wrapper.contains("__rnx_error_take_last()"), "{wrapper}");
    let build = command(&app, true).arg("build").output().unwrap();
    assert!(build.status.success(), "{}", stderr(&build));

    for backend in ["cranelift", "llvm"] {
        let output = command(&app, true)
            .args(["run", "--backend", backend])
            .arg(app.join("src/main.rnx"))
            .env("NO_COLOR", "1")
            .env("RNX_BACKTRACE", "on")
            .output()
            .unwrap();
        assert_native_uncaught(&output, backend);
    }

    let exe = app.join(".rnx-cache/build/release/sync-native-trace-app");
    let output = Command::new(&exe)
        .env("NO_COLOR", "1")
        .env("RNX_BACKTRACE", "on")
        .output()
        .unwrap();
    assert_native_uncaught(&output, "aot");
}
