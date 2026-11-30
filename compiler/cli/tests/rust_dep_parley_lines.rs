#![cfg(all(unix, target_os = "linux"))]

#[path = "../../testkit/scratch.rs"]
mod scratch;

use std::process::Command;

#[test]
fn parley_line_metrics_ranges_iterators_and_break_next_flow_through_generated_wrappers() {
    let base = scratch::dir("rust-dep-parley-lines");
    let app = base.join("app");
    std::fs::create_dir_all(app.join("src")).unwrap();
    std::fs::write(
        app.join("Project.config"),
        "export default {\n    project: { name: \"parley-lines\", version: \"0.1.0\" },\n    entries: { main: \"src/main.rnx\" },\n    permissions: [\"term:write\", \"unsafe:ffi\", \"unsafe:raw_memory\"],\n    dependencies: {\n        parley: { rust: \"0.12\" },\n        fontconfig: { native: \"fontconfig\", system: true }\n    }\n}\n",
    )
    .unwrap();
    std::fs::write(
        app.join("src/main.rnx"),
        r#"import { FontContext, LayoutContext } from "parley"

fn Main(): Int {
    let fcx = new FontContext()
    let cx = new LayoutContext()
    let builder = cx.rangedBuilder(fcx, "Hello world\nsecond line", 16.0, true)
    let layout = builder.build("Hello world\nsecond line")
    layout.breakAllLines(null)
    let lines = layout.lines()
    println!("lines:", lines.length)
    if lines.length != 2 { return 1 }
    let first = lines[0]
    let metrics = first.metrics()
    println!("metrics:", metrics.line_height, metrics.baseline)
    if metrics.line_height <= 0.0 { return 2 }
    if metrics.baseline <= 0.0 { return 3 }
    let range = first.textRange()
    println!("range:", range.start, range.end)
    if range.end <= range.start { return 4 }
    let runs = first.runs()
    println!("runs:", runs.length)
    if runs.length < 1 { return 5 }
    let items = first.items()
    println!("items:", items.length)
    if items.length < 1 { return 6 }
    let breaker = layout.breakLines()
    let broken = breaker.breakNext()
    if broken == null { return 7 }
    let keep = cx.rangedBuilder(fcx, "x", 1.0, true)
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
    for expected in [
        "fn lines(): Array<Line>",
        "fn items(): Array<Int>",
        "fn runs(): Array<Run>",
        "fn metrics(): LineMetrics",
        "fn textRange(): RangeUsize",
        "fn breakNext(): YieldData?",
    ] {
        assert!(source.contains(expected), "missing `{expected}` in {}", &source[..source.len().min(1600)]);
    }
    let unsupported = std::fs::read_to_string(app.join(".rnx-cache/rust-bridge/wrappers/parley.unsupported.md")).unwrap();
    for blocked in ["Line::metrics", "Line::text_range", "Layout::lines", "Line::runs", "Line::items", "break_next"] {
        assert!(!unsupported.contains(blocked), "still unsupported: `{blocked}` in {unsupported}");
    }

    let build = Command::new(rnx).arg("build").current_dir(&app).output().unwrap();
    assert!(build.status.success(), "build failed: {}", String::from_utf8_lossy(&build.stderr));
    let exe = app.join(".rnx-cache/build/release/parley-lines");
    let output = Command::new(&exe).output().unwrap();
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert_eq!(
        output.status.code(),
        Some(0),
        "status: {:?}\nstdout: {stdout}\nstderr: {}",
        output.status,
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(stdout.contains("lines: 2"), "{stdout}");
    assert!(stdout.contains("metrics:"), "{stdout}");
    assert!(stdout.contains("range:"), "{stdout}");
    assert!(stdout.contains("runs: 1"), "{stdout}");
    assert!(stdout.contains("items: 1"), "{stdout}");
}
