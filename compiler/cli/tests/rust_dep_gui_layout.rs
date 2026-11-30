#![cfg(all(unix, target_os = "linux"))]

#[path = "../../testkit/scratch.rs"]
mod scratch;

use std::process::Command;

fn build_and_run(app: &std::path::Path, name: &str) -> std::process::Output {
    let rnx = env!("CARGO_BIN_EXE_rnx");
    let lock = Command::new(rnx).arg("lock").current_dir(app).output().unwrap();
    assert!(lock.status.success(), "{}", String::from_utf8_lossy(&lock.stderr));
    let build = Command::new(rnx).arg("build").current_dir(app).output().unwrap();
    assert!(
        build.status.success(),
        "build failed: {}",
        String::from_utf8_lossy(&build.stderr)
    );
    let exe = app.join(format!(".rnx-cache/build/release/{name}"));
    Command::new(exe).output().unwrap()
}

#[test]
fn parley_layout_from_text_reports_width_and_line_count() {
    let base = scratch::dir("rust-dep-parley-layout");
    let app = base.join("app");
    std::fs::create_dir_all(app.join("src")).unwrap();
    std::fs::write(
        app.join("Project.config"),
        "export default {\n    project: { name: \"parley-layout\", version: \"0.1.0\" },\n    entries: { main: \"src/main.rnx\" },\n    permissions: [\"term:write\", \"unsafe:ffi\", \"unsafe:raw_memory\"],\n    dependencies: {\n        parley: { rust: \"0.12\" },\n        fontconfig: { native: \"fontconfig\", system: true }\n    }\n}\n",
    )
    .unwrap();
    std::fs::write(
        app.join("src/main.rnx"),
        "import { FontContext, LayoutContext } from \"parley\"\n\n\
         fn Main(): Int {\n\
             let fcx = new FontContext()\n\
             let cx = new LayoutContext()\n\
             let builder = cx.rangedBuilder(fcx, \"Hello world\", 16.0, true)\n\
             let layout = builder.build(\"Hello world\")\n\
             layout.breakAllLines(null)\n\
             let width = layout.width()\n\
             let lines = layout.len()\n\
             let keep = cx.rangedBuilder(fcx, \"x\", 1.0, true)\n\
             if width <= 0.0 || lines != 1 { return 1 }\n\
             return 0\n\
         }\n",
    )
    .unwrap();

    let wrappers = app.join(".rnx-cache/rust-bridge/wrappers/parley.rnx");
    let rnx = env!("CARGO_BIN_EXE_rnx");
    let lock = Command::new(rnx).arg("lock").current_dir(&app).output().unwrap();
    assert!(lock.status.success(), "{}", String::from_utf8_lossy(&lock.stderr));
    let source = std::fs::read_to_string(wrappers).unwrap();
    assert!(source.contains("fn rangedBuilder(fcx: FontContext, text: String, scale: Float, quantize: Bool): RangedBuilder {"), "{}", &source[..source.len().min(2000)]);
    assert!(source.contains("fn build(text: String): Layout {"), "{}", &source[..source.len().min(2000)]);
    assert!(source.contains("fn breakAllLines(max_advance: Float?): Void {"), "{}", &source[..source.len().min(2000)]);
    assert!(source.contains("fn width(): Float {"), "{}", &source[..source.len().min(2000)]);

    let output = build_and_run(&app, "parley-layout");
    assert_eq!(
        output.status.code(),
        Some(0),
        "status: {:?}\nstderr: {}",
        output.status,
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn parley_break_next_lowers_all_yield_data_variants() {
    let base = scratch::dir("rust-dep-parley-break-next");
    let app = base.join("app");
    std::fs::create_dir_all(app.join("src")).unwrap();
    std::fs::write(
        app.join("Project.config"),
        "export default {\n    project: { name: \"parley-break-next\", version: \"0.1.0\" },\n    entries: { main: \"src/main.rnx\" },\n    permissions: [\"term:write\", \"unsafe:ffi\", \"unsafe:raw_memory\"],\n    dependencies: {\n        parley: { rust: \"0.12\" },\n        fontconfig: { native: \"fontconfig\", system: true }\n    }\n}\n",
    )
    .unwrap();
    std::fs::write(
        app.join("src/main.rnx"),
        "import { FontContext, LayoutContext } from \"parley\"\n\n\
         fn Main(): Int {\n\
             let fcx = new FontContext()\n\
             let cx = new LayoutContext()\n\
             let builder = cx.rangedBuilder(fcx, \"Hello world\", 16.0, true)\n\
             let layout = builder.build(\"Hello world\")\n\
             layout.breakAllLines(null)\n\
             let lines = layout.breakLines()\n\
             let first = lines.breakNextWithLength(10)\n\
             if first == null { return 1 }\n\
             let keep = cx.rangedBuilder(fcx, \"x\", 1.0, true)\n\
             return 0\n\
         }\n",
    )
    .unwrap();

    let rnx = env!("CARGO_BIN_EXE_rnx");
    let lock = Command::new(rnx).arg("lock").current_dir(&app).output().unwrap();
    assert!(lock.status.success(), "{}", String::from_utf8_lossy(&lock.stderr));
    let source = std::fs::read_to_string(app.join(".rnx-cache/rust-bridge/wrappers/parley.rnx")).unwrap();
    assert!(source.contains("fn breakNextWithLength(max_chars: Int): Int?"), "{}", &source[..source.len().min(2000)]);
    assert!(source.contains("fn breakNext(): YieldData?"), "{}", &source[..source.len().min(2000)]);
    assert!(source.contains("pub enum YieldData {"), "{}", &source[..source.len().min(2000)]);
    assert!(source.contains("YieldData.LineBreak("), "{}", &source[..source.len().min(2000)]);
    assert!(source.contains("pub struct BuildResult {"), "{}", &source[..source.len().min(2000)]);
    assert!(source.contains("fn build(): BuildResult {"), "{}", &source[..source.len().min(2000)]);
    let unsupported = std::fs::read_to_string(app.join(".rnx-cache/rust-bridge/wrappers/parley.unsupported.md")).unwrap();
    assert!(
        !unsupported.contains("YieldData::LineBreak"),
        "{}",
        &unsupported[..unsupported.len().min(2000)]
    );

    let output = build_and_run(&app, "parley-break-next");
    assert_eq!(
        output.status.code(),
        Some(0),
        "status: {:?}\nstderr: {}",
        output.status,
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn taffy_compute_layout_returns_node_size() {
    let base = scratch::dir("rust-dep-taffy-layout");
    let app = base.join("app");
    std::fs::create_dir_all(app.join("src")).unwrap();
    std::fs::write(
        app.join("Project.config"),
        "export default {\n    project: { name: \"taffy-layout\", version: \"0.1.0\" },\n    entries: { main: \"src/main.rnx\" },\n    permissions: [\"term:write\", \"unsafe:ffi\", \"unsafe:raw_memory\"],\n    dependencies: {\n        taffy: { rust: \"0.15\" }\n    }\n}\n",
    )
    .unwrap();
    std::fs::write(
        app.join("src/main.rnx"),
        "import { TaffyTree, Style, AvailableSpace, SizeAvailableSpace } from \"taffy\"\n\n\
         fn Main(): Int {\n\
             let tree = new TaffyTree()\n\
             let root = tree.newLeaf(Style.default_()).unwrap()\n\
             let child = tree.newLeaf(Style.default_()).unwrap()\n\
             tree.addChild(root, child)\n\
             let space = SizeAvailableSpace(AvailableSpace.Definite(100.0), AvailableSpace.Definite(50.0))\n\
             let computed = tree.computeLayout(root, space)\n\
             let box = tree.layout(root).unwrap()\n\
             let boxWidth = box.contentBoxWidth()\n\
             if !computed.isOk() { return 2 }\n\
             if tree.totalNodeCount() != 2 { return 3 }\n\
             if boxWidth < 0.0 { return 4 }\n\
             return 0\n\
         }\n",
    )
    .unwrap();

    let rnx = env!("CARGO_BIN_EXE_rnx");
    let lock = Command::new(rnx).arg("lock").current_dir(&app).output().unwrap();
    assert!(lock.status.success(), "{}", String::from_utf8_lossy(&lock.stderr));
    let source = std::fs::read_to_string(app.join(".rnx-cache/rust-bridge/wrappers/taffy.rnx")).unwrap();
    assert!(source.contains("fn newLeaf(layout: Style): Result<NodeId, TaffyError> {"), "{}", &source[..source.len().min(2000)]);
    assert!(source.contains("fn computeLayout(node: NodeId, available_space: SizeAvailableSpace): Result<Int, TaffyError> {"), "{}", &source[..source.len().min(2000)]);
    assert!(source.contains("fn layout(node: NodeId): Result<Layout, TaffyError> {"), "{}", &source[..source.len().min(2000)]);
    assert!(source.contains("pub struct SizeAvailableSpace {"), "{}", &source[..source.len().min(2000)]);

    let output = build_and_run(&app, "taffy-layout");
    assert_eq!(
        output.status.code(),
        Some(0),
        "status: {:?}\nstderr: {}",
        output.status,
        String::from_utf8_lossy(&output.stderr)
    );
}
