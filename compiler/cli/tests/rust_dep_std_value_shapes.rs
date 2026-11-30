#![cfg(all(unix, target_os = "linux"))]

#[path = "../../testkit/scratch.rs"]
mod scratch;

use std::path::Path;
use std::process::Command;

fn write(path: &Path, text: &str) {
    std::fs::write(path, text).unwrap();
}

fn setup(base: &Path, package: &str, lib: &str) -> std::path::PathBuf {
    let app = base.join("app");
    let crate_dir = app.join("crate");
    std::fs::create_dir_all(crate_dir.join("src")).unwrap();
    write(
        &crate_dir.join("Cargo.toml"),
        &format!("[package]\nname = \"{package}\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n[profile.release]\npanic = \"abort\"\n\n[workspace]\n"),
    );
    write(&crate_dir.join("src/lib.rs"), lib);
    std::fs::create_dir_all(app.join("src")).unwrap();
    write(
        &app.join("Project.config"),
        &format!(
            "export default {{\n    project: {{ name: \"{package}-app\", version: \"0.1.0\" }},\n    entries: {{ main: \"src/main.rnx\" }},\n    permissions: [\"term:write\", \"unsafe:ffi\", \"unsafe:raw_memory\"],\n    dependencies: {{ probe: {{ rust: {{ path: \"crate\" }}, package: \"{package}\" }} }}\n}}\n"
        ),
    );
    app
}

fn build(app: &Path, package: &str) -> String {
    let rnx = env!("CARGO_BIN_EXE_rnx");
    let lock = Command::new(rnx).arg("lock").current_dir(app).output().unwrap();
    assert!(lock.status.success(), "{}", String::from_utf8_lossy(&lock.stderr));
    let wrapper = std::fs::read_to_string(app.join(".rnx-cache/rust-bridge/wrappers/probe.rnx")).unwrap();
    let unsupported = std::fs::read_to_string(app.join(".rnx-cache/rust-bridge/wrappers/probe.unsupported.md")).unwrap_or_default();
    assert!(!unsupported.contains("- "), "{unsupported}");
    let build = Command::new(rnx).arg("build").current_dir(app).output().unwrap();
    assert!(build.status.success(), "build failed: {}", String::from_utf8_lossy(&build.stderr));
    let exe = app.join(".rnx-cache/build/release").join(format!("{package}-app"));
    let output = Command::new(&exe).output().unwrap();
    assert_eq!(output.status.code(), Some(0), "{}", String::from_utf8_lossy(&output.stderr));
    wrapper
}

const LIB: &str = "\
/// Bump a nonzero u8.\n\
pub fn bump_u8(v: std::num::NonZeroU8) -> std::num::NonZeroU8 { std::num::NonZeroU8::new(v.get() + 1).unwrap() }\n\n\
/// Bump a nonzero i16.\n\
pub fn bump_i16(v: std::num::NonZeroI16) -> std::num::NonZeroI16 { std::num::NonZeroI16::new(v.get() + 1).unwrap() }\n\n\
/// Bump the generic nonzero spelling.\n\
pub fn bump_nonzero(v: std::num::NonZero<u32>) -> std::num::NonZero<u32> { std::num::NonZero::new(v.get() + 1).unwrap() }\n\n\
/// Bump a nonzero usize.\n\
pub fn bump_usize(v: std::num::NonZeroUsize) -> std::num::NonZeroUsize { std::num::NonZeroUsize::new(v.get() + 1).unwrap() }\n\n\
/// Add to a wrapped value.\n\
pub fn wrap_add(v: std::num::Wrapping<i32>) -> std::num::Wrapping<i32> { v + std::num::Wrapping(5) }\n\n\
/// Wrap a u16.\n\
pub fn wrap_u16(v: std::num::Wrapping<u16>) -> std::num::Wrapping<u16> { v + std::num::Wrapping(3) }\n\n\
/// Build a duration.\n\
pub fn make_duration(secs: u64, nanos: u32) -> std::time::Duration { std::time::Duration::new(secs, nanos) }\n\n\
/// Read duration seconds.\n\
pub fn duration_secs(d: std::time::Duration) -> u64 { d.as_secs() }\n\n\
/// Read duration nanoseconds.\n\
pub fn duration_nanos(d: std::time::Duration) -> u32 { d.subsec_nanos() }\n\n\
/// Return the epoch.\n\
pub fn epoch() -> std::time::SystemTime { std::time::UNIX_EPOCH }\n\n\
/// Check the epoch.\n\
pub fn is_epoch(t: std::time::SystemTime) -> bool { t == std::time::UNIX_EPOCH }\n\n\
/// Round trip a path buffer.\n\
pub fn make_path(s: String) -> std::path::PathBuf { std::path::PathBuf::from(s) }\n\n\
/// Read a path buffer.\n\
pub fn path_name(p: std::path::PathBuf) -> String { p.to_string_lossy().into_owned() }\n\n\
/// Check a borrowed path.\n\
pub fn check_path(p: &std::path::Path) -> bool { p.to_string_lossy() == \"abc\" }\n\n\
/// Round trip an owned OS string.\n\
pub fn make_os(s: String) -> std::ffi::OsString { std::ffi::OsString::from(s) }\n\n\
/// Measure an owned OS string.\n\
pub fn os_len(s: std::ffi::OsString) -> usize { s.to_string_lossy().len() }\n\n\
/// Check a borrowed OS string.\n\
pub fn check_os(s: &std::ffi::OsStr) -> bool { s.to_string_lossy() == \"xyz\" }\n\n\
/// Measure a borrowed string.\n\
pub fn cow_len(s: std::borrow::Cow<'_, str>) -> usize { s.len() }\n\n\
/// Sum a half open range.\n\
pub fn range_sum(r: std::ops::Range<u32>) -> u32 { r.start + r.end }\n\n\
/// Sum an inclusive range.\n\
pub fn inclusive_sum(r: std::ops::RangeInclusive<u32>) -> u32 { r.start() + r.end() }\n\n\
/// Return an optional duration.\n\
pub fn maybe_duration(flag: bool) -> Option<std::time::Duration> { if flag { Some(std::time::Duration::new(7, 9)) } else { None } }\n\n\
/// Return a nested result.\n\
pub fn nested(ok: bool) -> Result<Result<i32, i32>, i32> { if ok { Ok(Ok(11)) } else { Ok(Err(22)) } }\n";

const MAIN: &str = "\
import { bumpU8, bumpI16, bumpNonzero, bumpUsize, wrapAdd, wrapU16, makeDuration, durationSecs, durationNanos, epoch, isEpoch,\n\
         makePath, pathName, checkPath, makeOs, osLen, checkOs, cowLen,\n\
         rangeSum, inclusiveSum, maybeDuration, nested, RangeU32, RangeInclusiveU32 } from \"probe\"\n\n\
fn Main(): Int {\n\
    if bumpU8(4) != 5 { return 1 }\n\
    if bumpI16(9) != 10 { return 2 }\n\
    if bumpNonzero(20) != 21 { return 3 }\n\
    if bumpUsize(31) != 32 { return 4 }\n\
    if wrapAdd(7) != 12 { return 5 }\n\
    if wrapU16(65534) != 1 { return 6 }\n\
    let d = makeDuration(12, 34)\n\
    if durationSecs(d) != 12 { return 7 }\n\
    if durationNanos(d) != 34 { return 8 }\n\
    let t = epoch()\n\
    if !isEpoch(t) { return 9 }\n\
    if makePath(\"abc\") != \"abc\" { return 10 }\n\
    if pathName(\"xy\") != \"xy\" { return 11 }\n\
    if !checkPath(\"abc\") { return 12 }\n\
    if makeOs(\"xyz\") != \"xyz\" { return 13 }\n\
    if osLen(\"abcd\") != 4 { return 14 }\n\
    if !checkOs(\"xyz\") { return 15 }\n\
    if cowLen(\"hello\") != 5 { return 16 }\n\
    if rangeSum(RangeU32(3, 4)) != 7 { return 17 }\n\
    if inclusiveSum(RangeInclusiveU32(5, 6)) != 11 { return 18 }\n\
    let m = maybeDuration(true)\n\
    if m == null { return 19 }\n\
    if durationSecs(m) != 7 { return 20 }\n\
    if maybeDuration(false) != null { return 21 }\n\
    let n = nested(true)\n\
    if !n.isOk() { return 22 }\n\
    return 0\n\
}\n";

#[test]
fn std_value_shapes_round_trip_on_the_llvm_release_path() {
    let base = scratch::dir("rust-dep-std-value-shapes");
    let app = setup(&base, "std_value_shapes_dep", LIB);
    write(&app.join("src/main.rnx"), MAIN);
    let wrapper = build(&app, "std_value_shapes_dep");
    assert!(wrapper.contains("fn bumpU8(v: Int): Int"), "{wrapper}");
    assert!(wrapper.contains("pub struct RangeU32 {"), "{wrapper}");
    assert!(wrapper.contains("std::ops::RangeInclusive::new({start}, {end})") || wrapper.contains("fn inclusiveSum(r: RangeInclusiveU32): Int"), "{wrapper}");
    assert!(wrapper.contains("export class Duration {"), "{wrapper}");
    assert!(wrapper.contains("export class SystemTime {"), "{wrapper}");
    assert!(wrapper.contains("fn makePath(s: String): String"), "{wrapper}");
}
