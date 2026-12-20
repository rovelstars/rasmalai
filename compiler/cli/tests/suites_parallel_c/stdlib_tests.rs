use std::path::PathBuf;
use std::process::Command;
use std::time::{Duration, Instant};

fn rnx() -> String {
    env!("CARGO_BIN_EXE_rnx").to_string()
}

fn repo() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(|p| p.parent())
        .map(|p| p.to_path_buf())
        .expect("repo root")
}

fn run(cwd: &PathBuf, args: &[&str]) -> (Duration, std::process::Output) {
    let start = Instant::now();
    let out = Command::new(rnx())
        .args(args)
        .current_dir(cwd)
        .env("NO_COLOR", "1")
        .env("RNX_VENDOR_DIR", repo().join("compiler/stdlib/src"))
        .output()
        .expect("run rnx");
    (start.elapsed(), out)
}

fn suite_passes(spec: &str, listed_name: &str) {
    let ws = repo().join("compiler/stdlib/src");
    let (elapsed, out) = run(&ws, &["test", "-p", spec]);
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "{spec}: {stderr}{stdout}");
    assert!(stdout.contains("0 failed"), "{spec}: {stderr}{stdout}");
    assert!(stdout.contains(listed_name), "{spec}: {stderr}{stdout}");
    eprintln!("[stdlib_tests] {spec} suite passed in {elapsed:?}");
}

#[test]
fn stdlib_fs_suite_passes() {
    suite_passes("fs", "writeThenReadRoundTrips");
}

#[test]
fn stdlib_collections_suite_passes() {
    suite_passes("collections", "mapSetGetHasLen");
}

#[test]
fn stdlib_json_suite_passes_at_std_alias() {
    suite_passes("@std/json", "parseObjectReadsFields");
}

#[test]
fn stdlib_bytes_suite_passes() {
    suite_passes("bytes", "allocateIsZeroFilled");
}

#[test]
fn stdlib_math_suite_passes() {
    suite_passes("math", "vec2Geometry");
}

#[test]
fn stdlib_list_json_shape() {
    let ws = repo().join("compiler/stdlib/src");
    let (_, out) = run(&ws, &["test", "-p", "@std/bytes", "--list", "--json"]);
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "{stderr}{stdout}");
    assert!(stdout.contains("\"package\":\"@std/bytes\""), "{stdout}");
    assert!(stdout.contains("\"file\":\"tests/buffers.rnx\""), "{stdout}");
    assert!(stdout.contains("\"name\":\"allocateIsZeroFilled\""), "{stdout}");
    assert!(stdout.contains("\"ignored\":false"), "{stdout}");
    assert!(stdout.contains("\"serial\":false"), "{stdout}");
}
