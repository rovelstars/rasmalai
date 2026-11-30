#![cfg(all(unix, target_os = "linux"))]

#[path = "../../testkit/scratch.rs"]
mod scratch;

use std::process::Command;

#[test]
fn parley_style_properties_flow_through_generated_builder() {
    let base = scratch::dir("rust-dep-parley-style");
    let app = base.join("app");
    std::fs::create_dir_all(app.join("src")).unwrap();
    std::fs::write(
        app.join("Project.config"),
        "export default {\n    project: { name: \"parley-style\", version: \"0.1.0\" },\n    entries: { main: \"src/main.rnx\" },\n    permissions: [\"term:write\", \"unsafe:ffi\", \"unsafe:raw_memory\"],\n    dependencies: {\n        parley: { rust: \"0.12\" },\n        fontconfig: { native: \"fontconfig\", system: true }\n    }\n}\n",
    )
    .unwrap();
    std::fs::write(
        app.join("src/main.rnx"),
        r#"import { FontContext, LayoutContext, StyleProperty, FontStyleValue } from "parley"

fn measure(cx: LayoutContext, fcx: FontContext, size: Float, italic: Bool): Float {
    let builder = cx.rangedBuilder(fcx, "Hello world", 1.0, true)
    builder.pushDefault(StyleProperty.FontSize(size))
    if italic { builder.pushDefault(StyleProperty.FontStyle(FontStyleValue.Italic)) }
    let layout = builder.build("Hello world")
    layout.breakAllLines(null)
    return layout.width()
}

fn Main(): Int {
    let fcx = new FontContext()
    let cx = new LayoutContext()
    let base = measure(cx, fcx, 16.0, false)
    let big = measure(cx, fcx, 32.0, false)
    let ital = measure(cx, fcx, 16.0, true)
    println!("widths:", base, big, ital)
    if base <= 0.0 { return 1 }
    if big <= base { return 2 }
    if ital == base { return 3 }
    return 0
}
"#,
    )
    .unwrap();

    let rnx = env!("CARGO_BIN_EXE_rnx");
    let lock = Command::new(rnx).arg("lock").current_dir(&app).output().unwrap();
    assert!(lock.status.success(), "{}", String::from_utf8_lossy(&lock.stderr));

    let wrappers = app.join(".rnx-cache/rust-bridge/wrappers/parley.rnx");
    let source = std::fs::read_to_string(&wrappers).unwrap();
    assert!(source.contains("fn pushDefault(property: StyleProperty): Void {"), "{}", &source[..source.len().min(1200)]);
    assert!(source.contains("pub enum StyleProperty {"), "{}", &source[..source.len().min(1200)]);
    assert!(source.contains("FontSize(Float)"), "{}", &source[..source.len().min(1200)]);
    assert!(source.contains("FontStyle(FontStyleValue)"), "{}", &source[..source.len().min(1200)]);
    assert!(source.contains("pub enum FontFamilyValue {"), "{}", &source[..source.len().min(1200)]);
    assert!(source.contains("FontWeight(Int)"), "{}", &source[..source.len().min(1200)]);
    assert!(source.contains("FontFamily(String)"), "{}", &source[..source.len().min(1200)]);

    let unsupported = std::fs::read_to_string(app.join(".rnx-cache/rust-bridge/wrappers/parley.unsupported.md")).unwrap();
    assert!(!unsupported.contains("impl RangeBounds has no concrete type binding"), "{}", &unsupported[..unsupported.len().min(2400)]);
    assert!(source.contains("fn push(property: StyleProperty, range: RangeUsize): Void {"), "{}", &source[..source.len().min(2400)]);
    assert!(unsupported.contains("FontFamily::List"), "{}", &unsupported[..unsupported.len().min(2400)]);

    let build = Command::new(rnx).arg("build").current_dir(&app).output().unwrap();
    assert!(build.status.success(), "build failed: {}", String::from_utf8_lossy(&build.stderr));
    let exe = app.join(".rnx-cache/build/release/parley-style");
    let output = Command::new(&exe).output().unwrap();
    assert_eq!(
        output.status.code(),
        Some(0),
        "status: {:?}\nstderr: {}",
        output.status,
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("widths:"), "{stdout}");
}
