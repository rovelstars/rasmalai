use crate::scratch;
use std::path::PathBuf;
use std::process::Command;

fn vendor() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(|path| path.parent())
        .map(|path| path.join("compiler/stdlib/src"))
        .expect("repo stdlib")
}

fn rnx(dir: &std::path::Path, args: &[&str]) -> std::process::Output {
    let mut command = Command::new(env!("CARGO_BIN_EXE_rnx"));
    command
        .args(args)
        .current_dir(dir)
        .env("NO_COLOR", "1")
        .env("RNX_VENDOR_DIR", vendor());
    command.output().unwrap()
}

const MAIN: &str = r#"
import { App, Driver } from "@std/app"
import { Build, Node } from "@std/ui"
import { Env } from "@std/env"

class State {
    let taps: Int = 0
    let name: String = ""
}

fn Main(): Int {
    let state = new State()
    let app = App.launch("winit host", 160, 120, (b: Build): Node => {
        b.animate(false)
        let col = b.column()
        col.addChild(b.button("Tap", () => { state.taps += 1 }))
        col.addChild(b.textField(state.name, "name", (v: String) => { state.name = v }))
        return col
    })
    let first = app.frame()
    if first.records() <= 0 { return 1 }
    let driver = Driver.on(app)
    if !driver.exists("button", "Tap") { return 2 }
    if !driver.click("button", "Tap") { return 3 }
    if state.taps != 1 { return 4 }
    if !driver.setValue("textbox", "name", "typed") { return 5 }
    if state.name != "typed" { return 6 }
    app.sendKey(15, true)
    app.sendKey(15, false)
    let a11y = app.accessibility()
    if a11y.count() <= 0 { return 7 }
    if a11y.find("button", "Tap") < 0 { return 8 }
    if Env.get("RNX_WINIT_TEST_GUI") != "" {
        return app.showFor(2)
    }
    return app.show()
}
"#;

#[test]
fn winit_host_boundary_headless_frames_events_and_driver() {
    let manifest = std::fs::read_to_string(vendor().join("app/Project.config")).unwrap();
    assert!(
        !manifest.contains("host_rust:"),
        "@std/app still declares the removed host_rust path source"
    );
    assert!(
        !vendor().join("app/wrappers/host_rust").exists(),
        "wrappers/host_rust was not removed"
    );
    for upstream in [
        "winit: { rust: \"0.30\"",
        "wgpu: { rust: \"30\"",
        "accesskit: { rust: \"0.25\"",
        "accesskit_winit: { rust: \"0.34\"",
        "raw_window_handle: { rust: \"0.6\", package: \"raw-window-handle\" }",
    ] {
        assert!(manifest.contains(upstream), "missing upstream host dep {upstream}");
    }
    assert!(!manifest.contains("host_cabi:"), "@std/app still declares host_cabi");
    let source = std::fs::read_to_string(vendor().join("app/lib.rnx")).unwrap();
    assert!(!source.contains("} from \"host_rust\""), "lib.rnx still imports the removed host_rust crate");
    assert!(
        source.contains("HostHandlerImpl")
            && source.contains("hostRun")
            && source.contains("\"./src/host/loop\""),
        "lib.rnx does not import the generated winit host loop"
    );
    let loop_source = std::fs::read_to_string(vendor().join("app/src/host/loop.rnx")).unwrap();
    assert!(
        loop_source.contains("ApplicationHandlerImpl") && loop_source.contains("} from \"winit\""),
        "host loop does not drive winit directly"
    );
    assert!(source.contains("new HostHandlerImpl(onFrame, onEvent, onClose)"), "winit handler missing");
    assert!(!source.contains("hostPumpTimeout("), "old polling loop is still present");
    assert!(!source.contains("hostWaitFrame("), "old frame wait is still present");

    let base = scratch::dir("winit-host");
    let app = base.join("app");
    std::fs::create_dir_all(app.join("src")).unwrap();
    std::fs::write(
        app.join("Project.config"),
        "export default {\n    project: { name: \"winit-host\", version: \"0.1.0\" },\n    entries: { main: \"src/main.rnx\" },\n    permissions: [\"term:write\", \"c-ffi:*\", \"raw-pointers\", \"env:read:RNX_UI_SCRIPT\", \"env:read:RNX_WINIT_TEST_GUI\"],\n    dependencies: {}\n}\n",
    )
    .unwrap();
    std::fs::write(app.join("src/main.rnx"), MAIN).unwrap();
    let lock = rnx(&app, &["lock"]);
    assert!(lock.status.success(), "{}", String::from_utf8_lossy(&lock.stderr));
    let deplock = std::fs::read_to_string(app.join("Project.deplock")).unwrap();
    assert!(
        !deplock.contains("host_rust") && !deplock.contains("host-rust"),
        "removed host_rust crate was locked"
    );
    assert!(deplock.contains("winit"), "deplock lacks the upstream winit dep");
    assert!(!deplock.to_ascii_lowercase().contains("host_cabi"), "native host_cabi was locked");
    let build = rnx(&app, &["build"]);
    assert!(build.status.success(), "{}", String::from_utf8_lossy(&build.stderr));

    let exe = app.join(".rnx-cache/build/release/winit-host");
    let output = Command::new(&exe)
        .current_dir(&app)
        .env("RNX_UI_SCRIPT", "assert:button:Tap;press:button:Tap;assert:textbox:name")
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "{stderr}{stdout}");
    assert!(stdout.contains("ui.result ok"), "{stderr}{stdout}");
    assert!(stdout.contains("ui.step 0 assert:button:Tap ok"), "{stderr}{stdout}");

    let has_display = std::env::var_os("WAYLAND_DISPLAY").is_some()
        || std::env::var_os("DISPLAY").is_some();
    let gui_opt_in = std::env::var_os("RNX_WINIT_TEST_GUI").is_some();
    let xvfb = Command::new("xvfb-run").arg("--version").output().is_ok();
    if has_display && (gui_opt_in || xvfb) {
        // Visible window only on explicit opt-in; otherwise run under Xvfb
        // so a developer desktop never sees a flash window from the suite.
        let mut cmd = if gui_opt_in {
            Command::new(&exe)
        } else {
            let mut c = Command::new("xvfb-run");
            c.arg("-a").arg(&exe);
            c.env_remove("WAYLAND_DISPLAY");
            c
        };
        let output = cmd
            .current_dir(&app)
            .env("RNX_WINIT_TEST_GUI", "1")
            .env_remove("RNX_UI_SCRIPT")
            .output()
            .unwrap();
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            output.status.success(),
            "winit loop exit={:?} stderr={stderr}",
            output.status
        );
    } else {
        eprintln!(
            "skipping window case: set RNX_WINIT_TEST_GUI=1 for a visible window or install xvfb-run for a virtual one"
        );
    }
}
