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

struct Project {
    _guard: crate::scratch::Scratch,
    app: PathBuf,
    bridge: PathBuf,
}

fn make_project(tag: &str) -> Option<Project> {
    let here = std::env::current_dir().ok()?;
    if run("git", &["--version"], &here).is_none() || run("cargo", &["--version"], &here).is_none() {
        eprintln!("skipping JIT bridge test: git or cargo is unavailable");
        return None;
    }
    let base = scratch::dir(tag);
    let crate_dir = base.join("crate");
    std::fs::create_dir_all(crate_dir.join("src")).unwrap();
    std::fs::write(
        crate_dir.join("Cargo.toml"),
        "[package]\nname = \"probe_dep\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n[profile.release]\npanic = \"abort\"\n",
    )
    .unwrap();
    std::fs::write(
        crate_dir.join("src/lib.rs"),
        "#[no_mangle]\npub extern \"C\" fn add_numbers(a: i32, b: i32) -> i32 { a + b }\n",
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
            "export default {{\n    project: {{ name: \"jit-bridge\", version: \"0.1.0\" }},\n    entries: {{ main: \"src/main.rnx\" }},\n    permissions: [\"term:write\", \"unsafe:ffi\", \"unsafe:raw_memory\"],\n    dependencies: {{ probe: {{ rust: {{ git: \"file://{}\", rev: \"{}\" }}, package: \"probe_dep\" }} }}\n}}\n",
            crate_dir.display(),
            rev
        ),
    )
    .unwrap();
    std::fs::write(
        app.join("src/main.rnx"),
        "import { addNumbers } from \"probe\"\n\nfn Main(): Int {\n    let value = addNumbers(20, 22)\n    println!(value)\n    return 0\n}\n",
    )
    .unwrap();

    let rnx = env!("CARGO_BIN_EXE_rnx");
    let lock = Command::new(rnx)
        .arg("lock")
        .current_dir(&app)
        .env("RNX_RUST_LTO", "0")
        .output()
        .unwrap();
    assert!(lock.status.success(), "lock failed: {}", String::from_utf8_lossy(&lock.stderr));
    let build = Command::new(rnx)
        .arg("build")
        .current_dir(&app)
        .env("RNX_RUST_LTO", "0")
        .output()
        .unwrap();
    assert!(build.status.success(), "build failed: {}", String::from_utf8_lossy(&build.stderr));

    let bridge_root = app.join(".rnx-cache/rust-bridge");
    let bridge = std::fs::read_dir(&bridge_root)
        .unwrap()
        .filter_map(|entry| entry.ok().map(|entry| entry.path()))
        .find(|dir| dir.join("librnx_rust_bridge.so").is_file())
        .expect("staged rust bridge shared library");
    Some(Project {
        _guard: base,
        app,
        bridge,
    })
}

#[test]
fn jit_backends_call_the_staged_rust_bridge() {
    let Some(project) = make_project("rust-run-jit-bridge") else {
        return;
    };
    let bridge_source = std::fs::read_to_string(project.bridge.join("src/lib.rs")).unwrap();
    assert!(
        bridge_source.contains("pub unsafe extern \"C\" fn rnx_probe_add_numbers"),
        "{bridge_source}"
    );

    for backend in ["cranelift", "llvm"] {
        let output = Command::new(env!("CARGO_BIN_EXE_rnx"))
            .args(["run", "--backend", backend])
            .arg(project.app.join("src/main.rnx"))
            .current_dir(&project.app)
            .env("NO_COLOR", "1")
            .output()
            .unwrap();
        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(output.status.success(), "{backend} run failed: {stderr}{stdout}");
        assert_eq!(stdout.trim(), "42", "{backend} stdout mismatch: {stdout}");
    }
}
