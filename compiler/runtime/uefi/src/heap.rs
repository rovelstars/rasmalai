//! Process-wide allocator and the object layout the compiler's generated
//! code relies on.
//!
//! Memory comes from page reservations obtained once with `AllocatePages`
//! (`EFI_LOADER_DATA`), not one firmware call per allocation. The first
//! reservation is 64 KiB; each further reservation doubles the previous one
//! up to 16 MiB, and a reservation that firmware refuses is retried at half
//! size down to the bytes the caller asked for. Requests over 16 MiB, and
//! requests with alignment over one page, fall back to a single
//! `AllocatePool` block each; if that fails too, allocation returns null
//! and callers such as `array_push` take the usual `fail` path. Small
//! requests (block span up to 4096) use segregated free lists by power-of-
//! two size class, carved a page at a time from the current reservation;
//! larger requests are carved from the reservation bump pointer and freed
//! blocks go to a large free list that is scanned, split when the tail is
//! worth keeping (>= 32 bytes, the minimum block), and reused. The unused
//! tail of an old reservation is pushed to the free lists when a new
//! reservation replaces it, so it is not lost.
//!
//! Every allocation carries a 16-byte header in front of the returned
//! pointer. The first header word stores the block base and the second
//! stores the block span plus flags (bit 63 marks an `AllocatePool`
//! fallback block, freed with `FreePool`). Storing the base keeps freeing
//! exact even when the body had to be aligned past the block base, and
//! storing the span matters because some callers free with a size of 0.
//!
//! After `ExitBootServices` the reservations already held keep working:
//! bump carving, the free lists, and the registries below need no firmware.
//! Growing a reservation (`AllocatePages`) and the `AllocatePool` fallback
//! do need boot services, so past that point allocation fails once the
//! held reservations are exhausted. The runtime never calls
//! `ExitBootServices` today, and neither do the console or RNG paths that
//! share the same constraint.
//!
//! Strings and arrays mirror the host runtime layout: a `u32` reference
//! count at offset 0, then the type fields documented at `STR_HEADER` and
//! `ARR_HEADER`. The generated code never reads those fields itself; every
//! access goes through a runtime call in this file. Matching the host layout
//! keeps the two runtimes comparable when a bug is hunted on both.

use crate::firmware;
use core::alloc::{GlobalAlloc, Layout};

pub const HEADER: usize = 16;
pub const STR_HEADER: usize = 32;
pub const ARR_HEADER: usize = 40;

pub const TAG_INT: u32 = 0;
pub const TAG_BOOL: u32 = 1;
pub const TAG_FLOAT: u32 = 2;
pub const TAG_STR: u32 = 3;

pub const ANY_BOX_MASK: u64 = 0b111;
pub const ANY_BOX_INT: u64 = 0b001;
pub const ANY_BOX_BOOL: u64 = 0b010;
pub const ANY_BOX_FLOAT: u64 = 0b011;
pub const ANY_BOX_STR: u64 = 0b100;
pub const ANY_BOX_SIZE: usize = 16;

pub const HEAP_ARRAY: u64 = 1;
pub const HEAP_STR: u64 = 2;
pub const HEAP_OBJ: u64 = 3;
pub const HEAP_ENUM: u64 = 4;

pub struct UefiAllocator;

unsafe impl GlobalAlloc for UefiAllocator {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        unsafe { rnx_alloc(layout.size(), layout.align()) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        unsafe { rnx_free(ptr, layout.size()) }
    }
}

#[global_allocator]
static ALLOCATOR: UefiAllocator = UefiAllocator;

const PAGE_SIZE: usize = 4096;
const MIN_BLOCK: usize = 32;
const MAX_SMALL_SPAN: usize = 4096;
const NUM_CLASSES: usize = 8;
const INITIAL_RESERVATION: usize = 64 * 1024;
const MAX_RESERVATION: usize = 16 * 1024 * 1024;
const POOL_FLAG: u64 = 1 << 63;
const SPAN_MASK: u64 = !POOL_FLAG;

static mut CUR_BASE: usize = 0;
static mut CUR_BUMP: usize = 0;
static mut CUR_END: usize = 0;
static mut NEXT_RESERVATION: usize = 0;
static mut CLASS_HEADS: [usize; NUM_CLASSES] = [0; NUM_CLASSES];
static mut LARGE_HEAD: usize = 0;

fn align_up(value: usize, align: usize) -> usize {
    value.wrapping_add(align - 1) & !(align - 1)
}

fn load_word(at: usize) -> usize {
    unsafe { (at as *const usize).read_unaligned() }
}

fn store_word(at: usize, value: usize) {
    unsafe { (at as *mut usize).write_unaligned(value) };
}

fn push_class(base: usize, span: usize) {
    let at = span.trailing_zeros() as usize - 5;
    let head = unsafe { CLASS_HEADS[at] };
    store_word(base, head);
    unsafe { CLASS_HEADS[at] = base };
}

fn push_large(base: usize, span: usize) {
    let head = unsafe { LARGE_HEAD };
    store_word(base, head);
    store_word(base + 8, span);
    unsafe { LARGE_HEAD = base };
}

fn push_free_block(base: usize, span: usize) {
    if span >= MIN_BLOCK && span <= MAX_SMALL_SPAN && span.is_power_of_two() {
        push_class(base, span);
    } else {
        push_large(base, span);
    }
}

fn pop_class(at: usize) -> Option<usize> {
    let head = unsafe { CLASS_HEADS[at] };
    if head == 0 {
        return None;
    }
    let next = load_word(head);
    unsafe { CLASS_HEADS[at] = next };
    Some(head)
}

fn class_span_for(needed: usize) -> usize {
    let mut span = MIN_BLOCK;
    while span < needed && span < MAX_SMALL_SPAN {
        span <<= 1;
    }
    span
}

fn finish_alloc(
    base: usize,
    span: usize,
    size: usize,
    align: usize,
    pool_block: bool,
) -> Option<*mut u8> {
    let start = align_up(base.checked_add(HEADER)?, align);
    let end = start.checked_add(size)?;
    if end > base.checked_add(span)? {
        return None;
    }
    let header = (start - HEADER) as *mut u64;
    let flags = if pool_block { POOL_FLAG } else { 0 };
    unsafe {
        header.write_unaligned(base as u64);
        header.add(1).write_unaligned(span as u64 | flags);
    }
    Some(start as *mut u8)
}

fn grow_segment(need: usize) -> bool {
    let min_bytes = align_up(need.max(INITIAL_RESERVATION), PAGE_SIZE);
    let previous = unsafe { NEXT_RESERVATION };
    let mut reservation = if previous == 0 {
        INITIAL_RESERVATION
    } else {
        previous.saturating_mul(2).min(MAX_RESERVATION)
    };
    if reservation < min_bytes {
        reservation = min_bytes;
    }
    loop {
        let base = firmware::allocate_pages(reservation / PAGE_SIZE);
        if !base.is_null() {
            let old_base = unsafe { CUR_BASE };
            if old_base != 0 {
                let bump = unsafe { CUR_BUMP };
                let end = unsafe { CUR_END };
                if end > bump && end - bump >= MIN_BLOCK {
                    push_free_block(bump, end - bump);
                }
            }
            let base_at = base as usize;
            unsafe {
                CUR_BASE = base_at;
                CUR_BUMP = base_at;
                CUR_END = base_at + reservation;
                NEXT_RESERVATION = reservation;
            }
            return true;
        }
        if reservation <= min_bytes {
            return false;
        }
        reservation = (reservation / 2).max(min_bytes);
    }
}

fn carve_slab(class_span: usize) -> Option<usize> {
    for _ in 0..2 {
        if unsafe { CUR_BASE } != 0 {
            let bump = unsafe { CUR_BUMP };
            let aligned = align_up(bump, class_span);
            let slab_end = aligned.checked_add(PAGE_SIZE)?;
            if slab_end <= unsafe { CUR_END } {
                if aligned > bump && aligned - bump >= MIN_BLOCK {
                    push_free_block(bump, aligned - bump);
                }
                unsafe { CUR_BUMP = slab_end };
                let mut at = aligned + class_span;
                while at < slab_end {
                    push_free_block(at, class_span);
                    at += class_span;
                }
                return Some(aligned);
            }
        }
        if !grow_segment(PAGE_SIZE) {
            return None;
        }
    }
    None
}

fn alloc_small(size: usize, align: usize, span: usize) -> Option<*mut u8> {
    let at = span.trailing_zeros() as usize - 5;
    if let Some(base) = pop_class(at) {
        if let Some(ptr) = finish_alloc(base, span, size, align, false) {
            return Some(ptr);
        }
        push_large(base, span);
    }
    let base = carve_slab(span)?;
    match finish_alloc(base, span, size, align, false) {
        Some(ptr) => Some(ptr),
        None => {
            push_large(base, span);
            None
        }
    }
}

fn take_large(size: usize, align: usize) -> Option<*mut u8> {
    let mut prev = 0usize;
    let mut cur = unsafe { LARGE_HEAD };
    while cur != 0 {
        let next = load_word(cur);
        let span = load_word(cur + 8);
        let start = align_up(cur.checked_add(HEADER)?, align);
        let fits = start
            .checked_add(size)
            .and_then(|end| cur.checked_add(span).map(|block_end| end <= block_end))
            .unwrap_or(false);
        if fits {
            let used = align_up(start.wrapping_add(size).wrapping_sub(cur), 8);
            if prev == 0 {
                unsafe { LARGE_HEAD = next };
            } else {
                store_word(prev, next);
            }
            let ptr = finish_alloc(cur, used, size, align, false)?;
            let remainder = span.wrapping_sub(used);
            if remainder >= MIN_BLOCK {
                push_free_block(cur + used, remainder);
            }
            return Some(ptr);
        }
        prev = cur;
        cur = next;
    }
    None
}

fn carve_large(size: usize, align: usize) -> Option<*mut u8> {
    for _ in 0..2 {
        if unsafe { CUR_BASE } != 0 {
            let bump = unsafe { CUR_BUMP };
            let start = align_up(bump.checked_add(HEADER)?, align);
            let end = start.checked_add(size)?;
            let span_end = align_up(end, 8);
            if span_end <= unsafe { CUR_END } {
                unsafe { CUR_BUMP = span_end };
                return finish_alloc(bump, span_end - bump, size, align, false);
            }
            if !grow_segment(span_end - bump) {
                return None;
            }
            continue;
        }
        let need = size.checked_add(HEADER)?.checked_add(align)?;
        if !grow_segment(need) {
            return None;
        }
    }
    None
}

fn alloc_pool_fallback(size: usize, align: usize) -> *mut u8 {
    let services = firmware::boot_services();
    if services.is_null() {
        return core::ptr::null_mut();
    }
    let Some(total) = size
        .checked_add(HEADER)
        .and_then(|value| value.checked_add(align))
    else {
        return core::ptr::null_mut();
    };
    if total >= 1 << 63 {
        return core::ptr::null_mut();
    }
    let mut raw: *mut u8 = core::ptr::null_mut();
    let status =
        unsafe { ((*services).allocate_pool)(firmware::EFI_LOADER_DATA, total, &mut raw) };
    if status != firmware::EFI_SUCCESS || raw.is_null() {
        return core::ptr::null_mut();
    }
    if (raw as usize) % 8 != 0 {
        unsafe { ((*services).free_pool)(raw) };
        return core::ptr::null_mut();
    }
    match finish_alloc(raw as usize, total, size, align, true) {
        Some(ptr) => ptr,
        None => {
            unsafe { ((*services).free_pool)(raw) };
            core::ptr::null_mut()
        }
    }
}

fn release_block(ptr: *mut u8) {
    if ptr.is_null() {
        return;
    }
    let header = unsafe { (ptr as *const u64).sub(2) };
    let base = unsafe { header.read_unaligned() } as usize;
    let word = unsafe { header.add(1).read_unaligned() };
    if base == 0 {
        return;
    }
    if word & POOL_FLAG != 0 {
        let services = firmware::boot_services();
        if services.is_null() {
            return;
        }
        unsafe { ((*services).free_pool)(base as *mut u8) };
        return;
    }
    let span = (word & SPAN_MASK) as usize;
    if span < MIN_BLOCK || span % 8 != 0 {
        return;
    }
    push_free_block(base, span);
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_alloc(size: usize, align: usize) -> *mut u8 {
    let align = if align < 8 { 8 } else { align };
    if !align.is_power_of_two() {
        return core::ptr::null_mut();
    }
    let Some(needed) = size.checked_add(HEADER.max(align)) else {
        return core::ptr::null_mut();
    };
    if align > PAGE_SIZE || needed > MAX_RESERVATION {
        return alloc_pool_fallback(size, align);
    }
    if needed <= MAX_SMALL_SPAN {
        let span = class_span_for(needed);
        return match alloc_small(size, align, span) {
            Some(ptr) => ptr,
            None => alloc_pool_fallback(size, align),
        };
    }
    match take_large(size, align).or_else(|| carve_large(size, align)) {
        Some(ptr) => ptr,
        None => alloc_pool_fallback(size, align),
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_free(ptr: *mut u8, _size: usize) {
    if ptr.is_null() {
        return;
    }
    forget_ptr(ptr as usize);
    release_block(ptr);
}

pub fn read_u64(ptr: *const u8, offset: usize) -> u64 {
    if ptr.is_null() {
        return 0;
    }
    unsafe { (ptr.add(offset) as *const u64).read_unaligned() }
}

pub fn write_u64(ptr: *mut u8, offset: usize, value: u64) {
    if ptr.is_null() {
        return;
    }
    unsafe { (ptr.add(offset) as *mut u64).write_unaligned(value) };
}

pub fn write_u32(ptr: *mut u8, offset: usize, value: u32) {
    if ptr.is_null() {
        return;
    }
    unsafe { (ptr.add(offset) as *mut u32).write_unaligned(value) };
}

pub fn str_len(ptr: *const u8) -> usize {
    read_u64(ptr, 16) as usize
}

pub fn str_bytes<'a>(ptr: *const u8) -> &'a [u8] {
    if ptr.is_null() {
        return b"";
    }
    let len = str_len(ptr);
    unsafe { core::slice::from_raw_parts(ptr.add(STR_HEADER), len) }
}

pub fn str_body_size(len: usize) -> usize {
    STR_HEADER + len + 1
}

pub fn str_alloc(len: usize) -> *mut u8 {
    let out = unsafe { rnx_alloc(str_body_size(len), 8) };
    if out.is_null() {
        return out;
    }
    write_u32(out, 0, 1);
    write_u32(out, 4, 0);
    write_u64(out, 8, 0);
    write_u64(out, 16, len as u64);
    write_u64(out, 24, 0);
    out
}

pub fn arr_len(ptr: *const u8) -> usize {
    read_u64(ptr, 16) as usize
}

pub fn arr_cap(ptr: *const u8) -> usize {
    read_u64(ptr, 24) as usize
}

pub fn arr_data(ptr: *const u8) -> *mut u8 {
    read_u64(ptr, 32) as *mut u8
}

pub fn arr_write(ptr: *mut u8, len: usize, cap: usize, data: *mut u8) {
    write_u64(ptr, 16, len as u64);
    write_u64(ptr, 24, cap as u64);
    write_u64(ptr, 32, data as u64);
}

pub fn ref_count_ptr(ptr: *mut u8) -> *mut u32 {
    ptr as *mut u32
}

pub fn retain(ptr: *mut u8) {
    if ptr.is_null() {
        return;
    }
    unsafe {
        let cell = ref_count_ptr(ptr);
        let count = cell.read_unaligned();
        if count == u32::MAX || count == 0 {
            return;
        }
        cell.write_unaligned(count + 1);
    }
}

pub fn release(ptr: *mut u8) -> bool {
    if ptr.is_null() {
        return false;
    }
    unsafe {
        let cell = ref_count_ptr(ptr);
        let count = cell.read_unaligned();
        if count == u32::MAX || count == 0 {
            return false;
        }
        cell.write_unaligned(count - 1);
        count == 1
    }
}

const SET_INITIAL_CAPACITY: usize = 256;

fn registry_hash(value: usize) -> usize {
    let mut x = ((value >> 4) as u64).wrapping_add(0x9E37_79B9_7F4A_7C15);
    x = (x ^ (x >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    x = (x ^ (x >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    (x ^ (x >> 31)) as usize
}

fn alloc_zeroed(bytes: usize) -> *mut u8 {
    let raw = unsafe { rnx_alloc(bytes, 8) };
    if raw.is_null() {
        return raw;
    }
    let mut i = 0;
    while i < bytes {
        unsafe { raw.add(i).write(0) };
        i += 1;
    }
    raw
}

struct PtrSet {
    slots: *mut usize,
    cap: usize,
    len: usize,
}

impl PtrSet {
    const fn new() -> PtrSet {
        PtrSet {
            slots: core::ptr::null_mut(),
            cap: 0,
            len: 0,
        }
    }

    fn slot(&self, at: usize) -> usize {
        unsafe { self.slots.add(at).read() }
    }

    fn put(&mut self, at: usize, value: usize) {
        unsafe { self.slots.add(at).write(value) };
    }

    fn insert_raw(&mut self, value: usize) {
        let mut at = registry_hash(value) & (self.cap - 1);
        loop {
            let slot = self.slot(at);
            if slot == 0 {
                self.put(at, value);
                self.len += 1;
                return;
            }
            if slot == value {
                return;
            }
            at = (at + 1) & (self.cap - 1);
        }
    }

    fn grow(&mut self, new_cap: usize) -> bool {
        let raw = alloc_zeroed(new_cap * core::mem::size_of::<usize>());
        if raw.is_null() {
            return false;
        }
        let mut grown = PtrSet {
            slots: raw as *mut usize,
            cap: new_cap,
            len: 0,
        };
        let mut i = 0;
        while i < self.cap {
            let value = self.slot(i);
            if value != 0 {
                grown.insert_raw(value);
            }
            i += 1;
        }
        let old = self.slots;
        *self = grown;
        if !old.is_null() {
            release_block(old as *mut u8);
        }
        true
    }

    fn ensure_room(&mut self) -> bool {
        if self.cap == 0 {
            return self.grow(SET_INITIAL_CAPACITY);
        }
        if (self.len + 1) * 2 > self.cap {
            return self.grow(self.cap * 2);
        }
        true
    }

    fn contains(&self, value: usize) -> bool {
        if value == 0 || self.cap == 0 {
            return false;
        }
        let mut at = registry_hash(value) & (self.cap - 1);
        loop {
            let slot = self.slot(at);
            if slot == 0 {
                return false;
            }
            if slot == value {
                return true;
            }
            at = (at + 1) & (self.cap - 1);
        }
    }

    fn insert(&mut self, value: usize) -> bool {
        if value == 0 {
            return false;
        }
        if self.contains(value) {
            return true;
        }
        if !self.ensure_room() {
            crate::fail("pointer registry out of memory");
        }
        self.insert_raw(value);
        self.contains(value)
    }

    fn remove(&mut self, value: usize) -> bool {
        if self.cap == 0 || value == 0 {
            return false;
        }
        let mask = self.cap - 1;
        let mut at = registry_hash(value) & mask;
        loop {
            let slot = self.slot(at);
            if slot == 0 {
                return false;
            }
            if slot == value {
                break;
            }
            at = (at + 1) & mask;
        }
        self.put(at, 0);
        self.len -= 1;
        let mut next = (at + 1) & mask;
        while self.slot(next) != 0 {
            let displaced = self.slot(next);
            self.put(next, 0);
            self.len -= 1;
            self.insert_raw(displaced);
            next = (next + 1) & mask;
        }
        true
    }
}

struct Boxes {
    set: PtrSet,
}

impl Boxes {
    const fn new() -> Boxes {
        Boxes {
            set: PtrSet::new(),
        }
    }
}

struct Kinds {
    entries: *mut (usize, u64),
    cap: usize,
    len: usize,
}

const KIND_ENTRY: usize = core::mem::size_of::<(usize, u64)>();

impl Kinds {
    const fn new() -> Kinds {
        Kinds {
            entries: core::ptr::null_mut(),
            cap: 0,
            len: 0,
        }
    }

    fn entry(&self, at: usize) -> (usize, u64) {
        unsafe { self.entries.add(at).read() }
    }

    fn find_slot(&self, ptr: usize) -> Option<usize> {
        if self.cap == 0 || ptr == 0 {
            return None;
        }
        let mask = self.cap - 1;
        let mut at = registry_hash(ptr) & mask;
        loop {
            let (key, _) = self.entry(at);
            if key == 0 {
                return None;
            }
            if key == ptr {
                return Some(at);
            }
            at = (at + 1) & mask;
        }
    }

    fn insert_raw(&mut self, ptr: usize, kind: u64) {
        let mut at = registry_hash(ptr) & (self.cap - 1);
        loop {
            let (key, _) = self.entry(at);
            if key == 0 {
                unsafe { self.entries.add(at).write((ptr, kind)) };
                self.len += 1;
                return;
            }
            if key == ptr {
                unsafe { self.entries.add(at).write((ptr, kind)) };
                return;
            }
            at = (at + 1) & (self.cap - 1);
        }
    }

    fn grow(&mut self, new_cap: usize) -> bool {
        let raw = alloc_zeroed(new_cap * KIND_ENTRY);
        if raw.is_null() {
            return false;
        }
        let mut grown = Kinds {
            entries: raw as *mut (usize, u64),
            cap: new_cap,
            len: 0,
        };
        let mut i = 0;
        while i < self.cap {
            let (key, kind) = self.entry(i);
            if key != 0 {
                grown.insert_raw(key, kind);
            }
            i += 1;
        }
        let old = self.entries;
        *self = grown;
        if !old.is_null() {
            release_block(old as *mut u8);
        }
        true
    }

    fn set(&mut self, ptr: usize, kind: u64) {
        if ptr == 0 {
            return;
        }
        if let Some(at) = self.find_slot(ptr) {
            unsafe { self.entries.add(at).write((ptr, kind)) };
            return;
        }
        let room = if self.cap == 0 {
            self.grow(SET_INITIAL_CAPACITY)
        } else if (self.len + 1) * 2 > self.cap {
            self.grow(self.cap * 2)
        } else {
            true
        };
        if !room {
            crate::fail("pointer registry out of memory");
        }
        self.insert_raw(ptr, kind);
    }

    fn remove(&mut self, ptr: usize) {
        if self.cap == 0 {
            return;
        }
        let Some(at) = self.find_slot(ptr) else {
            return;
        };
        unsafe { self.entries.add(at).write((0, 0)) };
        self.len -= 1;
        let mask = self.cap - 1;
        let mut next = (at + 1) & mask;
        while self.entry(next).0 != 0 {
            let (key, kind) = self.entry(next);
            unsafe { self.entries.add(next).write((0, 0)) };
            self.len -= 1;
            self.insert_raw(key, kind);
            next = (next + 1) & mask;
        }
    }

    fn kind(&self, ptr: usize) -> Option<u64> {
        self.find_slot(ptr).map(|at| self.entry(at).1)
    }
}

static mut BOXES: Boxes = Boxes::new();
static mut KINDS: Kinds = Kinds::new();

fn boxes() -> &'static mut Boxes {
    unsafe { &mut *core::ptr::addr_of_mut!(BOXES) }
}

fn kinds() -> &'static mut Kinds {
    unsafe { &mut *core::ptr::addr_of_mut!(KINDS) }
}

fn forget_ptr(ptr: usize) {
    boxes().set.remove(ptr);
    kinds().remove(ptr);
}

pub fn any_box_addr(any: u64) -> Option<usize> {
    if any & ANY_BOX_MASK == 0 {
        return None;
    }
    let addr = (any & !ANY_BOX_MASK) as usize;
    boxes().set.contains(addr).then_some(addr)
}

pub fn boxes_insert(addr: usize) -> bool {
    boxes().set.insert(addr)
}

pub fn boxes_forget(addr: usize) {
    boxes().set.remove(addr);
}

pub fn box_payload(addr: usize) -> u64 {
    read_u64(addr as *const u8, 8)
}

pub fn box_count(addr: usize) -> *mut u64 {
    addr as *mut u64
}

pub fn heap_kind(any: u64) -> Option<u64> {
    if any & ANY_BOX_MASK != 0 || any == 0 {
        return None;
    }
    kinds().kind(any as usize)
}

pub fn note_heap(ptr: *mut u8, kind: u64, aux1: u64, aux2: u64) {
    if ptr.is_null() || kind == 0 {
        return;
    }
    kinds().set(ptr as usize, kind);
    let _ = (aux1, aux2);
}

pub fn note_array_kind(ptr: *mut u8, kind: u64, aux: u64) {
    let _ = (ptr, kind, aux);
}

pub fn array_new(initial_cap: usize, elem_size: usize) -> *mut u8 {
    let out = unsafe { rnx_alloc(ARR_HEADER, 8) };
    if out.is_null() {
        return out;
    }
    write_u32(out, 0, 1);
    write_u32(out, 4, 0);
    write_u64(out, 8, 0);
    let data = if initial_cap > 0 && elem_size > 0 {
        unsafe { rnx_alloc(initial_cap.wrapping_mul(elem_size), 8) }
    } else {
        core::ptr::null_mut()
    };
    if initial_cap > 0 && elem_size > 0 && data.is_null() {
        unsafe { rnx_free(out, ARR_HEADER) };
        return core::ptr::null_mut();
    }
    arr_write(out, 0, initial_cap, data);
    out
}

pub fn array_push(arr: *mut u8, value: u64, elem_size: usize) {
    if arr.is_null() || elem_size == 0 {
        return;
    }
    let mut len = arr_len(arr);
    let mut cap = arr_cap(arr);
    let mut data = arr_data(arr);
    if len == cap {
        let next_cap = if cap == 0 { 4 } else { cap.wrapping_mul(2) };
        let bytes = next_cap.wrapping_mul(elem_size);
        let grown = unsafe { rnx_alloc(bytes, 8) };
        if grown.is_null() {
            crate::fail("array push out of memory");
        }
        if !data.is_null() && len > 0 {
            unsafe {
                core::ptr::copy_nonoverlapping(data, grown, len.wrapping_mul(elem_size));
                rnx_free(data, cap.wrapping_mul(elem_size));
            }
        }
        data = grown;
        cap = next_cap;
    }
    unsafe {
        let slot = data.add(len.wrapping_mul(elem_size));
        if elem_size == 8 {
            (slot as *mut u64).write_unaligned(value);
        } else {
            core::ptr::copy_nonoverlapping(
                &value as *const u64 as *const u8,
                slot,
                elem_size.min(8),
            );
        }
    }
    len += 1;
    arr_write(arr, len, cap, data);
}

pub fn array_get(arr: *const u8, index: usize, elem_size: usize) -> u64 {
    if arr.is_null() || index >= arr_len(arr) {
        crate::fail("index out of bounds");
    }
    let data = arr_data(arr);
    unsafe {
        let slot = data.add(index.wrapping_mul(elem_size));
        if elem_size == 8 {
            (slot as *const u64).read_unaligned()
        } else {
            let mut out = [0u8; 8];
            let n = elem_size.min(out.len());
            core::ptr::copy_nonoverlapping(slot, out.as_mut_ptr(), n);
            u64::from_le_bytes(out)
        }
    }
}

pub fn release_array(arr: *mut u8, elem_size: usize, dtor: Option<unsafe extern "C" fn(*mut u8)>) {
    if arr.is_null() {
        return;
    }
    if !release(arr) {
        return;
    }
    let len = arr_len(arr);
    let cap = arr_cap(arr);
    let data = arr_data(arr);
    if let Some(run) = dtor {
        for i in 0..len {
            unsafe {
                let slot = data.add(i.wrapping_mul(elem_size));
                run((slot as *const *mut u8).read_unaligned());
            }
        }
    }
    if !data.is_null() {
        unsafe { rnx_free(data, cap.wrapping_mul(elem_size)) };
    }
    unsafe { rnx_free(arr, ARR_HEADER) };
}

pub fn release_str(ptr: *mut u8) {
    if ptr.is_null() {
        return;
    }
    let len = str_len(ptr);
    if release(ptr) {
        unsafe { rnx_free(ptr, str_body_size(len)) };
    }
}
