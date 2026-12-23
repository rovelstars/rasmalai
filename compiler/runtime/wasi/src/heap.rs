//! Linear-memory allocator and the object layout generated code relies on.
//!
//! The module owns one linear memory. Static data ends at `__heap_base`,
//! which the linker resolves to the highest static address, and the arena
//! grows from there in 64 KiB pages. Every allocation carries a 16-byte
//! header in front of the returned pointer; the header stores the block it
//! came from, so a free returns the whole block to a first-fit list instead
//! of leaking it.
//!
//! Strings and arrays mirror the host runtime layout: a reference count at
//! offset 0, then the type fields documented at `STR_HEADER` and
//! `ARR_HEADER`. The generated code never reads those fields itself; every
//! access goes through a runtime call in this file, so one layout serves
//! every target.

use crate::wasi;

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
pub const HEAP_BOX: u64 = 5;

const PAGE_SIZE: usize = 65536;
const MIN_BLOCK: usize = 32;

unsafe extern "C" {
    static __heap_base: u8;
}

static mut HEAP_TOP: usize = 0;
static mut HEAP_BASE: usize = 0;
static mut FREE_HEAD: usize = 0;

const FREE_BIT: usize = 1;

fn write_footer(at: usize, total: usize) {
    unsafe { ((at + total - 8) as *mut usize).write_unaligned(total) }
}

fn unlink_free(target: usize) {
    let mut prev = 0usize;
    let mut cur = unsafe { FREE_HEAD };
    while cur != 0 {
        let next = block_next(cur);
        if cur == target {
            if prev == 0 {
                unsafe { FREE_HEAD = next };
            } else {
                unsafe { ((prev + 8) as *mut usize).write_unaligned(next) };
            }
            return;
        }
        prev = cur;
        cur = next;
    }
}

fn is_free_block(at: usize) -> bool {
    (unsafe { (at as *const usize).read_unaligned() } & FREE_BIT) != 0
}

fn align_up(value: usize, align: usize) -> usize {
    (value.wrapping_add(align - 1)) & !(align - 1)
}

fn memory_bytes() -> usize {
    core::arch::wasm32::memory_size(0).wrapping_mul(PAGE_SIZE)
}

fn grow_to(end: usize) -> bool {
    let have = memory_bytes();
    if end <= have {
        return true;
    }
    let pages = (end - have).div_ceil(PAGE_SIZE);
    core::arch::wasm32::memory_grow(0, pages) != usize::MAX
}

fn block_size(at: usize) -> usize {
    unsafe { (at as *const usize).read_unaligned() & !FREE_BIT }
}

fn block_next(at: usize) -> usize {
    unsafe { ((at + 8) as *const usize).read_unaligned() }
}

fn write_block(at: usize, size: usize, next: usize) {
    unsafe {
        (at as *mut usize).write_unaligned(size);
        ((at + 8) as *mut usize).write_unaligned(next);
    }
}

fn take_free(size: usize, align: usize) -> Option<(usize, usize)> {
    let head = unsafe { FREE_HEAD };
    let mut prev = 0usize;
    let mut cur = head;
    while cur != 0 {
        let total = block_size(cur);
        let next = block_next(cur);
        let start = align_up(cur + HEADER, align);
        let end = start + align_up(size, 8) + 8;
        if end <= cur + total {
            let tail = align_up(end, 8);
            let mut span = total;
            if cur + total >= tail + MIN_BLOCK {
                write_block(tail, (cur + total - tail) | FREE_BIT, next);
                write_footer(tail, cur + total - tail);
                if prev == 0 {
                    unsafe { FREE_HEAD = tail };
                } else {
                    unsafe { ((prev + 8) as *mut usize).write_unaligned(tail) };
                }
                span = tail - cur;
            } else if prev == 0 {
                unsafe { FREE_HEAD = next };
            } else {
                unsafe { ((prev + 8) as *mut usize).write_unaligned(next) };
            }
            return Some((start, span));
        }
        prev = cur;
        cur = next;
    }
    None
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn alloc_bytes(size: usize, align: usize) -> *mut u8 {
    let align = if align < 8 { 8 } else { align };
    if !align.is_power_of_two() {
        return core::ptr::null_mut();
    }
    let size = size.max(1);
    let (start, span) = match take_free(size, align) {
        Some(found) => found,
        None => {
            let mut top = unsafe { HEAP_TOP };
            if top == 0 {
                top = align_up(core::ptr::addr_of!(__heap_base) as usize, 16);
            }
            let start = align_up(top + HEADER, align);
            let end = start + align_up(size, 8) + 8;
            if !grow_to(end) {
                return core::ptr::null_mut();
            }
            if unsafe { HEAP_BASE } == 0 {
                unsafe { HEAP_BASE = start - HEADER };
            }
            unsafe { HEAP_TOP = end };
            (start, end - (start - HEADER))
        }
    };
    let base = start - HEADER;
    write_block(base, span, 0);
    write_footer(base, span);
    unsafe { ((base + 8) as *mut usize).write_unaligned(size) };
    start as *mut u8
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn free_bytes(ptr: *mut u8, _size: usize) {
    if ptr.is_null() {
        return;
    }
    let at = ptr as usize;
    if at < HEADER {
        return;
    }
    let mut base = at - HEADER;
    let mut total = block_size(base);
    if total < MIN_BLOCK || is_free_block(base) {
        return;
    }
    let heap_top = unsafe { HEAP_TOP };
    let next_base = base + total;
    if next_base + MIN_BLOCK <= heap_top && is_free_block(next_base) {
        let next_total = block_size(next_base);
        if next_total >= MIN_BLOCK && next_base + next_total <= heap_top {
            unlink_free(next_base);
            total += next_total;
        }
    }
    let heap_base = unsafe { HEAP_BASE };
    if base > heap_base {
        let prev_total = unsafe { ((base - 8) as *const usize).read_unaligned() };
        if prev_total >= MIN_BLOCK && prev_total % 8 == 0 && prev_total <= base - heap_base {
            let prev_base = base - prev_total;
            if is_free_block(prev_base) && block_size(prev_base) == prev_total {
                unlink_free(prev_base);
                base = prev_base;
                total += prev_total;
            }
        }
    }
    let head = unsafe { FREE_HEAD };
    write_block(base, total | FREE_BIT, head);
    write_footer(base, total);
    unsafe { FREE_HEAD = base };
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
    let out = unsafe { alloc_bytes(str_body_size(len), 8) };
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

fn alloc_zeroed(bytes: usize) -> *mut u8 {
    let raw = unsafe { alloc_bytes(bytes, 8) };
    if raw.is_null() {
        return raw;
    }
    unsafe {
        let mut i = 0;
        while i < bytes {
            raw.add(i).write(0);
            i += 1;
        }
    }
    raw
}

fn registry_hash(value: usize) -> usize {
    let mut x = ((value >> 4) as u64).wrapping_add(0x9E37_79B9_7F4A_7C15);
    x = (x ^ (x >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    x = (x ^ (x >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    (x ^ (x >> 31)) as usize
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
        unsafe { self.slots.add(at).write(value) }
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
        let fresh = PtrSet {
            slots: raw as *mut usize,
            cap: new_cap,
            len: 0,
        };
        let mut grown = fresh;
        let mut i = 0;
        while i < self.cap {
            let value = self.slot(i);
            if value != 0 {
                grown.insert_raw(value);
            }
            i += 1;
        }
        if !self.slots.is_null() {
            unsafe { free_bytes(self.slots as *mut u8, self.cap * core::mem::size_of::<usize>()) };
        }
        *self = grown;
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
        if !self.ensure_room() && self.len >= self.cap {
            return false;
        }
        if self.cap == 0 {
            return false;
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
        let found = loop {
            let slot = self.slot(at);
            if slot == 0 {
                return false;
            }
            if slot == value {
                break true;
            }
            at = (at + 1) & mask;
        };
        if !found {
            return false;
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
    entries: *mut (usize, u64, u64, u64),
    cap: usize,
    len: usize,
}

const KIND_ENTRY: usize = core::mem::size_of::<(usize, u64, u64, u64)>();

impl Kinds {
    const fn new() -> Kinds {
        Kinds {
            entries: core::ptr::null_mut(),
            cap: 0,
            len: 0,
        }
    }

    fn entry(&self, at: usize) -> (usize, u64, u64, u64) {
        unsafe { self.entries.add(at).read() }
    }

    fn find_slot(&self, ptr: usize) -> Option<usize> {
        if self.cap == 0 || ptr == 0 {
            return None;
        }
        let mask = self.cap - 1;
        let mut at = registry_hash(ptr) & mask;
        loop {
            let (key, _, _, _) = self.entry(at);
            if key == 0 {
                return None;
            }
            if key == ptr {
                return Some(at);
            }
            at = (at + 1) & mask;
        }
    }

    fn grow(&mut self, new_cap: usize) -> bool {
        let raw = alloc_zeroed(new_cap * KIND_ENTRY);
        if raw.is_null() {
            return false;
        }
        let mut grown = Kinds {
            entries: raw as *mut (usize, u64, u64, u64),
            cap: new_cap,
            len: 0,
        };
        let mut i = 0;
        while i < self.cap {
            let (key, kind, aux1, aux2) = self.entry(i);
            if key != 0 {
                grown.set(key, kind, aux1, aux2);
            }
            i += 1;
        }
        if !self.entries.is_null() {
            unsafe { free_bytes(self.entries as *mut u8, self.cap * KIND_ENTRY) };
        }
        *self = grown;
        true
    }

    fn set(&mut self, ptr: usize, kind: u64, aux1: u64, aux2: u64) {
        if ptr == 0 {
            return;
        }
        if let Some(at) = self.find_slot(ptr) {
            unsafe {
                self.entries.add(at).write((ptr, kind, aux1, aux2));
            }
            return;
        }
        let room = if self.cap == 0 {
            self.grow(SET_INITIAL_CAPACITY)
        } else if (self.len + 1) * 2 > self.cap {
            self.grow(self.cap * 2)
        } else {
            true
        };
        if !room && self.len >= self.cap {
            return;
        }
        if self.cap == 0 {
            return;
        }
        let mask = self.cap - 1;
        let mut at = registry_hash(ptr) & mask;
        loop {
            let (key, _, _, _) = self.entry(at);
            if key == 0 {
                unsafe {
                    self.entries.add(at).write((ptr, kind, aux1, aux2));
                }
                self.len += 1;
                return;
            }
            if key == ptr {
                unsafe {
                    self.entries.add(at).write((ptr, kind, aux1, aux2));
                }
                return;
            }
            at = (at + 1) & mask;
        }
    }

    fn kind(&self, ptr: usize) -> Option<u64> {
        self.find_slot(ptr).map(|at| self.entry(at).1)
    }

    fn tracked(&self, ptr: usize) -> Option<(u64, u64, u64)> {
        self.find_slot(ptr).map(|at| {
            let (_, kind, aux1, aux2) = self.entry(at);
            (kind, aux1, aux2)
        })
    }

    fn insert_raw(&mut self, ptr: usize, kind: u64, aux1: u64, aux2: u64) {
        let mask = self.cap - 1;
        let mut at = registry_hash(ptr) & mask;
        loop {
            let (key, _, _, _) = self.entry(at);
            if key == 0 {
                unsafe {
                    self.entries.add(at).write((ptr, kind, aux1, aux2));
                }
                self.len += 1;
                return;
            }
            if key == ptr {
                unsafe {
                    self.entries.add(at).write((ptr, kind, aux1, aux2));
                }
                return;
            }
            at = (at + 1) & mask;
        }
    }

    fn remove(&mut self, ptr: usize) -> bool {
        if self.cap == 0 || ptr == 0 {
            return false;
        }
        let mask = self.cap - 1;
        let mut at = registry_hash(ptr) & mask;
        let found = loop {
            let (key, _, _, _) = self.entry(at);
            if key == 0 {
                return false;
            }
            if key == ptr {
                break true;
            }
            at = (at + 1) & mask;
        };
        if !found {
            return false;
        }
        unsafe {
            self.entries.add(at).write((0, 0, 0, 0));
        }
        self.len -= 1;
        let mut next = (at + 1) & mask;
        while self.entry(next).0 != 0 {
            let (key, kind, aux1, aux2) = self.entry(next);
            unsafe {
                self.entries.add(next).write((0, 0, 0, 0));
            }
            self.len -= 1;
            self.insert_raw(key, kind, aux1, aux2);
            next = (next + 1) & mask;
        }
        true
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
    kinds().set(ptr as usize, kind, aux1, aux2);
}

pub fn heap_tracked(ptr: usize) -> Option<(u64, u64, u64)> {
    kinds().tracked(ptr)
}

pub fn heap_forget(ptr: usize) -> bool {
    kinds().remove(ptr)
}

pub fn mem_size() -> usize {
    memory_bytes()
}

pub fn array_new(initial_cap: usize, elem_size: usize) -> *mut u8 {
    let out = unsafe { alloc_bytes(ARR_HEADER, 8) };
    if out.is_null() {
        return out;
    }
    write_u32(out, 0, 1);
    write_u32(out, 4, 0);
    write_u64(out, 8, 0);
    let data = if initial_cap > 0 && elem_size > 0 {
        unsafe { alloc_bytes(initial_cap.wrapping_mul(elem_size), 8) }
    } else {
        core::ptr::null_mut()
    };
    if initial_cap > 0 && elem_size > 0 && data.is_null() {
        unsafe { free_bytes(out, ARR_HEADER) };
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
        let grown = unsafe { alloc_bytes(bytes, 8) };
        if grown.is_null() {
            crate::fail("array push out of memory");
        }
        if !data.is_null() && len > 0 {
            unsafe {
                core::ptr::copy_nonoverlapping(data, grown, len.wrapping_mul(elem_size));
                free_bytes(data, cap.wrapping_mul(elem_size));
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
    array_get_unchecked(arr, index, elem_size)
}

pub fn array_get_unchecked(arr: *const u8, index: usize, elem_size: usize) -> u64 {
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

pub fn array_set_unchecked(arr: *mut u8, index: usize, value: u64, elem_size: usize) {
    let data = arr_data(arr);
    unsafe {
        let slot = data.add(index.wrapping_mul(elem_size));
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
}

pub fn array_pop(arr: *mut u8, elem_size: usize) -> u64 {
    if arr.is_null() || elem_size == 0 {
        return 0;
    }
    let len = arr_len(arr);
    if len == 0 {
        return 0;
    }
    let data = arr_data(arr);
    if data.is_null() {
        return 0;
    }
    let out = array_get_unchecked(arr, len - 1, elem_size);
    arr_write(arr, len - 1, arr_cap(arr), data);
    out
}

pub fn release_array(arr: *mut u8, elem_size: usize, dtor: Option<unsafe extern "C" fn(u64) -> u64>) {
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
                let word = if elem_size >= 8 {
                    (slot as *const u64).read_unaligned()
                } else {
                    (slot as *const u32).read_unaligned() as u64
                };
                let _ = run(word);
            }
        }
    }
    heap_forget(arr as usize);
    if !data.is_null() {
        unsafe { free_bytes(data, cap.wrapping_mul(elem_size)) };
    }
    unsafe { free_bytes(arr, ARR_HEADER) };
}

pub fn release_str(ptr: *mut u8) {
    if ptr.is_null() {
        return;
    }
    let len = str_len(ptr);
    if release(ptr) {
        heap_forget(ptr as usize);
        unsafe { free_bytes(ptr, str_body_size(len)) };
    }
}

pub fn fail(message: &str) -> ! {
    wasi::write_error_str("rnx: ");
    wasi::write_error_str(message);
    wasi::write_error_str("\n");
    wasi::exit(1)
}
