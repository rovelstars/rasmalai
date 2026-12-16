use crate::scratch;
use frontend::checksum::Sha256;
use frontend::rustdep::bridge_targets::BRIDGE_TARGETS;
use frontend::rustdep::oci_bridge::{BridgeMetadata, TITLES, TITLE_METADATA};
use std::collections::BTreeMap;
use std::path::Path;
use std::process::Command;

fn rnx() -> String {
    env!("CARGO_BIN_EXE_rnx").to_string()
}

fn stage(dir: &Path, target: &str) -> BridgeMetadata {
    let mut metadata = BridgeMetadata {
        bridge_abi: frontend::rustdep::graph::BRIDGE_ABI_VERSION,
        rnx_version: env!("CARGO_PKG_VERSION").to_string(),
        rustc_version: "1.100.1".to_string(),
        llvm_version: "23.1".to_string(),
        target: target.to_string(),
        profile: "Release".to_string(),
        lto: "Off".to_string(),
        native_trace: false,
        requests: vec!["itoa@registry+crates.io:1:default:block".to_string()],
        lock_digest: format!("sha256:{}", "11".repeat(32)),
        surface_digests: BTreeMap::new(),
        used_symbols: Vec::new(),
        native_libs: Vec::new(),
        layout_digest: format!("sha256:{}", "22".repeat(32)),
        upstream: format!("rust-bridge@sha256:{}", "33".repeat(32)),
        layer_digests: BTreeMap::new(),
    };
    let out = dir.join(".rnx-cache").join("publish-bridge").join(target).join("rust-bridge");
    std::fs::create_dir_all(&out).unwrap();
    for title in TITLES {
        if title == TITLE_METADATA {
            continue;
        }
        let bytes = format!("{target}/{title}").into_bytes();
        metadata.layer_digests.insert(
            title.to_string(),
            format!("sha256:{}", Sha256::hexdigest(&bytes)),
        );
        std::fs::write(out.join(title), bytes).unwrap();
    }
    std::fs::write(out.join(TITLE_METADATA), metadata.canonical_bytes()).unwrap();
    metadata
}

#[test]
fn publish_bridge_dry_run_writes_a_verifiable_index() {
    let dir = scratch::dir("bridge-publish-index");
    for target in BRIDGE_TARGETS {
        stage(&dir, target);
    }
    let publish = Command::new(rnx())
        .args([
            "--no-color",
            "publish",
            "bridge",
            "--repo",
            "127.0.0.1:1/org/bridge",
            "--dry-run",
        ])
        .current_dir(&dir)
        .output()
        .unwrap();
    assert!(
        publish.status.success(),
        "publish failed: {}",
        String::from_utf8_lossy(&publish.stderr)
    );
    let index = dir.join(".rnx-cache").join("publish-bridge").join("index");
    assert!(index.join("index.json").is_file());
    assert!(index.join("digest.txt").is_file());
    let verify = Command::new(rnx())
        .args(["--no-color", "publish", "bridge", "--verify-only"])
        .arg(&index)
        .current_dir(&dir)
        .output()
        .unwrap();
    assert!(
        verify.status.success(),
        "verify failed: {}",
        String::from_utf8_lossy(&verify.stderr)
    );
}

#[test]
fn lock_pin_bridge_writes_and_replaces_the_lockfile_digest() {
    let dir = scratch::dir("bridge-pin");
    let lock = dir.join("Project.deplock");
    std::fs::write(
        &lock,
        "project: { name: \"app\", version: \"0.1.0\" }\nrust: {\n    cargoLockDigest: \"sha256:aa\"\n}\n",
    )
    .unwrap();
    let first = format!("sha256:{}", "ab".repeat(32));
    let out = Command::new(rnx())
        .args(["--no-color", "lock", "--pin-bridge", &first])
        .current_dir(&dir)
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    assert!(std::fs::read_to_string(&lock).unwrap().contains(&first));
    let second = format!("sha256:{}", "cd".repeat(32));
    let out = Command::new(rnx())
        .args(["--no-color", "lock", "--pin-bridge", &second])
        .current_dir(&dir)
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    let text = std::fs::read_to_string(&lock).unwrap();
    assert!(text.contains(&second) && !text.contains(&first));
    let out = Command::new(rnx())
        .args(["--no-color", "lock", "--pin-bridge", "latest"])
        .current_dir(&dir)
        .output()
        .unwrap();
    assert!(!out.status.success());
}

#[test]
fn publish_bridge_rejects_a_partial_matrix() {
    let dir = scratch::dir("bridge-publish-partial");
    for target in &BRIDGE_TARGETS[..2] {
        stage(&dir, target);
    }
    let publish = Command::new(rnx())
        .args([
            "--no-color",
            "publish",
            "bridge",
            "--repo",
            "127.0.0.1:1/org/bridge",
            "--dry-run",
        ])
        .current_dir(&dir)
        .output()
        .unwrap();
    assert!(!publish.status.success());
    let stderr = String::from_utf8_lossy(&publish.stderr);
    assert!(stderr.contains("Project.deplock"), "{stderr}");
}
