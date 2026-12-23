pub(crate) fn notify_inline_poke() {}

pub(crate) fn bind_owner(_owner: u64) {}

pub(crate) fn notify_owner_poke(_owner: u64) {}

pub(crate) fn notify_all_inline_pokes() {}

pub(crate) fn reactor_thread_active() -> bool {
    false
}

pub(crate) fn poll_inline(_max_wait: Option<std::time::Duration>) -> bool {
    false
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn __rnx_sched_register(_closure: u64) -> i64 {
    -1
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn __rnx_sched_register3(_closure: u64) -> i64 {
    -1
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn __rnx_sched_signal(_task: i64, _value: u64, _err: i64) -> i64 {
    -1
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn __rnx_sched_signal_error(
    _task: i64,
    _value: u64,
    _err: i64,
    _error: i64,
) -> i64 {
    -1
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn __rnx_sched_after(_task: i64, _ms: i64, _value: u64, _err: i64) -> i64 {
    -1
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn __rnx_sched_drain(_max: i64) -> i64 {
    0
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn __rnx_sched_cancel(_id: i64) -> i64 {
    -1
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn __rnx_sched_poke() -> i64 {
    0
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn __rnx_sched_wait_activity(_timeout_ms: i64) -> i64 {
    0
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn __rnx_future_start(
    _poll_task: i64,
    _done_task: i64,
    _ptr: i64,
    _poll_fn: i64,
    _drop_fn: i64,
) -> i64 {
    -1
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn __rnx_future_poll(_id: i64) -> i64 {
    -1
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn __rnx_future_cancel(_id: i64) -> i64 {
    -1
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_async_reject(_reason: *const u8, _error: i64) -> i64 {
    1
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_error_take_last() -> i64 {
    0
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_error_ingest(_record: *const ()) -> i64 {
    0
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_error_message(_handle: i64) -> *mut u8 {
    std::ptr::null_mut()
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_error_location(_handle: i64) -> *mut u8 {
    std::ptr::null_mut()
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_error_backtrace(_handle: i64) -> *mut u8 {
    std::ptr::null_mut()
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_error_kind(_handle: i64) -> i64 {
    0
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_error_origin(_handle: i64) -> i64 {
    0
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_error_frame_count(_handle: i64) -> i64 {
    0
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_error_record_release(_handle: i64) -> i64 {
    0
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn __rnx_reactor_bind_connect(_handle: i64, _task: i64) -> i64 {
    -1
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn __rnx_reactor_bind_recv(_handle: i64, _max: i64, _task: i64) -> i64 {
    -1
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn __rnx_reactor_bind_send(_handle: i64, _byte: i64, _task: i64) -> i64 {
    -1
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn __rnx_reactor_bind_recv_buf(
    _handle: i64,
    _buf: i64,
    _off: i64,
    _len: i64,
    _task: i64,
    _timeout_ms: i64,
) -> i64 {
    -1
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn __rnx_reactor_bind_send_buf(
    _handle: i64,
    _buf: i64,
    _off: i64,
    _len: i64,
    _task: i64,
    _timeout_ms: i64,
) -> i64 {
    -1
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn __rnx_reactor_cancel_task(_task: i64) -> i64 {
    -1
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn __rnx_reactor_bind_accept(_handle: i64, _task: i64) -> i64 {
    -1
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn __rnx_reactor_bind_dns(_slot: i64, _task: i64) -> i64 {
    -1
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn __rnx_reactor_enqueue_bound(_op: i64, _handle: i64, _max: i64, _payload: *const u8, _payload_len: i64, _recv_buf: i64, _buf_off: i64, _buf_len: i64, _timeout_ms: i64, _task: i64) -> i64 {
    -1
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn __rnx_reactor_submit_park(_op: i64, _handle: i64, _max: i64, _payload: *const u8, _payload_len: i64) -> i64 {
    -1
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn __rnx_reactor_direct_send_buf(_handle: i64, _buf: i64, _off: i64, _len: i64) -> i64 {
    -1
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn __rnx_reactor_bind_existing(_kind: i64, _id: i64, _task: i64) -> i64 {
    -1
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn __rnx_reactor_table_recv_get(_handle: i64, _idx: i64) -> i64 {
    -1
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn __rnx_reactor_table_recv_array(_handle: i64, _n: i64) -> *mut u8 {
    std::ptr::null_mut()
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn __rnx_reactor_table_close(_handle: i64) -> i64 {
    -1
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn __rnx_reactor_table_error_text(_handle: i64) -> *mut u8 {
    std::ptr::null_mut()
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn __rnx_reactor_table_take_error(_handle: i64) -> i64 {
    -1
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn __rnx_reactor_table_listener_port(_handle: i64) -> i64 {
    -1
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn __rnx_reactor_table_listener_close(_handle: i64) -> i64 {
    -1
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn __rnx_reactor_table_dns_get(_slot: i64) -> *mut u8 {
    std::ptr::null_mut()
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn __rnx_reactor_table_dns_error(_slot: i64) -> *mut u8 {
    std::ptr::null_mut()
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn __rnx_reactor_park_accept(_slot: i64) -> i64 {
    -1
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn __rnx_reactor_park_dns(_slot: i64) -> i64 {
    -1
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn __rnx_reactor_adopt_fd(_fd: i64, _kind: i64) -> i64 {
    -1
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn __rnx_reactor_note_error(_msg: *const u8) -> i64 {
    -1
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn __rnx_dns_resolve_ip(_host: *const u8) -> *mut u8 {
    std::ptr::null_mut()
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn __rnx_dns_entry_start() -> i64 {
    -1
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn __rnx_dns_entry_complete(
    _slot: i64,
    _ip: *const u8,
    _err: *const u8,
) -> i64 {
    -1
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn __rnx_reactor_pending_start() -> i64 {
    -1
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn __rnx_reactor_pending_fail(_handle: i64, _msg: *const u8) -> i64 {
    -1
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn __rnx_reactor_pending_succeed(_handle: i64, _fd: i64) -> i64 {
    -1
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn __rnx_dns_submit(_slot: i64, _host: *const u8) -> i64 {
    -1
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn __rnx_reactor_perform_pending_connect(
    _handle: i64,
    _host: *const u8,
    _port: i64,
) -> i64 {
    -1
}

pub fn net_connect_start(_host: &str, _port: i64) -> i64 {
    -1
}

static LISTENER_FAILED: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

pub fn net_take_error(_handle: i64) -> i64 {
    -1
}

pub fn net_connect_wait(_handle: i64) -> i64 {
    -1
}

pub fn net_recv_or_wait(_handle: i64, _max: i64) -> i64 {
    -1
}

pub fn net_send_or_wait(_handle: i64, _byte: i64) -> i64 {
    -1
}

pub fn net_send_buf(_handle: i64, _data: Vec<u8>) -> i64 {
    -1
}

pub fn net_recv_take(_handle: i64, _n: i64) -> Vec<u8> {
    Vec::new()
}

pub(crate) fn net_recv_array_impl(_handle: i64, _n: i64) -> *mut u8 {
    std::ptr::null_mut()
}

pub fn net_recv_get(_handle: i64, _idx: i64) -> i64 {
    -1
}

pub fn net_error_text(_handle: i64) -> String {
    if LISTENER_FAILED.swap(false, std::sync::atomic::Ordering::SeqCst) {
        return "Server sockets are unsupported in WebAssembly".to_string();
    }
    "networking is not supported on this target".to_string()
}

pub fn net_close(_handle: i64) -> i64 {
    -1
}

pub fn net_listener_bind_reuseport(_host: &str, _port: i64) -> i64 {
    net_listener_bind(_host, _port)
}

pub fn net_listener_bind(_host: &str, _port: i64) -> i64 {
    LISTENER_FAILED.store(true, std::sync::atomic::Ordering::SeqCst);
    -1
}

pub fn net_listener_port(_handle: i64) -> i64 {
    -1
}

pub fn net_listener_accept_start(_handle: i64) -> i64 {
    -1
}

pub fn net_listener_accept_wait(_slot: i64) -> i64 {
    -1
}

pub fn net_listener_close(_handle: i64) -> i64 {
    -1
}

pub fn dns_lookup_start(_host: &str) -> i64 {
    -1
}

pub fn dns_lookup_wait(_slot: i64) -> i64 {
    -1
}

pub fn dns_lookup_get(_slot: i64) -> String {
    String::new()
}

pub fn dns_lookup_error(_slot: i64) -> String {
    "DNS resolution is unsupported in WebAssembly".to_string()
}

// Path-A clocks: the direct-rustc archive (reactor_stub) has no
// wasm_bindgen for io.rs to use, so on this cfg pair the twins read
// preview1 directly, with the wasi crate's semantics (first-call
// anchored monotonic, saturating; wall millis clamped, error reads 0).
// Keep the gate: plain cargo wasm32 and hosted builds define both
// names in io.rs, and a second definition here would collide.
#[cfg(all(reactor_stub, target_arch = "wasm32"))]
#[link(wasm_import_module = "wasi_snapshot_preview1")]
unsafe extern "C" {
    fn clock_time_get(clock_id: i32, precision: u64, result: *mut u64) -> i32;
}

#[cfg(all(reactor_stub, target_arch = "wasm32"))]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_clock_monotonic_nanos() -> u64 {
    use std::sync::atomic::{AtomicU64, Ordering};
    static T0: AtomicU64 = AtomicU64::new(u64::MAX);
    let mut now = 0u64;
    if unsafe { clock_time_get(1, 0, &mut now) } != 0 {
        now = 0;
    }
    let mut t0 = T0.load(Ordering::Relaxed);
    if t0 == u64::MAX {
        let _ = T0.compare_exchange(t0, now, Ordering::Relaxed, Ordering::Relaxed);
        t0 = T0.load(Ordering::Relaxed);
    }
    now.saturating_sub(t0)
}

#[cfg(all(reactor_stub, target_arch = "wasm32"))]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_clock_wall_ms() -> i64 {
    let mut value = 0u64;
    if unsafe { clock_time_get(0, 0, &mut value) } != 0 {
        return 0;
    }
    (value / 1_000_000).min(i64::MAX as u64) as i64
}

pub mod tls {
    #[unsafe(no_mangle)]
    pub unsafe extern "C" fn __rnx_reactor_bind_handshake(_handle: i64, _task: i64) -> i64 {
        -1
    }

    #[unsafe(no_mangle)]
    pub unsafe extern "C" fn __rnx_reactor_bind_tls_recv(_handle: i64, _max: i64, _task: i64) -> i64 {
        -1
    }

    #[unsafe(no_mangle)]
    pub unsafe extern "C" fn __rnx_reactor_bind_tls_send(_handle: i64, _byte: i64, _task: i64) -> i64 {
        -1
    }

    pub fn tls_connect_start(_tcp_handle: i64, _domain: &str) -> i64 {
        -1
    }

    pub fn tls_handshake_start(_handle: i64) -> i64 {
        -1
    }

    pub fn tls_handshake_wait(_slot: i64) -> i64 {
        -1
    }

    pub fn tls_recv_or_wait(_handle: i64, _max: i64) -> i64 {
        -1
    }

    pub fn tls_send_or_wait(_handle: i64, _byte: i64) -> i64 {
        -1
    }

    pub fn tls_recv_get(_handle: i64, _idx: i64) -> i64 {
        -1
    }

    pub fn tls_recv_take(_handle: i64, _n: i64) -> Vec<u8> {
        Vec::new()
    }

    pub fn tls_send_buf(_handle: i64, _data: Vec<u8>) -> i64 {
        -1
    }

    pub fn flush_all_tls_writes(_inner: &()) {
    }

    pub fn tls_error_text(_handle: i64) -> String {
        "TLS is not supported on this target".to_string()
    }

    pub fn tls_close(_handle: i64) -> i64 {
        -1
    }
}
