use super::common::*;
use super::guard;
use super::collections::*;
use std::sync::atomic::{AtomicBool, Ordering};

static MISSING_ARG_WARNED: AtomicBool = AtomicBool::new(false);

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_print_str(ptr: *const u8, len: usize) {
    if ptr.is_null() || len == 0 {
        return;
    }
    unsafe {
        let bytes = std::slice::from_raw_parts(ptr, len);
        let text = String::from_utf8_lossy(bytes);
        let _ = write!(std::io::stdout(), "{text}");
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn rnx_print_i64(val: i64) {
    let _ = write!(std::io::stdout(), "{val}");
}

fn dec_u64_str(mut v: u64, buf: &mut [u8; 20]) -> &str {
    let mut i = buf.len();
    if v == 0 {
        i -= 1;
        buf[i] = b'0';
    } else {
        while v > 0 {
            i -= 1;
            buf[i] = b'0' + (v % 10) as u8;
            v /= 10;
        }
    }
    unsafe { std::str::from_utf8_unchecked(&buf[i..]) }
}

fn dec_i64_str(v: i64, buf: &mut [u8; 20]) -> &str {
    let neg = v < 0;
    let mut mag = v.unsigned_abs();
    let mut i = buf.len();
    if mag == 0 {
        i -= 1;
        buf[i] = b'0';
    } else {
        while mag > 0 {
            i -= 1;
            buf[i] = b'0' + (mag % 10) as u8;
            mag /= 10;
        }
    }
    if neg {
        i -= 1;
        buf[i] = b'-';
    }
    unsafe { std::str::from_utf8_unchecked(&buf[i..]) }
}

struct IoFmt<'a, W: std::io::Write + ?Sized> {
    out: &'a mut W,
}

impl<W: std::io::Write + ?Sized> core::fmt::Write for IoFmt<'_, W> {
    fn write_str(&mut self, s: &str) -> core::fmt::Result {
        std::io::Write::write_all(self.out, s.as_bytes()).map_err(|_| core::fmt::Error)
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_print_val(bits: u64, tag: u32) {
    let mut buf = [0u8; 20];
    let mut stdout = std::io::stdout();
    match tag {
        TAG_INT => {
            let text = dec_i64_str(bits as i64, &mut buf);
            let _ = write!(stdout, "{text}");
        }
        TAG_UINT => {
            let text = dec_u64_str(bits, &mut buf);
            let _ = write!(stdout, "{text}");
        }
        TAG_BOOL => {
            let _ = write!(stdout, "{}", if bits != 0 { "true" } else { "false" });
        }
        TAG_FLOAT => {
            let mut w = IoFmt { out: &mut stdout };
            fmt_float_into(f64::from_bits(bits), &mut w);
        }
        TAG_STR => {
            if bits == 0 {
                let _ = write!(stdout, "null");
            } else {
                let text = String::from_utf8_lossy(str_bytes(bits as *const u8));
                let _ = write!(stdout, "{text}");
            }
        }
        _ => {
            if bits == 0 {
                let _ = write!(stdout, "null");
            } else if let Some(inner) = any_box_tag(bits) {
                let payload = unsafe { rnx_any_unbox(bits) };
                match inner {
                    TAG_INT => {
                        let text = dec_i64_str(payload as i64, &mut buf);
                        let _ = write!(stdout, "{text}");
                    }
                    TAG_UINT => {
                        let text = dec_u64_str(payload, &mut buf);
                        let _ = write!(stdout, "{text}");
                    }
                    TAG_BOOL => {
                        let _ = write!(stdout, "{}", if payload != 0 { "true" } else { "false" });
                    }
                    TAG_STR => {
                        if payload == 0 {
                            let _ = write!(stdout, "null");
                        } else {
                            let text = String::from_utf8_lossy(str_bytes(payload as *const u8));
                            let _ = write!(stdout, "{text}");
                        }
                    }
                    _ => {
                        let mut w = IoFmt { out: &mut stdout };
                        fmt_float_into(f64::from_bits(payload), &mut w);
                    }
                }
            } else {
                let text = super::pretty::pretty_any_colored(bits, 1);
                let _ = write!(stdout, "{text}");
            }
        }
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn __rnx_stdout_write_all(ptr: *const u8, len: usize) -> i64 {
    if ptr.is_null() || len == 0 {
        return 0;
    }
    unsafe {
        let bytes = std::slice::from_raw_parts(ptr, len);
        let stdout = std::io::stdout();
        let mut locked = stdout.lock();
        // No explicit flush: the shared LineWriter buffer must flush
        // exactly when the rnx_print_* writes into it flush, or
        // mixed Rust/wrapper stdout ordering diverges.
        match locked.write_all(bytes) {
            Ok(()) => len as i64,
            Err(_) => -1,
        }
    }
}

#[cfg(test)]
mod print_val_tests {
    use super::*;

    #[test]
    fn dec_helpers_match_to_string() {
        let mut buf = [0u8; 20];
        for v in [0i64, 1, -1, 42, -5, 100, -100, i64::MAX, i64::MIN, i64::MIN + 1] {
            assert_eq!(dec_i64_str(v, &mut buf), v.to_string().as_str());
        }
        for v in [0u64, 1, 7, 42, 100, u64::MAX, u64::MAX - 1] {
            assert_eq!(dec_u64_str(v, &mut buf), v.to_string().as_str());
        }
        assert_eq!(dec_i64_str(i64::MIN, &mut buf), "-9223372036854775808");
        assert_eq!(dec_u64_str(u64::MAX, &mut buf), "18446744073709551615");
    }
}

#[cfg(test)]
mod stdout_write_all_tests {
    use super::*;

    fn run_child(mode: &str) -> std::process::Output {
        let exe = std::env::current_exe().unwrap();
        std::process::Command::new(&exe)
            .args(["stdout_write_all_child_process", "--nocapture"])
            .env("RNX_10AZ_STDOUT_CHILD", mode)
            .output()
            .unwrap()
    }

    #[test]
    fn stdout_write_all_null_zero_noop() {
        let byte = [b'x'];
        assert_eq!(unsafe { __rnx_stdout_write_all(std::ptr::null(), 5) }, 0);
        assert_eq!(unsafe { __rnx_stdout_write_all(std::ptr::null(), 0) }, 0);
        assert_eq!(unsafe { __rnx_stdout_write_all(byte.as_ptr(), 0) }, 0);
    }

    #[test]
    fn stdout_write_all_child_process() {
        let mode = std::env::var("RNX_10AZ_STDOUT_CHILD").unwrap_or_default();
        if !mode.is_empty() {
            match mode.as_str() {
                "basics" => {
                    let payload = b"hello\0world\n";
                    let ret = unsafe { __rnx_stdout_write_all(payload.as_ptr(), payload.len()) };
                    println!("ret={ret}");
                }
                "nullzero" => {
                    let byte = [b'x'];
                    let a = unsafe { __rnx_stdout_write_all(std::ptr::null(), 5) };
                    let b = unsafe { __rnx_stdout_write_all(std::ptr::null(), 0) };
                    let c = unsafe { __rnx_stdout_write_all(byte.as_ptr(), 0) };
                    let mark = b"MARK\n";
                    let d = unsafe { __rnx_stdout_write_all(mark.as_ptr(), mark.len()) };
                    println!("rets={a},{b},{c},{d}");
                }
                "large" => {
                    let pat = b"0123456789abcdef";
                    let mut payload = Vec::with_capacity(100_000);
                    while payload.len() < 100_000 {
                        payload.extend_from_slice(pat);
                    }
                    payload.truncate(100_000);
                    let head = b"BEGIN-LARGE\n";
                    let tail = b"\nEND-LARGE\n";
                    let ra = unsafe { __rnx_stdout_write_all(head.as_ptr(), head.len()) };
                    let rb = unsafe { __rnx_stdout_write_all(payload.as_ptr(), payload.len()) };
                    let rc = unsafe { __rnx_stdout_write_all(tail.as_ptr(), tail.len()) };
                    println!("rets={ra},{rb},{rc}");
                }
                "interleave-entry" => {
                    let mut out = std::io::stdout();
                    let _ = out.write_all(b"R1-NO-NL");
                    let mid = b"W1";
                    let ret = unsafe { __rnx_stdout_write_all(mid.as_ptr(), mid.len()) };
                    let _ = out.write_all(b"R2-NL\n");
                    println!("ret={ret}");
                }
                "interleave-rust" => {
                    let mut out = std::io::stdout();
                    let _ = out.write_all(b"R1-NO-NL");
                    let _ = out.write_all(b"W1");
                    let _ = out.write_all(b"R2-NL\n");
                    println!("ret=rust");
                }
                #[cfg(target_os = "linux")]
                "sigpipe" => {
                    unsafe extern "C" {
                        fn signal(signum: i32, handler: usize) -> usize;
                        fn pipe(fds: *mut i32) -> i32;
                        fn dup(oldfd: i32) -> i32;
                        fn dup2(oldfd: i32, newfd: i32) -> i32;
                        fn close(fd: i32) -> i32;
                    }
                    const SIGPIPE: i32 = 13;
                    const SIG_IGN: usize = 1;
                    unsafe {
                        let before = signal(SIGPIPE, SIG_IGN);
                        let saved = dup(1);
                        assert!(saved >= 0);
                        let mut fds = [0i32; 2];
                        assert_eq!(pipe(fds.as_mut_ptr()), 0);
                        assert_eq!(dup2(fds[1], 1), 1);
                        close(fds[0]);
                        close(fds[1]);
                        let payload = b"PIPE\n";
                        let ret = __rnx_stdout_write_all(payload.as_ptr(), payload.len());
                        let after = signal(SIGPIPE, SIG_IGN);
                        assert_eq!(dup2(saved, 1), 1);
                        close(saved);
                        println!("ret={ret} before={before} after={after}");
                    }
                }
                _ => {}
            }
            return;
        }

        let basics = run_child("basics");
        let basics_out = String::from_utf8_lossy(&basics.stdout).into_owned();
        assert!(basics.status.success(), "basics child: {basics_out}");
        assert!(
            basics_out.contains("hello\u{0}world\nret=12"),
            "basics child stdout `{basics_out}`"
        );

        let nullzero = run_child("nullzero");
        let nullzero_out = String::from_utf8_lossy(&nullzero.stdout).into_owned();
        assert!(nullzero.status.success(), "nullzero child: {nullzero_out}");
        assert!(nullzero_out.contains("MARK\n"), "nullzero child stdout `{nullzero_out}`");
        assert!(
            nullzero_out.contains("rets=0,0,0,5"),
            "nullzero child stdout `{nullzero_out}`"
        );

        let large = run_child("large");
        assert!(large.status.success(), "large child failed");
        let large_bytes = &large.stdout;
        let begin = b"BEGIN-LARGE\n";
        let tail = b"\nEND-LARGE\n";
        let start = large_bytes
            .windows(begin.len())
            .position(|w| w == begin)
            .expect("large child missing begin sentinel");
        let body_start = start + begin.len();
        let end = large_bytes[body_start..]
            .windows(tail.len())
            .position(|w| w == tail)
            .expect("large child missing end sentinel")
            + body_start;
        let pat = b"0123456789abcdef";
        let mut expected = Vec::with_capacity(100_000);
        while expected.len() < 100_000 {
            expected.extend_from_slice(pat);
        }
        expected.truncate(100_000);
        assert_eq!(&large_bytes[body_start..end], expected.as_slice());
        let large_out = String::from_utf8_lossy(large_bytes).into_owned();
        assert!(
            large_out.contains("rets=12,100000,11"),
            "large child rets missing in `{}`",
            &large_out[large_out.len().saturating_sub(200)..]
        );

        let entry = run_child("interleave-entry");
        let entry_out = String::from_utf8_lossy(&entry.stdout).into_owned();
        assert!(entry.status.success(), "interleave-entry child: {entry_out}");
        assert!(
            entry_out.contains("R1-NO-NLW1R2-NL\nret=2"),
            "interleave-entry child stdout `{entry_out}`"
        );
        let rust = run_child("interleave-rust");
        let rust_out = String::from_utf8_lossy(&rust.stdout).into_owned();
        assert!(rust.status.success(), "interleave-rust child: {rust_out}");
        assert!(
            rust_out.contains("R1-NO-NLW1R2-NL\n"),
            "interleave-rust child stdout `{rust_out}`"
        );

        #[cfg(target_os = "linux")]
        {
            let sigpipe = run_child("sigpipe");
            let sigpipe_out = String::from_utf8_lossy(&sigpipe.stdout).into_owned();
            assert!(
                sigpipe.status.success(),
                "sigpipe child killed or failed: status {:?} stdout `{sigpipe_out}`",
                sigpipe.status
            );
            assert!(
                sigpipe_out.contains("ret=-1 before=1 after=1"),
                "sigpipe child stdout `{sigpipe_out}`"
            );
        }
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn rnx_io_warn_missing_arg() {
    if MISSING_ARG_WARNED.swap(true, Ordering::SeqCst) {
        return;
    }
    let _ = writeln!(
        std::io::stderr(),
        "rnx: format string has more `{{}}` placeholders than arguments"
    );
}

#[cfg(any(debug_assertions, rnx_panic_backtrace, test))]
fn parse_panic_backtrace_env(env: Option<&str>) -> bool {
    match env {
        Some("1") | Some("true") => true,
        Some(_) => false,
        None => cfg!(any(debug_assertions, rnx_panic_backtrace)),
    }
}

#[cfg(any(debug_assertions, rnx_panic_backtrace))]
pub(crate) fn panic_backtrace_enabled() -> bool {
    static ENABLED: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ENABLED.get_or_init(|| {
        parse_panic_backtrace_env(std::env::var("RNX_PANIC_BACKTRACE").ok().as_deref())
    })
}

pub type RnxPanicHandlerFn = unsafe extern "C" fn(*const u8);

static PANIC_HANDLER: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
static PANIC_HANDLER_INSTALLED: AtomicBool = AtomicBool::new(false);

thread_local! {
    static IN_PANIC_HANDLER: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Installs the handler `rnx_panic` dispatches to before its default
/// print-and-abort path. Set-once like `rnx_set_allocator`: the first
/// non-null handler wins, a null call keeps the default path, and a
/// second non-null call aborts directly instead of dispatching through
/// the installed handler. The handler receives the panic message as a
/// fresh rnx string; it runs on the panicking thread, and an allocation
/// failure while building that string falls back to the default path.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_set_panic_handler(handler: Option<RnxPanicHandlerFn>) {
    let Some(found) = handler else {
        return;
    };
    if PANIC_HANDLER_INSTALLED.swap(true, Ordering::SeqCst) {
        let _ = writeln!(
            std::io::stderr(),
            "rnx_panic: panic handler already installed"
        );
        std::process::abort();
    }
    PANIC_HANDLER.store(found as *const () as usize, Ordering::Release);
}

/// Embedder-only: clear the installed handler so a later program in the
/// same process can install its own. The caller must have dropped every
/// value from the previous run, mirroring `reset_allocator`.
pub fn reset_panic_handler() {
    PANIC_HANDLER.store(0, Ordering::Release);
    PANIC_HANDLER_INSTALLED.store(false, Ordering::SeqCst);
}

#[cfg(test)]
pub(crate) fn reset_panic_handler_for_test() {
    reset_panic_handler();
}

pub(crate) fn panic_handler_active() -> Option<RnxPanicHandlerFn> {
    let addr = PANIC_HANDLER.load(Ordering::Acquire);
    if addr == 0 {
        None
    } else {
        Some(unsafe { std::mem::transmute::<usize, RnxPanicHandlerFn>(addr) })
    }
}

pub(crate) fn try_dispatch_panic_handler(msg: &str) -> bool {
    let in_handler = IN_PANIC_HANDLER.with(|flag| flag.get());
    if in_handler {
        return false;
    }
    let Some(handler) = panic_handler_active() else {
        return false;
    };
    // The flag is set before alloc_str: building the handler string
    // allocates, and an allocation failure there panics through
    // rnx_alloc; with the flag already set that nested panic skips
    // dispatch and takes the default print-and-abort path instead of
    // recursing into another handler-string allocation.
    IN_PANIC_HANDLER.with(|flag| flag.set(true));
    let text = alloc_str(msg);
    if text.is_null() {
        IN_PANIC_HANDLER.with(|flag| flag.set(false));
        return false;
    }
    unsafe { handler(text) };
    IN_PANIC_HANDLER.with(|flag| flag.set(false));
    true
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_panic(msg_ptr: *const u8, msg_len: usize) -> ! {
    let msg = if msg_ptr.is_null() || msg_len == 0 {
        "<null>".to_string()
    } else {
        unsafe {
            let bytes = std::slice::from_raw_parts(msg_ptr, msg_len);
            String::from_utf8_lossy(bytes).into_owned()
        }
    };
    if super::export::export_depth() > 0 {
        super::export::export_trap(msg.clone());
    }
    if try_dispatch_panic_handler(&msg) {
        let _ = writeln!(std::io::stderr(), "rnx panic: {msg}");
        std::process::abort();
    }
    let _ = writeln!(std::io::stderr(), "rnx panic: {msg}");
    #[cfg(any(debug_assertions, rnx_panic_backtrace))]
    if panic_backtrace_enabled() {
        let trace = std::backtrace::Backtrace::capture();
        if matches!(trace.status(), std::backtrace::BacktraceStatus::Captured) {
            let _ = writeln!(std::io::stderr(), "{trace}");
        }
    }
    std::process::abort();
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_init(argc: i32, argv: *const *const u8) {
    guard::guard_install();
    let _ = &*GENREF_TABLE;
    if !argv.is_null() && argc > 0 {
        let mut args = Vec::with_capacity(argc as usize);
        for i in 0..argc as usize {
            let p = unsafe { *argv.add(i) };
            if p.is_null() {
                break;
            }
            let mut len = 0usize;
            while unsafe { *p.add(len) } != 0 {
                len += 1;
            }
            let bytes = unsafe { std::slice::from_raw_parts(p, len) };
            args.push(String::from_utf8_lossy(bytes).into_owned());
        }
        rnx_set_args(&args);
    }
}

pub(crate) static ENV_ARGS: std::sync::LazyLock<
    std::sync::Mutex<Option<std::sync::Arc<[String]>>>,
> = std::sync::LazyLock::new(|| std::sync::Mutex::new(None));

pub fn rnx_set_args(args: &[String]) {
    match ENV_ARGS.lock() {
        Ok(mut g) => *g = Some(std::sync::Arc::from(args)),
        Err(_) => {}
    }
}

pub(crate) fn env_args() -> std::sync::Arc<[String]> {
    match ENV_ARGS.lock() {
        Ok(mut g) => {
            if g.is_none() {
                *g = Some(std::sync::Arc::from(
                    std::env::args().collect::<Vec<String>>(),
                ));
            }
            g.clone().unwrap_or_else(|| std::sync::Arc::from([] as [String; 0]))
        }
        Err(_) => std::sync::Arc::from([] as [String; 0]),
    }
}

#[cfg(all(target_arch = "wasm32", not(reactor_stub)))]
mod wasm_clock {
    use wasm_bindgen::prelude::*;
    #[wasm_bindgen]
    unsafe extern "C" {
        // performance.now(): monotonic per spec, available on window and
        // worker scopes. Resolution is clamped by browsers (Spectre
        // mitigations); fine for elapsed-time measurement, never for
        // sub-microsecond timing.
        #[wasm_bindgen(js_namespace = ["performance"])]
        fn now() -> f64;
    }
    pub fn monotonic_nanos() -> u64 {
        (now() * 1_000_000.0) as u64
    }
}

#[cfg(all(target_arch = "wasm32", not(reactor_stub)))]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_clock_monotonic_nanos() -> u64 {
    // Same elapsed-since-first-call contract as native: T0 anchors the
    // origin so readings match the documented semantics.
    // NOTE: the direct-rustc archive build (reactor_stub, no third-party
    // crates) gets its definition from the reactor_wasm twin over
    // preview1 clock_time_get (10cj); this arm is the non-stub wasm build.
    static T0: std::sync::LazyLock<u64> = std::sync::LazyLock::new(wasm_clock::monotonic_nanos);
    wasm_clock::monotonic_nanos().saturating_sub(*T0)
}

#[cfg(not(target_arch = "wasm32"))]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_clock_monotonic_nanos() -> u64 {
    static T0: std::sync::LazyLock<std::time::Instant> =
        std::sync::LazyLock::new(std::time::Instant::now);
    T0.elapsed().as_nanos().min(u128::from(u64::MAX)) as u64
}

#[cfg(all(target_arch = "wasm32", not(reactor_stub)))]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_clock_wall_ms() -> i64 {
    // wasm32-unknown carries no wall-clock source in this runtime, so the
    // wall clock reads as the epoch there, matching freestanding targets.
    0
}

#[cfg(not(target_arch = "wasm32"))]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_clock_wall_ms() -> i64 {
    match std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH) {
        Ok(d) => d.as_millis().min(i64::MAX as u128) as i64,
        Err(_) => 0,
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_sleep_nanos(nanos: u64) {
    std::thread::sleep(std::time::Duration::from_nanos(nanos));
}

pub(crate) fn file_of(handle: *mut u8) -> Option<&'static mut std::fs::File> {
    if handle.is_null() || !file_is_live(handle) {
        return None;
    }
    #[cfg(target_arch = "wasm32")]
    if is_stdio_sentinel(handle) {
        return None;
    }
    Some(unsafe { &mut *(handle as *mut std::fs::File) })
}

const FILE_SHARDS: usize = 64;

fn file_hash(addr: usize) -> u64 {
    let mut x = ((addr >> 4) as u64).wrapping_add(0x9E3779B97F4A7C15);
    x = (x ^ (x >> 30)).wrapping_mul(0xBF58476D1CE4E5B9);
    x = (x ^ (x >> 27)).wrapping_mul(0x94D049BB133111EB);
    x ^ (x >> 31)
}

static FILES: std::sync::LazyLock<Vec<std::sync::RwLock<IntHashMap<usize, bool>>>> =
    std::sync::LazyLock::new(|| {
        (0..FILE_SHARDS).map(|_| std::sync::RwLock::new(IntHashMap::default())).collect()
    });

fn file_shard(addr: usize) -> &'static std::sync::RwLock<IntHashMap<usize, bool>> {
    &FILES[(file_hash(addr) as usize) & (FILE_SHARDS - 1)]
}

fn file_register(handle: *mut u8, readable: bool) {
    let mut g = file_shard(handle as usize).write().unwrap_or_else(|e| e.into_inner());
    match g.entry(handle as usize) {
        std::collections::hash_map::Entry::Vacant(e) => {
            e.insert(readable);
        }
        std::collections::hash_map::Entry::Occupied(mut e) => {
            if readable {
                *e.get_mut() = true;
            }
        }
    }
}

fn file_unregister(handle: *mut u8) -> bool {
    file_shard(handle as usize)
        .write()
        .unwrap_or_else(|e| e.into_inner())
        .remove(&(handle as usize))
        .is_some()
}

fn file_is_live(handle: *mut u8) -> bool {
    file_shard(handle as usize)
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .contains_key(&(handle as usize))
}

fn file_is_readable(handle: *mut u8) -> bool {
    file_shard(handle as usize)
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .get(&(handle as usize))
        == Some(&true)
}

// Cached stdio handles (fd 0/1/2): every File.fromHandle on a standard
// stream reuses one dup'd File with a reference count, so per-print
// stdout()/close() pairs stop paying dup+close syscalls. The count is
// decremented by rnx_file_close; the fd is really closed only at zero.
// by_handle is the reverse of by_key so close is a direct lookup, not
// a scan. Both maps stay in sync under the one STDIO_CACHE lock: the
// refcount increments on dup and the removal at the final close happen
// under that lock, so a dup racing the final close either increments a
// live entry or misses and dups a fresh handle - it cannot resurrect
// the handle being closed.
#[derive(Default)]
struct StdioCache {
    by_key: std::collections::BTreeMap<(i64, bool), (usize, usize)>,
    by_handle: std::collections::BTreeMap<usize, (i64, bool)>,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum StdioCacheClose {
    NotCached,
    Decremented,
    Final,
}

impl StdioCache {
    fn dup_existing(&mut self, fd: i64, readable: bool) -> Option<usize> {
        let entry = self.by_key.get_mut(&(fd, readable))?;
        entry.1 += 1;
        Some(entry.0)
    }

    fn insert_handle(&mut self, fd: i64, readable: bool, handle: usize) {
        let key = (fd, readable);
        if let Some((old_handle, _)) = self.by_key.get(&key)
            && *old_handle != handle
            && self.by_handle.get(old_handle) == Some(&key)
        {
            self.by_handle.remove(old_handle);
        }
        if let Some(old_key) = self.by_handle.get(&handle).copied()
            && old_key != key
            && self.by_key.get(&old_key).map(|(h, _)| *h) == Some(handle)
        {
            self.by_key.remove(&old_key);
        }
        self.by_key.insert(key, (handle, 1));
        self.by_handle.insert(handle, key);
    }

    fn close_handle(&mut self, handle: usize) -> StdioCacheClose {
        let Some(key) = self.by_handle.get(&handle).copied() else {
            return StdioCacheClose::NotCached;
        };
        match self.by_key.get_mut(&key) {
            Some((h, count)) if *h == handle => {
                if *count > 1 {
                    *count -= 1;
                    return StdioCacheClose::Decremented;
                }
                self.by_key.remove(&key);
                self.by_handle.remove(&handle);
                StdioCacheClose::Final
            }
            _ => {
                self.by_handle.remove(&handle);
                StdioCacheClose::NotCached
            }
        }
    }
}

pub(crate) static STDIO_CACHE: std::sync::LazyLock<std::sync::Mutex<StdioCache>> =
    std::sync::LazyLock::new(|| std::sync::Mutex::new(StdioCache::default()));

fn stdio_cache_dup_existing(fd: i64, readable: bool) -> Option<*mut u8> {
    STDIO_CACHE
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .dup_existing(fd, readable)
        .map(|h| h as *mut u8)
}

fn stdio_cache_insert(fd: i64, readable: bool, handle: *mut u8) {
    STDIO_CACHE
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert_handle(fd, readable, handle as usize);
}

fn stdio_cache_close(handle: *mut u8) -> StdioCacheClose {
    STDIO_CACHE
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .close_handle(handle as usize)
}

pub fn file_open_impl(path: &str, mode: u64) -> *mut u8 {
    if matches!(mode, 1 | 2 | 3 | 4 | 5) {
        check_protected_write(path);
    }
    let file = match mode {
        1 => std::fs::OpenOptions::new().write(true).create(true).truncate(true).open(path),
        2 => std::fs::OpenOptions::new().append(true).create(true).open(path),
        3 => std::fs::OpenOptions::new().read(true).write(true).open(path),
        4 => std::fs::OpenOptions::new().write(true).create_new(true).open(path),
        5 => std::fs::OpenOptions::new().write(true).create(true).open(path),
        _ => std::fs::OpenOptions::new().read(true).open(path),
    };
    match file {
        Ok(f) => {
            let handle = Box::into_raw(Box::new(f)) as *mut u8;
            file_register(handle, !matches!(mode, 1 | 2 | 4 | 5));
            handle
        }
        Err(_) => std::ptr::null_mut(),
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_file_open(path: *const u8, mode: i64) -> *mut u8 {
    file_open_impl(&native_str(path), mode as u64)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_file_close(handle: *mut u8) {
    if handle.is_null() {
        return;
    }
    if stdio_cache_close(handle) == StdioCacheClose::Decremented {
        return;
    }
    if !file_unregister(handle) {
        return;
    }
    stdio_write().remove(&(handle as usize));
    #[cfg(target_arch = "wasm32")]
    if is_stdio_sentinel(handle) {
        return;
    }
    unsafe {
        drop(Box::from_raw(handle as *mut std::fs::File));
    }
}

pub fn file_write_impl(handle: *mut u8, bytes: &[u8]) -> i64 {
    let file = match file_of(handle) {
        Some(f) => f,
        None => return -1,
    };
    match std::io::Write::write_all(file, bytes) {
        Ok(()) => bytes.len() as i64,
        Err(_) => -1,
    }
}

pub fn file_read_impl(handle: *mut u8) -> Result<String, String> {
    let file = match file_of(handle) {
        Some(f) => f,
        None => return Err("readText failed: closed handle".to_string()),
    };
    let _serial = if is_stdin_handle(handle) {
        Some(stdin_read_serial_lock())
    } else {
        None
    };
    let mut text = String::new();
    match std::io::Read::read_to_string(file, &mut text) {
        Ok(_) => {
            if _serial.is_some() && stdin_leftover_len() > 0 {
                let mut all = take_stdin_leftover();
                all.extend_from_slice(text.as_bytes());
                return Ok(String::from_utf8_lossy(&all).into_owned());
            }
            Ok(text)
        }
        Err(e) => Err(format!("readText failed: {e}")),
    }
}

pub fn file_read_text_err_impl(handle: *mut u8) -> String {
    if handle.is_null() {
        return "readText failed: closed handle".to_string();
    }
    if !file_is_readable(handle) {
        return "readText failed: handle not open for reading".to_string();
    }
    String::new()
}

static STDIN_LEFTOVER: std::sync::Mutex<Vec<u8>> = std::sync::Mutex::new(Vec::new());

// Lock order is STDIN_READ_SERIAL before STDIN_LEFTOVER, never the reverse.
// The serial lock is held across blocking fd reads; the buffer lock guards
// only Vec operations and is released before every chunk read.
static STDIN_READ_SERIAL: std::sync::Mutex<()> = std::sync::Mutex::new(());

fn stdin_read_serial_lock() -> std::sync::MutexGuard<'static, ()> {
    STDIN_READ_SERIAL.lock().unwrap_or_else(|e| e.into_inner())
}

fn prefixed_line(bytes: &[u8]) -> String {
    match std::str::from_utf8(bytes) {
        Ok(s) => {
            let mut out = String::with_capacity(s.len() + 1);
            out.push('L');
            out.push_str(s);
            out
        }
        Err(_) => {
            let mut out = String::with_capacity(bytes.len() + 1);
            out.push('L');
            out.push_str(&String::from_utf8_lossy(bytes));
            out
        }
    }
}

fn read_line_with<F>(serial: &std::sync::Mutex<()>, leftover: &std::sync::Mutex<Vec<u8>>, mut next_chunk: F) -> String
where
    F: FnMut(&mut [u8]) -> i64,
{
    let _serial = serial.lock().unwrap_or_else(|e| e.into_inner());
    loop {
        {
            let mut left = leftover.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(at) = left.iter().position(|b| *b == b'\n') {
                let text = prefixed_line(&left[..at]);
                left.drain(..=at);
                return text;
            }
        }
        let mut chunk = [0u8; 4096];
        let n = next_chunk(&mut chunk);
        match n {
            0 => {
                let mut left = leftover.lock().unwrap_or_else(|e| e.into_inner());
                if left.is_empty() {
                    return "E".to_string();
                }
                let text = prefixed_line(&left);
                left.clear();
                return text;
            }
            -2 => continue,
            -1 => return "R".to_string(),
            n => {
                leftover
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .extend_from_slice(&chunk[..n as usize]);
            }
        }
    }
}

pub fn read_line_impl() -> String {
    read_line_with(&STDIN_READ_SERIAL, &STDIN_LEFTOVER, read_stdin_chunk)
}

#[cfg(unix)]
fn read_stdin_chunk(chunk: &mut [u8]) -> i64 {
    loop {
        let n = unsafe { libc::read(0, chunk.as_mut_ptr().cast::<libc::c_void>(), chunk.len()) };
        if n < 0 {
            let e = std::io::Error::last_os_error();
            if e.kind() == std::io::ErrorKind::Interrupted {
                continue;
            }
            return -1;
        }
        return n as i64;
    }
}

#[cfg(not(unix))]
fn read_stdin_chunk(chunk: &mut [u8]) -> i64 {
    use std::io::Read;
    match std::io::stdin().lock().read(chunk) {
        Ok(n) => n as i64,
        Err(_) => -1,
    }
}

fn take_stdin_leftover_from(leftover: &std::sync::Mutex<Vec<u8>>) -> Vec<u8> {
    leftover.lock().unwrap_or_else(|e| e.into_inner()).drain(..).collect()
}

fn stdin_leftover_len_in(leftover: &std::sync::Mutex<Vec<u8>>) -> usize {
    leftover.lock().unwrap_or_else(|e| e.into_inner()).len()
}

fn splice_stdin_leftover_front_in(leftover: &std::sync::Mutex<Vec<u8>>, rest: Vec<u8>) {
    leftover.lock().unwrap_or_else(|e| e.into_inner()).splice(0..0, rest);
}

fn take_stdin_leftover() -> Vec<u8> {
    take_stdin_leftover_from(&STDIN_LEFTOVER)
}

fn stdin_leftover_len() -> usize {
    stdin_leftover_len_in(&STDIN_LEFTOVER)
}

fn splice_stdin_leftover_front(rest: Vec<u8>) {
    splice_stdin_leftover_front_in(&STDIN_LEFTOVER, rest)
}

fn is_stdin_handle(handle: *mut u8) -> bool {
    stdio_fd_of(handle) == Some(0)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_io_read_line() -> *mut u8 {
    alloc_str(&read_line_impl())
}

pub fn file_read_bytes_impl(fhandle: *mut u8, buf: *mut u8, off: i64, len: i64) -> i64 {
    let file = match file_of(fhandle) {
        Some(f) => f,
        None => return -1,
    };
    let cap = bytes_len_impl(buf);
    if off < 0 || off > cap {
        unsafe {
            rnx_panic(b"byte buffer out of bounds\0".as_ptr(), "byte buffer out of bounds".len());
        }
    }
    let want = if len == -1 { cap - off } else { len };
    if want < 0 || off + want > cap {
        unsafe {
            rnx_panic(b"byte buffer out of bounds\0".as_ptr(), "byte buffer out of bounds".len());
        }
    }
    if want == 0 {
        return 0;
    }
    let st = bytes_state(buf);
    let dst = &mut st.data[off as usize..(off + want) as usize];
    let _serial = if is_stdin_handle(fhandle) {
        Some(stdin_read_serial_lock())
    } else {
        None
    };
    if _serial.is_some() && stdin_leftover_len() > 0 {
        let left = take_stdin_leftover();
        let from_left = left.len().min(dst.len());
        dst[..from_left].copy_from_slice(&left[..from_left]);
        if from_left == dst.len() {
            let mut rest = left;
            rest.drain(..from_left);
            splice_stdin_leftover_front(rest);
            return from_left as i64;
        }
        return match std::io::Read::read(file, &mut dst[from_left..]) {
            Ok(n) => (from_left + n) as i64,
            Err(_) => from_left as i64,
        };
    }
    match std::io::Read::read(file, dst) {
        Ok(0) => 0,
        Ok(n) => n as i64,
        Err(_) => -1,
    }
}

pub fn file_write_bytes_impl(fhandle: *mut u8, buf: *mut u8, off: i64, len: i64) -> i64 {
    let file = match file_of(fhandle) {
        Some(f) => f,
        None => return -1,
    };
    let have = bytes_len_impl(buf);
    if off < 0 || off > have {
        unsafe {
            rnx_panic(b"byte buffer out of bounds\0".as_ptr(), "byte buffer out of bounds".len());
        }
    }
    let want = if len == -1 { have - off } else { len };
    if want < 0 || off + want > have {
        unsafe {
            rnx_panic(b"byte buffer out of bounds\0".as_ptr(), "byte buffer out of bounds".len());
        }
    }
    if want == 0 {
        return 0;
    }
    let st = bytes_state(buf);
    let src = &st.data[off as usize..(off + want) as usize];
    match std::io::Write::write_all(file, src) {
        Ok(()) => want,
        Err(_) => -1,
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_file_read_bytes(fhandle: *mut u8, buf: *mut u8, off: i64, len: i64) -> i64 {
    file_read_bytes_impl(fhandle, buf, off, len)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_file_write_bytes(fhandle: *mut u8, buf: *mut u8, off: i64, len: i64) -> i64 {
    file_write_bytes_impl(fhandle, buf, off, len)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_file_read_text(handle: *mut u8) -> *mut u8 {
    let text = file_read_impl(handle).unwrap_or_default();
    let out = str_alloc(text.len());
    if out.is_null() {
        return out;
    }
    unsafe {
        std::ptr::copy_nonoverlapping(text.as_ptr(), out.add(STR_HEADER), text.len());
        out.add(STR_HEADER).add(text.len()).write(0);
    }
    out
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_file_read_text_err(handle: *mut u8) -> *mut u8 {
    alloc_str(&file_read_text_err_impl(handle))
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_file_write_text(handle: *mut u8, text: *const u8) -> i64 {
    file_write_impl(handle, str_bytes(text))
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_file_flush(handle: *mut u8) {
    if let Some(file) = file_of(handle) {
        let _ = std::io::Write::flush(file);
    }
}

pub fn file_seek_impl(handle: *mut u8, pos: i64) -> i64 {
    if pos < 0 {
        return -1;
    }
    let file = match file_of(handle) {
        Some(f) => f,
        None => return -1,
    };
    match std::io::Seek::seek(file, std::io::SeekFrom::Start(pos as u64)) {
        Ok(_) => 0,
        Err(_) => -1,
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_file_seek(handle: *mut u8, pos: i64) -> i64 {
    file_seek_impl(handle, pos)
}

pub fn file_tell_impl(handle: *mut u8) -> i64 {
    let file = match file_of(handle) {
        Some(f) => f,
        None => return -1,
    };
    match std::io::Seek::stream_position(file) {
        Ok(p) => p.min(i64::MAX as u64) as i64,
        Err(_) => -1,
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_file_tell(handle: *mut u8) -> i64 {
    file_tell_impl(handle)
}

std::thread_local! {
    static FILE_LOCK_ERR: std::cell::RefCell<String> = const { std::cell::RefCell::new(String::new()) };
}

fn file_lock_set_err(msg: String) {
    FILE_LOCK_ERR.with(|e| *e.borrow_mut() = msg);
}

pub fn file_lock_err_impl() -> String {
    FILE_LOCK_ERR.with(|e| e.borrow().clone())
}

pub fn file_lock_impl(handle: *mut u8, blocking: bool) -> i64 {
    let file = match file_of(handle) {
        Some(f) => f,
        None => {
            file_lock_set_err("lockExclusive failed: closed handle".to_string());
            return -1;
        }
    };
    #[cfg(unix)]
    {
        use std::os::fd::AsRawFd;
        let fd = file.as_raw_fd();
        let op = if blocking {
            libc::LOCK_EX
        } else {
            libc::LOCK_EX | libc::LOCK_NB
        };
        loop {
            if unsafe { libc::flock(fd, op) } == 0 {
                file_lock_set_err(String::new());
                return 0;
            }
            let err = std::io::Error::last_os_error();
            if blocking && err.raw_os_error() == Some(libc::EINTR) {
                continue;
            }
            let would_block = !blocking
                && (err.raw_os_error() == Some(libc::EWOULDBLOCK)
                    || err.raw_os_error() == Some(libc::EAGAIN));
            file_lock_set_err(format!("lockExclusive failed: {err}"));
            return if would_block { 1 } else { -1 };
        }
    }
    #[cfg(windows)]
    {
        use std::os::windows::io::AsHandle;
        const LOCKFILE_EXCLUSIVE_LOCK: u32 = 0x0002;
        const LOCKFILE_FAIL_IMMEDIATELY: u32 = 0x0001;
        #[cfg(windows)]
        unsafe extern "system" {
            fn LockFileEx(
                h_file: *mut std::ffi::c_void,
                flags: u32,
                reserved: u32,
                lock_low: u32,
                lock_high: u32,
                overlapped: *mut std::ffi::c_void,
            ) -> i32;
        }
        let h = file.as_handle().as_raw_handle();
        let mut flags = LOCKFILE_EXCLUSIVE_LOCK;
        if !blocking {
            flags |= LOCKFILE_FAIL_IMMEDIATELY;
        }
        let mut overlapped = [0u8; 32];
        let ok = unsafe { LockFileEx(h, flags, 0, 1, 0, overlapped.as_mut_ptr().cast()) } != 0;
        if ok {
            file_lock_set_err(String::new());
            return 0;
        }
        let err = std::io::Error::last_os_error();
        if !blocking && err.raw_os_error() == Some(33) {
            file_lock_set_err(format!("lockExclusive failed: {err}"));
            return 1;
        }
        file_lock_set_err(format!("lockExclusive failed: {err}"));
        -1
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = blocking;
        file_lock_set_err("lockExclusive failed: file locking is not supported on this platform".to_string());
        -1
    }
}

pub fn file_unlock_impl(handle: *mut u8) -> i64 {
    let file = match file_of(handle) {
        Some(f) => f,
        None => {
            file_lock_set_err("unlockExclusive failed: closed handle".to_string());
            return -1;
        }
    };
    #[cfg(unix)]
    {
        use std::os::fd::AsRawFd;
        if unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_UN) } == 0 {
            file_lock_set_err(String::new());
            return 0;
        }
        let err = std::io::Error::last_os_error();
        file_lock_set_err(format!("unlockExclusive failed: {err}"));
        return -1;
    }
    #[cfg(windows)]
    {
        use std::os::windows::io::AsHandle;
        #[cfg(windows)]
        unsafe extern "system" {
            fn UnlockFileEx(
                h_file: *mut std::ffi::c_void,
                reserved: u32,
                unlock_low: u32,
                unlock_high: u32,
                overlapped: *mut std::ffi::c_void,
            ) -> i32;
        }
        let h = file.as_handle().as_raw_handle();
        let mut overlapped = [0u8; 32];
        if unsafe { UnlockFileEx(h, 0, 1, 0, overlapped.as_mut_ptr().cast()) } != 0 {
            file_lock_set_err(String::new());
            return 0;
        }
        let err = std::io::Error::last_os_error();
        file_lock_set_err(format!("unlockExclusive failed: {err}"));
        return -1;
    }
    #[cfg(not(any(unix, windows)))]
    {
        file_lock_set_err("unlockExclusive failed: file locking is not supported on this platform".to_string());
        -1
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_file_lock(handle: *mut u8, blocking: i64) -> i64 {
    file_lock_impl(handle, blocking != 0)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_file_unlock(handle: *mut u8) -> i64 {
    file_unlock_impl(handle)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_file_lock_err(_handle: *mut u8) -> *mut u8 {
    alloc_str(&file_lock_err_impl())
}

#[cfg(test)]
mod file_lock_tests {
    use super::*;

    #[test]
    fn flock_try_second_handle_blocks_until_unlock_and_close() {
        let dir = crate::scratch::dir("file-lock");
        let path = dir.join("lock.bin");
        std::fs::write(&path, "x").unwrap();
        let ps = path.to_string_lossy().into_owned();
        let first = file_open_impl(&ps, 3);
        let second = file_open_impl(&ps, 3);
        assert!(!first.is_null() && !second.is_null());
        assert_eq!(file_lock_impl(first, false), 0);
        assert_eq!(file_lock_impl(second, false), 1);
        assert_eq!(file_unlock_impl(first), 0);
        assert_eq!(file_lock_impl(second, false), 0);
        unsafe { rnx_file_close(second) };
        let third = file_open_impl(&ps, 3);
        assert!(!third.is_null());
        assert_eq!(file_lock_impl(third, false), 0);
        assert_eq!(file_unlock_impl(third), 0);
        unsafe { rnx_file_close(first) };
        unsafe { rnx_file_close(third) };
        assert_eq!(file_lock_impl(std::ptr::null_mut(), false), -1);
        assert!(!file_lock_err_impl().is_empty());
    }
}

pub(crate) static STDIO_HANDLES: std::sync::LazyLock<
    std::sync::RwLock<std::collections::BTreeMap<usize, i64>>,
> = std::sync::LazyLock::new(|| std::sync::RwLock::new(std::collections::BTreeMap::new()));

fn stdio_write() -> std::sync::RwLockWriteGuard<'static, std::collections::BTreeMap<usize, i64>> {
    STDIO_HANDLES.write().unwrap_or_else(|e| e.into_inner())
}

pub fn stdio_fd_of(handle: *mut u8) -> Option<i64> {
    if handle.is_null() {
        return None;
    }
    STDIO_HANDLES
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .get(&(handle as usize))
        .copied()
}

pub fn io_is_tty_impl(fd: i64) -> bool {
    if fd < 0 || fd > i32::MAX as i64 {
        return false;
    }
    #[cfg(unix)]
    {
        unsafe { libc::isatty(fd as libc::c_int) == 1 }
    }
    #[cfg(windows)]
    {
        io_is_tty_windows(fd as i32)
    }
    #[cfg(not(any(unix, windows)))]
    {
        false
    }
}

pub fn io_winsize_impl() -> (i64, i64) {
    io_winsize_of(1)
}

pub fn io_winsize_of(fd: i64) -> (i64, i64) {
    #[cfg(unix)]
    {
        if fd >= 0 && fd <= i32::MAX as i64 {
            let mut ws: libc::winsize = unsafe { std::mem::zeroed() };
            if unsafe { libc::ioctl(fd as libc::c_int, libc::TIOCGWINSZ, &mut ws) } == 0 {
                let cols = ws.ws_col as i64;
                let rows = ws.ws_row as i64;
                if cols > 0 && rows > 0 {
                    return (cols, rows);
                }
            }
        }
        (80, 24)
    }
    #[cfg(windows)]
    {
        io_winsize_windows()
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = fd;
        (80, 24)
    }
}

pub fn io_set_raw_impl(fd: i64, enabled: bool) -> Result<(), String> {
    if fd < 0 || fd > i32::MAX as i64 {
        return Err(format!("setRawMode failed: bad descriptor {fd}"));
    }
    #[cfg(unix)]
    {
        io_set_raw_unix(fd as libc::c_int, enabled)
    }
    #[cfg(windows)]
    {
        io_set_raw_windows(fd as i32, enabled)
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = enabled;
        Err("setRawMode failed: raw mode is not supported on this platform".to_string())
    }
}

#[cfg(unix)]
static SAVED_TERMIOS: std::sync::LazyLock<std::sync::Mutex<std::collections::BTreeMap<i32, libc::termios>>> =
    std::sync::LazyLock::new(|| std::sync::Mutex::new(std::collections::BTreeMap::new()));

#[cfg(unix)]
fn restore_all_raw_modes() {
    let saved = match SAVED_TERMIOS.lock() {
        Ok(mut g) => std::mem::take(&mut *g),
        Err(_) => return,
    };
    for (fd, tio) in saved {
        unsafe {
            libc::tcsetattr(fd, libc::TCSANOW, &tio);
        }
    }
}

#[cfg(unix)]
fn raw_exit_hook_install() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| unsafe {
        extern "C" fn restore_all() {
            restore_all_raw_modes();
        }
        libc::atexit(restore_all);
    });
}

#[cfg(unix)]
fn io_set_raw_unix(fd: libc::c_int, enabled: bool) -> Result<(), String> {
    if unsafe { libc::isatty(fd) } != 1 {
        return Err("setRawMode failed: stdin is not a TTY".to_string());
    }
    if enabled {
        let mut tio: libc::termios = unsafe { std::mem::zeroed() };
        if unsafe { libc::tcgetattr(fd, &mut tio) } != 0 {
            return Err(format!("setRawMode failed: {}", std::io::Error::last_os_error()));
        }
        SAVED_TERMIOS.lock().unwrap_or_else(|e| e.into_inner()).insert(fd, tio.clone());
        raw_exit_hook_install();
        tio.c_lflag &= !(libc::ICANON | libc::ECHO);
        tio.c_cc[libc::VMIN as usize] = 1;
        tio.c_cc[libc::VTIME as usize] = 0;
        if unsafe { libc::tcsetattr(fd, libc::TCSANOW, &tio) } != 0 {
            return Err(format!("setRawMode failed: {}", std::io::Error::last_os_error()));
        }
        Ok(())
    } else if let Some(orig) = SAVED_TERMIOS.lock().unwrap_or_else(|e| e.into_inner()).remove(&fd) {
        if unsafe { libc::tcsetattr(fd, libc::TCSANOW, &orig) } != 0 {
            return Err(format!("setRawMode failed: {}", std::io::Error::last_os_error()));
        }
        Ok(())
    } else {
        let mut tio: libc::termios = unsafe { std::mem::zeroed() };
        if unsafe { libc::tcgetattr(fd, &mut tio) } != 0 {
            return Err(format!("setRawMode failed: {}", std::io::Error::last_os_error()));
        }
        tio.c_lflag |= libc::ICANON | libc::ECHO;
        if unsafe { libc::tcsetattr(fd, libc::TCSANOW, &tio) } != 0 {
            return Err(format!("setRawMode failed: {}", std::io::Error::last_os_error()));
        }
        Ok(())
    }
}

#[cfg(windows)]
#[repr(C)]
struct WinConsoleInfo {
    size: [i16; 2],
    cursor: [i16; 2],
    attrs: u16,
    window: [i16; 4],
    max_size: [i16; 2],
}

#[cfg(windows)]
unsafe extern "system" {
    fn GetStdHandle(which: u32) -> *mut std::ffi::c_void;
    fn GetConsoleMode(handle: *mut std::ffi::c_void, mode: *mut u32) -> i32;
    fn SetConsoleMode(handle: *mut std::ffi::c_void, mode: u32) -> i32;
    fn GetConsoleScreenBufferInfo(handle: *mut std::ffi::c_void, info: *mut WinConsoleInfo) -> i32;
}

#[cfg(windows)]
unsafe extern "C" {
    fn _dup(fd: i32) -> i32;
    fn _get_osfhandle(fd: i32) -> isize;
}

#[cfg(windows)]
fn std_handle_for(fd: i32) -> *mut std::ffi::c_void {
    let which: u32 = match fd {
        0 => 0xfffffff6,
        1 => 0xfffffff5,
        _ => 0xfffffff4,
    };
    unsafe { GetStdHandle(which) }
}

#[cfg(windows)]
fn io_is_tty_windows(fd: i32) -> bool {
    let h = std_handle_for(fd);
    if h.is_null() || h as isize == -1 {
        return false;
    }
    let mut mode = 0u32;
    unsafe { GetConsoleMode(h, &mut mode) != 0 }
}

#[cfg(windows)]
fn io_winsize_windows() -> (i64, i64) {
    let h = std_handle_for(1);
    if !h.is_null() && h as isize != -1 {
        let mut info: WinConsoleInfo = unsafe { std::mem::zeroed() };
        if unsafe { GetConsoleScreenBufferInfo(h, &mut info) } != 0 {
            let cols = (info.window[2] - info.window[0] + 1) as i64;
            let rows = (info.window[3] - info.window[1] + 1) as i64;
            if cols > 0 && rows > 0 {
                return (cols, rows);
            }
        }
    }
    (80, 24)
}

#[cfg(windows)]
static SAVED_CONSOLE_MODE: std::sync::LazyLock<std::sync::Mutex<std::collections::BTreeMap<i32, u32>>> =
    std::sync::LazyLock::new(|| std::sync::Mutex::new(std::collections::BTreeMap::new()));

#[cfg(windows)]
fn restore_all_raw_modes() {
    let saved: Vec<(i32, u32)> = match SAVED_CONSOLE_MODE.lock() {
        Ok(mut g) => {
            let out: Vec<(i32, u32)> = g.iter().map(|(fd, mode)| (*fd, *mode)).collect();
            g.clear();
            out
        }
        Err(_) => return,
    };
    for (fd, mode) in saved {
        let h = std_handle_for(fd);
        if !h.is_null() && h as isize != -1 {
            unsafe {
                SetConsoleMode(h, mode);
            }
        }
    }
}

#[cfg(windows)]
fn raw_exit_hook_install() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| unsafe {
        extern "C" fn restore_all() {
            restore_all_raw_modes();
        }
        libc::atexit(restore_all);
    });
}

#[cfg(windows)]
fn io_set_raw_windows(fd: i32, enabled: bool) -> Result<(), String> {
    const ENABLE_LINE_INPUT: u32 = 0x2;
    const ENABLE_ECHO_INPUT: u32 = 0x4;
    const ENABLE_PROCESSED_INPUT: u32 = 0x1;
    const ENABLE_VIRTUAL_TERMINAL_INPUT: u32 = 0x200;
    if fd != 0 {
        return Err(format!("setRawMode failed: bad descriptor {fd}"));
    }
    let h = std_handle_for(fd);
    if h.is_null() || h as isize == -1 {
        return Err("setRawMode failed: stdin is not a TTY".to_string());
    }
    let mut mode = 0u32;
    if unsafe { GetConsoleMode(h, &mut mode) } == 0 {
        return Err("setRawMode failed: stdin is not a TTY".to_string());
    }
    if enabled {
        SAVED_CONSOLE_MODE.lock().unwrap_or_else(|e| e.into_inner()).insert(fd, mode);
        raw_exit_hook_install();
        let next = (mode | ENABLE_VIRTUAL_TERMINAL_INPUT)
            & !(ENABLE_LINE_INPUT | ENABLE_ECHO_INPUT | ENABLE_PROCESSED_INPUT);
        if unsafe { SetConsoleMode(h, next) } == 0 {
            return Err("setRawMode failed: SetConsoleMode refused the change".to_string());
        }
        Ok(())
    } else if let Some(orig) = SAVED_CONSOLE_MODE.lock().unwrap_or_else(|e| e.into_inner()).remove(&fd) {
        if unsafe { SetConsoleMode(h, orig) } == 0 {
            return Err("setRawMode failed: SetConsoleMode refused the change".to_string());
        }
        Ok(())
    } else {
        let next = (mode | ENABLE_LINE_INPUT | ENABLE_ECHO_INPUT | ENABLE_PROCESSED_INPUT)
            & !ENABLE_VIRTUAL_TERMINAL_INPUT;
        if unsafe { SetConsoleMode(h, next) } == 0 {
            return Err("setRawMode failed: SetConsoleMode refused the change".to_string());
        }
        Ok(())
    }
}

#[cfg(target_arch = "wasm32")]
fn stdio_sentinel(fd: i64) -> *mut u8 {
    static SLOTS: std::sync::LazyLock<[usize; 3]> = std::sync::LazyLock::new(|| {
        [Box::into_raw(Box::new(0u64)) as usize, Box::into_raw(Box::new(1u64)) as usize, Box::into_raw(Box::new(2u64)) as usize]
    });
    SLOTS[fd as usize] as *mut u8
}

#[cfg(target_arch = "wasm32")]
fn is_stdio_sentinel(handle: *mut u8) -> bool {
    let h = handle as usize;
    h == stdio_sentinel(0) as usize || h == stdio_sentinel(1) as usize || h == stdio_sentinel(2) as usize
}

pub fn file_from_handle_impl(fd: i64, readable: bool, _writable: bool) -> *mut u8 {
    if fd < 0 || fd > i32::MAX as i64 {
        return std::ptr::null_mut();
    }
    #[cfg(unix)]
    {
        if fd <= 2
            && let Some(handle) = stdio_cache_dup_existing(fd, readable)
        {
            return handle;
        }
        use std::os::fd::FromRawFd;
        let duped = unsafe { libc::dup(fd as libc::c_int) };
        if duped < 0 {
            return std::ptr::null_mut();
        }
        let file = unsafe { std::fs::File::from_raw_fd(duped) };
        let handle = Box::into_raw(Box::new(file)) as *mut u8;
        file_register(handle, readable);
        stdio_write().insert(handle as usize, fd);
        if fd <= 2 {
            stdio_cache_insert(fd, readable, handle);
        }
        handle
    }
    #[cfg(windows)]
    {
        use std::os::windows::io::FromRawHandle;
        let duped = unsafe { _dup(fd as i32) };
        if duped < 0 {
            return std::ptr::null_mut();
        }
        let os_handle = unsafe { _get_osfhandle(duped) };
        if os_handle == -1 {
            return std::ptr::null_mut();
        }
        let file = unsafe { std::fs::File::from_raw_handle(os_handle as *mut std::ffi::c_void) };
        let handle = Box::into_raw(Box::new(file)) as *mut u8;
        file_register(handle, readable);
        stdio_write().insert(handle as usize, fd);
        handle
    }
    #[cfg(target_arch = "wasm32")]
    {
        let _ = _writable;
        if !(0..=2).contains(&fd) {
            return std::ptr::null_mut();
        }
        let handle = stdio_sentinel(fd);
        file_register(handle, readable);
        stdio_write().insert(handle as usize, fd);
        return handle;
    }
    #[cfg(not(any(unix, windows, target_arch = "wasm32")))]
    {
        let _ = (readable, _writable);
        std::ptr::null_mut()
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_io_is_tty(fd: i64) -> bool {
    io_is_tty_impl(fd)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_io_winsize() -> *mut u8 {
    let (cols, rows) = io_winsize_impl();
    unsafe {
        let out = rnx_array_new(2, 8);
        if out.is_null() {
            return out;
        }
        rnx_array_push(out, cols as u64, 8);
        rnx_array_push(out, rows as u64, 8);
        out
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_io_set_raw(fd: i64, enabled: i64) -> *mut u8 {
    match io_set_raw_impl(fd, enabled != 0) {
        Ok(()) => alloc_str(""),
        Err(e) => alloc_str(&e),
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_file_from_handle(fd: i64, readable: i64, writable: i64) -> *mut u8 {
    file_from_handle_impl(fd, readable != 0, writable != 0)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_path_exists(path: *const u8) -> bool {
    std::path::Path::new(&native_str(path)).exists()
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_path_remove(path: *const u8) -> bool {
    let p = native_str(path);
    path_remove_impl(&p)
}

pub fn path_remove_impl(path: &str) -> bool {
    check_protected_write(path);
    std::fs::remove_file(path).is_ok()
}

pub(crate) fn s301_trap(display: &str) -> ! {
    let msg = format!(
        "panic [S301]: Protected Path Violation\n  Attempted modifying access to protected file or directory: '{display}'\n  Protected project configurations and VCS metadata cannot be modified at runtime."
    );
    if super::export::export_depth() > 0 {
        super::export::export_trap(msg);
    }
    eprintln!("{msg}");
    let _ = std::io::stderr().flush();
    std::process::exit(1);
}

pub(crate) fn normalized_abs(path: &str) -> std::path::PathBuf {
    use std::path::Component;
    let p = std::path::Path::new(path);
    let abs = if p.is_absolute() {
        p.to_path_buf()
    } else {
        std::env::current_dir()
            .unwrap_or_else(|_| std::path::PathBuf::from("."))
            .join(p)
    };
    if let Ok(c) = std::fs::canonicalize(&abs) {
        return c;
    }
    let mut out = std::path::PathBuf::new();
    for comp in abs.components() {
        match comp {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            c => out.push(c.as_os_str()),
        }
    }
    out
}

pub(crate) fn has_manifest_above(dir: &std::path::Path) -> bool {
    let mut d = dir.to_path_buf();
    loop {
        if d.join("Project.config").is_file() {
            return true;
        }
        if !d.pop() {
            return false;
        }
    }
}

pub(crate) fn is_protected_path(path: &str) -> bool {
    let abs = normalized_abs(path);
    if let Some(name) = abs.file_name().and_then(|n| n.to_str()) {
        if name.eq_ignore_ascii_case("Project.config") || name.eq_ignore_ascii_case("Project.deplock") {
            return true;
        }
    }
    let mut has_git = false;
    let mut has_rnx = false;
    let mut has_target = false;
    for c in abs.components() {
        if let Some(s) = c.as_os_str().to_str() {
            if s.eq_ignore_ascii_case(".git") {
                has_git = true;
            } else if s.eq_ignore_ascii_case(".rnx") {
                has_rnx = true;
            } else if s.eq_ignore_ascii_case("target") {
                has_target = true;
            }
        }
    }
    if has_git || has_rnx {
        return true;
    }
    if has_target {
        let parent = abs.parent().unwrap_or(abs.as_path());
        if has_manifest_above(parent) {
            return true;
        }
    }
    false
}

pub(crate) fn check_protected_write(path: &str) {
    if is_protected_path(path) {
        s301_trap(path);
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn __rnx_is_protected_path(path: *const u8) -> bool {
    is_protected_path(&native_str(path))
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn __rnx_check_protected_write(path: *const u8) {
    check_protected_write(&native_str(path));
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_panic_str(s: *const u8) -> ! {
    let msg = native_str(s);
    unsafe {
        if msg.is_empty() {
            rnx_panic(std::ptr::null(), 0);
        }
        rnx_panic(msg.as_ptr(), msg.len());
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_env_args_count() -> i64 {
    env_args().len() as i64
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_env_args_get(index: i64) -> *mut u8 {
    let args = env_args();
    match args.get(index as usize) {
        Some(a) => alloc_str(a),
        None => std::ptr::null_mut(),
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_env_get(key: *const u8) -> *mut u8 {
    alloc_str(&env_get_impl(&native_str(key)))
}

pub fn env_get_impl(key: &str) -> String {
    std::env::var(key).unwrap_or_default()
}

pub fn env_has_impl(key: &str) -> bool {
    std::env::var_os(key).is_some()
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_env_has(key: *const u8) -> bool {
    env_has_impl(&native_str(key))
}

pub fn env_set_impl(key: &str, val: &str) {
    unsafe {
        std::env::set_var(key, val);
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_env_set(key: *const u8, val: *const u8) {
    env_set_impl(&native_str(key), &native_str(val));
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_env_cwd() -> *mut u8 {
    match std::env::current_dir() {
        Ok(p) => alloc_str(&p.to_string_lossy()),
        Err(_) => alloc_str(""),
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_host_version() -> *mut u8 {
    alloc_str(env!("CARGO_PKG_VERSION"))
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_env_exit(code: i64) -> ! {
    std::process::exit(code as i32);
}

pub(crate) fn os_string(key: &str) -> String {
    std::env::var(key).unwrap_or_default()
}

pub(crate) fn os_uptime_secs() -> f64 {
    if cfg!(target_os = "linux")
        && let Ok(text) = std::fs::read_to_string("/proc/uptime")
        && let Some(first) = text.split_whitespace().next()
        && let Ok(secs) = first.parse::<f64>() {
            return secs;
        }
    0.0
}

pub(crate) type ChildShared = std::sync::Arc<std::sync::Mutex<std::process::Child>>;

pub(crate) fn child_lock(
    c: &ChildShared,
) -> std::sync::MutexGuard<'_, std::process::Child> {
    match c.lock() {
        Ok(g) => g,
        Err(poisoned) => poisoned.into_inner(),
    }
}

pub(crate) struct ChildEntryInner {
    pid: u32,
    child: Option<ChildShared>,
    stdin: Option<std::process::ChildStdin>,
    stdout: Option<std::process::ChildStdout>,
    stderr: Option<std::process::ChildStderr>,
    code: Option<i64>,
    out: Vec<u8>,
    err: Vec<u8>,
    out_taken: bool,
    err_taken: bool,
}

pub(crate) struct ChildEntry {
    inner: std::sync::Mutex<ChildEntryInner>,
}

pub(crate) type ChildEntryShared = std::sync::Arc<ChildEntry>;

pub(crate) struct ChildTable {
    next: i64,
    map: IntHashMap<i64, ChildEntryShared>,
}

pub(crate) static CHILD_TABLE: std::sync::OnceLock<std::sync::Mutex<ChildTable>> = std::sync::OnceLock::new();

pub(crate) fn child_table() -> &'static std::sync::Mutex<ChildTable> {
    CHILD_TABLE.get_or_init(|| {
        std::sync::Mutex::new(ChildTable { next: 1, map: IntHashMap::default() })
    })
}

pub(crate) fn child_table_lock() -> std::sync::MutexGuard<'static, ChildTable> {
    match child_table().lock() {
        Ok(g) => g,
        Err(poisoned) => poisoned.into_inner(),
    }
}

pub(crate) fn child_entry_lock(
    entry: &ChildEntry,
) -> std::sync::MutexGuard<'_, ChildEntryInner> {
    match entry.inner.lock() {
        Ok(g) => g,
        Err(poisoned) => poisoned.into_inner(),
    }
}

pub(crate) fn child_entry_snapshot(handle: i64) -> Option<ChildEntryShared> {
    let table = child_table_lock();
    table.map.get(&handle).cloned()
}

pub(crate) fn process_panic(msg: &str) -> ! {
    unsafe {
        rnx_panic(msg.as_ptr(), msg.len());
    }
}

pub(crate) fn read_str_array(arr: *const u8) -> Vec<String> {
    if arr.is_null() {
        return Vec::new();
    }
    let n = unsafe { rnx_array_len(arr) };
    let mut out = Vec::with_capacity(n);
    for i in 0..n {
        let slot = unsafe { rnx_array_get(arr, i, 8) };
        if slot == 0 {
            continue;
        }
        out.push(native_str(slot as *const u8));
    }
    out
}

pub(crate) fn spawn_stdio(mode: i64) -> std::process::Stdio {
    match mode {
        2 => std::process::Stdio::null(),
        1 => std::process::Stdio::piped(),
        _ => std::process::Stdio::inherit(),
    }
}

pub(crate) fn apply_spawn_env(cmd: &mut std::process::Command, pairs: &[String]) {
    for pair in pairs {
        match pair.find('=') {
            Some(eq) => {
                cmd.env(&pair[..eq], &pair[eq + 1..]);
            }
            None => {
                cmd.env(pair, "");
            }
        }
    }
}

pub(crate) static SPAWN_STRICT: AtomicBool = AtomicBool::new(false);
pub(crate) static SPAWN_ALLOW: std::sync::LazyLock<std::sync::Mutex<Vec<String>>> =
    std::sync::LazyLock::new(|| std::sync::Mutex::new(Vec::new()));

#[unsafe(no_mangle)]
pub extern "C" fn rnx_set_spawn_allowlist(csv: *const u8, len: usize) {
    let text = if csv.is_null() {
        String::new()
    } else {
        let bytes = unsafe { std::slice::from_raw_parts(csv, len) };
        String::from_utf8_lossy(bytes).into_owned()
    };
    let list: Vec<String> = text
        .split(',')
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .collect();
    if let Ok(mut guard) = SPAWN_ALLOW.lock() {
        *guard = list;
    }
    SPAWN_STRICT.store(true, Ordering::SeqCst);
}

#[unsafe(no_mangle)]
pub extern "C" fn rnx_clear_spawn_restriction() {
    if let Ok(mut guard) = SPAWN_ALLOW.lock() {
        guard.clear();
    }
    SPAWN_STRICT.store(false, Ordering::SeqCst);
}

pub(crate) fn spawn_basename(cmd: &str) -> &str {
    cmd.rsplit(['/', '\\']).next().unwrap_or(cmd)
}

pub(crate) fn spawn_allowed(cmd: &str) -> bool {
    if !SPAWN_STRICT.load(Ordering::SeqCst) {
        return true;
    }
    let base = spawn_basename(cmd.trim());
    SPAWN_ALLOW.lock()
        .map(|g| g.iter().any(|a| a == base))
        .unwrap_or(false)
}

pub(crate) fn s401_trap(cmd: &str) -> ! {
    let msg = format!(
        "panic [S401]: Unapproved Child Process\n  Attempted to spawn `{cmd}` without a covering `process:spawn` grant.\n  Approve the binary in Project.deplock or run without `--locked`."
    );
    if super::export::export_depth() > 0 {
        super::export::export_trap(msg);
    }
    eprintln!("{msg}");
    let _ = std::io::stderr().flush();
    std::process::exit(1);
}

pub fn process_spawn_impl(
    cmd: &str,
    args: &[String],
    cwd: &str,
    env_pairs: &[String],
    si: i64,
    so: i64,
    se: i64,
) -> i64 {
    if cmd.trim().is_empty() {
        s401_trap("(empty command)");
    }
    if !spawn_allowed(cmd) {
        s401_trap(cmd);
    }
    let mut command = std::process::Command::new(cmd);
    command.args(args);
    if !cwd.is_empty() {
        command.current_dir(cwd);
    }
    command.env_clear();
    if let Some(path) = std::env::var_os("PATH") {
        command.env("PATH", path);
    }
    #[cfg(windows)]
    if let Some(root) = std::env::var_os("SYSTEMROOT") {
        command.env("SYSTEMROOT", root);
    }
    apply_spawn_env(&mut command, env_pairs);
    command.stdin(spawn_stdio(si)).stdout(spawn_stdio(so)).stderr(spawn_stdio(se));
    let mut child = match command.spawn() {
        Ok(c) => c,
        Err(e) => process_panic(&format!("process spawn failed for `{cmd}`: {e}")),
    };
    let pid = child.id();
    let entry = std::sync::Arc::new(ChildEntry {
        inner: std::sync::Mutex::new(ChildEntryInner {
            pid,
            stdin: child.stdin.take(),
            stdout: child.stdout.take(),
            stderr: child.stderr.take(),
            child: Some(std::sync::Arc::new(std::sync::Mutex::new(child))),
            code: None,
            out: Vec::new(),
            err: Vec::new(),
            out_taken: false,
            err_taken: false,
        }),
    });
    let mut table = child_table_lock();
    let handle = table.next;
    table.next += 1;
    table.map.insert(handle, entry);
    handle
}

pub(crate) fn exit_code_of(status: &std::process::ExitStatus) -> i64 {
    if let Some(code) = status.code() {
        return code as i64;
    }
    #[cfg(unix)]
    {
        use std::os::unix::process::ExitStatusExt;
        if let Some(sig) = status.signal() {
            return 128 + sig as i64;
        }
    }
    -1
}

pub(crate) fn reap_entry(entry: &ChildEntry, status: std::process::ExitStatus) -> i64 {
    let code = exit_code_of(&status);
    let mut inner = child_entry_lock(entry);
    inner.child = None;
    inner.code = Some(code);
    code
}

pub fn process_wait_impl(handle: i64) -> i64 {
    let Some(entry) = child_entry_snapshot(handle) else {
        return -1;
    };
    let (child_arc, stdin) = {
        let mut inner = child_entry_lock(&entry);
        if let Some(code) = inner.code {
            return code;
        }
        let Some(child) = inner.child.clone() else {
            return -1;
        };
        let stdin = inner.stdin.take();
        (child, stdin)
    };
    drop(stdin);
    let result = child_lock(&child_arc).wait();
    match result {
        Ok(status) => {
            let (stdout, stderr) = {
                let mut inner = child_entry_lock(&entry);
                (inner.stdout.take(), inner.stderr.take())
            };
            drop(stdout);
            drop(stderr);
            reap_entry(&entry, status)
        }
        Err(_) => -1,
    }
}

pub fn process_try_wait_impl(handle: i64) -> i64 {
    let Some(entry) = child_entry_snapshot(handle) else {
        return -1;
    };
    let child_arc = {
        let inner = child_entry_lock(&entry);
        if let Some(code) = inner.code {
            return code;
        }
        let Some(child) = inner.child.clone() else {
            return -1;
        };
        child
    };
    match child_lock(&child_arc).try_wait() {
        Ok(Some(s)) => reap_entry(&entry, s),
        Ok(None) => -1,
        Err(_) => -1,
    }
}

#[cfg(unix)]
unsafe extern "C" {
    fn kill(pid: i32, sig: i32) -> i32;
}

pub fn process_kill_impl(handle: i64, sig: i64) -> i64 {
    let Some(entry) = child_entry_snapshot(handle) else {
        return 0;
    };
    #[cfg(unix)]
    {
        let pid = {
            let inner = child_entry_lock(&entry);
            if inner.code.is_some() || inner.child.is_none() {
                return 0;
            }
            inner.pid
        };
        if unsafe { kill(pid as i32, sig as i32) } == 0 {
            return 1;
        }
        0
    }
    #[cfg(not(unix))]
    {
        let _ = sig;
        let child_arc = {
            let inner = child_entry_lock(&entry);
            if inner.code.is_some() {
                return 0;
            }
            let Some(child) = inner.child.clone() else {
                return 0;
            };
            child
        };
        match child_lock(&child_arc).kill() {
            Ok(()) => 1,
            Err(_) => 0,
        }
    }
}

pub fn process_forget_impl(handle: i64) {
    let removed = {
        let mut table = child_table_lock();
        table.map.remove(&handle)
    };
    drop(removed);
}

pub fn process_pid_of_impl(handle: i64) -> i64 {
    let Some(entry) = child_entry_snapshot(handle) else {
        return 0;
    };
    let inner = child_entry_lock(&entry);
    if inner.child.is_none() {
        0
    } else {
        inner.pid as i64
    }
}

pub fn process_exit_code_impl(handle: i64) -> i64 {
    let Some(entry) = child_entry_snapshot(handle) else {
        return -1;
    };
    match child_entry_lock(&entry).code {
        Some(code) => code,
        None => -1,
    }
}

pub(crate) fn pipe_bounds(buf: *mut u8, off: i64, len: i64) -> (usize, usize) {
    let cap = bytes_len_impl(buf);
    if off < 0 || off > cap {
        process_panic("byte buffer out of bounds");
    }
    let want = if len == -1 { cap - off } else { len };
    if want < 0 || off + want > cap {
        process_panic("byte buffer out of bounds");
    }
    (off as usize, want as usize)
}

pub fn process_write_stdin_impl(handle: i64, buf: *mut u8, off: i64, len: i64) -> i64 {
    let (start, want) = pipe_bounds(buf, off, len);
    if want == 0 {
        return 0;
    }
    let Some(entry) = child_entry_snapshot(handle) else {
        return -1;
    };
    let mut stdin = {
        let mut inner = child_entry_lock(&entry);
        match inner.stdin.take() {
            Some(s) => s,
            None => return -1,
        }
    };
    let result = match std::io::Write::write(&mut stdin, &bytes_state(buf).data[start..start + want]) {
        Ok(n) => n as i64,
        Err(_) => -1,
    };
    let leftover = {
        let mut inner = child_entry_lock(&entry);
        if inner.stdin.is_none() {
            inner.stdin = Some(stdin);
            None
        } else {
            Some(stdin)
        }
    };
    drop(leftover);
    result
}

pub fn process_read_pipe_impl(handle: i64, stream: i64, buf: *mut u8, off: i64, len: i64) -> i64 {
    let (start, want) = pipe_bounds(buf, off, len);
    if want == 0 {
        return 0;
    }
    enum Taken {
        Out(std::process::ChildStdout),
        Err(std::process::ChildStderr),
    }
    let Some(entry) = child_entry_snapshot(handle) else {
        return -1;
    };
    let taken = {
        let mut inner = child_entry_lock(&entry);
        if stream == 2 {
            inner.stderr.take().map(Taken::Err)
        } else {
            inner.stdout.take().map(Taken::Out)
        }
    };
    let mut taken = match taken {
        Some(t) => t,
        None => return -1,
    };
    let reader: &mut dyn std::io::Read = match &mut taken {
        Taken::Out(p) => p,
        Taken::Err(p) => p,
    };
    let dst = &mut bytes_state(buf).data[start..start + want];
    let result = match std::io::Read::read(reader, dst) {
        Ok(n) => n as i64,
        Err(_) => -1,
    };
    let leftover = {
        let mut inner = child_entry_lock(&entry);
        match taken {
            Taken::Out(p) => {
                if inner.stdout.is_none() {
                    inner.stdout = Some(p);
                    None
                } else {
                    Some(Taken::Out(p))
                }
            }
            Taken::Err(p) => {
                if inner.stderr.is_none() {
                    inner.stderr = Some(p);
                    None
                } else {
                    Some(Taken::Err(p))
                }
            }
        }
    };
    drop(leftover);
    result
}

pub fn process_close_stdin_impl(handle: i64) {
    let Some(entry) = child_entry_snapshot(handle) else {
        return;
    };
    let stdin = {
        let mut inner = child_entry_lock(&entry);
        inner.stdin.take()
    };
    drop(stdin);
}

pub fn process_take_pipe_impl(handle: i64, stream: i64) -> i64 {
    let Some(entry) = child_entry_snapshot(handle) else {
        return 0;
    };
    let mut inner = child_entry_lock(&entry);
    let already_taken = if stream == 2 {
        inner.err_taken
    } else {
        inner.out_taken
    };
    if already_taken {
        return 0;
    }
    if stream == 2 {
        inner.err_taken = true;
    } else {
        inner.out_taken = true;
    }
    let bytes = if stream == 2 {
        std::mem::take(&mut inner.err)
    } else {
        std::mem::take(&mut inner.out)
    };
    let boxed = Box::new(ByteBufferState::from_owned_vec(bytes));
    Box::into_raw(boxed) as usize as i64
}

pub fn process_run_impl(
    cmd: &str,
    args: &[String],
    cwd: &str,
    env_pairs: &[String],
    si: i64,
    so: i64,
    se: i64,
) -> i64 {
    let handle = process_spawn_impl(cmd, args, cwd, env_pairs, si, so, se);
    process_close_stdin_impl(handle);
    {
        let Some(entry) = child_entry_snapshot(handle) else {
            return handle;
        };
        let (mut out_pipe, mut err_pipe) = {
            let mut inner = child_entry_lock(&entry);
            (inner.stdout.take(), inner.stderr.take())
        };
        std::thread::scope(|scope| {
            let out_thread = scope.spawn(move || {
                let mut buf = Vec::new();
                if let Some(pipe) = out_pipe.as_mut() {
                    let _ = std::io::Read::read_to_end(pipe, &mut buf);
                }
                buf
            });
            let mut err_buf = Vec::new();
            if let Some(pipe) = err_pipe.as_mut() {
                let _ = std::io::Read::read_to_end(pipe, &mut err_buf);
            }
            let out_buf = out_thread.join().unwrap_or_default();
            let mut inner = child_entry_lock(&entry);
            inner.out = out_buf;
            inner.err = err_buf;
        });
    }
    process_wait_impl(handle);
    handle
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_process_pid() -> i64 {
    std::process::id() as i64
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_process_remove_env(key: *const u8) {
    unsafe { std::env::remove_var(native_str(key)) };
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_process_all_env_count() -> i64 {
    std::env::vars().count() as i64
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_process_all_env_get(index: i64) -> *mut u8 {
    match std::env::vars().nth(index as usize) {
        Some((k, v)) => alloc_str(&format!("{k}={v}")),
        None => alloc_str(""),
    }
}

pub fn process_chdir_impl(path: &str) -> i64 {
    match std::env::set_current_dir(path) {
        Ok(()) => 1,
        Err(_) => 0,
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_process_chdir(path: *const u8) -> i64 {
    process_chdir_impl(&native_str(path))
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_os_platform() -> *mut u8 {
    alloc_str(std::env::consts::OS)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_os_arch() -> *mut u8 {
    alloc_str(std::env::consts::ARCH)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_os_hostname() -> *mut u8 {
    let host = os_string("HOSTNAME");
    if !host.is_empty() {
        return alloc_str(&host);
    }
    if let Ok(text) = std::fs::read_to_string("/etc/hostname") {
        let trimmed = text.trim();
        if !trimmed.is_empty() {
            return alloc_str(trimmed);
        }
    }
    let win = os_string("COMPUTERNAME");
    if !win.is_empty() {
        return alloc_str(&win);
    }
    alloc_str("unknown")
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_os_tmpdir() -> *mut u8 {
    for key in ["TMPDIR", "TEMP", "TMP"] {
        let val = os_string(key);
        if !val.is_empty() {
            return alloc_str(&val);
        }
    }
    alloc_str(&std::env::temp_dir().to_string_lossy())
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_os_homedir() -> *mut u8 {
    for key in ["HOME", "USERPROFILE"] {
        let val = os_string(key);
        if !val.is_empty() {
            return alloc_str(&val);
        }
    }
    alloc_str("")
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_os_cpu_count() -> i64 {
    std::thread::available_parallelism().map(|n| n.get() as i64).unwrap_or(1)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_os_uptime() -> u64 {
    os_uptime_secs().to_bits()
}

fn spawn_args(cmd: *const u8, args: *const u8, cwd: *const u8, env: *const u8) -> (String, Vec<String>, String, Vec<String>) {
    (native_str(cmd), read_str_array(args), native_str(cwd), read_str_array(env))
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_process_spawn(
    cmd: *const u8,
    args: *const u8,
    cwd: *const u8,
    env: *const u8,
    si: i64,
    so: i64,
    se: i64,
) -> i64 {
    let (c, a, w, e) = spawn_args(cmd, args, cwd, env);
    process_spawn_impl(&c, &a, &w, &e, si, so, se)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_process_run(
    cmd: *const u8,
    args: *const u8,
    cwd: *const u8,
    env: *const u8,
    si: i64,
    so: i64,
    se: i64,
) -> i64 {
    let (c, a, w, e) = spawn_args(cmd, args, cwd, env);
    process_run_impl(&c, &a, &w, &e, si, so, se)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_process_pid_of(handle: i64) -> i64 {
    process_pid_of_impl(handle)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_process_write_stdin(handle: i64, buf: *mut u8, off: i64, len: i64) -> i64 {
    process_write_stdin_impl(handle, buf, off, len)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_process_read_stdout(handle: i64, buf: *mut u8, off: i64, len: i64) -> i64 {
    process_read_pipe_impl(handle, 1, buf, off, len)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_process_read_stderr(handle: i64, buf: *mut u8, off: i64, len: i64) -> i64 {
    process_read_pipe_impl(handle, 2, buf, off, len)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_process_close_stdin(handle: i64) {
    process_close_stdin_impl(handle)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_process_wait(handle: i64) -> i64 {
    process_wait_impl(handle)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_process_try_wait(handle: i64) -> i64 {
    process_try_wait_impl(handle)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_process_kill(handle: i64, sig: i64) -> i64 {
    process_kill_impl(handle, sig)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_process_take_stdout(handle: i64) -> i64 {
    process_take_pipe_impl(handle, 1)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_process_take_stderr(handle: i64) -> i64 {
    process_take_pipe_impl(handle, 2)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_process_exit_code(handle: i64) -> i64 {
    process_exit_code_impl(handle)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_process_forget(handle: i64) {
    process_forget_impl(handle)
}

#[cfg(test)]
mod clock_tests {
    use super::*;

    #[test]
    fn monotonic_non_decreasing() {
        unsafe {
            let a = rnx_clock_monotonic_nanos();
            let b = rnx_clock_monotonic_nanos();
            assert!(b >= a);
        }
    }

    #[test]
    fn sleep_advances_clock() {
        unsafe {
            let a = rnx_clock_monotonic_nanos();
            rnx_sleep_nanos(2_000_000);
            let b = rnx_clock_monotonic_nanos();
            assert!(b >= a + 1_000_000);
        }
    }
}

#[cfg(test)]
mod io_tests {
    use super::*;

    // Scratch names must be per-run. A fixed name lets two concurrent runs share
    // one directory, so each run finds the other's files already there and fails
    // on filesystem state it never got wrong.
    fn scratch_dir(tag: &str) -> crate::scratch::Scratch {
        crate::scratch::dir(&format!("io-native-{tag}"))
    }

    #[test]
    fn panic_backtrace_env_parsing() {
        assert!(parse_panic_backtrace_env(Some("1")));
        assert!(parse_panic_backtrace_env(Some("true")));
        assert!(!parse_panic_backtrace_env(Some("0")));
        assert!(!parse_panic_backtrace_env(Some("false")));
        assert!(!parse_panic_backtrace_env(Some("yes")));
        assert!(!parse_panic_backtrace_env(Some("")));
        assert_eq!(parse_panic_backtrace_env(None), cfg!(any(debug_assertions, rnx_panic_backtrace)));
    }

    #[test]
    fn file_write_read_remove_roundtrip() {
        let dir = scratch_dir("test");
        let path = dir.join("t.txt");
        let path_str = path.to_string_lossy().into_owned();
        let make_str = |text: &str| {
            let out = str_alloc(text.len());
            assert!(!out.is_null());
            unsafe {
                std::ptr::copy_nonoverlapping(text.as_ptr(), out.add(STR_HEADER), text.len());
                out.add(STR_HEADER).add(text.len()).write(0);
            }
            out
        };
        let p = make_str(&path_str);
        unsafe {
            assert!(!rnx_path_exists(p));
            let w = rnx_file_open(p, 1);
            assert!(!w.is_null());
            let t = make_str("hello io");
            assert_eq!(rnx_file_write_text(w, t), 8);
            rnx_file_flush(w);
            rnx_file_close(w);
            assert!(rnx_path_exists(p));
            let r = rnx_file_open(p, 0);
            assert!(!r.is_null());
            let back = rnx_file_read_text(r);
            assert_eq!(str_bytes(back), b"hello io");
            rnx_file_close(r);
            assert!(rnx_path_remove(p));
            assert!(!rnx_path_exists(p));
            assert!(rnx_file_open(p, 0).is_null());
            assert_eq!(rnx_file_write_text(std::ptr::null_mut(), t), -1);
            rnx_file_close(std::ptr::null_mut());
            rnx_file_flush(std::ptr::null_mut());
        }
    }

    #[test]
    fn file_read_null_and_write_only_returns_error() {
        unsafe {
            assert_eq!(str_bytes(rnx_file_read_text(std::ptr::null_mut())), b"");
            assert!(!file_read_text_err_impl(std::ptr::null_mut()).is_empty());
            assert!(file_read_impl(std::ptr::null_mut()).is_err());
        }
        let dir = scratch_dir("read-err");
        let path = dir.join("w.txt");
        let path_str = path.to_string_lossy().into_owned();
        let out = str_alloc(path_str.len());
        assert!(!out.is_null());
        unsafe {
            std::ptr::copy_nonoverlapping(path_str.as_ptr(), out.add(STR_HEADER), path_str.len());
            out.add(STR_HEADER).add(path_str.len()).write(0);
            let w = rnx_file_open(out, 1);
            assert!(!w.is_null());
            assert!(file_read_impl(w).is_err());
            assert!(!file_read_text_err_impl(w).is_empty());
            rnx_file_close(w);
        }
    }

    #[test]
    fn foreign_handle_is_never_dereferenced() {
        let foreign = usize::MAX as *mut u8;
        unsafe {
            rnx_file_close(foreign);
            rnx_file_close(foreign);
            rnx_file_flush(foreign);
            let t = str_alloc(1);
            assert!(!t.is_null());
            std::ptr::copy_nonoverlapping(b"x".as_ptr(), t.add(STR_HEADER), 1);
            t.add(STR_HEADER).add(1).write(0);
            assert_eq!(rnx_file_write_text(foreign, t), -1);
            assert_eq!(rnx_file_seek(foreign, 0), -1);
            assert_eq!(rnx_file_tell(foreign), -1);
            assert_eq!(str_bytes(rnx_file_read_text(foreign)), b"");
        }
        assert!(file_of(foreign).is_none());
        assert!(file_read_impl(foreign).is_err());
        assert_eq!(file_write_impl(foreign, b"x"), -1);
        assert_eq!(file_seek_impl(foreign, 0), -1);
        assert_eq!(file_tell_impl(foreign), -1);
    }

    #[test]
    fn double_close_of_live_handle_is_noop() {
        let dir = scratch_dir("double-close");
        let path = dir.join("d.txt");
        let path_str = path.to_string_lossy().into_owned();
        let out = str_alloc(path_str.len());
        assert!(!out.is_null());
        unsafe {
            std::ptr::copy_nonoverlapping(path_str.as_ptr(), out.add(STR_HEADER), path_str.len());
            out.add(STR_HEADER).add(path_str.len()).write(0);
            let w = rnx_file_open(out, 1);
            assert!(!w.is_null());
            rnx_file_close(w);
            assert!(file_of(w).is_none());
            assert_eq!(file_write_impl(w, b"x"), -1);
            rnx_file_close(w);
            rnx_file_close(w);
        }
    }

    #[test]
    fn sharded_files_parallel_balance() {
        const THREADS: usize = 8;
        const ITERS: usize = 400;
        std::thread::scope(|s| {
            for t in 0..THREADS {
                s.spawn(move || {
                    for i in 0..ITERS {
                        let addr = 0x7300_0000_0000usize + t * 0x10_0000 + i * 16;
                        let handle = addr as *mut u8;
                        assert!(std::ptr::eq(file_shard(addr), &FILES[(file_hash(addr) as usize) & (FILE_SHARDS - 1)]));
                        file_register(handle, false);
                        assert!(file_is_live(handle));
                        assert!(!file_is_readable(handle));
                        file_register(handle, true);
                        assert!(file_is_readable(handle));
                        file_register(handle, false);
                        assert!(file_is_readable(handle));
                        assert!(file_unregister(handle));
                        assert!(!file_is_live(handle));
                        assert!(!file_is_readable(handle));
                        assert!(!file_unregister(handle));
                    }
                });
            }
        });
    }

    #[test]
    fn stdio_handles_parallel_balance() {
        const THREADS: usize = 8;
        const ITERS: usize = 400;
        std::thread::scope(|s| {
            for t in 0..THREADS {
                s.spawn(move || {
                    for i in 0..ITERS {
                        let addr = 0x7400_0000_0000usize + t * 0x10_0000 + i * 16;
                        let handle = addr as *mut u8;
                        let fd = (i % 3) as i64;
                        stdio_write().insert(addr, fd);
                        assert_eq!(stdio_fd_of(handle), Some(fd));
                        assert_eq!(is_stdin_handle(handle), fd == 0);
                        stdio_write().remove(&addr);
                        assert_eq!(stdio_fd_of(handle), None);
                    }
                });
            }
        });
    }

    #[test]
    fn stdio_cache_refcount_lifecycle() {
        let mut cache = StdioCache::default();
        let handle = 0x7700_0000_0001usize;
        let other = 0x7700_0000_0002usize;
        assert_eq!(cache.dup_existing(1, false), None);
        assert_eq!(cache.close_handle(handle), StdioCacheClose::NotCached);
        cache.insert_handle(1, false, handle);
        cache.insert_handle(2, false, other);
        assert_eq!(cache.dup_existing(1, false), Some(handle));
        assert_eq!(cache.close_handle(handle), StdioCacheClose::Decremented);
        assert_eq!(cache.dup_existing(1, false), Some(handle));
        assert_eq!(cache.close_handle(handle), StdioCacheClose::Decremented);
        assert_eq!(cache.close_handle(handle), StdioCacheClose::Final);
        assert_eq!(cache.close_handle(handle), StdioCacheClose::NotCached);
        assert_eq!(cache.dup_existing(1, false), None);
        assert_eq!(cache.dup_existing(2, false), Some(other));
        assert_eq!(cache.close_handle(other), StdioCacheClose::Decremented);
        assert_eq!(cache.close_handle(other), StdioCacheClose::Final);
    }

    #[test]
    fn stdio_cache_overwrite_drops_reverse_index() {
        let mut cache = StdioCache::default();
        let first = 0x7700_0000_0011usize;
        let second = 0x7700_0000_0012usize;
        cache.insert_handle(1, false, first);
        cache.insert_handle(1, false, second);
        assert_eq!(cache.close_handle(first), StdioCacheClose::NotCached);
        assert_eq!(cache.dup_existing(1, false), Some(second));
        assert_eq!(cache.close_handle(second), StdioCacheClose::Decremented);
        assert_eq!(cache.close_handle(second), StdioCacheClose::Final);
        cache.insert_handle(1, false, first);
        cache.insert_handle(2, false, first);
        assert_eq!(cache.dup_existing(1, false), None);
        assert_eq!(cache.dup_existing(2, false), Some(first));
        assert_eq!(cache.close_handle(first), StdioCacheClose::Decremented);
        assert_eq!(cache.close_handle(first), StdioCacheClose::Final);
    }

    #[test]
    fn stdio_cache_global_helpers_parallel_balance() {
        const THREADS: usize = 8;
        const ITERS: usize = 400;
        std::thread::scope(|s| {
            for t in 0..THREADS {
                s.spawn(move || {
                    let fd = 100 + t as i64;
                    for i in 0..ITERS {
                        let handle = (0x7800_0000_0000usize + t * 0x10_0000 + i * 16) as *mut u8;
                        stdio_cache_insert(fd, false, handle);
                        assert_eq!(stdio_cache_dup_existing(fd, false), Some(handle));
                        assert_eq!(stdio_cache_close(handle), StdioCacheClose::Decremented);
                        assert_eq!(stdio_cache_close(handle), StdioCacheClose::Final);
                        assert_eq!(stdio_cache_close(handle), StdioCacheClose::NotCached);
                        assert_eq!(stdio_cache_dup_existing(fd, false), None);
                    }
                });
            }
        });
    }

    #[cfg(unix)]
    struct ChildCleanup(i64);

    #[cfg(unix)]
    impl Drop for ChildCleanup {
        fn drop(&mut self) {
            process_kill_impl(self.0, 9);
            process_wait_impl(self.0);
            process_forget_impl(self.0);
        }
    }

    #[cfg(unix)]
    #[test]
    fn child_try_wait_wait_cache_and_forget() {
        let h = process_spawn_impl("echo", &["child_cache".to_string()], "", &[], 2, 1, 2);
        let _cleanup = ChildCleanup(h);
        assert!(h > 0);
        assert!(process_pid_of_impl(h) > 0);
        let mut code = -1;
        for _ in 0..5000 {
            code = process_try_wait_impl(h);
            if code != -1 {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        assert_eq!(code, 0);
        assert_eq!(process_try_wait_impl(h), 0);
        assert_eq!(process_wait_impl(h), 0);
        assert_eq!(process_exit_code_impl(h), 0);
        assert_eq!(process_pid_of_impl(h), 0);
        assert_eq!(process_kill_impl(h, 9), 0);
        process_forget_impl(h);
        assert_eq!(process_pid_of_impl(h), 0);
        assert_eq!(process_exit_code_impl(h), -1);
        assert_eq!(process_wait_impl(h), -1);
        assert_eq!(process_try_wait_impl(h), -1);
        assert_eq!(process_kill_impl(h, 9), 0);
        process_forget_impl(h);
        let h2 = process_spawn_impl("echo", &["child_next".to_string()], "", &[], 2, 2, 2);
        let _cleanup2 = ChildCleanup(h2);
        assert!(h2 > h);
        assert_eq!(process_wait_impl(h2), 0);
        process_forget_impl(h2);
    }

    #[cfg(unix)]
    #[test]
    fn child_kill_sleep_then_cached_wait() {
        let h = process_spawn_impl("sleep", &["5".to_string()], "", &[], 2, 2, 2);
        let _cleanup = ChildCleanup(h);
        assert!(h > 0);
        assert!(process_pid_of_impl(h) > 0);
        assert_eq!(process_try_wait_impl(h), -1);
        assert_eq!(process_exit_code_impl(h), -1);
        assert_eq!(process_kill_impl(h, 9), 1);
        assert_eq!(process_wait_impl(h), 137);
        assert_eq!(process_try_wait_impl(h), 137);
        assert_eq!(process_wait_impl(h), 137);
        assert_eq!(process_exit_code_impl(h), 137);
        assert_eq!(process_pid_of_impl(h), 0);
        assert_eq!(process_kill_impl(h, 9), 0);
        process_forget_impl(h);
    }

    #[cfg(unix)]
    #[test]
    fn child_wait_does_not_block_other_children() {
        let a = process_spawn_impl("sleep", &["5".to_string()], "", &[], 2, 2, 2);
        let _cleanup_a = ChildCleanup(a);
        let (tx, rx) = std::sync::mpsc::channel::<i64>();
        std::thread::spawn(move || {
            let code = process_wait_impl(a);
            let _ = tx.send(code);
        });
        let b = process_spawn_impl("echo", &["other_child".to_string()], "", &[], 2, 2, 2);
        let _cleanup_b = ChildCleanup(b);
        assert_eq!(process_wait_impl(b), 0);
        process_forget_impl(b);
        let c = process_spawn_impl("sleep", &["5".to_string()], "", &[], 2, 2, 2);
        let _cleanup_c = ChildCleanup(c);
        assert_eq!(process_kill_impl(c, 9), 1);
        assert_eq!(process_wait_impl(c), 137);
        process_forget_impl(c);
        assert_eq!(process_kill_impl(a, 9), 1);
        let code = rx
            .recv_timeout(std::time::Duration::from_secs(10))
            .expect("wait thread did not finish");
        assert_eq!(code, 137);
        assert_eq!(process_exit_code_impl(a), 137);
        process_forget_impl(a);
    }

    #[cfg(unix)]
    #[test]
    fn child_same_child_wait_kill_try_wait_race() {
        let h = process_spawn_impl("sleep", &["5".to_string()], "", &[], 2, 2, 2);
        let _cleanup = ChildCleanup(h);
        std::thread::scope(|s| {
            let waiter = s.spawn(move || process_wait_impl(h));
            let killer = s.spawn(move || {
                let mut results = Vec::new();
                for _ in 0..100 {
                    results.push(process_kill_impl(h, 9));
                    std::thread::yield_now();
                }
                results
            });
            let tryer = s.spawn(move || {
                let mut results = Vec::new();
                for _ in 0..100 {
                    results.push(process_try_wait_impl(h));
                    std::thread::yield_now();
                }
                results
            });
            let code = waiter.join().expect("waiter panicked");
            let kills = killer.join().expect("killer panicked");
            let tries = tryer.join().expect("try_wait panicked");
            assert_eq!(code, 137);
            assert!(kills.iter().any(|r| *r == 1));
            assert!(kills.iter().all(|r| *r == 0 || *r == 1));
            assert!(tries.iter().all(|r| *r == -1 || *r == 137));
        });
        assert_eq!(process_exit_code_impl(h), 137);
        assert_eq!(process_try_wait_impl(h), 137);
        assert_eq!(process_wait_impl(h), 137);
        process_forget_impl(h);
    }

    #[cfg(unix)]
    #[test]
    fn child_distinct_children_concurrent_kill_wait() {
        const N: usize = 8;
        let mut handles = Vec::new();
        let mut cleanups = Vec::new();
        for _ in 0..N {
            let h = process_spawn_impl("sleep", &["5".to_string()], "", &[], 2, 2, 2);
            assert!(h > 0);
            handles.push(h);
            cleanups.push(ChildCleanup(h));
        }
        std::thread::scope(|s| {
            for h in &handles {
                let h = *h;
                s.spawn(move || {
                    assert_eq!(process_kill_impl(h, 9), 1);
                    assert_eq!(process_wait_impl(h), 137);
                    assert_eq!(process_exit_code_impl(h), 137);
                });
            }
        });
        for h in &handles {
            process_forget_impl(*h);
        }
        drop(cleanups);
    }

    #[cfg(unix)]
    #[test]
    fn child_pipe_write_read_close() {
        use crate::native::collections::{bytes_alloc_impl, bytes_free_impl, bytes_state};
        let h = process_spawn_impl("cat", &[], "", &[], 1, 1, 2);
        let _cleanup = ChildCleanup(h);
        let wbuf = bytes_alloc_impl(5);
        bytes_state(wbuf).data.copy_from_slice(b"ping\n");
        assert_eq!(process_write_stdin_impl(h, wbuf, 0, 5), 5);
        bytes_free_impl(wbuf);
        process_close_stdin_impl(h);
        process_close_stdin_impl(h);
        let rbuf = bytes_alloc_impl(64);
        let mut collected = Vec::new();
        for _ in 0..100 {
            let n = process_read_pipe_impl(h, 1, rbuf, 0, 64);
            assert!(n >= 0, "{n}");
            if n == 0 {
                break;
            }
            collected.extend_from_slice(&bytes_state(rbuf).data[..n as usize]);
        }
        assert_eq!(collected, b"ping\n");
        assert_eq!(process_wait_impl(h), 0);
        assert_eq!(process_read_pipe_impl(h, 1, rbuf, 0, 64), -1);
        bytes_free_impl(rbuf);
        process_forget_impl(h);
    }

    enum ChunkStep {
        Bytes(Vec<u8>),
        Retry,
        Error,
    }

    struct ScriptedChunks {
        steps: std::collections::VecDeque<ChunkStep>,
        rest: Vec<u8>,
        max_step: usize,
    }

    impl ScriptedChunks {
        fn new(steps: Vec<ChunkStep>, max_step: usize) -> Self {
            ScriptedChunks { steps: steps.into(), rest: Vec::new(), max_step }
        }

        fn next_chunk(&mut self, buf: &mut [u8]) -> i64 {
            if self.rest.is_empty() {
                match self.steps.pop_front() {
                    None => return 0,
                    Some(ChunkStep::Retry) => return -2,
                    Some(ChunkStep::Error) => return -1,
                    Some(ChunkStep::Bytes(bytes)) => self.rest = bytes,
                }
            }
            let n = self.rest.len().min(buf.len()).min(self.max_step.max(1));
            buf[..n].copy_from_slice(&self.rest[..n]);
            self.rest.drain(..n);
            n as i64
        }
    }

    fn scripted_reader(
        script: &std::sync::Mutex<ScriptedChunks>,
    ) -> impl FnMut(&mut [u8]) -> i64 + '_ {
        move |buf: &mut [u8]| script.lock().unwrap_or_else(|e| e.into_inner()).next_chunk(buf)
    }

    #[test]
    fn read_line_splits_chunks_mid_line_and_eof_without_newline() {
        let serial = std::sync::Mutex::new(());
        let leftover = std::sync::Mutex::new(Vec::new());
        let script = std::sync::Mutex::new(ScriptedChunks::new(
            vec![
                ChunkStep::Bytes(b"hel".to_vec()),
                ChunkStep::Bytes(b"lo\nwor".to_vec()),
                ChunkStep::Bytes(b"ld\npartial".to_vec()),
            ],
            4096,
        ));
        assert_eq!(read_line_with(&serial, &leftover, scripted_reader(&script)), "Lhello");
        assert_eq!(stdin_leftover_len_in(&leftover), 3);
        assert_eq!(read_line_with(&serial, &leftover, scripted_reader(&script)), "Lworld");
        assert_eq!(read_line_with(&serial, &leftover, scripted_reader(&script)), "Lpartial");
        assert_eq!(stdin_leftover_len_in(&leftover), 0);
        assert_eq!(read_line_with(&serial, &leftover, scripted_reader(&script)), "E");
    }

    #[test]
    fn read_line_retry_error_nul_and_long_line() {
        let serial = std::sync::Mutex::new(());
        let leftover = std::sync::Mutex::new(Vec::new());
        let long = vec![b'a'; 10_000];
        let mut first = b"a\x00b\n".to_vec();
        first.extend_from_slice(&long);
        first.push(b'\n');
        let script = std::sync::Mutex::new(ScriptedChunks::new(
            vec![ChunkStep::Retry, ChunkStep::Bytes(first)],
            4096,
        ));
        let nul = read_line_with(&serial, &leftover, scripted_reader(&script));
        assert_eq!(nul.as_bytes(), b"La\x00b");
        let got_long = read_line_with(&serial, &leftover, scripted_reader(&script));
        assert_eq!(got_long.len(), 10_001);
        assert!(got_long[1..].bytes().all(|b| b == b'a'));

        let err_script = std::sync::Mutex::new(ScriptedChunks::new(
            vec![ChunkStep::Bytes(b"abc".to_vec()), ChunkStep::Error],
            4096,
        ));
        assert_eq!(read_line_with(&serial, &leftover, scripted_reader(&err_script)), "R");
        assert_eq!(take_stdin_leftover_from(&leftover), b"abc".to_vec());
        let eof_script = std::sync::Mutex::new(ScriptedChunks::new(vec![], 4096));
        assert_eq!(read_line_with(&serial, &leftover, scripted_reader(&eof_script)), "E");
    }

    #[test]
    fn stdin_leftover_splice_roundtrip() {
        let leftover = std::sync::Mutex::new(b"leftover".to_vec());
        let taken = take_stdin_leftover_from(&leftover);
        assert_eq!(taken, b"leftover".to_vec());
        assert_eq!(stdin_leftover_len_in(&leftover), 0);
        splice_stdin_leftover_front_in(&leftover, taken[2..].to_vec());
        assert_eq!(stdin_leftover_len_in(&leftover), 6);
        assert_eq!(take_stdin_leftover_from(&leftover), b"ftover".to_vec());
    }

    #[test]
    fn read_line_concurrent_readers_preserve_lines() {
        let stream: Vec<u8> = (0..10).map(|i| format!("l{i}\n")).collect::<String>().into_bytes();
        let serial = std::sync::Arc::new(std::sync::Mutex::new(()));
        let leftover = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let script = std::sync::Arc::new(std::sync::Mutex::new(ScriptedChunks::new(
            vec![ChunkStep::Bytes(stream)],
            3,
        )));
        let (tx, rx) = std::sync::mpsc::channel::<Vec<String>>();
        std::thread::scope(|s| {
            for _ in 0..2 {
                let serial = serial.clone();
                let leftover = leftover.clone();
                let script = script.clone();
                let tx = tx.clone();
                s.spawn(move || {
                    let mut lines = Vec::new();
                    for _ in 0..5 {
                        lines.push(read_line_with(&serial, &leftover, scripted_reader(&script)));
                    }
                    let _ = tx.send(lines);
                });
            }
            drop(tx);
            let mut got = Vec::new();
            for _ in 0..2 {
                let part = rx
                    .recv_timeout(std::time::Duration::from_secs(10))
                    .expect("read_line worker did not finish");
                got.extend(part);
            }
            got.sort();
            let want: Vec<String> = (0..10).map(|i| format!("Ll{i}")).collect();
            assert_eq!(got, want);
        });
    }

    #[test]
    fn prefixed_line_valid_and_invalid_utf8() {
        assert_eq!(prefixed_line(b"hello"), "Lhello");
        assert_eq!(prefixed_line(b""), "L");
        assert_eq!(prefixed_line(&[0xff, b'a']), "L\u{fffd}a");
    }

    #[test]
    fn protected_path_git_component_case_insensitive() {
        let dir = scratch_dir("protected");
        let base = dir.join("proj").to_string_lossy().into_owned();
        assert!(is_protected_path(&format!("{base}/.git/config")));
        assert!(is_protected_path(&format!("{base}/.GIT/config")));
        assert!(is_protected_path(&format!("{base}/sub/Project.config")));
        assert!(!is_protected_path(&format!("{base}/src/main.rs")));
        assert!(!is_protected_path(&format!("{base}/gitignore")));
    }

    #[test]
    fn protected_path_export_verdict_matrix() {
        fn verdict(text: &str) -> bool {
            let p = alloc_str(text);
            assert!(!p.is_null());
            unsafe { __rnx_is_protected_path(p) }
        }
        fn verdict_bytes(bytes: &[u8]) -> bool {
            let p = str_alloc(bytes.len());
            assert!(!p.is_null());
            unsafe {
                std::ptr::copy_nonoverlapping(bytes.as_ptr(), p.add(STR_HEADER), bytes.len());
                p.add(STR_HEADER).add(bytes.len()).write(0);
            }
            unsafe { __rnx_is_protected_path(p) }
        }
        let dir = scratch_dir("export-prot");
        let base = dir.join("proj").to_string_lossy().into_owned();
        let bare = dir.join("bare").to_string_lossy().into_owned();
        let mani = dir.join("mani");
        std::fs::create_dir_all(&mani).unwrap();
        std::fs::write(mani.join("Project.config"), "").unwrap();
        let mani = mani.to_string_lossy().into_owned();

        for path in [
            "Project.config",
            "sub/Project.deplock",
            "PROJECT.CONFIG",
            "sub/../Project.config",
            ".git/refs/heads/main",
        ] {
            assert!(verdict(path), "{path}");
        }
        for path in [
            format!("{base}/.git/config"),
            format!("{base}/.GiT/config"),
            format!("{base}/.rnx/cache/x"),
            format!("{base}/sub/Project.config"),
            format!("{base}/src/../.git/config"),
            format!("{base}/src/../../.git/config"),
            format!("{mani}/target/out.bin"),
        ] {
            assert!(verdict(&path), "{path}");
        }
        for path in [
            "notes.txt".to_string(),
            "Project.config.bak".to_string(),
            ".gitignore".to_string(),
            format!("{base}/src/main.rs"),
            format!("{base}/gitignore"),
            format!("{base}/.gitignore"),
            format!("{base}/.git/../src/main.rs"),
            format!("{base}/target/out.bin"),
            format!("{base}/targetx/out.bin"),
            format!("{base}/other/out.bin"),
            format!("{bare}/target/out.bin"),
        ] {
            assert!(!verdict(&path), "{path}");
        }

        assert_eq!(unsafe { __rnx_is_protected_path(std::ptr::null()) }, is_protected_path(""));
        assert_eq!(verdict(""), is_protected_path(""));
        assert!(!verdict("Project.config\u{0}.bak"));
        assert!(!verdict("notes\u{0}.txt"));
        assert!(verdict_bytes(b".git/\xff"));
        assert!(!verdict_bytes(b"\xff.txt"));
        assert!(verdict_bytes(b"Project.config"));

        unsafe { __rnx_check_protected_write(alloc_str("notes.txt")) };
    }

    #[test]
    fn s301_trap_child_process() {
        let mode = std::env::var("RNX_10AT_S301_CHILD").unwrap_or_default();
        if !mode.is_empty() {
            let display = std::env::var("RNX_10AT_S301_DISPLAY").unwrap_or_default();
            let p = alloc_str(&display);
            #[cfg(target_os = "linux")]
            if mode == "export" {
                let expected = format!("panic [S301]: Protected Path Violation\n  Attempted modifying access to protected file or directory: '{display}'\n  Protected project configurations and VCS metadata cannot be modified at runtime.");
                unsafe extern "C" {
                    fn setjmp(env: *mut u8) -> i32;
                }
                let mut buf = [0u64; 32];
                let env_ptr = buf.as_mut_ptr() as *mut u8;
                unsafe {
                    if setjmp(env_ptr) == 0 {
                        crate::native::export::rnx_export_push(env_ptr);
                        __rnx_check_protected_write(p);
                        std::process::exit(97);
                    }
                    let last = crate::native::export::rnx_last_error();
                    let text = std::ffi::CStr::from_ptr(last as *const std::ffi::c_char).to_str().unwrap();
                    assert_eq!(text, expected);
                    println!("RNX10AT-S301-EXPORT-OK");
                }
                return;
            }
            unsafe { __rnx_check_protected_write(p) };
            return;
        }
        let dir = scratch_dir("s301trap");
        let display = dir.join("proj/.git/config").to_string_lossy().into_owned();
        let expected = format!("panic [S301]: Protected Path Violation\n  Attempted modifying access to protected file or directory: '{display}'\n  Protected project configurations and VCS metadata cannot be modified at runtime.");
        let exe = std::env::current_exe().unwrap();
        let plain = std::process::Command::new(&exe)
            .args(["s301_trap_child_process", "--nocapture"])
            .env("RNX_10AT_S301_CHILD", "plain")
            .env("RNX_10AT_S301_DISPLAY", &display)
            .output()
            .unwrap();
        assert_eq!(
            plain.status.code(),
            Some(1),
            "plain child: stdout `{}` stderr `{}`",
            String::from_utf8_lossy(&plain.stdout),
            String::from_utf8_lossy(&plain.stderr)
        );
        assert_eq!(String::from_utf8_lossy(&plain.stderr), format!("{expected}\n"));
        #[cfg(target_os = "linux")]
        {
            let export = std::process::Command::new(&exe)
                .args(["s301_trap_child_process", "--nocapture"])
                .env("RNX_10AT_S301_CHILD", "export")
                .env("RNX_10AT_S301_DISPLAY", &display)
                .output()
                .unwrap();
            let stdout = String::from_utf8_lossy(&export.stdout).into_owned();
            let stderr = String::from_utf8_lossy(&export.stderr).into_owned();
            assert!(export.status.success(), "export child: stdout `{stdout}` stderr `{stderr}`");
            assert!(stdout.contains("RNX10AT-S301-EXPORT-OK"), "export child: stdout `{stdout}` stderr `{stderr}`");
        }
    }

    #[test]
    fn read_line_recovers_poisoned_serial_and_buffer() {
        let serial = std::sync::Arc::new(std::sync::Mutex::new(()));
        let leftover = std::sync::Arc::new(std::sync::Mutex::new(b"x".to_vec()));
        let s1 = serial.clone();
        let _ = std::thread::spawn(move || {
            let _g = s1.lock().unwrap_or_else(|e| e.into_inner());
            panic!("poison serial for test");
        })
        .join();
        let l1 = leftover.clone();
        let _ = std::thread::spawn(move || {
            let _g = l1.lock().unwrap_or_else(|e| e.into_inner());
            panic!("poison leftover for test");
        })
        .join();
        let script = std::sync::Mutex::new(ScriptedChunks::new(vec![], 4096));
        assert_eq!(read_line_with(&serial, &leftover, scripted_reader(&script)), "Lx");
        assert_eq!(read_line_with(&serial, &leftover, scripted_reader(&script)), "E");
    }
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod foreign_tests {
    use super::*;

    #[test]
    fn foreign_cache_hit_miss_overwrite() {
        assert_eq!(foreign_cache_get("rnx-x4-no-lib", "rnx-x4-no-sym"), None);
        foreign_cache_put("rnx-x4-no-lib", "rnx-x4-sym", 0x1234);
        assert_eq!(foreign_cache_get("rnx-x4-no-lib", "rnx-x4-sym"), Some(0x1234));
        assert_eq!(foreign_cache_get("rnx-x4-no-lib", "rnx-x4-other"), None);
        foreign_cache_put("rnx-x4-no-lib", "rnx-x4-sym", 0x5678);
        assert_eq!(foreign_cache_get("rnx-x4-no-lib", "rnx-x4-sym"), Some(0x5678));
    }

    #[test]
    fn foreign_cache_parallel_balance() {
        const THREADS: usize = 8;
        const ITERS: usize = 400;
        std::thread::scope(|s| {
            for t in 0..THREADS {
                s.spawn(move || {
                    let lib = format!("rnx-x4-lib-{t}");
                    for i in 0..ITERS {
                        let sym = format!("sym-{i}");
                        let addr = 0x7500_0000usize + t * 0x10_0000 + i;
                        foreign_cache_put(&lib, &sym, addr);
                        assert_eq!(foreign_cache_get(&lib, &sym), Some(addr));
                        assert_eq!(foreign_cache_get(&lib, &format!("sym-{i}-miss")), None);
                    }
                });
            }
        });
    }

    #[cfg(unix)]
    #[test]
    fn resolve_foreign_hits_cache() {
        let first = resolve_foreign("c", "malloc").expect("malloc in libc");
        assert!(!first.is_null());
        let second = resolve_foreign("c", "malloc").expect("malloc cached");
        assert_eq!(first, second);
        assert!(resolve_foreign("c", "rnx_x4_no_such_symbol").is_none());
    }
}

#[cfg(all(test, unix))]
mod term_tests {
    use super::*;
    use std::os::fd::AsRawFd;

    fn devnull_fd() -> std::fs::File {
        std::fs::File::open("/dev/null").unwrap()
    }

    #[test]
    fn is_tty_false_off_tty() {
        assert!(!io_is_tty_impl(-1));
        assert!(!io_is_tty_impl(i64::MAX));
        let null = devnull_fd();
        assert!(!io_is_tty_impl(null.as_raw_fd() as i64));
        unsafe {
            assert!(!rnx_io_is_tty(-1));
            assert!(!rnx_io_is_tty(null.as_raw_fd() as i64));
        }
    }

    #[test]
    fn winsize_falls_back_off_tty() {
        let null = devnull_fd();
        assert_eq!(io_winsize_of(null.as_raw_fd() as i64), (80, 24));
        assert_eq!(io_winsize_of(-1), (80, 24));
        assert_eq!(io_winsize_impl(), io_winsize_of(1));
        unsafe {
            let arr = rnx_io_winsize();
            assert!(!arr.is_null());
            assert_eq!(rnx_array_len(arr), 2);
            let cols = rnx_array_get(arr, 0, 8) as i64;
            let rows = rnx_array_get(arr, 1, 8) as i64;
            assert!(cols > 0 && rows > 0);
        }
    }

    #[test]
    fn set_raw_errs_off_tty_never_aborts() {
        let null = devnull_fd();
        let fd = null.as_raw_fd() as i64;
        assert!(io_set_raw_impl(-1, true).is_err());
        assert!(io_set_raw_impl(fd, true).is_err());
        assert!(io_set_raw_impl(fd, false).is_err());
        unsafe {
            let err = rnx_io_set_raw(-1, 1);
            assert!(!str_bytes(err).is_empty());
            let err = rnx_io_set_raw(fd, 1);
            assert!(!str_bytes(err).is_empty());
            let ok = rnx_io_set_raw(fd, 0);
            assert!(!str_bytes(ok).is_empty());
        }
    }

    #[test]
    fn from_handle_bad_fd_is_null() {
        assert!(file_from_handle_impl(-1, true, true).is_null());
        assert!(file_from_handle_impl(1 << 40, true, true).is_null());
        unsafe {
            assert!(rnx_file_from_handle(-1, 1, 1).is_null());
        }
    }

    #[test]
    fn from_handle_dup_roundtrip() {
        let null = devnull_fd();
        let fd = null.as_raw_fd() as i64;
        let readable = file_from_handle_impl(fd, true, false);
        assert!(!readable.is_null());
        assert_eq!(stdio_fd_of(readable), Some(fd));
        assert!(file_read_text_err_impl(readable).is_empty());
        let write_only = file_from_handle_impl(fd, false, true);
        assert!(!write_only.is_null());
        assert!(!file_read_text_err_impl(write_only).is_empty());
        unsafe {
            rnx_file_close(readable);
            rnx_file_close(write_only);
        }
        assert_eq!(stdio_fd_of(readable), None);
    }

    #[test]
    fn exit_hook_drains_saved_modes_without_tty() {
        raw_exit_hook_install();
        SAVED_TERMIOS.lock().unwrap_or_else(|e| e.into_inner()).insert(-1, unsafe { std::mem::zeroed() });
        restore_all_raw_modes();
        assert!(!SAVED_TERMIOS.lock().unwrap_or_else(|e| e.into_inner()).contains_key(&-1));
    }
}

#[cfg(test)]
mod env_tests {
    use super::*;

    #[test]
    fn set_get_roundtrip() {
        let k = alloc_str("RNX_NATIVE_TEST_KEY");
        let v = alloc_str("hello");
        unsafe {
            rnx_env_set(k, v);
            let back = rnx_env_get(k);
            assert_eq!(str_bytes(back), b"hello");
            let missing = alloc_str("RNX_NATIVE_TEST_MISSING_XYZ");
            let empty = rnx_env_get(missing);
            assert_eq!(str_bytes(empty), b"");
        }
    }

    #[test]
    fn args_default_nonempty_and_oob_null() {
        unsafe {
            assert!(rnx_env_args_count() >= 1);
            assert!(rnx_env_args_get(1 << 30).is_null());
            let first = rnx_env_args_get(0);
            assert!(!first.is_null());
        }
    }

    #[test]
    fn cwd_nonempty() {
        unsafe {
            let c = rnx_env_cwd();
            assert!(!str_bytes(c).is_empty());
        }
    }
}

#[cfg(test)]
mod panic_handler_tests {
    use super::*;
    use std::sync::Mutex as StdMutex;

    static RECORDED: StdMutex<Vec<String>> = StdMutex::new(Vec::new());
    static SERIAL: StdMutex<()> = StdMutex::new(());

    unsafe extern "C" fn recording_handler(text: *const u8) {
        let seen = String::from_utf8_lossy(str_bytes(text)).into_owned();
        let inner = try_dispatch_panic_handler("nested panic");
        RECORDED.lock().unwrap().push(format!("{seen}|inner={inner}"));
    }

    #[test]
    fn dispatch_without_handler_is_false() {
        let _guard = SERIAL.lock().unwrap();
        reset_panic_handler_for_test();
        assert!(!try_dispatch_panic_handler("index out of bounds"));
    }

    #[test]
    fn dispatch_invokes_handler_with_message_and_blocks_reentry() {
        let _guard = SERIAL.lock().unwrap();
        reset_panic_handler_for_test();
        RECORDED.lock().unwrap().clear();
        unsafe { rnx_set_panic_handler(Some(recording_handler)) };
        assert!(try_dispatch_panic_handler("index out of bounds"));
        assert_eq!(
            RECORDED.lock().unwrap().as_slice(),
            ["index out of bounds|inner=false"]
        );
        reset_panic_handler_for_test();
        assert!(!try_dispatch_panic_handler("index out of bounds"));
    }

    #[test]
    fn set_null_handler_keeps_default_path() {
        let _guard = SERIAL.lock().unwrap();
        reset_panic_handler_for_test();
        unsafe { rnx_set_panic_handler(None) };
        assert!(!try_dispatch_panic_handler("index out of bounds"));
    }
}

#[cfg(not(target_arch = "wasm32"))]
pub(crate) static DL_HANDLES: LazyLock<Mutex<IntHashMap<String, usize>>> =
    LazyLock::new(|| Mutex::new(IntHashMap::default()));

#[cfg(not(target_arch = "wasm32"))]
static NATIVE_SEARCH_PATHS: LazyLock<Mutex<Vec<std::path::PathBuf>>> =
    LazyLock::new(|| Mutex::new(Vec::new()));

#[cfg(not(target_arch = "wasm32"))]
pub fn set_native_search_paths(paths: Vec<std::path::PathBuf>) {
    if let Ok(mut guard) = NATIVE_SEARCH_PATHS.lock() {
        *guard = paths;
    }
    if let Ok(mut handles) = DL_HANDLES.lock() {
        handles.clear();
    }
    if let Ok(mut symbols) = foreign_symbols().write() {
        symbols.clear();
    }
}

#[cfg(not(target_arch = "wasm32"))]
static FOREIGN_SYMBOLS: std::sync::OnceLock<
    std::sync::RwLock<IntHashMap<String, IntHashMap<String, usize>>>,
> = std::sync::OnceLock::new();

#[cfg(not(target_arch = "wasm32"))]
fn foreign_symbols() -> &'static std::sync::RwLock<IntHashMap<String, IntHashMap<String, usize>>> {
    FOREIGN_SYMBOLS.get_or_init(|| std::sync::RwLock::new(IntHashMap::default()))
}

#[cfg(not(target_arch = "wasm32"))]
fn foreign_cache_get(lib: &str, symbol: &str) -> Option<usize> {
    foreign_symbols()
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .get(lib)
        .and_then(|m| m.get(symbol))
        .copied()
}

#[cfg(not(target_arch = "wasm32"))]
fn foreign_cache_put(lib: &str, symbol: &str, addr: usize) {
    let mut guard = foreign_symbols().write().unwrap_or_else(|e| e.into_inner());
    if let Some(symbols) = guard.get_mut(lib) {
        symbols.insert(symbol.to_string(), addr);
        return;
    }
    let mut symbols = IntHashMap::default();
    symbols.insert(symbol.to_string(), addr);
    guard.insert(lib.to_string(), symbols);
}

#[cfg(all(unix, not(target_arch = "wasm32")))]
fn dl_handle(lib: &str) -> Option<*mut libc::c_void> {
    if lib == "c" {
        return Some(libc::RTLD_DEFAULT as *mut libc::c_void);
    }
    {
        let guard = DL_HANDLES.lock().ok()?;
        if let Some(h) = guard.get(lib) {
            return Some(*h as *mut libc::c_void);
        }
    }
    let mut cands: Vec<String> = Vec::new();
    if let Ok(paths) = NATIVE_SEARCH_PATHS.lock() {
        for dir in paths.iter() {
            cands.push(dir.join(format!("lib{lib}.so")).to_string_lossy().into_owned());
            cands.push(dir.join(format!("{lib}.so")).to_string_lossy().into_owned());
        }
    }
    cands.push(format!("lib{lib}.so"));
    cands.push(format!("lib{lib}.so.1"));
    cands.push(lib.to_string());
    for cand in &cands {
        let Ok(path) = std::ffi::CString::new(cand.as_str()) else {
            continue;
        };
        let h = unsafe { libc::dlopen(path.as_ptr(), libc::RTLD_NOW | libc::RTLD_LOCAL) };
        if !h.is_null() {
            if let Ok(mut guard) = DL_HANDLES.lock() {
                guard.insert(lib.to_string(), h as usize);
            }
            return Some(h);
        }
    }
    None
}

/// Resolve a foreign C symbol for `from native "lib"` calls.
/// `lib` holds the cleaned name (`local:`/`lib` prefixes stripped).
/// Returns the symbol address, or `None` when the library or symbol is missing.
#[cfg(all(unix, not(target_arch = "wasm32")))]
pub fn resolve_foreign(lib: &str, symbol: &str) -> Option<*const u8> {
    if let Some(addr) = foreign_cache_get(lib, symbol) {
        return Some(addr as *const u8);
    }
    let h = dl_handle(lib)?;
    let Ok(sym) = std::ffi::CString::new(symbol) else {
        return None;
    };
    let p = unsafe { libc::dlsym(h, sym.as_ptr()) };
    if p.is_null() {
        return None;
    }
    foreign_cache_put(lib, symbol, p as usize);
    Some(p as *const u8)
}

#[cfg(target_arch = "wasm32")]
pub fn resolve_foreign(_lib: &str, _symbol: &str) -> Option<*const u8> {
    None
}

#[cfg(windows)]
unsafe extern "C" {
    fn LoadLibraryA(name: *const u8) -> *mut std::ffi::c_void;
    fn GetProcAddress(handle: *mut std::ffi::c_void, name: *const u8) -> *const u8;
}

#[cfg(windows)]
fn dl_handle(lib: &str) -> Option<*mut std::ffi::c_void> {
    {
        let guard = DL_HANDLES.lock().ok()?;
        if let Some(h) = guard.get(lib) {
            return Some(*h as *mut std::ffi::c_void);
        }
    }
    let cands = [format!("{lib}.dll"), lib.to_string()];
    for cand in &cands {
        let Ok(name) = std::ffi::CString::new(cand.as_str()) else {
            continue;
        };
        let h = unsafe { LoadLibraryA(name.as_ptr() as *const u8) };
        if !h.is_null() {
            if let Ok(mut guard) = DL_HANDLES.lock() {
                guard.insert(lib.to_string(), h as usize);
            }
            return Some(h);
        }
    }
    None
}

#[cfg(windows)]
pub fn resolve_foreign(lib: &str, symbol: &str) -> Option<*const u8> {
    if let Some(addr) = foreign_cache_get(lib, symbol) {
        return Some(addr as *const u8);
    }
    let h = dl_handle(lib)?;
    let Ok(sym) = std::ffi::CString::new(symbol) else {
        return None;
    };
    let p = unsafe { GetProcAddress(h, sym.as_ptr() as *const u8) };
    if p.is_null() {
        return None;
    }
    foreign_cache_put(lib, symbol, p as usize);
    Some(p)
}
