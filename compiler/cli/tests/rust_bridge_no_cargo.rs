#![cfg(all(unix, target_os = "linux"))]

#[path = "../../testkit/scratch.rs"]
mod scratch;

use frontend::rustdep::oci_bridge::{
    BridgeMarker, TITLES, TITLE_METADATA,
};
use std::path::{Path, PathBuf};
use std::process::Command;

fn rnx() -> String {
    env!("CARGO_BIN_EXE_rnx").to_string()
}

fn run(command: &str, args: &[&str], dir: &Path) -> bool {
    Command::new(command)
        .args(args)
        .current_dir(dir)
        .output()
        .is_ok_and(|out| out.status.success())
}

fn project(tag: &str) -> (scratch::Scratch, PathBuf) {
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
        "/// Adds two numbers.\n#[no_mangle]\npub extern \"C\" fn add_numbers(a: i32, b: i32) -> i32 { a + b }\n",
    )
    .unwrap();
    assert!(run("git", &["init", "-q"], &crate_dir));
    assert!(run("git", &["add", "."], &crate_dir));
    let commit = [
        "-c", "user.email=test@example.invalid", "-c", "user.name=test", "commit", "-qm", "init",
    ];
    assert!(run("git", &commit, &crate_dir));
    let rev = Command::new("git")
        .args(["rev-parse", "HEAD"])
        .current_dir(&crate_dir)
        .output()
        .unwrap();
    let rev = String::from_utf8_lossy(&rev.stdout).trim().to_string();

    let app = base.join("app");
    std::fs::create_dir_all(app.join("src")).unwrap();
    std::fs::write(
        app.join("Project.config"),
        format!(
            "export default {{\n    project: {{ name: \"probe-app\", version: \"0.1.0\" }},\n    entries: {{ main: \"src/main.rnx\" }},\n    permissions: [\"term:write\", \"unsafe:ffi\", \"unsafe:raw_memory\"],\n    rustBridgeArtifacts: \"ghcr.io/org/rust-bridge\",\n    dependencies: {{ probe: {{ rust: {{ git: \"file://{}\", rev: \"{}\" }}, package: \"probe_dep\" }} }}\n}}\n",
            crate_dir.display(),
            rev
        ),
    )
    .unwrap();
    std::fs::write(
        app.join("src/main.rnx"),
        "import { addNumbers } from \"probe\"\n\nfn Main(): Int {\n    let value = addNumbers(20, 22)\n    println!(value)\n    return value\n}\n",
    )
    .unwrap();
    (base, app)
}

#[test]
fn warm_published_bridge_builds_without_cargo() {
    let (_guard, app) = project("bridge-nocargo");
    let lock = Command::new(rnx()).arg("lock").current_dir(&app).output().unwrap();
    assert!(lock.status.success(), "{}", String::from_utf8_lossy(&lock.stderr));

    let stage = Command::new(rnx())
        .args(["--no-color", "bridge", "stage", "--target", "x86_64-unknown-linux-gnu"])
        .current_dir(&app)
        .output()
        .unwrap();
    assert!(
        stage.status.success(),
        "{}",
        String::from_utf8_lossy(&stage.stderr)
    );

    let staged = app
        .join(".rnx-cache")
        .join("publish-bridge")
        .join("x86_64-unknown-linux-gnu")
        .join("rust-bridge");
    let metadata = frontend::rustdep::oci_bridge::BridgeMetadata::parse(
        &std::fs::read(staged.join(TITLE_METADATA)).unwrap(),
    )
    .unwrap();
    let digest = format!("sha256:{}", "ab".repeat(32));
    let deplock_path = app.join("Project.deplock");
    let deplock = std::fs::read_to_string(&deplock_path).unwrap();
    let patched = deplock.replacen(
        "rust: {",
        &format!("rust: {{\n        artifactDigest: \"{digest}\","),
        1,
    );
    assert_ne!(deplock, patched, "lockfile has no rust block");
    std::fs::write(&deplock_path, patched).unwrap();

    let bridge_root = app.join(".rnx-cache").join("rust-bridge");
    let candidate = std::fs::read_dir(&bridge_root)
        .unwrap()
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .find(|path| {
            path.join("librnx_rust_bridge.so").is_file()
                && path.join("wrapper-layout").is_file()
                && (path.join("librnx_rust_bridge.a").is_file()
                    || path.join("librnx_rust_bridge_internal.a").is_file())
        })
        .expect("staged bridge cache entry");
    for title in TITLES {
        std::fs::copy(staged.join(title), candidate.join(title)).unwrap();
    }
    BridgeMarker {
        metadata,
        repo: "ghcr.io/org/rust-bridge".to_string(),
        index_digest: digest,
    }
    .store(&app, candidate.file_name().unwrap().to_str().unwrap())
    .unwrap();

    let fake_bin = app.join("fake-bin");
    std::fs::create_dir_all(&fake_bin).unwrap();
    for name in ["cargo", "rustc"] {
        let path = fake_bin.join(name);
        std::fs::write(&path, "#!/bin/sh\nexit 1\n").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
    }
    let real_path = std::env::var_os("PATH").unwrap_or_default();
    let mut stripped = std::env::split_paths(fake_bin.as_os_str()).collect::<Vec<_>>();
    stripped.extend(std::env::split_paths(&real_path));
    let blocked_path = std::env::join_paths(stripped).unwrap();

    let build = Command::new(rnx())
        .arg("build")
        .current_dir(&app)
        .env("PATH", blocked_path)
        .output()
        .unwrap();
    assert!(
        build.status.success(),
        "build failed with cargo/rustc blocked: {}",
        String::from_utf8_lossy(&build.stderr)
    );
    let exe = app.join(".rnx-cache/build/release/probe-app");
    let output = Command::new(&exe).output().unwrap();
    assert_eq!(output.status.code(), Some(42));
}
