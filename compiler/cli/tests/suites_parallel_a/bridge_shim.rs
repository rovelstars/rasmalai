use std::path::Path;
use std::process::{Command, Output};

fn rnx() -> String {
    env!("CARGO_BIN_EXE_rnx").to_string()
}

fn run(args: &[&str], dir: &Path) -> Output {
    Command::new(rnx())
        .args(args)
        .current_dir(dir)
        .env("NO_COLOR", "1")
        .output()
        .unwrap()
}

fn project(dir: &Path, shim_src: &str) {
    std::fs::create_dir_all(dir.join("src")).unwrap();
    std::fs::write(
        dir.join("Project.config"),
        "export default {\n    project: { name: \"app\", version: \"0.1.0\" },\n    shims: \"src/shims.rnx\",\n    dependencies: { vello_cpu: { rust: \"0.4\" } }\n}\n",
    )
    .unwrap();
    std::fs::write(dir.join("src/shims.rnx"), shim_src).unwrap();
    std::fs::write(dir.join("src/main.rnx"), "fn Main(): Int {\n return 0;\n}\n").unwrap();
}

#[test]
fn bridge_shim_check_fails_on_bogus_path() {
    let dir = crate::scratch::dir("bridge-shim-check-bogus");
    project(&dir, "import { Thing } from rust \"bogus_crate::sub\"\n");
    let out = run(&["bridge", "shim", "check"], &dir);
    assert!(!out.status.success(), "expected failure: {}", String::from_utf8_lossy(&out.stdout));
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("not rooted at a declared rust dependency"), "{stderr}");
}

#[test]
fn bridge_shim_draft_appends_candidate() {
    let dir = crate::scratch::dir("bridge-shim-draft");
    project(&dir, "");
    let wrappers = dir.join(".rnx-cache/rust-bridge/wrappers");
    std::fs::create_dir_all(&wrappers).unwrap();
    std::fs::write(
        wrappers.join("vello_cpu.unsupported.md"),
        "Exported Rust items that rnx cannot wrap yet:\n\n- vello_cpu::kurbo::Point: external type is not an opaque candidate\n",
    )
    .unwrap();
    let out = run(&["bridge", "shim", "draft", "vello_cpu::kurbo::Point"], &dir);
    assert!(out.status.success(), "draft failed: {}", String::from_utf8_lossy(&out.stderr));
    let text = std::fs::read_to_string(dir.join("src/shims.rnx")).unwrap();
    assert_eq!(text.matches("import { Point } from rust \"vello_cpu::kurbo\"").count(), 1, "{text}");

    let out = run(&["bridge", "shim", "draft", "vello_cpu::kurbo::Point"], &dir);
    assert!(out.status.success(), "second draft failed: {}", String::from_utf8_lossy(&out.stderr));
    let text = std::fs::read_to_string(dir.join("src/shims.rnx")).unwrap();
    assert_eq!(text.matches("import { Point } from rust \"vello_cpu::kurbo\"").count(), 1, "draft duplicated: {text}");
}

#[test]
fn bridge_shim_suggest_prints_without_writing() {
    let dir = crate::scratch::dir("bridge-shim-suggest");
    project(&dir, "");
    let wrappers = dir.join(".rnx-cache/rust-bridge/wrappers");
    std::fs::create_dir_all(&wrappers).unwrap();
    std::fs::write(
        wrappers.join("vello_cpu.unsupported.md"),
        "Exported Rust items that rnx cannot wrap yet:\n\n- vello_cpu::kurbo::Point: external type is not an opaque candidate\n",
    )
    .unwrap();
    let out = run(&["bridge", "shim", "suggest"], &dir);
    assert!(out.status.success(), "suggest failed: {}", String::from_utf8_lossy(&out.stderr));
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(stdout.contains("import { Point } from rust \"vello_cpu::kurbo\""), "{stdout}");
    let text = std::fs::read_to_string(dir.join("src/shims.rnx")).unwrap();
    assert!(!text.contains("Point"), "suggest wrote to the shim file: {text}");
}
