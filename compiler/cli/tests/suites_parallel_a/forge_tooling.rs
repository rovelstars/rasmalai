use super::add_registry::{combined, proj, run, serve, version_files};
use std::collections::BTreeMap;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

fn rnx() -> String {
    env!("CARGO_BIN_EXE_rnx").to_string()
}

fn clear_env(cmd: &mut Command) {
    cmd.env_remove("HTTP_PROXY");
    cmd.env_remove("HTTPS_PROXY");
    cmd.env_remove("ALL_PROXY");
    cmd.env_remove("http_proxy");
    cmd.env_remove("https_proxy");
    cmd.env_remove("all_proxy");
}

#[cfg(windows)]
fn append_marker_cmd() -> &'static str {
    "echo x>> marker.txt"
}

#[cfg(not(windows))]
fn append_marker_cmd() -> &'static str {
    "printf x >> marker.txt"
}

#[test]
fn watch_once_runs_chain_and_exits() {
    let dir = crate::scratch::dir("cli-watch-once");
    std::fs::write(dir.join("src.txt"), "one").unwrap();
    let mut cmd = Command::new(rnx());
    cmd.arg("watch")
        .arg("--once")
        .arg("-w")
        .arg(dir.path())
        .arg("-x")
        .arg(append_marker_cmd())
        .arg("-x")
        .arg(append_marker_cmd())
        .current_dir(&dir)
        .stdin(Stdio::null());
    clear_env(&mut cmd);
    let out = cmd.output().unwrap();
    assert!(out.status.success(), "{}", combined(&out));
    let marker = std::fs::read_to_string(dir.join("marker.txt")).unwrap();
    assert_eq!(marker.matches('x').count(), 2, "{marker:?}");
}

#[test]
fn watch_once_failure_exits_nonzero_and_stops_chain() {
    let dir = crate::scratch::dir("cli-watch-once-fail");
    std::fs::write(dir.join("src.txt"), "one").unwrap();
    let fail_cmd = if cfg!(windows) { "exit 3" } else { "exit 3" };
    let mut cmd = Command::new(rnx());
    cmd.arg("watch")
        .arg("--once")
        .arg("-w")
        .arg(dir.path())
        .arg("-x")
        .arg(fail_cmd)
        .arg("-x")
        .arg(append_marker_cmd())
        .current_dir(&dir)
        .stdin(Stdio::null());
    clear_env(&mut cmd);
    let out = cmd.output().unwrap();
    assert!(!out.status.success(), "{}", combined(&out));
    assert!(!dir.join("marker.txt").exists());
}

#[test]
fn watch_reruns_on_touch() {
    let dir = crate::scratch::dir("cli-watch-loop");
    std::fs::write(dir.join("src.txt"), "one").unwrap();
    let mut cmd = Command::new(rnx());
    cmd.arg("watch")
        .arg("--debounce-ms")
        .arg("30")
        .arg("-w")
        .arg(dir.path())
        .arg("-x")
        .arg(append_marker_cmd())
        .current_dir(&dir)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    let mut child = crate::scratch::ChildGuard::spawn(&mut cmd).unwrap();
    let marker = dir.join("marker.txt");
    let deadline = Instant::now() + Duration::from_secs(20);
    let initial = loop {
        let text = std::fs::read_to_string(&marker).unwrap_or_default();
        if !text.is_empty() {
            break text;
        }
        if Instant::now() > deadline {
            let _ = child.kill();
            panic!("watch did not run the initial command");
        }
        std::thread::sleep(Duration::from_millis(25));
    };
    assert!(!initial.is_empty(), "{initial:?}");
    std::fs::write(&marker, "").unwrap();
    std::fs::write(dir.join("src.txt"), "two").unwrap();
    let deadline = Instant::now() + Duration::from_secs(20);
    let mut last_touch = Instant::now();
    loop {
        let text = std::fs::read_to_string(&marker).unwrap_or_default();
        if !text.is_empty() {
            break;
        }
        if Instant::now() > deadline {
            let _ = child.kill();
            panic!("watch did not rerun after touch, marker={text:?}");
        }
        if last_touch.elapsed() >= Duration::from_secs(2) {
            // A single write can be lost from a loaded inotify queue;
            // real editors save repeatedly, so re-touch until observed.
            let _ = std::fs::write(dir.join("src.txt"), "two");
            last_touch = Instant::now();
        }
        std::thread::sleep(Duration::from_millis(25));
    }
    let _ = child.kill();
    let _ = child.wait();
}

fn tiny_project(
    tag: &str,
) -> (
    crate::scratch::Scratch,
    std::path::PathBuf,
    std::path::PathBuf,
) {
    let dir = crate::scratch::dir(&format!("cli-forge-{tag}"));
    let root = dir.join("app");
    std::fs::create_dir_all(root.join("src")).unwrap();
    std::fs::write(
        root.join("Project.config"),
        "export default {\n    project: { name: \"app\", version: \"0.1.0\" },\n    entries: { main: \"src/main.rnx\" }\n}\n",
    )
    .unwrap();
    std::fs::write(
        root.join("src").join("main.rnx"),
        "fn Main(): Int { return 0; }\n",
    )
    .unwrap();
    let cache = dir.join("cache");
    std::fs::create_dir_all(&cache).unwrap();
    (dir, root, cache)
}

#[test]
fn timings_json_parses_with_sane_phase_sum() {
    let (_dir, root, cache) = tiny_project("timings");
    let out = run(&root, &cache, &["timings", "--json"]);
    assert!(out.status.success(), "{}", combined(&out));
    let text = String::from_utf8_lossy(&out.stdout).into_owned();
    let doc: serde_json::Value =
        serde_json::from_str(&text).unwrap_or_else(|e| panic!("{e}: {text}"));
    assert_eq!(doc["schema"], 1);
    let total = doc["total_ms"].as_f64().unwrap();
    assert!(total >= 0.0, "{total}");
    let phases = doc["phases"].as_array().unwrap();
    let sum: f64 = phases.iter().filter_map(|p| p["ms"].as_f64()).sum();
    assert!(
        sum <= total + 50.0,
        "phase sum {sum} above total {total}: {text}"
    );
    let trace = root.join(".rnx-cache").join("timings.trace.json");
    assert!(trace.is_file(), "trace missing at {}", trace.display());
    let trace_text = std::fs::read_to_string(&trace).unwrap();
    assert!(trace_text.contains("traceEvents"), "{trace_text}");
}

fn locked_widget_app(
    tag: &str,
) -> (
    crate::scratch::Scratch,
    std::path::PathBuf,
    std::path::PathBuf,
    String,
) {
    let mut packages = BTreeMap::new();
    packages.insert(
        "widget".to_string(),
        vec![version_files("widget", "1.2.0", 120)],
    );
    let url_a = serve(packages);
    let (dir, root, cache) = proj(tag, "        widget: { version: \"^1.0.0\" }\n", &url_a);
    let out = run(&root, &cache, &["lock"]);
    assert!(out.status.success(), "{}", combined(&out));
    let lock = std::fs::read_to_string(root.join("Project.deplock")).unwrap();
    assert!(lock.contains("widget@1.2.0"), "{lock}");
    (dir, root, cache, url_a)
}

#[test]
fn sbom_outputs_validate_and_count_components() {
    let (_dir, root, cache, _url) = locked_widget_app("sbom");
    let out = run(&root, &cache, &["audit", "--sbom", "cyclonedx"]);
    assert!(out.status.success(), "{}", combined(&out));
    let text = String::from_utf8_lossy(&out.stdout).into_owned();
    let doc: serde_json::Value = serde_json::from_str(&text).unwrap();
    assert_eq!(doc["bomFormat"], "CycloneDX");
    assert_eq!(doc["specVersion"], "1.5");
    let components = doc["components"].as_array().unwrap();
    assert!(!components.is_empty(), "{text}");
    let widget = components
        .iter()
        .find(|c| c["name"] == "widget")
        .expect(&text);
    assert_eq!(widget["version"], "1.2.0");

    let spdx_path = root.join("sbom.spdx.json");
    let out = run(
        &root,
        &cache,
        &[
            "audit",
            "--sbom",
            "spdx",
            "--sbom-out",
            spdx_path.to_str().unwrap(),
        ],
    );
    assert!(out.status.success(), "{}", combined(&out));
    let text = std::fs::read_to_string(&spdx_path).unwrap();
    let doc: serde_json::Value = serde_json::from_str(&text).unwrap();
    assert_eq!(doc["spdxVersion"], "SPDX-2.3");
    let packages = doc["packages"].as_array().unwrap();
    let widget = packages
        .iter()
        .find(|p| p["name"] == "widget")
        .expect(&text);
    assert_eq!(widget["versionInfo"], "1.2.0");
    assert_eq!(
        packages.len(),
        components.len(),
        "sbom formats disagree on count"
    );
}

#[test]
fn outdated_reports_newer_compatible_without_mutating_lock() {
    let (_dir, root, cache, url_a) = locked_widget_app("outdated");
    let mut packages = BTreeMap::new();
    packages.insert(
        "widget".to_string(),
        vec![
            version_files("widget", "1.2.0", 120),
            version_files("widget", "1.3.0", 130),
        ],
    );
    let url_b = serve(packages);
    let config_path = root.join("Project.config");
    let config = std::fs::read_to_string(&config_path)
        .unwrap()
        .replace(&url_a, &url_b);
    std::fs::write(&config_path, config).unwrap();
    let lock_before = std::fs::read(root.join("Project.deplock")).unwrap();

    let out = run(&root, &cache, &["outdated", "--json"]);
    assert!(out.status.success(), "{}", combined(&out));
    let text = String::from_utf8_lossy(&out.stdout).into_owned();
    let doc: serde_json::Value = serde_json::from_str(&text).unwrap();
    assert_eq!(doc["schema"], 1);
    let rows = doc["outdated"].as_array().unwrap();
    assert_eq!(rows.len(), 1, "{text}");
    assert_eq!(rows[0]["name"], "widget");
    assert_eq!(rows[0]["locked"], "1.2.0");
    assert_eq!(rows[0]["available"], "1.3.0");
    assert_eq!(rows[0]["major"], false);
    let lock_after = std::fs::read(root.join("Project.deplock")).unwrap();
    assert_eq!(
        lock_before, lock_after,
        "outdated must not rewrite the lock"
    );

    let out = run(&root, &cache, &["outdated"]);
    assert!(out.status.success(), "{}", combined(&out));
    assert!(
        combined(&out).contains("latest compatible"),
        "{}",
        combined(&out)
    );
}

#[test]
fn outdated_offline_fails_clearly() {
    let (_dir, root, cache, _url) = locked_widget_app("outdated-offline");
    let mut cmd = Command::new(rnx());
    cmd.arg("outdated")
        .current_dir(&root)
        .env("RNX_CACHE_HOME", &cache)
        .env("RNX_OFFLINE", "1")
        .stdin(Stdio::null());
    clear_env(&mut cmd);
    let out = cmd.output().unwrap();
    assert!(!out.status.success());
    assert!(combined(&out).contains("offline"), "{}", combined(&out));
}

#[test]
fn doctor_prints_new_checks() {
    let (_dir, root, cache) = tiny_project("doctor");
    let mut cmd = Command::new(rnx());
    cmd.arg("doctor")
        .current_dir(&root)
        .env("RNX_CACHE_HOME", &cache)
        .env("RNX_REGISTRY", "http://127.0.0.1:9")
        .stdin(Stdio::null());
    clear_env(&mut cmd);
    cmd.env("RNX_REGISTRY", "http://127.0.0.1:9");
    let out = cmd.output().unwrap();
    let text = combined(&out);
    assert!(text.contains("linker check:"), "{text}");
    assert!(text.contains("store check:"), "{text}");
    assert!(text.contains("registry check:"), "{text}");
    assert!(text.contains("path check:"), "{text}");
    assert!(
        text.contains("127.0.0.1:9 unreachable") || text.contains("warn"),
        "{text}"
    );
}

fn run_doctor(root: &std::path::Path, cache: &std::path::Path) -> String {
    let mut cmd = Command::new(rnx());
    cmd.arg("doctor")
        .current_dir(root)
        .env("RNX_CACHE_HOME", cache)
        .env("RNX_REGISTRY", "http://127.0.0.1:9")
        .stdin(Stdio::null());
    clear_env(&mut cmd);
    cmd.env("RNX_REGISTRY", "http://127.0.0.1:9");
    let out = cmd.output().unwrap();
    combined(&out)
}

fn write_project_pin(root: &std::path::Path, name: &str, version: &str) {
    let pin_dir = root.join(".rnx-cache");
    std::fs::create_dir_all(&pin_dir).unwrap();
    std::fs::write(
        pin_dir.join("std-pin.json"),
        format!(
            "{{\"version\": 1, \"date\": 0, \"registry\": \"http://127.0.0.1:9\", \"packages\": {{\"{name}\": \"{version}\"}}}}"
        ),
    )
    .unwrap();
}

#[test]
fn doctor_project_cache_pin_names_package_with_project_cache_source() {
    let (_dir, root, cache) = tiny_project("doctor-project-pin");
    write_project_pin(&root, "@std/io", "7.7.7");
    let text = run_doctor(&root, &cache);
    assert!(text.contains("Standard library"), "{text}");
    assert!(text.contains("@std/io"), "{text}");
    assert!(text.contains("7.7.7"), "{text}");
    assert!(text.contains("project cache pin"), "{text}");
}

#[test]
fn doctor_deplock_std_entry_wins_over_project_cache_pin() {
    let (_dir, root, cache) = tiny_project("doctor-deplock-pin");
    write_project_pin(&root, "@std/io", "7.7.7");
    std::fs::write(
        root.join("Project.deplock"),
        "export default {\n    version: 4,\n    grants: [],\n    packages: [\n        {\n            name: \"@std/io\",\n            version: \"9.9.9\",\n            source: \"registry:@std/io@9.9.9\",\n            checksum: \"sha256:0000000000000000000000000000000000000000000000000000000000000000\",\n            dependencies: [],\n            tier: \"pure\",\n            requires: [],\n            effectiveRequires: []\n        }\n    ],\n    sysroots: {}\n}\n",
    )
    .unwrap();
    let text = run_doctor(&root, &cache);
    assert!(text.contains("Standard library"), "{text}");
    assert!(text.contains("@std/io"), "{text}");
    assert!(text.contains("9.9.9"), "{text}");
    assert!(text.contains("deplock"), "{text}");
    assert!(!text.contains("7.7.7"), "{text}");
}

#[test]
fn doctor_reports_prelude_manifest_alias() {
    let (_dir, root, cache) = tiny_project("doctor-prelude-alias");
    std::fs::write(
        root.join("Project.config"),
        "export default {\n    project: { name: \"app\", version: \"0.1.0\" },\n    entries: { main: \"src/main.rnx\" },\n    dependencies: {\n        \"@std/prelude\": { alias: \"@local/prelude\" },\n        \"@local/prelude\": { path: \"deps/prelude\" }\n    }\n}\n",
    )
    .unwrap();
    let text = run_doctor(&root, &cache);
    assert!(text.contains("Standard library"), "{text}");
    assert!(text.contains("prelude:"), "{text}");
    assert!(text.contains("@local/prelude"), "{text}");
    assert!(text.contains("manifest alias"), "{text}");
}
