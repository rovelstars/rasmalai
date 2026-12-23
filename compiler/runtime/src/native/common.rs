
#[cfg(not(feature = "freestanding"))]
pub(crate) use std::alloc::{alloc, dealloc, Layout};
#[cfg(feature = "freestanding")]
pub(crate) use alloc::alloc::Layout;
#[cfg(feature = "freestanding")]
pub(crate) use alloc::vec::Vec;
#[cfg(feature = "freestanding")]
use alloc::collections::BTreeMap;
#[cfg(not(feature = "freestanding"))]
pub(crate) use std::collections::HashMap;
#[cfg(not(feature = "freestanding"))]
pub(crate) use std::io::Write;
#[cfg(not(feature = "freestanding"))]
pub(crate) use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU32, AtomicU64, Ordering};
#[cfg(feature = "freestanding")]
pub(crate) use core::sync::atomic::{AtomicBool, AtomicU8, AtomicU32, AtomicUsize, Ordering};
#[cfg(not(feature = "freestanding"))]
pub(crate) use std::sync::{Arc, Condvar, LazyLock, Mutex, RwLock};
#[cfg(not(feature = "freestanding"))]
pub(crate) use std::time::Duration;
#[cfg(feature = "freestanding")]
use alloc::{format, string::{String, ToString}};
use super::collections::*;
use super::io::*;

#[cfg(not(feature = "freestanding"))]
pub(crate) struct FxHasher {
    hash: u64,
}

#[cfg(not(feature = "freestanding"))]
const FX_SEED: u64 = 0x51_7c_c1_b7_27_22_0a_95;

#[cfg(not(feature = "freestanding"))]
impl FxHasher {
    fn add(&mut self, v: u64) {
        self.hash = (self.hash.rotate_left(5) ^ v).wrapping_mul(FX_SEED);
    }
}

#[cfg(not(feature = "freestanding"))]
impl core::hash::Hasher for FxHasher {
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

#[cfg(not(feature = "freestanding"))]
#[derive(Clone, Default)]
pub(crate) struct FxBuildHasher;

#[cfg(not(feature = "freestanding"))]
impl core::hash::BuildHasher for FxBuildHasher {
    type Hasher = FxHasher;

    fn build_hasher(&self) -> FxHasher {
        FxHasher { hash: 0 }
    }
}

#[cfg(not(feature = "freestanding"))]
pub(crate) type IntHashMap<K, V> = HashMap<K, V, FxBuildHasher>;
#[cfg(not(feature = "freestanding"))]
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

#[cfg(feature = "freestanding")]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_assert(cond: i64, _msg_bits: u64) {
    if cond != 0 {
        return;
    }
    if assert_strict() {
        loop {}
    }
    test_flag_set();
}

#[cfg(not(feature = "freestanding"))]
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

fn test_event_escape(text: &str, out: &mut String) {
    for c in text.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
}

pub fn test_event_line(kind: &str, file: &str, name: &str, ns: i64, message: &str) -> String {
    let mut out = String::from("__RNX_TEST_EVENT__{\"schema\":1,\"kind\":\"");
    test_event_escape(kind, &mut out);
    out.push_str("\",\"file\":\"");
    test_event_escape(file, &mut out);
    out.push_str("\",\"name\":\"");
    test_event_escape(name, &mut out);
    out.push_str(&format!("\",\"ns\":{ns},\"message\":\""));
    test_event_escape(message, &mut out);
    out.push_str("\"}");
    out
}

#[cfg(feature = "freestanding")]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_test_event(_kind_bits: u64, _file_bits: u64, _name_bits: u64, _ns: i64, _msg_bits: u64) {
}

#[cfg(not(feature = "freestanding"))]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_test_event(kind_bits: u64, file_bits: u64, name_bits: u64, ns: i64, msg_bits: u64) {
    let read = |bits: u64| -> String {
        if bits == 0 {
            String::new()
        } else {
            native_str(bits as *const u8)
        }
    };
    let line = test_event_line(
        &read(kind_bits),
        &read(file_bits),
        &read(name_bits),
        ns,
        &read(msg_bits),
    );
    let _ = writeln!(std::io::stdout(), "{line}");
    let _ = std::io::stdout().flush();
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

pub(crate) const HEADER_LEN: usize = 24;
pub(crate) const HDR_WORD_OFF: usize = 8;
pub(crate) const MIN_ALIGN: usize = 8;
// The allocation header stored immediately before the body pointer is one
// packed word at body-8: body size in the low 48 bits, align as a log2
// exponent in the next 8 bits (alignments are powers of two, so log2 fits
// any Layout alignment), the heap-track kind in bits 56..59, and the
// tracked flag in the high bit. Two more words precede it (body-24 and
// body-16) holding the track aux values, so `rnx_heap_track` needs no
// registry: HEADER_LEN bytes are reserved before every body to fit them.
// `rnx_heap_track` sets the tracked bit and kind after writing the aux
// words; `rnx_free` untracks only blocks whose tracked bit is set, which
// skips never-tracked allocations (strings, array backing stores, Any
// boxes). Sizes at or above 2^48 bytes cannot be represented and fail the
// allocation instead of truncating.
pub(crate) const TRACKED_BIT: u64 = 1 << 63;
const HDR_SIZE_MASK: u64 = (1 << 48) - 1;
const HDR_ALIGN_SHIFT: u32 = 48;
const HDR_ALIGN_MASK: u64 = 0xFF;
pub(crate) const HDR_KIND_SHIFT: u32 = 56;
pub(crate) const HDR_KIND_MASK: u64 = 0xF;

const _: () = assert!(HEADER_LEN % 8 == 0);
const _: () = assert!(STR_HEADER == 32);
const _: () = assert!(ARR_HEADER == 40);

fn pack_header(size: usize, align: usize, tracked: bool) -> u64 {
    let mut word = (size as u64) & HDR_SIZE_MASK;
    word |= ((align.trailing_zeros() as u64) & HDR_ALIGN_MASK) << HDR_ALIGN_SHIFT;
    if tracked {
        word |= TRACKED_BIT;
    }
    word
}

pub(crate) fn header_offset(align: usize) -> usize {
    let align = align.max(MIN_ALIGN);
    HEADER_LEN.max(align).div_ceil(align) * align
}

fn unpack_header(word: u64) -> (usize, usize, bool) {
    let size = (word & HDR_SIZE_MASK) as usize;
    let align = 1usize << ((word >> HDR_ALIGN_SHIFT) & HDR_ALIGN_MASK);
    (size, align, word & TRACKED_BIT != 0)
}

pub(crate) fn body_layout(size: usize, align: usize) -> Option<(Layout, usize)> {
    let align = align.max(MIN_ALIGN);
    let offset = header_offset(align);
    let total = size.checked_add(offset)?;
    Layout::from_size_align(total, align)
        .ok()
        .map(|layout| (layout, offset))
}

pub type RnxAllocFn = unsafe extern "C" fn(usize, usize) -> *mut u8;
pub type RnxFreeFn = unsafe extern "C" fn(*mut u8, usize, usize);

pub(crate) struct AllocatorHook {
    pub(crate) alloc: RnxAllocFn,
    pub(crate) free: RnxFreeFn,
}

static ACTIVE_HOOK: core::sync::atomic::AtomicPtr<AllocatorHook> =
    core::sync::atomic::AtomicPtr::new(core::ptr::null_mut());
static HOOK_INSTALLED: AtomicBool = AtomicBool::new(false);
pub(crate) static ALLOC_EVER_DISPATCHED: AtomicBool = AtomicBool::new(false);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum AllocatorInstallError {
    AlreadyInstalled,
    TooLateAfterFirstAlloc,
    IncompletePair,
}

fn install_decision(
    installed: bool,
    ever_dispatched: bool,
    alloc_fn: Option<RnxAllocFn>,
    free_fn: Option<RnxFreeFn>,
) -> Result<Option<AllocatorHook>, AllocatorInstallError> {
    match (alloc_fn, free_fn) {
        (None, None) => {
            if installed {
                Err(AllocatorInstallError::AlreadyInstalled)
            } else {
                Ok(None)
            }
        }
        (Some(alloc), Some(free)) => {
            if installed {
                Err(AllocatorInstallError::AlreadyInstalled)
            } else if ever_dispatched {
                Err(AllocatorInstallError::TooLateAfterFirstAlloc)
            } else {
                Ok(Some(AllocatorHook { alloc, free }))
            }
        }
        _ => Err(AllocatorInstallError::IncompletePair),
    }
}

pub(crate) fn install_allocator_global(
    alloc_fn: Option<RnxAllocFn>,
    free_fn: Option<RnxFreeFn>,
) -> Result<(), AllocatorInstallError> {
    if HOOK_INSTALLED.load(Ordering::SeqCst) {
        return Err(AllocatorInstallError::AlreadyInstalled);
    }
    let ever = ALLOC_EVER_DISPATCHED.load(Ordering::SeqCst);
    let hook = match install_decision(false, ever, alloc_fn, free_fn)? {
        None => return Ok(()),
        Some(hook) => hook,
    };
    if HOOK_INSTALLED
        .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
        .is_err()
    {
        return Err(AllocatorInstallError::AlreadyInstalled);
    }
    if ALLOC_EVER_DISPATCHED.load(Ordering::SeqCst) {
        HOOK_INSTALLED.store(false, Ordering::SeqCst);
        return Err(AllocatorInstallError::TooLateAfterFirstAlloc);
    }
    #[cfg(not(feature = "freestanding"))]
    ACTIVE_HOOK.store(Box::into_raw(Box::new(hook)), Ordering::Release);
    #[cfg(feature = "freestanding")]
    {
        let layout = match Layout::from_size_align(core::mem::size_of::<AllocatorHook>(), 8) {
            Ok(found) => found,
            Err(_) => loop {},
        };
        let raw = super::freestanding_stub::bump::bump_alloc_layout(layout);
        if raw.is_null() {
            loop {}
        }
        unsafe { core::ptr::write(raw as *mut AllocatorHook, hook) };
        ACTIVE_HOOK.store(raw as *mut AllocatorHook, Ordering::Release);
    }
    Ok(())
}

/// Embedder-only: clear the installed hook and rewind the shared arena; the caller must have dropped every Machine and value from the previous run, with no thread still allocating.
pub fn reset_allocator() {
    rnx_arena_global_reset();
    rnx_freelist_global_reset();
    ACTIVE_HOOK.store(core::ptr::null_mut(), Ordering::Release);
    HOOK_INSTALLED.store(false, Ordering::SeqCst);
    ALLOC_EVER_DISPATCHED.store(false, Ordering::SeqCst);
}

#[cfg(test)]
pub(crate) fn reset_allocator_for_test() {
    reset_allocator();
}

pub(crate) fn active_hook() -> Option<&'static AllocatorHook> {
    let ptr = ACTIVE_HOOK.load(Ordering::Acquire);
    if ptr.is_null() {
        None
    } else {
        Some(unsafe { &*ptr })
    }
}

fn mark_alloc_dispatched() {
    if !ALLOC_EVER_DISPATCHED.load(Ordering::Relaxed) {
        ALLOC_EVER_DISPATCHED.store(true, Ordering::Release);
    }
}

#[cfg(not(feature = "freestanding"))]
pub(crate) unsafe fn alloc_dispatch(hook: Option<&AllocatorHook>, layout: Layout) -> *mut u8 {
    match hook {
        Some(found) => unsafe { (found.alloc)(layout.size(), layout.align()) },
        None => unsafe { rnx_freelist_alloc_fn(layout.size(), layout.align()) },
    }
}

#[cfg(feature = "freestanding")]
pub(crate) unsafe fn alloc_dispatch(hook: Option<&AllocatorHook>, layout: Layout) -> *mut u8 {
    match hook {
        Some(found) => unsafe { (found.alloc)(layout.size(), layout.align()) },
        None => super::freestanding_stub::bump::bump_alloc_layout(layout),
    }
}

#[cfg(not(feature = "freestanding"))]
pub(crate) unsafe fn free_dispatch(
    hook: Option<&AllocatorHook>,
    raw: *mut u8,
    total: usize,
    align: usize,
) -> bool {
    match hook {
        Some(found) => {
            unsafe { (found.free)(raw, total, align) };
            true
        }
        None => {
            unsafe { rnx_freelist_free_fn(raw, total, align) };
            true
        }
    }
}

#[cfg(feature = "freestanding")]
pub(crate) unsafe fn free_dispatch(
    hook: Option<&AllocatorHook>,
    raw: *mut u8,
    total: usize,
    align: usize,
) -> bool {
    let _ = (raw, total, align);
    match hook {
        Some(found) => {
            unsafe { (found.free)(raw, total, align) };
            true
        }
        None => true,
    }
}

/// Installs the allocator used by every `rnx_alloc`/`rnx_free` block.
/// Set-once: the pair is published once, before the first allocation, and
/// is never replaced, so a block is always freed by the allocator that
/// created it. A second call, a partial pair, or a first install after an
/// allocation has dispatched aborts via `rnx_panic`, since proceeding
/// would pair blocks with the wrong allocator. Passing two nulls before
/// anything is installed keeps the default `std::alloc` path. The hooks
/// receive the full block size (header included) and its alignment on
/// both paths and must return memory aligned to that alignment.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_set_allocator(alloc_fn: Option<RnxAllocFn>, free_fn: Option<RnxFreeFn>) {
    if let Err(err) = install_allocator_global(alloc_fn, free_fn) {
        let msg: &[u8] = match err {
            AllocatorInstallError::AlreadyInstalled => b"rnx_set_allocator: allocator already installed\0",
            AllocatorInstallError::TooLateAfterFirstAlloc => {
                b"rnx_set_allocator: too late, an allocation already dispatched\0"
            }
            AllocatorInstallError::IncompletePair => {
                b"rnx_set_allocator: alloc and free must be installed together\0"
            }
        };
        unsafe { rnx_panic(msg.as_ptr(), msg.len().saturating_sub(1)) };
    }
}

pub(crate) fn read_header(ptr: *const u8) -> (usize, usize, bool) {
    unsafe { unpack_header((ptr as *const u64).read_unaligned()) }
}

pub(crate) unsafe fn rnx_alloc_inner(size: usize, align: usize) -> *mut u8 {
    if size as u64 > HDR_SIZE_MASK {
        return core::ptr::null_mut();
    }
    let (layout, offset) = match body_layout(size, align) {
        Some(found) => found,
        None => return core::ptr::null_mut(),
    };
    unsafe {
        mark_alloc_dispatched();
        let base = alloc_dispatch(active_hook(), layout);
        if base.is_null() {
            return base;
        }
        let header = base.add(offset - HDR_WORD_OFF);
        (header as *mut u64).write_unaligned(pack_header(size, layout.align(), false));
        live_add(1);
        base.add(offset)
    }
}

// A null from dispatch for a valid layout is fatal: backend creation
// sites dereference the block without a check, so propagating the null
// is a segfault, not a recoverable failure. Invalid layouts keep the
// contractual early null. Callers with a real null fallback use
// rnx_alloc_inner directly. Freestanding keeps null propagation: its
// rnx_panic loops forever and its checked callers handle null.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_alloc(size: usize, align: usize) -> *mut u8 {
    let base = unsafe { rnx_alloc_inner(size, align) };
    #[cfg(not(feature = "freestanding"))]
    if base.is_null()
        && size as u64 <= HDR_SIZE_MASK
        && body_layout(size, align).is_some()
    {
        rnx_panic(b"rnx_alloc out of memory\0".as_ptr(), "rnx_alloc out of memory".len());
    }
    base
}

pub(crate) unsafe fn mark_tracked(ptr: *mut u8, kind: u64, aux1: u64, aux2: u64) {
    unsafe {
        (ptr.sub(24) as *mut u64).write_unaligned(aux1);
        (ptr.sub(16) as *mut u64).write_unaligned(aux2);
        let at = ptr.sub(HDR_WORD_OFF) as *mut u64;
        let word = at.read_unaligned();
        let kind_bits = (kind & HDR_KIND_MASK) << HDR_KIND_SHIFT;
        at.write_unaligned((word & !TRACKED_BIT & !(HDR_KIND_MASK << HDR_KIND_SHIFT)) | TRACKED_BIT | kind_bits);
    }
}

pub(crate) unsafe fn read_track_aux(ptr: *const u8) -> (u64, u64) {
    unsafe {
        (
            (ptr.sub(24) as *const u64).read_unaligned(),
            (ptr.sub(16) as *const u64).read_unaligned(),
        )
    }
}

pub(crate) unsafe fn tracked_kind(ptr: *const u8) -> u64 {
    unsafe {
        let word = (ptr.sub(HDR_WORD_OFF) as *const u64).read_unaligned();
        if word & TRACKED_BIT == 0 {
            0
        } else {
            (word >> HDR_KIND_SHIFT) & 0x7F
        }
    }
}

pub(crate) unsafe fn clear_tracked(ptr: *mut u8) {
    unsafe {
        let at = ptr.sub(HDR_WORD_OFF) as *mut u64;
        let word = at.read_unaligned();
        at.write_unaligned(word & !TRACKED_BIT & !(HDR_KIND_MASK << HDR_KIND_SHIFT));
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_free(ptr: *mut u8, size: usize) {
    if ptr.is_null() {
        return;
    }
    unsafe {
        let base = ptr.sub(HDR_WORD_OFF);
        let (stored_size, stored_align, tracked) = read_header(base);
        if stored_size != size {
            rnx_panic(
                b"rnx_free size mismatch\0".as_ptr(),
                "rnx_free size mismatch".len(),
            );
        }
        if tracked {
            heap_untrack(ptr);
        }
        let offset = header_offset(stored_align);
        let (raw, total) = (ptr.sub(offset), size.wrapping_add(offset));
        if free_dispatch(active_hook(), raw, total, stored_align) {
            live_add(-1);
        }
    }
}

#[cfg(not(feature = "freestanding"))]
const ARENA_DEFAULT_CHUNK: usize = 64 * 1024;
#[cfg(feature = "freestanding")]
const ARENA_DEFAULT_CHUNK: usize = 16 * 1024;
const ARENA_CHUNK_ALIGN: usize = 16;

struct ArenaChunk {
    base: usize,
    cap: usize,
}

fn align_up_addr(value: usize, align: usize) -> usize {
    value.wrapping_add(align - 1) & !(align - 1)
}

#[cfg(not(feature = "freestanding"))]
fn arena_chunk_alloc(layout: Layout) -> *mut u8 {
    unsafe { alloc(layout) }
}

#[cfg(feature = "freestanding")]
fn arena_chunk_alloc(layout: Layout) -> *mut u8 {
    super::freestanding_stub::bump::bump_alloc_layout(layout)
}

#[cfg(not(feature = "freestanding"))]
fn arena_chunk_dealloc(ptr: *mut u8, layout: Layout) {
    unsafe { dealloc(ptr, layout) }
}

#[cfg(feature = "freestanding")]
fn arena_chunk_dealloc(_ptr: *mut u8, _layout: Layout) {}

// Bump arena over chunks allocated directly (never through `rnx_alloc`,
// so an arena installed as the hook cannot recurse). Not thread-safe: one
// arena is used from one thread at a time; the global hook arena below
// serializes access on a Mutex. Free is a no-op; reset rewinds the first
// chunk and returns every later chunk. Freestanding chunks come from the
// bump heap, which has no free path, so later chunks leak instead.
pub struct RnxArena {
    chunks: Vec<ArenaChunk>,
    off: usize,
    chunk_bytes: usize,
    generation: u32,
    tracked: Vec<*mut u8>,
}

// Tracked pointers are stored and returned, never dereferenced here, and
// the global arena serializes access on its Mutex.
unsafe impl Send for RnxArena {}

impl RnxArena {
    const fn new_const(chunk_bytes: usize) -> Self {
        Self {
            chunks: Vec::new(),
            off: 0,
            chunk_bytes,
            generation: 1,
            tracked: Vec::new(),
        }
    }

    pub fn generation(&self) -> u32 {
        self.generation
    }

    pub fn track(&mut self, ptr: *mut u8) {
        self.tracked.push(ptr);
    }

    pub fn pop_tracked(&mut self) -> Option<*mut u8> {
        self.tracked.pop()
    }

    fn bump_generation(&mut self) {
        self.generation = self.generation.wrapping_add(1);
        if self.generation == 0 {
            self.generation = 1;
        }
    }

    pub fn new(chunk_bytes: usize) -> Self {
        Self::new_const(if chunk_bytes == 0 {
            ARENA_DEFAULT_CHUNK
        } else {
            chunk_bytes
        })
    }

    pub fn alloc_raw(&mut self, size: usize, align: usize) -> *mut u8 {
        if align == 0 || !align.is_power_of_two() {
            return core::ptr::null_mut();
        }
        let size = size.max(1);
        loop {
            if let Some(chunk) = self.chunks.last() {
                let start = align_up_addr(chunk.base + self.off, align);
                if start + size <= chunk.base + chunk.cap {
                    self.off = start - chunk.base + size;
                    return start as *mut u8;
                }
            }
            let cap = self.chunk_bytes.max(size.saturating_add(align));
            let layout = match Layout::from_size_align(cap, ARENA_CHUNK_ALIGN) {
                Ok(found) => found,
                Err(_) => return core::ptr::null_mut(),
            };
            let base = arena_chunk_alloc(layout);
            if base.is_null() {
                return core::ptr::null_mut();
            }
            self.chunks.push(ArenaChunk {
                base: base as usize,
                cap,
            });
            self.off = 0;
        }
    }

    pub fn reset(&mut self) {
        self.bump_generation();
        self.tracked.clear();
        if self.chunks.is_empty() {
            return;
        }
        for chunk in self.chunks.drain(1..) {
            if let Ok(layout) = Layout::from_size_align(chunk.cap, ARENA_CHUNK_ALIGN) {
                arena_chunk_dealloc(chunk.base as *mut u8, layout);
            }
        }
        self.off = 0;
    }
}

impl Drop for RnxArena {
    fn drop(&mut self) {
        for chunk in self.chunks.drain(..) {
            if let Ok(layout) = Layout::from_size_align(chunk.cap, ARENA_CHUNK_ALIGN) {
                arena_chunk_dealloc(chunk.base as *mut u8, layout);
            }
        }
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn rnx_arena_new(chunk_bytes: usize) -> *mut RnxArena {
    #[cfg(not(feature = "freestanding"))]
    {
        Box::into_raw(Box::new(RnxArena::new(chunk_bytes)))
    }
    #[cfg(feature = "freestanding")]
    {
        let layout = match Layout::from_size_align(
            core::mem::size_of::<RnxArena>(),
            core::mem::align_of::<RnxArena>(),
        ) {
            Ok(found) => found,
            Err(_) => return core::ptr::null_mut(),
        };
        let raw = super::freestanding_stub::bump::bump_alloc_layout(layout);
        if raw.is_null() {
            return core::ptr::null_mut();
        }
        unsafe { core::ptr::write(raw as *mut RnxArena, RnxArena::new(chunk_bytes)) };
        raw as *mut RnxArena
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_arena_destroy(arena: *mut RnxArena) {
    if arena.is_null() {
        return;
    }
    #[cfg(not(feature = "freestanding"))]
    {
        drop(unsafe { Box::from_raw(arena) });
    }
    #[cfg(feature = "freestanding")]
    {
        unsafe { core::ptr::drop_in_place(arena) };
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_arena_reset(arena: *mut RnxArena) {
    if !arena.is_null() {
        unsafe { (*arena).reset() };
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_arena_alloc(arena: *mut RnxArena, size: usize, align: usize) -> *mut u8 {
    if arena.is_null() {
        return core::ptr::null_mut();
    }
    unsafe { (*arena).alloc_raw(size, align) }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_arena_free(arena: *mut RnxArena, _ptr: *mut u8, _size: usize, _align: usize) {
    let _ = arena;
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_arena_generation(arena: *mut RnxArena) -> u32 {
    if arena.is_null() {
        return 0;
    }
    unsafe { (*arena).generation() }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_arena_track(arena: *mut RnxArena, ptr: *mut u8) {
    if !arena.is_null() {
        unsafe { (*arena).track(ptr) };
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_arena_pop_tracked(arena: *mut RnxArena) -> *mut u8 {
    if arena.is_null() {
        return core::ptr::null_mut();
    }
    unsafe { (*arena).pop_tracked() }.unwrap_or_else(core::ptr::null_mut)
}

#[cfg(not(feature = "freestanding"))]
static GLOBAL_ARENA: Mutex<RnxArena> = Mutex::new(RnxArena::new_const(ARENA_DEFAULT_CHUNK));

#[cfg(not(feature = "freestanding"))]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_arena_alloc_fn(size: usize, align: usize) -> *mut u8 {
    match GLOBAL_ARENA.lock() {
        Ok(mut arena) => arena.alloc_raw(size, align),
        Err(poisoned) => poisoned.into_inner().alloc_raw(size, align),
    }
}

#[cfg(not(feature = "freestanding"))]
#[unsafe(no_mangle)]
pub extern "C" fn rnx_arena_free_fn(_ptr: *mut u8, _size: usize, _align: usize) {}

#[cfg(not(feature = "freestanding"))]
#[unsafe(no_mangle)]
pub extern "C" fn rnx_arena_global_reset() {
    match GLOBAL_ARENA.lock() {
        Ok(mut arena) => arena.reset(),
        Err(poisoned) => poisoned.into_inner().reset(),
    }
}

// Size-class freelist hook consumer. Routing depends only on the
// (size, align) pair both hook functions receive, so alloc and free agree
// on every thread and without reading block contents; set-once install
// before the first allocation (see rnx_set_allocator) means every block
// freed here was allocated here. Blocks are fungible within a class, so a
// free on any thread may land in that thread's cache; cache contents drain
// to the global lists in batches and at thread exit.

#[cfg(feature = "freestanding")]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_arena_alloc_fn(size: usize, align: usize) -> *mut u8 {
    match Layout::from_size_align(size.max(1), align) {
        Ok(layout) => super::freestanding_stub::bump::bump_alloc_layout(layout),
        Err(_) => core::ptr::null_mut(),
    }
}

#[cfg(feature = "freestanding")]
#[unsafe(no_mangle)]
pub extern "C" fn rnx_arena_free_fn(_ptr: *mut u8, _size: usize, _align: usize) {}

#[cfg(feature = "freestanding")]
#[unsafe(no_mangle)]
pub extern "C" fn rnx_arena_global_reset() {}

#[cfg(not(feature = "freestanding"))]
const FREELIST_MIN_CLASS: usize = 32;
#[cfg(not(feature = "freestanding"))]
const FREELIST_MAX_CLASS: usize = 16384;
#[cfg(not(feature = "freestanding"))]
const FREELIST_NUM_CLASSES: usize = 10;
#[cfg(not(feature = "freestanding"))]
const FREELIST_BATCH: usize = 32;
#[cfg(not(feature = "freestanding"))]
const FREELIST_HIGH_WATER_BYTES: usize = 64 * 1024;
#[cfg(not(feature = "freestanding"))]
const FREELIST_MAX_ALIGN: usize = 8;
#[cfg(not(feature = "freestanding"))]
const FREELIST_BLOCK_ALIGN: usize = 16;

#[cfg(not(feature = "freestanding"))]
fn freelist_class(size: usize, align: usize) -> Option<usize> {
    if align == 0 || !align.is_power_of_two() || align > FREELIST_MAX_ALIGN || size > FREELIST_MAX_CLASS {
        return None;
    }
    let mut span = FREELIST_MIN_CLASS;
    while span < size {
        span <<= 1;
    }
    Some(span.trailing_zeros() as usize - 5)
}

#[cfg(not(feature = "freestanding"))]
fn freelist_span(at: usize) -> usize {
    FREELIST_MIN_CLASS << at
}

#[cfg(not(feature = "freestanding"))]
pub(crate) fn freelist_span_for_size(size: usize) -> Option<usize> {
    if size == 0 || size > FREELIST_MAX_CLASS {
        return None;
    }
    let mut span = FREELIST_MIN_CLASS;
    while span < size {
        span <<= 1;
    }
    Some(span)
}

#[cfg(not(feature = "freestanding"))]
fn freelist_high_water(at: usize) -> usize {
    (FREELIST_HIGH_WATER_BYTES / freelist_span(at)).clamp(4, 128)
}

#[cfg(not(feature = "freestanding"))]
fn freelist_batch(at: usize) -> usize {
    freelist_high_water(at).min(FREELIST_BATCH)
}

#[cfg(not(feature = "freestanding"))]
fn freelist_system_alloc(size: usize, align: usize) -> *mut u8 {
    match Layout::from_size_align(size, align) {
        Ok(layout) => unsafe { alloc(layout) },
        Err(_) => core::ptr::null_mut(),
    }
}

#[cfg(not(feature = "freestanding"))]
fn freelist_system_free(ptr: *mut u8, size: usize, align: usize) {
    if let Ok(layout) = Layout::from_size_align(size, align) {
        unsafe { dealloc(ptr, layout) };
    }
}

#[cfg(not(feature = "freestanding"))]
unsafe fn freelist_next(ptr: *mut u8) -> *mut u8 {
    unsafe { (ptr as *const usize).read_unaligned() as *mut u8 }
}

#[cfg(not(feature = "freestanding"))]
unsafe fn freelist_set_next(ptr: *mut u8, next: *mut u8) {
    unsafe { (ptr as *mut usize).write_unaligned(next as usize) };
}

#[cfg(not(feature = "freestanding"))]
struct FreelistClass {
    head: usize,
    len: usize,
}

#[cfg(not(feature = "freestanding"))]
impl FreelistClass {
    const fn new() -> Self {
        Self { head: 0, len: 0 }
    }
}

#[cfg(not(feature = "freestanding"))]
static FREELIST_GLOBAL: [Mutex<FreelistClass>; FREELIST_NUM_CLASSES] =
    [const { Mutex::new(FreelistClass::new()) }; FREELIST_NUM_CLASSES];

#[cfg(not(feature = "freestanding"))]
fn freelist_global_lock(at: usize) -> std::sync::MutexGuard<'static, FreelistClass> {
    match FREELIST_GLOBAL[at].lock() {
        Ok(found) => found,
        Err(poisoned) => poisoned.into_inner(),
    }
}

#[cfg(not(feature = "freestanding"))]
unsafe fn freelist_tail(head: *mut u8) -> *mut u8 {
    let mut tail = head;
    if tail.is_null() {
        return tail;
    }
    loop {
        let next = unsafe { freelist_next(tail) };
        if next.is_null() {
            break;
        }
        tail = next;
    }
    tail
}

#[cfg(not(feature = "freestanding"))]
fn freelist_global_splice(at: usize, head: *mut u8, tail: *mut u8, count: usize) {
    if head.is_null() || count == 0 {
        return;
    }
    let mut global = freelist_global_lock(at);
    unsafe { freelist_set_next(tail, global.head as *mut u8) };
    global.head = head as usize;
    global.len += count;
}

#[cfg(not(feature = "freestanding"))]
fn freelist_global_take(at: usize, want: usize) -> (*mut u8, *mut u8, usize) {
    let mut global = freelist_global_lock(at);
    let head = global.head as *mut u8;
    if head.is_null() {
        return (head, head, 0);
    }
    let mut count = 0usize;
    let mut last = head;
    let mut cur = head;
    while !cur.is_null() && count < want {
        last = cur;
        count += 1;
        cur = unsafe { freelist_next(cur) };
    }
    unsafe { freelist_set_next(last, core::ptr::null_mut()) };
    global.head = cur as usize;
    global.len -= count;
    (head, last, count)
}

#[cfg(not(feature = "freestanding"))]
struct FreelistCache {
    heads: [*mut u8; FREELIST_NUM_CLASSES],
    counts: [usize; FREELIST_NUM_CLASSES],
    live_pending: i64,
}

#[cfg(not(feature = "freestanding"))]
impl FreelistCache {
    const fn new() -> Self {
        Self {
            heads: [core::ptr::null_mut(); FREELIST_NUM_CLASSES],
            counts: [0; FREELIST_NUM_CLASSES],
            live_pending: 0,
        }
    }

    unsafe fn pop(&mut self, at: usize) -> *mut u8 {
        let head = self.heads[at];
        if !head.is_null() {
            self.heads[at] = unsafe { freelist_next(head) };
            self.counts[at] -= 1;
        }
        head
    }

    unsafe fn push(&mut self, at: usize, ptr: *mut u8) {
        unsafe { freelist_set_next(ptr, self.heads[at]) };
        self.heads[at] = ptr;
        self.counts[at] += 1;
    }

    fn take_all(&mut self, at: usize) -> (*mut u8, *mut u8, usize) {
        let head = core::mem::replace(&mut self.heads[at], core::ptr::null_mut());
        let count = core::mem::replace(&mut self.counts[at], 0);
        let tail = if head.is_null() {
            head
        } else {
            unsafe { freelist_tail(head) }
        };
        (head, tail, count)
    }

    fn take_some(&mut self, at: usize, want: usize) -> (*mut u8, *mut u8, usize) {
        let head = self.heads[at];
        let mut tail = head;
        for _ in 1..want {
            tail = unsafe { freelist_next(tail) };
        }
        let rest = unsafe { freelist_next(tail) };
        unsafe { freelist_set_next(tail, core::ptr::null_mut()) };
        self.heads[at] = rest;
        self.counts[at] -= want;
        (head, tail, want)
    }
}

#[cfg(not(feature = "freestanding"))]
impl Drop for FreelistCache {
    fn drop(&mut self) {
        if self.live_pending != 0 {
            LIVE_ALLOCS.fetch_add(self.live_pending, Ordering::Relaxed);
            self.live_pending = 0;
        }
        for at in 0..FREELIST_NUM_CLASSES {
            let (head, tail, count) = self.take_all(at);
            freelist_global_splice(at, head, tail, count);
        }
    }
}

#[cfg(not(feature = "freestanding"))]
thread_local! {
    static FREELIST_TLS: std::cell::UnsafeCell<FreelistCache> =
        const { std::cell::UnsafeCell::new(FreelistCache::new()) };
}

#[cfg(not(feature = "freestanding"))]
fn with_freelist_cache<R>(f: impl FnOnce(&mut FreelistCache) -> R) -> Result<R, std::thread::AccessError> {
    FREELIST_TLS.try_with(|cache| f(unsafe { &mut *cache.get() }))
}

#[cfg(not(feature = "freestanding"))]
thread_local! {
    static TLS_SLOTS: std::cell::RefCell<HashMap<i64, i64>> =
        std::cell::RefCell::new(HashMap::new());
}

#[cfg(feature = "freestanding")]
static TLS_SLOTS_FS: SpinMutex<BTreeMap<i64, i64>> = SpinMutex::new(BTreeMap::new());

#[unsafe(no_mangle)]
pub unsafe extern "C" fn __rnx_tls_load(slot: i64) -> i64 {
    #[cfg(not(feature = "freestanding"))]
    {
        if slot < 0 {
            return 0;
        }
        TLS_SLOTS
            .try_with(|slots| slots.borrow().get(&slot).copied().unwrap_or(0))
            .unwrap_or(0)
    }
    #[cfg(feature = "freestanding")]
    {
        if slot < 0 {
            return 0;
        }
        TLS_SLOTS_FS.with(|slots| slots.get(&slot).copied().unwrap_or(0))
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn __rnx_tls_store(slot: i64, value: i64) {
    #[cfg(not(feature = "freestanding"))]
    {
        if slot >= 0 {
            let _ = TLS_SLOTS.try_with(|slots| {
                slots.borrow_mut().insert(slot, value);
            });
        }
    }
    #[cfg(feature = "freestanding")]
    {
        if slot >= 0 {
            TLS_SLOTS_FS.with_mut(|slots| {
                slots.insert(slot, value);
            });
        }
    }
}

#[cfg(not(feature = "freestanding"))]
fn freelist_refill_chain(at: usize) -> (*mut u8, *mut u8, usize) {
    let span = freelist_span(at);
    let mut head = core::ptr::null_mut();
    let mut tail = head;
    let mut count = 0usize;
    for _ in 0..freelist_batch(at) {
        let ptr = freelist_system_alloc(span, FREELIST_BLOCK_ALIGN);
        if ptr.is_null() {
            break;
        }
        unsafe { freelist_set_next(ptr, head) };
        head = ptr;
        if count == 0 {
            tail = ptr;
        }
        count += 1;
    }
    (head, tail, count)
}

#[cfg(not(feature = "freestanding"))]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_freelist_alloc_fn(size: usize, align: usize) -> *mut u8 {
    let Some(at) = freelist_class(size, align) else {
        return freelist_system_alloc(size, align);
    };
    match with_freelist_cache(|cache| unsafe { cache.pop(at) }) {
        Ok(ptr) if !ptr.is_null() => ptr,
        Ok(_) => {
            let batch = freelist_batch(at);
            let (head, tail, count) = {
                let (found, found_tail, taken) = freelist_global_take(at, batch);
                if taken == 0 {
                    freelist_refill_chain(at)
                } else {
                    (found, found_tail, taken)
                }
            };
            if count == 0 {
                return core::ptr::null_mut();
            }
            match with_freelist_cache(|cache| {
                cache.heads[at] = head;
                cache.counts[at] = count;
                unsafe { cache.pop(at) }
            }) {
                Ok(ptr) => ptr,
                Err(_) => {
                    let rest = unsafe { freelist_next(head) };
                    if count > 1 {
                        freelist_global_splice(at, rest, tail, count - 1);
                    }
                    head
                }
            }
        }
        Err(_) => {
            let (head, _tail, taken) = freelist_global_take(at, 1);
            if taken > 0 {
                head
            } else {
                freelist_system_alloc(freelist_span(at), FREELIST_BLOCK_ALIGN)
            }
        }
    }
}

#[cfg(not(feature = "freestanding"))]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_freelist_free_fn(ptr: *mut u8, size: usize, align: usize) {
    if ptr.is_null() {
        return;
    }
    let Some(at) = freelist_class(size, align) else {
        freelist_system_free(ptr, size, align);
        return;
    };
    let drained = with_freelist_cache(|cache| {
        unsafe { cache.push(at, ptr) };
        if cache.counts[at] > freelist_high_water(at) {
            Some(cache.take_some(at, cache.counts[at] / 2))
        } else {
            None
        }
    });
    match drained {
        Ok(Some((head, tail, count))) => freelist_global_splice(at, head, tail, count),
        Ok(None) => {}
        Err(_) => {
            unsafe { freelist_set_next(ptr, core::ptr::null_mut()) };
            freelist_global_splice(at, ptr, ptr, 1);
        }
    }
}

#[cfg(not(feature = "freestanding"))]
#[unsafe(no_mangle)]
pub extern "C" fn rnx_freelist_global_reset() {
    let mut heads = [0usize; FREELIST_NUM_CLASSES];
    for at in 0..FREELIST_NUM_CLASSES {
        let mut global = freelist_global_lock(at);
        heads[at] = global.head;
        global.head = 0;
        global.len = 0;
    }
    for at in 0..FREELIST_NUM_CLASSES {
        let mut cur = heads[at] as *mut u8;
        while !cur.is_null() {
            let next = unsafe { freelist_next(cur) };
            freelist_system_free(cur, freelist_span(at), FREELIST_BLOCK_ALIGN);
            cur = next;
        }
    }
}

#[cfg(all(test, not(feature = "freestanding")))]
fn freelist_drain_tls_to_global_for_test() {
    let drained = with_freelist_cache(|cache| {
        let mut chains = [(core::ptr::null_mut(), core::ptr::null_mut(), 0usize); FREELIST_NUM_CLASSES];
        for at in 0..FREELIST_NUM_CLASSES {
            chains[at] = cache.take_all(at);
        }
        chains
    });
    if let Ok(chains) = drained {
        for (at, (head, tail, count)) in chains.into_iter().enumerate() {
            freelist_global_splice(at, head, tail, count);
        }
    }
}

#[cfg(all(test, not(feature = "freestanding")))]
pub(crate) fn reset_freelist_for_test() {
    freelist_drain_tls_to_global_for_test();
    rnx_freelist_global_reset();
}

#[cfg(all(test, not(feature = "freestanding")))]
fn freelist_global_len(at: usize) -> usize {
    freelist_global_lock(at).len
}

#[cfg(all(test, not(feature = "freestanding")))]
fn freelist_tls_len(at: usize) -> usize {
    with_freelist_cache(|cache| cache.counts[at]).unwrap_or(0)
}

#[cfg(all(test, not(feature = "freestanding")))]
fn freelist_cached_total() -> usize {
    let mut global_total = 0usize;
    for at in 0..FREELIST_NUM_CLASSES {
        global_total += freelist_global_lock(at).len;
    }
    let tls_total = with_freelist_cache(|cache| cache.counts.iter().sum()).unwrap_or(0);
    global_total + tls_total
}


#[cfg(feature = "freestanding")]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_freelist_alloc_fn(size: usize, align: usize) -> *mut u8 {
    match Layout::from_size_align(size.max(1), align) {
        Ok(layout) => super::freestanding_stub::bump::bump_alloc_layout(layout),
        Err(_) => core::ptr::null_mut(),
    }
}

#[cfg(feature = "freestanding")]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_freelist_free_fn(_ptr: *mut u8, _size: usize, _align: usize) {}

#[cfg(feature = "freestanding")]
#[unsafe(no_mangle)]
pub extern "C" fn rnx_freelist_global_reset() {}

#[cfg(not(feature = "freestanding"))]
pub(crate) static LIVE_ALLOCS: std::sync::atomic::AtomicI64 = std::sync::atomic::AtomicI64::new(0);


#[cfg(feature = "freestanding")]
pub(crate) static LIVE_ALLOCS: AtomicUsize = AtomicUsize::new(0);

#[cfg(not(feature = "freestanding"))]
const LIVE_FLUSH_AT: i64 = 256;

#[cfg(not(feature = "freestanding"))]
fn live_add(delta: i64) {
    let affected = with_freelist_cache(|cache| {
        cache.live_pending += delta;
        if cache.live_pending >= LIVE_FLUSH_AT || cache.live_pending <= -LIVE_FLUSH_AT {
            LIVE_ALLOCS.fetch_add(cache.live_pending, Ordering::Relaxed);
            cache.live_pending = 0;
        }
    });
    if affected.is_err() {
        LIVE_ALLOCS.fetch_add(delta, Ordering::Relaxed);
    }
}

#[cfg(not(feature = "freestanding"))]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_debug_live_count() -> i64 {
    let mut total = LIVE_ALLOCS.load(Ordering::SeqCst);
    let _ = with_freelist_cache(|cache| {
        total += cache.live_pending;
    });
    total
}


#[cfg(feature = "freestanding")]
fn live_add(delta: i64) {
    LIVE_ALLOCS.fetch_add(delta as usize, Ordering::Relaxed);
}

#[cfg(feature = "freestanding")]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_debug_live_count() -> i64 {
    LIVE_ALLOCS.load(Ordering::SeqCst) as isize as i64
}

pub(crate) fn ref_count(ptr: *mut u8) -> &'static AtomicU32 {
    debug_assert_eq!(ptr as usize % 8, 0);
    unsafe { &*(ptr as *const AtomicU32) }
}

#[cfg(test)]
pub(crate) fn live_count(ptr: *mut u8) -> u32 {
    ref_count(ptr).load(Ordering::Relaxed)
}

pub(crate) fn retain_count(ptr: *mut u8) {
    let cell = ref_count(ptr);
    if cell.load(Ordering::Relaxed) == IMMORTAL {
        return;
    }
    cell.fetch_add(1, Ordering::Relaxed);
}

fn release_zero_panic() -> ! {
    unsafe {
        rnx_panic(
            b"rnx_release on zero count\0".as_ptr(),
            "rnx_release on zero count".len(),
        );
    }
}

pub(crate) fn release_count(ptr: *mut u8) -> bool {
    let cell = ref_count(ptr);
    if cell.load(Ordering::Relaxed) == IMMORTAL {
        return false;
    }
    let prev = cell.fetch_sub(1, Ordering::Release);
    if prev == 0 {
        release_zero_panic();
    }
    if prev == 1 {
        core::sync::atomic::fence(Ordering::Acquire);
        return true;
    }
    false
}

pub(crate) fn retain_count_local(ptr: *mut u8) {
    let cell = ptr as *mut u32;
    let count = unsafe { cell.read_unaligned() };
    if count == IMMORTAL {
        return;
    }
    unsafe { cell.write_unaligned(count.wrapping_add(1)) };
}

pub(crate) fn plain_release_step(count: u32) -> (u32, bool) {
    if count == IMMORTAL {
        return (count, false);
    }
    (count.wrapping_sub(1), count == 1)
}

pub(crate) fn release_count_local(ptr: *mut u8) -> bool {
    let cell = ptr as *mut u32;
    let count = unsafe { cell.read_unaligned() };
    if count == IMMORTAL {
        return false;
    }
    if count == 0 {
        release_zero_panic();
    }
    let (next, destroy) = plain_release_step(count);
    unsafe { cell.write_unaligned(next) };
    destroy
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_retain(ptr: *mut u8) {
    if ptr.is_null() {
        return;
    }
retain_count(ptr);
}

unsafe fn destroy_released(
    ptr: *mut u8,
    instance_size: usize,
    dtor: Option<unsafe extern "C" fn(*mut u8)>,
) {
    if let Some(run) = dtor {
        unsafe { run(ptr) };
    }
    unsafe { rnx_free(ptr, instance_size) };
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
    if release_count(ptr) {
        unsafe { destroy_released(ptr, instance_size, dtor) };
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_retain_local(ptr: *mut u8) {
    if ptr.is_null() {
        return;
    }
    retain_count_local(ptr);
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_release_local(
    ptr: *mut u8,
    instance_size: usize,
    dtor: Option<unsafe extern "C" fn(*mut u8)>,
) {
    if ptr.is_null() {
        return;
    }
    if release_count_local(ptr) {
        unsafe { destroy_released(ptr, instance_size, dtor) };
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
    unsafe { core::slice::from_raw_parts(ptr.add(STR_HEADER), str_len(ptr)) }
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

#[cfg(feature = "freestanding")]
pub(crate) fn str_chars(ptr: *const u8) -> usize {
    if ptr.is_null() {
        return 0;
    }
    if str_ascii(ptr) {
        return str_len(ptr);
    }
    String::from_utf8_lossy(str_bytes(ptr)).chars().count()
}

#[cfg(not(feature = "freestanding"))]
pub(crate) fn str_chars(ptr: *const u8) -> usize {
    if ptr.is_null() {
        return 0;
    }
    if str_ascii(ptr) {
        return str_len(ptr);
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

#[cfg(all(not(target_arch = "wasm32"), not(feature = "freestanding")))]
pub(crate) fn libc_memcmp(a: *const u8, b: *const u8, n: usize) -> i32 {
    if n == 0 {
        return 0;
    }
    unsafe { libc::memcmp(a.cast::<libc::c_void>(), b.cast::<libc::c_void>(), n) as i32 }
}

#[cfg(any(target_arch = "wasm32", feature = "freestanding"))]
pub(crate) fn libc_memcmp(a: *const u8, b: *const u8, n: usize) -> i32 {
    let (x, y) = unsafe {
        (
            core::slice::from_raw_parts(a, n),
            core::slice::from_raw_parts(b, n),
        )
    };
    for i in 0..n {
        if x[i] != y[i] {
            return x[i] as i32 - y[i] as i32;
        }
    }
    0
}

#[cfg(feature = "freestanding")]
pub(crate) fn fmt_float_into(v: f64, out: &mut impl core::fmt::Write) {
    let _ = core::fmt::Write::write_fmt(out, format_args!("{v}"));
}

#[cfg(not(feature = "freestanding"))]
pub(crate) fn fmt_float_into(v: f64, out: &mut impl core::fmt::Write) {
    if v.fract() == 0.0 && v.is_finite() {
        let _ = core::fmt::Write::write_fmt(out, format_args!("{v:.1}"));
    } else {
        let _ = core::fmt::Write::write_fmt(out, format_args!("{v}"));
    }
}

pub fn fmt_float(v: f64) -> String {
    let mut s = String::new();
    fmt_float_into(v, &mut s);
    s
}

#[cfg(test)]
mod fmt_float_tests {
    use super::*;

    fn into_str(v: f64) -> String {
        let mut s = String::new();
        fmt_float_into(v, &mut s);
        s
    }

    #[test]
    fn fmt_float_into_matches_old_oracle() {
        for v in [
            0.0,
            -0.0,
            1.0,
            1.5,
            -2.25,
            1e20,
            5e-324,
            f64::INFINITY,
            f64::NEG_INFINITY,
            f64::NAN,
        ] {
            let oracle = if cfg!(feature = "freestanding") {
                format!("{v}")
            } else if v.fract() == 0.0 && v.is_finite() {
                format!("{v:.1}")
            } else {
                format!("{v}")
            };
            assert_eq!(into_str(v), oracle, "{v:?}");
            assert_eq!(fmt_float(v), oracle, "{v:?}");
        }
    }

    #[cfg(not(feature = "freestanding"))]
    #[test]
    fn fmt_float_edge_spellings() {
        assert_eq!(fmt_float(0.0), "0.0");
        assert_eq!(fmt_float(-0.0), "-0.0");
        assert_eq!(fmt_float(1.0), "1.0");
        assert_eq!(fmt_float(1.5), "1.5");
        assert_eq!(fmt_float(-2.25), "-2.25");
        assert_eq!(fmt_float(1e20), "100000000000000000000.0");
        assert_eq!(fmt_float(f64::INFINITY), "inf");
        assert_eq!(fmt_float(f64::NEG_INFINITY), "-inf");
        assert_eq!(fmt_float(f64::NAN), "NaN");
        assert!(fmt_float(5e-324).ends_with('5'));
        assert!(!fmt_float(5e-324).contains('e'));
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
        core::ptr::copy_nonoverlapping(text.as_ptr(), out.add(STR_HEADER), text.len());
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

// CPU feature bitmask. Indices are append-only and must match
// frontend::runtime::CPU_FEATURES exactly: the frontend resolves
// CPU.has("name") to an index at compile time and passes it to
// __rnx_cpu_has, so renumbering a bit would silently query the wrong
// feature. Bits 35..37 are reserved bundle placeholders; they are never
// set by a probe and have no name.
pub const FEAT_SSE: u32 = 0;
pub const FEAT_SSE2: u32 = 1;
pub const FEAT_SSE3: u32 = 2;
pub const FEAT_SSSE3: u32 = 3;
pub const FEAT_SSE41: u32 = 4;
pub const FEAT_SSE42: u32 = 5;
pub const FEAT_POPCNT: u32 = 6;
pub const FEAT_CMPXCHG16B: u32 = 7;
pub const FEAT_SAHF: u32 = 8;
pub const FEAT_AVX: u32 = 9;
pub const FEAT_AVX_OS: u32 = 10;
pub const FEAT_XSAVE_OS: u32 = 11;
pub const FEAT_FMA: u32 = 12;
pub const FEAT_F16C: u32 = 13;
pub const FEAT_MOVBE: u32 = 14;
pub const FEAT_LZCNT: u32 = 15;
pub const FEAT_BMI1: u32 = 16;
pub const FEAT_BMI2: u32 = 17;
pub const FEAT_AVX2: u32 = 18;
pub const FEAT_AVX512F: u32 = 19;
pub const FEAT_AVX512DQ: u32 = 20;
pub const FEAT_AVX512CD: u32 = 21;
pub const FEAT_AVX512BW: u32 = 22;
pub const FEAT_AVX512VL: u32 = 23;
pub const FEAT_AVX512_OS: u32 = 24;
pub const FEAT_AES: u32 = 25;
pub const FEAT_SHA: u32 = 26;
pub const FEAT_TSC: u32 = 27;
pub const FEAT_NEON: u32 = 28;
pub const FEAT_SVE: u32 = 29;
pub const FEAT_SVE2: u32 = 30;
pub const FEAT_FP: u32 = 31;
pub const FEAT_CRC: u32 = 32;
pub const FEAT_LSE: u32 = 33;
pub const FEAT_SME: u32 = 34;

pub const CPU_FEATURE_NAMES: &[&str] = &[
    "sse",
    "sse2",
    "sse3",
    "ssse3",
    "sse4.1",
    "sse4.2",
    "popcnt",
    "cmpxchg16b",
    "sahf",
    "avx",
    "avx-os",
    "xsave-os",
    "fma",
    "f16c",
    "movbe",
    "lzcnt",
    "bmi1",
    "bmi2",
    "avx2",
    "avx512f",
    "avx512dq",
    "avx512cd",
    "avx512bw",
    "avx512vl",
    "avx512-os",
    "aes",
    "sha",
    "tsc",
    "neon",
    "sve",
    "sve2",
    "fp",
    "crc",
    "lse",
    "sme",
];

const fn feat_bit(idx: u32) -> u64 {
    1u64 << idx
}

#[allow(dead_code)]
const RESERVED_BUNDLE_BIT_A: u32 = 35;
#[allow(dead_code)]
const RESERVED_BUNDLE_BIT_B: u32 = 36;
#[allow(dead_code)]
const RESERVED_BUNDLE_BIT_C: u32 = 37;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CpuBundle {
    pub name: &'static str,
    pub suffix: &'static str,
    pub required_mask: u64,
    pub target_cpu: Option<&'static str>,
    pub target_features: Option<&'static str>,
}

const X86_V2_REQUIRED: u64 = feat_bit(FEAT_SSE3)
    | feat_bit(FEAT_SSSE3)
    | feat_bit(FEAT_CMPXCHG16B)
    | feat_bit(FEAT_SSE41)
    | feat_bit(FEAT_SSE42)
    | feat_bit(FEAT_POPCNT)
    | feat_bit(FEAT_SAHF);
const X86_V3_REQUIRED: u64 = X86_V2_REQUIRED
    | feat_bit(FEAT_AVX_OS)
    | feat_bit(FEAT_AVX2)
    | feat_bit(FEAT_BMI1)
    | feat_bit(FEAT_BMI2)
    | feat_bit(FEAT_FMA)
    | feat_bit(FEAT_LZCNT)
    | feat_bit(FEAT_MOVBE)
    | feat_bit(FEAT_F16C);
const X86_V4_REQUIRED: u64 = X86_V3_REQUIRED
    | feat_bit(FEAT_AVX512_OS)
    | feat_bit(FEAT_AVX512F)
    | feat_bit(FEAT_AVX512DQ)
    | feat_bit(FEAT_AVX512CD)
    | feat_bit(FEAT_AVX512BW)
    | feat_bit(FEAT_AVX512VL);

pub const X86_CPU_BUNDLES: &[CpuBundle] = &[
    CpuBundle { name: "b0", suffix: ".b0", required_mask: 0, target_cpu: None, target_features: None },
    CpuBundle { name: "v2set", suffix: ".v2set", required_mask: X86_V2_REQUIRED, target_cpu: Some("x86-64-v2"), target_features: None },
    CpuBundle { name: "v3set", suffix: ".v3set", required_mask: X86_V3_REQUIRED, target_cpu: Some("x86-64-v3"), target_features: None },
    CpuBundle { name: "v4set", suffix: ".v4set", required_mask: X86_V4_REQUIRED, target_cpu: Some("x86-64-v4"), target_features: None },
];

pub const AARCH64_CPU_BUNDLES: &[CpuBundle] = &[
    CpuBundle { name: "base", suffix: ".base", required_mask: 0, target_cpu: None, target_features: None },
    CpuBundle { name: "sve", suffix: ".sve", required_mask: feat_bit(FEAT_SVE), target_cpu: None, target_features: Some("+sve") },
];

pub fn cpu_bundles_for_triple(triple: &str) -> &'static [CpuBundle] {
    if triple.starts_with("x86_64") {
        X86_CPU_BUNDLES
    } else if triple.starts_with("aarch64") {
        AARCH64_CPU_BUNDLES
    } else {
        &[]
    }
}

pub fn best_cpu_bundle<'a>(bundles: &'a [CpuBundle], mask: u64) -> Option<&'a CpuBundle> {
    bundles.iter().rev().find(|b| mask & b.required_mask == b.required_mask)
}

pub fn parse_cpu_features_pin(s: &str) -> Option<u64> {
    let t = s.trim();
    let hex = t.strip_prefix("0x").or_else(|| t.strip_prefix("0X")).unwrap_or(t);
    if hex.is_empty() {
        return None;
    }
    u64::from_str_radix(hex, 16).ok()
}

#[cfg(target_arch = "x86_64")]
fn probe_cpu_features() -> u64 {
    let mut mask: u64 = 0;
    let mut set = |idx: u32, on: bool| {
        if on {
            mask |= feat_bit(idx);
        }
    };
    let max_leaf = core::arch::x86_64::__cpuid(0).eax;
    if max_leaf < 1 {
        return 0;
    }
    let l1 = core::arch::x86_64::__cpuid(1);
    let ecx1 = l1.ecx;
    let edx1 = l1.edx;
    let has_ecx = |b: u32| ecx1 & (1 << b) != 0;
    set(FEAT_SSE, edx1 & (1 << 25) != 0);
    set(FEAT_SSE2, edx1 & (1 << 26) != 0);
    set(FEAT_TSC, edx1 & (1 << 4) != 0);
    set(FEAT_SSE3, has_ecx(0));
    set(FEAT_SSSE3, has_ecx(9));
    set(FEAT_CMPXCHG16B, has_ecx(13));
    set(FEAT_SSE41, has_ecx(19));
    set(FEAT_SSE42, has_ecx(20));
    set(FEAT_POPCNT, has_ecx(23));
    set(FEAT_FMA, has_ecx(12));
    let avx_hw = has_ecx(28);
    let osxsave = has_ecx(27);
    let xsave = has_ecx(26);
    set(FEAT_AVX, avx_hw);
    set(FEAT_XSAVE_OS, osxsave && xsave);
    set(FEAT_AES, has_ecx(25));
    let xcr0: u64 = if avx_hw && osxsave && xsave {
        unsafe { core::arch::x86_64::_xgetbv(0) }
    } else {
        0
    };
    set(FEAT_AVX_OS, xcr0 & 0x6 == 0x6);
    set(FEAT_AVX512_OS, xcr0 & 0xe0 == 0xe0);
    if max_leaf >= 7 {
        let l7 = core::arch::x86_64::__cpuid_count(7, 0);
        set(FEAT_AVX2, l7.ebx & (1 << 5) != 0);
        set(FEAT_BMI1, l7.ebx & (1 << 3) != 0);
        set(FEAT_BMI2, l7.ebx & (1 << 8) != 0);
        set(FEAT_AVX512F, l7.ebx & (1 << 16) != 0);
        set(FEAT_AVX512DQ, l7.ebx & (1 << 17) != 0);
        set(FEAT_AVX512CD, l7.ebx & (1 << 28) != 0);
        set(FEAT_AVX512BW, l7.ebx & (1 << 30) != 0);
        set(FEAT_AVX512VL, l7.ebx & (1u32 << 31) != 0);
        set(FEAT_SHA, l7.ebx & (1 << 29) != 0);
    }
    let ext = core::arch::x86_64::__cpuid(0x8000_0000);
    if ext.eax >= 0x8000_0001 {
        let e = core::arch::x86_64::__cpuid(0x8000_0001);
        set(FEAT_SAHF, e.edx & (1 << 29) != 0);
        set(FEAT_LZCNT, e.ecx & (1 << 5) != 0);
    }
    set(FEAT_MOVBE, has_ecx(22));
    set(FEAT_F16C, has_ecx(29));
    mask
}

#[cfg(all(target_arch = "aarch64", not(feature = "freestanding")))]
fn probe_cpu_features() -> u64 {
    let mut mask: u64 = 0;
    if std::arch::is_aarch64_feature_detected!("neon") {
        mask |= feat_bit(FEAT_NEON);
    }
    if std::arch::is_aarch64_feature_detected!("sve") {
        mask |= feat_bit(FEAT_SVE);
    }
    if std::arch::is_aarch64_feature_detected!("sve2") {
        mask |= feat_bit(FEAT_SVE2);
    }
    if std::arch::is_aarch64_feature_detected!("fp") {
        mask |= feat_bit(FEAT_FP);
    }
    if std::arch::is_aarch64_feature_detected!("crc") {
        mask |= feat_bit(FEAT_CRC);
    }
    if std::arch::is_aarch64_feature_detected!("lse") {
        mask |= feat_bit(FEAT_LSE);
    }
    mask
}

#[cfg(all(target_arch = "aarch64", feature = "freestanding"))]
fn probe_cpu_features() -> u64 {
    let pfr0: u64;
    unsafe {
        core::arch::asm!("mrs {}, ID_AA64PFR0_EL1", out(reg) pfr0, options(nomem, nostack, preserves_flags));
    }
    if (pfr0 >> 32) & 0xf != 0 {
        feat_bit(FEAT_SVE)
    } else {
        0
    }
}

#[cfg(not(any(target_arch = "x86_64", target_arch = "aarch64")))]
fn probe_cpu_features() -> u64 {
    0
}

#[cfg(not(feature = "freestanding"))]
fn detect_cpu_features() -> u64 {
    if let Some(pin) = std::env::var_os("RNX_CPU_FEATURES") {
        if let Some(s) = pin.to_str() {
            if let Some(mask) = parse_cpu_features_pin(s) {
                return mask;
            }
        }
    }
    probe_cpu_features()
}

#[cfg(not(feature = "freestanding"))]
static CPU_FEATURES: std::sync::OnceLock<u64> = std::sync::OnceLock::new();

#[cfg(not(feature = "freestanding"))]
pub fn cpu_features() -> u64 {
    *CPU_FEATURES.get_or_init(detect_cpu_features)
}

#[cfg(feature = "freestanding")]
static CPU_FEATURES_FS: AtomicUsize = AtomicUsize::new(usize::MAX);

#[cfg(feature = "freestanding")]
pub fn cpu_features() -> u64 {
    loop {
        let cur = CPU_FEATURES_FS.load(Ordering::SeqCst);
        if cur != usize::MAX {
            return cur as u64;
        }
        let detected = probe_cpu_features() as usize;
        if CPU_FEATURES_FS
            .compare_exchange(cur, detected, Ordering::SeqCst, Ordering::SeqCst)
            .is_ok()
        {
            return detected as u64;
        }
    }
}

pub fn cpu_has(feature: i64) -> i64 {
    if !(0..64).contains(&feature) {
        return 0;
    }
    ((cpu_features() >> feature) & 1) as i64
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_cpu_features() -> u64 {
    cpu_features()
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_cpu_has(feature: i64) -> i64 {
    cpu_has(feature)
}

#[cfg(all(test, not(feature = "freestanding")))]
mod cpu_feature_tests {
    use super::*;

    #[test]
    fn best_bundle_from_empty_mask_is_baseline() {
        assert_eq!(best_cpu_bundle(X86_CPU_BUNDLES, 0).unwrap().name, "b0");
        assert_eq!(best_cpu_bundle(AARCH64_CPU_BUNDLES, 0).unwrap().name, "base");
    }

    #[test]
    fn best_bundle_from_full_mask_is_highest() {
        assert_eq!(best_cpu_bundle(X86_CPU_BUNDLES, u64::MAX).unwrap().name, "v4set");
        assert_eq!(best_cpu_bundle(AARCH64_CPU_BUNDLES, u64::MAX).unwrap().name, "sve");
    }

    #[test]
    fn v2set_requires_every_v2_bit() {
        let req = X86_CPU_BUNDLES[1].required_mask;
        assert_eq!(best_cpu_bundle(X86_CPU_BUNDLES, req).unwrap().name, "v2set");
        let mut bits = req;
        while bits != 0 {
            let b = bits.trailing_zeros();
            assert_eq!(best_cpu_bundle(X86_CPU_BUNDLES, req & !feat_bit(b)).unwrap().name, "b0", "clearing bit {b}");
            bits &= bits - 1;
        }
    }

    #[test]
    fn v3set_requires_every_extra_bit() {
        let req = X86_CPU_BUNDLES[2].required_mask;
        assert_eq!(best_cpu_bundle(X86_CPU_BUNDLES, req).unwrap().name, "v3set");
        let mut bits = req & !X86_CPU_BUNDLES[1].required_mask;
        while bits != 0 {
            let b = bits.trailing_zeros();
            assert_eq!(best_cpu_bundle(X86_CPU_BUNDLES, req & !feat_bit(b)).unwrap().name, "v2set", "clearing bit {b}");
            bits &= bits - 1;
        }
    }

    #[test]
    fn v4set_requires_every_extra_bit() {
        let req = X86_CPU_BUNDLES[3].required_mask;
        assert_eq!(best_cpu_bundle(X86_CPU_BUNDLES, req).unwrap().name, "v4set");
        let mut bits = req & !X86_CPU_BUNDLES[2].required_mask;
        while bits != 0 {
            let b = bits.trailing_zeros();
            assert_eq!(best_cpu_bundle(X86_CPU_BUNDLES, req & !feat_bit(b)).unwrap().name, "v3set", "clearing bit {b}");
            bits &= bits - 1;
        }
    }

    #[test]
    fn bundles_are_cumulative_and_triple_selected() {
        for w in X86_CPU_BUNDLES.windows(2) {
            assert_eq!(w[0].required_mask & w[1].required_mask, w[0].required_mask);
        }
        assert_eq!(cpu_bundles_for_triple("x86_64-unknown-linux-gnu").len(), 4);
        assert_eq!(cpu_bundles_for_triple("aarch64-unknown-linux-gnu").len(), 2);
        assert!(cpu_bundles_for_triple("riscv64gc-unknown-linux-gnu").is_empty());
        assert_eq!(AARCH64_CPU_BUNDLES[1].target_features, Some("+sve"));
    }

    #[test]
    fn pin_parses_hex_mask() {
        assert_eq!(parse_cpu_features_pin("0"), Some(0));
        assert_eq!(parse_cpu_features_pin("0xff"), Some(0xff));
        assert_eq!(parse_cpu_features_pin("FF"), Some(0xff));
        assert_eq!(parse_cpu_features_pin(" 0x10 "), Some(0x10));
        assert_eq!(parse_cpu_features_pin(""), None);
        assert_eq!(parse_cpu_features_pin("xyz"), None);
        assert_eq!(parse_cpu_features_pin("0x10000000000000000"), None);
    }

    #[test]
    fn feature_names_match_bit_indices() {
        assert_eq!(CPU_FEATURE_NAMES.len(), (FEAT_SME + 1) as usize);
        assert_eq!(CPU_FEATURE_NAMES[FEAT_SSE as usize], "sse");
        assert_eq!(CPU_FEATURE_NAMES[FEAT_SSE2 as usize], "sse2");
        assert_eq!(CPU_FEATURE_NAMES[FEAT_AVX2 as usize], "avx2");
        assert_eq!(CPU_FEATURE_NAMES[FEAT_SHA as usize], "sha");
        assert_eq!(CPU_FEATURE_NAMES[FEAT_SVE as usize], "sve");
        assert_eq!(CPU_FEATURE_NAMES[FEAT_NEON as usize], "neon");
    }

    #[test]
    fn cpu_has_rejects_out_of_range() {
        assert_eq!(cpu_has(-1), 0);
        assert_eq!(cpu_has(64), 0);
        assert_eq!(cpu_has(63), 0);
    }
}

#[cfg(all(test, not(feature = "freestanding")))]
mod allocator_tests {
    use super::*;

    static COUNT_ALLOCS: AtomicU64 = AtomicU64::new(0);
    static COUNT_FREES: AtomicU64 = AtomicU64::new(0);
    static COUNT_LAST_SIZE: AtomicU64 = AtomicU64::new(0);
    static COUNT_LAST_ALIGN: AtomicU64 = AtomicU64::new(0);
    static HOOK_TEST_LOCK: Mutex<()> = Mutex::new(());
    static FREELIST_TEST_LOCK: Mutex<()> = Mutex::new(());

    unsafe extern "C" fn counting_alloc(size: usize, align: usize) -> *mut u8 {
        COUNT_ALLOCS.fetch_add(1, Ordering::SeqCst);
        COUNT_LAST_SIZE.store(size as u64, Ordering::SeqCst);
        COUNT_LAST_ALIGN.store(align as u64, Ordering::SeqCst);
        match Layout::from_size_align(size, align) {
            Ok(layout) => unsafe { alloc(layout) },
            Err(_) => core::ptr::null_mut(),
        }
    }

    unsafe extern "C" fn counting_free(ptr: *mut u8, size: usize, align: usize) {
        COUNT_FREES.fetch_add(1, Ordering::SeqCst);
        if let Ok(layout) = Layout::from_size_align(size, align) {
            unsafe { dealloc(ptr, layout) };
        }
    }

    fn counts() -> (u64, u64) {
        (
            COUNT_ALLOCS.load(Ordering::SeqCst),
            COUNT_FREES.load(Ordering::SeqCst),
        )
    }

    #[test]
    fn install_decision_matrix() {
        use AllocatorInstallError::*;
        assert!(install_decision(false, false, None, None).unwrap().is_none());
        let hook = install_decision(false, false, Some(counting_alloc), Some(counting_free))
            .unwrap()
            .unwrap();
        assert_eq!(hook.alloc as *const () as usize, counting_alloc as *const () as usize);
        assert_eq!(
            install_decision(false, true, Some(counting_alloc), Some(counting_free)).err(),
            Some(TooLateAfterFirstAlloc)
        );
        assert_eq!(
            install_decision(true, false, Some(counting_alloc), Some(counting_free)).err(),
            Some(AlreadyInstalled)
        );
        assert_eq!(
            install_decision(true, false, None, None).err(),
            Some(AlreadyInstalled)
        );
        assert_eq!(
            install_decision(false, false, Some(counting_alloc), None).err(),
            Some(IncompletePair)
        );
        assert_eq!(
            install_decision(false, false, None, Some(counting_free)).err(),
            Some(IncompletePair)
        );
    }

    #[test]
    fn dispatch_routes_through_hook_pair() {
        let hook = AllocatorHook {
            alloc: counting_alloc,
            free: counting_free,
        };
        let (allocs_before, frees_before) = counts();
        unsafe {
            let layout = Layout::from_size_align(72, 32).unwrap();
            let raw = alloc_dispatch(Some(&hook), layout);
            assert!(!raw.is_null());
            assert_eq!(raw as usize % 32, 0);
            assert_eq!(COUNT_LAST_SIZE.load(Ordering::SeqCst), 72);
            assert_eq!(COUNT_LAST_ALIGN.load(Ordering::SeqCst), 32);
            core::ptr::write_bytes(raw, 0x5A, 72);
            assert!(free_dispatch(Some(&hook), raw, 72, 32));
        }
        assert_eq!(counts(), (allocs_before + 1, frees_before + 1));
    }

    #[test]
    fn dispatch_none_uses_default_path() {
        unsafe {
            let layout = Layout::from_size_align(40, 16).unwrap();
            let raw = alloc_dispatch(None, layout);
            assert!(!raw.is_null());
            assert!(free_dispatch(None, raw, 40, 16));
        }
    }

    #[test]
    fn global_hook_installs_once_and_counts_live() {
        let _guard = HOOK_TEST_LOCK.lock().unwrap();
        reset_allocator_for_test();
        assert_eq!(
            install_allocator_global(Some(counting_alloc), None).err(),
            Some(AllocatorInstallError::IncompletePair)
        );
        install_allocator_global(Some(counting_alloc), Some(counting_free)).unwrap();
        assert_eq!(
            install_allocator_global(Some(counting_alloc), Some(counting_free)).err(),
            Some(AllocatorInstallError::AlreadyInstalled)
        );
        assert_eq!(
            install_allocator_global(None, None).err(),
            Some(AllocatorInstallError::AlreadyInstalled)
        );
        let (allocs_before, frees_before) = counts();
        let live_before = unsafe { rnx_debug_live_count() };
        unsafe {
            let p = rnx_alloc(48, 8);
            assert!(!p.is_null());
            assert_eq!(read_header(p.sub(HDR_WORD_OFF)), (48, 8, false));
            assert_eq!(COUNT_LAST_SIZE.load(Ordering::SeqCst), 72);
            assert_eq!(COUNT_LAST_ALIGN.load(Ordering::SeqCst), 8);
            assert_eq!(rnx_debug_live_count(), live_before + 1);
            core::ptr::write_bytes(p, 0xAB, 48);
            rnx_free(p, 48);
            assert_eq!(rnx_debug_live_count(), live_before);
        }
        assert_eq!(counts(), (allocs_before + 1, frees_before + 1));
        reset_allocator_for_test();
    }

    #[test]
    fn plain_release_step_covers_immortal_one_and_underflow() {
        assert_eq!(plain_release_step(IMMORTAL), (IMMORTAL, false));
        assert_eq!(plain_release_step(1), (0, true));
        assert_eq!(plain_release_step(3), (2, false));
        assert_eq!(plain_release_step(0), (u32::MAX, false));
    }

    #[test]
    fn plain_retain_release_local_balance_and_immortal_noop() {
        unsafe {
            let p = rnx_alloc(16, 8);
            assert!(!p.is_null());
            (p as *mut u32).write_unaligned(1);
            rnx_retain_local(p);
            rnx_retain_local(p);
            assert_eq!((p as *const u32).read_unaligned(), 3);
            assert!(!release_count_local(p));
            assert_eq!((p as *const u32).read_unaligned(), 2);
            assert!(!release_count_local(p));
            assert_eq!((p as *const u32).read_unaligned(), 1);
            rnx_retain_local(core::ptr::null_mut());
            rnx_release_local(core::ptr::null_mut(), 16, None);
            (p as *mut u32).write_unaligned(IMMORTAL);
            retain_count_local(p);
            assert_eq!((p as *const u32).read_unaligned(), IMMORTAL);
            assert!(!release_count_local(p));
            assert_eq!((p as *const u32).read_unaligned(), IMMORTAL);
            (p as *mut u32).write_unaligned(1);
            let live_before = rnx_debug_live_count();
            rnx_release_local(p, 16, None);
            assert_eq!(rnx_debug_live_count(), live_before - 1);
        }
    }

    #[test]
    fn arena_bump_chunks_and_reset_rewinds_first_chunk() {
        unsafe {
            let arena = rnx_arena_new(1024);
            assert!(!arena.is_null());
            let a = rnx_arena_alloc(arena, 32, 8);
            assert!(!a.is_null());
            core::ptr::write_bytes(a, 0x11, 32);
            let b = rnx_arena_alloc(arena, 1000, 64);
            assert!(!b.is_null());
            assert_eq!(b as usize % 64, 0);
            core::ptr::write_bytes(b, 0x22, 1000);
            let big = rnx_arena_alloc(arena, 70_000, 8);
            assert!(!big.is_null());
            core::ptr::write_bytes(big, 0x33, 70_000);
            assert_eq!(core::ptr::read(a), 0x11);
            assert_eq!(core::ptr::read(b), 0x22);
            assert_eq!(core::ptr::read(big.add(69_999)), 0x33);
            rnx_arena_free(arena, b, 1000, 64);
            assert_eq!(core::ptr::read(b), 0x22);
            assert!(rnx_arena_alloc(arena, 8, 3).is_null());
            assert!(rnx_arena_alloc(arena, 8, 0).is_null());
            assert!(rnx_arena_alloc(core::ptr::null_mut(), 8, 8).is_null());
            rnx_arena_reset(arena);
            let again = rnx_arena_alloc(arena, 32, 8);
            assert_eq!(again, a);
            core::ptr::write_bytes(again, 0x44, 32);
            assert_eq!(core::ptr::read(again), 0x44);
            rnx_arena_destroy(arena);
            rnx_arena_destroy(core::ptr::null_mut());
            rnx_arena_reset(core::ptr::null_mut());
        }
    }

    #[test]
    fn arena_generation_and_tracked_log() {
        unsafe {
            let arena = rnx_arena_new(1024);
            assert!(!arena.is_null());
            assert_eq!(rnx_arena_generation(arena), 1);
            assert_eq!(rnx_arena_generation(core::ptr::null_mut()), 0);
            assert!(rnx_arena_pop_tracked(arena).is_null());
            assert!(rnx_arena_pop_tracked(core::ptr::null_mut()).is_null());
            let a = rnx_arena_alloc(arena, 32, 8);
            let b = rnx_arena_alloc(arena, 32, 8);
            assert!(!a.is_null() && !b.is_null());
            rnx_arena_track(core::ptr::null_mut(), a);
            rnx_arena_track(arena, a);
            rnx_arena_track(arena, b);
            assert_eq!(rnx_arena_pop_tracked(arena), b);
            assert_eq!(rnx_arena_pop_tracked(arena), a);
            assert!(rnx_arena_pop_tracked(arena).is_null());
            rnx_arena_track(arena, a);
            rnx_arena_reset(arena);
            assert_eq!(rnx_arena_generation(arena), 2);
            assert!(rnx_arena_pop_tracked(arena).is_null());
            let fresh = rnx_arena_new(1024);
            assert!(!fresh.is_null());
            rnx_arena_reset(fresh);
            assert_eq!(rnx_arena_generation(fresh), 2);
            rnx_arena_destroy(fresh);
            (*arena).generation = u32::MAX;
            rnx_arena_reset(arena);
            assert_eq!(rnx_arena_generation(arena), 1);
            (*arena).track(a);
            (*arena).track(b);
            assert_eq!((*arena).pop_tracked(), Some(b));
            assert_eq!((*arena).pop_tracked(), Some(a));
            assert_eq!((*arena).generation(), 1);
            rnx_arena_destroy(arena);
        }
    }

    #[test]
    fn arena_installed_as_hook_pairs_alloc_with_reset() {
        let _guard = HOOK_TEST_LOCK.lock().unwrap();
        reset_allocator_for_test();
        rnx_arena_global_reset();
        install_allocator_global(Some(rnx_arena_alloc_fn), Some(rnx_arena_free_fn)).unwrap();
        unsafe {
            let p = rnx_alloc(48, 8);
            assert!(!p.is_null());
            core::ptr::write_bytes(p, 0x77, 48);
            rnx_free(p, 48);
            assert_eq!(core::ptr::read(p), 0x77);
            rnx_arena_global_reset();
            let q = rnx_alloc(48, 8);
            assert_eq!(q, p);
            core::ptr::write_bytes(q, 0x88, 48);
            assert_eq!(core::ptr::read(q), 0x88);
            rnx_free(q, 48);
        }
        rnx_arena_global_reset();
        reset_allocator_for_test();
    }

    #[test]
    fn freelist_class_boundaries_and_align_routing() {
        assert_eq!(freelist_class(0, 8), Some(0));
        assert_eq!(freelist_class(32, 8), Some(0));
        assert_eq!(freelist_class(33, 8), Some(1));
        assert_eq!(freelist_class(4096, 8), Some(7));
        assert_eq!(freelist_class(4097, 8), Some(8));
        assert_eq!(freelist_class(16384, 8), Some(9));
        assert_eq!(freelist_class(16385, 8), None);
        assert_eq!(freelist_class(4096, 1), Some(7));
        assert_eq!(freelist_class(16, 16), None);
        assert_eq!(freelist_class(80, 32), None);
        assert_eq!(freelist_class(32, 0), None);
        assert_eq!(freelist_class(32, 3), None);
        assert_eq!(freelist_span(0), 32);
        assert_eq!(freelist_span(7), 4096);
        assert_eq!(freelist_span(9), 16384);
        assert_eq!(freelist_span_for_size(1), Some(32));
        assert_eq!(freelist_span_for_size(16384), Some(16384));
        assert_eq!(freelist_span_for_size(16385), None);
        assert_eq!(freelist_high_water(0), 128);
        assert_eq!(freelist_high_water(7), 16);
        assert_eq!(freelist_high_water(9), 4);
        assert_eq!(freelist_batch(9), 4);
    }

    #[test]
    fn freelist_direct_routing_and_reuse() {
        let _guard = FREELIST_TEST_LOCK.lock().unwrap();
        reset_freelist_for_test();
        unsafe {
            assert!(rnx_freelist_alloc_fn(64, 3).is_null());
            assert!(rnx_freelist_alloc_fn(64, 0).is_null());
            let aligned = rnx_freelist_alloc_fn(80, 16);
            assert!(!aligned.is_null());
            assert_eq!(aligned as usize % 16, 0);
            assert_eq!(freelist_cached_total(), 0);
            core::ptr::write_bytes(aligned, 0x16, 80);
            rnx_freelist_free_fn(aligned, 80, 16);
            assert_eq!(freelist_cached_total(), 0);
            let over = rnx_freelist_alloc_fn(4097, 8);
            assert!(!over.is_null());
            assert_eq!(freelist_tls_len(8), freelist_batch(8) - 1);
            core::ptr::write_bytes(over, 0x77, 4097);
            assert_eq!(core::ptr::read(over.add(4096)), 0x77);
            rnx_freelist_free_fn(over, 4097, 8);
            assert_eq!(freelist_tls_len(8), freelist_batch(8));
            assert_eq!(freelist_global_len(8), 0);
            let top = rnx_freelist_alloc_fn(4096, 8);
            assert!(!top.is_null());
            assert_eq!(top as usize % FREELIST_BLOCK_ALIGN, 0);
            assert_eq!(freelist_tls_len(7), freelist_batch(7) - 1);
            core::ptr::write_bytes(top, 0x40, 4096);
            rnx_freelist_free_fn(top, 4096, 8);
            assert_eq!(freelist_tls_len(7), freelist_batch(7));
            assert_eq!(freelist_global_len(7), 0);
            let top_again = rnx_freelist_alloc_fn(4096, 8);
            assert_eq!(top_again, top);
            rnx_freelist_free_fn(top_again, 4096, 8);
            let small = rnx_freelist_alloc_fn(32, 8);
            assert!(!small.is_null());
            rnx_freelist_free_fn(small, 32, 8);
            let smaller = rnx_freelist_alloc_fn(24, 8);
            assert_eq!(smaller, small);
            rnx_freelist_free_fn(smaller, 24, 8);
            let big = rnx_freelist_alloc_fn(16384, 8);
            assert!(!big.is_null());
            assert_eq!(big as usize % FREELIST_BLOCK_ALIGN, 0);
            assert_eq!(freelist_tls_len(9), freelist_batch(9) - 1);
            core::ptr::write_bytes(big, 0x99, 16384);
            assert_eq!(core::ptr::read(big.add(16383)), 0x99);
            rnx_freelist_free_fn(big, 16384, 8);
            assert_eq!(freelist_tls_len(9), freelist_batch(9));
            assert_eq!(freelist_global_len(9), 0);
        }
        reset_freelist_for_test();
        assert_eq!(freelist_cached_total(), 0);
    }

    #[test]
    fn freelist_overflow_drains_half_and_keeps_warm_cache() {
        let _guard = FREELIST_TEST_LOCK.lock().unwrap();
        reset_freelist_for_test();
        let mut held = Vec::new();
        for _ in 0..140 {
            let ptr = unsafe { rnx_freelist_alloc_fn(32, 8) };
            assert!(!ptr.is_null());
            held.push(ptr as usize);
        }
        assert_eq!(freelist_tls_len(0), 20);
        for addr in &held {
            unsafe { rnx_freelist_free_fn(*addr as *mut u8, 32, 8) };
        }
        assert_eq!(freelist_global_len(0), 64);
        assert_eq!(freelist_tls_len(0), 96);
        let again = unsafe { rnx_freelist_alloc_fn(32, 8) };
        assert_eq!(again as usize, *held.last().unwrap());
        assert_eq!(freelist_tls_len(0), 95);
        assert_eq!(freelist_global_len(0), 64);
        unsafe { rnx_freelist_free_fn(again, 32, 8) };
        reset_freelist_for_test();
        assert_eq!(freelist_cached_total(), 0);
    }

    #[test]
    fn freelist_installed_as_hook_pairs_oversize_and_overaligned() {
        let _hook_guard = HOOK_TEST_LOCK.lock().unwrap();
        let _guard = FREELIST_TEST_LOCK.lock().unwrap();
        reset_allocator_for_test();
        reset_freelist_for_test();
        install_allocator_global(Some(rnx_freelist_alloc_fn), Some(rnx_freelist_free_fn)).unwrap();
        let live_before = unsafe { rnx_debug_live_count() };
        unsafe {
            let small = rnx_alloc(48, 8);
            let over = rnx_alloc(5000, 8);
            let aligned = rnx_alloc(80, 32);
            assert!(!small.is_null() && !over.is_null() && !aligned.is_null());
            assert_eq!(aligned as usize % 32, 0);
            assert_eq!(read_header(small.sub(HDR_WORD_OFF)), (48, 8, false));
            core::ptr::write_bytes(small, 0x48, 48);
            core::ptr::write_bytes(over, 0x50, 5000);
            core::ptr::write_bytes(aligned, 0x32, 80);
            assert_eq!(core::ptr::read(over.add(4999)), 0x50);
            assert_eq!(rnx_debug_live_count(), live_before + 3);
            rnx_free(small, 48);
            rnx_free(over, 5000);
            rnx_free(aligned, 80);
            assert_eq!(rnx_debug_live_count(), live_before);
        }
        reset_allocator_for_test();
        reset_freelist_for_test();
    }

    #[test]
    fn freelist_cross_thread_free_reuses_on_freeing_thread() {
        let _guard = FREELIST_TEST_LOCK.lock().unwrap();
        reset_freelist_for_test();
        let handed_off = std::thread::spawn(|| unsafe {
            let ptr = rnx_freelist_alloc_fn(64, 8);
            assert!(!ptr.is_null());
            core::ptr::write(ptr, 0xA5);
            core::ptr::write(ptr.add(63), 0x5A);
            ptr as usize
        })
        .join()
        .unwrap();
        unsafe {
            let ptr = handed_off as *mut u8;
            assert_eq!(core::ptr::read(ptr), 0xA5);
            assert_eq!(core::ptr::read(ptr.add(63)), 0x5A);
            rnx_freelist_free_fn(ptr, 64, 8);
            assert_eq!(freelist_tls_len(1), 1);
            let reused = rnx_freelist_alloc_fn(64, 8);
            assert_eq!(reused, ptr);
            rnx_freelist_free_fn(reused, 64, 8);
        }
        reset_freelist_for_test();
        assert_eq!(freelist_cached_total(), 0);
    }

    #[test]
    fn freelist_thread_exit_drains_cache_to_global() {
        let _guard = FREELIST_TEST_LOCK.lock().unwrap();
        reset_freelist_for_test();
        let (first, second) = unsafe {
            let first = rnx_freelist_alloc_fn(128, 8);
            let second = rnx_freelist_alloc_fn(128, 8);
            assert!(!first.is_null() && !second.is_null());
            core::ptr::write(first, 0x11);
            core::ptr::write(second, 0x22);
            (first as usize, second as usize)
        };
        assert_eq!(freelist_global_len(2), 0);
        std::thread::spawn(move || unsafe {
            rnx_freelist_free_fn(first as *mut u8, 128, 8);
            rnx_freelist_free_fn(second as *mut u8, 128, 8);
        })
        .join()
        .unwrap();
        assert_eq!(freelist_global_len(2), 2);
        freelist_drain_tls_to_global_for_test();
        let mut reused = Vec::new();
        unsafe {
            for _ in 0..FREELIST_BATCH {
                let ptr = rnx_freelist_alloc_fn(128, 8);
                assert!(!ptr.is_null());
                reused.push(ptr as usize);
            }
        }
        assert!(reused.contains(&first));
        assert!(reused.contains(&second));
        for addr in reused {
            unsafe { rnx_freelist_free_fn(addr as *mut u8, 128, 8) };
        }
        reset_freelist_for_test();
        assert_eq!(freelist_cached_total(), 0);
    }

    #[test]
    fn freelist_churn_balance_and_retained_cache() {
        let _guard = FREELIST_TEST_LOCK.lock().unwrap();
        reset_freelist_for_test();
        let held: Vec<*mut u8> = (0..4)
            .map(|_| unsafe { rnx_freelist_alloc_fn(56, 8) })
            .collect();
        assert!(held.iter().all(|ptr| !ptr.is_null()));
        for held_ptr in &held {
            unsafe { core::ptr::write_bytes(*held_ptr, 0xEE, 56) };
        }
        for i in 0..10_000usize {
            unsafe {
                let ptr = rnx_freelist_alloc_fn(56, 8);
                assert!(!ptr.is_null());
                let want = (i % 251) as u8;
                core::ptr::write_bytes(ptr, want, 56);
                assert_eq!(core::ptr::read(ptr), want);
                assert_eq!(core::ptr::read(ptr.add(55)), want);
                rnx_freelist_free_fn(ptr, 56, 8);
            }
        }
        for held_ptr in &held {
            unsafe {
                assert_eq!(core::ptr::read(*held_ptr), 0xEE);
                assert_eq!(core::ptr::read(held_ptr.add(55)), 0xEE);
                rnx_freelist_free_fn(*held_ptr, 56, 8);
            }
        }
        assert_eq!(freelist_cached_total(), FREELIST_BATCH);
        reset_freelist_for_test();
        assert_eq!(freelist_cached_total(), 0);
    }

    #[test]
    fn oversize_request_fails_instead_of_truncating_header() {
        assert!(unsafe { rnx_alloc(1usize << 48, 8) }.is_null());
    }

    unsafe extern "C" fn failing_alloc(_size: usize, _align: usize) -> *mut u8 {
        core::ptr::null_mut()
    }

    #[test]
    fn inner_alloc_returns_null_on_dispatch_failure() {
        let _guard = HOOK_TEST_LOCK.lock().unwrap();
        reset_allocator_for_test();
        install_allocator_global(Some(failing_alloc), Some(counting_free)).unwrap();
        assert!(unsafe { rnx_alloc_inner(48, 8) }.is_null());
        assert!(unsafe { rnx_alloc(48, usize::MAX) }.is_null());
        reset_allocator_for_test();
    }

    #[cfg(not(feature = "freestanding"))]
    #[test]
    fn tls_slots_are_isolated_per_thread() {
        unsafe {
            __rnx_tls_store(910_001, 41);
            assert_eq!(__rnx_tls_load(910_001), 41);
            assert_eq!(__rnx_tls_load(910_002), 0);
            let child = std::thread::spawn(|| unsafe {
                assert_eq!(__rnx_tls_load(910_001), 0);
                __rnx_tls_store(910_001, 7);
                assert_eq!(__rnx_tls_load(910_001), 7);
            });
            child.join().unwrap();
            assert_eq!(__rnx_tls_load(910_001), 41);
            __rnx_tls_store(910_001, 0);
        }
    }
}

#[cfg(all(test, feature = "freestanding"))]
mod tls_freestanding_tests {
    use super::*;

    #[test]
    fn tls_slots_freestanding_keyed_beyond_slot_array() {
        unsafe {
            __rnx_tls_store(910_101, 0);
            assert_eq!(__rnx_tls_load(910_101), 0);
            __rnx_tls_store(910_101, 41);
            assert_eq!(__rnx_tls_load(910_101), 41);
            assert_eq!(__rnx_tls_load(910_102), 0);
            __rnx_tls_store(-1, 7);
            assert_eq!(__rnx_tls_load(-1), 0);
            __rnx_tls_store(910_101, 0);
        }
    }
}
