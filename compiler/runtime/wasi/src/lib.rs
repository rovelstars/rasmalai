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

fn render_value_into(out: &mut ByteBuf, value: u64, err: bool) {
    // Hosted product println renders every argument through
    // __rnx_io_pretty(value, fd) in @std/io, so scalars walk and paint
    // exactly like composites, gated by the destination descriptor.
    let mut walk = PrettyWalk {
        stack: [0; 8],
        len: 0,
        color: pretty_color_on_fd(if err { 2 } else { 1 }),
    };
    walk.fmt_any(out, value, 0);
}

fn write_value(value: u64, err: bool) {
    let mut out = ByteBuf::new();
    render_value_into(&mut out, value, err);
    emit_bytes(out.as_slice(), err);
    out.free();
}

fn write_str_value(ptr: *const u8, err: bool) {
    if ptr.is_null() {
        emit("null", err);
        return;
    }
    emit(core::str::from_utf8(str_bytes(ptr)).unwrap_or("?"), err);
}

fn arg_at(data: *const u8, index: usize) -> u64 {
    unsafe { (data as *const u64).add(index).read_unaligned() }
}

fn arg_string_bytes(word: u64) -> Option<&'static [u8]> {
    if let Some(addr) = any_box_addr(word) {
        if word & ANY_BOX_MASK == ANY_BOX_STR {
            return safe_str_bytes(box_payload(addr) as usize);
        }
        return None;
    }
    if heap_kind(word) == Some(HEAP_STR) {
        return safe_str_bytes(word as usize);
    }
    None
}

fn fmt_has_pair(fmt: &[u8], open: u8, close: u8) -> bool {
    fmt.windows(2).any(|pair| pair == [open, close])
}

static mut FMT_MISSING_WARNED: bool = false;

fn warn_missing_arg_once() {
    let warned = unsafe { core::ptr::addr_of!(FMT_MISSING_WARNED).read() };
    if warned {
        return;
    }
    unsafe {
        core::ptr::addr_of_mut!(FMT_MISSING_WARNED).write(true);
    }
    wasi::write_error_str("rnx: format string has more `{}` placeholders than arguments\n");
}

// Hosted ioFormatFill in @std/io: `{}` placeholders take the next
// argument rendered through the pretty walker for this descriptor,
// `{{` and `}}` become literal braces, a placeholder with no argument
// left stays literal and warns once on stderr, and arguments left
// over after the last placeholder are appended space-joined.
fn print_filled(to_stderr: bool, fmt: &[u8], data: *const u8, len: usize) {
    let mut out = ByteBuf::new();
    let mut next = 1usize;
    let mut missing = false;
    let mut run = 0usize;
    let mut i = 0usize;
    while i < fmt.len() {
        let c = fmt[i];
        if c == b'{' {
            if i + 1 < fmt.len() && fmt[i + 1] == b'{' {
                out.push_slice(&fmt[run..i]);
                out.push_slice(b"{");
                i += 2;
                run = i;
                continue;
            }
            if i + 1 < fmt.len() && fmt[i + 1] == b'}' {
                out.push_slice(&fmt[run..i]);
                if next < len {
                    render_value_into(&mut out, arg_at(data, next), to_stderr);
                    next += 1;
                } else {
                    out.push_slice(b"{}");
                    missing = true;
                }
                i += 2;
                run = i;
                continue;
            }
        }
        if c == b'}' && i + 1 < fmt.len() && fmt[i + 1] == b'}' {
            out.push_slice(&fmt[run..i]);
            out.push_slice(b"}");
            i += 2;
            run = i;
            continue;
        }
        i += 1;
    }
    out.push_slice(&fmt[run..]);
    if missing {
        warn_missing_arg_once();
    }
    while next < len {
        out.push_slice(b" ");
        render_value_into(&mut out, arg_at(data, next), to_stderr);
        next += 1;
    }
    emit_bytes(out.as_slice(), to_stderr);
    out.free();
}

fn print_args(to_stderr: bool, args: *const u8) {
    let len = arr_len(args);
    let data = arr_data(args);
    if len > 0 {
        if let Some(fmt) = arg_string_bytes(arg_at(data, 0)) {
            // Hosted ioFormat gate: a placeholder in the first string
            // makes it a format string when it holds a substitution,
            // or when extra arguments follow to fill escaped braces.
            let has_placeholder = fmt_has_pair(fmt, b'{', b'{')
                || fmt_has_pair(fmt, b'{', b'}')
                || fmt_has_pair(fmt, b'}', b'}');
            if has_placeholder && (fmt_has_pair(fmt, b'{', b'}') || len > 1) {
                print_filled(to_stderr, fmt, data, len);
                emit("\n", to_stderr);
                return;
            }
        }
    }
    for i in 0..len {
        if i > 0 {
            emit(" ", to_stderr);
        }
        write_value(arg_at(data, i), to_stderr);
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

// print_val walker (10ci): transcription of the freestanding print_val
// twin and pretty walker onto this crate's substrate. Scalar tag values
// are the caller ABI (compiler any_box_tag: uint is 10); boxed and heap
// dispatch use only this crate's markers (heap.rs) and kinds. Floats use
// this crate's plain Display rule, with no length cap. The walker renders
// colored under the hosted decision for the destination descriptor: the
// fd is a character device and the env profile ladder (NO_COLOR,
// COLORTERM, TERM) is non-zero. Tagged scalar arms of print_val stay
// plain, as hosted. Reads through words outside linear memory answer
// with the walker miss fallback instead of trapping.
const PRINT_TAG_UINT: u32 = 10;

const PRETTY_MAX_DEPTH: usize = 3;
const KIND_INT: u64 = 1;
const KIND_BOOL: u64 = 2;
const KIND_FLOAT: u64 = 3;
const KIND_STR: u64 = 4;
const KIND_ANY: u64 = 5;
const KIND_ARRAY: u64 = 6;
const KIND_OBJ: u64 = 7;
const KIND_ENUM: u64 = 8;
const KIND_UINT: u64 = 10;

const NOTE_CAP: usize = 128;
const ARRAY_KIND_CAP: usize = 512;

static mut NOTE_TYPES: [(u64, usize, bool); NOTE_CAP] = [(0, 0, false); NOTE_CAP];
static mut NOTE_FIELDS: [(u64, usize, bool); NOTE_CAP] = [(0, 0, false); NOTE_CAP];
static mut NOTE_NAMESPACES: [(u64, usize, bool); NOTE_CAP] = [(0, 0, false); NOTE_CAP];
static mut NOTE_ENUMS: [(u64, u64, usize, bool); NOTE_CAP] = [(0, 0, 0, false); NOTE_CAP];
static mut ARRAY_KINDS: [(usize, u64, u64, bool); ARRAY_KIND_CAP] =
    [(0, 0, 0, false); ARRAY_KIND_CAP];

fn note_desc_copy(desc: u64) -> usize {
    if desc == 0 {
        return 0;
    }
    let bytes = str_bytes(desc as *const u8);
    alloc_str_bytes(bytes) as usize
}

fn note_types() -> &'static mut [(u64, usize, bool); NOTE_CAP] {
    unsafe { &mut *core::ptr::addr_of_mut!(NOTE_TYPES) }
}

fn note_fields_table() -> &'static mut [(u64, usize, bool); NOTE_CAP] {
    unsafe { &mut *core::ptr::addr_of_mut!(NOTE_FIELDS) }
}

fn note_namespaces() -> &'static mut [(u64, usize, bool); NOTE_CAP] {
    unsafe { &mut *core::ptr::addr_of_mut!(NOTE_NAMESPACES) }
}

fn note_enums() -> &'static mut [(u64, u64, usize, bool); NOTE_CAP] {
    unsafe { &mut *core::ptr::addr_of_mut!(NOTE_ENUMS) }
}

fn array_kinds() -> &'static mut [(usize, u64, u64, bool); ARRAY_KIND_CAP] {
    unsafe { &mut *core::ptr::addr_of_mut!(ARRAY_KINDS) }
}

fn note_insert(table: &mut [(u64, usize, bool)], key: u64, value: usize) {
    let mut free_at = None;
    for (i, entry) in table.iter().enumerate() {
        if entry.2 {
            if entry.0 == key {
                return;
            }
        } else if free_at.is_none() {
            free_at = Some(i);
        }
    }
    if let Some(at) = free_at {
        table[at] = (key, value, true);
    }
}

fn note_lookup(table: &[(u64, usize, bool)], key: u64) -> Option<usize> {
    for entry in table.iter() {
        if entry.2 && entry.0 == key {
            return Some(entry.1);
        }
    }
    None
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_note_type(idx: u64, name: u64) {
    if name == 0 {
        return;
    }
    let copied = note_desc_copy(name);
    if copied != 0 {
        note_insert(note_types(), idx, copied);
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_note_fields(idx: u64, desc: u64) {
    if desc == 0 {
        return;
    }
    let copied = note_desc_copy(desc);
    if copied != 0 {
        note_insert(note_fields_table(), idx, copied);
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_note_namespace(idx: u64, desc: u64) {
    if desc == 0 {
        return;
    }
    if !str_bytes(desc as *const u8).contains(&b'|') {
        return;
    }
    let copied = note_desc_copy(desc);
    if copied != 0 {
        note_insert(note_namespaces(), idx, copied);
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_note_enum(_ptr: u64, enu: u64, variant: u64, desc: u64) {
    if desc == 0 {
        return;
    }
    let copied = note_desc_copy(desc);
    if copied == 0 {
        return;
    }
    let table = note_enums();
    let mut free_at = None;
    for (i, entry) in table.iter().enumerate() {
        if entry.3 {
            if entry.0 == enu && entry.1 == variant {
                return;
            }
        } else if free_at.is_none() {
            free_at = Some(i);
        }
    }
    if let Some(at) = free_at {
        table[at] = (enu, variant, copied, true);
    }
}

fn note_array_kind_store(ptr: usize, kind: u64, aux: u64) {
    if ptr == 0 {
        return;
    }
    let table = array_kinds();
    let mut free_at = None;
    for (i, entry) in table.iter_mut().enumerate() {
        if entry.3 {
            if entry.0 == ptr {
                // A freed array's address can be reused by a new array of
                // a different element kind; the new note must win.
                entry.1 = kind;
                entry.2 = aux;
                return;
            }
        } else if free_at.is_none() {
            free_at = Some(i);
        }
    }
    if let Some(at) = free_at {
        table[at] = (ptr, kind, aux, true);
    }
}

fn array_kind_present(ptr: usize) -> bool {
    if ptr == 0 {
        return false;
    }
    array_kinds().iter().any(|entry| entry.3 && entry.0 == ptr)
}

fn array_kind_of(ptr: usize) -> (u64, u64) {
    if ptr != 0 {
        for entry in array_kinds().iter() {
            if entry.3 && entry.0 == ptr {
                return (entry.1, entry.2);
            }
        }
    }
    (KIND_ANY, 0)
}

fn type_name_ptr_of(idx: u64) -> Option<usize> {
    note_lookup(note_types(), idx)
}

fn fields_ptr_of(idx: u64) -> Option<usize> {
    note_lookup(note_fields_table(), idx)
}

fn fields_present(idx: u64) -> bool {
    note_lookup(note_fields_table(), idx).is_some()
}

fn namespace_ptr_of(idx: u64) -> Option<usize> {
    note_lookup(note_namespaces(), idx)
}

fn enum_schema_ptr_of(enu: u64, variant: u64) -> Option<usize> {
    for entry in note_enums().iter() {
        if entry.3 && entry.0 == enu && entry.1 == variant {
            return Some(entry.2);
        }
    }
    None
}

fn safe_word(ptr: usize, offset: usize) -> Option<u64> {
    let end = ptr.checked_add(offset)?.checked_add(8)?;
    if end > mem_size() {
        return None;
    }
    Some(read_u64(ptr as *const u8, offset))
}

fn safe_str_bytes(ptr: usize) -> Option<&'static [u8]> {
    if ptr == 0 {
        return None;
    }
    let len = safe_word(ptr, 16)? as usize;
    let start = ptr.checked_add(STR_HEADER)?;
    let end = start.checked_add(len)?;
    if end > mem_size() {
        return None;
    }
    Some(unsafe { core::slice::from_raw_parts(start as *const u8, len) })
}

fn obj_class_of(addr: u64) -> u64 {
    if addr == 0 || any_box_addr(addr).is_some() {
        return 0;
    }
    match safe_word(addr as usize, 8) {
        Some(word) if word & (1u64 << 63) == 0 => word,
        _ => 0,
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_obj_class(addr: u64) -> u64 {
    obj_class_of(addr)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_type_name(idx: u64) -> *mut u8 {
    match type_name_ptr_of(idx) {
        Some(ptr) => alloc_str_bytes(str_bytes(ptr as *const u8)),
        None => alloc_str_bytes(b"Unknown"),
    }
}

fn enum_inst_of(ptr: usize) -> Option<(u64, u64)> {
    let word = safe_word(ptr, 8)?;
    if word & (1u64 << 63) == 0 {
        return None;
    }
    Some((word & !(1u64 << 63), safe_word(ptr, 16)?))
}

fn fields_position(idx: u64, name: &[u8]) -> Option<usize> {
    let desc = str_bytes(fields_ptr_of(idx)? as *const u8);
    let mut start = 0usize;
    let mut index = 0usize;
    let mut at = 0usize;
    loop {
        if index == desc.len() || desc[index] == b',' {
            let part = trim_bytes(&desc[start..index]);
            if !part.is_empty() {
                let fname = match split_once_byte(part, b':') {
                    Some((name, _)) => trim_bytes(name),
                    None => part,
                };
                if fname == name {
                    return Some(at);
                }
                at += 1;
            }
            if index == desc.len() {
                return None;
            }
            start = index + 1;
        }
        index += 1;
    }
}

// Path-B gmap control block: word 0 entries pointer, word 1 slot count
// (including inactive slots), word 2 capacity, word 3 active count.
// Entries are 32 bytes: krepr, val, active flag, reserved. The walker
// above reads this layout; the constructors and mutators below write
// it, mirroring hosted GenericMapState semantics (collections.rs)
// over wasm heap words.
const GMAP_ENTRY_SIZE: usize = 32;
const GMAP_MAX_CAP: u64 = 1 << 20;
const GMAP_INITIAL_CAP: u64 = 16;
const GMAP_KIND_ANY: u64 = 5;
const GKEYB_INT: u8 = 1;
const GKEYB_FLOAT: u8 = 2;
const GKEYB_BOOL: u8 = 3;
const GKEYB_STR: u8 = 4;
const GKEYB_OBJ: u8 = 5;

fn gmap_snapshot_arr(handle: u64) -> Option<usize> {
    if handle == 0 {
        return None;
    }
    let entries = safe_word(handle as usize, 0)?;
    let slots = safe_word(handle as usize, 8)?;
    let cap = safe_word(handle as usize, 16)?;
    if slots > cap || cap > GMAP_MAX_CAP {
        return None;
    }
    if slots > 0 {
        if entries == 0 {
            return None;
        }
        let bytes = slots.checked_mul(GMAP_ENTRY_SIZE as u64)?;
        let end = entries.checked_add(bytes)?;
        if end > mem_size() as u64 {
            return None;
        }
    }
    let mut active = 0u64;
    let mut i = 0u64;
    while i < slots {
        let at = entries as usize + i as usize * GMAP_ENTRY_SIZE;
        if safe_word(at, 16)? != 0 {
            active += 1;
        }
        i += 1;
    }
    let arr = array_new((active * 2) as usize, 8);
    if arr.is_null() {
        return None;
    }
    let mut i = 0u64;
    while i < slots {
        let at = entries as usize + i as usize * GMAP_ENTRY_SIZE;
        if safe_word(at, 16)? != 0 {
            let krepr = safe_word(at, 0)?;
            let val = safe_word(at, 8)?;
            unsafe {
                rnx_any_retain(krepr);
                rnx_any_retain(val);
            }
            array_push(arr, krepr, 8);
            array_push(arr, val, 8);
        }
        i += 1;
    }
    Some(arr as usize)
}

// Single-threaded wasm invariant: no reader runs during a mutation, so
// a growth realloc updates word 0 together with the copy and no
// snapshot can observe a half-moved entries block. print_val only
// renders, it cannot callback into a mutation, so walker retention
// and mutation releases never interleave.
fn gmap_words(handle: u64) -> Option<(u64, u64, u64, u64)> {
    if handle == 0 {
        return None;
    }
    let base = handle as usize;
    let entries = safe_word(base, 0)?;
    let slots = safe_word(base, 8)?;
    let cap = safe_word(base, 16)?;
    let active = safe_word(base, 24)?;
    if slots > cap || cap > GMAP_MAX_CAP || active > slots {
        return None;
    }
    if slots > 0 {
        if entries == 0 {
            return None;
        }
        let bytes = slots.checked_mul(GMAP_ENTRY_SIZE as u64)?;
        if entries.checked_add(bytes)? > mem_size() as u64 {
            return None;
        }
    }
    Some((entries, slots, cap, active))
}

fn gmap_require(handle: u64) -> (u64, u64, u64, u64) {
    match gmap_words(handle) {
        Some(words) => words,
        None => {
            if handle == 0 {
                fail("null map handle");
            }
            fail("invalid map handle");
        }
    }
}

fn gmap_slot_active(at: usize) -> bool {
    safe_word(at, 16).is_some_and(|word| word != 0)
}

fn gmap_entry_at(entries: u64, index: u64) -> usize {
    entries as usize + index as usize * GMAP_ENTRY_SIZE
}

fn fnv1a_bytes(key: &[u8]) -> u64 {
    let mut hash: u64 = 0xCBF2_9CE4_8422_2325;
    for byte in key {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x100_0000_01B3);
    }
    hash
}

fn gkey_canon_float(bits: u64) -> u64 {
    if f64::from_bits(bits).is_nan() {
        f64::NAN.to_bits()
    } else {
        bits
    }
}

fn gmap_key_of(rep: u64) -> (u8, u64, Option<&'static [u8]>) {
    if let Some(addr) = any_box_addr(rep) {
        let payload = box_payload(addr);
        return match rep & ANY_BOX_MASK {
            ANY_BOX_INT => (GKEYB_INT, payload, None),
            ANY_BOX_BOOL => (GKEYB_BOOL, payload & 1, None),
            ANY_BOX_FLOAT => (GKEYB_FLOAT, gkey_canon_float(payload), None),
            ANY_BOX_STR => match safe_str_bytes(payload as usize) {
                Some(text) => (GKEYB_STR, fnv1a_bytes(text), Some(text)),
                None => (GKEYB_OBJ, rep, None),
            },
            _ => (GKEYB_OBJ, rep, None),
        };
    }
    (GKEYB_OBJ, rep, None)
}

fn gmap_key_eq(left: u64, right: u64) -> bool {
    let (lkind, lbits, ltext) = gmap_key_of(left);
    let (rkind, rbits, rtext) = gmap_key_of(right);
    if lkind != rkind || lbits != rbits {
        return false;
    }
    match (ltext, rtext) {
        (Some(left), Some(right)) => left == right,
        _ => true,
    }
}

fn gmap_retain_word(word: u64) {
    unsafe { rnx_any_retain(word) };
}

fn gmap_release_word(word: u64) {
    unsafe { rnx_any_release(word) };
}

fn gmap_find(entries: u64, slots: u64, krepr: u64) -> Option<u64> {
    let mut index = 0u64;
    while index < slots {
        let at = gmap_entry_at(entries, index);
        if gmap_slot_active(at) {
            let stored = safe_word(at, 0).unwrap_or(0);
            if gmap_key_eq(stored, krepr) {
                return Some(index);
            }
        }
        index += 1;
    }
    None
}

fn gmap_grow(handle: u64, entries: u64, slots: u64, cap: u64) -> (u64, u64) {
    let fresh_cap = if cap == 0 { GMAP_INITIAL_CAP } else { cap * 2 };
    if fresh_cap > GMAP_MAX_CAP {
        fail("gmap out of memory");
    }
    let fresh = unsafe { alloc_bytes((fresh_cap * GMAP_ENTRY_SIZE as u64) as usize, 8) };
    if fresh.is_null() {
        fail("gmap out of memory");
    }
    if slots > 0 && entries != 0 {
        unsafe {
            core::ptr::copy_nonoverlapping(
                entries as *const u8,
                fresh,
                (slots * GMAP_ENTRY_SIZE as u64) as usize,
            );
        }
    }
    if entries != 0 && cap > 0 {
        unsafe { free_bytes(entries as *mut u8, (cap * GMAP_ENTRY_SIZE as u64) as usize) };
    }
    write_u64(handle as *mut u8, 0, fresh as u64);
    write_u64(handle as *mut u8, 16, fresh_cap);
    (fresh as u64, fresh_cap)
}

fn gmap_clear_words(handle: u64, entries: u64, slots: u64) {
    let mut index = 0u64;
    while index < slots {
        let at = gmap_entry_at(entries, index);
        if gmap_slot_active(at) {
            gmap_release_word(safe_word(at, 0).unwrap_or(0));
            gmap_release_word(safe_word(at, 8).unwrap_or(0));
        }
        index += 1;
    }
    write_u64(handle as *mut u8, 8, 0);
    write_u64(handle as *mut u8, 24, 0);
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_gmap_new() -> *mut u8 {
    let ctrl = unsafe { alloc_bytes(32, 8) };
    if ctrl.is_null() {
        return ctrl;
    }
    let entries = unsafe { alloc_bytes((GMAP_INITIAL_CAP * GMAP_ENTRY_SIZE as u64) as usize, 8) };
    if entries.is_null() {
        unsafe { free_bytes(ctrl, 32) };
        return core::ptr::null_mut();
    }
    unsafe {
        let mut i = 0usize;
        while i < (GMAP_INITIAL_CAP * GMAP_ENTRY_SIZE as u64) as usize {
            entries.add(i).write(0);
            i += 1;
        }
    }
    write_u64(ctrl, 0, entries as u64);
    write_u64(ctrl, 8, 0);
    write_u64(ctrl, 16, GMAP_INITIAL_CAP);
    write_u64(ctrl, 24, 0);
    ctrl
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_gmap_free(handle: u64) {
    if handle == 0 {
        return;
    }
    let Some((entries, slots, cap, _active)) = gmap_words(handle) else {
        return;
    };
    gmap_clear_words(handle, entries, slots);
    if entries != 0 && cap > 0 {
        unsafe { free_bytes(entries as *mut u8, (cap * GMAP_ENTRY_SIZE as u64) as usize) };
    }
    unsafe { free_bytes(handle as *mut u8, 32) };
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_gmap_set(handle: u64, krepr: u64, val: u64) {
    let (mut entries, mut slots, cap, active) = gmap_require(handle);
    if let Some(index) = gmap_find(entries, slots, krepr) {
        let at = gmap_entry_at(entries, index);
        let old_val = safe_word(at, 8).unwrap_or(0);
        let old_key = safe_word(at, 0).unwrap_or(0);
        gmap_retain_word(val);
        gmap_release_word(old_val);
        write_u64(at as *mut u8, 8, val);
        if old_key != krepr {
            gmap_retain_word(krepr);
            gmap_release_word(old_key);
            write_u64(at as *mut u8, 0, krepr);
        }
        return;
    }
    if slots == cap {
        entries = gmap_grow(handle, entries, slots, cap).0;
    }
    let at = gmap_entry_at(entries, slots);
    gmap_retain_word(krepr);
    gmap_retain_word(val);
    write_u64(at as *mut u8, 0, krepr);
    write_u64(at as *mut u8, 8, val);
    write_u64(at as *mut u8, 16, 1);
    write_u64(at as *mut u8, 24, 0);
    slots += 1;
    write_u64(handle as *mut u8, 8, slots);
    write_u64(handle as *mut u8, 24, active + 1);
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_gmap_get(handle: u64, krepr: u64) -> u64 {
    let (entries, slots, _cap, _active) = gmap_require(handle);
    match gmap_find(entries, slots, krepr) {
        Some(index) => {
            let val = safe_word(gmap_entry_at(entries, index), 8).unwrap_or(0);
            gmap_retain_word(val);
            val
        }
        None => 0,
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_gmap_has(handle: u64, krepr: u64) -> bool {
    let (entries, slots, _cap, _active) = gmap_require(handle);
    gmap_find(entries, slots, krepr).is_some()
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_gmap_delete(handle: u64, krepr: u64) -> bool {
    let (entries, slots, _cap, active) = gmap_require(handle);
    let Some(index) = gmap_find(entries, slots, krepr) else {
        return false;
    };
    let at = gmap_entry_at(entries, index);
    write_u64(at as *mut u8, 16, 0);
    gmap_release_word(safe_word(at, 0).unwrap_or(0));
    gmap_release_word(safe_word(at, 8).unwrap_or(0));
    write_u64(handle as *mut u8, 24, active - 1);
    true
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_gmap_len(handle: u64) -> u64 {
    gmap_require(handle).3
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_gmap_clear(handle: u64) {
    let (entries, slots, _cap, _active) = gmap_require(handle);
    gmap_clear_words(handle, entries, slots);
}

fn gmap_boxed(handle: u64, keys: bool) -> *mut u8 {
    let (entries, slots, _cap, active) = gmap_require(handle);
    let arr = array_new(active as usize, 8);
    if arr.is_null() {
        return arr;
    }
    let mut index = 0u64;
    while index < slots {
        let at = gmap_entry_at(entries, index);
        if gmap_slot_active(at) {
            let word = safe_word(at, if keys { 0 } else { 8 }).unwrap_or(0);
            gmap_retain_word(word);
            array_push(arr, word, 8);
        }
        index += 1;
    }
    note_array_kind_store(arr as usize, GMAP_KIND_ANY, 0);
    arr
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_gmap_keys(handle: u64) -> *mut u8 {
    gmap_boxed(handle, true)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_gmap_values(handle: u64) -> *mut u8 {
    gmap_boxed(handle, false)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_gmap_next_key(handle: u64, pos: i64) -> i64 {
    if pos < 0 || handle == 0 {
        return -1;
    }
    let Some((entries, slots, _cap, _active)) = gmap_words(handle) else {
        return -1;
    };
    let mut index = pos as u64;
    while index < slots {
        if gmap_slot_active(gmap_entry_at(entries, index)) {
            return index as i64;
        }
        index += 1;
    }
    -1
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_gmap_key_at(handle: u64, idx: i64) -> u64 {
    if idx < 0 || handle == 0 {
        return 0;
    }
    let Some((entries, slots, _cap, _active)) = gmap_words(handle) else {
        return 0;
    };
    let index = idx as u64;
    if index >= slots {
        return 0;
    }
    let at = gmap_entry_at(entries, index);
    if !gmap_slot_active(at) {
        return 0;
    }
    let krepr = safe_word(at, 0).unwrap_or(0);
    gmap_retain_word(krepr);
    krepr
}

fn trim_bytes(mut bytes: &[u8]) -> &[u8] {
    while !bytes.is_empty() && (bytes[0] == b' ' || bytes[0] == b'\t') {
        bytes = &bytes[1..];
    }
    while !bytes.is_empty() && (bytes[bytes.len() - 1] == b' ' || bytes[bytes.len() - 1] == b'\t') {
        bytes = &bytes[..bytes.len() - 1];
    }
    bytes
}

fn split_once_byte(bytes: &[u8], sep: u8) -> Option<(&[u8], &[u8])> {
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == sep {
            return Some((&bytes[..i], &bytes[i + 1..]));
        }
        i += 1;
    }
    None
}

fn parse_u64_dec(bytes: &[u8]) -> u64 {
    let bytes = trim_bytes(bytes);
    if bytes.is_empty() {
        return 0;
    }
    let mut value: u64 = 0;
    for &digit in bytes {
        if !digit.is_ascii_digit() {
            return 0;
        }
        value = match value
            .checked_mul(10)
            .and_then(|found| found.checked_add((digit - b'0') as u64))
        {
            Some(found) => found,
            None => return 0,
        };
    }
    value
}

fn parse_i64_dec(bytes: &[u8]) -> i64 {
    let bytes = trim_bytes(bytes);
    if bytes.is_empty() {
        return 0;
    }
    let (negative, digits) = if bytes[0] == b'-' {
        (true, &bytes[1..])
    } else if bytes[0] == b'+' {
        (false, &bytes[1..])
    } else {
        (false, bytes)
    };
    if digits.is_empty() {
        return 0;
    }
    let mut magnitude: u64 = 0;
    for &digit in digits {
        if !digit.is_ascii_digit() {
            return 0;
        }
        magnitude = match magnitude
            .checked_mul(10)
            .and_then(|found| found.checked_add((digit - b'0') as u64))
        {
            Some(found) => found,
            None => return 0,
        };
    }
    if negative {
        if magnitude == (i64::MAX as u64) + 1 {
            i64::MIN
        } else if magnitude <= i64::MAX as u64 {
            -(magnitude as i64)
        } else {
            0
        }
    } else if magnitude <= i64::MAX as u64 {
        magnitude as i64
    } else {
        0
    }
}

fn unescape_into(out: &mut ByteBuf, bytes: &[u8]) {
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'\\' {
            if i + 1 >= bytes.len() {
                out.push_slice(b"\\");
                return;
            }
            match bytes[i + 1] {
                b'p' => out.push_slice(b"|"),
                b's' => out.push_slice(b";"),
                b'c' => out.push_slice(b":"),
                b'm' => out.push_slice(b","),
                b'e' => out.push_slice(b"="),
                b'\\' => out.push_slice(b"\\"),
                other => {
                    out.push_slice(b"\\");
                    out.push_slice(&[other]);
                }
            }
            i += 2;
        } else {
            out.push_slice(&bytes[i..i + 1]);
            i += 1;
        }
    }
}

fn dec_u64_into(out: &mut ByteBuf, mut value: u64) {
    let mut tmp = [0u8; 20];
    let mut n = 0;
    loop {
        tmp[n] = b'0' + (value % 10) as u8;
        n += 1;
        value /= 10;
        if value == 0 {
            break;
        }
    }
    while n > 0 {
        n -= 1;
        out.push_slice(&tmp[n..n + 1]);
    }
}

fn dec_i64_into(out: &mut ByteBuf, value: i64) {
    if value < 0 {
        out.push_str("-");
        dec_u64_into(out, value.unsigned_abs());
    } else {
        dec_u64_into(out, value as u64);
    }
}

struct ByteBufWriter<'a>(&'a mut ByteBuf);

impl core::fmt::Write for ByteBufWriter<'_> {
    fn write_str(&mut self, text: &str) -> core::fmt::Result {
        self.0.push_slice(text.as_bytes());
        Ok(())
    }
}

fn float_into(out: &mut ByteBuf, value: f64) {
    let _ = core::fmt::Write::write_fmt(&mut ByteBufWriter(out), format_args!("{value}"));
}

fn str_payload_into(out: &mut ByteBuf, ptr: usize) {
    if ptr == 0 {
        out.push_str("null");
        return;
    }
    match safe_str_bytes(ptr) {
        Some(bytes) => out.push_lossy(bytes),
        None => out.push_str("<unknown>"),
    }
}

fn field_kind_of(desc: &[u8]) -> (u64, u64) {
    let desc = trim_bytes(desc);
    if let Some((_, rest)) = split_once_byte(desc, b':') {
        if desc.starts_with(b"enum:") {
            return (KIND_ENUM, parse_u64_dec(trim_bytes(rest)));
        }
    }
    match desc {
        b"int" => (KIND_INT, 0),
        b"bool" => (KIND_BOOL, 0),
        b"float" => (KIND_FLOAT, 0),
        b"str" => (KIND_STR, 0),
        b"array" => (KIND_ARRAY, 0),
        b"obj" => (KIND_OBJ, 0),
        b"any" => (KIND_ANY, 0),
        _ => (KIND_ANY, 0),
    }
}

fn short_name_of(name: &[u8]) -> &[u8] {
    match name.iter().rposition(|byte| *byte == b'.') {
        Some(at) => &name[at + 1..],
        None => name,
    }
}

static mut PRETTY_PROFILE_CACHE: u64 = u64::MAX;
static mut PRETTY_STDOUT_TTY_CACHE: u64 = u64::MAX;
static mut PRETTY_STDERR_TTY_CACHE: u64 = u64::MAX;

fn bytes_contains(haystack: &[u8], needle: &[u8]) -> bool {
    if needle.is_empty() || haystack.len() < needle.len() {
        return false;
    }
    haystack.windows(needle.len()).any(|w| w == needle)
}

fn pretty_profile_wasi() -> u64 {
    if with_environ_value(b"NO_COLOR", |v| v.is_some()) {
        return 0;
    }
    if with_environ_value(b"COLORTERM", |v| {
        v == Some(b"truecolor" as &[u8]) || v == Some(b"24bit" as &[u8])
    }) {
        return 3;
    }
    with_environ_value(b"TERM", |v| match v {
        Some(bytes) if core::str::from_utf8(bytes).is_ok() => {
            if bytes_contains(bytes, b"256color") {
                2
            } else if !bytes.is_empty() && bytes != b"dumb" {
                1
            } else {
                0
            }
        }
        _ => 0,
    })
}

fn cached_pretty_profile_wasi() -> u64 {
    let cached = unsafe { core::ptr::addr_of!(PRETTY_PROFILE_CACHE).read() };
    if cached != u64::MAX {
        return cached;
    }
    let profile = pretty_profile_wasi();
    unsafe {
        core::ptr::addr_of_mut!(PRETTY_PROFILE_CACHE).write(profile);
    }
    profile
}

fn cached_fd_is_tty_wasi(fd: i32) -> bool {
    let cache = if fd == 2 {
        core::ptr::addr_of!(PRETTY_STDERR_TTY_CACHE)
    } else {
        core::ptr::addr_of!(PRETTY_STDOUT_TTY_CACHE)
    };
    let cached = unsafe { cache.read() };
    if cached != u64::MAX {
        return cached != 0;
    }
    let is_tty = wasi::fd_is_character_device(fd);
    let slot = if fd == 2 {
        core::ptr::addr_of_mut!(PRETTY_STDERR_TTY_CACHE)
    } else {
        core::ptr::addr_of_mut!(PRETTY_STDOUT_TTY_CACHE)
    };
    unsafe {
        slot.write(if is_tty { 1 } else { 0 });
    }
    is_tty
}

fn pretty_color_on_fd(fd: i32) -> bool {
    match fd {
        1 | 2 => cached_fd_is_tty_wasi(fd) && cached_pretty_profile_wasi() != 0,
        _ => wasi::fd_is_character_device(fd) && cached_pretty_profile_wasi() != 0,
    }
}

fn pretty_color_on_stdout() -> bool {
    pretty_color_on_fd(1)
}

struct PrettyWalk {
    stack: [usize; 8],
    len: usize,
    color: bool,
}

impl PrettyWalk {
    fn contains(&self, key: usize) -> bool {
        self.stack[..self.len].contains(&key)
    }

    fn push_key(&mut self, key: usize) {
        if self.len < self.stack.len() {
            self.stack[self.len] = key;
            self.len += 1;
        }
    }

    fn pop_key(&mut self) {
        if self.len > 0 {
            self.len -= 1;
        }
    }

    fn paint_begin(&self, out: &mut ByteBuf, code: &str) {
        if self.color {
            out.push_str("\x1b[");
            out.push_str(code);
            out.push_str("m");
        }
    }

    fn paint_end(&self, out: &mut ByteBuf) {
        if self.color {
            out.push_str("\x1b[0m");
        }
    }

    fn num_i64(&self, out: &mut ByteBuf, v: i64) {
        self.paint_begin(out, "36");
        dec_i64_into(out, v);
        self.paint_end(out);
    }

    fn num_u64(&self, out: &mut ByteBuf, v: u64) {
        self.paint_begin(out, "36");
        dec_u64_into(out, v);
        self.paint_end(out);
    }

    fn num_float(&self, out: &mut ByteBuf, v: f64) {
        self.paint_begin(out, "36");
        float_into(out, v);
        self.paint_end(out);
    }

    fn boolean(&self, out: &mut ByteBuf, text: &str) {
        self.paint_begin(out, "35");
        out.push_str(text);
        self.paint_end(out);
    }

    fn fmt_null(&self, out: &mut ByteBuf) {
        self.boolean(out, "null");
    }

    fn str_tok_lossy(&self, out: &mut ByteBuf, bytes: &[u8]) {
        self.paint_begin(out, "32");
        out.push_lossy(bytes);
        self.paint_end(out);
    }

    fn str_payload_colored(&self, out: &mut ByteBuf, ptr: usize) {
        if ptr == 0 {
            self.fmt_null(out);
            return;
        }
        match safe_str_bytes(ptr) {
            Some(bytes) => self.str_tok_lossy(out, bytes),
            None => out.push_str("<unknown>"),
        }
    }

    fn key_begin(&mut self, out: &mut ByteBuf) -> bool {
        if self.color {
            self.color = false;
            out.push_str("\x1b[33m");
            true
        } else {
            false
        }
    }

    fn key_end(&mut self, out: &mut ByteBuf, active: bool) {
        if active {
            self.color = true;
            out.push_str("\x1b[0m");
        }
    }

    fn fmt_scalar_box(&mut self, out: &mut ByteBuf, payload: u64, marker: u64) {
        match marker {
            ANY_BOX_INT => self.num_i64(out, payload as i64),
            ANY_BOX_BOOL => {
                self.boolean(out, if payload & 1 != 0 { "true" } else { "false" })
            }
            ANY_BOX_FLOAT => self.num_float(out, f64::from_bits(payload)),
            _ => self.str_payload_colored(out, payload as usize),
        }
    }

    fn fmt_elem(&mut self, out: &mut ByteBuf, kind: u64, aux: u64, bits: u64, depth: usize) {
        match kind {
            KIND_INT => self.num_i64(out, bits as i64),
            KIND_UINT => self.num_u64(out, bits),
            KIND_BOOL => self.boolean(out, if bits & 1 != 0 { "true" } else { "false" }),
            KIND_FLOAT => self.num_float(out, f64::from_bits(bits)),
            KIND_STR => self.str_payload_colored(out, bits as usize),
            KIND_ARRAY => {
                if bits == 0 {
                    self.fmt_null(out);
                } else {
                    self.fmt_array_ptr(out, bits as usize, depth);
                }
            }
            KIND_OBJ => {
                if bits == 0 {
                    self.fmt_null(out);
                } else {
                    self.fmt_obj_ptr(out, bits as usize, depth);
                }
            }
            KIND_ENUM => {
                if bits == 0 {
                    self.fmt_null(out);
                } else {
                    self.fmt_enum_ptr(out, bits as usize, Some(aux), depth);
                }
            }
            _ => self.fmt_any(out, bits, depth),
        }
    }

    fn fmt_any(&mut self, out: &mut ByteBuf, bits: u64, depth: usize) {
        if bits == 0 {
            self.fmt_null(out);
            return;
        }
        if let Some(addr) = any_box_addr(bits) {
            self.fmt_scalar_box(out, box_payload(addr), bits & ANY_BOX_MASK);
            return;
        }
        if let Some(kind) = heap_kind(bits) {
            match kind {
                HEAP_STR => self.str_payload_colored(out, bits as usize),
                HEAP_ARRAY => self.fmt_array_ptr(out, bits as usize, depth),
                HEAP_OBJ => self.fmt_obj_ptr(out, bits as usize, depth),
                HEAP_ENUM => self.fmt_enum_ptr(out, bits as usize, None, depth),
                _ => out.push_str("<fn>"),
            }
            return;
        }
        if array_kind_present(bits as usize) {
            self.fmt_array_ptr(out, bits as usize, depth);
            return;
        }
        if enum_inst_of(bits as usize).is_some() {
            self.fmt_enum_ptr(out, bits as usize, None, depth);
            return;
        }
        let idx = obj_class_of(bits);
        if idx == 0 {
            match safe_str_bytes(bits as usize) {
                Some(bytes) => self.str_tok_lossy(out, bytes),
                None => out.push_str("<unknown>"),
            }
        } else if fields_present(idx) {
            self.fmt_obj_ptr(out, bits as usize, depth);
        } else {
            out.push_str("<unknown>");
        }
    }

    fn fmt_array_ptr(&mut self, out: &mut ByteBuf, ptr: usize, depth: usize) {
        if depth >= PRETTY_MAX_DEPTH {
            out.push_str("...");
            return;
        }
        if self.contains(ptr) {
            out.push_str("<cycle>");
            return;
        }
        if safe_word(ptr, 16).is_none() {
            out.push_str("<unknown>");
            return;
        }
        let (kind, aux) = array_kind_of(ptr);
        let len = arr_len(ptr as *const u8);
        self.push_key(ptr);
        out.push_str("[");
        for i in 0..len {
            if i > 0 {
                out.push_str(", ");
            }
            let bits = array_get(ptr as *const u8, i, 8);
            self.fmt_elem(out, kind, aux, bits, depth + 1);
        }
        out.push_str("]");
        self.pop_key();
    }

    fn fmt_obj_ptr(&mut self, out: &mut ByteBuf, ptr: usize, depth: usize) {
        if depth >= PRETTY_MAX_DEPTH {
            out.push_str("...");
            return;
        }
        if self.contains(ptr) {
            out.push_str("<cycle>");
            return;
        }
        let idx = obj_class_of(ptr as u64);
        if let Some(ns_ptr) = namespace_ptr_of(idx) {
            self.push_key(ptr);
            let desc = str_bytes(ns_ptr as *const u8);
            self.fmt_namespace(out, desc, depth);
            self.pop_key();
            return;
        }
        let short =
            type_name_ptr_of(idx).map(|name_ptr| short_name_of(str_bytes(name_ptr as *const u8)));
        if short == Some(b"Map".as_slice()) {
            self.push_key(ptr);
            self.fmt_gmap(out, ptr, depth);
            self.pop_key();
            return;
        }
        if short == Some(b"Set".as_slice()) {
            self.push_key(ptr);
            self.fmt_set(out, ptr, depth);
            self.pop_key();
            return;
        }
        match fields_ptr_of(idx) {
            None => {
                match type_name_ptr_of(idx) {
                    Some(name_ptr) => {
                        out.push_lossy(short_name_of(str_bytes(name_ptr as *const u8)));
                    }
                    None => out.push_str("Unknown"),
                }
                out.push_str("{...}");
            }
            Some(fields_ptr) => {
                match type_name_ptr_of(idx) {
                    Some(name_ptr) => {
                        out.push_lossy(short_name_of(str_bytes(name_ptr as *const u8)));
                    }
                    None => out.push_str("Unknown"),
                }
                out.push_str("{");
                self.push_key(ptr);
                let desc = str_bytes(fields_ptr as *const u8);
                let mut field_at = 0usize;
                let mut emitted = 0usize;
                let mut start = 0usize;
                let mut index = 0usize;
                loop {
                    if index == desc.len() || desc[index] == b',' {
                        let part = trim_bytes(&desc[start..index]);
                        if !part.is_empty() {
                            if emitted > 0 {
                                out.push_str(", ");
                            }
                            emitted += 1;
                            let (fname, fkind) = match split_once_byte(part, b':') {
                                Some((name, kind)) => (trim_bytes(name), trim_bytes(kind)),
                                None => (part, &[] as &[u8]),
                            };
                            let slot = safe_word(ptr, 16 + field_at * 8).unwrap_or(0);
                            let key_active = self.key_begin(out);
                            out.push_lossy(fname);
                            self.key_end(out, key_active);
                            out.push_str(": ");
                            let (kind, aux) = if fkind.is_empty() {
                                (KIND_ANY, 0)
                            } else {
                                field_kind_of(fkind)
                            };
                            self.fmt_elem(out, kind, aux, slot, depth + 1);
                            field_at += 1;
                        }
                        if index == desc.len() {
                            break;
                        }
                        start = index + 1;
                    }
                    index += 1;
                }
                out.push_str("}");
                self.pop_key();
            }
        }
    }

    fn fmt_gmap(&mut self, out: &mut ByteBuf, ptr: usize, depth: usize) {
        let idx = obj_class_of(ptr as u64);
        let handle = match fields_position(idx, b"handle") {
            Some(at) => safe_word(ptr, 16 + at * 8).unwrap_or(0),
            None => 0,
        };
        if handle == 0 {
            out.push_str("{}");
            return;
        }
        match gmap_snapshot_arr(handle) {
            None => out.push_str("{}"),
            Some(arr) => {
                let len = arr_len(arr as *const u8);
                out.push_str("{");
                let mut pair = 0usize;
                while pair * 2 < len {
                    if pair > 0 {
                        out.push_str(", ");
                    }
                    let krepr = array_get(arr as *const u8, pair * 2, 8);
                    let val = array_get(arr as *const u8, pair * 2 + 1, 8);
                    let key_active = self.key_begin(out);
                    self.fmt_any(out, krepr, depth + 1);
                    self.key_end(out, key_active);
                    out.push_str(": ");
                    self.fmt_any(out, val, depth + 1);
                    unsafe {
                        rnx_any_release(krepr);
                        rnx_any_release(val);
                    }
                    pair += 1;
                }
                out.push_str("}");
                release_array(arr as *mut u8, 8, None);
            }
        }
    }

    fn fmt_set(&mut self, out: &mut ByteBuf, ptr: usize, depth: usize) {
        let idx = obj_class_of(ptr as u64);
        let inner = match fields_position(idx, b"inner") {
            Some(at) => safe_word(ptr, 16 + at * 8).unwrap_or(0),
            None => 0,
        };
        if inner == 0 {
            out.push_str("Set{...}");
            return;
        }
        let midx = obj_class_of(inner);
        let handle = match fields_position(midx, b"handle") {
            Some(at) => safe_word(inner as usize, 16 + at * 8).unwrap_or(0),
            None => 0,
        };
        if handle == 0 {
            out.push_str("Set{...}");
            return;
        }
        match gmap_snapshot_arr(handle) {
            None => out.push_str("Set{...}"),
            Some(arr) => {
                let len = arr_len(arr as *const u8);
                out.push_str("[");
                let mut pair = 0usize;
                while pair * 2 < len {
                    if pair > 0 {
                        out.push_str(", ");
                    }
                    let krepr = array_get(arr as *const u8, pair * 2, 8);
                    let val = array_get(arr as *const u8, pair * 2 + 1, 8);
                    self.fmt_any(out, krepr, depth + 1);
                    unsafe {
                        rnx_any_release(krepr);
                        rnx_any_release(val);
                    }
                    pair += 1;
                }
                out.push_str("]");
                release_array(arr as *mut u8, 8, None);
            }
        }
    }

    fn fmt_namespace(&mut self, out: &mut ByteBuf, desc: &[u8], depth: usize) {
        if depth >= PRETTY_MAX_DEPTH {
            out.push_str("...");
            return;
        }
        let Some((alias_raw, rest)) = split_once_byte(desc, b'|') else {
            out.push_str("<unknown>");
            return;
        };
        out.push_str("[Module ");
        unescape_into(out, trim_bytes(alias_raw));
        let has_exports = !trim_bytes(rest).is_empty();
        if !has_exports {
            out.push_str("] {}");
            return;
        }
        let mark = out.len;
        out.push_str("] { ");
        let mut start = 0usize;
        let mut index = 0usize;
        let mut first = true;
        loop {
            if index == rest.len() || rest[index] == b',' {
                let part = trim_bytes(&rest[start..index]);
                if !part.is_empty() {
                    if !first {
                        out.push_str(", ");
                    }
                    first = false;
                    match split_once_byte(part, b':') {
                        Some((name_raw, kind_raw)) => {
                            let name = trim_bytes(name_raw);
                            let kind = trim_bytes(kind_raw);
                            let key_active = self.key_begin(out);
                            unescape_into(out, name);
                            self.key_end(out, key_active);
                            out.push_str(": ");
                            if kind == b"fn" {
                                out.push_str("[Function: ");
                                unescape_into(out, name);
                                out.push_str("]");
                            } else if kind == b"class" {
                                out.push_str("[Class: ");
                                unescape_into(out, name);
                                out.push_str("]");
                            } else if kind == b"enum" {
                                out.push_str("[Enum: ");
                                unescape_into(out, name);
                                out.push_str("]");
                            } else if kind == b"null" {
                                self.fmt_null(out);
                            } else if let Some(value) = kind.strip_prefix(b"int=") {
                                self.num_i64(out, parse_i64_dec(value));
                            } else if let Some(value) = kind.strip_prefix(b"bool=") {
                                self.boolean(
                                    out,
                                    if trim_bytes(value) == b"true" {
                                        "true"
                                    } else {
                                        "false"
                                    },
                                );
                            } else if let Some(value) = kind.strip_prefix(b"float=") {
                                self.num_float(out, f64::from_bits(parse_u64_dec(value)));
                            } else if let Some(value) = kind.strip_prefix(b"str=") {
                                self.paint_begin(out, "32");
                                if value.contains(&b'\\') {
                                    unescape_into(out, value);
                                } else {
                                    out.push_lossy(value);
                                }
                                self.paint_end(out);
                            } else {
                                out.push_str("<unknown>");
                            }
                        }
                        None => out.push_str("<unknown>"),
                    }
                }
                if index == rest.len() {
                    break;
                }
                start = index + 1;
            }
            index += 1;
        }
        if first {
            out.len = mark;
            out.push_str("] {}");
        } else {
            out.push_str(" }");
        }
    }

    fn fmt_enum_ptr(&mut self, out: &mut ByteBuf, ptr: usize, hint: Option<u64>, depth: usize) {
        if depth >= PRETTY_MAX_DEPTH {
            out.push_str("...");
            return;
        }
        if self.contains(ptr) {
            out.push_str("<cycle>");
            return;
        }
        let variant = safe_word(ptr, 16).unwrap_or(0);
        let enu = match enum_inst_of(ptr) {
            Some((found, _)) => found,
            None => hint.unwrap_or(u64::MAX),
        };
        self.push_key(ptr);
        match enum_schema_ptr_of(enu, variant) {
            None => out.push_str("Unknown"),
            Some(schema_ptr) => {
                let desc = str_bytes(schema_ptr as *const u8);
                let (name_raw, kinds_raw) = match split_once_byte(desc, b':') {
                    Some((name, kinds)) => (name, Some(kinds)),
                    None => (&desc[..], None),
                };
                out.push_lossy(short_name_of(trim_bytes(name_raw)));
                if let Some(kinds) = kinds_raw {
                    out.push_str("(");
                    let mut start = 0usize;
                    let mut index = 0usize;
                    let mut slot_at = 0usize;
                    loop {
                        if index == kinds.len() || kinds[index] == b',' {
                            if slot_at > 0 {
                                out.push_str(", ");
                            }
                            let kind = trim_bytes(&kinds[start..index]);
                            let (ekind, aux) = field_kind_of(kind);
                            let slot = safe_word(ptr, 24 + slot_at * 8).unwrap_or(0);
                            self.fmt_elem(out, ekind, aux, slot, depth + 1);
                            slot_at += 1;
                            if index == kinds.len() {
                                break;
                            }
                            start = index + 1;
                        }
                        index += 1;
                    }
                    out.push_str(")");
                }
            }
        }
        self.pop_key();
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_print_val(bits: u64, tag: u64) {
    let tag = tag as u32;
    let mut out = ByteBuf::new();
    match tag {
        TAG_INT => dec_i64_into(&mut out, bits as i64),
        PRINT_TAG_UINT => dec_u64_into(&mut out, bits),
        TAG_BOOL => out.push_str(if bits != 0 { "true" } else { "false" }),
        TAG_FLOAT => float_into(&mut out, f64::from_bits(bits)),
        TAG_STR => str_payload_into(&mut out, bits as usize),
        _ => {
            if bits == 0 {
                out.push_str("null");
            } else if let Some(addr) = any_box_addr(bits) {
                let payload = box_payload(addr);
                match bits & ANY_BOX_MASK {
                    ANY_BOX_INT => dec_i64_into(&mut out, payload as i64),
                    ANY_BOX_BOOL => out.push_str(if payload != 0 { "true" } else { "false" }),
                    ANY_BOX_FLOAT => float_into(&mut out, f64::from_bits(payload)),
                    ANY_BOX_STR => str_payload_into(&mut out, payload as usize),
                    _ => {
                        let mut walk = PrettyWalk {
                            stack: [0; 8],
                            len: 0,
                            color: pretty_color_on_stdout(),
                        };
                        walk.fmt_any(&mut out, bits, 0);
                    }
                }
            } else {
                let mut walk = PrettyWalk {
                    stack: [0; 8],
                    len: 0,
                    color: pretty_color_on_stdout(),
                };
                walk.fmt_any(&mut out, bits, 0);
            }
        }
    }
    let _ = unsafe { __rnx_stdout_write_all(out.ptr, out.len as u64) };
    out.free();
}

fn str_from_buf(out: &mut ByteBuf) -> *mut u8 {
    let made = alloc_str_bytes(out.as_slice());
    out.free();
    made
}

// Hosted rnx_any_to_str dispatch (native/string.rs) on this crate's
// vocabulary: boxed scalar markers render directly, a boxed string
// returns its retained payload, and every other word takes the walker
// text the print_val pretty arm produces (no trailing newline).
// Floats use the path-B Display rule above, not the hosted integral
// .1 rule (the 10ci decision).
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_any_to_str(any: u64) -> *mut u8 {
    if let Some(addr) = any_box_addr(any) {
        let payload = box_payload(addr);
        match any & ANY_BOX_MASK {
            ANY_BOX_INT => {
                let mut out = ByteBuf::new();
                dec_i64_into(&mut out, payload as i64);
                return str_from_buf(&mut out);
            }
            ANY_BOX_BOOL => {
                return alloc_str_bytes(if payload != 0 { b"true" } else { b"false" });
            }
            ANY_BOX_FLOAT => {
                let mut out = ByteBuf::new();
                float_into(&mut out, f64::from_bits(payload));
                return str_from_buf(&mut out);
            }
            ANY_BOX_STR => {
                if payload == 0 {
                    return alloc_str_bytes(b"null");
                }
                retain(payload as *mut u8);
                return payload as *mut u8;
            }
            _ => {}
        }
    }
    let mut out = ByteBuf::new();
    let mut walk = PrettyWalk {
        stack: [0; 8],
        len: 0,
        color: false,
    };
    walk.fmt_any(&mut out, any, 0);
    str_from_buf(&mut out)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_int_to_str(val: i64) -> *mut u8 {
    let mut out = ByteBuf::new();
    dec_i64_into(&mut out, val);
    str_from_buf(&mut out)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_uint_to_str(val: u64) -> *mut u8 {
    let mut out = ByteBuf::new();
    dec_u64_into(&mut out, val);
    str_from_buf(&mut out)
}

// Floats keep the plain Display spelling above, not the hosted integral
// .1 rule (the 10ci decision), matching rnx_any_to_str.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_float_to_str(bits: u64) -> *mut u8 {
    let mut out = ByteBuf::new();
    float_into(&mut out, f64::from_bits(bits));
    str_from_buf(&mut out)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_float32_to_str(v: f32) -> *mut u8 {
    let mut out = ByteBuf::new();
    let _ = core::fmt::Write::write_fmt(&mut ByteBufWriter(&mut out), format_args!("{v}"));
    str_from_buf(&mut out)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_bool_to_str(val: i64) -> *mut u8 {
    alloc_str_bytes(if val != 0 { b"true" } else { b"false" })
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_alloc(size: u64, align: u64) -> *mut u8 {
    unsafe { alloc_bytes(size as usize, align as usize) }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_free(ptr: *mut u8, size: u64) {
    if !ptr.is_null() {
        heap_forget(ptr as usize);
    }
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
pub unsafe extern "C" fn rnx_async_reject(reason: u64, _error: i64) -> i64 {
    if reason != 0 {
        let copy = alloc_str_bytes(str_bytes(reason as *const u8));
        if !copy.is_null() {
            unsafe { PENDING_ERROR = copy as u64 };
        }
    }
    1
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_error_take_last() -> i64 {
    0
}

// No ingest producer exists on wasi, so the hosted handle table is always
// empty here and every release takes the hosted absent-handle branch (0).
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_error_record_release(_handle: i64) -> i64 {
    0
}

// Scheduler, sync-cell, and spawn substrate (hosted scheduler.rs and
// native/sync.rs semantics on one thread). Preview1 has one thread, so
// hosted shards, owners, and wake slots collapse: every task's owner is
// the running thread, a signal can only queue work for a later drain on
// this thread, and ready order is signal order (the hosted seq order
// for a single owner). Spawn runs its closure to completion inline; the
// value and outcome tables keep the hosted join shapes. Native futures
// have no producer here (see __rnx_future_cancel); timers ride the
// preview1 monotonic clock and poll_oneoff clock subscriptions.

const SYNC_CELL_CAP: usize = 8192;
static mut SYNC_CELLS: [(i64, i64, bool); SYNC_CELL_CAP] = [(0, 0, false); SYNC_CELL_CAP];

fn sync_cell_ptr(id: i64) -> *mut i64 {
    let table = unsafe { &mut *core::ptr::addr_of_mut!(SYNC_CELLS) };
    let mut free_at = None;
    for entry in table.iter_mut() {
        if entry.2 {
            if entry.0 == id {
                return &mut entry.1;
            }
        } else if free_at.is_none() {
            free_at = Some(entry);
        }
    }
    match free_at {
        Some(entry) => {
            entry.0 = id;
            entry.1 = 0;
            entry.2 = true;
            &mut entry.1
        }
        None => fail("sync cell table full"),
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_sync_atomic_get(id: i64) -> i64 {
    unsafe { sync_cell_ptr(id).read() }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_sync_atomic_set(id: i64, val: i64) {
    unsafe { sync_cell_ptr(id).write(val) };
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_sync_atomic_fetch_add(id: i64, delta: i64) -> i64 {
    let cell = sync_cell_ptr(id);
    let old = unsafe { cell.read() };
    unsafe { cell.write(old.wrapping_add(delta)) };
    old
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_sync_atomic_cas(id: i64, expected: i64, new_val: i64) -> bool {
    let cell = sync_cell_ptr(id);
    if unsafe { cell.read() } == expected {
        unsafe { cell.write(new_val) };
        true
    } else {
        false
    }
}

// Hosted evict resets the cell and frees its slot. The hosted mutex and
// condvar removals stay vacuous here: no @std/sync producer exists on
// this target, so those tables are never populated.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn __rnx_sync_evict(id: i64) {
    let table = unsafe { &mut *core::ptr::addr_of_mut!(SYNC_CELLS) };
    for entry in table.iter_mut() {
        if entry.2 && entry.0 == id {
            *entry = (0, 0, false);
            return;
        }
    }
}

const SCHED_TASK_CAP: usize = 1024;
const SCHED_READY_CAP: usize = 1024;
static mut SCHED_TASKS: [(i64, u64, bool, bool); SCHED_TASK_CAP] = [(0, 0, false, false); SCHED_TASK_CAP];
static mut SCHED_READY: [(i64, u64, u64, i64, i64, bool, i64, i64, u64); SCHED_READY_CAP] =
    [(0, 0, 0, 0, 0, false, 0, 0, 0); SCHED_READY_CAP];
static mut SCHED_READY_LEN: usize = 0;
static mut NEXT_SCHED_ID: i64 = 1;

fn sched_next_id() -> i64 {
    let cell = unsafe { &mut *core::ptr::addr_of_mut!(NEXT_SCHED_ID) };
    let id = *cell;
    *cell = id.wrapping_add(1);
    id
}

fn sched_ready_len() -> usize {
    unsafe { core::ptr::addr_of!(SCHED_READY_LEN).read() }
}

fn sched_register_task(closure: u64, arity3: bool) -> i64 {
    if closure == 0 {
        return -1;
    }
    unsafe { rnx_retain(closure as *mut u8) };
    let id = sched_next_id();
    let table = unsafe { &mut *core::ptr::addr_of_mut!(SCHED_TASKS) };
    for entry in table.iter_mut() {
        if !entry.3 {
            *entry = (id, closure, arity3, true);
            return id;
        }
    }
    fail("scheduler task table full");
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn __rnx_sched_register(closure: u64) -> i64 {
    sched_register_task(closure, false)
}

fn sched_task_take(task: i64) -> Option<(u64, bool)> {
    let table = unsafe { &mut *core::ptr::addr_of_mut!(SCHED_TASKS) };
    for entry in table.iter_mut() {
        if entry.3 && entry.0 == task {
            let taken = (entry.1, entry.2);
            *entry = (0, 0, false, false);
            return Some(taken);
        }
    }
    None
}

fn sched_task_pending(task: i64) -> bool {
    let table = unsafe { &*core::ptr::addr_of!(SCHED_TASKS) };
    table.iter().any(|entry| entry.3 && entry.0 == task)
}

fn sched_ready_push(
    task: i64,
    box_ptr: u64,
    value: u64,
    err: i64,
    error: i64,
    arity3: bool,
    pool_id: i64,
    pool_handle: i64,
    ret_tag: u64,
) {
    let len = sched_ready_len();
    if len >= SCHED_READY_CAP {
        fail("scheduler ready table full");
    }
    let ready = unsafe { &mut *core::ptr::addr_of_mut!(SCHED_READY) };
    ready[len] = (task, box_ptr, value, err, error, arity3, pool_id, pool_handle, ret_tag);
    unsafe { core::ptr::addr_of_mut!(SCHED_READY_LEN).write(len + 1) };
}

fn sched_signal_task(task: i64, value: u64, err: i64, error: i64) -> i64 {
    let Some((box_ptr, arity3)) = sched_task_take(task) else {
        return -1;
    };
    sched_retain_value(value);
    sched_ready_push(task, box_ptr, value, err, error, arity3, 0, 0, 0);
    0
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn __rnx_sched_signal(task: i64, value: u64, err: i64) -> i64 {
    sched_signal_task(task, value, err, 0)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn __rnx_sched_signal_error(task: i64, value: u64, err: i64, error: i64) -> i64 {
    sched_signal_task(task, value, err, error)
}

// Timer entries: (id, task_id, seq, value, err, deadline_ns, active).
// Deadlines ride the raw preview1 monotonic clock (comparisons only, so
// no anchor is needed) and saturate instead of overflowing: hosted adds
// a Duration to Instant, which panics past its range, and a saturated
// deadline simply never becomes due inside any probe-scale wait.
const SCHED_TIMER_CAP: usize = 1024;
static mut SCHED_TIMERS: [(i64, i64, u64, u64, i64, u64, bool); SCHED_TIMER_CAP] =
    [(0, 0, 0, 0, 0, 0, false); SCHED_TIMER_CAP];
static mut NEXT_TIMER_SEQ: u64 = 1;

fn sched_next_timer_seq() -> u64 {
    let cell = unsafe { &mut *core::ptr::addr_of_mut!(NEXT_TIMER_SEQ) };
    let seq = *cell;
    *cell = seq.wrapping_add(1);
    seq
}

// Hosted retain_value (scheduler.rs): boxed words retain through the
// box cell, raw heap words retain through the header count directly.
// Wasi strings carry no registry entry, so rnx_any_retain alone would
// skip a raw String word entirely and the timer would hold a freed
// payload by promotion time.
fn sched_retain_value(value: u64) {
    if any_box_addr(value).is_some() {
        unsafe { rnx_any_retain(value) };
    } else if heap_kind(value).is_some() || sched_raw_str(value) {
        retain(value as *mut u8);
    }
}

fn sched_release_value(value: u64) {
    if any_box_addr(value).is_some() {
        unsafe { rnx_any_release(value) };
    } else if heap_kind(value) == Some(HEAP_STR) || sched_raw_str(value) {
        release_str(value as *mut u8);
    } else if heap_kind(value).is_some() {
        unsafe { rnx_any_release(value) };
    }
}

fn sched_raw_str(value: u64) -> bool {
    if value == 0 || value % 8 != 0 {
        return false;
    }
    let Some(bytes) = safe_str_bytes(value as usize) else {
        return false;
    };
    let end = value as usize + STR_HEADER + bytes.len();
    end < mem_size() && unsafe { *(end as *const u8) } == 0
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn __rnx_sched_after(task: i64, ms: i64, value: u64, err: i64) -> i64 {
    if !sched_task_pending(task) {
        return -1;
    }
    let id = sched_next_id();
    let seq = sched_next_timer_seq();
    let delay_ns = (ms.max(0) as u64).saturating_mul(1_000_000);
    let deadline = wasi::clock_monotonic_nanos().saturating_add(delay_ns);
    sched_retain_value(value);
    let table = unsafe { &mut *core::ptr::addr_of_mut!(SCHED_TIMERS) };
    for entry in table.iter_mut() {
        if !entry.6 {
            *entry = (id, task, seq, value, err, deadline, true);
            return id;
        }
    }
    fail("scheduler timer table full");
}

fn sched_timer_take_due() -> Option<(i64, u64, i64, u64)> {
    let now = wasi::clock_monotonic_nanos();
    let table = unsafe { &mut *core::ptr::addr_of_mut!(SCHED_TIMERS) };
    let mut best: Option<usize> = None;
    for (index, entry) in table.iter().enumerate() {
        if entry.6 && entry.5 <= now {
            match best {
                None => best = Some(index),
                Some(at) => {
                    let cur = table[at];
                    if (entry.5, entry.2, entry.0) < (cur.5, cur.2, cur.0) {
                        best = Some(index);
                    }
                }
            }
        }
    }
    let at = best?;
    let entry = table[at];
    table[at] = (0, 0, 0, 0, 0, 0, false);
    Some((entry.1, entry.3, entry.4, entry.5))
}

fn sched_promote_due() {
    while let Some((task, value, err, _)) = sched_timer_take_due() {
        match sched_task_take(task) {
            Some((box_ptr, _)) => sched_ready_push(task, box_ptr, value, err, 0, false, 0, 0, 0),
            None => sched_release_value(value),
        }
    }
}

fn sched_earliest_timer_delta() -> Option<u64> {
    let now = wasi::clock_monotonic_nanos();
    let table = unsafe { &*core::ptr::addr_of!(SCHED_TIMERS) };
    let mut best: Option<u64> = None;
    for entry in table.iter() {
        if entry.6 {
            let delta = entry.5.saturating_sub(now);
            match best {
                None => best = Some(delta),
                Some(cur) => {
                    if delta < cur {
                        best = Some(delta);
                    }
                }
            }
        }
    }
    best
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn __rnx_sched_cancel(id: i64) -> i64 {
    let mut found = false;
    let mut timer_value: Option<u64> = None;
    let mut pending_box: Option<u64> = None;
    let mut ready_box: Option<u64> = None;
    let mut ready_value: Option<u64> = None;
    {
        let table = unsafe { &mut *core::ptr::addr_of_mut!(SCHED_TIMERS) };
        for entry in table.iter_mut() {
            if entry.6 && entry.0 == id {
                found = true;
                timer_value = Some(entry.3);
                *entry = (0, 0, 0, 0, 0, 0, false);
                break;
            }
        }
    }
    if let Some((box_ptr, _)) = sched_task_take(id) {
        found = true;
        pending_box = Some(box_ptr);
    }
    {
        let len = sched_ready_len();
        let ready = unsafe { &mut *core::ptr::addr_of_mut!(SCHED_READY) };
        let mut at = 0usize;
        while at < len {
            if ready[at].0 == id {
                found = true;
                ready_box = Some(ready[at].1);
                ready_value = Some(ready[at].2);
                let mut i = at + 1;
                while i < len {
                    ready[i - 1] = ready[i];
                    i += 1;
                }
                unsafe { core::ptr::addr_of_mut!(SCHED_READY_LEN).write(len - 1) };
                break;
            }
            at += 1;
        }
    }
    if let Some(value) = timer_value {
        sched_release_value(value);
    }
    unsafe {
        if let Some(box_ptr) = pending_box {
            rnx_closure_release(box_ptr as *mut u8);
        }
        if let Some(box_ptr) = ready_box {
            rnx_closure_release(box_ptr as *mut u8);
        }
    }
    if let Some(value) = ready_value {
        sched_release_value(value);
    }
    if found {
        0
    } else {
        -1
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn __rnx_sched_poke() -> i64 {
    1
}

fn sched_ready_pop() -> Option<(u64, u64, i64, i64, bool, i64, u64)> {
    let len = sched_ready_len();
    if len == 0 {
        return None;
    }
    let ready = unsafe { &mut *core::ptr::addr_of_mut!(SCHED_READY) };
    let head = ready[0];
    let mut i = 1usize;
    while i < len {
        ready[i - 1] = ready[i];
        i += 1;
    }
    unsafe { core::ptr::addr_of_mut!(SCHED_READY_LEN).write(len - 1) };
    Some((head.1, head.2, head.3, head.4, head.5, head.7, head.8))
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn __rnx_sched_drain(max: i64) -> i64 {
    let mut count = 0i64;
    while count < max {
        sched_promote_due();
        let Some((box_ptr, value, err, error, with_error, pool_handle, ret_tag)) = sched_ready_pop()
        else {
            break;
        };
        if pool_handle != 0 {
            let argv = [value];
            let argc = if err != 0 { 1 } else { 0 };
            sched_retain_value(value);
            let out = sched_closure_invoke_many(box_ptr as *mut u8, argv.as_ptr(), argc);
            unsafe { rnx_closure_release(box_ptr as *mut u8) };
            sched_release_value(value);
            let boxed = unsafe { rnx_any_box(ret_tag, out) };
            pool_store_result(pool_handle, boxed);
            count += 1;
            continue;
        }
        let argv = [value, err as u64, error as u64];
        let argc = if with_error { 3 } else { 2 };
        // Callbacks borrow the delivered word and may store it (a
        // promise _reason field is the proven case); hold one extra
        // ref across the invoke so the ready release cannot free the
        // payload while the borrowed copy is still reachable.
        sched_retain_value(value);
        unsafe {
            sched_closure_invoke_many(box_ptr as *mut u8, argv.as_ptr(), argc);
            rnx_closure_release(box_ptr as *mut u8);
        }
        sched_release_value(value);
        count += 1;
    }
    count
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn __rnx_sched_wait_activity(timeout_ms: i64) -> i64 {
    if sched_ready_len() > 0 {
        return 1;
    }
    let mut wake_delta: Option<u64> = if timeout_ms < 0 {
        None
    } else {
        Some((timeout_ms as u64).saturating_mul(1_000_000))
    };
    if let Some(timer_delta) = sched_earliest_timer_delta() {
        wake_delta = Some(match wake_delta {
            Some(bound) => bound.min(timer_delta),
            None => timer_delta,
        });
    }
    match wake_delta {
        None => loop {
            wasi::sleep_nanos(100_000_000);
            if sched_ready_len() > 0 {
                return 1;
            }
        },
        Some(0) => {
            if sched_ready_len() > 0 {
                1
            } else {
                0
            }
        }
        Some(delta) => {
            wasi::sleep_nanos(delta);
            if sched_ready_len() > 0 {
                1
            } else {
                0
            }
        }
    }
}

// Native futures are created only by __rnx_future_start, which has no
// wasi producer, so every id reaching cancel is unknown here and takes
// the hosted -1 branch.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn __rnx_future_cancel(_id: i64) -> i64 {
    -1
}

const POOL_CAP: usize = 64;
static mut POOLS: [(i64, i64, bool); POOL_CAP] = [(0, 0, false); POOL_CAP];
const POOL_RESULT_CAP: usize = 512;
static mut POOL_RESULTS: [(i64, u64, bool); POOL_RESULT_CAP] = [(0, 0, false); POOL_RESULT_CAP];

fn pool_store_result(handle: i64, boxed: u64) {
    let table = unsafe { &mut *core::ptr::addr_of_mut!(POOL_RESULTS) };
    for entry in table.iter_mut() {
        if !entry.2 {
            *entry = (handle, boxed, true);
            return;
        }
    }
    let mut i = 1usize;
    while i < POOL_RESULT_CAP {
        table[i - 1] = table[i];
        i += 1;
    }
    table[POOL_RESULT_CAP - 1] = (handle, boxed, true);
}

fn pool_drop_queued(id: i64) {
    let len = sched_ready_len();
    let ready = unsafe { &mut *core::ptr::addr_of_mut!(SCHED_READY) };
    let mut write_at = 0usize;
    let mut read_at = 0usize;
    while read_at < len {
        let entry = ready[read_at];
        if entry.7 != 0 && entry.6 == id {
            unsafe {
                rnx_closure_release(entry.1 as *mut u8);
            }
            sched_release_value(entry.2);
        } else {
            ready[write_at] = entry;
            write_at += 1;
        }
        read_at += 1;
    }
    unsafe { core::ptr::addr_of_mut!(SCHED_READY_LEN).write(write_at) };
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_thread_pool_init(id: i64, workers: i64) {
    let want = workers.max(1);
    let table = unsafe { &mut *core::ptr::addr_of_mut!(POOLS) };
    for entry in table.iter_mut() {
        if entry.2 && entry.0 == id {
            if entry.1 != want {
                entry.1 = want;
                pool_drop_queued(id);
            }
            return;
        }
    }
    for entry in table.iter_mut() {
        if !entry.2 {
            *entry = (id, want, true);
            return;
        }
    }
    fail("thread pool table full");
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_thread_pool_submit_closure(
    id: i64,
    bbox: u64,
    arg: i64,
    has_arg: i64,
    ret_tag: u64,
) -> u32 {
    if bbox == 0 {
        return 0;
    }
    unsafe { rnx_retain(bbox as *mut u8) };
    let handle = sched_next_id();
    sched_retain_value(arg as u64);
    sched_ready_push(handle, bbox, arg as u64, has_arg, 0, false, id, handle, ret_tag);
    handle as u32
}

const CHANNEL_ITEM_CAP: usize = 4096;
static mut CHANNEL_ITEMS: [(i64, u64, bool); CHANNEL_ITEM_CAP] = [(0, 0, false); CHANNEL_ITEM_CAP];

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_sync_channel_send_obj(id: i64, ptr: *mut u8, _size: i64, _dtor: u32) {
    if !ptr.is_null() {
        unsafe { rnx_retain(ptr) };
    }
    let table = unsafe { &mut *core::ptr::addr_of_mut!(CHANNEL_ITEMS) };
    for entry in table.iter_mut() {
        if !entry.2 {
            *entry = (id, ptr as u64, true);
            return;
        }
    }
    fail("sync channel table full");
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_sync_channel_recv(id: i64) -> i64 {
    let table = unsafe { &mut *core::ptr::addr_of_mut!(CHANNEL_ITEMS) };
    for index in 0..CHANNEL_ITEM_CAP {
        if table[index].2 && table[index].0 == id {
            let word = table[index].1;
            let mut i = index + 1;
            while i < CHANNEL_ITEM_CAP {
                table[i - 1] = table[i];
                i += 1;
            }
            table[CHANNEL_ITEM_CAP - 1] = (0, 0, false);
            return word as i64;
        }
    }
    0
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_os_cpu_count() -> i64 {
    1
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_string_slice(s: *const u8, start: i64, end: i64) -> *mut u8 {
    let text = unsafe { core::str::from_utf8_unchecked(str_bytes(s)) };
    let total = text.chars().count() as i64;
    let lo = start.clamp(0, total) as usize;
    let hi = end.clamp(0, total) as usize;
    if lo >= hi {
        return alloc_str_bytes(b"");
    }
    let mut start_b = text.len();
    let mut end_b = text.len();
    let mut ci = 0usize;
    for (b, _) in text.char_indices() {
        if ci == lo {
            start_b = b;
        }
        if ci == hi {
            end_b = b;
            break;
        }
        ci += 1;
    }
    if ci < hi {
        end_b = text.len();
    }
    if start_b > end_b {
        start_b = end_b;
    }
    alloc_str_bytes(&text.as_bytes()[start_b..end_b])
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_string_split(s: *const u8, needle: *const u8) -> *mut u8 {
    let text = unsafe { core::str::from_utf8_unchecked(str_bytes(s)) };
    let nd = unsafe { core::str::from_utf8_unchecked(str_bytes(needle)) };
    let out = array_new(0, 8);
    if out.is_null() {
        return out;
    }
    if nd.is_empty() {
        let mut buf = [0u8; 4];
        for c in text.chars() {
            let part = alloc_str_bytes(c.encode_utf8(&mut buf).as_bytes());
            array_push(out, part as u64, 8);
        }
        return out;
    }
    let mut start = 0usize;
    for (i, _) in text.match_indices(nd) {
        let part = alloc_str_bytes(&text.as_bytes()[start..i]);
        array_push(out, part as u64, 8);
        start = i + nd.len();
    }
    let part = alloc_str_bytes(&text.as_bytes()[start..]);
    array_push(out, part as u64, 8);
    out
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_array_pop(arr: *mut u8, elem_size: i64) -> i64 {
    array_pop(arr, elem_size.max(0) as usize) as i64
}

const TAG_GENREF: u64 = 9;

fn closure_code_of(fid: u64) -> Option<u64> {
    let table = unsafe { &*core::ptr::addr_of!(CLOSURE_CODE) };
    for entry in table.iter() {
        if entry.2 && entry.0 == fid {
            return Some(entry.1);
        }
    }
    None
}

#[allow(clippy::too_many_arguments)]
fn sched_closure_call(code: u64, words: &[u64]) -> u64 {
    unsafe {
        match words.len() {
            0 => {
                let f: unsafe extern "C" fn() -> u64 = core::mem::transmute(code as usize);
                f()
            }
            1 => {
                let f: unsafe extern "C" fn(u64) -> u64 = core::mem::transmute(code as usize);
                f(words[0])
            }
            2 => {
                let f: unsafe extern "C" fn(u64, u64) -> u64 = core::mem::transmute(code as usize);
                f(words[0], words[1])
            }
            3 => {
                let f: unsafe extern "C" fn(u64, u64, u64) -> u64 = core::mem::transmute(code as usize);
                f(words[0], words[1], words[2])
            }
            4 => {
                let f: unsafe extern "C" fn(u64, u64, u64, u64) -> u64 = core::mem::transmute(code as usize);
                f(words[0], words[1], words[2], words[3])
            }
            5 => {
                let f: unsafe extern "C" fn(u64, u64, u64, u64, u64) -> u64 =
                    core::mem::transmute(code as usize);
                f(words[0], words[1], words[2], words[3], words[4])
            }
            6 => {
                let f: unsafe extern "C" fn(u64, u64, u64, u64, u64, u64) -> u64 =
                    core::mem::transmute(code as usize);
                f(words[0], words[1], words[2], words[3], words[4], words[5])
            }
            7 => {
                let f: unsafe extern "C" fn(u64, u64, u64, u64, u64, u64, u64) -> u64 =
                    core::mem::transmute(code as usize);
                f(words[0], words[1], words[2], words[3], words[4], words[5], words[6])
            }
            _ => {
                let f: unsafe extern "C" fn(u64, u64, u64, u64, u64, u64, u64, u64) -> u64 =
                    core::mem::transmute(code as usize);
                f(words[0], words[1], words[2], words[3], words[4], words[5], words[6], words[7])
            }
        }
    }
}

fn sched_closure_invoke_many(box_ptr: *mut u8, argv: *const u64, argc: usize) -> u64 {
    if box_ptr.is_null() {
        fail("bad closure");
    }
    let ncaps = closure_box_ncaps(box_ptr);
    if ncaps > 0 {
        let base = CLOSURE_CAPTURE_BASE + (ncaps - 1).wrapping_mul(16);
        if read_u64(box_ptr, base) == TAG_GENREF
            && unsafe { rnx_genref_get_borrowed(read_u64(box_ptr, base + 8)) } == 0
        {
            return 0;
        }
    }
    if ncaps > 8 {
        fail("bad closure");
    }
    let fid = read_u64(box_ptr, 8);
    let Some(code) = closure_code_of(fid) else {
        fail("unknown closure");
    };
    if ncaps + argc > 8 {
        fail("callback has too many arguments and captures");
    }
    if argc > 0 && argv.is_null() {
        fail("callback argument pointer is null");
    }
    let mut full = [0u64; 8];
    if argc > 0 {
        full[..argc].copy_from_slice(unsafe { core::slice::from_raw_parts(argv, argc) });
    }
    for i in 0..ncaps {
        let base = CLOSURE_CAPTURE_BASE + i.wrapping_mul(16);
        let mut val = read_u64(box_ptr, base + 8);
        if read_u64(box_ptr, base) == TAG_GENREF {
            val = unsafe { rnx_genref_get_borrowed(val) };
        }
        full[argc + i] = val;
    }
    sched_closure_call(code, &full[..argc + ncaps])
}

const THREAD_VALUE_CAP: usize = 512;
static mut THREAD_VALUES: [(i64, u64, bool); THREAD_VALUE_CAP] = [(0, 0, false); THREAD_VALUE_CAP];
static mut NEXT_THREAD_ID: i64 = 1;

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_thread_spawn_closure(box_ptr: *mut u8, ret_tag: u64) -> i64 {
    if box_ptr.is_null() {
        return -1;
    }
    unsafe { rnx_retain(box_ptr) };
    let id_cell = unsafe { &mut *core::ptr::addr_of_mut!(NEXT_THREAD_ID) };
    let id = *id_cell;
    *id_cell = id.wrapping_add(1);
    let out = sched_closure_invoke_many(box_ptr, core::ptr::null(), 0);
    let boxed = unsafe { rnx_any_box(ret_tag, out) };
    unsafe { rnx_closure_release(box_ptr) };
    let table = unsafe { &mut *core::ptr::addr_of_mut!(THREAD_VALUES) };
    let mut slot = None;
    for entry in table.iter_mut() {
        if !entry.2 {
            slot = Some(entry);
            break;
        }
    }
    match slot {
        Some(entry) => *entry = (id, boxed, true),
        None => {
            let mut i = 1usize;
            while i < THREAD_VALUE_CAP {
                table[i - 1] = table[i];
                i += 1;
            }
            table[THREAD_VALUE_CAP - 1] = (id, boxed, true);
        }
    }
    id
}

static mut PENDING_ERROR: u64 = 0;

static mut ERROR_NAMES: [(u64, usize, bool); NOTE_CAP] = [(0, 0, false); NOTE_CAP];

fn error_is_object(w: u64) -> bool {
    w & 1 == 1
}

fn error_names_table() -> &'static mut [(u64, usize, bool); NOTE_CAP] {
    unsafe { &mut *core::ptr::addr_of_mut!(ERROR_NAMES) }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_error_set(payload: u64) {
    unsafe {
        PENDING_ERROR = payload;
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_error_take() -> u64 {
    unsafe { core::ptr::replace(core::ptr::addr_of_mut!(PENDING_ERROR), 0) }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_error_class(w: u64) -> u64 {
    if !error_is_object(w) {
        return 0;
    }
    obj_class_of(w ^ 1)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_error_unbox(w: u64) -> u64 {
    if error_is_object(w) {
        w ^ 1
    } else {
        0
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_error_str(w: u64) -> u64 {
    if error_is_object(w) {
        let id = obj_class_of(w ^ 1);
        if id == 0 {
            return alloc_str_bytes(b"<object>") as u64;
        }
        if let Some(p) = note_lookup(error_names_table(), id) {
            return p as u64;
        }
        let p = match type_name_ptr_of(id) {
            Some(name) => alloc_str_bytes(str_bytes(name as *const u8)) as u64,
            None => alloc_str_bytes(b"<object>") as u64,
        };
        note_insert(error_names_table(), id, p as usize);
        return p;
    }
    if w == 0 {
        return alloc_str_bytes(b"") as u64;
    }
    w
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_error_release(w: u64) {
    if w == 0 {
        return;
    }
    if error_is_object(w) {
        unsafe { rnx_any_release(w ^ 1) };
    } else {
        release_str(w as *mut u8);
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_report_uncaught(w: u64) -> i32 {
    if w == 0 {
        return 0;
    }
    wasi::write_error_str("Uncaught exception: ");
    if error_is_object(w) {
        let id = obj_class_of(w ^ 1);
        if id == 0 {
            wasi::write_error_str("<object>");
        } else {
            match type_name_ptr_of(id) {
                Some(name) => wasi::write_error_bytes(str_bytes(name as *const u8)),
                None => wasi::write_error_str("<object>"),
            }
        }
    } else {
        wasi::write_error_bytes(str_bytes(w as *const u8));
    }
    wasi::write_error_str("\n");
    if !error_is_object(w) {
        release_str(w as *mut u8);
    }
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
pub unsafe extern "C" fn rnx_release(
    ptr: *mut u8,
    instance_size: u64,
    dtor: Option<unsafe extern "C" fn(u64) -> u64>,
) {
    if ptr.is_null() {
        return;
    }
    if release(ptr) {
        if let Some(run) = dtor {
            unsafe { run(ptr as u64) };
        }
        heap_forget(ptr as usize);
        unsafe { free_bytes(ptr, instance_size as usize) };
    }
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

fn destroy_tracked_array(ptr: *mut u8, elem_size: u64, aux2: u64) {
    let elem_size = elem_size as usize;
    let len = arr_len(ptr);
    let cap = arr_cap(ptr);
    let data = arr_data(ptr);
    if !data.is_null() {
        if let Some(run) = capture_desc_fn(aux2) {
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
        unsafe { free_bytes(data, cap.wrapping_mul(elem_size)) };
    }
    unsafe { free_bytes(ptr, ARR_HEADER) };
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
        let tracked = heap_tracked(any as usize);
        match kind {
            HEAP_ARRAY => {
                if release(ptr) {
                    heap_forget(any as usize);
                    let (_, aux1, aux2) = tracked.unwrap_or((kind, 8, 0));
                    destroy_tracked_array(ptr, aux1, aux2);
                }
            }
            HEAP_STR => release_str(ptr),
            HEAP_BOX => {
                if release(ptr) {
                    heap_forget(any as usize);
                    let ncaps = closure_box_ncaps(ptr);
                    unsafe {
                        closure_dtor(ptr as u64);
                        free_bytes(ptr, closure_box_size(ncaps));
                    }
                }
            }
            HEAP_OBJ | HEAP_ENUM => {
                if release(ptr) {
                    heap_forget(any as usize);
                    let (_, aux1, aux2) = tracked.unwrap_or((kind, 0, 0));
                    if let Some(run) = capture_desc_fn(aux1) {
                        unsafe { run(any) };
                    }
                    unsafe { free_bytes(ptr, aux2 as usize) };
                }
            }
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
    note_array_kind_store(ptr as usize, kind, aux);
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
pub unsafe extern "C" fn rnx_array_get_unchecked(
    arr: *const u8,
    index: u64,
    elem_size: u64,
) -> u64 {
    array_get_unchecked(arr, index as usize, elem_size as usize)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_array_sync_from_any(
    dst_addr: u64,
    src_addr: u64,
    tag: u64,
    elem_size: u64,
) {
    if dst_addr == 0 || src_addr == 0 || elem_size == 0 {
        return;
    }
    let dst = dst_addr as *mut u8;
    let src = src_addr as *const u8;
    let elem_size = elem_size as usize;
    let is_str = tag == TAG_STR as u64;
    let narrow = |raw: u64| -> u64 {
        if tag == TAG_FLOAT as u64 && elem_size == 4 {
            (f64::from_bits(raw) as f32).to_bits() as u64
        } else {
            raw
        }
    };
    let unbox_any = |boxed: u64| -> u64 {
        if is_str {
            let raw = unsafe { rnx_any_unbox_heap(boxed) };
            if raw != 0 && raw % 8 == 0 {
                retain(raw as *mut u8);
            }
            raw
        } else {
            unsafe { rnx_any_unbox(boxed) }
        }
    };
    let slen = arr_len(src);
    let dlen = arr_len(dst);
    let shared = slen.min(dlen);
    for i in 0..shared {
        let boxed = array_get_unchecked(src, i, 8);
        let raw = unbox_any(boxed);
        if is_str {
            let old = array_get_unchecked(dst, i, elem_size);
            array_set_unchecked(dst, i, narrow(raw), elem_size);
            if old != 0 {
                release_str(old as *mut u8);
            }
        } else {
            array_set_unchecked(dst, i, narrow(raw), elem_size);
        }
    }
    if slen > dlen {
        for i in dlen..slen {
            let boxed = array_get_unchecked(src, i, 8);
            let raw = unbox_any(boxed);
            array_push(dst, narrow(raw), elem_size);
        }
    } else if dlen > slen {
        for _ in slen..dlen {
            let old = array_pop(dst, elem_size);
            if is_str && old != 0 {
                release_str(old as *mut u8);
            }
        }
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_release_array(
    arr: *mut u8,
    elem_size: u64,
    dtor: Option<unsafe extern "C" fn(u64) -> u64>,
) {
    release_array(arr, elem_size as usize, dtor)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_array_set(arr: *mut u8, index: u64, elem_val: u64, elem_size: u64) {
    if arr.is_null() || index as usize >= arr_len(arr) {
        fail("index out of bounds");
    }
    let data = arr_data(arr);
    let elem_size = elem_size as usize;
    unsafe {
        let slot = data.add((index as usize).wrapping_mul(elem_size));
        if elem_size == 8 {
            (slot as *mut u64).write_unaligned(elem_val);
        } else {
            core::ptr::copy_nonoverlapping(
                &elem_val as *const u64 as *const u8,
                slot,
                elem_size.min(8),
            );
        }
    }
}

fn lossy_count(bytes: &[u8]) -> usize {
    let mut count = 0usize;
    let mut rest = bytes;
    while !rest.is_empty() {
        match core::str::from_utf8(rest) {
            Ok(text) => {
                count += text.chars().count();
                return count;
            }
            Err(err) => {
                let valid = err.valid_up_to();
                if valid > 0 {
                    count += core::str::from_utf8(&rest[..valid])
                        .unwrap_or_default()
                        .chars()
                        .count();
                }
                count += 1;
                let skip = err.error_len().unwrap_or(rest.len() - valid);
                if skip == 0 {
                    return count;
                }
                rest = &rest[valid + skip..];
            }
        }
    }
    count
}

fn lossy_nth(bytes: &[u8], mut target: usize) -> Option<u32> {
    let mut rest = bytes;
    while !rest.is_empty() {
        match core::str::from_utf8(rest) {
            Ok(text) => return text.chars().nth(target).map(|c| c as u32),
            Err(err) => {
                let valid = err.valid_up_to();
                if valid > 0 {
                    let prefix = core::str::from_utf8(&rest[..valid]).unwrap_or_default();
                    let n = prefix.chars().count();
                    if target < n {
                        return prefix.chars().nth(target).map(|c| c as u32);
                    }
                    target -= n;
                }
                if target == 0 {
                    return Some(0xFFFD);
                }
                target -= 1;
                let skip = err.error_len().unwrap_or(rest.len() - valid);
                if skip == 0 {
                    return None;
                }
                rest = &rest[valid + skip..];
            }
        }
    }
    None
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_string_len(s: *const u8) -> i64 {
    match safe_str_bytes(s as usize) {
        Some(bytes) => lossy_count(bytes) as i64,
        None => 0,
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_string_eq(a: *const u8, b: *const u8) -> bool {
    if a == b {
        return true;
    }
    if a.is_null() || b.is_null() {
        return false;
    }
    match (safe_str_bytes(a as usize), safe_str_bytes(b as usize)) {
        (Some(left), Some(right)) => left == right,
        _ => false,
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_string_char_code_at(s: *const u8, index: i64) -> i64 {
    if index < 0 {
        return -1;
    }
    match safe_str_bytes(s as usize) {
        Some(bytes) => lossy_nth(bytes, index as usize)
            .map(|c| c as i64)
            .unwrap_or(-1),
        None => -1,
    }
}

// Closure boxes (hosted native/collections.rs layout): refcount u32 at
// 0, fid at 8, ncaps at 16, captures (tag, val) pairs from 24, then one
// 32-byte descriptor word quad per capture (size, dtor, elem_size,
// elem_dtor), then a unique id word. Capture tags are the caller ABI
// LLVM codegen emits for every target (hosted TAG_STR 3, TAG_CLOSURE 5,
// TAG_OBJ 7, TAG_ARRAY 8, TAG_GENREF 9), not this crate's heap kinds.
const CLOSURE_CAPTURE_BASE: usize = 24;
const CAPTURE_TAG_STR: u64 = 3;
const CAPTURE_TAG_CLOSURE: u64 = 5;
const CAPTURE_TAG_OBJ: u64 = 7;
const CAPTURE_TAG_ARRAY: u64 = 8;

static mut NEXT_CLOSURE_ID: u64 = 1;

const CLOSURE_CODE_CAP: usize = 256;
static mut CLOSURE_CODE: [(u64, u64, bool); CLOSURE_CODE_CAP] = [(0, 0, false); CLOSURE_CODE_CAP];

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_closure_register(fid: u64, addr: u64) {
    let table = unsafe { &mut *core::ptr::addr_of_mut!(CLOSURE_CODE) };
    let mut free_at = None;
    for entry in table.iter_mut() {
        if entry.2 && entry.0 == fid {
            entry.1 = addr;
            return;
        }
        if !entry.2 && free_at.is_none() {
            free_at = Some(entry);
        }
    }
    if let Some(entry) = free_at {
        *entry = (fid, addr, true);
    }
}

fn closure_box_size(ncaps: usize) -> usize {
    32usize.wrapping_add(ncaps.wrapping_mul(48))
}

fn closure_box_ncaps(b: *const u8) -> usize {
    read_u64(b, 16) as usize
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_closure_new(fid: u64, ncaps: u64) -> *mut u8 {
    let ncaps = ncaps as usize;
    let size = closure_box_size(ncaps);
    let out = unsafe { alloc_bytes(size, 8) };
    if out.is_null() {
        return out;
    }
    unsafe { core::ptr::write_bytes(out, 0, size) };
    write_u32(out, 0, 1);
    write_u64(out, 8, fid);
    write_u64(out, 16, ncaps as u64);
    let cell = unsafe { &mut *core::ptr::addr_of_mut!(NEXT_CLOSURE_ID) };
    let mut id = *cell;
    if id == 0 {
        id = 1;
    }
    *cell = id.wrapping_add(1);
    if *cell == 0 {
        *cell = 1;
    }
    write_u64(out, 24 + ncaps.wrapping_mul(48), id);
    out
}

fn capture_desc_fn(addr: u64) -> Option<unsafe extern "C" fn(u64) -> u64> {
    if addr == 0 {
        None
    } else {
        Some(unsafe {
            core::mem::transmute::<usize, unsafe extern "C" fn(u64) -> u64>(addr as usize)
        })
    }
}

fn release_capture(tag: u64, val: u64, size: u64, dtor: u64, elem_size: u64, elem_dtor: u64) {
    if val == 0 {
        return;
    }
    if tag == CAPTURE_TAG_OBJ {
        unsafe { rnx_release(val as *mut u8, size, capture_desc_fn(dtor)) };
    } else if tag == CAPTURE_TAG_ARRAY {
        unsafe { rnx_release_array(val as *mut u8, elem_size, capture_desc_fn(elem_dtor)) };
    } else if tag == CAPTURE_TAG_CLOSURE {
        unsafe { rnx_closure_release(val as *mut u8) };
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_closure_set(
    b: *mut u8,
    idx: u64,
    tag: u64,
    val: u64,
    size: u64,
    dtor: *const u8,
    elem_size: u64,
    elem_dtor: *const u8,
) {
    if b.is_null() {
        return;
    }
    let idx = idx as usize;
    let base = CLOSURE_CAPTURE_BASE + idx.wrapping_mul(16);
    let old_tag = read_u64(b, base);
    if old_tag == CAPTURE_TAG_CLOSURE {
        unsafe { rnx_closure_release(read_u64(b, base + 8) as *mut u8) };
    }
    if old_tag == CAPTURE_TAG_OBJ || old_tag == CAPTURE_TAG_ARRAY {
        let old_val = read_u64(b, base + 8);
        let ncaps = closure_box_ncaps(b);
        let dbase = 24usize
            .wrapping_add(ncaps.wrapping_mul(16))
            .wrapping_add(idx.wrapping_mul(32));
        release_capture(
            old_tag,
            old_val,
            read_u64(b, dbase),
            read_u64(b, dbase + 8),
            read_u64(b, dbase + 16),
            read_u64(b, dbase + 24),
        );
    }
    write_u64(b, base, tag);
    write_u64(b, base + 8, val);
    if tag == CAPTURE_TAG_OBJ || tag == CAPTURE_TAG_ARRAY {
        let ncaps = closure_box_ncaps(b);
        let dbase = 24usize
            .wrapping_add(ncaps.wrapping_mul(16))
            .wrapping_add(idx.wrapping_mul(32));
        write_u64(b, dbase, size);
        write_u64(b, dbase + 8, dtor as u64);
        write_u64(b, dbase + 16, elem_size);
        write_u64(b, dbase + 24, elem_dtor as u64);
    }
}

unsafe extern "C" fn closure_dtor(b: u64) -> u64 {
    let b = b as *mut u8;
    if !b.is_null() {
        let ncaps = closure_box_ncaps(b);
        for i in 0..ncaps {
            let base = CLOSURE_CAPTURE_BASE + i.wrapping_mul(16);
            let tag = read_u64(b, base);
            let val = read_u64(b, base + 8);
            if tag == CAPTURE_TAG_STR {
                release_str(val as *mut u8);
            } else if tag == CAPTURE_TAG_CLOSURE {
                unsafe { rnx_closure_release(val as *mut u8) };
            } else if tag == CAPTURE_TAG_OBJ || tag == CAPTURE_TAG_ARRAY {
                unsafe { rnx_any_release(val) };
            }
        }
    }
    0
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_closure_release(b: *mut u8) {
    if b.is_null() {
        return;
    }
    let ncaps = closure_box_ncaps(b);
    unsafe { rnx_release(b, closure_box_size(ncaps) as u64, Some(closure_dtor)) };
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_typeof_any(val: u64) -> u64 {
    if any_box_addr(val).is_some() {
        return alloc_str_bytes(match val & ANY_BOX_MASK {
            ANY_BOX_INT => b"Int",
            ANY_BOX_BOOL => b"Bool",
            ANY_BOX_FLOAT => b"Float",
            _ => b"String",
        }) as u64;
    }
    let idx = obj_class_of(val);
    if idx == 0 {
        return alloc_str_bytes(b"Unknown") as u64;
    }
    let named = unsafe { rnx_type_name(idx) };
    named as u64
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

// No genref table on this heap and rnx_genref_create is absent, so no
// linked product carries a live packed genref: every word the closure
// dispatch thunks resolve here is dead or unknown, which hosted
// answers with null.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_genref_get_borrowed(_packed: u64) -> u64 {
    0
}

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

// Wasm-local ByteBuffer header: len at 0, block_total at 8, data at 16. The
// hosted enum layout is not a C ABI; len, block_total dispatch, and data
// relative to the handle are the observable parts and mirror it.
const BYTES_HEADER: usize = 16;

fn bytes_len_of(buf: *mut u8) -> usize {
    if buf.is_null() {
        fail("null byte buffer");
    }
    read_u64(buf, 0) as usize
}

fn bytes_range_of(buf: *mut u8, off: i64, size: i64) -> (usize, usize) {
    let len = bytes_len_of(buf);
    if off < 0 || size < 0 {
        fail("byte buffer out of bounds");
    }
    let start = off as usize;
    let end = match start.checked_add(size as usize) {
        Some(found) => found,
        None => fail("byte buffer out of bounds"),
    };
    if end > len {
        fail("byte buffer out of bounds");
    }
    (start, end)
}

fn bytes_slice_of<'a>(buf: *mut u8) -> &'a [u8] {
    let len = bytes_len_of(buf);
    if len == 0 {
        b""
    } else {
        unsafe { core::slice::from_raw_parts(buf.add(BYTES_HEADER), len) }
    }
}

fn bytes_slice_mut_of<'a>(buf: *mut u8) -> &'a mut [u8] {
    let len = bytes_len_of(buf);
    if len == 0 {
        &mut []
    } else {
        unsafe { core::slice::from_raw_parts_mut(buf.add(BYTES_HEADER), len) }
    }
}

fn bytes_read_le(buf: *mut u8, off: i64, size: i64) -> u64 {
    let (start, end) = bytes_range_of(buf, off, size);
    let data = bytes_slice_of(buf);
    let mut value = 0u64;
    let mut i = start;
    while i < end {
        value |= (data[i] as u64) << (8 * (i - start));
        i += 1;
    }
    value
}

fn bytes_read_be(buf: *mut u8, off: i64, size: i64) -> u64 {
    let (start, end) = bytes_range_of(buf, off, size);
    let data = bytes_slice_of(buf);
    let mut value = 0u64;
    let mut i = start;
    while i < end {
        value = (value << 8) | (data[i] as u64);
        i += 1;
    }
    value
}

fn bytes_write_le(buf: *mut u8, off: i64, size: i64, val: u64) {
    let (start, end) = bytes_range_of(buf, off, size);
    let data = bytes_slice_mut_of(buf);
    let mut i = start;
    while i < end {
        data[i] = ((val >> (8 * (i - start))) & 0xFF) as u8;
        i += 1;
    }
}

fn bytes_write_be(buf: *mut u8, off: i64, size: i64, val: u64) {
    let (start, end) = bytes_range_of(buf, off, size);
    let data = bytes_slice_mut_of(buf);
    let n = end - start;
    let mut i = start;
    while i < end {
        data[i] = ((val >> (8 * (n - 1 - (i - start)))) & 0xFF) as u8;
        i += 1;
    }
}

fn bytes_sign_extend(value: u64, size: i64) -> i64 {
    let shift = 64 - 8 * (size as u64);
    ((value << shift) as i64) >> shift
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_bytes_alloc(cap: i64) -> *mut u8 {
    if cap < 0 {
        fail("negative byte buffer capacity");
    }
    let cap = match usize::try_from(cap) {
        Ok(found) => found,
        Err(_) => fail("byte buffer out of memory"),
    };
    let total = match BYTES_HEADER.checked_add(cap) {
        Some(found) => found,
        None => fail("byte buffer out of memory"),
    };
    let out = unsafe { alloc_bytes(total, 8) };
    if out.is_null() {
        fail("byte buffer out of memory");
    }
    write_u64(out, 0, cap as u64);
    write_u64(out, 8, total as u64);
    if cap > 0 {
        unsafe { core::ptr::write_bytes(out.add(BYTES_HEADER), 0, cap) };
    }
    out
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_bytes_free(buf: *mut u8) {
    if buf.is_null() {
        return;
    }
    let total = read_u64(buf, 8) as usize;
    unsafe { free_bytes(buf, total) };
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_bytes_len(buf: *mut u8) -> i64 {
    bytes_len_of(buf) as i64
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_bytes_cap(buf: *mut u8) -> i64 {
    bytes_len_of(buf) as i64
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_bytes_data(buf: *mut u8) -> *mut u8 {
    let _ = bytes_len_of(buf);
    unsafe { buf.add(BYTES_HEADER) }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_bytes_copy_within(buf: *mut u8, target: i64, start: i64, end: i64) {
    let span = match end.checked_sub(start) {
        Some(found) => found,
        None => fail("byte buffer out of bounds"),
    };
    let (from, to) = bytes_range_of(buf, start, span);
    let len = to - from;
    let _ = bytes_range_of(buf, target, len as i64);
    bytes_slice_mut_of(buf).copy_within(from..to, target as usize);
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_bytes_to_array(buf: *mut u8) -> *mut u8 {
    let len = bytes_len_of(buf);
    let out = array_new(len, 8);
    if out.is_null() {
        return out;
    }
    let data = arr_data(out);
    if !data.is_null() {
        let bytes = bytes_slice_of(buf);
        for (i, byte) in bytes.iter().enumerate() {
            unsafe { (data.add(i * 8) as *mut i64).write_unaligned(*byte as i64) };
        }
    }
    arr_write(out, len, len, data);
    out
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_bytes_from_array(arr: *const u8) -> *mut u8 {
    let len = arr_len(arr);
    let out = unsafe { rnx_bytes_alloc(len as i64) };
    let data = arr_data(arr);
    if !data.is_null() {
        for i in 0..len {
            let value = unsafe { (data.add(i * 8) as *const i64).read_unaligned() };
            unsafe { out.add(BYTES_HEADER + i).write(value as u8) };
        }
    }
    out
}

macro_rules! bytes_read_int {
    ($name:ident, $be:ident, $size:expr, $signed:ident) => {
        #[unsafe(no_mangle)]
        pub unsafe extern "C" fn $name(buf: *mut u8, off: i64) -> i64 {
            $signed(bytes_read_le(buf, off, $size), $size)
        }
        #[unsafe(no_mangle)]
        pub unsafe extern "C" fn $be(buf: *mut u8, off: i64) -> i64 {
            $signed(bytes_read_be(buf, off, $size), $size)
        }
    };
}

fn bytes_zero_extend(value: u64, _size: i64) -> i64 {
    value as i64
}

bytes_read_int!(rnx_bytes_read_u16le, rnx_bytes_read_u16be, 2, bytes_zero_extend);
bytes_read_int!(rnx_bytes_read_i16le, rnx_bytes_read_i16be, 2, bytes_sign_extend);
bytes_read_int!(rnx_bytes_read_u32le, rnx_bytes_read_u32be, 4, bytes_zero_extend);
bytes_read_int!(rnx_bytes_read_i32le, rnx_bytes_read_i32be, 4, bytes_sign_extend);
bytes_read_int!(rnx_bytes_read_i64le, rnx_bytes_read_i64be, 8, bytes_sign_extend);

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_bytes_read_u8(buf: *mut u8, off: i64) -> i64 {
    bytes_read_le(buf, off, 1) as i64
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_bytes_read_i8(buf: *mut u8, off: i64) -> i64 {
    bytes_sign_extend(bytes_read_le(buf, off, 1), 1)
}

macro_rules! bytes_write_int {
    ($le:ident, $be:ident, $size:expr) => {
        #[unsafe(no_mangle)]
        pub unsafe extern "C" fn $le(buf: *mut u8, off: i64, val: i64) {
            bytes_write_le(buf, off, $size, val as u64);
        }
        #[unsafe(no_mangle)]
        pub unsafe extern "C" fn $be(buf: *mut u8, off: i64, val: i64) {
            bytes_write_be(buf, off, $size, val as u64);
        }
    };
}

bytes_write_int!(rnx_bytes_write_u16le, rnx_bytes_write_u16be, 2);
bytes_write_int!(rnx_bytes_write_u32le, rnx_bytes_write_u32be, 4);
bytes_write_int!(rnx_bytes_write_u64le, rnx_bytes_write_u64be, 8);

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_bytes_write_u8(buf: *mut u8, off: i64, val: i64) {
    bytes_write_le(buf, off, 1, val as u64);
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_bytes_read_f32le(buf: *mut u8, off: i64) -> u64 {
    let bits = bytes_read_le(buf, off, 4) as u32;
    (f32::from_bits(bits) as f64).to_bits()
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_bytes_read_f32be(buf: *mut u8, off: i64) -> u64 {
    let bits = bytes_read_be(buf, off, 4) as u32;
    (f32::from_bits(bits) as f64).to_bits()
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_bytes_read_f64le(buf: *mut u8, off: i64) -> u64 {
    bytes_read_le(buf, off, 8)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_bytes_read_f64be(buf: *mut u8, off: i64) -> u64 {
    bytes_read_be(buf, off, 8)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_bytes_write_f32le(buf: *mut u8, off: i64, bits: u64) {
    let value = f64::from_bits(bits) as f32;
    bytes_write_le(buf, off, 4, value.to_bits() as u64);
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_bytes_write_f32be(buf: *mut u8, off: i64, bits: u64) {
    let value = f64::from_bits(bits) as f32;
    bytes_write_be(buf, off, 4, value.to_bits() as u64);
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_bytes_write_f64le(buf: *mut u8, off: i64, bits: u64) {
    bytes_write_le(buf, off, 8, bits);
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_bytes_write_f64be(buf: *mut u8, off: i64, bits: u64) {
    bytes_write_be(buf, off, 8, bits);
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_bytes_read_string(buf: *mut u8, off: i64, len: i64) -> *mut u8 {
    let (start, end) = bytes_range_of(buf, off, len);
    let mut owned = ByteBuf::new();
    owned.push_lossy(&bytes_slice_of(buf)[start..end]);
    let out = alloc_str_bytes(owned.as_slice());
    owned.free();
    out
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_bytes_write_string(buf: *mut u8, off: i64, s: *const u8) -> i64 {
    let text = str_bytes(s);
    let (start, _end) = bytes_range_of(buf, off, text.len() as i64);
    let data = bytes_slice_mut_of(buf);
    data[start..start + text.len()].copy_from_slice(text);
    text.len() as i64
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

fn push_errno_text(msg: &mut ByteBuf, errno: i32) {
    msg.push_str(wasi::errno_text(errno));
    let host = match errno {
        1 => 7,
        2 => 13,
        6 => 11,
        8 => 9,
        20 => 17,
        21 => 14,
        22 => 27,
        28 => 22,
        29 => 5,
        31 => 21,
        32 => 40,
        33 => 24,
        37 => 36,
        44 => 2,
        48 => 12,
        51 => 28,
        52 => 38,
        54 => 20,
        55 => 39,
        58 => 95,
        63 => 1,
        64 => 32,
        68 => 34,
        69 => 30,
        70 => 29,
        75 => 18,
        other => other,
    };
    msg.push_str(" (os error ");
    let neg = host < 0;
    let mut num = host.unsigned_abs();
    let mut digits = [0u8; 10];
    let mut at = digits.len();
    loop {
        at -= 1;
        digits[at] = b'0' + (num % 10) as u8;
        num /= 10;
        if num == 0 {
            break;
        }
    }
    if neg {
        msg.push_str("-");
    }
    msg.push_slice(&digits[at..]);
    msg.push_str(")");
}

fn err_for_path_errno(head: &str, path: &[u8], errno: i32) -> *mut u8 {
    let mut msg = ByteBuf::new();
    msg.push_str(head);
    msg.push_slice(b"`");
    msg.push_lossy(path);
    msg.push_slice(b"`: ");
    push_errno_text(&mut msg, errno);
    let out = alloc_str_bytes(msg.as_slice());
    msg.free();
    out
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

fn fs_write_all_impl(path: &[u8], bytes: &[u8], mode: i64, head: &str) -> Result<i64, *mut u8> {
    check_protected_write_bytes(path);
    let (oflags, fdflags) = match mode {
        0 => (wasi::OFLAGS_CREAT | wasi::OFLAGS_EXCL, 0),
        1 => (wasi::OFLAGS_CREAT, 0),
        3 => (wasi::OFLAGS_CREAT, wasi::FDFLAGS_APPEND),
        _ => (wasi::OFLAGS_CREAT | wasi::OFLAGS_TRUNC, 0),
    };
    let fd = match wasi::open_path(path, oflags, fdflags) {
        Ok(fd) => fd,
        Err(errno) => return Err(err_for_path_errno(head, path, errno)),
    };
    let result = wasi::write_fd_all(fd, bytes);
    wasi::close_fd(fd);
    match result {
        Ok(()) => Ok(bytes.len() as i64),
        Err(errno) => Err(err_for_path_errno(head, path, errno)),
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_fs_write_text(path: *const u8, text: *const u8, mode: i64) -> i64 {
    match fs_write_all_impl(str_bytes(path), str_bytes(text), mode, "writeText failed for ") {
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
    match fs_write_all_impl(str_bytes(path), str_bytes(text), mode, "writeText failed for ") {
        Ok(_) => alloc_str_bytes(b""),
        Err(err) => err,
    }
}

fn fs_read_bytes_impl(path: &[u8]) -> Result<ByteBuf, *mut u8> {
    let fd = match wasi::open_path(path, 0, 0) {
        Ok(fd) => fd,
        Err(errno) => return Err(err_for_path_errno("readBytes failed for ", path, errno)),
    };
    let result = read_all_fd(fd);
    wasi::close_fd(fd);
    match result {
        Ok(buf) => Ok(buf),
        Err(errno) => Err(err_for_path_errno("readBytes failed for ", path, errno)),
    }
}

fn bytes_from_bytebuf(mut buf: ByteBuf) -> *mut u8 {
    let out = unsafe { rnx_bytes_alloc(buf.len as i64) };
    if !buf.as_slice().is_empty() {
        unsafe {
            core::ptr::copy_nonoverlapping(
                buf.as_slice().as_ptr(),
                out.add(BYTES_HEADER),
                buf.len,
            );
        }
    }
    buf.free();
    out
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_fs_read_bytes(path: *const u8) -> *mut u8 {
    match fs_read_bytes_impl(str_bytes(path)) {
        Ok(buf) => bytes_from_bytebuf(buf),
        Err(err) => {
            release_str(err);
            core::ptr::null_mut()
        }
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_fs_read_bytes_err(path: *const u8) -> *mut u8 {
    match fs_read_bytes_impl(str_bytes(path)) {
        Ok(mut buf) => {
            buf.free();
            alloc_str_bytes(b"")
        }
        Err(err) => err,
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_fs_write_bytes(path: *const u8, buf: *mut u8, mode: i64) -> i64 {
    let data = bytes_slice_of(buf);
    match fs_write_all_impl(str_bytes(path), data, mode, "writeBytes failed for ") {
        Ok(n) => n,
        Err(err) => {
            release_str(err);
            -1
        }
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_fs_write_bytes_err(
    path: *const u8,
    buf: *mut u8,
    mode: i64,
) -> *mut u8 {
    let data = bytes_slice_of(buf);
    match fs_write_all_impl(str_bytes(path), data, mode, "writeBytes failed for ") {
        Ok(_) => alloc_str_bytes(b""),
        Err(err) => err,
    }
}

fn file_bytes_want(buf: *mut u8, off: i64, len: i64) -> (usize, usize) {
    let cap = bytes_len_of(buf) as i64;
    if off < 0 || off > cap {
        fail("byte buffer out of bounds");
    }
    let want = if len == -1 { cap - off } else { len };
    if want < 0 {
        fail("byte buffer out of bounds");
    }
    match off.checked_add(want) {
        Some(end) if end <= cap => (off as usize, want as usize),
        _ => fail("byte buffer out of bounds"),
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_file_read_bytes(
    fhandle: *mut u8,
    buf: *mut u8,
    off: i64,
    len: i64,
) -> i64 {
    let Some((fd, _flags)) = file_lookup(fhandle) else {
        return -1;
    };
    let (start, want) = file_bytes_want(buf, off, len);
    if want == 0 {
        return 0;
    }
    let data = bytes_slice_mut_of(buf);
    match wasi::read_fd(fd, &mut data[start..start + want]) {
        Ok(n) => n as i64,
        Err(_) => -1,
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_file_write_bytes(
    fhandle: *mut u8,
    buf: *mut u8,
    off: i64,
    len: i64,
) -> i64 {
    let Some((fd, _flags)) = file_lookup(fhandle) else {
        return -1;
    };
    let (start, want) = file_bytes_want(buf, off, len);
    if want == 0 {
        return 0;
    }
    let data = bytes_slice_of(buf);
    match wasi::write_fd_all(fd, &data[start..start + want]) {
        Ok(()) => want as i64,
        Err(_) => -1,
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
            push_errno_text(&mut msg, errno);
            let out = alloc_str_bytes(msg.as_slice());
            msg.free();
            out
        }
    }
}

fn symlink_link_depth(link: &[u8]) -> usize {
    let mut start = 0usize;
    while start < link.len() && link[start] == b'/' {
        start += 1;
    }
    let stripped = &link[start..];
    let mut end = stripped.len();
    while end > 0 && stripped[end - 1] == b'/' {
        end -= 1;
    }
    if end == 0 {
        return 0;
    }
    let trimmed = &stripped[..end];
    let dir_end = match trimmed.iter().rposition(|b| *b == b'/') {
        Some(at) => at,
        None => return 0,
    };
    let mut depth = 0usize;
    let mut comp_start = 0usize;
    while comp_start < dir_end {
        let mut comp_end = comp_start;
        while comp_end < dir_end && trimmed[comp_end] != b'/' {
            comp_end += 1;
        }
        let comp = &trimmed[comp_start..comp_end];
        if comp.is_empty() || comp == b"." {
        } else if comp == b".." {
            depth = depth.saturating_sub(1);
        } else {
            depth += 1;
        }
        comp_start = comp_end + 1;
    }
    depth
}

// Node preview1 rejects absolute symlink targets with EPERM. Re-root an
// absolute target relative to the link directory so resolution matches the
// hosted verbatim form; readlink then returns the stored relative form.
fn stored_symlink_target(target: &[u8], link: &[u8]) -> Option<ByteBuf> {
    if target.first() != Some(&b'/') {
        return None;
    }
    let mut rest_start = 0usize;
    while rest_start < target.len() && target[rest_start] == b'/' {
        rest_start += 1;
    }
    let rest = &target[rest_start..];
    let depth = symlink_link_depth(link);
    let mut out = ByteBuf::new();
    if rest.is_empty() {
        if depth == 0 {
            out.push_str(".");
        } else {
            for i in 0..depth {
                if i > 0 {
                    out.push_slice(b"/");
                }
                out.push_str("..");
            }
        }
    } else {
        for _ in 0..depth {
            out.push_str("../");
        }
        out.push_slice(rest);
    }
    Some(out)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_fs_symlink_err(target: *const u8, link: *const u8) -> *mut u8 {
    let target_bytes = str_bytes(target);
    let link_bytes = str_bytes(link);
    check_protected_write_bytes(link_bytes);
    let stored = stored_symlink_target(target_bytes, link_bytes);
    let symlink_result = match &stored {
        Some(buf) => wasi::symlink_path(buf.as_slice(), link_bytes),
        None => wasi::symlink_path(target_bytes, link_bytes),
    };
    if let Some(mut buf) = stored {
        buf.free();
    }
    match symlink_result {
        Ok(()) => alloc_str_bytes(b""),
        Err(errno) => {
            let mut msg = ByteBuf::new();
            msg.push_str("symlink failed from `");
            msg.push_lossy(target_bytes);
            msg.push_str("` to `");
            msg.push_lossy(link_bytes);
            msg.push_str("`: ");
            push_errno_text(&mut msg, errno);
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

fn readlink_raw(path: &[u8], size_hint: u64) -> Result<ByteBuf, i32> {
    let mut cap = (size_hint as usize).saturating_add(4096).max(4096);
    loop {
        let raw = unsafe { alloc_bytes(cap, 8) };
        if raw.is_null() {
            return Err(28);
        }
        let buf = unsafe { core::slice::from_raw_parts_mut(raw, cap) };
        match wasi::readlink_path(path, buf) {
            Ok(n) if n < cap || cap >= 1048576 => {
                let mut out = ByteBuf::new();
                out.push_slice(&buf[..n]);
                unsafe { free_bytes(raw, cap) };
                return Ok(out);
            }
            Ok(_) => {
                unsafe { free_bytes(raw, cap) };
                cap *= 2;
            }
            Err(68) if cap < 1048576 => {
                unsafe { free_bytes(raw, cap) };
                cap *= 2;
            }
            Err(errno) => {
                unsafe { free_bytes(raw, cap) };
                return Err(errno);
            }
        }
    }
}

fn pop_last_component(buf: &mut ByteBuf) {
    let slice = buf.as_slice();
    match slice.iter().rposition(|b| *b == b'/') {
        Some(at) => buf.len = at,
        None => buf.len = 0,
    }
}

fn fs_canonicalize_impl(path: &[u8]) -> Result<ByteBuf, *mut u8> {
    if path.is_empty() {
        return Err(err_for_path_errno(
            "canonicalize failed for ",
            path,
            wasi::ERRNO_NOENT,
        ));
    }
    let trailing_slash = path.len() > 1 && path[path.len() - 1] == b'/';
    let mut pending = ByteBuf::new();
    pending.push_slice(path);
    let mut resolved = ByteBuf::new();
    let mut expansions = 0usize;
    let result: Result<(), i32> = loop {
        if pending.len == 0 {
            break Ok(());
        }
        let mut comp = ByteBuf::new();
        let mut rest = ByteBuf::new();
        {
            let slice = pending.as_slice();
            let at = slice.iter().position(|b| *b == b'/').unwrap_or(slice.len());
            comp.push_slice(&slice[..at]);
            let rest_start = if at < slice.len() { at + 1 } else { slice.len() };
            if rest_start < slice.len() {
                rest.push_slice(&slice[rest_start..]);
            }
        }
        pending.free();
        if comp.as_slice().is_empty() || comp.as_slice() == b"." {
            comp.free();
            pending = rest;
            continue;
        }
        if comp.as_slice() == b".." {
            comp.free();
            pop_last_component(&mut resolved);
            pending = rest;
            continue;
        }
        let mut cand = ByteBuf::new();
        if !resolved.as_slice().is_empty() {
            cand.push_slice(resolved.as_slice());
            cand.push_slice(b"/");
        }
        cand.push_slice(comp.as_slice());
        comp.free();
        let st = match wasi::stat_path(cand.as_slice(), false) {
            Ok(found) => found,
            Err(errno) => {
                cand.free();
                rest.free();
                break Err(errno);
            }
        };
        if st.filetype == wasi::FILETYPE_SYMBOLIC_LINK {
            expansions += 1;
            if expansions > 40 {
                cand.free();
                rest.free();
                break Err(32);
            }
            match readlink_raw(cand.as_slice(), st.size) {
                Ok(mut target) => {
                    let absolute = target.as_slice().first() == Some(&b'/');
                    let mut spliced = ByteBuf::new();
                    spliced.push_slice(target.as_slice());
                    if !rest.as_slice().is_empty() {
                        let ends_slash = target.as_slice().last() == Some(&b'/');
                        if !target.as_slice().is_empty() && !ends_slash {
                            spliced.push_slice(b"/");
                        }
                        spliced.push_slice(rest.as_slice());
                    }
                    if absolute {
                        resolved.len = 0;
                    }
                    target.free();
                    cand.free();
                    rest.free();
                    pending = spliced;
                    continue;
                }
                Err(errno) => {
                    cand.free();
                    rest.free();
                    break Err(errno);
                }
            }
        }
        let has_more = !rest.as_slice().is_empty();
        if has_more && st.filetype != wasi::FILETYPE_DIRECTORY {
            cand.free();
            rest.free();
            break Err(54);
        }
        pending = rest;
        resolved.free();
        resolved = cand;
    };
    if let Err(errno) = result {
        pending.free();
        resolved.free();
        return Err(err_for_path_errno("canonicalize failed for ", path, errno));
    }
    pending.free();
    if trailing_slash && !resolved.as_slice().is_empty() {
        match wasi::stat_path(resolved.as_slice(), false) {
            Ok(st) if st.filetype != wasi::FILETYPE_DIRECTORY => {
                resolved.free();
                return Err(err_for_path_errno("canonicalize failed for ", path, 54));
            }
            Ok(_) => {}
            Err(errno) => {
                resolved.free();
                return Err(err_for_path_errno("canonicalize failed for ", path, errno));
            }
        }
    }
    let mut out = ByteBuf::new();
    out.push_slice(b"/");
    out.push_lossy(resolved.as_slice());
    resolved.free();
    Ok(out)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_fs_canonicalize(path: *const u8) -> *mut u8 {
    match fs_canonicalize_impl(str_bytes(path)) {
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
pub unsafe extern "C" fn rnx_fs_canonicalize_err(path: *const u8) -> *mut u8 {
    match fs_canonicalize_impl(str_bytes(path)) {
        Ok(mut buf) => {
            buf.free();
            alloc_str_bytes(b"")
        }
        Err(err) => err,
    }
}

struct StrVec {
    ptr: *mut *mut u8,
    len: usize,
    cap: usize,
}

impl StrVec {
    fn new() -> StrVec {
        StrVec {
            ptr: core::ptr::null_mut(),
            len: 0,
            cap: 0,
        }
    }

    fn push(&mut self, value: *mut u8) {
        if self.len == self.cap {
            let cap = if self.cap == 0 { 8 } else { self.cap * 2 };
            let grown = unsafe { alloc_bytes(cap * 8, 8) };
            if grown.is_null() {
                fail("out of memory");
            }
            if !self.ptr.is_null() && self.len > 0 {
                unsafe {
                    core::ptr::copy_nonoverlapping(self.ptr, grown as *mut *mut u8, self.len);
                    free_bytes(self.ptr as *mut u8, self.cap * 8);
                }
            }
            self.ptr = grown as *mut *mut u8;
            self.cap = cap;
        }
        unsafe {
            self.ptr.add(self.len).write(value);
        }
        self.len += 1;
    }

    fn slice(&self) -> &[*mut u8] {
        if self.ptr.is_null() || self.len == 0 {
            &[]
        } else {
            unsafe { core::slice::from_raw_parts(self.ptr, self.len) }
        }
    }

    fn sort(&mut self) {
        if self.len > 1 {
            let items =
                unsafe { core::slice::from_raw_parts_mut(self.ptr, self.len) };
            items.sort_unstable_by(|a, b| str_bytes(*a).cmp(str_bytes(*b)));
        }
    }

    fn free_all(&mut self) {
        for ptr in self.slice() {
            release_str(*ptr);
        }
        self.free_buf_only();
    }

    fn free_buf_only(&mut self) {
        if !self.ptr.is_null() {
            unsafe { free_bytes(self.ptr as *mut u8, self.cap * 8) };
            self.ptr = core::ptr::null_mut();
            self.len = 0;
            self.cap = 0;
        }
    }
}

#[repr(C)]
struct DirEntRec {
    name: *mut u8,
    filetype: u8,
}

struct DirVec {
    ptr: *mut DirEntRec,
    len: usize,
    cap: usize,
}

impl DirVec {
    fn new() -> DirVec {
        DirVec {
            ptr: core::ptr::null_mut(),
            len: 0,
            cap: 0,
        }
    }

    fn push(&mut self, name: *mut u8, filetype: u8) {
        if self.len == self.cap {
            let cap = if self.cap == 0 { 8 } else { self.cap * 2 };
            let grown = unsafe { alloc_bytes(cap * core::mem::size_of::<DirEntRec>(), 8) };
            if grown.is_null() {
                fail("out of memory");
            }
            if !self.ptr.is_null() && self.len > 0 {
                unsafe {
                    core::ptr::copy_nonoverlapping(self.ptr, grown as *mut DirEntRec, self.len);
                    free_bytes(self.ptr as *mut u8, self.cap * core::mem::size_of::<DirEntRec>());
                }
            }
            self.ptr = grown as *mut DirEntRec;
            self.cap = cap;
        }
        unsafe {
            self.ptr.add(self.len).write(DirEntRec { name, filetype });
        }
        self.len += 1;
    }

    fn slice(&self) -> &[DirEntRec] {
        if self.ptr.is_null() || self.len == 0 {
            &[]
        } else {
            unsafe { core::slice::from_raw_parts(self.ptr, self.len) }
        }
    }

    fn sort_by_name(&mut self) {
        if self.len > 1 {
            let items =
                unsafe { core::slice::from_raw_parts_mut(self.ptr, self.len) };
            items.sort_unstable_by(|a, b| str_bytes(a.name).cmp(str_bytes(b.name)));
        }
    }

    fn free_all(&mut self) {
        for rec in self.slice() {
            release_str(rec.name);
        }
        self.free_buf_only();
    }

    fn free_buf_only(&mut self) {
        if !self.ptr.is_null() {
            unsafe { free_bytes(self.ptr as *mut u8, self.cap * core::mem::size_of::<DirEntRec>()) };
            self.ptr = core::ptr::null_mut();
            self.len = 0;
            self.cap = 0;
        }
    }
}

fn read_u32le(bytes: &[u8], off: usize) -> usize {
    let mut value = 0usize;
    for i in 0..4 {
        value |= (bytes[off + i] as usize) << (8 * i);
    }
    value
}

fn read_u64le(bytes: &[u8], off: usize) -> u64 {
    let mut value = 0u64;
    for i in 0..8 {
        value |= (bytes[off + i] as u64) << (8 * i);
    }
    value
}

fn read_dir_entries(path: &[u8]) -> Result<DirVec, i32> {
    let fd = wasi::open_dir_path(path)?;
    let mut out = DirVec::new();
    let mut buf_len = 4096usize;
    let mut raw = unsafe { alloc_bytes(buf_len, 8) };
    if raw.is_null() {
        wasi::close_fd(fd);
        out.free_all();
        return Err(28);
    }
    let mut cookie = 0u64;
    let result = loop {
        let buf = unsafe { core::slice::from_raw_parts_mut(raw, buf_len) };
        let nread = match wasi::readdir(fd, cookie, buf) {
            Ok(found) => found,
            Err(errno) => break Err(errno),
        };
        if nread == 0 {
            break Ok(());
        }
        let mut offset = 0usize;
        let mut parsed = false;
        let mut last_next = cookie;
        let mut incomplete = false;
        let mut oom = false;
        while offset + 24 <= nread {
            let namlen = read_u32le(buf, offset + 16);
            if offset + 24 + namlen > nread {
                incomplete = true;
                break;
            }
            let name_raw = &buf[offset + 24..offset + 24 + namlen];
            let next = read_u64le(buf, offset);
            let filetype = buf[offset + 20];
            if name_raw != b"." && name_raw != b".." {
                let mut owned = ByteBuf::new();
                owned.push_lossy(name_raw);
                let name = alloc_str_bytes(owned.as_slice());
                owned.free();
                if name.is_null() {
                    oom = true;
                    break;
                }
                out.push(name, filetype);
            }
            offset += 24 + namlen;
            parsed = true;
            last_next = next;
        }
        if oom {
            break Err(28);
        }
        if !parsed {
            if incomplete && nread == buf_len && buf_len < 1048576 {
                unsafe { free_bytes(raw, buf_len) };
                buf_len *= 2;
                raw = unsafe { alloc_bytes(buf_len, 8) };
                if raw.is_null() {
                    break Err(28);
                }
                continue;
            }
            break Ok(());
        }
        if incomplete {
            cookie = last_next;
            continue;
        }
        if nread < buf_len {
            break Ok(());
        }
        cookie = last_next;
    };
    unsafe { free_bytes(raw, buf_len) };
    wasi::close_fd(fd);
    match result {
        Ok(()) => Ok(out),
        Err(errno) => {
            out.free_all();
            Err(errno)
        }
    }
}

fn str_array_take(mut items: StrVec) -> *mut u8 {
    let out = array_new(items.len, 8);
    if !out.is_null() {
        for ptr in items.slice() {
            array_push(out, *ptr as u64, 8);
        }
    }
    items.free_buf_only();
    out
}

fn fs_read_dir_impl(path: &[u8]) -> Result<StrVec, *mut u8> {
    let mut entries = match read_dir_entries(path) {
        Ok(found) => found,
        Err(errno) => return Err(err_for_path_errno("readDir failed for ", path, errno)),
    };
    entries.sort_by_name();
    let mut out = StrVec::new();
    for rec in entries.slice() {
        out.push(rec.name);
    }
    entries.free_buf_only();
    Ok(out)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_fs_read_dir(path: *const u8) -> *mut u8 {
    let bytes = str_bytes(path);
    match fs_read_dir_impl(bytes) {
        Ok(items) => str_array_take(items),
        Err(err) => {
            release_str(err);
            str_array_take(StrVec::new())
        }
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_fs_read_dir_err(path: *const u8) -> *mut u8 {
    let bytes = str_bytes(path);
    match fs_read_dir_impl(bytes) {
        Ok(mut items) => {
            items.free_all();
            alloc_str_bytes(b"")
        }
        Err(err) => err,
    }
}

fn fs_glob_match(pat: &[u8], name: &[u8]) -> bool {
    let (mut px, mut nx) = (0usize, 0usize);
    let (mut star, mut mark) = (None::<usize>, 0usize);
    while nx < name.len() {
        if px < pat.len() && (pat[px] == b'?' || pat[px] == name[nx]) {
            px += 1;
            nx += 1;
        } else if px < pat.len() && pat[px] == b'*' {
            star = Some(px);
            mark = nx;
            px += 1;
        } else if let Some(s) = star {
            px = s + 1;
            mark += 1;
            nx = mark;
        } else {
            return false;
        }
    }
    while px < pat.len() && pat[px] == b'*' {
        px += 1;
    }
    px == pat.len()
}

fn has_wildcard(comp: &[u8]) -> bool {
    comp.iter().any(|b| *b == b'*' || *b == b'?')
}

fn join_literal(base: &[u8], comp: &[u8]) -> ByteBuf {
    let mut next = ByteBuf::new();
    if base == b"/" {
        next.push_slice(b"/");
        next.push_slice(comp);
    } else if base.is_empty() {
        next.push_slice(comp);
    } else {
        next.push_slice(base);
        next.push_slice(b"/");
        next.push_slice(comp);
    }
    next
}

fn join_slash(base: &[u8], name: &[u8]) -> ByteBuf {
    let mut next = ByteBuf::new();
    next.push_slice(base);
    if base != b"/" {
        next.push_slice(b"/");
    }
    next.push_slice(name);
    next
}

fn glob_exists(path: &[u8]) -> bool {
    !path.contains(&0) && wasi::stat_path(path, false).is_ok()
}

fn glob_walk(
    base: &[u8],
    comps: &[*mut u8],
    idx: usize,
    out: &mut StrVec,
) -> Result<(), *mut u8> {
    if idx >= comps.len() {
        if glob_exists(base) {
            out.push(alloc_str_bytes(base));
        }
        return Ok(());
    }
    let comp = str_bytes(comps[idx]);
    if comp == b"**" {
        glob_walk(base, comps, idx + 1, out)?;
        let mut entries = match read_dir_entries(base) {
            Ok(found) => found,
            Err(errno) => return Err(err_for_path_errno("glob failed for ", base, errno)),
        };
        let mut dirs = StrVec::new();
        for rec in entries.slice() {
            if rec.filetype == wasi::FILETYPE_DIRECTORY {
                let name = alloc_str_bytes(str_bytes(rec.name));
                dirs.push(name);
            }
        }
        entries.free_all();
        dirs.sort();
        for dir in dirs.slice() {
            let mut child = join_slash(base, str_bytes(*dir));
            let result = glob_walk(child.as_slice(), comps, idx, out);
            child.free();
            result?;
        }
        dirs.free_all();
        return Ok(());
    }
    if !has_wildcard(comp) {
        let mut next = join_literal(base, comp);
        let exists = glob_exists(next.as_slice());
        let result = if exists {
            glob_walk(next.as_slice(), comps, idx + 1, out)
        } else {
            Ok(())
        };
        next.free();
        return result;
    }
    let mut entries = match read_dir_entries(base) {
        Ok(found) => found,
        Err(errno) => return Err(err_for_path_errno("glob failed for ", base, errno)),
    };
    let mut names = StrVec::new();
    for rec in entries.slice() {
        let name = str_bytes(rec.name);
        if fs_glob_match(comp, name) {
            names.push(alloc_str_bytes(name));
        }
    }
    entries.free_all();
    names.sort();
    for name in names.slice() {
        let raw = str_bytes(*name);
        let mut next = if base.is_empty() {
            let mut own = ByteBuf::new();
            own.push_slice(raw);
            own
        } else {
            join_slash(base, raw)
        };
        let result = glob_walk(next.as_slice(), comps, idx + 1, out);
        next.free();
        result?;
    }
    names.free_all();
    Ok(())
}

fn fs_glob_impl(pattern: &[u8]) -> Result<StrVec, *mut u8> {
    if pattern.is_empty() {
        return Err(alloc_str_bytes(b"glob pattern must not be empty"));
    }
    let absolute = pattern.first() == Some(&b'/');
    let mut comps = StrVec::new();
    let mut start = 0usize;
    let mut i = 0usize;
    loop {
        if i == pattern.len() || pattern[i] == b'/' {
            let comp = &pattern[start..i];
            if !comp.is_empty() {
                comps.push(alloc_str_bytes(comp));
            }
            if i == pattern.len() {
                break;
            }
            start = i + 1;
        }
        i += 1;
    }
    let comp_slice = comps.slice();
    let mut literal = 0usize;
    while literal < comp_slice.len()
        && !has_wildcard(str_bytes(comp_slice[literal]))
        && str_bytes(comp_slice[literal]) != b"**"
    {
        literal += 1;
    }
    let mut base = ByteBuf::new();
    if absolute {
        base.push_slice(b"/");
    }
    for comp in &comp_slice[..literal] {
        let raw = str_bytes(*comp);
        if base.as_slice() == b"/" {
            base.push_slice(raw);
        } else if base.as_slice().is_empty() {
            base.push_slice(raw);
        } else {
            base.push_slice(b"/");
            base.push_slice(raw);
        }
    }
    if base.as_slice().is_empty() {
        base.push_slice(b".");
    }
    if literal == comp_slice.len() {
        let mut out = StrVec::new();
        if glob_exists(pattern) {
            out.push(alloc_str_bytes(pattern));
        }
        comps.free_all();
        base.free();
        return Ok(out);
    }
    if literal > 0 && !glob_exists(base.as_slice()) {
        comps.free_all();
        base.free();
        return Ok(StrVec::new());
    }
    let mut out = StrVec::new();
    let result = glob_walk(base.as_slice(), comps.slice(), literal, &mut out);
    comps.free_all();
    base.free();
    match result {
        Ok(()) => {
            out.sort();
            Ok(out)
        }
        Err(err) => {
            out.free_all();
            Err(err)
        }
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_fs_glob(pattern: *const u8) -> *mut u8 {
    let bytes = str_bytes(pattern);
    match fs_glob_impl(bytes) {
        Ok(items) => str_array_take(items),
        Err(err) => {
            release_str(err);
            str_array_take(StrVec::new())
        }
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_fs_glob_err(pattern: *const u8) -> *mut u8 {
    let bytes = str_bytes(pattern);
    match fs_glob_impl(bytes) {
        Ok(mut items) => {
            items.free_all();
            alloc_str_bytes(b"")
        }
        Err(err) => err,
    }
}

fn remove_all_dir(dir: &[u8], top: &[u8]) -> Result<(), *mut u8> {
    let mut entries = match read_dir_entries(dir) {
        Ok(found) => found,
        Err(errno) => return Err(err_for_path_errno("removeAll failed for ", top, errno)),
    };
    let mut index = 0usize;
    while index < entries.len {
        let (name_ptr, filetype) = {
            let rec = unsafe { entries.ptr.add(index).read() };
            (rec.name, rec.filetype)
        };
        let mut child = join_slash(dir, str_bytes(name_ptr));
        let child_result: Result<(), *mut u8> = if filetype == wasi::FILETYPE_DIRECTORY {
            remove_all_dir(child.as_slice(), top)
        } else {
            match wasi::unlink_file(child.as_slice()) {
                Ok(()) => Ok(()),
                Err(wasi::ERRNO_NOENT) => Ok(()),
                Err(errno) => Err(err_for_path_errno("removeAll failed for ", top, errno)),
            }
        };
        child.free();
        release_str(name_ptr);
        if let Err(err) = child_result {
            let mut j = index + 1;
            while j < entries.len {
                let rec = unsafe { entries.ptr.add(j).read() };
                release_str(rec.name);
                j += 1;
            }
            entries.free_buf_only();
            return Err(err);
        }
        index += 1;
    }
    entries.free_buf_only();
    match wasi::remove_directory(dir) {
        Ok(()) => Ok(()),
        Err(wasi::ERRNO_NOENT) => Ok(()),
        Err(errno) => Err(err_for_path_errno("removeAll failed for ", top, errno)),
    }
}

fn fs_remove_all_impl(path: &[u8]) -> Result<bool, *mut u8> {
    check_protected_write_bytes(path);
    let st = match wasi::stat_path(path, false) {
        Ok(found) => found,
        Err(wasi::ERRNO_NOENT) => return Ok(false),
        Err(errno) => return Err(err_for_path_errno("removeAll failed for ", path, errno)),
    };
    if st.filetype != wasi::FILETYPE_DIRECTORY {
        return match wasi::unlink_file(path) {
            Ok(()) => Ok(true),
            Err(errno) => Err(err_for_path_errno("removeAll failed for ", path, errno)),
        };
    }
    match remove_all_dir(path, path) {
        Ok(()) => Ok(true),
        Err(err) => Err(err),
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_fs_remove_all(path: *const u8) -> bool {
    let bytes = str_bytes(path);
    match fs_remove_all_impl(bytes) {
        Ok(done) => done,
        Err(err) => {
            release_str(err);
            false
        }
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_fs_remove_all_err(path: *const u8) -> *mut u8 {
    let bytes = str_bytes(path);
    match fs_remove_all_impl(bytes) {
        Ok(_) => alloc_str_bytes(b""),
        Err(err) => err,
    }
}

fn err_from_to(head: &str, from: &[u8], to: &[u8], errno: i32) -> *mut u8 {
    let mut msg = ByteBuf::new();
    msg.push_str(head);
    msg.push_str("from `");
    msg.push_lossy(from);
    msg.push_str("` to `");
    msg.push_lossy(to);
    msg.push_str("`: ");
    push_errno_text(&mut msg, errno);
    let out = alloc_str_bytes(msg.as_slice());
    msg.free();
    out
}

fn copy_stream_impl(from: &[u8], to: &[u8], head: &str) -> Result<(), *mut u8> {
    let src = match wasi::open_path(from, 0, 0) {
        Ok(found) => found,
        Err(errno) => return Err(err_from_to(head, from, to, errno)),
    };
    let dst = match wasi::open_path(to, wasi::OFLAGS_CREAT | wasi::OFLAGS_TRUNC, 0) {
        Ok(found) => found,
        Err(errno) => {
            wasi::close_fd(src);
            return Err(err_from_to(head, from, to, errno));
        }
    };
    let mut result = Ok(());
    loop {
        let mut chunk = [0u8; 4096];
        match wasi::read_fd(src, &mut chunk) {
            Ok(0) => break,
            Ok(n) => {
                if let Err(errno) = wasi::write_fd_all(dst, &chunk[..n]) {
                    result = Err(err_from_to(head, from, to, errno));
                    break;
                }
            }
            Err(errno) => {
                result = Err(err_from_to(head, from, to, errno));
                break;
            }
        }
    }
    wasi::close_fd(src);
    wasi::close_fd(dst);
    result
}

fn fs_copy_impl(from: &[u8], to: &[u8], mode: i64) -> Result<(), *mut u8> {
    check_protected_write_bytes(to);
    if mode == 1 && wasi::stat_path(to, true).is_ok() {
        return Ok(());
    }
    copy_stream_impl(from, to, "copy failed ")
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_fs_copy_err(from: *const u8, to: *const u8, mode: i64) -> *mut u8 {
    let from_bytes = str_bytes(from);
    let to_bytes = str_bytes(to);
    match fs_copy_impl(from_bytes, to_bytes, mode) {
        Ok(()) => alloc_str_bytes(b""),
        Err(err) => err,
    }
}

fn fs_move_impl(from: &[u8], to: &[u8]) -> Result<(), *mut u8> {
    check_protected_write_bytes(from);
    check_protected_write_bytes(to);
    match wasi::rename_path(from, to) {
        Ok(()) => Ok(()),
        Err(_) => {
            copy_stream_impl(from, to, "move failed ")?;
            match wasi::unlink_file(from) {
                Ok(()) => Ok(()),
                Err(errno) => Err(err_from_to("move failed ", from, to, errno)),
            }
        }
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_fs_move_err(from: *const u8, to: *const u8) -> *mut u8 {
    let from_bytes = str_bytes(from);
    let to_bytes = str_bytes(to);
    match fs_move_impl(from_bytes, to_bytes) {
        Ok(()) => alloc_str_bytes(b""),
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
