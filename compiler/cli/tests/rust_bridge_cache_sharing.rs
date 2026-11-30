#![cfg(all(unix, target_os = "linux"))]

#[path = "../../testkit/scratch.rs"]
mod scratch;

use std::path::{Path, PathBuf};
use std::process::Command;

fn run(command: &str, args: &[&str], dir: &Path) -> Option<String> {
    let output = Command::new(command).args(args).current_dir(dir).output().ok()?;
    if !output.status.success() {
        return None;
    }
    Some(String::from_utf8_lossy(&output.stdout).into_owned())
}

fn make_project(base: &Path, tag: &str, crate_dir: &Path, rev: &str) -> PathBuf {
    let app = base.join(tag);
    std::fs::create_dir_all(app.join("src")).unwrap();
    std::fs::write(
        app.join("Project.config"),
        format!(
            "export default {{\n    project: {{ name: \"{tag}\", version: \"0.1.0\" }},\n    entries: {{ main: \"src/main.rnx\" }},\n    permissions: [\"term:write\", \"unsafe:ffi\", \"unsafe:raw_memory\"],\n    dependencies: {{ probe: {{ rust: {{ git: \"file://{}\", rev: \"{}\" }}, package: \"probe_dep\" }} }}\n}}\n",
            crate_dir.display(),
            rev
        ),
    )
    .unwrap();
    std::fs::write(
        app.join("src/main.rnx"),
        "import { addNumbers } from \"probe\"\n\nfn Main(): Int {\n    return addNumbers(20, 22)\n}\n",
    )
    .unwrap();
    let lock = Command::new(env!("CARGO_BIN_EXE_rnx"))
        .arg("lock")
        .current_dir(&app)
        .output()
        .unwrap();
    assert!(lock.status.success(), "{}", String::from_utf8_lossy(&lock.stderr));
    app
}

#[test]
fn two_projects_with_the_same_graph_share_one_wrapper_copy() {
    if run("git", &["--version"], Path::new(".")).is_none() {
        eprintln!("skipping cache sharing test: no git");
        return;
    }
    let base = scratch::dir("rust-bridge-cache-sharing");
    let crate_dir = base.join("crate");
    std::fs::create_dir_all(crate_dir.join("src")).unwrap();
    std::fs::write(
        crate_dir.join("Cargo.toml"),
        "[package]\nname = \"probe_dep\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
    )
    .unwrap();
    std::fs::write(
        crate_dir.join("src/lib.rs"),
        "/// Adds two numbers.\n#[no_mangle]\npub extern \"C\" fn add_numbers(a: i32, b: i32) -> i32 { a + b }\n",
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

    let first = make_project(&base, "first-project", &crate_dir, &rev);
    let second = make_project(&base, "second-project", &crate_dir, &rev);

    let first_wrapper = first.join(".rnx-cache/rust-bridge/wrappers/probe.rnx");
    let second_wrapper = second.join(".rnx-cache/rust-bridge/wrappers/probe.rnx");
    assert!(first_wrapper.is_file() && second_wrapper.is_file());

    let first_link = std::fs::read_link(&first_wrapper).unwrap();
    let second_link = std::fs::read_link(&second_wrapper).unwrap();
    assert_eq!(
        first_link, second_link,
        "the two projects should point at the same globally stored wrapper"
    );
    assert!(first_link.is_file(), "the shared wrapper target does not exist");

    let first_text = std::fs::read_to_string(&first_wrapper).unwrap();
    let second_text = std::fs::read_to_string(&second_wrapper).unwrap();
    assert_eq!(first_text, second_text);

    let global_builds = frontend::rustdep::build_layout::builds_root();
    let marker = std::fs::read_dir(first.join(".rnx-cache/rust-bridge"))
        .ok()
        .into_iter()
        .flatten()
        .filter_map(|entry| entry.ok())
        .map(|entry| entry.path().join("wrapper-layout"))
        .find(|path| path.is_file())
        .expect("first project has no wrapper-layout marker");
    let digest = std::fs::read_to_string(marker).unwrap();
    let dir = global_builds.join(digest.trim());
    assert!(dir.join("bridge.rnx").is_file(), "no bridge.rnx build layout was generated");
    let shim = dir.join("probe.rnx");
    assert!(shim.is_file(), "thin module shim is missing");
    let shim_text = std::fs::read_to_string(&shim).unwrap();
    assert!(shim_text.contains("as addNumbers"), "shim does not re-export under the original name: {shim_text}");

    let resolved = frontend::rustdep::rustdoc::wrapper_path(&first, "probe").unwrap();
    assert!(
        resolved.starts_with(&global_builds),
        "module resolution must use the generated shim, got {}",
        resolved.display()
    );
}
