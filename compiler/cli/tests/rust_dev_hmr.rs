#![cfg(all(unix, target_os = "linux"))]

#[path = "../../testkit/scratch.rs"]
mod scratch;

use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

fn vendor() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(|path| path.parent())
        .map(|path| path.join("compiler/stdlib/src"))
        .expect("repo stdlib")
}

fn run(command: &str, args: &[&str], dir: &Path) -> Option<String> {
    let output = Command::new(command).args(args).current_dir(dir).output().ok()?;
    if !output.status.success() {
        return None;
    }
    Some(String::from_utf8_lossy(&output.stdout).into_owned())
}

fn source(call: &str) -> String {
    format!(
        "import {{ addNumbers, mulNumbers }} from \"probe\"\n\
         fn compute(): Int {{ return {call} }}\n\
         fn Main(): Int {{ return compute() }}\n"
    )
}

struct DevProcess {
    child: Child,
    log: PathBuf,
}

impl Drop for DevProcess {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn make_project(tag: &str) -> Option<(crate::scratch::Scratch, PathBuf, PathBuf)> {
    let here = std::env::current_dir().ok()?;
    run("git", &["--version"], &here)?;
    let base = scratch::dir(tag);
    let crate_dir = base.join("crate");
    std::fs::create_dir_all(crate_dir.join("src")).unwrap();
    std::fs::write(
        crate_dir.join("Cargo.toml"),
        "[package]\nname = \"probe_dep\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n[profile.release]\npanic = \"abort\"\n",
    )
    .unwrap();
    std::fs::write(
        crate_dir.join("src/lib.rs"),
        "#[no_mangle]\npub extern \"C\" fn add_numbers(a: i32, b: i32) -> i32 { a + b }\n\
         #[no_mangle]\npub extern \"C\" fn mul_numbers(a: i32, b: i32) -> i32 { a * b }\n",
    )
    .unwrap();
    assert!(run("git", &["init", "-q"], &crate_dir).is_some());
    assert!(run("git", &["add", "."], &crate_dir).is_some());
    let commit = [
        "-c", "user.email=test@example.invalid", "-c", "user.name=test",
        "commit", "-qm", "init",
    ];
    assert!(run("git", &commit, &crate_dir).is_some());
    let rev = run("git", &["rev-parse", "HEAD"], &crate_dir).unwrap().trim().to_string();
    let app = base.join("app");
    std::fs::create_dir_all(app.join("src")).unwrap();
    std::fs::write(
        app.join("Project.config"),
        format!(
            "export default {{\n    project: {{ name: \"probe-app\", version: \"0.1.0\" }},\n    entries: {{ main: \"src/main.rnx\" }},\n    permissions: [\"term:write\", \"c-ffi:rnx_rust_bridge\", \"raw-pointers\"],\n    dependencies: {{ probe: {{ rust: {{ git: \"file://{}\", rev: \"{}\" }}, package: \"probe_dep\" }} }}\n}}\n",
            crate_dir.display(), rev
        ),
    )
    .unwrap();
    let main = app.join("src/main.rnx");
    std::fs::write(&main, source("addNumbers(20, 22)")).unwrap();
    let rnx = env!("CARGO_BIN_EXE_rnx");
    let lock = Command::new(rnx).arg("lock").current_dir(&app).output().unwrap();
    assert!(lock.status.success(), "lock failed: {}", String::from_utf8_lossy(&lock.stderr));
    let build = Command::new(rnx).args(["build", "--debug"]).current_dir(&app).output().unwrap();
    assert!(build.status.success(), "build failed: {}", String::from_utf8_lossy(&build.stderr));
    Some((base, app, main))
}

fn start_dev(app: &Path) -> DevProcess {
    let log = app.join(".rnx-cache/dev-smoke.log");
    let file = std::fs::File::create(&log).unwrap();
    let err = std::fs::File::create(app.join(".rnx-cache/dev-stderr.log")).unwrap();
    let child = Command::new(env!("CARGO_BIN_EXE_rnx"))
        .arg("dev")
        .arg("src/main.rnx")
        .current_dir(app)
        .env("NO_COLOR", "1")
        .env("RNX_VENDOR_DIR", vendor())
        .stdout(Stdio::from(file))
        .stderr(Stdio::from(err))
        .spawn()
        .unwrap();
    DevProcess { child, log }
}

fn wait_for(log: &Path, needle: &str, timeout: Duration) -> String {
    let end = Instant::now() + timeout;
    while Instant::now() < end {
        if let Ok(text) = std::fs::read_to_string(log)
            && text.contains(needle)
        {
            return text;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    panic!("did not find `{needle}` in {}\n{}", log.display(), std::fs::read_to_string(log).unwrap_or_default());
}

#[test]
fn body_edit_swaps_without_touching_the_rust_bridge() {
    let Some((_guard, app, main)) = make_project("dev-hmr-minimal") else { return };
    let dev = start_dev(&app);
    wait_for(&dev.log, "Main() returned 42.", Duration::from_secs(700));

    std::fs::write(&main, source("addNumbers(21, 22)")).unwrap();
    let text = wait_for(&dev.log, "Main() returned 43.", Duration::from_secs(180));
    assert!(text.contains("Hot swapped compute"), "{text}");
}

#[test]
fn switching_to_another_rust_function_needs_no_bridge_rebuild() {
    let Some((_guard, app, main)) = make_project("dev-hmr-refresh") else { return };
    let dev = start_dev(&app);
    wait_for(&dev.log, "Main() returned 42.", Duration::from_secs(700));

    std::fs::write(&main, source("mulNumbers(6, 8)")).unwrap();
    let text = wait_for(&dev.log, "Main() returned 48.", Duration::from_secs(180));
    assert!(text.contains("Hot swapped"), "{text}");
    assert!(!text.contains("Rebuilt"), "{text}");
}
