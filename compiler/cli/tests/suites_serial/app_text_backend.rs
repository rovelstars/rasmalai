use crate::scratch;
use std::path::{Path, PathBuf};
use std::process::Command;

fn vendor() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(|path| path.parent())
        .map(|path| path.join("compiler/stdlib/src"))
        .expect("repo stdlib")
}

fn native_libs() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(|path| path.parent())
        .map(|path| path.join(".rnx-cache/wrappers"))
        .expect("repo wrappers")
}

fn rnx(dir: &Path, args: &[&str], libs: &Path) -> std::process::Output {
    Command::new(env!("CARGO_BIN_EXE_rnx"))
        .args(args)
        .current_dir(dir)
        .env("NO_COLOR", "1")
        .env("RNX_VENDOR_DIR", vendor())
        .env("PKG_CONFIG_PATH", libs)
        .env("LD_LIBRARY_PATH", libs)
        .env("LIBRARY_PATH", libs)
        .output()
        .unwrap()
}

const MAIN: &str = r#"import { App, Driver, measureText } from "@std/app"
import { Build, Node } from "@std/ui"

fn Main(): Int {
    let one = measureText("Hello world", 16.0)
    let two = measureText("Hello world Hello world", 16.0)
    println!("measure:", one, two)
    if one <= 0.0 { return 1 }
    if two <= one { return 2 }
    let app = App.launch("app text", 240, 120, (b: Build): Node => {
        b.animate(false)
        return b.text("Hello world")
    })
    let ital = app.measureStyledText("Hello world", 16.0, 400, true, 0.0)
    println!("italic:", ital)
    if ital <= 0.0 { return 3 }
    let bold = app.measureStyledText("Hello world", 16.0, 700, false, 0.0)
    println!("bold:", bold)
    if bold <= 0.0 { return 6 }
    let frame = app.frame()
    let records = frame.records()
    println!("frame records:", records)
    if records <= 0 { return 4 }
    let driver = Driver.on(app)
    if !driver.exists("text", "Hello world") { return 5 }
    println!("app text backend ok")
    return 0
}
"#;



#[test]
fn app_uses_generated_parley_for_text_backend() {
    let libs = native_libs();
    let package = vendor().join("app");
    let manifest = std::fs::read_to_string(package.join("Project.config")).unwrap();
    assert!(manifest.contains("name: \"@std/app\""), "{manifest}");
    assert!(manifest.contains("parley: { rust: \"0.12\" }"), "{manifest}");
    assert!(!manifest.contains("monomorphs"), "monomorphs must be inferred, not declared");
    assert!(manifest.contains("fontconfig: { native:"), "missing native dep fontconfig");
    assert!(!manifest.contains("host_rust:"), "host_rust path source still declared");
    assert!(!package.join("wrappers/host_rust").exists(), "wrappers/host_rust still present");
    assert!(manifest.contains("winit: { rust: \"0.30\""), "missing upstream winit dep");
    assert!(!manifest.contains("host_cabi:"), "the host still declares host_cabi as native");
    assert!(manifest.contains("vello_cpu: { rust: \"0.4\" }"), "missing vello_cpu Rust dep declaration");
    assert!(!manifest.contains("opaque"), "@std/app Project.config must stay metadata-only; harvests live in src/shims.rnx");
    let shims = std::fs::read_to_string(package.join("src/shims.rnx")).unwrap();
    assert!(shims.contains("from rust \"vello_cpu::kurbo\""), "shims.rnx is missing the vello_cpu harvest");
    assert!(shims.contains("RoundedRect.toPath"), "shims.rnx is missing the RoundedRect.toPath harvest");
    assert!(!manifest.contains("cpu: { rust: { path:"), "the CPU path source is still declared");
    assert!(!manifest.contains("cpu_cabi:"), "the CPU backend still declares cpu_cabi as native");
    assert!(!manifest.contains("parley_cabi:"), "the text backend still declares parley_cabi");

    let source = std::fs::read_to_string(package.join("lib.rnx")).unwrap();
    for native_call in ["parleyMeasure(", "parleyLayout(", "parleyGraphemeNext(", "parleyGraphemePrev("] {
        assert!(!source.contains(native_call), "text backend still calls {native_call}");
    }
    for generated in [
        "graphemeNext(",
        "graphemePrev(",
        "pushDefault(StyleProperty.FontSize",
        "lines()",
        "metrics()",
        "textRange()",
        "StyleProperty.FontWeight(",
        "StyleProperty.FontFamily(",
        "builder.push(",
    ] {
        assert!(source.contains(generated), "text backend is missing {generated}");
    }
    assert!(!source.contains("from native \"parley_cabi\""), "text backend still imports parley_cabi");
    assert!(
        source.contains("import { fn __rnx_dev_tick(): Int as devTick } from runtime \"dev\""),
        "the dev runtime import was not restored"
    );
    assert!(!source.contains("fn devTick(): Int {\n    return 0\n}"), "the devTick stub is still present");

    let base = scratch::dir("app-text-backend");
    let app = base.join("consumer");
    std::fs::create_dir_all(&app).unwrap();
    std::fs::write(
        app.join("Project.config"),
        "export default {\n    project: { name: \"app-text-backend-consumer\", version: \"0.1.0\" },\n    entries: { main: \"main.rnx\" },\n    permissions: [\"term:write\", \"c-ffi:*\", \"raw-pointers\"]\n}\n",
    )
    .unwrap();
    std::fs::write(app.join("main.rnx"), MAIN).unwrap();

    let lock = rnx(&app, &["lock"], &libs);
    assert!(lock.status.success(), "{}", String::from_utf8_lossy(&lock.stderr));
    let lock_text = std::fs::read_to_string(app.join("Project.deplock")).unwrap();
    assert!(lock_text.contains("parley"), "imported rust dep is absent from lock:\n{lock_text}");

    let wrapper = std::fs::read_to_string(app.join(".rnx-cache/rust-bridge/wrappers/parley.rnx")).unwrap();
    for expected in [
        "fn pushDefault(property: StyleProperty): Void {",
        "fn push(property: StyleProperty, range: RangeUsize): Void {",
        "FontWeight(Int)",
        "FontFamily(String)",
        "export fn graphemeNext(text: String, at: Int): Int {",
        "export fn graphemePrev(text: String, at: Int): Int {",
        "fn lines(): Array<Line> {",
        "fn metrics(): LineMetrics {",
        "fn textRange(): RangeUsize {",
    ] {
        assert!(wrapper.contains(expected), "missing `{expected}` in generated wrapper");
    }

    let build = rnx(&app, &["build"], &libs);
    assert!(build.status.success(), "{}", String::from_utf8_lossy(&build.stderr));

    let mut bridge_sources: Vec<String> = Vec::new();
    for entry in std::fs::read_dir(app.join(".rnx-cache/rust-bridge")).unwrap().flatten() {
        let path = entry.path().join("src/lib.rs");
        if let Ok(source) = std::fs::read_to_string(path) {
            if source.contains("crate::parley::") {
                bridge_sources.push(source);
            }
        }
    }
    let bridge = bridge_sources.join("\n");
    for call in [
        "crate::parley::RangedBuilder::<'static, i32>::push_default(",
        "crate::parley::layout::Layout::<i32>::lines(",
        "crate::parley::layout::Line::<'static, i32>::metrics(",
        "crate::parley::layout::Line::<'static, i32>::text_range(",
        "grapheme_indices(true)",
    ] {
        assert!(bridge.contains(call), "bridge does not call `{call}`");
    }

    let exe = app.join(".rnx-cache/build/release/app-text-backend-consumer");
    let output = Command::new(&exe)
        .current_dir(&app)
        .env("LD_LIBRARY_PATH", &libs)
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert_eq!(output.status.code(), Some(0), "stdout: {stdout}\nstderr: {}", String::from_utf8_lossy(&output.stderr));
    assert!(stdout.contains("app text backend ok"), "{stdout}");
    assert!(stdout.contains("frame records:"), "{stdout}");
    assert!(stdout.contains("italic:"), "{stdout}");
    assert!(stdout.contains("bold:"), "{stdout}");
}
