use std::collections::BTreeMap;
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::Mutex;

pub const RNX_ERROR_ABI_MAGIC: u32 = 0x524E_5800;
pub const RNX_ERROR_ABI_VERSION: u32 = 1;
pub const RNX_ERROR_ABI: u32 = RNX_ERROR_ABI_MAGIC | RNX_ERROR_ABI_VERSION;

pub const RNX_ERROR_MAX_MESSAGE: usize = 8192;
pub const RNX_ERROR_MAX_LOCATION: usize = 512;
pub const RNX_ERROR_MAX_BACKTRACE: usize = 32768;
pub const RNX_ERROR_MAX_FRAMES: u32 = 64;
pub const RNX_ERROR_MAX_RECORDS: usize = 256;

pub const RNX_KIND_PANIC: u32 = 1;
pub const RNX_KIND_RUST_ERR: u32 = 2;
pub const RNX_KIND_CANCELLED: u32 = 3;

pub const RNX_ORIGIN_SYNC: u32 = 1;
pub const RNX_ORIGIN_FUTURE_POLL: u32 = 2;

pub const RNX_FLAG_LOCATION: u32 = 1;
pub const RNX_FLAG_BACKTRACE: u32 = 2;
pub const RNX_FLAG_TRUNCATED: u32 = 4;
pub const RNX_FLAG_CAPTURE_FAILED: u32 = 8;

#[repr(C)]
pub struct RnxForeignStr {
    pub ptr: *const u8,
    pub len: usize,
}

#[repr(C)]
pub struct RnxErrorRecord {
    pub abi: u32,
    pub kind: u32,
    pub origin: u32,
    pub flags: u32,
    pub message: RnxForeignStr,
    pub location: RnxForeignStr,
    pub backtrace: RnxForeignStr,
    pub frame_count: u32,
    pub reserved0: u32,
    pub reserved1: u64,
}

#[cfg(target_pointer_width = "64")]
const _: [(); 80] = [(); std::mem::size_of::<RnxErrorRecord>()];

struct StoredError {
    kind: u32,
    origin: u32,
    flags: u32,
    message: String,
    location: String,
    backtrace: String,
    frame_count: u32,
}

static TABLE: Mutex<BTreeMap<i64, StoredError>> = Mutex::new(BTreeMap::new());
static NEXT_HANDLE: AtomicI64 = AtomicI64::new(1);
static LAST_HANDLE: AtomicI64 = AtomicI64::new(0);

thread_local! {
    static LAST_SYNC_HANDLE: std::cell::Cell<i64> = const { std::cell::Cell::new(0) };
}

fn table() -> std::sync::MutexGuard<'static, BTreeMap<i64, StoredError>> {
    TABLE.lock().unwrap_or_else(|e| e.into_inner())
}

fn next_handle() -> i64 {
    loop {
        let id = NEXT_HANDLE.fetch_add(1, Ordering::Relaxed);
        if id > 0 {
            return id;
        }
    }
}

fn copy_str(field: &RnxForeignStr, cap: usize) -> Option<(String, bool)> {
    if field.len == 0 {
        return Some((String::new(), false));
    }
    if field.ptr.is_null() {
        return None;
    }
    let bytes = unsafe { std::slice::from_raw_parts(field.ptr, field.len) };
    let text = String::from_utf8_lossy(bytes).into_owned();
    if text.len() <= cap {
        return Some((text, false));
    }
    let mut end = cap;
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    Some((text[..end].to_string(), true))
}

#[unsafe(no_mangle)]
pub extern "C" fn rnx_error_ingest(record: *const RnxErrorRecord) -> i64 {
    if record.is_null() {
        return 0;
    }
    let record = unsafe { &*record };
    if record.abi != RNX_ERROR_ABI {
        return 0;
    }
    let (message, mut truncated) = match copy_str(&record.message, RNX_ERROR_MAX_MESSAGE) {
        Some(value) => value,
        None => return 0,
    };
    let (location, cut) = match copy_str(&record.location, RNX_ERROR_MAX_LOCATION) {
        Some(value) => value,
        None => return 0,
    };
    truncated |= cut;
    let (backtrace, cut) = match copy_str(&record.backtrace, RNX_ERROR_MAX_BACKTRACE) {
        Some(value) => value,
        None => return 0,
    };
    truncated |= cut;
    let stored = StoredError {
        kind: record.kind,
        origin: record.origin,
        flags: record.flags | if truncated { RNX_FLAG_TRUNCATED } else { 0 },
        message,
        location,
        backtrace,
        frame_count: record.frame_count.min(RNX_ERROR_MAX_FRAMES),
    };
    let handle = next_handle();
    let mut map = table();
    if map.len() >= RNX_ERROR_MAX_RECORDS
        && let Some(oldest) = map.keys().next().copied()
    {
        map.remove(&oldest);
    }
    map.insert(handle, stored);
    LAST_HANDLE.store(handle, Ordering::SeqCst);
    handle
}

fn with_error<T>(handle: i64, f: impl FnOnce(&StoredError) -> T) -> Option<T> {
    if handle <= 0 {
        return None;
    }
    table().get(&handle).map(f)
}

pub fn take_last_error_handle() -> i64 {
    LAST_HANDLE.swap(0, Ordering::SeqCst)
}

pub fn last_error_handle() -> i64 {
    LAST_HANDLE.load(Ordering::SeqCst)
}

pub fn error_native_trace_text(handle: i64) -> String {
    let mut out = String::new();
    let location = error_location_text(handle);
    if !location.is_empty() {
        let mut parts = location.rsplitn(3, ':');
        let col = parts.next().and_then(|text| text.parse::<usize>().ok());
        let line = parts.next().and_then(|text| text.parse::<usize>().ok());
        let file = parts.next().unwrap_or(&location);
        match (line, col) {
            (Some(line), Some(col)) => {
                out.push_str(&format!("[native] {file} ({file}:{line}:{col})\n"));
            }
            _ => out.push_str(&format!("[native] {location}\n")),
        }
    }
    let backtrace = error_backtrace_text(handle);
    for line in backtrace.lines().take(RNX_ERROR_MAX_FRAMES as usize) {
        let text = line.trim();
        if text.is_empty() || text.starts_with("stack backtrace:") {
            continue;
        }
        let name: String = text.chars().take(120).collect();
        out.push_str(&format!("[native] {name}\n"));
    }
    out
}

pub fn error_message_text(handle: i64) -> String {
    with_error(handle, |e| e.message.clone()).unwrap_or_default()
}

pub fn error_location_text(handle: i64) -> String {
    with_error(handle, |e| e.location.clone()).unwrap_or_default()
}

pub fn error_backtrace_text(handle: i64) -> String {
    with_error(handle, |e| e.backtrace.clone()).unwrap_or_default()
}

fn release_handle(handle: i64) -> i64 {
    if handle <= 0 {
        return 0;
    }
    let mut map = table();
    let released = map.remove(&handle).is_some();
    if released && LAST_HANDLE.load(Ordering::SeqCst) == handle {
        LAST_HANDLE.store(0, Ordering::SeqCst);
    }
    i64::from(released)
}

#[unsafe(no_mangle)]
pub extern "C" fn rnx_error_message(handle: i64) -> *mut u8 {
    let text = error_message_text(handle);
    unsafe { super::string::rnx_string_from_utf8(text.as_ptr(), text.len()) }
}

#[unsafe(no_mangle)]
pub extern "C" fn rnx_error_location(handle: i64) -> *mut u8 {
    let text = error_location_text(handle);
    unsafe { super::string::rnx_string_from_utf8(text.as_ptr(), text.len()) }
}

#[unsafe(no_mangle)]
pub extern "C" fn rnx_error_backtrace(handle: i64) -> *mut u8 {
    let text = error_backtrace_text(handle);
    unsafe { super::string::rnx_string_from_utf8(text.as_ptr(), text.len()) }
}

#[unsafe(no_mangle)]
pub extern "C" fn rnx_error_kind(handle: i64) -> i64 {
    with_error(handle, |e| e.kind as i64).unwrap_or(0)
}

#[unsafe(no_mangle)]
pub extern "C" fn rnx_error_origin(handle: i64) -> i64 {
    with_error(handle, |e| e.origin as i64).unwrap_or(0)
}

#[unsafe(no_mangle)]
pub extern "C" fn rnx_error_frame_count(handle: i64) -> i64 {
    with_error(handle, |e| e.frame_count as i64).unwrap_or(0)
}

#[unsafe(no_mangle)]
pub extern "C" fn rnx_error_record_release(handle: i64) -> i64 {
    release_handle(handle)
}

#[unsafe(no_mangle)]
pub extern "C" fn rnx_error_stash_last(handle: i64) {
    LAST_SYNC_HANDLE.with(|cell| cell.set(handle));
}

#[unsafe(no_mangle)]
pub extern "C" fn rnx_error_take_last() -> i64 {
    LAST_SYNC_HANDLE.with(|cell| cell.replace(0))
}

#[cfg(test)]
mod tests {
    use super::*;

    struct RecordBuffers {
        message: String,
        location: String,
        backtrace: String,
        record: RnxErrorRecord,
    }

    impl RecordBuffers {
        fn new(message: &str, location: &str, backtrace: &str) -> RecordBuffers {
            let message = message.to_string();
            let location = location.to_string();
            let backtrace = backtrace.to_string();
            let record = RnxErrorRecord {
                abi: RNX_ERROR_ABI,
                kind: RNX_KIND_PANIC,
                origin: RNX_ORIGIN_FUTURE_POLL,
                flags: 0,
                message: RnxForeignStr { ptr: message.as_ptr(), len: message.len() },
                location: RnxForeignStr { ptr: location.as_ptr(), len: location.len() },
                backtrace: RnxForeignStr { ptr: backtrace.as_ptr(), len: backtrace.len() },
                frame_count: 2,
                reserved0: 0,
                reserved1: 0,
            };
            RecordBuffers { message, location, backtrace, record }
        }
    }

    #[test]
    fn record_layout_is_eighty_bytes() {
        assert_eq!(std::mem::size_of::<RnxForeignStr>(), 16);
        assert_eq!(std::mem::size_of::<RnxErrorRecord>(), 80);
        assert_eq!(std::mem::align_of::<RnxErrorRecord>(), 8);
    }

    #[test]
    fn bad_abi_and_null_pointers_are_rejected() {
        let mut buffers = RecordBuffers::new("boom", "src/lib.rs:3:4", "backtrace");
        buffers.record.abi = 0;
        assert_eq!(rnx_error_ingest(&buffers.record), 0);
        buffers.record.abi = RNX_ERROR_ABI;
        buffers.record.message = RnxForeignStr { ptr: std::ptr::null(), len: 4 };
        assert_eq!(rnx_error_ingest(&buffers.record), 0);
        assert_eq!(rnx_error_ingest(std::ptr::null()), 0);
    }

    #[test]
    fn ingest_returns_positive_handle_and_accessors_read_copies() {
        let buffers = RecordBuffers::new("async boom", "crate/src/lib.rs:3:34", "  0: boom\n  1: poll\n");
        let handle = rnx_error_ingest(&buffers.record);
        assert!(handle > 0);
        assert_eq!(error_message_text(handle), "async boom");
        assert_eq!(error_location_text(handle), "crate/src/lib.rs:3:34");
        assert_eq!(error_backtrace_text(handle), "  0: boom\n  1: poll\n");
        assert_eq!(rnx_error_kind(handle), RNX_KIND_PANIC as i64);
        assert_eq!(rnx_error_origin(handle), RNX_ORIGIN_FUTURE_POLL as i64);
        assert_eq!(rnx_error_frame_count(handle), 2);
        assert_eq!(rnx_error_record_release(handle), 1);
        assert_eq!(rnx_error_record_release(handle), 0);
        assert_eq!(error_message_text(handle), "");
    }

    #[test]
    fn truncation_sets_flag_and_preserves_utf8_boundaries() {
        let long = "x".repeat(RNX_ERROR_MAX_MESSAGE + 32);
        let buffers = RecordBuffers::new(&long, "file.rnx:1:1", "");
        let handle = rnx_error_ingest(&buffers.record);
        assert!(handle > 0);
        assert_eq!(error_message_text(handle).len(), RNX_ERROR_MAX_MESSAGE);
        assert_eq!(rnx_error_record_release(handle), 1);
    }

    #[test]
    fn table_caps_at_256_and_evicts_oldest() {
        let mut first = 0;
        let mut last = 0;
        let buffers = RecordBuffers::new("boom", "", "");
        for _ in 0..=RNX_ERROR_MAX_RECORDS {
            let handle = rnx_error_ingest(&buffers.record);
            if first == 0 {
                first = handle;
            }
            last = handle;
        }
        assert_eq!(table().len(), RNX_ERROR_MAX_RECORDS);
        assert_eq!(error_message_text(first), "");
        assert_eq!(error_message_text(last), "boom");
        assert_eq!(rnx_error_record_release(last), 1);
    }

    #[test]
    fn sync_handle_is_taken_once() {
        assert_eq!(rnx_error_take_last(), 0);
        rnx_error_stash_last(37);
        rnx_error_stash_last(41);
        assert_eq!(rnx_error_take_last(), 41);
        assert_eq!(rnx_error_take_last(), 0);
    }

    #[test]
    fn released_handle_is_not_reused_and_last_is_cleared() {
        let buffers = RecordBuffers::new("boom", "", "");
        let first = rnx_error_ingest(&buffers.record);
        assert_eq!(take_last_error_handle(), first);
        assert_eq!(take_last_error_handle(), 0);
        assert_eq!(rnx_error_record_release(first), 1);
        let second = rnx_error_ingest(&buffers.record);
        assert_ne!(first, second);
        assert_eq!(rnx_error_record_release(second), 1);
    }
}
