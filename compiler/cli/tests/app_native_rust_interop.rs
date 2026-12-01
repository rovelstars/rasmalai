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

fn package() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/app-native")
}

fn rnx(dir: &Path, args: &[&str]) -> std::process::Output {
    let mut command = Command::new(env!("CARGO_BIN_EXE_rnx"));
    command.args(args).current_dir(dir).env("NO_COLOR", "1").env("RNX_VENDOR_DIR", vendor());
    command.output().unwrap()
}

fn bridge_source(dir: &Path) -> String {
    let root = dir.join(".rnx-cache/rust-bridge");
    let mut paths: Vec<PathBuf> = std::fs::read_dir(root)
        .unwrap()
        .filter_map(|entry| entry.ok().map(|entry| entry.path().join("src/lib.rs")))
        .filter(|path| path.is_file())
        .collect();
    paths.sort();
    assert!(!paths.is_empty(), "no generated bridge source");
    let mut out = String::new();
    for path in paths {
        out.push_str(&std::fs::read_to_string(path).unwrap());
    }
    out
}

#[test]
fn app_native_calls_taffy_and_parley_through_generated_wrappers() {
    let base = scratch::dir("app-native-rust-interop");
    let app = base.join("app");
    std::fs::create_dir_all(app.join("src")).unwrap();
    std::fs::copy(package().join("Project.config"), app.join("Project.config")).unwrap();
    std::fs::copy(package().join("src/main.rnx"), app.join("src/main.rnx")).unwrap();

    let manifest = std::fs::read_to_string(app.join("Project.config")).unwrap();
    assert!(manifest.contains("taffy: { rust: \"0.15\" }"));
    assert!(manifest.contains("parley: { rust: \"0.12\" }"));
    assert!(!manifest.contains("native:"), "the probe must not use C ABI wrappers");

    let lock = rnx(&app, &["lock"]);
    assert!(lock.status.success(), "{}", String::from_utf8_lossy(&lock.stderr));

    let deplock = std::fs::read_to_string(app.join("Project.deplock")).unwrap();
    assert!(!deplock.to_ascii_lowercase().contains("cabi"), "no *_cabi crate may be locked");

    let cluster = app.join(".rnx-cache/rust-bridge/wrappers/layout/ClusterPath.rnx");
    let margins = app.join(".rnx-cache/rust-bridge/wrappers/tree/CollapsibleMarginSet.rnx");
    assert!(cluster.is_file(), "missing parley ClusterPath wrapper");
    assert!(margins.is_file(), "missing taffy CollapsibleMarginSet wrapper");
    let cluster = std::fs::read_to_string(cluster).unwrap();
    let margins = std::fs::read_to_string(margins).unwrap();
    assert!(cluster.contains("fn rnx_parley_layout_ClusterPath_new("));
    assert!(cluster.contains("fn rnx_parley_layout_ClusterPath_line_index("));
    assert!(margins.contains("fn rnx_taffy_tree_CollapsibleMarginSet_from_margin("));
    assert!(margins.contains("fn rnx_taffy_tree_CollapsibleMarginSet_collapse_with_margin("));
    assert!(margins.contains("fn rnx_taffy_tree_CollapsibleMarginSet_resolve("));

    let build = rnx(&app, &["build"]);
    assert!(build.status.success(), "{}", String::from_utf8_lossy(&build.stderr));

    let bridge = bridge_source(&app);
    for call in [
        "crate::parley::layout::ClusterPath::new(",
        "crate::parley::layout::ClusterPath::line_index(",
        "crate::taffy::tree::CollapsibleMarginSet::from_margin(",
        "crate::taffy::tree::CollapsibleMarginSet::collapse_with_margin(",
        "crate::taffy::tree::CollapsibleMarginSet::resolve(",
    ] {
        assert!(bridge.contains(call), "bridge does not call `{call}`");
    }

    let exe = app.join(".rnx-cache/build/release/_std_app-native");
    assert!(exe.is_file(), "missing release executable at {}", exe.display());
    let output = Command::new(&exe).output().unwrap();
    assert_eq!(output.status.code(), Some(0), "{}", String::from_utf8_lossy(&output.stderr));
    assert_eq!(String::from_utf8_lossy(&output.stdout).trim(), "app-native interop ok");
}
