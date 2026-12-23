//! Runtime archive for `wasm32-unknown-wasi`.
//!
//! The compiler emits the user program plus a `main` wrapper and the
//! `rnx_*` helper calls listed in this file. This crate supplies the WASI
//! entry point (`_start`), the linear-memory heap those helpers are built
//! on, and the console writer. It is a `no_std` staticlib built for
//! `wasm32-unknown-unknown` with the preview 1 imports declared by hand, so
//! the archive carries no preview 2 component imports.
//!
//! Implemented surface: allocation and reference counting, strings, arrays,
//! `Any` boxing, integer and float rendering, `println!` output through
//! `fd_write`, and process exit through `proc_exit`. Collection and process
//! features the module cannot have fail through `rnx_panic_str` instead of
//! pretending to work.

#![no_std]
// The mem* symbols are this crate's own definitions for what LLVM lowers
// struct copies to; the signatures use `u8` where libc uses `c_void`.
#![allow(suspicious_runtime_symbol_definitions)]

mod heap;
mod wasi;

use core::panic::PanicInfo;
use heap::*;

static mut FATAL: u32 = 0;
static mut ASSERT_STRICT: bool = false;

pub fn fail(message: &str) -> ! {
    heap::fail(message)
}

unsafe extern "C" {
    fn main(argc: i32, argv: *const *const u8) -> i32;
}

#[unsafe(no_mangle)]
pub extern "C" fn _start() -> ! {
    let code = unsafe { main(0, core::ptr::null()) };
    wasi::exit(code)
}

#[panic_handler]
fn panic(_info: &PanicInfo) -> ! {
    wasi::write_error_str("rnx: panic\n");
    wasi::exit(1)
}

fn emit(text: &str, err: bool) {
    if err {
        wasi::write_error_str(text);
    } else {
        wasi::write_str(text);
    }
}

fn emit_bytes(bytes: &[u8], err: bool) {
    if err {
        wasi::write_error_bytes(bytes);
    } else {
        wasi::write_bytes(bytes);
    }
}

fn write_value(value: u64, err: bool) {
    if let Some(addr) = any_box_addr(value) {
        let payload = box_payload(addr);
        match (value & ANY_BOX_MASK) as u32 {
            0b001 => {
                let mut out = [0u8; 32];
                emit_bytes(wasi::format_i64(payload as i64, &mut out), err);
            }
            0b010 => emit(if payload == 0 { "false" } else { "true" }, err),
            0b011 => {
                let mut out = [0u8; 32];
                emit_bytes(wasi::format_f64(f64::from_bits(payload), &mut out), err);
            }
            _ => write_str_value(payload as *const u8, err),
        }
        return;
    }
    if value == 0 {
        emit("null", err);
        return;
    }
    match heap_kind(value) {
        Some(HEAP_STR) => write_str_value(value as *const u8, err),
        Some(HEAP_ARRAY) => emit("<array>", err),
        Some(HEAP_OBJ) | Some(HEAP_ENUM) => emit("<object>", err),
        _ => emit("<value>", err),
    }
}

fn write_str_value(ptr: *const u8, err: bool) {
    if ptr.is_null() {
        emit("null", err);
        return;
    }
    emit(core::str::from_utf8(str_bytes(ptr)).unwrap_or("?"), err);
}

fn print_args(to_stderr: bool, args: *const u8) {
    let len = arr_len(args);
    let data = arr_data(args);
    for i in 0..len {
        if i > 0 {
            emit(" ", to_stderr);
        }
        let value = unsafe { (data as *const u64).add(i).read_unaligned() };
        write_value(value, to_stderr);
    }
    emit("\n", to_stderr);
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_wasi_println(args: *const u8) {
    print_args(false, args);
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_wasi_eprintln(args: *const u8) {
    print_args(true, args);
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_wasi_write(text: *const u8) {
    write_str_value(text, false);
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_wasi_ewrite(text: *const u8) {
    write_str_value(text, true);
}

// u64 len: a wasm32 usize is i32, but compiler call sites pass i64 (see the rnx_retain note below).
#[unsafe(no_mangle)]
pub unsafe extern "C" fn __rnx_stdout_write_all(ptr: *const u8, len: u64) -> i64 {
    if ptr.is_null() || len == 0 {
        return 0;
    }
    let bytes = unsafe { core::slice::from_raw_parts(ptr, len as usize) };
    if wasi::write_stdout_all(bytes) {
        len as i64
    } else {
        -1
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_print_str(ptr: *const u8, len: u64) {
    if ptr.is_null() || len == 0 {
        return;
    }
    let mut rest = unsafe { core::slice::from_raw_parts(ptr, len as usize) };
    while !rest.is_empty() {
        match core::str::from_utf8(rest) {
            Ok(text) => {
                let _ = unsafe { __rnx_stdout_write_all(text.as_ptr(), text.len() as u64) };
                return;
            }
            Err(err) => {
                let valid = err.valid_up_to();
                if valid > 0 {
                    let valid_bytes = &rest[..valid];
                    let _ = unsafe {
                        __rnx_stdout_write_all(valid_bytes.as_ptr(), valid_bytes.len() as u64)
                    };
                }
                let replacement = "\u{fffd}";
                let _ = unsafe {
                    __rnx_stdout_write_all(replacement.as_ptr(), replacement.len() as u64)
                };
                let skip = err.error_len().unwrap_or(rest.len() - valid);
                if skip == 0 {
                    return;
                }
                rest = &rest[valid + skip..];
            }
        }
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn rnx_print_i64(val: i64) {
    let mut out = [0u8; 32];
    let bytes = wasi::format_i64(val, &mut out);
    let _ = unsafe { __rnx_stdout_write_all(bytes.as_ptr(), bytes.len() as u64) };
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_alloc(size: u64, align: u64) -> *mut u8 {
    unsafe { alloc_bytes(size as usize, align as usize) }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_free(ptr: *mut u8, size: u64) {
    unsafe { free_bytes(ptr, size as usize) }
}

#[unsafe(no_mangle)]
pub extern "C" fn rnx_init(_argc: i32, _argv: *const *const u8) {}

#[unsafe(no_mangle)]
pub extern "C" fn rnx_set_assert_strict(strict: bool) {
    unsafe {
        ASSERT_STRICT = strict;
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_assert(cond: i64, message: u64) {
    if cond != 0 {
        return;
    }
    wasi::write_error_str("rnx: assertion failed: ");
    write_str_value(message as *const u8, true);
    wasi::write_error_str("\n");
    let strict = unsafe { ASSERT_STRICT };
    if strict {
        wasi::exit(1);
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_panic_str(message: *const u8) {
    wasi::write_error_str("rnx: ");
    write_str_value(message, true);
    wasi::write_error_str("\n");
    wasi::exit(1)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_fatal_span(message: *const u8, _start: u64, _end: u64) {
    wasi::write_error_str("fatal: ");
    write_str_value(message, true);
    wasi::write_error_str("\n");
    unsafe {
        FATAL = 1;
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn rnx_report_fatal() -> i32 {
    unsafe { FATAL as i32 }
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
pub unsafe extern "C" fn rnx_error_take() -> u64 {
    0
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_report_uncaught(error: u64) -> i32 {
    if error == 0 {
        return 0;
    }
    wasi::write_error_str("rnx: uncaught error\n");
    1
}

// The compiler declares these helpers with i64 parameters for every size
// and index, because LIR values are 64-bit on all targets. On wasm32 a
// `usize` parameter would be i32 and every call site would fail type
// validation, so each exported helper takes u64 and narrows once here.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_retain(ptr: *mut u8) {
    retain(ptr);
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_any_retain(any: u64) {
    if let Some(addr) = any_box_addr(any) {
        unsafe {
            let cell = box_count(addr);
            cell.write_unaligned(cell.read_unaligned() + 1);
        }
        return;
    }
    if heap_kind(any).is_some() {
        retain(any as *mut u8);
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_any_release(any: u64) {
    if let Some(addr) = any_box_addr(any) {
        let cell = box_count(addr);
        let count = unsafe { cell.read_unaligned() };
        if count <= 1 {
            if any & ANY_BOX_MASK == ANY_BOX_STR {
                let payload = box_payload(addr);
                if payload != 0 && payload % 8 == 0 {
                    release_str(payload as *mut u8);
                }
            }
            boxes_forget(addr);
            unsafe { free_bytes(addr as *mut u8, ANY_BOX_SIZE) };
        } else {
            unsafe { cell.write_unaligned(count - 1) };
        }
        return;
    }
    if let Some(kind) = heap_kind(any) {
        let ptr = any as *mut u8;
        match kind {
            HEAP_ARRAY => release_array(ptr, 8, None),
            HEAP_STR => release_str(ptr),
            _ => {
                if release(ptr) {
                    unsafe { rnx_free(ptr, 0) };
                }
            }
        }
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_any_release_ptr(any: u32) {
    unsafe { rnx_any_release(any as u64) };
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_any_box(tag: u64, payload: u64) -> u64 {
    if any_box_addr(payload).is_some() {
        unsafe { rnx_any_retain(payload) };
        return payload;
    }
    let marker = match tag as u32 {
        TAG_INT => ANY_BOX_INT,
        TAG_BOOL => ANY_BOX_BOOL,
        TAG_FLOAT => ANY_BOX_FLOAT,
        TAG_STR => ANY_BOX_STR,
        _ => 0,
    };
    if marker == 0 {
        return payload;
    }
    let out = unsafe { alloc_bytes(ANY_BOX_SIZE, 8) };
    if out.is_null() {
        return payload;
    }
    if marker == ANY_BOX_STR && payload != 0 && payload % 8 == 0 {
        retain(payload as *mut u8);
    }
    unsafe {
        (out as *mut u64).write_unaligned(1);
        (out.add(8) as *mut u64).write_unaligned(payload);
    }
    boxes_insert(out as usize);
    out as u64 | marker
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_any_unbox(any: u64) -> u64 {
    match any_box_addr(any) {
        Some(addr) => box_payload(addr),
        None => any,
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_any_unbox_heap(any: u64) -> u64 {
    match any_box_addr(any) {
        Some(addr) if any & ANY_BOX_MASK == ANY_BOX_STR => box_payload(addr),
        _ => any,
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_any_release_box(any: u64) {
    unsafe { rnx_any_release(any) };
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_heap_track(ptr: u64, kind: u64, aux1: u64, aux2: u64) {
    note_heap(ptr as *mut u8, kind, aux1, aux2);
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_note_array_kind(ptr: u64, kind: u64, aux: u64) {
    note_array_kind(ptr as *mut u8, kind, aux);
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_array_new(initial_cap: u64, elem_size: u64) -> *mut u8 {
    array_new(initial_cap as usize, elem_size as usize)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_array_len(arr: *const u8) -> u64 {
    arr_len(arr) as u64
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_array_push(arr: *mut u8, value: u64, elem_size: u64) {
    array_push(arr, value, elem_size as usize)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_array_get(arr: *const u8, index: u64, elem_size: u64) -> u64 {
    array_get(arr, index as usize, elem_size as usize)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_release_array(
    arr: *mut u8,
    elem_size: u64,
    dtor: Option<unsafe extern "C" fn(*mut u8)>,
) {
    release_array(arr, elem_size as usize, dtor)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_release_str(ptr: *mut u8) {
    release_str(ptr)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_string_concat(a: *const u8, b: *const u8) -> *mut u8 {
    let (left, right) = (str_bytes(a), str_bytes(b));
    let total = left.len().wrapping_add(right.len());
    let out = str_alloc(total);
    if out.is_null() {
        return out;
    }
    unsafe {
        let dst = out.add(STR_HEADER);
        if !left.is_empty() {
            core::ptr::copy_nonoverlapping(left.as_ptr(), dst, left.len());
        }
        if !right.is_empty() {
            core::ptr::copy_nonoverlapping(right.as_ptr(), dst.add(left.len()), right.len());
        }
        dst.add(total).write(0);
    }
    out
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_genref_invalidate(_ptr: u64) {}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_clock_monotonic_nanos() -> u64 {
    use core::sync::atomic::{AtomicU64, Ordering};
    static T0: AtomicU64 = AtomicU64::new(u64::MAX);
    let now = wasi::clock_monotonic_nanos();
    let mut t0 = T0.load(Ordering::Relaxed);
    if t0 == u64::MAX {
        let _ = T0.compare_exchange(t0, now, Ordering::Relaxed, Ordering::Relaxed);
        t0 = T0.load(Ordering::Relaxed);
    }
    now.saturating_sub(t0)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_clock_wall_ms() -> i64 {
    wasi::clock_wall_ms()
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_sleep_nanos(nanos: u64) {
    wasi::sleep_nanos(nanos);
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_crypto_random_u64() -> u64 {
    let mut buf = [0u8; 8];
    if wasi::fill_random(&mut buf) {
        return u64::from_ne_bytes(buf);
    }
    fail("no entropy source available for rnx_crypto_random_u64")
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn memcpy(dest: *mut u8, src: *const u8, count: usize) -> *mut u8 {
    let mut i = 0;
    while i < count {
        unsafe {
            let byte = core::ptr::read_volatile(src.add(i));
            core::ptr::write_volatile(dest.add(i), byte);
        }
        i += 1;
    }
    dest
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn memmove(dest: *mut u8, src: *const u8, count: usize) -> *mut u8 {
    if (dest as usize) <= (src as usize) || (dest as usize) >= (src as usize) + count {
        return unsafe { memcpy(dest, src, count) };
    }
    let mut i = count;
    while i > 0 {
        i -= 1;
        unsafe {
            let byte = core::ptr::read_volatile(src.add(i));
            core::ptr::write_volatile(dest.add(i), byte);
        }
    }
    dest
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn memset(dest: *mut u8, value: i32, count: usize) -> *mut u8 {
    let byte = value as u8;
    let mut i = 0;
    while i < count {
        unsafe { core::ptr::write_volatile(dest.add(i), byte) };
        i += 1;
    }
    dest
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn memcmp(left: *const u8, right: *const u8, count: usize) -> i32 {
    let mut i = 0;
    while i < count {
        let a = unsafe { left.add(i).read() };
        let b = unsafe { right.add(i).read() };
        if a != b {
            return a as i32 - b as i32;
        }
        i += 1;
    }
    0
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn bcmp(left: *const u8, right: *const u8, count: usize) -> i32 {
    unsafe { memcmp(left, right, count) }
}

struct ByteBuf {
    ptr: *mut u8,
    len: usize,
    cap: usize,
}

impl ByteBuf {
    fn new() -> ByteBuf {
        ByteBuf {
            ptr: core::ptr::null_mut(),
            len: 0,
            cap: 0,
        }
    }

    fn as_slice(&self) -> &[u8] {
        if self.ptr.is_null() || self.len == 0 {
            b""
        } else {
            unsafe { core::slice::from_raw_parts(self.ptr, self.len) }
        }
    }

    fn push_slice(&mut self, bytes: &[u8]) {
        if bytes.is_empty() {
            return;
        }
        let need = self.len + bytes.len();
        if need > self.cap {
            let mut cap = if self.cap == 0 { 64 } else { self.cap };
            while cap < need {
                cap *= 2;
            }
            let grown = unsafe { alloc_bytes(cap, 8) };
            if grown.is_null() {
                fail("out of memory");
            }
            if !self.ptr.is_null() && self.len > 0 {
                unsafe {
                    core::ptr::copy_nonoverlapping(self.ptr, grown, self.len);
                    free_bytes(self.ptr, self.cap);
                }
            }
            self.ptr = grown;
            self.cap = cap;
        }
        unsafe {
            core::ptr::copy_nonoverlapping(bytes.as_ptr(), self.ptr.add(self.len), bytes.len());
        }
        self.len = need;
    }

    fn push_str(&mut self, text: &str) {
        self.push_slice(text.as_bytes());
    }

    fn push_lossy(&mut self, mut bytes: &[u8]) {
        while !bytes.is_empty() {
            match core::str::from_utf8(bytes) {
                Ok(text) => {
                    self.push_slice(text.as_bytes());
                    return;
                }
                Err(err) => {
                    let valid = err.valid_up_to();
                    if valid > 0 {
                        self.push_slice(&bytes[..valid]);
                    }
                    self.push_str("\u{fffd}");
                    let skip = err.error_len().unwrap_or(bytes.len() - valid);
                    if skip == 0 {
                        return;
                    }
                    bytes = &bytes[valid + skip..];
                }
            }
        }
    }

    fn free(&mut self) {
        if !self.ptr.is_null() {
            unsafe { free_bytes(self.ptr, self.cap) };
            self.ptr = core::ptr::null_mut();
            self.len = 0;
            self.cap = 0;
        }
    }
}

fn alloc_str_bytes(bytes: &[u8]) -> *mut u8 {
    let out = str_alloc(bytes.len());
    if out.is_null() {
        return out;
    }
    unsafe {
        if !bytes.is_empty() {
            core::ptr::copy_nonoverlapping(bytes.as_ptr(), out.add(STR_HEADER), bytes.len());
        }
        out.add(STR_HEADER).add(bytes.len()).write(0);
    }
    out
}

fn err_for_path(head: &str, path: &[u8], tail: &str) -> *mut u8 {
    let mut msg = ByteBuf::new();
    msg.push_str(head);
    msg.push_slice(b"`");
    msg.push_lossy(path);
    msg.push_slice(b"`: ");
    msg.push_str(tail);
    let out = alloc_str_bytes(msg.as_slice());
    msg.free();
    out
}

fn err_for_path_errno(head: &str, path: &[u8], errno: i32) -> *mut u8 {
    err_for_path(head, path, wasi::errno_text(errno))
}

fn read_all_fd(fd: i32) -> Result<ByteBuf, i32> {
    let mut buf = ByteBuf::new();
    loop {
        let mut chunk = [0u8; 4096];
        match wasi::read_fd(fd, &mut chunk) {
            Ok(0) => return Ok(buf),
            Ok(n) => buf.push_slice(&chunk[..n]),
            Err(errno) => {
                buf.free();
                return Err(errno);
            }
        }
    }
}

const FILE_MAGIC: u64 = 0x524e_5846_494c_4531;
const FILE_CELL_SIZE: usize = 32;
const FILE_FLAG_READABLE: u32 = 1;
const FILE_FLAG_OWNED: u32 = 2;

static mut FILE_SLOTS: [(usize, i32, u32, bool); 128] = [(0, 0, 0, false); 128];

fn file_register(cell: usize, fd: i32, flags: u32) -> bool {
    let slots = unsafe { &mut *core::ptr::addr_of_mut!(FILE_SLOTS) };
    for slot in slots.iter_mut() {
        if slot.0 == cell || slot.0 == 0 {
            *slot = (cell, fd, flags, true);
            return true;
        }
    }
    false
}

fn file_lookup(handle: *mut u8) -> Option<(i32, u32)> {
    if handle.is_null() {
        return None;
    }
    let slots = unsafe { &*core::ptr::addr_of!(FILE_SLOTS) };
    for slot in slots.iter() {
        if slot.3 && slot.0 == handle as usize {
            if read_u64(handle, 0) != FILE_MAGIC {
                return None;
            }
            return Some((slot.1, slot.2));
        }
    }
    None
}

fn file_cell(fd: i32, flags: u32) -> *mut u8 {
    let cell = unsafe { alloc_bytes(FILE_CELL_SIZE, 8) };
    if cell.is_null() {
        return cell;
    }
    unsafe {
        core::ptr::write_bytes(cell, 0, FILE_CELL_SIZE);
    }
    write_u64(cell, 0, FILE_MAGIC);
    write_u64(cell, 8, fd as u32 as u64);
    write_u64(cell, 16, flags as u64);
    if !file_register(cell as usize, fd, flags) {
        unsafe { free_bytes(cell, FILE_CELL_SIZE) };
        return core::ptr::null_mut();
    }
    cell
}

fn eq_icase(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len()
        && a.iter()
            .zip(b.iter())
            .all(|(x, y)| x.eq_ignore_ascii_case(y))
}

fn resolve_components(path: &[u8]) -> ByteBuf {
    let mut out = ByteBuf::new();
    let mut start = 0usize;
    let mut i = 0usize;
    loop {
        if i == path.len() || path[i] == b'/' {
            let comp = &path[start..i];
            if comp.is_empty() || comp == b"." {
                // skipped, matching normalized_abs
            } else if comp == b".." {
                let slice = out.as_slice();
                if let Some(at) = slice.iter().rposition(|b| *b == b'/') {
                    out.len = at;
                } else {
                    out.len = 0;
                }
            } else {
                if out.len > 0 {
                    out.push_slice(b"/");
                }
                out.push_slice(comp);
            }
            if i == path.len() {
                break;
            }
            start = i + 1;
        }
        i += 1;
    }
    out
}

fn is_protected_path_bytes(path: &[u8]) -> bool {
    let mut norm = resolve_components(path);
    let bytes = norm.as_slice();
    let mut protected = false;
    let mut has_target = false;
    let mut last: &[u8] = b"";
    let mut start = 0usize;
    let mut i = 0usize;
    loop {
        if i == bytes.len() || bytes[i] == b'/' {
            let comp = &bytes[start..i];
            if !comp.is_empty() {
                last = comp;
                if eq_icase(comp, b".git") || eq_icase(comp, b".rnx") {
                    protected = true;
                }
                if eq_icase(comp, b"target") {
                    has_target = true;
                }
            }
            if i == bytes.len() {
                break;
            }
            start = i + 1;
        }
        i += 1;
    }
    if eq_icase(last, b"Project.config") || eq_icase(last, b"Project.deplock") {
        protected = true;
    }
    if !protected && has_target {
        let probe_parent = |prefix: &[u8]| -> bool {
            let mut probe = ByteBuf::new();
            if !prefix.is_empty() {
                probe.push_slice(prefix);
                probe.push_slice(b"/");
            }
            probe.push_slice(b"Project.config");
            let found = match wasi::stat_path(probe.as_slice(), true) {
                Ok(st) => st.filetype == wasi::FILETYPE_REGULAR_FILE,
                Err(_) => false,
            };
            probe.free();
            found
        };
        if probe_parent(b"") {
            protected = true;
        } else {
            let mut j = 0usize;
            while !protected && j < bytes.len() {
                if bytes[j] == b'/' && probe_parent(&bytes[..j]) {
                    protected = true;
                }
                j += 1;
            }
        }
    }
    norm.free();
    protected
}

fn check_protected_write_bytes(path: &[u8]) {
    if !is_protected_path_bytes(path) {
        return;
    }
    let mut msg = ByteBuf::new();
    msg.push_str("panic [S301]: Protected Path Violation\n  Attempted modifying access to protected file or directory: '");
    msg.push_lossy(path);
    msg.push_str(
        "'\n  Protected project configurations and VCS metadata cannot be modified at runtime.\n",
    );
    wasi::write_error_bytes(msg.as_slice());
    msg.free();
    wasi::exit(1)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn __rnx_is_protected_path(path: *const u8) -> bool {
    is_protected_path_bytes(str_bytes(path))
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn __rnx_check_protected_write(path: *const u8) {
    check_protected_write_bytes(str_bytes(path));
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_file_open(path: *const u8, mode: i64) -> *mut u8 {
    let bytes = str_bytes(path);
    if matches!(mode, 1 | 2 | 3 | 4 | 5) {
        check_protected_write_bytes(bytes);
    }
    let (oflags, fdflags) = match mode {
        1 => (wasi::OFLAGS_CREAT | wasi::OFLAGS_TRUNC, 0),
        2 => (wasi::OFLAGS_CREAT, wasi::FDFLAGS_APPEND),
        4 => (wasi::OFLAGS_CREAT | wasi::OFLAGS_EXCL, 0),
        5 => (wasi::OFLAGS_CREAT, 0),
        _ => (0, 0),
    };
    let fd = match wasi::open_path(bytes, oflags, fdflags) {
        Ok(fd) => fd,
        Err(_) => return core::ptr::null_mut(),
    };
    let mut cell_flags = FILE_FLAG_OWNED;
    if !matches!(mode, 1 | 2 | 4 | 5) {
        cell_flags |= FILE_FLAG_READABLE;
    }
    let handle = file_cell(fd, cell_flags);
    if handle.is_null() {
        wasi::close_fd(fd);
    }
    handle
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_file_close(handle: *mut u8) {
    if handle.is_null() {
        return;
    }
    let found = {
        let slots = unsafe { &mut *core::ptr::addr_of_mut!(FILE_SLOTS) };
        let mut out = None;
        for slot in slots.iter_mut() {
            if slot.3 && slot.0 == handle as usize {
                slot.3 = false;
                out = Some((slot.1, slot.2));
                break;
            }
        }
        out
    };
    let Some((fd, flags)) = found else {
        return;
    };
    if flags & FILE_FLAG_OWNED != 0 {
        wasi::close_fd(fd);
    }
    unsafe { free_bytes(handle, FILE_CELL_SIZE) };
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_file_read_text(handle: *mut u8) -> *mut u8 {
    let Some((fd, _flags)) = file_lookup(handle) else {
        return alloc_str_bytes(b"");
    };
    match read_all_fd(fd) {
        Ok(mut buf) => {
            if core::str::from_utf8(buf.as_slice()).is_err() {
                buf.free();
                return alloc_str_bytes(b"");
            }
            let out = alloc_str_bytes(buf.as_slice());
            buf.free();
            out
        }
        Err(_) => alloc_str_bytes(b""),
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_file_read_text_err(handle: *mut u8) -> *mut u8 {
    if handle.is_null() {
        return alloc_str_bytes(b"readText failed: closed handle");
    }
    match file_lookup(handle) {
        Some((_fd, flags)) if flags & FILE_FLAG_READABLE != 0 => alloc_str_bytes(b""),
        _ => alloc_str_bytes(b"readText failed: handle not open for reading"),
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_file_write_text(handle: *mut u8, text: *const u8) -> i64 {
    let Some((fd, _flags)) = file_lookup(handle) else {
        return -1;
    };
    let bytes = str_bytes(text);
    match wasi::write_fd_all(fd, bytes) {
        Ok(()) => bytes.len() as i64,
        Err(_) => -1,
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_file_flush(_handle: *mut u8) {}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_file_seek(handle: *mut u8, pos: i64) -> i64 {
    if pos < 0 {
        return -1;
    }
    let Some((fd, _flags)) = file_lookup(handle) else {
        return -1;
    };
    match wasi::seek_set(fd, pos as u64) {
        Ok(()) => 0,
        Err(_) => -1,
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_file_tell(handle: *mut u8) -> i64 {
    let Some((fd, _flags)) = file_lookup(handle) else {
        return -1;
    };
    match wasi::tell_fd(fd) {
        Ok(pos) => pos.min(i64::MAX as u64) as i64,
        Err(_) => -1,
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_file_from_handle(fd: i64, readable: i64, _writable: i64) -> *mut u8 {
    if fd < 0 || fd > i32::MAX as i64 {
        return core::ptr::null_mut();
    }
    let mut flags = 0;
    if readable != 0 {
        flags |= FILE_FLAG_READABLE;
    }
    file_cell(fd as i32, flags)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_path_exists(path: *const u8) -> bool {
    wasi::stat_path(str_bytes(path), true).is_ok()
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_path_remove(path: *const u8) -> bool {
    let bytes = str_bytes(path);
    check_protected_write_bytes(bytes);
    wasi::unlink_file(bytes).is_ok()
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_fs_exists(path: *const u8) -> bool {
    wasi::stat_path(str_bytes(path), true).is_ok()
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_fs_is_file(path: *const u8) -> bool {
    match wasi::stat_path(str_bytes(path), true) {
        Ok(st) => st.filetype == wasi::FILETYPE_REGULAR_FILE,
        Err(_) => false,
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_fs_is_dir(path: *const u8) -> bool {
    match wasi::stat_path(str_bytes(path), true) {
        Ok(st) => st.filetype == wasi::FILETYPE_DIRECTORY,
        Err(_) => false,
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_fs_stat_err(path: *const u8) -> *mut u8 {
    match wasi::stat_path(str_bytes(path), false) {
        Ok(_) => alloc_str_bytes(b""),
        Err(errno) => err_for_path_errno("stat failed for ", str_bytes(path), errno),
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_fs_stat(path: *const u8) -> *mut u8 {
    let fields = match wasi::stat_path(str_bytes(path), false) {
        Ok(st) => [
            st.size.min(i64::MAX as u64) as i64,
            i64::from(st.filetype == wasi::FILETYPE_REGULAR_FILE),
            i64::from(st.filetype == wasi::FILETYPE_DIRECTORY),
            i64::from(st.filetype == wasi::FILETYPE_SYMBOLIC_LINK),
            (st.mtim / 1_000_000_000).min(i64::MAX as u64) as i64,
            0,
        ],
        Err(_) => [0; 6],
    };
    let out = array_new(fields.len(), 8);
    if out.is_null() {
        return out;
    }
    for value in fields {
        array_push(out, value as u64, 8);
    }
    out
}

fn fs_read_all_impl(path: &[u8]) -> Result<ByteBuf, *mut u8> {
    let fd = match wasi::open_path(path, 0, 0) {
        Ok(fd) => fd,
        Err(errno) => return Err(err_for_path_errno("readText failed for ", path, errno)),
    };
    let result = read_all_fd(fd);
    wasi::close_fd(fd);
    match result {
        Ok(buf) => {
            if core::str::from_utf8(buf.as_slice()).is_err() {
                let mut owned = buf;
                let err = err_for_path(
                    "readText failed for ",
                    path,
                    "stream did not contain valid UTF-8",
                );
                owned.free();
                Err(err)
            } else {
                Ok(buf)
            }
        }
        Err(errno) => Err(err_for_path_errno("readText failed for ", path, errno)),
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_fs_read_text(path: *const u8) -> *mut u8 {
    match fs_read_all_impl(str_bytes(path)) {
        Ok(mut buf) => {
            let out = alloc_str_bytes(buf.as_slice());
            buf.free();
            out
        }
        Err(err) => {
            release_str(err);
            alloc_str_bytes(b"")
        }
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_fs_read_text_err(path: *const u8) -> *mut u8 {
    match fs_read_all_impl(str_bytes(path)) {
        Ok(mut buf) => {
            buf.free();
            alloc_str_bytes(b"")
        }
        Err(err) => err,
    }
}

fn fs_write_all_impl(path: &[u8], bytes: &[u8], mode: i64) -> Result<i64, *mut u8> {
    check_protected_write_bytes(path);
    let (oflags, fdflags) = match mode {
        0 => (wasi::OFLAGS_CREAT | wasi::OFLAGS_EXCL, 0),
        1 => (wasi::OFLAGS_CREAT, 0),
        3 => (wasi::OFLAGS_CREAT, wasi::FDFLAGS_APPEND),
        _ => (wasi::OFLAGS_CREAT | wasi::OFLAGS_TRUNC, 0),
    };
    let fd = match wasi::open_path(path, oflags, fdflags) {
        Ok(fd) => fd,
        Err(errno) => return Err(err_for_path_errno("writeText failed for ", path, errno)),
    };
    let result = wasi::write_fd_all(fd, bytes);
    wasi::close_fd(fd);
    match result {
        Ok(()) => Ok(bytes.len() as i64),
        Err(errno) => Err(err_for_path_errno("writeText failed for ", path, errno)),
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_fs_write_text(path: *const u8, text: *const u8, mode: i64) -> i64 {
    match fs_write_all_impl(str_bytes(path), str_bytes(text), mode) {
        Ok(n) => n,
        Err(err) => {
            release_str(err);
            -1
        }
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_fs_write_text_err(
    path: *const u8,
    text: *const u8,
    mode: i64,
) -> *mut u8 {
    match fs_write_all_impl(str_bytes(path), str_bytes(text), mode) {
        Ok(_) => alloc_str_bytes(b""),
        Err(err) => err,
    }
}

fn mkdir_all_impl(path: &[u8]) -> Result<(), i32> {
    let mut prefix = ByteBuf::new();
    let absolute = path.first() == Some(&b'/');
    let mut start = 0usize;
    let mut i = 0usize;
    let mut any = false;
    loop {
        if i == path.len() || path[i] == b'/' {
            let comp = &path[start..i];
            if !comp.is_empty() {
                any = true;
                if prefix.len > 0 {
                    prefix.push_slice(b"/");
                } else if absolute {
                    prefix.push_slice(b"/");
                }
                prefix.push_slice(comp);
                match wasi::create_directory(prefix.as_slice()) {
                    Ok(()) => {}
                    Err(wasi::ERRNO_EXIST) => {}
                    Err(errno) => {
                        prefix.free();
                        return Err(errno);
                    }
                }
            }
            if i == path.len() {
                break;
            }
            start = i + 1;
        }
        i += 1;
    }
    prefix.free();
    let _ = any;
    Ok(())
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_fs_mkdir_err(path: *const u8, recursive: i64) -> *mut u8 {
    let bytes = str_bytes(path);
    check_protected_write_bytes(bytes);
    let result = if recursive != 0 {
        mkdir_all_impl(bytes)
    } else {
        wasi::create_directory(bytes)
    };
    match result {
        Ok(()) => alloc_str_bytes(b""),
        Err(errno) => err_for_path_errno("mkdir failed for ", bytes, errno),
    }
}

fn fs_remove_impl_inner(path: &[u8]) -> Result<bool, *mut u8> {
    check_protected_write_bytes(path);
    match wasi::unlink_file(path) {
        Ok(()) => Ok(true),
        Err(wasi::ERRNO_NOENT) => Ok(false),
        Err(_) => match wasi::remove_directory(path) {
            Ok(()) => Ok(true),
            Err(wasi::ERRNO_NOENT) => Ok(false),
            Err(errno) => Err(err_for_path_errno("remove failed for ", path, errno)),
        },
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_fs_remove(path: *const u8) -> bool {
    match fs_remove_impl_inner(str_bytes(path)) {
        Ok(done) => done,
        Err(err) => {
            release_str(err);
            false
        }
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_fs_remove_err(path: *const u8) -> *mut u8 {
    match fs_remove_impl_inner(str_bytes(path)) {
        Ok(_) => alloc_str_bytes(b""),
        Err(err) => err,
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_fs_rename_err(from: *const u8, to: *const u8) -> *mut u8 {
    let from_bytes = str_bytes(from);
    let to_bytes = str_bytes(to);
    check_protected_write_bytes(from_bytes);
    check_protected_write_bytes(to_bytes);
    match wasi::rename_path(from_bytes, to_bytes) {
        Ok(()) => alloc_str_bytes(b""),
        Err(errno) => {
            let mut msg = ByteBuf::new();
            msg.push_str("rename failed from `");
            msg.push_lossy(from_bytes);
            msg.push_str("` to `");
            msg.push_lossy(to_bytes);
            msg.push_str("`: ");
            msg.push_str(wasi::errno_text(errno));
            let out = alloc_str_bytes(msg.as_slice());
            msg.free();
            out
        }
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_fs_symlink_err(target: *const u8, link: *const u8) -> *mut u8 {
    let target_bytes = str_bytes(target);
    let link_bytes = str_bytes(link);
    check_protected_write_bytes(link_bytes);
    match wasi::symlink_path(target_bytes, link_bytes) {
        Ok(()) => alloc_str_bytes(b""),
        Err(errno) => {
            let mut msg = ByteBuf::new();
            msg.push_str("symlink failed from `");
            msg.push_lossy(target_bytes);
            msg.push_str("` to `");
            msg.push_lossy(link_bytes);
            msg.push_str("`: ");
            msg.push_str(wasi::errno_text(errno));
            let out = alloc_str_bytes(msg.as_slice());
            msg.free();
            out
        }
    }
}

fn fs_read_link_impl(path: &[u8]) -> Result<ByteBuf, *mut u8> {
    let st = match wasi::stat_path(path, false) {
        Ok(st) => st,
        Err(errno) => return Err(err_for_path_errno("readLink failed for ", path, errno)),
    };
    let mut cap = (st.size as usize).saturating_add(16).max(4096);
    loop {
        let raw = unsafe { alloc_bytes(cap, 8) };
        if raw.is_null() {
            return Err(err_for_path("readLink failed for ", path, "out of memory"));
        }
        let buf = unsafe { core::slice::from_raw_parts_mut(raw, cap) };
        match wasi::readlink_path(path, buf) {
            Ok(n) => {
                let mut out = ByteBuf::new();
                out.push_lossy(&buf[..n.min(cap)]);
                unsafe { free_bytes(raw, cap) };
                return Ok(out);
            }
            Err(68) if cap < 65536 => {
                unsafe { free_bytes(raw, cap) };
                cap *= 2;
            }
            Err(errno) => {
                unsafe { free_bytes(raw, cap) };
                return Err(err_for_path_errno("readLink failed for ", path, errno));
            }
        }
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_fs_read_link(path: *const u8) -> *mut u8 {
    match fs_read_link_impl(str_bytes(path)) {
        Ok(mut buf) => {
            let out = alloc_str_bytes(buf.as_slice());
            buf.free();
            out
        }
        Err(err) => {
            release_str(err);
            alloc_str_bytes(b"")
        }
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_fs_read_link_err(path: *const u8) -> *mut u8 {
    match fs_read_link_impl(str_bytes(path)) {
        Ok(mut buf) => {
            buf.free();
            alloc_str_bytes(b"")
        }
        Err(err) => err,
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_fs_truncate_err(path: *const u8, len: i64) -> *mut u8 {
    let bytes = str_bytes(path);
    check_protected_write_bytes(bytes);
    if len < 0 {
        let mut msg = ByteBuf::new();
        msg.push_str("truncate failed for `");
        msg.push_lossy(bytes);
        msg.push_str("`: negative length ");
        let mut out = [0u8; 32];
        msg.push_slice(wasi::format_i64(len, &mut out));
        let text = alloc_str_bytes(msg.as_slice());
        msg.free();
        return text;
    }
    let fd = match wasi::open_path(bytes, 0, 0) {
        Ok(fd) => fd,
        Err(errno) => return err_for_path_errno("truncate failed for ", bytes, errno),
    };
    let result = wasi::set_size_fd(fd, len as u64);
    wasi::close_fd(fd);
    match result {
        Ok(()) => alloc_str_bytes(b""),
        Err(errno) => err_for_path_errno("truncate failed for ", bytes, errno),
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_fs_fsync_err(path: *const u8) -> *mut u8 {
    let bytes = str_bytes(path);
    check_protected_write_bytes(bytes);
    let fd = match wasi::open_path(bytes, 0, 0) {
        Ok(fd) => fd,
        Err(errno) => return err_for_path_errno("fsync failed for ", bytes, errno),
    };
    let result = wasi::sync_fd(fd);
    wasi::close_fd(fd);
    match result {
        Ok(()) => alloc_str_bytes(b""),
        Err(errno) => err_for_path_errno("fsync failed for ", bytes, errno),
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_fs_pool_depth(delta: i64) -> i64 {
    use core::sync::atomic::{AtomicI64, Ordering};
    static DEPTH: AtomicI64 = AtomicI64::new(0);
    loop {
        let current = DEPTH.load(Ordering::Relaxed);
        let next = current.wrapping_add(delta).max(0);
        if DEPTH
            .compare_exchange_weak(current, next, Ordering::Relaxed, Ordering::Relaxed)
            .is_ok()
        {
            return next;
        }
    }
}

fn with_environ_value<R>(key: &[u8], f: impl FnOnce(Option<&[u8]>) -> R) -> R {
    let (count, size) = match wasi::environ_sizes() {
        Ok(found) => found,
        Err(_) => return f(None),
    };
    if count == 0 {
        return f(None);
    }
    let ptrs_size = (count as usize).saturating_mul(core::mem::size_of::<*mut u8>());
    let buf_size = (size as usize).max(1);
    let ptrs = unsafe { alloc_bytes(ptrs_size.max(4), 8) };
    let buf = unsafe { alloc_bytes(buf_size, 8) };
    if ptrs.is_null() || buf.is_null() {
        if !ptrs.is_null() {
            unsafe { free_bytes(ptrs, ptrs_size.max(4)) };
        }
        if !buf.is_null() {
            unsafe { free_bytes(buf, buf_size) };
        }
        return f(None);
    }
    if wasi::environ_fill(ptrs as *mut *mut u8, buf).is_err() {
        unsafe {
            free_bytes(ptrs, ptrs_size.max(4));
            free_bytes(buf, buf_size);
        }
        return f(None);
    }
    let all = unsafe { core::slice::from_raw_parts(buf, size as usize) };
    let mut start = 0usize;
    let mut i = 0usize;
    let mut found: Option<(usize, usize)> = None;
    loop {
        if i == all.len() || all[i] == 0 {
            let entry = &all[start..i];
            if let Some(eq) = entry.iter().position(|b| *b == b'=') {
                if &entry[..eq] == key {
                    found = Some((start + eq + 1, i));
                    break;
                }
            }
            if i == all.len() {
                break;
            }
            start = i + 1;
        }
        i += 1;
    }
    let result = f(found.map(|(lo, hi)| &all[lo..hi]));
    unsafe {
        free_bytes(ptrs, ptrs_size.max(4));
        free_bytes(buf, buf_size);
    }
    result
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_env_get(key: *const u8) -> *mut u8 {
    let key_bytes = str_bytes(key);
    with_environ_value(key_bytes, |value| match value {
        Some(bytes) if core::str::from_utf8(bytes).is_ok() => alloc_str_bytes(bytes),
        _ => alloc_str_bytes(b""),
    })
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_env_has(key: *const u8) -> bool {
    let key_bytes = str_bytes(key);
    with_environ_value(key_bytes, |value| value.is_some())
}
