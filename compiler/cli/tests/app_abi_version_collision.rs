#![cfg(all(unix, target_os = "linux"))]

#[path = "../../testkit/scratch.rs"]
mod scratch;

use std::path::{Path, PathBuf};
use std::process::Command;

fn vendor() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(|path| path.parent())
        .map(|path| path.join("compiler/stdlib/src"))
        .expect("repo stdlib")
}

fn native_libs() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(|path| path.parent())
        .map(|path| path.join(".rnx-cache/wrappers"))
        .expect("repo wrappers")
}

fn rnx(dir: &Path, args: &[&str], libs: &Path) -> std::process::Output {
    Command::new(env!("CARGO_BIN_EXE_rnx"))
        .args(args)
        .current_dir(dir)
        .env("NO_COLOR", "1")
        .env("RNX_VENDOR_DIR", vendor())
        .env("PKG_CONFIG_PATH", libs)
        .env("LD_LIBRARY_PATH", libs)
        .env("LIBRARY_PATH", libs)
        .env("RNX_HEADLESS", "1")
        .output()
        .unwrap()
}

const MAIN: &str = r#"import { abiVersion } from "@std/app"
import { abiVersion as mediaAbi } from "@std/app/media"

fn Main(): Int {
    let cpu = abiVersion()
    let media = mediaAbi()
    println!("abi:", cpu, media)
    if cpu != 3 { return 1 }
    if media <= 0 { return 2 }
    return 0
}
"#;

#[test]
fn importing_app_and_app_media_keeps_both_abi_exports() {
    let libs = native_libs();
    if !vendor().join("app").is_dir() {
        eprintln!("skipping abi collision test: @std/app is not staged");
        return;
    }

    let base = scratch::dir("app-abi-collision");
    let app = base.join("consumer");
    std::fs::create_dir_all(app.join("src")).unwrap();
    std::fs::write(
        app.join("Project.config"),
        "export default {\n    project: { name: \"app-abi-collision\", version: \"0.1.0\" },\n    entries: { main: \"src/main.rnx\" },\n    permissions: [\"term:write\", \"unsafe:ffi\", \"unsafe:raw_memory\"]\n}\n",
    )
    .unwrap();
    std::fs::write(app.join("src/main.rnx"), MAIN).unwrap();

    let lock = rnx(&app, &["lock"], &libs);
    assert!(
        lock.status.success(),
        "lock failed: {}",
        String::from_utf8_lossy(&lock.stderr)
    );

    let build = rnx(&app, &["build"], &libs);
    let build_err = String::from_utf8_lossy(&build.stderr);
    assert!(
        build.status.success(),
        "build failed with both @std/app and @std/app/media imported: {build_err}"
    );
    assert!(
        !build_err.contains("duplicate C export `abiVersion`"),
        "generated wrappers still collide on abiVersion: {build_err}"
    );

    let exe = app.join(".rnx-cache/build/release/app-abi-collision");
    let output = Command::new(&exe).current_dir(&app).output().unwrap();
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert_eq!(
        output.status.code(),
        Some(0),
        "stdout: {stdout}\nstderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(stdout.contains("abi: 3"), "{stdout}");
}
