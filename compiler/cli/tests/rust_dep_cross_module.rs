#![cfg(all(unix, target_os = "linux"))]

#[path = "../../testkit/scratch.rs"]
mod scratch;

use std::path::Path;
use std::process::Command;

fn run(command: &str, args: &[&str], dir: &Path) -> Option<String> {
    let output = Command::new(command).args(args).current_dir(dir).output().ok()?;
    if !output.status.success() {
        return None;
    }
    Some(String::from_utf8_lossy(&output.stdout).into_owned())
}

#[test]
fn rust_cross_module_opaque_references_are_self_contained_on_llvm() {
    let here = std::env::current_dir().unwrap();
    if run("git", &["--version"], &here).is_none() {
        return;
    }
    let base = scratch::dir("rust-dep-cross-module");
    let crate_dir = base.join("crate");
    std::fs::create_dir_all(crate_dir.join("src")).unwrap();
    std::fs::write(
        crate_dir.join("Cargo.toml"),
        "[package]\nname = \"cross_module_dep\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n[profile.release]\npanic = \"abort\"\n\n[workspace]\n",
    )
    .unwrap();
    std::fs::write(
        crate_dir.join("src/lib.rs"),
        "pub mod inner {\n    /// A widget.\n    pub struct Widget {\n        value: i64,\n    }\n    impl Widget {\n        /// Read the value.\n        pub fn value(&self) -> i64 { self.value }\n    }\n    /// Build a widget.\n    pub fn make_widget(value: i64) -> Widget { Widget { value } }\n}\n\npub mod outer {\n    /// Wrap a widget.\n    pub fn wrap(value: i64) -> super::inner::Widget { super::inner::make_widget(value) }\n}\n",
    )
    .unwrap();
    assert!(run("git", &["init", "-q"], &crate_dir).is_some());
    assert!(run("git", &["add", "."], &crate_dir).is_some());
    let commit = [
        "-c",
        "user.email=test@example.invalid",
        "-c",
        "user.name=test",
        "commit",
        "-qm",
        "init",
    ];
    assert!(run("git", &commit, &crate_dir).is_some());
    let rev = run("git", &["rev-parse", "HEAD"], &crate_dir)
        .unwrap()
        .trim()
        .to_string();

    let app = base.join("app");
    std::fs::create_dir_all(app.join("src")).unwrap();
    std::fs::write(
        app.join("Project.config"),
        format!(
            "export default {{\n    project: {{ name: \"cross-module-app\", version: \"0.1.0\" }},\n    entries: {{ main: \"src/main.rnx\" }},\n    permissions: [\"term:write\", \"unsafe:ffi\", \"unsafe:raw_memory\"],\n    dependencies: {{ probe: {{ rust: {{ git: \"file://{}\", rev: \"{}\" }}, package: \"cross_module_dep\" }} }}\n}}\n",
            crate_dir.display(),
            rev
        ),
    )
    .unwrap();
    std::fs::write(
        app.join("src/main.rnx"),
        "import { wrap } from \"probe/outer\"\n\nfn Main(): Int {\n    let widget = wrap(21)\n    assert(widget.value() == 21, \"cross module\")\n    return 42\n}\n",
    )
    .unwrap();

    let rnx = env!("CARGO_BIN_EXE_rnx");
    let lock = Command::new(rnx).arg("lock").current_dir(&app).output().unwrap();
    assert!(lock.status.success(), "{}", String::from_utf8_lossy(&lock.stderr));
    let wrappers = app.join(".rnx-cache/rust-bridge/wrappers");
    let wrapper = std::fs::read_to_string(wrappers.join("outer.rnx")).unwrap();
    let widget = std::fs::read_to_string(wrappers.join("inner/Widget.rnx")).unwrap();
    assert!(widget.contains("export class Widget {"), "{}", &widget[..widget.len().min(1200)]);
    assert!(!wrapper.contains("import { Widget }"), "{}", &wrapper[..wrapper.len().min(1200)]);

    let build = Command::new(rnx).arg("build").current_dir(&app).output().unwrap();
    assert!(
        build.status.success(),
        "build failed: {}",
        String::from_utf8_lossy(&build.stderr)
    );
    let exe = app.join(".rnx-cache/build/release/cross-module-app");
    let output = Command::new(&exe).output().unwrap();
    assert_eq!(output.status.code(), Some(42), "{}", String::from_utf8_lossy(&output.stderr));
}
