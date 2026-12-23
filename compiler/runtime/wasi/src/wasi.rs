//! WASI preview 1 process surface for `wasm32-unknown-wasi`.
//!
//! The module imports from `wasi_snapshot_preview1`: `fd_write` renders
//! console bytes, `proc_exit` ends the process with a status,
//! `clock_time_get` reads the monotonic clock, `random_get` fills entropy
//! buffers, and `poll_oneoff` sleeps on a relative clock subscription.
//! The target is built for
//! `wasm32-unknown-unknown` with these imports declared by hand, because
//! the `wasm32-wasip2` standard library emits preview 2 component imports
//! that a preview 1 host such as Node's `node:wasi` cannot satisfy.

const FD_STDOUT: i32 = 1;
const FD_STDERR: i32 = 2;

#[repr(C)]
struct Iovec {
    ptr: u32,
    len: u32,
}

#[repr(C)]
struct SubscriptionClock {
    id: u32,
    timeout: u64,
    precision: u64,
    flags: u16,
}

#[repr(C)]
struct Subscription {
    userdata: u64,
    tag: u8,
    clock: SubscriptionClock,
}

#[repr(C)]
struct Event {
    userdata: u64,
    error: u16,
    tag: u8,
    fd_readwrite: [u8; 16],
}

#[link(wasm_import_module = "wasi_snapshot_preview1")]
unsafe extern "C" {
    fn fd_write(fd: i32, iovs: *const Iovec, iovs_len: i32, nwritten: *mut u32) -> i32;
    fn proc_exit(code: i32) -> !;
    fn clock_time_get(clock_id: i32, precision: u64, result: *mut u64) -> i32;
    fn random_get(buf: *mut u8, len: usize) -> i32;
    fn poll_oneoff(
        in_subs: *const Subscription,
        out_events: *mut Event,
        nsubscriptions: u32,
        nevents: *mut u32,
    ) -> i32;
}

const CLOCK_REALTIME: i32 = 0;
const CLOCK_MONOTONIC: i32 = 1;
const EVENTTYPE_CLOCK: u8 = 0;

pub fn clock_monotonic_nanos() -> u64 {
    let mut value = 0u64;
    let errno = unsafe { clock_time_get(CLOCK_MONOTONIC, 0, &mut value) };
    if errno != 0 {
        return 0;
    }
    value
}

pub fn clock_wall_ms() -> i64 {
    let mut value = 0u64;
    let errno = unsafe { clock_time_get(CLOCK_REALTIME, 0, &mut value) };
    if errno != 0 {
        return 0;
    }
    (value / 1_000_000).min(i64::MAX as u64) as i64
}

pub fn fill_random(buf: &mut [u8]) -> bool {
    let errno = unsafe { random_get(buf.as_mut_ptr(), buf.len()) };
    errno == 0
}

pub fn sleep_nanos(nanos: u64) {
    if nanos == 0 {
        return;
    }
    let subscription = Subscription {
        userdata: 0,
        tag: EVENTTYPE_CLOCK,
        clock: SubscriptionClock {
            id: CLOCK_MONOTONIC as u32,
            timeout: nanos,
            precision: 0,
            flags: 0,
        },
    };
    let mut event = Event {
        userdata: 0,
        error: 0,
        tag: 0,
        fd_readwrite: [0; 16],
    };
    let mut nevents = 0u32;
    let _ = unsafe {
        poll_oneoff(&subscription, &mut event, 1, &mut nevents)
    };
}

fn write_fd(fd: i32, mut bytes: &[u8]) -> bool {
    while !bytes.is_empty() {
        let iovec = Iovec {
            ptr: bytes.as_ptr() as u32,
            len: bytes.len() as u32,
        };
        let mut written = 0u32;
        let errno = unsafe { fd_write(fd, &iovec, 1, &mut written) };
        if errno != 0 || written == 0 {
            return false;
        }
        bytes = &bytes[(written as usize).min(bytes.len())..];
    }
    true
}

pub fn write_bytes(bytes: &[u8]) {
    write_fd(FD_STDOUT, bytes);
}

pub fn write_stdout_all(bytes: &[u8]) -> bool {
    write_fd(FD_STDOUT, bytes)
}

pub fn write_error_bytes(bytes: &[u8]) {
    write_fd(FD_STDERR, bytes);
}

pub fn write_str(text: &str) {
    write_bytes(text.as_bytes());
}

pub fn write_error_str(text: &str) {
    write_error_bytes(text.as_bytes());
}

pub fn exit(code: i32) -> ! {
    unsafe { proc_exit(code) }
}

pub fn format_i64(value: i64, out: &mut [u8; 32]) -> &[u8] {
    let mut buffer = StackBuffer::new();
    if core::fmt::Write::write_fmt(&mut buffer, format_args!("{value}")).is_err() {
        return b"?";
    }
    buffer.copy_into(out)
}

pub fn format_f64(value: f64, out: &mut [u8; 32]) -> &[u8] {
    let mut buffer = StackBuffer::new();
    if core::fmt::Write::write_fmt(&mut buffer, format_args!("{value}")).is_err() {
        return b"?";
    }
    buffer.copy_into(out)
}

struct StackBuffer {
    data: [u8; 64],
    len: usize,
}

impl StackBuffer {
    fn new() -> StackBuffer {
        StackBuffer {
            data: [0; 64],
            len: 0,
        }
    }

    fn copy_into<'a>(&self, out: &'a mut [u8; 32]) -> &'a [u8] {
        let mut n = 0;
        while n < self.len && n < out.len() {
            out[n] = self.data[n];
            n += 1;
        }
        &out[..n]
    }
}

impl core::fmt::Write for StackBuffer {
    fn write_str(&mut self, text: &str) -> core::fmt::Result {
        for &byte in text.as_bytes() {
            if self.len == self.data.len() {
                return Err(core::fmt::Error);
            }
            self.data[self.len] = byte;
            self.len += 1;
        }
        Ok(())
    }
}
