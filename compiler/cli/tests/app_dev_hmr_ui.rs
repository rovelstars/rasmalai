#![cfg(all(unix, target_os = "linux"))]

#[path = "../../testkit/scratch.rs"]
mod scratch;

use std::fs::File;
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

fn native_libs() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(|path| path.parent())
        .map(|path| path.join(".rnx-cache/wrappers"))
        .expect("repo wrappers")
}

fn run(command: &str, args: &[&str], dir: &Path) -> Option<String> {
    let output = Command::new(command).args(args).current_dir(dir).output().ok()?;
    if !output.status.success() {
        return None;
    }
    Some(String::from_utf8_lossy(&output.stdout).into_owned())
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

const MAIN: &str = r#"import { App, Driver } from "@std/app"
import { Build, Node } from "@std/ui"

fn hmrValue(): Int {
    return __VALUE__
}

fn label(): String {
    if hmrValue() == 11 { return "first" }
    return "second"
}

fn Main(): Int {
    let text = label()
    let app = App.launch("dev hmr", 160, 120, (b: Build): Node => {
        b.animate(false)
        return b.text(text)
    })
    let frame = app.frame()
    if frame.records() <= 0 { return 1 }
    let driver = Driver.on(app)
    if !driver.exists("text", text) { return 2 }
    println!("hmr:", text)
    return hmrValue()
}
"#;

fn source(value: i32) -> String {
    MAIN.replace("__VALUE__", &value.to_string())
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

fn start_dev(app: &Path, main: &Path, libs: &Path) -> DevProcess {
    let log = app.join(".rnx-cache/dev-hmr-ui.log");
    let file = File::create(&log).unwrap();
    let child = Command::new(env!("CARGO_BIN_EXE_rnx"))
        .arg("dev")
        .arg(main)
        .current_dir(app)
        .env("NO_COLOR", "1")
        .env("RNX_VENDOR_DIR", vendor())
        .env("PKG_CONFIG_PATH", libs)
        .env("LD_LIBRARY_PATH", libs)
        .env("LIBRARY_PATH", libs)
        .env("RNX_HEADLESS", "1")
        .env("RNX_CAMERA", "stub")
        .stdout(Stdio::from(file.try_clone().unwrap()))
        .stderr(Stdio::from(file))
        .spawn()
        .unwrap();
    DevProcess { child, log }
}

fn wait_for(log: &Path, needles: &[&str], timeout: Duration) -> String {
    let end = Instant::now() + timeout;
    while Instant::now() < end {
        if let Ok(text) = std::fs::read_to_string(log)
            && needles.iter().all(|needle| text.contains(needle))
        {
            return text;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    let text = std::fs::read_to_string(log).unwrap_or_default();
    panic!("did not find {:?} in {}\n{}", needles, log.display(), text);
}

#[test]
fn app_ui_frame_body_edit_hot_swaps_under_dev() {
    let here = std::env::current_dir().unwrap();
    if run("cargo", &["--version"], &here).is_none() || run("rustc", &["--version"], &here).is_none() {
        eprintln!("skipping app dev HMR test: no Rust toolchain for the app bridge");
        return;
    }
    let libs = native_libs();
    if !vendor().join("app").is_dir() {
        eprintln!("skipping app dev HMR test: @std/app is not staged");
        return;
    }

    let base = scratch::dir("app-dev-hmr-ui");
    let app = base.join("consumer");
    std::fs::create_dir_all(app.join("src")).unwrap();
    std::fs::write(
        app.join("Project.config"),
        "export default {\n    project: { name: \"app-dev-hmr-ui\", version: \"0.1.0\" },\n    entries: { main: \"src/main.rnx\" },\n    permissions: [\"term:write\", \"c-ffi:rnx_rust_bridge\", \"raw-pointers\"]\n}\n",
    )
    .unwrap();
    let main = app.join("src/main.rnx");
    std::fs::write(&main, source(11)).unwrap();

    let lock = rnx(&app, &["lock"], &libs);
    assert!(lock.status.success(), "lock failed: {}", String::from_utf8_lossy(&lock.stderr));
    let build = rnx(&app, &["build", "--debug"], &libs);
    assert!(build.status.success(), "build failed: {}", String::from_utf8_lossy(&build.stderr));

    let dev = start_dev(&app, &main, &libs);
    wait_for(&dev.log, &["Main() returned 11."], Duration::from_secs(700));

    std::fs::write(&main, source(22)).unwrap();
    let text = wait_for(
        &dev.log,
        &["Hot swapped hmrValue", "Main() returned 22."],
        Duration::from_secs(180),
    );
    assert!(text.contains("hmr: first"), "{text}");
    assert!(text.contains("hmr: second"), "{text}");
    assert!(!text.contains("error["), "{text}");
    assert!(!text.contains("warning["), "{text}");
    assert!(!text.contains("Build failed"), "{text}");
    assert!(!text.contains("Entry failed"), "{text}");
    assert!(!text.contains("Rebuilt"), "{text}");
}
