#![cfg(all(unix, target_os = "linux"))]

#[path = "../../testkit/scratch.rs"]
mod scratch;

use std::process::Command;

#[test]
fn ranged_styles_set_weight_and_family_on_a_subrange() {
    let base = scratch::dir("rust-dep-style-ranges");
    let app = base.join("app");
    std::fs::create_dir_all(app.join("src")).unwrap();
    std::fs::write(
        app.join("Project.config"),
        "export default {\n    project: { name: \"parley-ranges\", version: \"0.1.0\" },\n    entries: { main: \"src/main.rnx\" },\n    permissions: [\"term:write\", \"unsafe:ffi\", \"unsafe:raw_memory\"],\n    dependencies: {\n        parley: { rust: \"0.12\" },\n        fontconfig: { native: \"fontconfig\", system: true }\n    }\n}\n",
    )
    .unwrap();
    std::fs::write(
        app.join("src/main.rnx"),
        r#"import { FontContext, LayoutContext, StyleProperty, RangeUsize } from "parley"

fn text(): String {
    return "Hello world"
}

fn measure(cx: LayoutContext, fcx: FontContext, weight: Int, family: String, sub: Bool): Float {
    let source = text()
    let builder = cx.rangedBuilder(fcx, source, 1.0, true)
    builder.pushDefault(StyleProperty.FontSize(20.0))
    if sub {
        builder.push(StyleProperty.FontWeight(weight), RangeUsize(0, 5))
        builder.push(StyleProperty.FontFamily(family), RangeUsize(0, 5))
    }
    let layout = builder.build(source)
    layout.breakAllLines(300.0)
    return layout.width()
}

fn Main(): Int {
    let fcx = new FontContext()
    let cx = new LayoutContext()
    let plain = measure(cx, fcx, 400, "sans-serif", false)
    let bold = measure(cx, fcx, 700, "sans-serif", true)
    let mono = measure(cx, fcx, 400, "monospace", true)
    println!("widths:", plain, bold, mono)
    if plain <= 0.0 { return 1 }
    if bold == plain { return 2 }
    if mono == bold { return 3 }
    return 0
}
"#,
    )
    .unwrap();

    let rnx = env!("CARGO_BIN_EXE_rnx");
    let lock = Command::new(rnx).arg("lock").current_dir(&app).output().unwrap();
    assert!(lock.status.success(), "{}", String::from_utf8_lossy(&lock.stderr));

    let wrapper = std::fs::read_to_string(app.join(".rnx-cache/rust-bridge/wrappers/parley.rnx")).unwrap();
    for expected in [
        "fn push(property: StyleProperty, range: RangeUsize): Void {",
        "pub struct RangeUsize {",
        "FontWeight(Int)",
        "FontFamily(String)",
        "Underline(Int)",
        "Strikethrough(Int)",
    ] {
        assert!(wrapper.contains(expected), "missing `{expected}` in generated wrapper");
    }
    let unsupported = std::fs::read_to_string(app.join(".rnx-cache/rust-bridge/wrappers/parley.unsupported.md")).unwrap();
    assert!(!unsupported.contains("impl RangeBounds has no concrete type binding"), "{unsupported}");

    let build = Command::new(rnx).arg("build").current_dir(&app).output().unwrap();
    assert!(build.status.success(), "build failed: {}", String::from_utf8_lossy(&build.stderr));

    let mut bridge_sources: Vec<String> = Vec::new();
    for entry in std::fs::read_dir(app.join(".rnx-cache/rust-bridge")).unwrap().flatten() {
        let path = entry.path().join("src/lib.rs");
        if let Ok(source) = std::fs::read_to_string(path)
            && source.contains("crate::parley::")
        {
            bridge_sources.push(source);
        }
    }
    let bridge = bridge_sources.join("\n");
    assert!(bridge.contains("std::ops::Range::<usize> { start:"), "no ranged push in bridge");
    assert!(bridge.contains("crate::parley::style::FontWeight::new("), "no weight conversion in bridge");
    assert!(bridge.contains("crate::parley::style::FontFamily::Source(std::borrow::Cow::Owned("), "no family conversion in bridge");

    let exe = app.join(".rnx-cache/build/release/parley-ranges");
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
