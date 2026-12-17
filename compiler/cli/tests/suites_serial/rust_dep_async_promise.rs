use crate::scratch;
use std::path::Path;
use std::process::Command;

fn write(path: &Path, text: &str) {
    std::fs::write(path, text).unwrap();
}

const RUST_CRATE: &str = "/// A handle built asynchronously.\n\
pub struct Token { value: i32 }\n\n\
impl Token {\n    /// Read the stored value.\n    pub fn token_value(&self) -> i32 { self.value }\n}\n\n\
/// Double a number asynchronously.\n\
pub async fn double(value: i32) -> i32 { value * 2 }\n\n\
/// Build a token asynchronously.\n\
pub async fn make_token(seed: i32) -> Token { Token { value: seed } }\n\n\
/// Divide two numbers asynchronously.\n\
pub async fn divide(a: i32, b: i32) -> Result<i32, String> {\n    \
if b == 0 { return Err(\"division by zero\".to_string()) }\n    \
Ok(a / b)\n}\n\n\
/// Panic from inside a future.\n\
pub async fn boom() -> i32 { panic!(\"async boom\") }\n\n\
/// Never becomes ready on its own.\n\
pub async fn never_ready() -> i32 { std::future::pending().await }\n\n\
use std::future::Future;\n\
use std::pin::Pin;\n\
use std::sync::atomic::{AtomicUsize, Ordering};\n\
use std::sync::Arc;\n\
use std::task::{Context, Poll};\n\
use std::time::Duration;\n\n\
struct HelperWoken {\n    \
polls: Arc<AtomicUsize>,\n\
}\n\n\
impl Future for HelperWoken {\n    \
type Output = i32;\n\n    \
fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<i32> {\n        \
if self.polls.fetch_add(1, Ordering::SeqCst) > 0 { return Poll::Ready(42) }\n        \
let waker = cx.waker().clone();\n        \
std::thread::spawn(move || {\n            \
std::thread::sleep(Duration::from_millis(20));\n            \
waker.wake();\n        \
});\n        \
Poll::Pending\n    \
}\n\
}\n\n\
/// Suspends once, then completes after a helper thread wakes it.\n\
pub async fn woken_once() -> i32 {\n    \
HelperWoken { polls: Arc::new(AtomicUsize::new(0)) }.await\n\
}\n";

const MAIN: &str = "import { double, makeToken, divide, boom, neverReady, wokenOnce, Token } from \"probe\"\n\
\n\
async fn Main(): Int {\n    \
let doubled = await double(21)\n    \
if doubled != 42 { return 1 }\n\n    \
let token: Token = await makeToken(7)\n    \
if token.tokenValue() != 7 { return 2 }\n\n    \
let divided = divide(10, 2)\n    \
let dividedValue = await divided\n    \
if dividedValue != 5 { return 3 }\n\n    \
let failed = divide(1, 0)\n    \
let reason: String = await failed.catchReject<String>((e: String): String => e)\n    \
if reason != \"division by zero\" { return 4 }\n\n    \
let panicked = boom()\n    \
let panicReason: String = await panicked.catchReject<String>((e: String): String => e)\n    \
if !panicReason.contains(\"async boom\") { return 5 }\n\n    \
let pending = neverReady()\n    \
pending.cancel(\"cancelled by main\")\n    \
let cancelReason: String = await pending.catchReject<String>((e: String): String => e)\n    \
if cancelReason != \"cancelled by main\" { return 6 }\n\n    \
let woken = wokenOnce()\n    \
let deadline = Promise.timeout<Int>(2000)\n    \
let racers: Array<Promise<Int>> = [woken, deadline]\n    \
let woke: Int = await Promise.race<Int>(racers).catchReject<Int>((e: String): Int => -1)\n    \
if woke != 42 { return 7 }\n\n    \
println!(\"promise bridge ok\")\n    \
return 0\n}\n";

const ECHO_CRATE: &str = "/// Echo text as a JSON string literal.\n\
pub async fn json_echo(text: String) -> String { format!(\"\\\"{}\\\"\", text) }\n\n\
/// Echo text or reject when it is empty.\n\
pub async fn checked_echo(text: String) -> Result<String, String> {\n    \
if text.is_empty() { return Err(\"empty text\".to_string()) }\n    \
Ok(format!(\"\\\"{}\\\"\", text))\n}\n";

const ECHO_MAIN: &str = "import { jsonEcho, checkedEcho } from \"probe\"\n\
\n\
async fn Main(): Int {\n    \
let echoed: String = await jsonEcho(\"hi\")\n    \
if echoed != \"\\\"hi\\\"\" { return 1 }\n    \
let checked: String = await checkedEcho(\"ok\")\n    \
if checked != \"\\\"ok\\\"\" { return 2 }\n    \
let rejected = checkedEcho(\"\")\n    \
let reason: String = await rejected.catchReject<String>((e: String): String => e)\n    \
if reason != \"empty text\" { return 3 }\n    \
println!(\"echo bridge ok\")\n    \
return 0\n}\n";

fn make_project(tag: &str, package: &str, crate_src: &str, main_src: &str) -> scratch::Scratch {
    let base = scratch::dir(tag);
    let app = base.join("app");
    let crate_dir = app.join("crate");
    std::fs::create_dir_all(crate_dir.join("src")).unwrap();
    write(
        &crate_dir.join("Cargo.toml"),
        &format!("[package]\nname = \"{package}\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n[workspace]\n"),
    );
    write(&crate_dir.join("src/lib.rs"), crate_src);
    std::fs::create_dir_all(app.join("src")).unwrap();
    write(
        &app.join("Project.config"),
        &"export default {\n    project: { name: \"async-promise-app\", version: \"0.1.0\" },\n    entries: { main: \"src/main.rnx\" },\n    permissions: [\"term:write\", \"c-ffi:rnx_rust_bridge\", \"raw-pointers\"],\n    dependencies: { probe: { rust: { path: \"crate\" }, package: \"async_promise_dep\", \"async\": \"promise\" } }\n}\n"
            .replace("async_promise_dep", package),
    );
    write(&app.join("src/main.rnx"), main_src);
    base
}

fn generated_text(app: &Path, suffix: &str, marker: &str) -> String {
    let root = app.join(".rnx-cache/rust-bridge");
    let candidates: Vec<_> = std::fs::read_dir(&root)
        .unwrap()
        .filter_map(|entry| entry.ok().map(|entry| entry.path().join(suffix)))
        .filter(|path| path.is_file())
        .collect();
    candidates
        .into_iter()
        .filter_map(|path| std::fs::read_to_string(path).ok())
        .find(|text| text.contains(marker))
        .unwrap_or_default()
}

fn rnx_command() -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_rnx"));
    // The non-LTO static linker resolves the runtime's panic=abort symbols,
    // so panic=unwind bridges stay on the thin-LTO lld path in these probes.
    command
        .env_remove("RNX_RUST_LTO")
        .env("RNX_RUST_LTO_MODE", "thin");
    command
}

#[test]
fn rust_async_fns_settle_promises_and_cancel() {
    let base = make_project("rust-dep-async-promise", "async_promise_dep", RUST_CRATE, MAIN);
    let app = base.join("app");
    let lock = rnx_command().arg("lock").current_dir(&app).output().unwrap();
    assert!(lock.status.success(), "lock failed: {}", String::from_utf8_lossy(&lock.stderr));

    let wrapper = std::fs::read_to_string(app.join(".rnx-cache/rust-bridge/wrappers/probe.rnx")).unwrap();
    assert!(wrapper.contains("fn double(value: Int): Promise<Int>"), "{wrapper}");
    assert!(wrapper.contains("Promise.withResolvers<Int>()"), "{wrapper}");
    assert!(wrapper.contains("let settle = wr.promise"), "{wrapper}");
    assert!(wrapper.contains("let done = (payload: Any, flag: Int, error: Int): Void =>"), "{wrapper}");
    assert!(wrapper.contains("wr.promise.bindFuture(id)"), "{wrapper}");
    assert!(wrapper.contains("rustDouble(value, done)"), "{wrapper}");
    assert!(wrapper.contains("fn makeToken(seed: Int): Promise<Token>"), "{wrapper}");
    assert!(wrapper.contains("Token.wrap(payload as Int)"), "{wrapper}");

    let build = rnx_command().arg("build").current_dir(&app).output().unwrap();
    assert!(build.status.success(), "build failed: {}", String::from_utf8_lossy(&build.stderr));

    let bridge = generated_text(&app, "src/lib.rs", "rnx_future_probe_double");
    assert!(bridge.contains("rnx_future_probe_double"), "{bridge}");
    assert!(bridge.contains("__rnx_future_start"), "{bridge}");
    assert!(bridge.contains("poll_rnx_probe_double as i64"), "{bridge}");
    assert!(bridge.contains("drop_rnx_probe_double as i64"), "{bridge}");
    assert!(bridge.contains("__rnx_sched_register3(__done as u64)"), "{bridge}");
    assert!(bridge.contains("rnx_future_poll_trampoline"), "{bridge}");
    assert!(bridge.contains("fn rnx_any_unbox(any: u64) -> u64"), "{bridge}");
    assert!(bridge.contains("let id = unsafe { rnx_any_unbox(value) }"), "{bridge}");
    assert!(bridge.contains("__rnx_future_poll(id as i64)"), "{bridge}");
    assert!(bridge.contains("RNX_FUTURE_POLL"), "{bridge}");
    assert!(!bridge.contains("rnx_block_on"), "{bridge}");

    for backend in ["interpreter", "cranelift", "llvm"] {
        let output = rnx_command()
            .args(["run", "--backend", backend])
            .arg(app.join("src/main.rnx"))
            .current_dir(&app)
            .env("NO_COLOR", "1")
            .output()
            .unwrap();
        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);
        if backend == "interpreter" && !output.status.success() {
            // The interpreter cannot pass an rnx closure to a foreign call yet.
            assert!(format!("{stderr}{stdout}").contains("foreign calls need Int, Bool, or Pointer arguments"), "{stderr}{stdout}");
            continue;
        }
        assert!(output.status.success(), "{backend} run failed: {stderr}{stdout}");
        assert_eq!(stdout.trim(), "promise bridge ok", "{backend} stdout mismatch: {stdout}");
    }

    let exe = app.join(".rnx-cache/build/release/async-promise-app");
    let output = Command::new(&exe).env("NO_COLOR", "1").output().unwrap();
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert_eq!(output.status.code(), Some(0), "aot failed: {stderr}{stdout}");
    assert_eq!(stdout.trim(), "promise bridge ok", "aot stdout mismatch: {stdout}");
}

#[test]
fn rust_async_fns_lift_string_arguments_into_promises() {
    let base = make_project("rust-dep-async-promise-echo", "async_promise_echo_dep", ECHO_CRATE, ECHO_MAIN);
    let app = base.join("app");
    let lock = rnx_command().arg("lock").current_dir(&app).output().unwrap();
    assert!(lock.status.success(), "lock failed: {}", String::from_utf8_lossy(&lock.stderr));

    let wrapper = std::fs::read_to_string(app.join(".rnx-cache/rust-bridge/wrappers/probe.rnx")).unwrap();
    assert!(wrapper.contains("fn jsonEcho(text: String): Promise<String>"), "{wrapper}");
    assert!(wrapper.contains("let text_bytes = ByteBuffer.fromString(text)"), "{wrapper}");
    assert!(wrapper.contains("let text_ptr: Int = text_bytes.address()"), "{wrapper}");
    assert!(wrapper.contains("let text_len: Int = text_bytes.length()"), "{wrapper}");
    assert!(wrapper.contains("rustJsonEcho(text_ptr, text_len, done)"), "{wrapper}");
    assert!(wrapper.contains("fn checkedEcho(text: String): Promise<String>"), "{wrapper}");
    assert!(wrapper.contains("rustCheckedEcho(text_ptr, text_len, done)"), "{wrapper}");

    let build = rnx_command().arg("build").current_dir(&app).output().unwrap();
    assert!(build.status.success(), "build failed: {}", String::from_utf8_lossy(&build.stderr));

    let bridge = generated_text(&app, "src/lib.rs", "rnx_future_probe_json_echo");
    assert!(bridge.contains("rnx_future_probe_json_echo"), "{bridge}");
    assert!(bridge.contains("text_ptr: i64, text_len: i64"), "{bridge}");
    assert!(bridge.contains("rnx_future_probe_checked_echo"), "{bridge}");

    for backend in ["cranelift", "llvm"] {
        let output = rnx_command()
            .args(["run", "--backend", backend])
            .arg(app.join("src/main.rnx"))
            .current_dir(&app)
            .env("NO_COLOR", "1")
            .output()
            .unwrap();
        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(output.status.success(), "{backend} run failed: {stderr}{stdout}");
        assert_eq!(stdout.trim(), "echo bridge ok", "{backend} stdout mismatch: {stdout}");
    }

    let exe = app.join(".rnx-cache/build/release/async-promise-app");
    let output = Command::new(&exe).env("NO_COLOR", "1").output().unwrap();
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert_eq!(output.status.code(), Some(0), "aot failed: {stderr}{stdout}");
    assert_eq!(stdout.trim(), "echo bridge ok", "aot stdout mismatch: {stdout}");
}

const UNUSED_CRATE: &str = "/// Called by the entry.\n\
pub async fn double(value: i32) -> i32 { value * 2 }\n\n\
/// Wrapped but never called by the entry.\n\
pub async fn unused_six(value: i32) -> i32 { value + 6 }\n";

const UNUSED_MAIN: &str = "import { double } from \"probe\"\n\
\n\
async fn Main(): Int {\n    \
let value = await double(21)\n    \
if value != 42 { return 1 }\n    \
println!(\"unused import ok\")\n    \
return 0\n}\n";

#[test]
fn unused_rust_import_does_not_bind_a_missing_foreign_symbol() {
    let base = scratch::dir("rust-dep-async-unused");
    let app = base.join("app");
    let crate_dir = app.join("crate");
    std::fs::create_dir_all(crate_dir.join("src")).unwrap();
    write(&crate_dir.join("Cargo.toml"), "[package]\nname = \"async_unused_dep\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n[workspace]\n");
    write(&crate_dir.join("src/lib.rs"), UNUSED_CRATE);
    std::fs::create_dir_all(app.join("src")).unwrap();
    write(
        &app.join("Project.config"),
        "export default {\n    project: { name: \"async-unused-app\", version: \"0.1.0\" },\n    entries: { main: \"src/main.rnx\" },\n    permissions: [\"term:write\", \"c-ffi:rnx_rust_bridge\", \"raw-pointers\"],\n    dependencies: { probe: { rust: { path: \"crate\" }, package: \"async_unused_dep\", \"async\": \"promise\" } }\n}\n",
    );
    write(&app.join("src/main.rnx"), UNUSED_MAIN);
    let lock = rnx_command().arg("lock").current_dir(&app).output().unwrap();
    assert!(lock.status.success(), "lock failed: {}", String::from_utf8_lossy(&lock.stderr));

    let wrapper = std::fs::read_to_string(app.join(".rnx-cache/rust-bridge/wrappers/probe.rnx")).unwrap();
    assert!(wrapper.contains("rustUnusedSix("), "{wrapper}");
    let build = rnx_command().arg("build").current_dir(&app).output().unwrap();
    assert!(build.status.success(), "build failed: {}", String::from_utf8_lossy(&build.stderr));

    let bridge = generated_text(&app, "src/lib.rs", "rnx_future_probe_double");
    assert!(bridge.contains("rnx_future_probe_double"), "{bridge}");
    assert!(!bridge.contains("rnx_future_probe_unused_six"), "{bridge}");

    for backend in ["cranelift", "llvm"] {
        let output = rnx_command()
            .args(["run", "--backend", backend])
            .arg(app.join("src/main.rnx"))
            .current_dir(&app)
            .env("NO_COLOR", "1")
            .output()
            .unwrap();
        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(output.status.success(), "{backend} run failed: {stderr}{stdout}");
        assert_eq!(stdout.trim(), "unused import ok", "{backend} stdout mismatch: {stdout}");
    }
}
