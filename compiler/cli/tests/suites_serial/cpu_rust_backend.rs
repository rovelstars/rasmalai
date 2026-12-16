fn repo() -> std::path::PathBuf {
    std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(|path| path.parent())
        .map(|path| path.to_path_buf())
        .expect("repository root")
}

fn vendor() -> std::path::PathBuf {
    repo().join("compiler/stdlib/src")
}

#[test]
fn app_renders_on_cpu_without_a_rust_wrapper() {
    let app = vendor().join("app");
    let manifest = std::fs::read_to_string(app.join("Project.config")).unwrap();
    assert!(!manifest.contains("cpu: { rust: { path:"), "the CPU path source is still declared");
    assert!(!manifest.contains("cpu_cabi:"), "the CPU backend still declares cpu_cabi as native");
    assert!(manifest.contains("shims: \"src/shims.rnx\""), "the rust bridge shims are not declared");

    let shims = std::fs::read_to_string(app.join("src/shims.rnx")).unwrap();
    assert!(shims.contains("vello_cpu::kurbo"), "vello constructors are not declared");
    assert!(shims.contains("Rect.new"), "vello Rect constructor is not declared");
    assert!(shims.contains("RoundedRect.toPath"), "vello RoundedRect method is not declared");

    let source = std::fs::read_to_string(app.join("lib.rnx")).unwrap();
    assert!(!source.contains("from \"cpu\""), "the CPU wrapper is still imported");
    assert!(source.contains("renderCpuNative("), "the native CPU renderer is missing");
    assert!(!app.join("wrappers/cpu").exists(), "the CPU wrapper directory still exists");
}
