#![cfg(all(unix, target_os = "linux"))]

#[path = "../../testkit/scratch.rs"]
mod scratch;

use std::process::Command;

#[test]
fn real_parley_builder_constructs_and_runs() {
    let base = scratch::dir("rust-dep-parley-builder");
    let app = base.join("app");
    std::fs::create_dir_all(app.join("src")).unwrap();
    std::fs::write(
        app.join("Project.config"),
        "export default {\n    project: { name: \"builder-app\", version: \"0.1.0\" },\n    entries: { main: \"src/main.rnx\" },\n    permissions: [\"term:write\", \"unsafe:ffi\", \"unsafe:raw_memory\"],\n    dependencies: { parley: { rust: \"0.12\" } }\n}\n",
    )
    .unwrap();
    std::fs::write(
        app.join("src/main.rnx"),
        "import { LayoutContext } from \"parley/LayoutContext\"\n\nfn Main(): Int {\n    let ctx = new LayoutContext()\n    return 0\n}\n",
    )
    .unwrap();

    let rnx = env!("CARGO_BIN_EXE_rnx");
    let lock = Command::new(rnx).arg("lock").current_dir(&app).output().unwrap();
    assert!(lock.status.success(), "{}", String::from_utf8_lossy(&lock.stderr));

    let wrapper = std::fs::read_to_string(app.join(".rnx-cache/rust-bridge/wrappers/LayoutContext.rnx")).unwrap();
    assert!(wrapper.contains("export class LayoutContext {"), "{}", &wrapper[..wrapper.len().min(600)]);
    assert!(wrapper.contains("init() {"));
    assert!(wrapper.contains("static fn wrap(handle: Int): LayoutContext {"));
    assert!(!wrapper.contains("pub enum Float {"), "generated type must not shadow builtin Float");

    let build = Command::new(rnx).arg("build").current_dir(&app).output().unwrap();
    assert!(
        build.status.success(),
        "build failed: {}",
        String::from_utf8_lossy(&build.stderr)
    );
    let exe = app.join(".rnx-cache/build/release/builder-app");
    let output = Command::new(&exe).output().unwrap();
    assert_eq!(output.status.code(), Some(0), "{}", String::from_utf8_lossy(&output.stderr));
}
