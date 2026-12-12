
pub(crate) use std::alloc::{alloc, dealloc, Layout};
pub(crate) use std::collections::HashMap;
pub(crate) use std::io::Write;
pub(crate) use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU32, AtomicU64, Ordering};
pub(crate) use std::sync::{Arc, Condvar, LazyLock, Mutex, RwLock};
pub(crate) use std::time::Duration;
use super::collections::*;
use super::io::*;

pub(crate) struct FxHasher {
    hash: u64,
}

const FX_SEED: u64 = 0x51_7c_c1_b7_27_22_0a_95;

impl FxHasher {
    fn add(&mut self, v: u64) {
        self.hash = (self.hash.rotate_left(5) ^ v).wrapping_mul(FX_SEED);
    }
}

impl std::hash::Hasher for FxHasher {
    fn finish(&self) -> u64 {
        self.hash
    }

    fn write(&mut self, bytes: &[u8]) {
        for chunk in bytes.chunks(8) {
            let mut word = [0u8; 8];
            word[..chunk.len()].copy_from_slice(chunk);
            self.add(u64::from_le_bytes(word));
        }
    }

    fn write_u8(&mut self, n: u8) {
        self.add(u64::from(n));
    }

    fn write_u16(&mut self, n: u16) {
        self.add(u64::from(n));
    }

    fn write_u32(&mut self, n: u32) {
        self.add(u64::from(n));
    }

    fn write_u64(&mut self, n: u64) {
        self.add(n);
    }

    fn write_usize(&mut self, n: usize) {
        self.add(n as u64);
    }

    fn write_i8(&mut self, n: i8) {
        self.add(n as i64 as u64);
    }

    fn write_i16(&mut self, n: i16) {
        self.add(n as i64 as u64);
    }

    fn write_i32(&mut self, n: i32) {
        self.add(n as i64 as u64);
    }

    fn write_i64(&mut self, n: i64) {
        self.add(n as u64);
    }

    fn write_isize(&mut self, n: isize) {
        self.add(n as i64 as u64);
    }
}

#[derive(Clone, Default)]
pub(crate) struct FxBuildHasher;

impl std::hash::BuildHasher for FxBuildHasher {
    type Hasher = FxHasher;

    fn build_hasher(&self) -> FxHasher {
        FxHasher { hash: 0 }
    }
}

pub(crate) type IntHashMap<K, V> = HashMap<K, V, FxBuildHasher>;
pub(crate) type IntHashSet<T> = std::collections::HashSet<T, FxBuildHasher>;

// Mirrors threads::spawn_failed_msg (duplicated: this file also builds
// standalone as the `runtime_native` staticlib for JIT linking).
#[cfg(target_arch = "wasm32")]
pub(crate) fn spawn_failed_msg() -> String {
    "Threading is disabled in the web playground. Rasmalai threads require a native OS target.".to_string()
}

#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn spawn_failed_msg() -> String {
    "Thread failed to spawn (threading is unsupported on this platform or resource limit reached)".to_string()
}

pub(crate) static TEST_FAILED: AtomicBool = AtomicBool::new(false);

pub fn test_flag_set() {
    TEST_FAILED.store(true, Ordering::SeqCst);
}

pub fn test_flag_check() -> bool {
    TEST_FAILED.swap(false, Ordering::SeqCst)
}

pub(crate) static ASSERT_STRICT: AtomicBool = AtomicBool::new(false);

#[unsafe(no_mangle)]
pub extern "C" fn rnx_set_assert_strict(strict: bool) {
    ASSERT_STRICT.store(strict, Ordering::SeqCst);
}

pub fn assert_strict() -> bool {
    ASSERT_STRICT.load(Ordering::SeqCst)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_assert(cond: i64, msg_bits: u64) {
    if cond != 0 {
        return;
    }
    if assert_strict() {
        if msg_bits != 0 {
            let text = native_str(msg_bits as *const u8);
            if super::export::export_depth() > 0 {
                super::export::export_trap(text);
            }
            let _ = writeln!(std::io::stderr(), "{text}");
        }
        let _ = std::io::stdout().flush();
        let _ = std::io::stderr().flush();
        std::process::exit(1);
    }
    if msg_bits != 0 {
        let text = native_str(msg_bits as *const u8);
        let _ = write!(std::io::stdout(), "{text}\n");
        let _ = std::io::stdout().flush();
    }
    test_flag_set();
}

#[unsafe(no_mangle)]
pub extern "C" fn rnx_test_check() -> bool {
    test_flag_check()
}

pub const IMMORTAL: u32 = 0xFFFF_FFFF;
pub const STR_HEADER: usize = 32;
pub const ARR_HEADER: usize = 40;

pub const TAG_INT: u32 = 0;
pub const TAG_BOOL: u32 = 1;
pub const TAG_FLOAT: u32 = 2;
pub const TAG_STR: u32 = 3;
pub const TAG_PTR: u32 = 4;
pub const TAG_UINT: u32 = 10;

pub(crate) const HEADER_LEN: usize = 16;
pub(crate) const MIN_ALIGN: usize = 8;
// High bit of the stored align word. `rnx_heap_track` sets it so `rnx_free`
// can skip the tracking registries for allocations that were never tracked
// (strings, array backing stores, Any boxes).
pub(crate) const TRACKED_BIT: u64 = 1 << 63;

pub(crate) fn body_layout(size: usize, align: usize) -> Option<(Layout, usize)> {
    let align = align.max(MIN_ALIGN);
    if align <= HEADER_LEN {
        Layout::from_size_align(size.wrapping_add(HEADER_LEN), align)
            .ok()
            .map(|layout| (layout, HEADER_LEN))
    } else {
        let total = size.checked_add(align)?;
        Layout::from_size_align(total, align)
            .ok()
            .map(|layout| (layout, align))
    }
}

pub type RnxAllocFn = unsafe extern "C" fn(usize, usize) -> *mut u8;
pub type RnxFreeFn = unsafe extern "C" fn(*mut u8, usize, usize);

static ALLOC_FN: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
static FREE_FN: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

/// Installs a custom allocator for `rnx_alloc`/`rnx_free`. Must be called
/// before the first allocation; swapping allocators mid-run mixes allocators
/// across individual blocks. Passing two nulls restores the default
/// `std::alloc` path. The hooks receive the full block size (header included)
/// and its alignment, and must return memory aligned to that alignment.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_set_allocator(alloc_fn: Option<RnxAllocFn>, free_fn: Option<RnxFreeFn>) {
    ALLOC_FN.store(alloc_fn.map_or(0, |f| f as usize), Ordering::SeqCst);
    FREE_FN.store(free_fn.map_or(0, |f| f as usize), Ordering::SeqCst);
}

pub(crate) fn read_header(ptr: *const u8) -> (usize, usize) {
    unsafe {
        let size = (ptr as *const u64).read_unaligned() as usize;
        let align = (ptr.add(8) as *const u64).read_unaligned() as usize;
        (size, align)
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_alloc(size: usize, align: usize) -> *mut u8 {
    let (layout, offset) = match body_layout(size, align) {
        Some(found) => found,
        None => return std::ptr::null_mut(),
    };
    unsafe {
        let hook = ALLOC_FN.load(Ordering::SeqCst);
        let base = if hook != 0 {
            let f: RnxAllocFn = std::mem::transmute(hook);
            f(layout.size(), layout.align())
        } else {
            alloc(layout)
        };
        if base.is_null() {
            return base;
        }
        let header = base.add(offset - HEADER_LEN);
        (header as *mut u64).write_unaligned(size as u64);
        (header.add(8) as *mut u64).write_unaligned(layout.align() as u64);
        live_add(1);
        base.add(offset)
    }
}

pub(crate) unsafe fn mark_tracked(ptr: *mut u8) {
    unsafe {
        let at = ptr.sub(HEADER_LEN).add(8) as *mut u64;
        let word = at.read_unaligned();
        at.write_unaligned(word | TRACKED_BIT);
    }
}

pub(crate) unsafe fn clear_tracked(ptr: *mut u8) {
    unsafe {
        let at = ptr.sub(HEADER_LEN).add(8) as *mut u64;
        let word = at.read_unaligned();
        at.write_unaligned(word & !TRACKED_BIT);
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_free(ptr: *mut u8, size: usize) {
    if ptr.is_null() {
        return;
    }
    unsafe {
        let base = ptr.sub(HEADER_LEN);
        let (stored_size, align_word) = read_header(base);
        let align_word = align_word as u64;
        if stored_size != size {
            rnx_panic(
                b"rnx_free size mismatch\0".as_ptr(),
                "rnx_free size mismatch".len(),
            );
        }
        if align_word & TRACKED_BIT != 0 {
            heap_untrack(ptr);
        }
        let stored_align = (align_word & !TRACKED_BIT) as usize;
        let (raw, total) = if stored_align > HEADER_LEN {
            (ptr.sub(stored_align), size.wrapping_add(stored_align))
        } else {
            (base, size.wrapping_add(HEADER_LEN))
        };
        let hook = FREE_FN.load(Ordering::SeqCst);
        if hook != 0 {
            let f: RnxFreeFn = std::mem::transmute(hook);
            f(raw, total, stored_align);
            live_add(-1);
        } else if let Ok(layout) = Layout::from_size_align(total, stored_align) {
            dealloc(raw, layout);
            live_add(-1);
        }
    }
}

pub(crate) static LIVE_ALLOCS: std::sync::atomic::AtomicI64 = std::sync::atomic::AtomicI64::new(0);

static LIVE_COUNTERS: std::sync::Mutex<Vec<usize>> = std::sync::Mutex::new(Vec::new());

const LIVE_FLUSH_AT: i64 = 256;

struct LiveCounter {
    pending: i64,
    shared: *const AtomicI64,
}

impl LiveCounter {
    fn flush(&mut self) {
        if self.pending != 0 {
            unsafe { (*self.shared).fetch_add(self.pending, Ordering::Relaxed) };
            self.pending = 0;
        }
    }
}

impl Drop for LiveCounter {
    fn drop(&mut self) {
        self.flush();
    }
}

thread_local! {
    static LIVE_TLS: std::cell::RefCell<LiveCounter> = std::cell::RefCell::new({
        let shared: &'static AtomicI64 = Box::leak(Box::new(AtomicI64::new(0)));
        if let Ok(mut counters) = LIVE_COUNTERS.lock() {
            counters.push(shared as *const AtomicI64 as usize);
        }
        LiveCounter { pending: 0, shared }
    });
}

fn live_add(delta: i64) {
    let affected = LIVE_TLS.try_with(|c| {
        let mut c = c.borrow_mut();
        c.pending += delta;
        if c.pending >= LIVE_FLUSH_AT || c.pending <= -LIVE_FLUSH_AT {
            c.flush();
        }
    });
    if affected.is_err() {
        LIVE_ALLOCS.fetch_add(delta, Ordering::Relaxed);
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_debug_live_count() -> i64 {
    let mut total = LIVE_ALLOCS.load(Ordering::SeqCst);
    if let Ok(counters) = LIVE_COUNTERS.lock() {
        for ptr in counters.iter() {
            total += unsafe { (*(*ptr as *const AtomicI64)).load(Ordering::Relaxed) };
        }
    }
    let _ = LIVE_TLS.try_with(|c| {
        total += c.borrow().pending;
    });
    total
}

pub(crate) fn ref_count(ptr: *mut u8) -> &'static AtomicU32 {
    debug_assert_eq!(ptr as usize % 8, 0);
    unsafe { &*(ptr as *const AtomicU32) }
}

#[cfg(test)]
pub(crate) fn live_count(ptr: *mut u8) -> u32 {
    ref_count(ptr).load(Ordering::SeqCst)
}

pub(crate) fn retain_count(ptr: *mut u8) {
    let cell = ref_count(ptr);
    if cell.load(Ordering::Relaxed) == IMMORTAL {
        return;
    }
    cell.fetch_add(1, Ordering::Relaxed);
}

pub(crate) fn release_count(ptr: *mut u8) -> bool {
    let cell = ref_count(ptr);
    if cell.load(Ordering::Relaxed) == IMMORTAL {
        return false;
    }
    let prev = cell.fetch_sub(1, Ordering::Release);
    if prev == 0 {
        unsafe {
            rnx_panic(
                b"rnx_release on zero count\0".as_ptr(),
                "rnx_release on zero count".len(),
            );
        }
    }
    if prev == 1 {
        std::sync::atomic::fence(Ordering::Acquire);
        return true;
    }
    false
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_retain(ptr: *mut u8) {
    if ptr.is_null() {
        return;
    }
retain_count(ptr);
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_release(
    ptr: *mut u8,
    instance_size: usize,
    dtor: Option<unsafe extern "C" fn(*mut u8)>,
) {
    if ptr.is_null() {
        return;
    }
    unsafe {
        if release_count(ptr) {
            if let Some(run) = dtor {
                run(ptr);
            }
            rnx_free(ptr, instance_size);
        }
    }
}

pub(crate) fn str_len(ptr: *const u8) -> usize {
    if ptr.is_null() {
        return 0;
    }
    unsafe { (ptr.add(16) as *const u64).read_unaligned() as usize }
}

pub(crate) fn str_bytes<'a>(ptr: *const u8) -> &'a [u8] {
    if ptr.is_null() {
        return b"";
    }
    unsafe { std::slice::from_raw_parts(ptr.add(STR_HEADER), str_len(ptr)) }
}

pub fn str_body_size(len: usize) -> usize {
    STR_HEADER + len + 1
}

pub(crate) fn str_alloc(len: usize) -> *mut u8 {
    let out = unsafe { rnx_alloc(str_body_size(len), 8) };
    if out.is_null() {
        return out;
    }
    unsafe {
        (out as *mut u32).write_unaligned(1);
        ((out as *mut u8).add(4) as *mut u32).write_unaligned(0);
        ((out as *mut u8).add(8) as *mut u64).write_unaligned(0);
        ((out as *mut u8).add(16) as *mut u64).write_unaligned(len as u64);
        ((out as *mut u8).add(24) as *mut u64).write_unaligned(0);
    }
    out
}

pub(crate) fn str_ascii(ptr: *const u8) -> bool {
    if ptr.is_null() {
        return true;
    }
    unsafe {
        let flag = ptr.add(4) as *const AtomicU32;
        let v = (*flag).load(Ordering::Relaxed);
        if v == 1 {
            return true;
        }
        if v == 2 {
            return false;
        }
        let a = str_bytes(ptr).is_ascii();
        if ref_count(ptr as *mut u8).load(Ordering::Relaxed) != IMMORTAL {
            (*flag).store(if a { 1 } else { 2 }, Ordering::Relaxed);
        }
        a
    }
}

pub(crate) fn str_chars(ptr: *const u8) -> usize {
    if ptr.is_null() {
        return 0;
    }
    unsafe {
        let cell = ptr.add(24) as *const AtomicU64;
        let cached = (*cell).load(Ordering::Relaxed);
        if cached != 0 {
            return cached as usize - 1;
        }
        let count = String::from_utf8_lossy(str_bytes(ptr)).chars().count();
        (*cell).store(count as u64 + 1, Ordering::Relaxed);
        count
    }
}

#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn libc_memcmp(a: *const u8, b: *const u8, n: usize) -> i32 {
    if n == 0 {
        return 0;
    }
    unsafe { libc::memcmp(a.cast::<libc::c_void>(), b.cast::<libc::c_void>(), n) as i32 }
}

#[cfg(target_arch = "wasm32")]
pub(crate) fn libc_memcmp(a: *const u8, b: *const u8, n: usize) -> i32 {
    let (x, y) = unsafe {
        (
            std::slice::from_raw_parts(a, n),
            std::slice::from_raw_parts(b, n),
        )
    };
    for i in 0..n {
        if x[i] != y[i] {
            return x[i] as i32 - y[i] as i32;
        }
    }
    0
}

pub fn fmt_float(v: f64) -> String {
    if v.fract() == 0.0 && v.is_finite() {
        format!("{v:.1}")
    } else {
        format!("{v}")
    }
}

macro_rules! bytes_read_int {
    ($name:ident, $be:ident, $size:expr, $signed:expr) => {
        #[unsafe(no_mangle)]
        pub unsafe extern "C" fn $name(buf: *mut u8, off: i64) -> i64 {
            let v = bytes_read_impl(buf, off, $size);
            $signed(v, $size) as i64
        }
        #[unsafe(no_mangle)]
        pub unsafe extern "C" fn $be(buf: *mut u8, off: i64) -> i64 {
            let v = bytes_read_be_impl(buf, off, $size);
            $signed(v, $size) as i64
        }
    };
}

pub(crate) fn sign_extend(v: u64, size: i64) -> i64 {
    let shift = 64 - 8 * size as u64;
    ((v << shift) as i64) >> shift
}

pub(crate) fn zero_extend(v: u64, _size: i64) -> i64 {
    v as i64
}

macro_rules! bytes_write_int {
    ($le:ident, $be:ident, $size:expr) => {
        #[unsafe(no_mangle)]
        pub unsafe extern "C" fn $le(buf: *mut u8, off: i64, val: i64) {
            bytes_write_impl(buf, off, $size, val as u64)
        }
        #[unsafe(no_mangle)]
        pub unsafe extern "C" fn $be(buf: *mut u8, off: i64, val: i64) {
            bytes_write_be_impl(buf, off, $size, val as u64)
        }
    };
}

pub fn native_str(ptr: *const u8) -> String {
    String::from_utf8_lossy(str_bytes(ptr)).into_owned()
}

pub fn alloc_str(text: &str) -> *mut u8 {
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

// Closure box layout (refcounted like every other heap object):
// [count: u32][pad: u32][fid: u64][ncaps: u64][tag: u64][val: u64] * ncaps[box_id: u64].
// `box_id` is a process-unique monotonic id (never a heap address) stored
// as a trailer AFTER the captures, so capture offsets stay fixed for
// backends. A freed box whose memory is recycled by the allocator can
// never collide with a live registry entry: ids are never reused.
// Tags reuse TAG_* plus TAG_CLOSURE for nested closures; TAG_OBJ and
// TAG_ARRAY carry heap objects and arrays. Backends retain heap captures
// at creation; dropping the box runs the destructor, which releases
// string, closure, object, and array captures. Object and array captures
// need per-capture release metadata (instance size, class dtor, element
// size/dtor) that does not fit the 16-byte pair, so backends record it in
// CLOSURE_DESCS keyed by (box_id, index) when storing the pair.

pub const TAG_CLOSURE: u32 = 5;
pub const TAG_NULL: u32 = 6;
pub const TAG_OBJ: u32 = 7;
pub const TAG_ARRAY: u32 = 8;
pub const TAG_GENREF: u32 = 9;

static CPU_TIER: std::sync::OnceLock<u8> = std::sync::OnceLock::new();

fn detect_cpu_tier() -> u8 {
    if let Some(pin) = std::env::var_os("RNX_CPU_TIER") {
        if let Some(s) = pin.to_str() {
            if let Ok(t) = s.trim().parse::<u8>() {
                if t <= 3 {
                    return t;
                }
            }
        }
    }
    probe_cpu_tier()
}

#[cfg(target_arch = "x86_64")]
fn probe_cpu_tier() -> u8 {
    let max_leaf = unsafe { std::arch::x86_64::__cpuid(0).eax };
    if max_leaf < 1 {
        return 0;
    }
    let l1 = unsafe { std::arch::x86_64::__cpuid(1) };
    let ecx1 = l1.ecx;
    let has = |b: u32| ecx1 & (1 << b) != 0;
    let sse3 = has(0);
    let ssse3 = has(9);
    let cx16 = has(13);
    let sse41 = has(19);
    let sse42 = has(20);
    let popcnt = has(23);
    let fma = has(12);
    let avx_hw = has(28);
    let osxsave = has(27);
    let xsave = has(26);
    let xcr0: u64 = if avx_hw && osxsave && xsave {
        unsafe { std::arch::x86_64::_xgetbv(0) }
    } else {
        0
    };
    let avx_os = xcr0 & 0x6 == 0x6;
    let (mut avx2, mut bmi1, mut bmi2) = (false, false, false);
    let (mut avx512f, mut avx512dq, mut avx512cd, mut avx512bw, mut avx512vl) =
        (false, false, false, false, false);
    if max_leaf >= 7 {
        let l7 = unsafe { std::arch::x86_64::__cpuid_count(7, 0) };
        avx2 = l7.ebx & (1 << 5) != 0;
        bmi1 = l7.ebx & (1 << 3) != 0;
        bmi2 = l7.ebx & (1 << 8) != 0;
        avx512f = l7.ebx & (1 << 16) != 0;
        avx512dq = l7.ebx & (1 << 17) != 0;
        avx512cd = l7.ebx & (1 << 28) != 0;
        avx512bw = l7.ebx & (1 << 30) != 0;
        avx512vl = l7.ebx & (1u32 << 31) != 0;
    }
    let ext = unsafe { std::arch::x86_64::__cpuid(0x8000_0000) };
    let mut sahf = false;
    let mut lzcnt = false;
    if ext.eax >= 0x8000_0001 {
        let e = unsafe { std::arch::x86_64::__cpuid(0x8000_0001) };
        sahf = e.edx & (1 << 29) != 0;
        lzcnt = e.ecx & (1 << 5) != 0;
    }
    let movbe = has(22);
    let f16c = has(29);
    let v2 = sse3 && ssse3 && cx16 && sse41 && sse42 && popcnt && sahf;
    let v3 = v2 && avx_os && avx2 && bmi1 && bmi2 && fma && lzcnt && movbe && f16c;
    let avx512_os = xcr0 & 0xe0 == 0xe0;
    let v4 = v3 && avx_os && avx512_os && avx512f && avx512dq && avx512cd && avx512bw && avx512vl;
    if v4 {
        3
    } else if v3 {
        2
    } else if v2 {
        1
    } else {
        0
    }
}

#[cfg(target_arch = "aarch64")]
fn probe_cpu_tier() -> u8 {
    if std::arch::is_aarch64_feature_detected!("sve") {
        1
    } else {
        0
    }
}

#[cfg(not(any(target_arch = "x86_64", target_arch = "aarch64")))]
fn probe_cpu_tier() -> u8 {
    0
}

pub fn cpu_tier() -> u8 {
    *CPU_TIER.get_or_init(detect_cpu_tier)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_cpu_tier() -> i64 {
    cpu_tier() as i64
}
