#[cfg(not(feature = "freestanding"))]
pub mod host_items {
use super::super::common::*;
use super::super::string::*;
use super::super::sync::*;
use super::super::io::*;
use super::super::json_tape::{
    array_count, array_iter, bool_at, float_at, int_at, key_at, object_count, object_iter,
    parse_tape, parse_typed, split_typed_desc, str_at, tape_handle_id, tape_is_handle,
    tape_handle_magic, tape_key_eq, tape_materialize, tape_materialize_fast, tape_release, tape_release_fast, tape_resolve, tape_resolve_fast, tape_retain, tape_tag, tape_upgrade_get,
    tape_upgrade_set, tape_write_doc, JsonDoc, TypedVal, TAPE_ARRAY, TAPE_BOOL, TAPE_FLOAT,
    TAPE_INT, TAPE_NULL, TAPE_STR,
};

pub struct ByteBufferState {
    pub data: ByteData,
    pub(crate) block_total: usize,
}

impl ByteBufferState {
    pub(crate) fn from_owned_vec(data: Vec<u8>) -> Self {
        Self {
            data: ByteData::from_owned_vec(data),
            block_total: 0,
        }
    }
}

enum ByteDataInner {
    Inline { ptr: *mut u8, len: usize },
    Owned(Vec<u8>),
}

pub struct ByteData {
    inner: ByteDataInner,
}

impl ByteData {
    pub(crate) fn from_owned_vec(data: Vec<u8>) -> Self {
        Self {
            inner: ByteDataInner::Owned(data),
        }
    }

    pub fn as_ptr(&self) -> *const u8 {
        match &self.inner {
            ByteDataInner::Inline { ptr, .. } => *ptr,
            ByteDataInner::Owned(data) => data.as_ptr(),
        }
    }

    pub fn as_mut_ptr(&self) -> *mut u8 {
        match &self.inner {
            ByteDataInner::Inline { ptr, .. } => *ptr,
            ByteDataInner::Owned(data) => data.as_ptr().cast_mut(),
        }
    }

    pub fn capacity(&self) -> usize {
        match &self.inner {
            ByteDataInner::Inline { len, .. } => *len,
            ByteDataInner::Owned(data) => data.capacity(),
        }
    }

    pub fn clone(&self) -> Vec<u8> {
        self.as_slice().to_vec()
    }

    pub fn as_slice(&self) -> &[u8] {
        match &self.inner {
            ByteDataInner::Inline { ptr, len } => {
                if *len == 0 {
                    &[]
                } else {
                    unsafe { core::slice::from_raw_parts(*ptr, *len) }
                }
            }
            ByteDataInner::Owned(data) => data.as_slice(),
        }
    }

    pub fn as_mut_slice(&mut self) -> &mut [u8] {
        match &mut self.inner {
            ByteDataInner::Inline { ptr, len } => {
                if *len == 0 {
                    &mut []
                } else {
                    unsafe { core::slice::from_raw_parts_mut(*ptr, *len) }
                }
            }
            ByteDataInner::Owned(data) => data.as_mut_slice(),
        }
    }
}

impl core::ops::Deref for ByteData {
    type Target = [u8];

    fn deref(&self) -> &[u8] {
        self.as_slice()
    }
}

impl core::ops::DerefMut for ByteData {
    fn deref_mut(&mut self) -> &mut [u8] {
        self.as_mut_slice()
    }
}

impl core::fmt::Debug for ByteData {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        self.as_slice().fmt(f)
    }
}

impl PartialEq for ByteData {
    fn eq(&self, other: &Self) -> bool {
        self.as_slice() == other.as_slice()
    }
}

impl PartialEq<[u8]> for ByteData {
    fn eq(&self, other: &[u8]) -> bool {
        self.as_slice() == other
    }
}

impl PartialEq<Vec<u8>> for ByteData {
    fn eq(&self, other: &Vec<u8>) -> bool {
        self.as_slice() == other.as_slice()
    }
}

pub(crate) fn bytes_state(buf: *mut u8) -> &'static mut ByteBufferState {
    if buf.is_null() {
        unsafe {
            rnx_panic(b"null byte buffer\0".as_ptr(), "null byte buffer".len());
        }
    }
    unsafe { &mut *(buf as *mut ByteBufferState) }
}

pub(crate) fn bytes_range(buf: *mut u8, off: i64, size: i64) -> (usize, usize) {
    let st = bytes_state(buf);
    if off < 0 || size < 0 {
        unsafe {
            rnx_panic(b"byte buffer out of bounds\0".as_ptr(), "byte buffer out of bounds".len());
        }
    }
    let start = off as usize;
    let end = start.saturating_add(size as usize);
    if end > st.data.len() {
        unsafe {
            rnx_panic(b"byte buffer out of bounds\0".as_ptr(), "byte buffer out of bounds".len());
        }
    }
    (start, end)
}

pub fn bytes_alloc_impl(cap: i64) -> *mut u8 {
    if cap < 0 {
        unsafe {
            rnx_panic(b"negative byte buffer capacity\0".as_ptr(), "negative byte buffer capacity".len());
        }
    }
    let cap = cap as usize;
    let header = core::mem::size_of::<ByteBufferState>();
    let total = match header.checked_add(cap) {
        Some(found) => found,
        None => unsafe {
            rnx_panic(b"byte buffer out of memory\0".as_ptr(), "byte buffer out of memory".len());
        },
    };
    let align = core::mem::align_of::<ByteBufferState>();
    let base = if freelist_span_for_size(total).is_some() {
        unsafe { rnx_freelist_alloc_fn(total, align) }
    } else {
        match std::alloc::Layout::from_size_align(total, align) {
            Ok(layout) => unsafe { std::alloc::alloc(layout) },
            Err(_) => core::ptr::null_mut(),
        }
    };
    if base.is_null() {
        unsafe {
            rnx_panic(b"byte buffer out of memory\0".as_ptr(), "byte buffer out of memory".len());
        }
    }
    let data_ptr = unsafe { base.add(header) };
    if cap > 0 {
        unsafe { core::ptr::write_bytes(data_ptr, 0, cap) };
    }
    unsafe {
        core::ptr::write(
            base as *mut ByteBufferState,
            ByteBufferState {
                data: ByteData {
                    inner: ByteDataInner::Inline {
                        ptr: data_ptr,
                        len: cap,
                    },
                },
                block_total: total,
            },
        );
    }
    base
}

pub fn bytes_len_impl(buf: *mut u8) -> i64 {
    bytes_state(buf).data.len() as i64
}

pub fn bytes_free_impl(buf: *mut u8) {
    if buf.is_null() {
        return;
    }
    unsafe {
        let st = &mut *(buf as *mut ByteBufferState);
        let block_total = st.block_total;
        if block_total > 0 {
            let data = core::mem::replace(&mut st.data, ByteData::from_owned_vec(Vec::new()));
            drop(data);
            rnx_freelist_free_fn(buf, block_total, core::mem::align_of::<ByteBufferState>());
        } else {
            drop(Box::from_raw(buf as *mut ByteBufferState));
        }
    }
}

pub fn bytes_copy_within_impl(buf: *mut u8, target: i64, start: i64, end: i64) {
    let (s, e) = bytes_range(buf, start, end - start);
    let len = e - s;
    let (t, te) = bytes_range(buf, target, len as i64);
    let st = bytes_state(buf);
    st.data.copy_within(s..e, t);
    let _ = te;
}

pub fn bytes_read_impl(buf: *mut u8, off: i64, size: i64) -> u64 {
    let (s, e) = bytes_range(buf, off, size);
    let st = bytes_state(buf);
    let mut v: u64 = 0;
    for (i, b) in st.data[s..e].iter().enumerate() {
        v |= (*b as u64) << (8 * i);
    }
    v
}

pub fn bytes_read_be_impl(buf: *mut u8, off: i64, size: i64) -> u64 {
    let (s, e) = bytes_range(buf, off, size);
    let st = bytes_state(buf);
    let mut v: u64 = 0;
    for b in st.data[s..e].iter() {
        v = (v << 8) | (*b as u64);
    }
    v
}

pub fn bytes_write_impl(buf: *mut u8, off: i64, size: i64, val: u64) {
    let (s, e) = bytes_range(buf, off, size);
    let st = bytes_state(buf);
    for (i, slot) in st.data[s..e].iter_mut().enumerate() {
        *slot = ((val >> (8 * i)) & 0xFF) as u8;
    }
}

pub fn bytes_write_be_impl(buf: *mut u8, off: i64, size: i64, val: u64) {
    let (s, e) = bytes_range(buf, off, size);
    let st = bytes_state(buf);
    let n = e - s;
    for (i, slot) in st.data[s..e].iter_mut().enumerate() {
        *slot = ((val >> (8 * (n - 1 - i))) & 0xFF) as u8;
    }
}

pub fn bytes_read_string_impl(buf: *mut u8, off: i64, len: i64) -> String {
    let (s, e) = bytes_range(buf, off, len);
    String::from_utf8_lossy(&bytes_state(buf).data[s..e]).into_owned()
}

pub fn bytes_write_string_impl(buf: *mut u8, off: i64, text: &[u8]) -> i64 {
    let (s, e) = bytes_range(buf, off, text.len() as i64);
    bytes_state(buf).data[s..e].copy_from_slice(text);
    text.len() as i64
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_bytes_alloc(cap: i64) -> *mut u8 {
    bytes_alloc_impl(cap)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_bytes_free(buf: *mut u8) {
    bytes_free_impl(buf)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_bytes_len(buf: *mut u8) -> i64 {
    bytes_len_impl(buf)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_bytes_data(buf: *mut u8) -> *mut u8 {
    bytes_state(buf).data.as_mut_ptr()
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_bytes_cap(buf: *mut u8) -> i64 {
    bytes_len_impl(buf)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_bytes_copy_within(buf: *mut u8, target: i64, start: i64, end: i64) {
    bytes_copy_within_impl(buf, target, start, end)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_bytes_to_array(buf: *mut u8) -> *mut u8 {
    let st = bytes_state(buf);
    let out = unsafe { rnx_array_new(st.data.len(), 8) };
    if out.is_null() {
        return out;
    }
    let data = arr_data(out);
    if !data.is_null() {
        for (i, b) in st.data.iter().enumerate() {
            unsafe { (data.add(i * 8) as *mut i64).write_unaligned(*b as i64) };
        }
    }
    arr_write(out, st.data.len(), st.data.len(), data);
    out
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_bytes_from_array(arr: *const u8) -> *mut u8 {
    let len = arr_len(arr);
    let out = bytes_alloc_impl(len as i64);
    let data = arr_data(arr);
    if !data.is_null() {
        let st = bytes_state(out);
        for i in 0..len {
            let v = unsafe { (data.add(i * 8) as *const i64).read_unaligned() };
            st.data[i] = v as u8;
        }
    }
    out
}

bytes_read_int!(rnx_bytes_read_u8, rnx_bytes_read_u8_be, 1, zero_extend);
bytes_read_int!(rnx_bytes_read_i8, rnx_bytes_read_i8_be, 1, sign_extend);
bytes_read_int!(rnx_bytes_read_u16le, rnx_bytes_read_u16be, 2, zero_extend);
bytes_read_int!(rnx_bytes_read_i16le, rnx_bytes_read_i16be, 2, sign_extend);
bytes_read_int!(rnx_bytes_read_u32le, rnx_bytes_read_u32be, 4, zero_extend);
bytes_read_int!(rnx_bytes_read_i32le, rnx_bytes_read_i32be, 4, sign_extend);
bytes_read_int!(rnx_bytes_read_i64le, rnx_bytes_read_i64be, 8, sign_extend);

bytes_write_int!(rnx_bytes_write_u8, rnx_bytes_write_u8_be, 1);
bytes_write_int!(rnx_bytes_write_u16le, rnx_bytes_write_u16be, 2);
bytes_write_int!(rnx_bytes_write_u32le, rnx_bytes_write_u32be, 4);
bytes_write_int!(rnx_bytes_write_u64le, rnx_bytes_write_u64be, 8);

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_bytes_read_f32le(buf: *mut u8, off: i64) -> u64 {
    let bits = bytes_read_impl(buf, off, 4) as u32;
    (f32::from_bits(bits) as f64).to_bits()
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_bytes_read_f32be(buf: *mut u8, off: i64) -> u64 {
    let bits = bytes_read_be_impl(buf, off, 4) as u32;
    (f32::from_bits(bits) as f64).to_bits()
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_bytes_read_f64le(buf: *mut u8, off: i64) -> u64 {
    bytes_read_impl(buf, off, 8)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_bytes_read_f64be(buf: *mut u8, off: i64) -> u64 {
    bytes_read_be_impl(buf, off, 8)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_bytes_write_f32le(buf: *mut u8, off: i64, bits: u64) {
    let v = f64::from_bits(bits) as f32;
    bytes_write_impl(buf, off, 4, v.to_bits() as u64)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_bytes_write_f32be(buf: *mut u8, off: i64, bits: u64) {
    let v = f64::from_bits(bits) as f32;
    bytes_write_be_impl(buf, off, 4, v.to_bits() as u64)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_bytes_write_f64le(buf: *mut u8, off: i64, bits: u64) {
    bytes_write_impl(buf, off, 8, bits)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_bytes_write_f64be(buf: *mut u8, off: i64, bits: u64) {
    bytes_write_be_impl(buf, off, 8, bits)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_bytes_read_string(buf: *mut u8, off: i64, len: i64) -> *mut u8 {
    let text = bytes_read_string_impl(buf, off, len);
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
pub unsafe extern "C" fn rnx_bytes_write_string(buf: *mut u8, off: i64, s: *const u8) -> i64 {
    bytes_write_string_impl(buf, off, str_bytes(s))
}

pub const GKEY_INT: u8 = 1;
pub const GKEY_FLOAT: u8 = 2;
pub const GKEY_BOOL: u8 = 3;
pub const GKEY_STR: u8 = 4;
pub const GKEY_OBJ: u8 = 5;

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct GKey {
    pub kind: u8,
    pub bits: u64,
    pub text: Option<String>,
}

#[derive(Clone, Debug)]
pub struct GVal {
    pub kind: u8,
    pub bits: u64,
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct SplitMixHasher(u64);

impl std::hash::Hasher for SplitMixHasher {
    fn write(&mut self, bytes: &[u8]) -> () {
        for chunk in bytes.chunks(8) {
            let mut word = [0u8; 8];
            word[..chunk.len()].copy_from_slice(chunk);
            self.0 = splitmix64(self.0.wrapping_add(u64::from_le_bytes(word)));
        }
    }
    fn finish(&self) -> u64 {
        splitmix64(self.0)
    }
}

pub(crate) fn splitmix64(mut z: u64) -> u64 {
    z = z.wrapping_add(0x9E3779B97F4A7C15);
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58476D1CE4E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D049BB133111EB);
    z ^ (z >> 31)
}

#[derive(Debug, Default, Clone, Copy)]
pub struct SplitMixBuild;

impl std::hash::BuildHasher for SplitMixBuild {
    type Hasher = SplitMixHasher;
    fn build_hasher(&self) -> SplitMixHasher {
        SplitMixHasher(0x9E3779B97F4A7C15)
    }
}

pub(crate) const GMAP_INDEX_THRESHOLD: usize = 8;

pub struct GenericMapState {
    inner: RwLock<GenericMapStateInner>,
}

pub(crate) struct GenericMapStateInner {
    pub(crate) entries: Vec<GEntry>,
    pub(crate) index: Option<std::collections::HashMap<GKey, usize, SplitMixBuild>>,
    pub(crate) count: usize,
}

pub(crate) struct GEntry {
    #[allow(dead_code)]
    pub(crate) key: GKey,
    pub(crate) krepr: u64,
    pub(crate) val: GVal,
    pub(crate) active: bool,
}

pub(crate) fn gkey_canon_float(bits: u64) -> u64 {
    if f64::from_bits(bits).is_nan() {
        f64::NAN.to_bits()
    } else {
        bits
    }
}

pub(crate) fn gkey_of(rep: u64) -> GKey {
    if let Some(tag) = any_inline_tag(rep) {
        return match tag {
            TAG_INT => GKey { kind: GKEY_INT, bits: any_inline_payload(rep), text: None },
            TAG_BOOL => GKey { kind: GKEY_BOOL, bits: any_inline_payload(rep), text: None },
            _ => GKey { kind: GKEY_OBJ, bits: rep, text: None },
        };
    }
    // Scalar values stay unboxed when a generic call forwards them straight to
    // the native map. An untagged 8-aligned word is then a key by value, not a
    // box, and checking the box set would take a lock for every lookup.
    if rep & ANY_BOX_MASK == 0 {
        return GKey { kind: GKEY_OBJ, bits: rep, text: None };
    }
    match any_box_addr(rep) {
        Some(addr) => {
            let payload = unsafe { ((addr as *const u8).add(8) as *const u64).read_unaligned() };
            match (rep & ANY_BOX_MASK) as u32 {
                x if x == ANY_BOX_INT as u32 => GKey { kind: GKEY_INT, bits: payload, text: None },
                x if x == ANY_BOX_BOOL as u32 => GKey { kind: GKEY_BOOL, bits: payload & 1, text: None },
                x if x == ANY_BOX_FLOAT as u32 => {
                    GKey { kind: GKEY_FLOAT, bits: gkey_canon_float(payload), text: None }
                }
                _ => {
                    let text = native_str(payload as *const u8);
                    let bits = fnv1a(&text);
                    GKey { kind: GKEY_STR, bits, text: Some(text) }
                }
            }
        }
        None => GKey { kind: GKEY_OBJ, bits: rep, text: None },
    }
}

pub(crate) fn gval_of(rep: u64) -> GVal {
    if let Some(tag) = any_inline_tag(rep) {
        let kind = match tag {
            TAG_INT => GKEY_INT,
            TAG_BOOL => GKEY_BOOL,
            _ => GKEY_OBJ,
        };
        return GVal { kind, bits: rep };
    }
    if rep & ANY_BOX_MASK == 0 {
        return GVal { kind: GKEY_OBJ, bits: rep };
    }
    match any_box_addr(rep) {
        Some(_) => {
            let kind = match (rep & ANY_BOX_MASK) as u32 {
                x if x == ANY_BOX_INT as u32 => GKEY_INT,
                x if x == ANY_BOX_BOOL as u32 => GKEY_BOOL,
                x if x == ANY_BOX_FLOAT as u32 => GKEY_FLOAT,
                _ => GKEY_STR,
            };
            GVal { kind, bits: rep }
        }
        None => GVal { kind: GKEY_OBJ, bits: rep },
    }
}

pub(crate) fn gval_is_box(v: &GVal) -> bool {
    v.bits != 0 && any_inline_tag(v.bits).is_none() && any_box_addr(v.bits).is_some()
}

pub(crate) fn gval_retain(v: &GVal) {
    if any_inline_tag(v.bits).is_some() {
        return;
    }
    if v.bits < MIN_HEAP_ADDR {
        return;
    }
    if gval_is_box(v) {
        unsafe { rnx_any_retain(v.bits) };
        return;
    }
    if v.bits != 0 && heap_tracked(v.bits).is_some() {
        unsafe { rnx_any_retain(v.bits) };
    }
}

pub(crate) fn gkey_retain(krepr: u64) {
    if any_inline_tag(krepr).is_some() {
        return;
    }
    if krepr < MIN_HEAP_ADDR {
        return;
    }
    if krepr != 0 && any_box_addr(krepr).is_some() {
        unsafe { rnx_any_retain(krepr) };
        return;
    }
    if krepr != 0 && heap_tracked(krepr).is_some() {
        unsafe { rnx_any_retain(krepr) };
    }
}

pub(crate) fn gkey_release(krepr: u64) {
    if any_inline_tag(krepr).is_some() {
        return;
    }
    if krepr < MIN_HEAP_ADDR {
        return;
    }
    if krepr != 0 && any_box_addr(krepr).is_some() {
        unsafe { rnx_any_release(krepr) };
        return;
    }
    if krepr != 0 && heap_tracked(krepr).is_some() {
        unsafe { rnx_any_release(krepr) };
    }
}

pub(crate) fn gval_release(v: &GVal) {
    if any_inline_tag(v.bits).is_some() {
        return;
    }
    if v.bits < MIN_HEAP_ADDR {
        return;
    }
    if gval_is_box(v) {
        unsafe { rnx_any_release(v.bits) };
        return;
    }
    if v.bits != 0 && heap_tracked(v.bits).is_some() {
        unsafe { rnx_any_release(v.bits) };
    }
}

impl GenericMapState {
    pub fn new() -> GenericMapState {
        GenericMapState {
            inner: RwLock::new(GenericMapStateInner {
                entries: Vec::new(),
                index: None,
                count: 0,
            }),
        }
    }

    fn read<R>(&self, f: impl FnOnce(&GenericMapStateInner) -> R) -> R {
        let inner = self.inner.read().unwrap_or_else(|e| e.into_inner());
        f(&inner)
    }

    fn write<R>(&self, f: impl FnOnce(&mut GenericMapStateInner) -> R) -> R {
        let mut inner = self.inner.write().unwrap_or_else(|e| e.into_inner());
        f(&mut inner)
    }

    pub fn set(&self, krepr: u64, vrepr: u64) {
        self.write(|st| st.set_inner(krepr, vrepr));
    }

    pub fn get(&self, krepr: u64) -> Option<u64> {
        self.read(|st| st.get_inner(krepr))
    }

    pub fn has(&self, krepr: u64) -> bool {
        self.read(|st| st.has_inner(krepr))
    }

    pub fn delete(&self, krepr: u64) -> bool {
        self.write(|st| st.delete_inner(krepr))
    }

    pub fn len(&self) -> usize {
        self.read(|st| st.count)
    }

    pub fn clear(&self) {
        self.write(|st| st.clear_inner());
    }

    pub fn live_key_reprs(&self) -> Vec<u64> {
        self.read(|st| {
            let mut out = Vec::with_capacity(st.count);
            for e in st.entries.iter().filter(|e| e.active) {
                gkey_retain(e.krepr);
                out.push(e.krepr);
            }
            out
        })
    }

    pub fn live_vals(&self) -> Vec<u64> {
        self.read(|st| {
            let mut out = Vec::with_capacity(st.count);
            for e in st.entries.iter().filter(|e| e.active) {
                gval_retain(&e.val);
                out.push(e.val.bits);
            }
            out
        })
    }

    pub fn next_active_from(&self, pos: usize) -> Option<usize> {
        self.read(|st| (pos..st.entries.len()).find(|&i| st.entries[i].active))
    }

    pub fn key_repr_at(&self, idx: usize) -> Option<u64> {
        self.read(|st| {
            let e = st.entries.get(idx)?;
            if e.active {
                gkey_retain(e.krepr);
                Some(e.krepr)
            } else {
                None
            }
        })
    }

    pub(crate) fn take_all(&self) -> Vec<GEntry> {
        self.write(|st| {
            let entries = std::mem::replace(&mut st.entries, Vec::new());
            st.index = None;
            st.count = 0;
            entries
        })
    }

    pub fn snapshot(&self) -> Vec<(u64, u64)> {
        self.read(|st| {
            let mut out = Vec::with_capacity(st.count);
            for e in st.entries.iter().filter(|e| e.active) {
                gkey_retain(e.krepr);
                gval_retain(&e.val);
                out.push((e.krepr, e.val.bits));
            }
            out
        })
    }
}

impl GenericMapStateInner {
    fn lookup(&self, key: &GKey) -> Option<usize> {
        if let Some(index) = self.index.as_ref() {
            return index.get(key).copied();
        }
        self.entries
            .iter()
            .enumerate()
            .find(|(_, e)| e.active && e.key == *key)
            .map(|(i, _)| i)
    }

    fn ensure_index(&mut self) {
        if self.index.is_some() || self.entries.len() <= GMAP_INDEX_THRESHOLD {
            return;
        }
        let mut index = std::collections::HashMap::with_hasher(SplitMixBuild);
        for (i, e) in self.entries.iter().enumerate() {
            if e.active {
                index.insert(e.key.clone(), i);
            }
        }
        self.index = Some(index);
    }

    fn set_inner(&mut self, krepr: u64, vrepr: u64) {
        let key = gkey_of(krepr);
        let val = gval_of(vrepr);
        if let Some(ix) = self.lookup(&key) {
            gval_retain(&val);
            gval_release(&self.entries[ix].val);
            self.entries[ix].val = val;
            if self.entries[ix].krepr != krepr {
                gkey_retain(krepr);
                gkey_release(self.entries[ix].krepr);
                self.entries[ix].krepr = krepr;
            }
            return;
        }
        let ix = self.entries.len();
        gkey_retain(krepr);
        gval_retain(&val);
        self.entries.push(GEntry { key: key.clone(), krepr, val, active: true });
        if let Some(index) = self.index.as_mut() {
            index.insert(key, ix);
        }
        self.count += 1;
        self.ensure_index();
    }

    fn get_inner(&self, krepr: u64) -> Option<u64> {
        let key = gkey_of(krepr);
        self.lookup(&key).and_then(|ix| {
            let e = &self.entries[ix];
            if e.active {
                gval_retain(&e.val);
                Some(e.val.bits)
            } else {
                None
            }
        })
    }

    fn has_inner(&self, krepr: u64) -> bool {
        let key = gkey_of(krepr);
        self.lookup(&key)
            .is_some_and(|ix| self.entries[ix].active)
    }

    fn delete_inner(&mut self, krepr: u64) -> bool {
        let key = gkey_of(krepr);
        let found = match self.index.as_mut() {
            Some(index) => index.remove(&key),
            None => self
                .entries
                .iter()
                .enumerate()
                .find(|(_, e)| e.active && e.key == key)
                .map(|(i, _)| i),
        };
        match found {
            Some(ix) => {
                if self.entries[ix].active {
                    self.entries[ix].active = false;
                    gkey_release(self.entries[ix].krepr);
                    gval_release(&self.entries[ix].val);
                    self.count -= 1;
                    true
                } else {
                    false
                }
            }
            None => false,
        }
    }

    fn clear_inner(&mut self) {
        for e in self.entries.iter() {
            if e.active {
                gkey_release(e.krepr);
                gval_release(&e.val);
            }
        }
        self.entries.clear();
        self.index = None;
        self.count = 0;
    }

}

pub(crate) fn gmap_state(map: *mut u8) -> &'static GenericMapState {
    if map.is_null() {
        unsafe {
            rnx_panic(b"null map handle\0".as_ptr(), "null map handle".len());
        }
    }
    unsafe { &*(map as *mut GenericMapState) }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_gmap_new() -> *mut u8 {
    Box::into_raw(Box::new(GenericMapState::new())) as *mut u8
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_gmap_free(map: *mut u8) {
    if map.is_null() {
        return;
    }
    if json_map_contains(map as u64) {
        unsafe { json_deep_free_map(map) };
        return;
    }
    if tape_is_handle(map as u64) {
        unsafe { tape_free_map(map as u64) };
        return;
    }
    let st = gmap_state(map);
    st.clear();
    unsafe {
        drop(Box::from_raw(map as *mut GenericMapState));
    }
}

fn tape_retain_if_handle(bits: u64) {
    if tape_handle_magic(bits) {
        tape_retain(bits);
    }
}

unsafe fn tape_read(handle: u64, key: u64) -> Option<u64> {
    let up = tape_upgrade_get(handle);
    if !up.is_null() {
        return gmap_state(up).get(key);
    }
    let (doc, root) = match tape_resolve_fast(handle).or_else(|| tape_resolve(handle).map(|t| (t.doc, t.root))) {
        Some(v) => v,
        None => return None,
    };
    let root = root as usize;
    for (k, v) in object_iter(&doc.nodes, root) {
        if unsafe { tape_key_matches(key_at(&doc, k), key) } {
            return Some(unsafe { tape_to_any(&doc, v) });
        }
    }
    None
}

unsafe fn tape_has_key(handle: u64, key: u64) -> bool {
    let up = tape_upgrade_get(handle);
    if !up.is_null() {
        return gmap_state(up).has(key);
    }
    let (doc, root) = match tape_resolve_fast(handle).or_else(|| tape_resolve(handle).map(|t| (t.doc, t.root))) {
        Some(v) => v,
        None => return false,
    };
    let root = root as usize;
    for (k, _) in object_iter(&doc.nodes, root) {
        if unsafe { tape_key_matches(key_at(&doc, k), key) } {
            return true;
        }
    }
    false
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_gmap_set(map: *mut u8, key: u64, val: u64) {
    if tape_is_handle(map as u64) {
        let live = unsafe { tape_upgrade(map as u64) };
        gmap_state(live).set(key, val);
        return;
    }
    gmap_state(map).set(key, val)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_gmap_get(map: *mut u8, key: u64) -> u64 {
    if tape_is_handle(map as u64) {
        return unsafe { tape_read(map as u64, key) }.unwrap_or(0);
    }
    gmap_state(map).get(key).unwrap_or(0)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_gmap_has(map: *const u8, key: u64) -> bool {
    if tape_is_handle(map as u64) {
        return unsafe { tape_has_key(map as u64, key) };
    }
    gmap_state(map as *mut u8).has(key)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_gmap_delete(map: *mut u8, key: u64) -> bool {
    if tape_is_handle(map as u64) {
        let live = unsafe { tape_upgrade(map as u64) };
        return gmap_state(live).delete(key);
    }
    gmap_state(map).delete(key)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_gmap_len(map: *const u8) -> usize {
    if tape_is_handle(map as u64) {
        let up = tape_upgrade_get(map as u64);
        if !up.is_null() {
            return gmap_state(up).len();
        }
        return match tape_resolve(map as u64) {
            Some(t) => object_count(&t.doc.nodes, t.root as usize),
            None => 0,
        };
    }
    gmap_state(map as *mut u8).len()
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_gmap_clear(map: *mut u8) {
    if tape_is_handle(map as u64) {
        let live = unsafe { tape_upgrade(map as u64) };
        gmap_state(live).clear();
        return;
    }
    gmap_state(map).clear()
}

pub(crate) fn gmap_box_array(items: &[u64], release: fn(u64)) -> *mut u8 {
    let out = unsafe { rnx_array_new(items.len(), 8) };
    if out.is_null() {
        for v in items {
            release(*v);
        }
        return out;
    }
    for v in items {
        unsafe {
            rnx_array_push(out, *v, 8);
        }
    }
    unsafe { super::super::pretty::rnx_note_array_kind(out, super::super::pretty::KIND_ANY, 0) };
    out
}

fn gmap_key_release(krepr: u64) {
    gkey_release(krepr);
}

fn gmap_val_release(bits: u64) {
    gval_release(&GVal { kind: GKEY_OBJ, bits });
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_gmap_keys(map: *const u8) -> *mut u8 {
    if tape_is_handle(map as u64) {
        let live = unsafe { tape_upgrade(map as u64) };
        let reprs = gmap_state(live).live_key_reprs();
        return gmap_box_array(&reprs, gmap_key_release);
    }
    let reprs = gmap_state(map as *mut u8).live_key_reprs();
    gmap_box_array(&reprs, gmap_key_release)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_gmap_values(map: *const u8) -> *mut u8 {
    if tape_is_handle(map as u64) {
        let live = unsafe { tape_upgrade(map as u64) };
        let vals = gmap_state(live).live_vals();
        return gmap_box_array(&vals, gmap_val_release);
    }
    let vals = gmap_state(map as *mut u8).live_vals();
    gmap_box_array(&vals, gmap_val_release)
}

// Cursor primitives for lazy map iteration. Positions are raw entry indexes
// into the insertion-ordered entries vec, tombstones included, so a cursor
// walks each entry once. Iteration is a live view: entries appended after
// the cursor are visited, deleted entries ahead of it are skipped, and a
// deleted key set again lands at the end and is visited there.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_gmap_next_key(map: *const u8, pos: i64) -> i64 {
    if pos < 0 || map.is_null() {
        return -1;
    }
    let live = gmap_live_ptr(map as *mut u8);
    if live.is_null() {
        return -1;
    }
    gmap_state(live)
        .next_active_from(pos as usize)
        .map(|i| i as i64)
        .unwrap_or(-1)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_gmap_key_at(map: *const u8, idx: i64) -> u64 {
    if idx < 0 || map.is_null() {
        return 0;
    }
    let live = gmap_live_ptr(map as *mut u8);
    if live.is_null() {
        return 0;
    }
    gmap_state(live).key_repr_at(idx as usize).unwrap_or(0)
}

const JSON_MAX_DEPTH: usize = 64;

const JSON_MAP_SHARDS: usize = 64;

pub(crate) static JSON_MAPS: std::sync::LazyLock<Vec<std::sync::RwLock<IntHashSet<usize>>>> =
    std::sync::LazyLock::new(|| {
        (0..JSON_MAP_SHARDS).map(|_| std::sync::RwLock::new(IntHashSet::default())).collect()
    });

fn json_map_shard(addr: usize) -> &'static std::sync::RwLock<IntHashSet<usize>> {
    &JSON_MAPS[(box_hash(addr) as usize) & (JSON_MAP_SHARDS - 1)]
}

pub(crate) fn json_map_add(map: *mut u8) {
    json_map_shard(map as usize).write().unwrap_or_else(|e| e.into_inner()).insert(map as usize);
}

pub(crate) fn json_map_remove(map: *mut u8) {
    json_map_shard(map as usize).write().unwrap_or_else(|e| e.into_inner()).remove(&(map as usize));
}

pub(crate) fn json_map_contains(bits: u64) -> bool {
    if bits == 0 || any_inline_tag(bits).is_some() || bits & ANY_BOX_MASK != 0 {
        return false;
    }
    json_map_shard(bits as usize).read().unwrap_or_else(|e| e.into_inner()).contains(&(bits as usize))
}

pub(crate) fn json_panic_oom() -> ! {
    unsafe {
        rnx_panic(b"json out of memory\0".as_ptr(), "json out of memory".len());
    }
}

pub(crate) fn json_box_str(s: &str) -> u64 {
    let p = alloc_str(s);
    if p.is_null() {
        json_panic_oom();
    }
    let b = unsafe { rnx_any_box(TAG_STR, p as u64) };
    unsafe { rnx_release_str(p) };
    b
}

pub(crate) fn json_tape_err(msg: &str, offset: usize, is_depth: bool) -> ! {
    if is_depth {
        unsafe {
            rnx_panic(
                b"json max depth exceeded\0".as_ptr(),
                "json max depth exceeded".len(),
            );
        }
    }
    let text = format!("json parse error: {msg} at offset {offset}");
    unsafe {
        rnx_panic(text.as_ptr(), text.len());
    }
}

unsafe fn tape_box_tape_str(bytes: &[u8]) -> u64 {
    match std::str::from_utf8(bytes) {
        Ok(s) => json_box_str(s),
        Err(_) => json_box_str(&String::from_utf8_lossy(bytes)),
    }
}

unsafe fn tape_to_any(doc: &Arc<JsonDoc>, idx: usize) -> u64 {
    unsafe {
        match tape_tag(doc.nodes[idx]) {
            TAPE_NULL => 0,
            TAPE_BOOL => rnx_any_box(TAG_BOOL, bool_at(doc, idx) as u64),
            TAPE_INT => rnx_any_box(TAG_INT, int_at(doc, idx) as u64),
            TAPE_FLOAT => rnx_any_box(TAG_FLOAT, float_at(doc, idx).to_bits()),
            TAPE_STR => tape_box_tape_str(str_at(doc, idx)),
            TAPE_ARRAY => {
                let n = array_count(&doc.nodes, idx);
                let arr = rnx_array_new(n, 8);
                if arr.is_null() {
                    json_panic_oom();
                }
                for e in array_iter(&doc.nodes, idx) {
                    let v = tape_to_any(doc, e);
                    rnx_array_push(arr, v, 8);
                }
                rnx_heap_track(arr, HEAP_ARRAY, 8, json_elem_dtor_addr());
                arr as u64
            }
            _ => tape_materialize_fast(doc, idx).unwrap_or_else(|| tape_materialize(doc, idx)),
        }
    }
}

unsafe fn tape_key_matches(stored: &[u8], key: u64) -> bool {
    if unsafe { rnx_any_tag(key) } != TAG_STR as u64 {
        return false;
    }
    let p = unsafe { rnx_any_unbox(key) } as *const u8;
    if p.is_null() {
        return stored.is_empty();
    }
    tape_key_eq(stored, str_bytes(p))
}

unsafe fn tape_upgrade(handle: u64) -> *mut u8 {
    let live = tape_upgrade_get(handle);
    if !live.is_null() {
        return live;
    }
    let t = match tape_resolve(handle) {
        Some(t) => t,
        None => {
            unsafe {
                rnx_panic(b"null map handle\0".as_ptr(), "null map handle".len());
            }
        }
    };
    unsafe {
        let map = rnx_gmap_new();
        if map.is_null() {
            json_panic_oom();
        }
        json_map_add(map);
        tape_upgrade_set(handle, map);
        let root = t.root as usize;
        for (k, v) in object_iter(&t.doc.nodes, root) {
            let kb = tape_box_tape_str(key_at(&t.doc, k));
            let vb = tape_to_any(&t.doc, v);
            rnx_gmap_set(map, kb, vb);
            rnx_any_release(kb);
            if tape_handle_magic(vb) {
                tape_release_elem(vb);
            } else {
                rnx_any_release(vb);
            }
        }
        map
    }
}

unsafe fn tape_free_map(handle: u64) {
    if let Some(up) = tape_release(handle) {
        if !up.is_null() {
            unsafe { json_deep_free_map(up) };
        }
    }
}


#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_json_parse_typed(text: *const u8, desc: *const u8) -> *mut u8 {
    let bytes = str_bytes(text);
    let dbytes = str_bytes(desc);
    let desc_text = match std::str::from_utf8(dbytes) {
        Ok(s) => s,
        Err(_) => "",
    };
    let fields = split_typed_desc(desc_text);
    let slots = match parse_typed(bytes, &fields) {
        Ok(s) => s,
        Err(e) => json_tape_err(&e.msg, e.offset, e.is_depth),
    };
    let arr = unsafe { rnx_array_new(slots.len(), 8) };
    if arr.is_null() {
        json_panic_oom();
    }
    for v in slots {
        let bits = unsafe {
            match v {
                TypedVal::Null => 0,
                TypedVal::Bool(b) => rnx_any_box(TAG_BOOL, b as u64),
                TypedVal::Int(n) => rnx_any_box(TAG_INT, n as u64),
                TypedVal::Float(f) => rnx_any_box(TAG_FLOAT, f.to_bits()),
                TypedVal::Str(bytes) => match String::from_utf8(bytes) {
                    Ok(s) => json_box_str(&s),
                    Err(e) => json_box_str(&String::from_utf8_lossy(e.as_bytes())),
                },
                TypedVal::Nested(doc) => tape_to_any(&Arc::new(doc), 0),
            }
        };
        unsafe { rnx_array_push(arr, bits, 8) };
    }
    unsafe { rnx_heap_track(arr, HEAP_ARRAY, 8, json_elem_dtor_addr()) };
    arr
}
pub(crate) fn json_elem_dtor_addr() -> u64 {
    rnx_json_release_elem as *const () as u64
}

pub(crate) fn json_proxy_dtor_addr() -> u64 {
    rnx_json_proxy_release as *const () as u64
}

unsafe fn json_release_bits(bits: u64) {
    if json_map_contains(bits) {
        unsafe { json_deep_free_map(bits as *mut u8) };
        return;
    }
    if unsafe { tape_release_elem(bits) } {
        return;
    }
    unsafe { rnx_any_release(bits) };
}

unsafe fn tape_release_elem(bits: u64) -> bool {
    if tape_release_fast(bits) {
        return true;
    }
    if !tape_is_handle(bits) {
        return false;
    }
    unsafe { tape_free_map(bits) };
    true
}

static JSON_PROXY_MARKER: u8 = 0;

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_json_release_elem(slot: *mut u8) {    if slot.is_null() {
        return;
    }
    let bits = unsafe { (slot as *const u64).read_unaligned() };
    unsafe { json_release_bits(bits) };
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_json_proxy_release(slot: *mut u8) {
    // Keep this dtor address distinct from rnx_json_release_elem. Release
    // builds can otherwise fold identical functions and defeat the proxy
    // array tag checked by json_write_native.
    unsafe { core::ptr::read_volatile(&JSON_PROXY_MARKER) };
    if slot.is_null() {
        return;
    }
    let bits = unsafe { (slot as *const u64).read_unaligned() };
    if json_map_contains(bits) {
        unsafe { json_deep_free_map(bits as *mut u8) };
    } else if unsafe { tape_release_elem(bits) } {
    } else {
        unsafe { rnx_any_release(bits) };
    }
}

unsafe fn json_deep_free_map(map: *mut u8) {
    if map.is_null() {
        return;
    }
    json_map_remove(map);
    let entries = gmap_state(map).take_all();
    for e in entries {
        if !e.active {
            continue;
        }
        unsafe { rnx_any_release(e.krepr) };
        let vb = e.val.bits;
        if json_map_contains(vb) {
            unsafe { json_deep_free_map(vb as *mut u8) };
        } else if unsafe { tape_release_elem(vb) } {
        } else {
            unsafe { rnx_any_release(vb) };
        }
    }
    unsafe {
        drop(Box::from_raw(map as *mut GenericMapState));
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_json_parse_err(text: *const u8) -> *mut u8 {
    let bytes = str_bytes(text);
    match parse_tape(bytes) {
        Ok(_) => alloc_str(""),
        Err(e) => {
            if e.is_depth {
                alloc_str("json max depth exceeded")
            } else {
                alloc_str(&format!("json parse error: {} at offset {}", e.msg, e.offset))
            }
        }
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_json_parse(text: *const u8) -> u64 {
    let bytes = str_bytes(text);
    let doc = match parse_tape(bytes) {
        Ok(doc) => Arc::new(doc),
        Err(e) => json_tape_err(&e.msg, e.offset, e.is_depth),
    };
    let bits = unsafe { tape_to_any(&doc, 0) };
    if json_map_contains(bits) || tape_is_handle(bits) {
        let proxy = unsafe { rnx_array_new(1, 8) };
        if proxy.is_null() {
            unsafe { json_release_bits(bits) };
            json_panic_oom();
        }
        unsafe { rnx_array_push(proxy, bits, 8) };
        unsafe { rnx_heap_track(proxy, HEAP_ARRAY, 8, json_proxy_dtor_addr()) };
        return proxy as u64;
    }
    bits
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_json_unwrap(any: u64) -> u64 {
    if any == 0 {
        unsafe {
            rnx_panic(b"json object expected\0".as_ptr(), "json object expected".len());
        }
    }
    if json_map_contains(any) || tape_is_handle(any) {
        tape_retain_if_handle(any);
        return any;
    }
    let tracked = heap_tracked(any);
    let is_proxy = match tracked {
        Some(t) => t.kind == HEAP_ARRAY && t.aux1 == 8 && t.aux2 == json_proxy_dtor_addr(),
        None => false,
    };
    if !is_proxy {
        unsafe {
            rnx_panic(b"json object expected\0".as_ptr(), "json object expected".len());
        }
    }
    let arr = any as *mut u8;
    if unsafe { rnx_array_len(arr as *const u8) } != 1 {
        unsafe {
            rnx_panic(b"json object expected\0".as_ptr(), "json object expected".len());
        }
    }
    let bits = unsafe { rnx_array_get(arr as *const u8, 0, 8) };
    heap_untrack(arr);
    unsafe { rnx_release_array(arr, 8, None) };
    if !json_map_contains(bits) && !tape_is_handle(bits) {
        unsafe {
            rnx_panic(b"json object expected\0".as_ptr(), "json object expected".len());
        }
    }
    bits
}

pub trait JsonSink {
    fn push_str(&mut self, s: &str);
    fn push_byte(&mut self, b: u8);
    fn reserve(&mut self, additional: usize);
}

impl JsonSink for String {
    fn push_str(&mut self, s: &str) {
        String::push_str(self, s);
    }
    fn push_byte(&mut self, b: u8) {
        String::push(self, b as char);
    }
    fn reserve(&mut self, additional: usize) {
        String::reserve(self, additional);
    }
}

pub struct JsonBufSink {
    ptr: *mut u8,
    cap: usize,
    len: usize,
}

impl JsonBufSink {
    fn write_bytes(&mut self, bytes: &[u8]) {
        if self.len.saturating_add(bytes.len()) > self.cap {
            unsafe {
                rnx_panic(
                    b"byte buffer out of bounds\0".as_ptr(),
                    "byte buffer out of bounds".len(),
                );
            }
        }
        if !bytes.is_empty() {
            unsafe {
                std::ptr::copy_nonoverlapping(bytes.as_ptr(), self.ptr.add(self.len), bytes.len());
            }
            self.len += bytes.len();
        }
    }
}

impl JsonSink for JsonBufSink {
    fn push_str(&mut self, s: &str) {
        self.write_bytes(s.as_bytes());
    }
    fn push_byte(&mut self, b: u8) {
        self.write_bytes(&[b]);
    }
    fn reserve(&mut self, _additional: usize) {}
}

pub(crate) fn json_push_int(out: &mut impl JsonSink, n: i64) {
    if n == 0 {
        out.push_byte(b'0');
        return;
    }
    let mut buf = [0u8; 20];
    let mut mag = if n < 0 { (n as u64).wrapping_neg() } else { n as u64 };
    let mut i = 20;
    while mag > 0 {
        i -= 1;
        buf[i] = b'0' + (mag % 10) as u8;
        mag /= 10;
    }
    if n < 0 {
        i -= 1;
        buf[i] = b'-';
    }
    out.push_str(unsafe { std::str::from_utf8_unchecked(&buf[i..]) });
}

pub fn json_escape_into(out: &mut impl JsonSink, s: &str) {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let bytes = s.as_bytes();
    let mut i = 0usize;
    let mut start = 0usize;
    while i < bytes.len() {
        let b = bytes[i];
        let rep: Option<&[u8]> = match b {
            b'"' => Some(b"\\\""),
            b'\\' => Some(b"\\\\"),
            b'\n' => Some(b"\\n"),
            b'\r' => Some(b"\\r"),
            b'\t' => Some(b"\\t"),
            0x08 => Some(b"\\b"),
            0x0C => Some(b"\\f"),
            0x00..=0x1F => None,
            _ => {
                i += 1;
                continue;
            }
        };
        if start < i {
            // Clean runs are cut at ASCII bytes, so they stay valid str slices.
            out.push_str(unsafe { std::str::from_utf8_unchecked(&bytes[start..i]) });
        }
        match rep {
            Some(e) => out.push_str(unsafe { std::str::from_utf8_unchecked(e) }),
            None => {
                let buf = [
                    b'\\',
                    b'u',
                    b'0',
                    b'0',
                    HEX[(b >> 4) as usize],
                    HEX[(b & 15) as usize],
                ];
                out.push_str(unsafe { std::str::from_utf8_unchecked(&buf) });
            }
        }
        i += 1;
        start = i;
    }
    if start < bytes.len() {
        out.push_str(unsafe { std::str::from_utf8_unchecked(&bytes[start..]) });
    }
}

struct SinkFmt<'a, S: JsonSink + ?Sized> {
    out: &'a mut S,
}

impl<S: JsonSink + ?Sized> std::fmt::Write for SinkFmt<'_, S> {
    fn write_str(&mut self, s: &str) -> std::fmt::Result {
        self.out.push_str(s);
        Ok(())
    }
}

pub(crate) fn json_fmt_float_into(out: &mut impl JsonSink, f: f64) {
    if !f.is_finite() {
        out.push_str("null");
        return;
    }
    let bits = f.to_bits();
    let hit = JSON_FLOAT_FMT.with(|c| {
        let c = c.borrow();
        for (b, s) in c.iter() {
            if *b == bits {
                out.push_str(s);
                return true;
            }
        }
        false
    });
    if hit {
        return;
    }
    use std::fmt::Write as _;
    let mut tmp = String::new();
    {
        let mut w = SinkFmt { out: &mut tmp };
        if f % 1.0 == 0.0 {
            let _ = write!(w, "{f:.1}");
        } else {
            let _ = write!(w, "{f}");
        }
    }
    out.push_str(&tmp);
    JSON_FLOAT_FMT.with(|c| {
        let mut c = c.borrow_mut();
        for i in (1..c.len()).rev() {
            c.swap(i, i - 1);
        }
        c[0] = (bits, tmp);
    });
}

std::thread_local! {
    // Rendered-float memo: repeated values (1.5 in json_stress) skip the
    // shortest-repr algorithm entirely. u64::MAX marks empty slots; NaN
    // bit patterns never reach the cache (non-finite returns early).
    static JSON_FLOAT_FMT: std::cell::RefCell<[(u64, String); 8]> =
        std::cell::RefCell::new([(); 8].map(|_| (u64::MAX, String::new())));
}

pub(crate) fn json_fmt_float(out: &mut impl JsonSink, f: f64) {
    json_fmt_float_into(out, f)
}

unsafe fn json_write_gmap(out: &mut impl JsonSink, map: *mut u8, depth: usize) {
    let pairs = gmap_state(map).snapshot();
    out.push_byte(b'{');
    let mut first = true;
    for (krepr, vbits) in &pairs {
        let krepr = *krepr;
        let vbits = *vbits;
        if any_box_addr(krepr).is_none()
            || (krepr & ANY_BOX_MASK) as u32 != ANY_BOX_STR as u32
        {
            continue;
        }
        let key = unsafe { rnx_any_unbox(krepr) } as *const u8;
        if key.is_null() {
            continue;
        }
        let ks = native_str(key);
        if !first {
            out.push_byte(b',');
        }
        first = false;
        out.push_byte(b'"');
        json_escape_into(out, &ks);
        out.push_byte(b'"');
        out.push_byte(b':');
        unsafe { json_write_native(out, vbits, depth + 1) };
    }
    out.push_byte(b'}');
    for (krepr, vbits) in pairs {
        gkey_release(krepr);
        gval_release(&GVal { kind: GKEY_OBJ, bits: vbits });
    }
}

unsafe fn json_write_tape_map(out: &mut impl JsonSink, handle: u64, depth: usize) {
    if let Some((doc, root)) = tape_resolve_fast(handle) {
        let up = tape_upgrade_get(handle);
        if !up.is_null() {
            unsafe { json_write_gmap(out, up, depth) };
            return;
        }
        let root = root as usize;
        out.reserve(object_count(&doc.nodes, root) * 64 + 16);
        tape_write_doc(out, &doc, root, depth);
        return;
    }
    let t = match tape_resolve(handle) {
        Some(t) => t,
        None => {
            out.push_str("null");
            return;
        }
    };
    if !t.upgraded.is_null() {
        unsafe { json_write_gmap(out, t.upgraded, depth) };
        return;
    }
    let root = t.root as usize;
    out.reserve(object_count(&t.doc.nodes, root) * 64 + 16);
    tape_write_doc(out, &t.doc, root, depth);
}

unsafe fn json_write_native(out: &mut impl JsonSink, any: u64, depth: usize) {
    if depth > JSON_MAX_DEPTH {
        unsafe {
            rnx_panic(b"json max depth exceeded\0".as_ptr(), "json max depth exceeded".len());
        }
    }
    if let Some(tag) = any_inline_tag(any) {
        let payload = any_inline_payload(any);
        match tag {
            TAG_BOOL => out.push_str(if payload != 0 { "true" } else { "false" }),
            _ => json_push_int(out, payload as i64),
        }
        return;
    }
    if let Some(addr) = any_box_addr(any) {
        let payload = unsafe { ((addr as *const u8).add(8) as *const u64).read_unaligned() };
        match (any & ANY_BOX_MASK) as u32 {
            x if x == ANY_BOX_INT as u32 => json_push_int(out, payload as i64),
            x if x == ANY_BOX_BOOL as u32 => {
                out.push_str(if payload != 0 { "true" } else { "false" });
            }
            x if x == ANY_BOX_FLOAT as u32 => json_fmt_float(out, f64::from_bits(payload)),
            _ => {
                let s = native_str(payload as *const u8);
                out.push_byte(b'"');
                json_escape_into(out, &s);
                out.push_byte(b'"');
            }
        }
        return;
    }
    if any == 0 {
        out.push_str("null");
        return;
    }
    if tape_handle_id(any) != 0 && tape_resolve_fast(any).is_some() {
        unsafe { json_write_tape_map(out, any, depth) };
        return;
    }
    if json_map_contains(any) {
        unsafe { json_write_gmap(out, any as *mut u8, depth) };
        return;
    }
    if tape_is_handle(any) {
        unsafe { json_write_tape_map(out, any, depth) };
        return;
    }
    match heap_tracked(any) {
        Some(t) if t.kind == HEAP_ARRAY && t.aux1 == 8 && t.aux2 == json_elem_dtor_addr() => {
            let arr = any as *const u8;
            let n = arr_len(arr);
            let data = arr_data(arr);
            out.push_byte(b'[');
            for i in 0..n {
                if i > 0 {
                    out.push_byte(b',');
                }
                let bits = unsafe { (data.add(i.wrapping_mul(8)) as *const u64).read_unaligned() };
                unsafe { json_write_native(out, bits, depth + 1) };
            }
            out.push_byte(b']');
            return;
        }
        Some(t) if t.kind == HEAP_ARRAY && t.aux1 == 8 && t.aux2 == json_proxy_dtor_addr() => {
            let arr = any as *const u8;
            if arr_len(arr) == 1 {
                let data = arr_data(arr);
                let bits = unsafe { (data as *const u64).read_unaligned() };
                unsafe { json_write_native(out, bits, depth + 1) };
                return;
            }
        }
        _ => {}
    }
    out.push_str("null");
}

std::thread_local! {
    static JSON_FMT_BUF: std::cell::RefCell<String> = std::cell::RefCell::new(String::new());
}

pub(crate) fn json_fmt_begin() -> String {
    JSON_FMT_BUF.with(|b| std::mem::take(&mut *b.borrow_mut()))
}

pub(crate) fn json_fmt_end(out: String) {
    JSON_FMT_BUF.with(|b| {
        let mut slot = b.borrow_mut();
        if slot.capacity() < out.capacity() {
            *slot = out;
        }
    });
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_json_stringify(any: u64) -> *mut u8 {
    let mut out = json_fmt_begin();
    out.clear();
    unsafe { json_write_native(&mut out, any, 0) };
    let p = alloc_str(&out);
    json_fmt_end(out);
    p
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_json_stringify_into(any: u64, buf: *mut u8, pos: i64) -> i64 {
    if buf.is_null() || pos < 0 {
        unsafe {
            rnx_panic(b"byte buffer out of bounds\0".as_ptr(), "byte buffer out of bounds".len());
        }
    }
    let blen = bytes_len_impl(buf) as usize;
    let start = (pos as usize).min(blen);
    let mut out = JsonBufSink {
        ptr: unsafe { bytes_state(buf).data.as_mut_ptr().add(start) },
        cap: blen - start,
        len: 0,
    };
    unsafe { json_write_native(&mut out, any, 0) };
    out.len as i64
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::native::common::*;
    use crate::native::io::*;
    use crate::native::string::*;
    use crate::native::sync::*;

    fn escaped(s: &str) -> String {
        let mut out = String::new();
        json_escape_into(&mut out, s);
        out
    }

    #[test]
    fn escape_plain_passthrough() {
        assert_eq!(escaped(""), "");
        assert_eq!(escaped("name-7"), "name-7");
        assert_eq!(escaped("hello world"), "hello world");
        assert_eq!(escaped("é😀"), "é😀");
    }

    #[test]
    fn escape_table_exact() {
        assert_eq!(escaped("a\"b"), "a\\\"b");
        assert_eq!(escaped("a\\b"), "a\\\\b");
        assert_eq!(escaped("a\nb\rc\td"), "a\\nb\\rc\\td");
        assert_eq!(escaped("\u{08}\u{0C}"), "\\b\\f");
        assert_eq!(escaped("\u{01}\u{1F}"), "\\u0001\\u001f");
        assert_eq!(escaped("\u{00}"), "\\u0000");
        assert_eq!(escaped("x\u{7F}y"), "x\u{7F}y");
    }

    #[test]
    fn escape_mixed_runs() {
        assert_eq!(escaped("ab\"cd\\ef\ngh"), "ab\\\"cd\\\\ef\\ngh");
        assert_eq!(escaped("\""), "\\\"");
        assert_eq!(escaped("\n"), "\\n");
    }

    fn fmt_float_str(f: f64) -> String {
        let mut out = String::new();
        json_fmt_float_into(&mut out, f);
        out
    }

    #[test]
    fn float_into_matches_fmt_float() {
        for f in [
            0.0,
            -0.0,
            1.5,
            -0.005,
            3.1415,
            3.0,
            1000.0,
            1e20,
            -12.0,
            3.25,
            f64::NAN,
            f64::INFINITY,
            f64::NEG_INFINITY,
        ] {
            assert_eq!(fmt_float_str(f), {
                let mut s = String::new();
                json_fmt_float(&mut s, f);
                s
            });
            assert_eq!(fmt_float_str(f), {
                if !f.is_finite() {
                    "null".to_string()
                } else {
                    fmt_float(f)
                }
            });
        }
    }

    #[test]
    fn float_cache_repeat_stable() {
        assert_eq!(fmt_float_str(1.5), "1.5");
        for _ in 0..20 {
            assert_eq!(fmt_float_str(1.5), "1.5");
            assert_eq!(fmt_float_str(2.5), "2.5");
        }
        assert_eq!(fmt_float_str(1.5), "1.5");
    }

    fn push_int_str(n: i64) -> String {
        let mut out = String::new();
        json_push_int(&mut out, n);
        out
    }

    #[test]
    fn push_int_exact() {
        assert_eq!(push_int_str(0), "0");
        assert_eq!(push_int_str(7), "7");
        assert_eq!(push_int_str(-7), "-7");
        assert_eq!(push_int_str(12345), "12345");
        assert_eq!(push_int_str(i64::MAX), "9223372036854775807");
        assert_eq!(push_int_str(i64::MIN), "-9223372036854775808");
        for n in [1, -1, 10, -10, 100, i32::MAX as i64, i32::MIN as i64] {
            assert_eq!(push_int_str(n), n.to_string());
        }
    }

    #[test]
    fn alloc_free_roundtrip() {
        unsafe {
            let p = rnx_alloc(64, 8);
            assert!(!p.is_null());
            assert_eq!(p as usize % 8, 0);
            std::ptr::write_bytes(p, 0xAB, 64);
            assert_eq!(std::ptr::read(p), 0xAB);
            rnx_free(p, 64);
        }
    }

    #[test]
    fn alloc_zero_size() {
        unsafe {
            let p = rnx_alloc(0, 8);
            assert!(!p.is_null());
            rnx_free(p, 0);
        }
    }

    #[test]
    fn byte_buffer_alloc_free_roundtrip() {
        for cap in [0i64, 1, 63, 64, 1024, 16384, 20000] {
            let buf = bytes_alloc_impl(cap);
            assert!(!buf.is_null(), "cap {cap}");
            assert_eq!(bytes_len_impl(buf), cap);
            assert!(bytes_state(buf).data.iter().all(|byte| *byte == 0), "cap {cap} not zeroed");
            if cap > 0 {
                bytes_state(buf).data[0] = 0xAB;
                bytes_state(buf).data[(cap - 1) as usize] = 0xCD;
                if cap == 1 {
                    assert_eq!(bytes_state(buf).data[0], 0xCD);
                } else {
                    assert_eq!(bytes_state(buf).data[0], 0xAB);
                    assert_eq!(bytes_state(buf).data[(cap - 1) as usize], 0xCD);
                }
            }
            bytes_free_impl(buf);
        }
        for _ in 0..4 {
            let buf = bytes_alloc_impl(128);
            assert!(bytes_state(buf).data.iter().all(|byte| *byte == 0));
            bytes_state(buf).data.fill(0xEE);
            bytes_free_impl(buf);
        }
        let legacy = Box::into_raw(Box::new(ByteBufferState::from_owned_vec(vec![1u8, 2, 3]))) as *mut u8;
        assert_eq!(bytes_len_impl(legacy), 3);
        assert_eq!(&bytes_state(legacy).data[..], &[1u8, 2, 3]);
        bytes_free_impl(legacy);
        bytes_free_impl(std::ptr::null_mut());
    }

    #[test]
    fn free_null_is_noop() {
        unsafe {
            rnx_free(std::ptr::null_mut(), 0);
        }
    }

    #[test]
    fn align_below_minimum_promoted() {
        unsafe {
            let p = rnx_alloc(16, 1);
            assert!(!p.is_null());
            assert_eq!(p as usize % 8, 0);
            rnx_free(p, 16);
        }
    }

    #[test]
    fn over_aligned_allocations_stay_aligned() {
        unsafe {
            for align in [32usize, 64] {
                let p = rnx_alloc(80, align);
                assert!(!p.is_null(), "align {align}");
                assert_eq!(p as usize % align, 0, "align {align}");
                std::ptr::write_bytes(p, 0xCD, 80);
                assert_eq!(std::ptr::read(p), 0xCD);
                assert_eq!(std::ptr::read(p.add(79)), 0xCD);
                rnx_free(p, 80);
            }
        }
    }

    #[test]
    fn alloc_header_is_one_packed_word() {
        assert_eq!(HEADER_LEN, 24);
        let (layout, offset) = body_layout(10, 8).unwrap();
        assert_eq!(offset, 24);
        assert_eq!(layout.size(), 34);
        let (layout, offset) = body_layout(10, 32).unwrap();
        assert_eq!(offset, 32);
        assert_eq!(layout.size(), 42);
        unsafe {
            let before = rnx_debug_live_count();
            let p = rnx_alloc(24, 8);
            assert!(!p.is_null());
            assert_eq!(read_header(p.sub(HDR_WORD_OFF)), (24, 8, false));
            mark_tracked(p, 3, 7, 9);
            assert_eq!(read_header(p.sub(HDR_WORD_OFF)), (24, 8, true));
            clear_tracked(p);
            assert_eq!(read_header(p.sub(HDR_WORD_OFF)), (24, 8, false));
            rnx_free(p, 24);
            assert_eq!(rnx_debug_live_count(), before);
        }
    }

    #[test]
    fn one_byte_string_total_size() {
        assert_eq!(str_body_size(1), 34);
        let (layout, offset) = body_layout(str_body_size(1), 8).unwrap();
        assert_eq!(offset, 24);
        assert_eq!(layout.size(), 58);
        unsafe {
            let s = alloc_str("x");
            assert!(!s.is_null());
            assert_eq!(str_bytes(s), b"x");
            rnx_release_str(s);
        }
    }

    #[test]
    fn print_entry_points_run() {
        rnx_print_i64(42);
        unsafe {
            rnx_print_str(b"abc".as_ptr(), 3);
            rnx_print_str(std::ptr::null(), 0);
        }
    }

    #[test]
    fn retain_release_balanced() {
        unsafe {
            let p = rnx_alloc(16, 8);
            assert!(!p.is_null());
            (p as *mut u32).write(1);
            rnx_retain(p);
            rnx_retain(p);
            rnx_release(p, 16, None);
            rnx_release(p, 16, None);
            rnx_release(p, 16, None);
        }
    }

    #[test]
    fn retain_release_null_is_noop() {
        unsafe {
            rnx_retain(std::ptr::null_mut());
            rnx_release(std::ptr::null_mut(), 0, None);
        }
    }

    #[test]
    fn release_runs_dtor_once() {
        static HITS: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
        unsafe extern "C" fn dtor(_ptr: *mut u8) {
            HITS.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        }
        unsafe {
            let p = rnx_alloc(16, 8);
            assert!(!p.is_null());
            (p as *mut u32).write(1);
            rnx_release(p, 16, Some(dtor));
            assert_eq!(HITS.load(std::sync::atomic::Ordering::SeqCst), 1);
        }
    }

    #[test]
    fn closure_capture_releases_a_captured_closure() {
        unsafe {
            let inner = rnx_closure_new(9, 0);
            assert!(!inner.is_null());
            rnx_retain(inner);
            assert_eq!(super::super::super::common::live_count(inner), 2);
            let outer = rnx_closure_new(10, 1);
            rnx_closure_set(outer, 0, TAG_CLOSURE as u64, inner as u64, 0, 0, 0, 0);
            rnx_closure_release(outer);
            assert_eq!(super::super::super::common::live_count(inner), 1);
            rnx_closure_release(inner);
        }
    }

    #[test]
    fn closure_genref_capture_is_not_released() {
        unsafe {
            let p = rnx_alloc(24, 8);
            assert!(!p.is_null());
            (p as *mut u32).write(1);
            ((p as *mut u8).add(4) as *mut u32).write(0);
            let packed = rnx_genref_create(p);
            assert_ne!(packed, 0);
            let b = rnx_closure_new(7, 1);
            rnx_closure_set(b, 0, TAG_GENREF as u64, packed, 0, 0, 0, 0);
            rnx_closure_release(b);
            assert_eq!(rnx_genref_get(packed), p);
            rnx_release(p, 24, None);
            rnx_genref_invalidate(p);
            rnx_release(p, 24, None);
        }
    }

    #[test]
    fn closure_descs_parallel_churn_unique_ids() {
        const THREADS: usize = 16;
        const ITERS: usize = 1000;
        let seen = std::sync::Mutex::new(Vec::<u64>::new());
        std::thread::scope(|s| {
            for _ in 0..THREADS {
                s.spawn(|| unsafe {
                    let mut local = Vec::with_capacity(ITERS);
                    for i in 0..ITERS {
                        let b = rnx_closure_new(7, 2);
                        assert!(!b.is_null());
                        let id = closure_box_id(b);
                        assert_ne!(id, 0);
                        local.push(id);
                        let sp = alloc_str("churn");
                        rnx_closure_set(b, 0, TAG_STR as u64, sp as u64, 0, 0, 0, 0);
                        let obj = rnx_alloc(24, 8);
                        (obj as *mut u32).write(1);
                        rnx_closure_set(b, 1, TAG_OBJ as u64, obj as u64, 24, 0, 0, 0);
                        let _ = i;
                        rnx_closure_release(b);
                    }
                    seen.lock().unwrap().extend(local);
                });
            }
        });
        let ids = seen.lock().unwrap();
        assert_eq!(ids.len(), THREADS * ITERS);
        let mut sorted = ids.clone();
        sorted.sort_unstable();
        sorted.dedup();
        assert_eq!(sorted.len(), ids.len(), "closure box ids must be unique");
    }

    #[test]
    fn heap_track_parallel_balance() {
        const THREADS: usize = 8;
        const ITERS: usize = 400;
        std::thread::scope(|s| {
            for _ in 0..THREADS {
                s.spawn(|| unsafe {
                    for _ in 0..ITERS {
                        let p = rnx_alloc(16, 8);
                        assert!(!p.is_null());
                        (p as *mut u32).write(1);
                        rnx_heap_track(p, HEAP_STR, 0xA11CE, 7);
                        let info = heap_tracked(p as u64).expect("tracked entry missing");
                        assert_eq!(info.kind, HEAP_STR);
                        assert_eq!(info.aux1, 0xA11CE);
                        assert_eq!(info.aux2, 7);
                        heap_untrack(p);
                        assert!(heap_tracked(p as u64).is_none());
                        rnx_free(p, 16);
                    }
                });
            }
        });
    }

    #[test]
    fn json_maps_parallel_balance() {
        const THREADS: usize = 8;
        const ITERS: usize = 1000;
        std::thread::scope(|s| {
            for _t in 0..THREADS {
                s.spawn(move || {
                    for _ in 0..ITERS {
                        let map = Box::into_raw(Box::new(GenericMapState::new())) as *mut u8;
                        json_map_add(map);
                        assert!(json_map_contains(map as u64));
                        json_map_remove(map);
                        assert!(!json_map_contains(map as u64));
                        unsafe { drop(Box::from_raw(map as *mut GenericMapState)) };
                    }
                });
            }
        });
    }

    #[test]
    fn json_upgraded_map_repeated_get_free_cycles_do_not_drift() {
        unsafe {
            let text = alloc_str("{\"a\":{\"b\":42},\"z\":1}");
            let root = rnx_json_unwrap(rnx_json_parse(text));
            rnx_release_str(text);
            let keys = rnx_gmap_keys(root as *const u8);
            assert!(!keys.is_null());
            assert_eq!(rnx_array_len(keys as *const u8), 2);
            rnx_release_array(keys, 8, None);
            let ka = json_box_str("a");
            let kb = json_box_str("b");
            for _ in 0..1000 {
                let a_alias = rnx_gmap_get(root as *mut u8, ka);
                assert!(tape_is_handle(a_alias));
                let a = rnx_json_unwrap(a_alias);
                let a_again = rnx_json_unwrap(a_alias);
                assert_eq!(a, a_again);
                let v = rnx_gmap_get(a as *mut u8, kb);
                let s = rnx_json_stringify(v);
                assert_eq!(str_bytes(s), b"42");
                rnx_release_str(s);
                rnx_any_release(v);
                rnx_gmap_free(a_again as *mut u8);
                rnx_gmap_free(a as *mut u8);
            }
            let z = rnx_gmap_get(root as *mut u8, json_box_str("z"));
            let zs = rnx_json_stringify(z);
            assert_eq!(str_bytes(zs), b"1");
            rnx_release_str(zs);
            rnx_any_release(z);
            rnx_any_release(ka);
            rnx_any_release(kb);
            rnx_gmap_free(root as *mut u8);
        }
    }

    #[test]
    fn sharded_type_names_parallel_balance() {
        const THREADS: usize = 8;
        const ITERS: usize = 400;
        std::thread::scope(|s| {
            for t in 0..THREADS {
                s.spawn(move || unsafe {
                    for i in 0..ITERS {
                        let idx = 9_600_000_000u64 + (t as u64) * 100_000 + i as u64;
                        assert!(std::ptr::eq(type_name_shard(idx), &TYPE_NAMES[type_name_shard_idx(idx)]));
                        assert!(type_name_get(idx).is_none());
                        type_name_insert(idx, "Widget");
                        assert_eq!(&*type_name_get(idx).expect("type name missing"), "Widget");
                        assert_eq!(&*type_name_try_get(idx).expect("type name missing"), "Widget");
                        type_name_insert(idx, "Other");
                        assert_eq!(&*type_name_get(idx).expect("type name missing"), "Widget");
                        let p = rnx_type_name(idx);
                        assert!(!p.is_null());
                        assert_eq!(native_str(p), "Widget");
                        rnx_release_str(p);
                    }
                });
            }
        });
    }
}

pub(crate) struct GenSlot {
    seq: std::sync::atomic::AtomicU32,
    target: std::sync::atomic::AtomicUsize,
    epoch: std::sync::atomic::AtomicU32,
    pins: std::sync::atomic::AtomicU32,
}

impl GenSlot {
    fn new() -> GenSlot {
        GenSlot {
            seq: std::sync::atomic::AtomicU32::new(0),
            target: std::sync::atomic::AtomicUsize::new(0),
            epoch: std::sync::atomic::AtomicU32::new(0),
            pins: std::sync::atomic::AtomicU32::new(0),
        }
    }

    fn write(&self, target: usize, epoch: u32) {
        use std::sync::atomic::Ordering;
        self.seq.fetch_add(1, Ordering::SeqCst);
        self.target.store(target, Ordering::Relaxed);
        self.epoch.store(epoch, Ordering::Relaxed);
        self.seq.fetch_add(1, Ordering::SeqCst);
    }

    fn wait_unpinned(&self) {
        while self.pins.load(std::sync::atomic::Ordering::SeqCst) != 0 {
            std::hint::spin_loop();
        }
    }

    fn read_matching(&self, want_epoch: u32) -> *mut u8 {
        use std::sync::atomic::Ordering;
        loop {
            let before = self.seq.load(Ordering::Acquire);
            if before % 2 == 1 {
                std::hint::spin_loop();
                continue;
            }
            let target = self.target.load(Ordering::Relaxed);
            let epoch = self.epoch.load(Ordering::Relaxed);
            let after = self.seq.load(Ordering::Acquire);
            if before != after {
                std::hint::spin_loop();
                continue;
            }
            return if target != 0 && epoch == want_epoch {
                target as *mut u8
            } else {
                std::ptr::null_mut()
            };
        }
    }
}

pub(crate) const SLOT_POOL: usize = 1024;

pub(crate) struct SlotTable {
    chunks: Vec<std::sync::Arc<[GenSlot]>>,
    slot_count: usize,
    free: Vec<u32>,
    by_target: IntHashMap<usize, Vec<u32>>,
}

fn new_chunk() -> std::sync::Arc<[GenSlot]> {
    let slots: Vec<GenSlot> = (0..SLOT_POOL).map(|_| GenSlot::new()).collect();
    std::sync::Arc::from(slots.into_boxed_slice())
}

impl SlotTable {
    fn with_pool() -> SlotTable {
        let mut free: Vec<u32> = (0..SLOT_POOL as u32).collect();
        free.reverse();
        SlotTable {
            chunks: vec![new_chunk()],
            slot_count: SLOT_POOL,
            free,
            by_target: IntHashMap::default(),
        }
    }

    fn slot_mut_chunk(&mut self, idx: usize) -> std::sync::Arc<[GenSlot]> {
        self.chunks[idx / SLOT_POOL].clone()
    }

    fn create(&mut self, ptr: *mut u8, obj_epoch: u32, shard: u64) -> u64 {
        let idx = match self.free.pop() {
            Some(i) => i as usize,
            None => {
                let idx = self.slot_count;
                if idx / SLOT_POOL == self.chunks.len() {
                    if idx / SLOT_POOL >= GENREF_MAX_CHUNKS {
                        return 0;
                    }
                    self.chunks.push(new_chunk());
                }
                self.slot_count += 1;
                idx
            }
        };
        let chunk = self.slot_mut_chunk(idx);
        let slot = &chunk[idx % SLOT_POOL];
        let cur_epoch = slot.epoch.load(std::sync::atomic::Ordering::Relaxed);
        let cur_target = slot.target.load(std::sync::atomic::Ordering::Relaxed);
        let fresh = cur_epoch == 0 && cur_target == 0;
        let epoch = if fresh {
            obj_epoch
        } else {
            cur_epoch.wrapping_add(1).max(obj_epoch).max(1)
        };
        slot.write(ptr as usize, epoch);
        self.by_target.entry(ptr as usize).or_default().push(idx as u32);
        let global = idx as u64 * GENREF_SHARDS as u64 + shard;
        ((global + 1) << 32) | (epoch as u64) | (0x47u64 << 56)
    }

    fn invalidate(&mut self, ptr: *mut u8) -> usize {
        if ptr.is_null() {
            return 0;
        }
        let words = ptr as usize;
        let Some(idxs) = self.by_target.remove(&words) else {
            return 0;
        };
        let mut freed = 0usize;
        for i in idxs {
            let chunk = self.slot_mut_chunk(i as usize);
            let slot = &chunk[i as usize % SLOT_POOL];
            let target = slot.target.load(std::sync::atomic::Ordering::Relaxed);
            if target == words {
                let epoch = slot.epoch.load(std::sync::atomic::Ordering::Relaxed);
                slot.write(0, epoch.wrapping_add(1).max(1));
                slot.wait_unpinned();
                self.free.push(i);
                freed += 1;
            }
        }
        freed
    }
}

pub(crate) const GENREF_SHARDS: usize = 16;

pub(crate) const GENREF_MAX_CHUNKS: usize = 256;

pub(crate) struct GenrefShard {
    table: std::sync::RwLock<SlotTable>,
    chunks: Vec<std::sync::atomic::AtomicPtr<GenSlot>>,
    slot_count: std::sync::atomic::AtomicUsize,
}

impl GenrefShard {
    fn new() -> GenrefShard {
        let table = SlotTable::with_pool();
        let chunks: Vec<std::sync::atomic::AtomicPtr<GenSlot>> = (0..GENREF_MAX_CHUNKS)
            .map(|_| std::sync::atomic::AtomicPtr::new(std::ptr::null_mut()))
            .collect();
        chunks[0].store(
            std::sync::Arc::as_ptr(&table.chunks[0]) as *mut GenSlot,
            std::sync::atomic::Ordering::Release,
        );
        GenrefShard {
            table: std::sync::RwLock::new(table),
            chunks,
            slot_count: std::sync::atomic::AtomicUsize::new(SLOT_POOL),
        }
    }

    fn slot_ptr(&self, local: usize) -> Option<*const GenSlot> {
        if local >= self.slot_count.load(std::sync::atomic::Ordering::Acquire) {
            return None;
        }
        let chunk = self.chunks.get(local / SLOT_POOL)?.load(std::sync::atomic::Ordering::Acquire);
        if chunk.is_null() {
            return None;
        }
        Some(unsafe { chunk.add(local % SLOT_POOL) })
    }
}

pub(crate) static GENREF_TABLE: std::sync::LazyLock<Vec<GenrefShard>> =
    std::sync::LazyLock::new(|| (0..GENREF_SHARDS).map(|_| GenrefShard::new()).collect());
static GENREF_ACTIVE: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

fn genref_shard_for_ptr(ptr: *const u8) -> usize {
    let addr = ptr as usize as u64;
    ((addr.wrapping_mul(0x9E37_79B9_7F4A_7C15)) >> 60) as usize % GENREF_SHARDS
}

fn genref_shard_for_packed(packed: u64) -> usize {
    let sid = ((packed >> 32) & 0x00FF_FFFF) as u32;
    if sid == 0 {
        0
    } else {
        ((sid - 1) % GENREF_SHARDS as u32) as usize
    }
}

pub(crate) fn fnv1a(key: &str) -> u64 {
    fnv1a_bytes(key.as_bytes())
}

pub(crate) fn fnv1a_bytes(key: &[u8]) -> u64 {
    let mut h: u64 = 0xCBF29CE484222325;
    for b in key {
        h ^= u64::from(*b);
        h = h.wrapping_mul(0x100000001B3);
    }
    h
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SlotState {
    Empty,
    Live,
    Dead,
}

#[derive(Clone, Debug)]
pub(crate) struct MapSlot {
    pub(crate) hash: u64,
    pub(crate) index: usize,
    pub(crate) state: SlotState,
}

#[derive(Clone, Debug)]
pub struct MapEntry {
    pub key: String,
    pub val: u64,
    pub active: bool,
}

#[derive(Debug)]
pub struct NativeMapState {
    inner: RwLock<NativeMapStateInner>,
}

impl Clone for NativeMapState {
    fn clone(&self) -> NativeMapState {
        let inner = self.inner.read().unwrap_or_else(|e| e.into_inner());
        NativeMapState { inner: RwLock::new(inner.clone()) }
    }
}

impl Default for NativeMapState {
    fn default() -> NativeMapState {
        NativeMapState::new()
    }
}

#[derive(Clone, Debug)]
pub(crate) struct NativeMapStateInner {
    pub(crate) entries: Vec<MapEntry>,
    pub(crate) slots: Vec<MapSlot>,
    pub(crate) count: usize,
}

impl NativeMapState {
    pub fn new() -> NativeMapState {
        NativeMapState {
            inner: RwLock::new(NativeMapStateInner {
                entries: Vec::new(),
                slots: vec![
                    MapSlot { hash: 0, index: 0, state: SlotState::Empty };
                    8
                ],
                count: 0,
            }),
        }
    }

    fn read<R>(&self, f: impl FnOnce(&NativeMapStateInner) -> R) -> R {
        let inner = self.inner.read().unwrap_or_else(|e| e.into_inner());
        f(&inner)
    }

    fn write<R>(&self, f: impl FnOnce(&mut NativeMapStateInner) -> R) -> R {
        let mut inner = self.inner.write().unwrap_or_else(|e| e.into_inner());
        f(&mut inner)
    }

    pub fn set(&self, key: &str, val: u64) {
        self.set_bytes(key.as_bytes(), val);
    }

    pub fn get(&self, key: &str) -> u64 {
        self.get_bytes(key.as_bytes())
    }

    pub fn has(&self, key: &str) -> bool {
        self.has_bytes(key.as_bytes())
    }

    pub fn delete(&self, key: &str) -> bool {
        self.delete_bytes(key.as_bytes())
    }

    pub fn set_bytes(&self, key: &[u8], val: u64) {
        self.write(|st| st.set_inner(key, val));
    }

    pub fn get_bytes(&self, key: &[u8]) -> u64 {
        self.read(|st| st.get_inner(key))
    }

    pub fn has_bytes(&self, key: &[u8]) -> bool {
        self.read(|st| st.has_inner(key))
    }

    pub fn delete_bytes(&self, key: &[u8]) -> bool {
        self.write(|st| st.delete_inner(key))
    }

    pub fn len(&self) -> usize {
        self.read(|st| st.count)
    }

    pub fn clear(&self) {
        self.write(|st| st.clear_inner());
    }

    pub fn keys(&self) -> Vec<String> {
        self.read(|st| st.keys_inner())
    }

    pub fn values(&self) -> Vec<u64> {
        self.read(|st| st.values_inner())
    }
}

impl NativeMapStateInner {

    fn find(&self, key: &[u8], hash: u64) -> Option<usize> {
        let mask = self.slots.len() - 1;
        let mut i = (hash as usize) & mask;
        // Bounded at one full cycle: with no Empty slot (all Live/Dead) an
        // absent-key probe would otherwise cycle forever. A present key is
        // always reached within one cycle (no Empty precedes it on its
        // probe chain), so the bound changes no terminating result.
        for _ in 0..self.slots.len() {
            match self.slots[i].state {
                SlotState::Empty => return None,
                SlotState::Live => {
                    if self.slots[i].hash == hash
                        && self.entries[self.slots[i].index].key.as_bytes() == key
                    {
                        return Some(self.slots[i].index);
                    }
                }
                SlotState::Dead => {}
            }
            i = (i + 1) & mask;
        }
        None
    }

    fn place(&mut self, hash: u64, index: usize) {
        let mask = self.slots.len() - 1;
        let mut i = (hash as usize) & mask;
        loop {
            if self.slots[i].state != SlotState::Live {
                self.slots[i] = MapSlot { hash, index, state: SlotState::Live };
                return;
            }
            i = (i + 1) & mask;
        }
    }

    fn grow(&mut self) -> Vec<usize> {
        let mut remap = vec![usize::MAX; self.entries.len()];
        let mut new_entries: Vec<MapEntry> = Vec::with_capacity(self.count);
        for (old_ix, entry) in self.entries.drain(..).enumerate() {
            if entry.active {
                remap[old_ix] = new_entries.len();
                new_entries.push(entry);
            }
        }
        self.entries = new_entries;
        let live: Vec<(u64, usize)> = self
            .slots
            .iter()
            .filter(|s| s.state == SlotState::Live)
            .map(|s| (s.hash, remap[s.index]))
            .collect();
        let mut new_len = self.slots.len();
        while self.count * 4 > new_len * 3 {
            new_len *= 2;
        }
        self.slots = vec![MapSlot { hash: 0, index: 0, state: SlotState::Empty }; new_len];
        for (hash, index) in live {
            self.place(hash, index);
        }
        remap
    }

    fn set_inner(&mut self, key: &[u8], val: u64) {
        let hash = fnv1a_bytes(key);
        if let Some(ix) = self.find(key, hash) {
            self.entries[ix].val = val;
            return;
        }
        let ix = self.entries.len();
        self.entries.push(MapEntry {
            key: String::from_utf8_lossy(key).into_owned(),
            val,
            active: true,
        });
        self.count += 1;
        let ix = if self.count * 4 > self.slots.len() * 3 {
            self.grow()[ix]
        } else {
            ix
        };
        self.place(hash, ix);
    }

    fn get_inner(&self, key: &[u8]) -> u64 {
        let hash = fnv1a_bytes(key);
        self.find(key, hash).map(|ix| self.entries[ix].val).unwrap_or(0)
    }

    fn has_inner(&self, key: &[u8]) -> bool {
        let hash = fnv1a_bytes(key);
        self.find(key, hash).is_some()
    }

    fn delete_inner(&mut self, key: &[u8]) -> bool {
        let hash = fnv1a_bytes(key);
        let mask = self.slots.len() - 1;
        let mut i = (hash as usize) & mask;
        // Bounded at one full cycle, same invariant as find: a present key
        // is reached within one cycle; with no Empty slot an absent key
        // would otherwise cycle forever.
        for _ in 0..self.slots.len() {
            match self.slots[i].state {
                SlotState::Empty => return false,
                SlotState::Live => {
                    if self.slots[i].hash == hash
                        && self.entries[self.slots[i].index].key.as_bytes() == key
                    {
                        self.slots[i].state = SlotState::Dead;
                        self.entries[self.slots[i].index].active = false;
                        self.count -= 1;
                        return true;
                    }
                }
                SlotState::Dead => {}
            }
            i = (i + 1) & mask;
        }
        false
    }

    fn clear_inner(&mut self) {
        self.entries.clear();
        for s in self.slots.iter_mut() {
            *s = MapSlot { hash: 0, index: 0, state: SlotState::Empty };
        }
        self.count = 0;
    }

    fn keys_inner(&self) -> Vec<String> {
        self.entries.iter().filter(|e| e.active).map(|e| e.key.clone()).collect()
    }

    fn values_inner(&self) -> Vec<u64> {
        self.entries.iter().filter(|e| e.active).map(|e| e.val).collect()
    }
}

pub(crate) fn map_of(map: *mut u8) -> Option<&'static NativeMapState> {
    if map.is_null() {
        return None;
    }
    Some(unsafe { &*(map as *mut NativeMapState) })
}

pub(crate) fn need_map(map: *mut u8) -> &'static NativeMapState {
    match map_of(map) {
        Some(m) => m,
        None => unsafe {
            rnx_panic(b"null map handle\0".as_ptr(), "null map handle".len());
        },
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_map_new() -> *mut u8 {
    Box::into_raw(Box::new(NativeMapState::new())) as *mut u8
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_map_set(map: *mut u8, key: *const u8, val: u64) {
    let bytes = str_bytes(key);
    match std::str::from_utf8(bytes) {
        Ok(_) => need_map(map).set_bytes(bytes, val),
        Err(_) => need_map(map).set(&native_str(key), val),
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_map_get(map: *const u8, key: *const u8) -> u64 {
    let bytes = str_bytes(key);
    match std::str::from_utf8(bytes) {
        Ok(_) => need_map(map as *mut u8).get_bytes(bytes),
        Err(_) => need_map(map as *mut u8).get(&native_str(key)),
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_map_has(map: *const u8, key: *const u8) -> bool {
    let bytes = str_bytes(key);
    match std::str::from_utf8(bytes) {
        Ok(_) => need_map(map as *mut u8).has_bytes(bytes),
        Err(_) => need_map(map as *mut u8).has(&native_str(key)),
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_map_delete(map: *mut u8, key: *const u8) -> bool {
    let bytes = str_bytes(key);
    match std::str::from_utf8(bytes) {
        Ok(_) => need_map(map).delete_bytes(bytes),
        Err(_) => need_map(map).delete(&native_str(key)),
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_map_len(map: *const u8) -> usize {
    need_map(map as *mut u8).len()
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_map_clear(map: *mut u8) {
    need_map(map).clear();
}

pub(crate) fn map_str_array(items: &[String]) -> *mut u8 {
    let out = unsafe { rnx_array_new(items.len(), 8) };
    if out.is_null() {
        return out;
    }
    for k in items {
        let s = alloc_str(k);
        if s.is_null() {
            return std::ptr::null_mut();
        }
        unsafe {
            rnx_array_push(out, s as u64, 8);
        }
    }
    out
}

pub(crate) fn map_int_array(items: &[u64]) -> *mut u8 {
    let out = unsafe { rnx_array_new(items.len(), 8) };
    if out.is_null() {
        return out;
    }
    for v in items {
        unsafe {
            rnx_array_push(out, *v, 8);
        }
    }
    out
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_map_keys(map: *const u8) -> *mut u8 {
    map_str_array(&need_map(map as *mut u8).keys())
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_map_values(map: *const u8) -> *mut u8 {
    map_int_array(&need_map(map as *mut u8).values())
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_release_map(map: *mut u8) {
    if map.is_null() {
        return;
    }
    unsafe {
        drop(Box::from_raw(map as *mut NativeMapState));
    }
}

std::thread_local! {
    static MUTEX_CACHE: std::cell::RefCell<
        std::collections::BTreeMap<i64, std::sync::Arc<MutexEntry>>,
    > = std::cell::RefCell::new(std::collections::BTreeMap::new());
    static RWLOCK_CACHE: std::cell::RefCell<
        std::collections::BTreeMap<i64, std::sync::Arc<RwLockEntry>>,
    > = std::cell::RefCell::new(std::collections::BTreeMap::new());
    static MUTEX_LAST: std::cell::RefCell<Option<(i64, std::sync::Arc<MutexEntry>)>> =
        const { std::cell::RefCell::new(None) };
    static RWLOCK_LAST: std::cell::RefCell<Option<(i64, std::sync::Arc<RwLockEntry>)>> =
        const { std::cell::RefCell::new(None) };
}

pub(crate) fn sync_mutex(id: i64) -> std::sync::Arc<MutexEntry> {
    let last_hit = MUTEX_LAST.with(|c| {
        let slot = c.borrow();
        match &*slot {
            Some((lid, entry)) if *lid == id => Some(entry.clone()),
            _ => None,
        }
    });
    if let Some(entry) = last_hit {
        return entry;
    }
    let hit = MUTEX_CACHE.with(|c| c.borrow().get(&id).cloned());
    if let Some(entry) = hit {
        MUTEX_LAST.with(|c| *c.borrow_mut() = Some((id, entry.clone())));
        return entry;
    }
    let entry = {
        let mut table = SYNC_MUTEXES.lock().unwrap_or_else(|e| e.into_inner());
        SYNC_MUTEX_USED.store(true, std::sync::atomic::Ordering::Relaxed);
        table
            .entry(id)
            .or_insert_with(|| {
                std::sync::Arc::new(MutexEntry {
                    state: std::sync::Mutex::new(false),
                    cv: std::sync::Condvar::new(),
                })
            })
            .clone()
    };
    MUTEX_CACHE.with(|c| {
        let mut cache = c.borrow_mut();
        if cache.len() >= 1024 {
            cache.clear();
        }
        cache.insert(id, entry.clone());
    });
    MUTEX_LAST.with(|c| *c.borrow_mut() = Some((id, entry.clone())));
    entry
}

pub(crate) fn sync_rwlock(id: i64) -> std::sync::Arc<RwLockEntry> {
    let last_hit = RWLOCK_LAST.with(|c| {
        let slot = c.borrow();
        match &*slot {
            Some((lid, entry)) if *lid == id => Some(entry.clone()),
            _ => None,
        }
    });
    if let Some(entry) = last_hit {
        return entry;
    }
    let hit = RWLOCK_CACHE.with(|c| c.borrow().get(&id).cloned());
    if let Some(entry) = hit {
        RWLOCK_LAST.with(|c| *c.borrow_mut() = Some((id, entry.clone())));
        return entry;
    }
    let entry = {
        let mut table = SYNC_RWLOCKS.lock().unwrap_or_else(|e| e.into_inner());
        table
            .entry(id)
            .or_insert_with(|| {
                std::sync::Arc::new(RwLockEntry {
                    state: std::sync::Mutex::new(RwState { readers: 0, writer: false }),
                    cv: std::sync::Condvar::new(),
                })
            })
            .clone()
    };
    RWLOCK_CACHE.with(|c| {
        let mut cache = c.borrow_mut();
        if cache.len() >= 1024 {
            cache.clear();
        }
        cache.insert(id, entry.clone());
    });
    RWLOCK_LAST.with(|c| *c.borrow_mut() = Some((id, entry.clone())));
    entry
}

pub(crate) fn lock_state(e: &std::sync::Arc<MutexEntry>) -> std::sync::MutexGuard<'_, bool> {
    e.state.lock().unwrap_or_else(|e| e.into_inner())
}

pub(crate) fn task_live(handle: *mut u8) -> bool {
    !handle.is_null() && live_task_contains(handle as usize)
}

pub(crate) fn task_box_of(handle: *mut u8) -> Option<&'static TaskBox> {
    if handle.is_null() {
        return None;
    }
    unsafe { Some(&*(handle as *const TaskBox)) }
}

pub(crate) fn task_complete(tb: &TaskBox, tag: u32, payload: u64, err: Option<String>) {
    let mut s = tb.slot.lock().unwrap_or_else(|e| e.into_inner());
    s.tag = tag;
    s.payload = payload;
    s.err = err;
    s.done = true;
    tb.cv.notify_all();
}

fn genref_slot_ptr(packed_ref: u64) -> Option<*const GenSlot> {
    let sid = ((packed_ref >> 32) & 0x00FF_FFFF) as u32;
    if sid == 0 {
        return None;
    }
    let local = ((sid - 1) / GENREF_SHARDS as u32) as usize;
    GENREF_TABLE[genref_shard_for_packed(packed_ref)].slot_ptr(local)
}

// A reader pins the slot, revalidates the seqlock snapshot, retains, then
// revalidates again. Invalidate bumps seq/epoch and drains pins before
// returning, so the owner cannot free the target while a retain is in
// flight; a reader that loses the race undoes its provisional retain.
fn genref_get_retained(packed_ref: u64) -> *mut u8 {
    use std::sync::atomic::Ordering;
    let want = packed_ref as u32;
    let Some(slot_ptr) = genref_slot_ptr(packed_ref) else {
        return std::ptr::null_mut();
    };
    let slot = unsafe { &*slot_ptr };
    loop {
        let seq1 = slot.seq.load(Ordering::SeqCst);
        if seq1 % 2 == 1 {
            std::hint::spin_loop();
            continue;
        }
        let target = slot.target.load(Ordering::Relaxed);
        let epoch = slot.epoch.load(Ordering::Relaxed);
        if target == 0 || epoch != want {
            if slot.seq.load(Ordering::SeqCst) == seq1 {
                return std::ptr::null_mut();
            }
            continue;
        }
        slot.pins.fetch_add(1, Ordering::SeqCst);
        let seq2 = slot.seq.load(Ordering::SeqCst);
        let target2 = slot.target.load(Ordering::Relaxed);
        let epoch2 = slot.epoch.load(Ordering::Relaxed);
        if seq2 != seq1 || target2 != target || epoch2 != epoch {
            slot.pins.fetch_sub(1, Ordering::SeqCst);
            continue;
        }
        let ptr = target as *mut u8;
        retain_count(ptr);
        let stable = slot.seq.load(Ordering::SeqCst) == seq1
            && slot.target.load(Ordering::Relaxed) == target
            && slot.epoch.load(Ordering::Relaxed) == epoch;
        slot.pins.fetch_sub(1, Ordering::SeqCst);
        if stable {
            return ptr;
        }
        let cell = ref_count(ptr);
        if cell.load(Ordering::Relaxed) != IMMORTAL {
            cell.fetch_sub(1, Ordering::Release);
        }
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_genref_create(ptr: *mut u8) -> u64 {
    if ptr.is_null() {
        return 0;
    }
    GENREF_ACTIVE.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    let obj_epoch = unsafe { ((ptr as *const u8).add(4) as *const u32).read_unaligned() };
    let shard_idx = genref_shard_for_ptr(ptr);
    let shard = &GENREF_TABLE[shard_idx];
    let Ok(mut t) = shard.table.write() else {
        GENREF_ACTIVE.fetch_sub(1, std::sync::atomic::Ordering::SeqCst);
        return 0;
    };
    let chunks_before = t.chunks.len();
    let packed = t.create(ptr, obj_epoch, shard_idx as u64);
    if packed == 0 {
        GENREF_ACTIVE.fetch_sub(1, std::sync::atomic::Ordering::SeqCst);
        return 0;
    }
    if t.chunks.len() > chunks_before {
        shard.chunks[chunks_before].store(
            std::sync::Arc::as_ptr(&t.chunks[chunks_before]) as *mut GenSlot,
            std::sync::atomic::Ordering::Release,
        );
    }
    shard
        .slot_count
        .store(t.slot_count, std::sync::atomic::Ordering::Release);
    packed
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_genref_get(packed_ref: u64) -> *mut u8 {
    genref_get_retained(packed_ref)
}

pub(crate) unsafe fn genref_get_borrowed(packed_ref: u64) -> *mut u8 {
    match genref_slot_ptr(packed_ref) {
        Some(slot_ptr) => unsafe { &*slot_ptr }.read_matching(packed_ref as u32),
        None => std::ptr::null_mut(),
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_genref_get_borrowed(packed_ref: u64) -> *mut u8 {
    unsafe { genref_get_borrowed(packed_ref) }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_genref_invalidate(ptr: *mut u8) {
    if ptr.is_null() || GENREF_ACTIVE.load(std::sync::atomic::Ordering::SeqCst) == 0 {
        return;
    }
    let shard = genref_shard_for_ptr(ptr);
    if let Ok(mut t) = GENREF_TABLE[shard].table.write() {
        let freed = t.invalidate(ptr);
        if freed != 0 {
            GENREF_ACTIVE.fetch_sub(freed, std::sync::atomic::Ordering::SeqCst);
        }
    }
}

#[cfg(test)]
mod genref_tests {
    use super::*;
    use crate::native::common::*;
    use crate::native::io::*;
    use crate::native::string::*;
    use crate::native::sync::*;

    fn live_ptr() -> *mut u8 {
        unsafe {
            let p = rnx_alloc(32, 8);
            assert!(!p.is_null());
            (p as *mut u32).write(1);
            ((p as *mut u8).add(4) as *mut u32).write(0);
            p
        }
    }

    #[test]
    fn create_get_roundtrip() {
        unsafe {
            let p = live_ptr();
            let packed = rnx_genref_create(p);
            assert_ne!(packed, 0);
            assert_eq!(rnx_genref_get(packed), p);
            rnx_release(p, 32, None);
            rnx_genref_invalidate(p);
            assert!(rnx_genref_get(packed).is_null());
            rnx_release(p, 32, None);
        }
    }

    #[test]
    fn null_inputs_stay_null() {
        unsafe {
            assert_eq!(rnx_genref_create(std::ptr::null_mut()), 0);
            assert!(rnx_genref_get(0).is_null());
            assert!(rnx_genref_get(u64::MAX).is_null());
            rnx_genref_invalidate(std::ptr::null_mut());
        }
    }

    #[test]
    fn invalidate_clears_all_matches() {
        unsafe {
            let p = live_ptr();
            let a = rnx_genref_create(p);
            let b = rnx_genref_create(p);
            assert_ne!(a, b);
            assert_eq!(rnx_genref_get(a), p);
            rnx_release(p, 32, None);
            rnx_genref_invalidate(p);
            assert!(rnx_genref_get(a).is_null());
            assert!(rnx_genref_get(b).is_null());
            rnx_release(p, 32, None);
        }
    }

    #[test]
    fn reused_slot_rejects_stale_epoch() {
        unsafe {
            let p = live_ptr();
            let stale = rnx_genref_create(p);
            rnx_genref_invalidate(p);
            rnx_release(p, 32, None);
            let q = live_ptr();
            let fresh = rnx_genref_create(q);
            assert!(rnx_genref_get(stale).is_null());
            assert_eq!(rnx_genref_get(fresh), q);
            rnx_release(q, 32, None);
            rnx_genref_invalidate(q);
            rnx_release(q, 32, None);
        }
    }

    #[test]
    fn get_retains_the_object() {
        unsafe {
            let p = live_ptr();
            let packed = rnx_genref_create(p);
            assert_eq!(super::super::super::common::live_count(p), 1);
            assert_eq!(rnx_genref_get(packed), p);
            assert_eq!(super::super::super::common::live_count(p), 2);
            rnx_release(p, 32, None);
            assert_eq!(super::super::super::common::live_count(p), 1);
            rnx_genref_invalidate(p);
            assert!(rnx_genref_get(packed).is_null());
            rnx_release(p, 32, None);
        }
    }

    #[test]
    fn recycled_slot_epochs_reject_all_stale_handles() {
        unsafe {
            let p = live_ptr();
            let mut stale = Vec::new();
            for _ in 0..8 {
                let packed = rnx_genref_create(p);
                assert_ne!(packed, 0);
                assert_eq!(rnx_genref_get(packed), p);
                rnx_release(p, 32, None);
                for old in &stale {
                    assert!(rnx_genref_get(*old).is_null());
                }
                rnx_genref_invalidate(p);
                stale.push(packed);
            }
            rnx_release(p, 32, None);
        }
    }

    #[test]
    fn invalidate_after_free_is_a_noop() {
        unsafe {
            let p = live_ptr();
            let packed = rnx_genref_create(p);
            assert_eq!(rnx_genref_get(packed), p);
            rnx_release(p, 32, None);
            rnx_genref_invalidate(p);
            rnx_release(p, 32, None);
            rnx_genref_invalidate(p);
            assert!(rnx_genref_get(packed).is_null());
        }
    }

    #[test]
    fn concurrent_get_and_invalidate() {
        unsafe {
            let p = live_ptr();
            let packed = rnx_genref_create(p);
            assert_ne!(packed, 0);
            let p_addr = p as usize;
            std::thread::scope(|s| {
                for _ in 0..4 {
                    s.spawn(|| unsafe {
                        for _ in 0..2000 {
                            let got = rnx_genref_get(packed);
                            if !got.is_null() {
                                assert_eq!(got as usize, p_addr);
                                rnx_release(got, 32, None);
                            }
                        }
                    });
                }
                rnx_genref_invalidate(p);
            });
            assert!(rnx_genref_get(packed).is_null());
            assert_eq!(super::super::super::common::live_count(p), 1);
            let fresh = rnx_genref_create(p);
            assert_ne!(fresh, 0);
            assert!(rnx_genref_get(packed).is_null());
            assert_eq!(rnx_genref_get(fresh), p);
            rnx_release(p, 32, None);
            rnx_genref_invalidate(p);
            rnx_release(p, 32, None);
        }
    }
}

pub(crate) fn arr_len(ptr: *const u8) -> usize {
    if ptr.is_null() {
        return 0;
    }
    unsafe { (ptr.add(16) as *const u64).read_unaligned() as usize }
}

pub(crate) fn arr_cap(ptr: *const u8) -> usize {
    if ptr.is_null() {
        return 0;
    }
    unsafe { (ptr.add(24) as *const u64).read_unaligned() as usize }
}

pub(crate) fn arr_data(ptr: *const u8) -> *mut u8 {
    if ptr.is_null() {
        return std::ptr::null_mut();
    }
    unsafe { (ptr.add(32) as *const *mut u8).read_unaligned() }
}

pub(crate) fn arr_write(ptr: *mut u8, len: usize, cap: usize, data: *mut u8) {
    unsafe {
        (ptr.add(16) as *mut u64).write_unaligned(len as u64);
        (ptr.add(24) as *mut u64).write_unaligned(cap as u64);
        (ptr.add(32) as *mut *mut u8).write_unaligned(data);
    }
}

// When capacity is known at creation the element buffer lives in the same
// allocation right after the header, and the otherwise-unused word at
// offset 4 records its byte size. Offset 4 is the per-type scratch word
// (object epoch, string ascii cache); for arrays it never changes after
// creation, so a GenRef epoch read from it stays stable. The block is
// freed with ARR_HEADER + inline_bytes even after growth moves the
// elements to a separate allocation, because the header block keeps its
// original size. Inline-ness while the buffer is still in place is
// derived from the data pointer equalling header + ARR_HEADER; a separate
// allocation can never have that address while the header is live.
// Buffers over u32::MAX bytes keep the separate-allocation path.
pub(crate) fn arr_inline_bytes(ptr: *const u8) -> usize {
    if ptr.is_null() {
        return 0;
    }
    unsafe { (ptr.add(4) as *const u32).read_unaligned() as usize }
}

fn arr_data_inline(ptr: *const u8, data: *const u8) -> bool {
    !data.is_null() && data == unsafe { ptr.add(ARR_HEADER) }
}

fn arr_header_size(ptr: *const u8) -> usize {
    ARR_HEADER + arr_inline_bytes(ptr)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_array_new(initial_cap: usize, elem_size: usize) -> *mut u8 {
    let inline_bytes = if initial_cap > 0 && elem_size > 0 {
        initial_cap
            .checked_mul(elem_size)
            .filter(|b| *b <= u32::MAX as usize && ARR_HEADER.checked_add(*b).is_some())
    } else {
        None
    };
    if let Some(bytes) = inline_bytes {
        let out = unsafe { rnx_alloc(ARR_HEADER + bytes, 8) };
        if out.is_null() {
            return out;
        }
        unsafe {
            (out as *mut u32).write_unaligned(1);
            ((out as *mut u8).add(4) as *mut u32).write_unaligned(bytes as u32);
            ((out as *mut u8).add(8) as *mut u64).write_unaligned(0);
            arr_write(out, 0, initial_cap, out.add(ARR_HEADER));
        }
        return out;
    }
    let out = unsafe { rnx_alloc(ARR_HEADER, 8) };
    if out.is_null() {
        return out;
    }
    unsafe {
        (out as *mut u32).write_unaligned(1);
        ((out as *mut u8).add(4) as *mut u32).write_unaligned(0);
        ((out as *mut u8).add(8) as *mut u64).write_unaligned(0);
    }
    let data = if initial_cap > 0 && elem_size > 0 {
        unsafe { rnx_alloc(initial_cap.wrapping_mul(elem_size), 8) }
    } else {
        std::ptr::null_mut()
    };
    if initial_cap > 0 && elem_size > 0 && data.is_null() {
        unsafe { rnx_free(out, ARR_HEADER) };
        return std::ptr::null_mut();
    }
    arr_write(out, 0, initial_cap, data);
    out
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_array_len(arr: *const u8) -> usize {
    arr_len(arr)
}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_array_push(arr: *mut u8, elem_val: u64, elem_size: usize) {
    if arr.is_null() || elem_size == 0 {
        return;
    }
    unsafe {
        let (mut len, mut cap) = (arr_len(arr), arr_cap(arr));
        let mut data = arr_data(arr);
        if len == cap {
            let ncap = if cap == 0 { 4 } else { cap.wrapping_mul(2) };
            let nbytes = ncap.wrapping_mul(elem_size);
            let grown = rnx_alloc(nbytes, 8);
            if grown.is_null() {
                rnx_panic(b"array push out of memory\0".as_ptr(), "array push out of memory".len());
            }
            if !data.is_null() && len > 0 {
                std::ptr::copy_nonoverlapping(data, grown, len.wrapping_mul(elem_size));
            }
            if !data.is_null() && !arr_data_inline(arr, data) {
                rnx_free(data, cap.wrapping_mul(elem_size));
            }
            data = grown;
            cap = ncap;
        }
        let slot = data.add(len.wrapping_mul(elem_size));
        if elem_size == 8 {
            (slot as *mut u64).write_unaligned(elem_val);
        } else {
            std::ptr::copy_nonoverlapping(
                &elem_val as *const u64 as *const u8,
                slot,
                elem_size.min(8),
            );
        }
        len += 1;
        arr_write(arr, len, cap, data);
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_array_slice(
    arr: *const u8,
    start: i64,
    end: i64,
    inclusive: i64,
    elem_size: usize,
    retain_elems: u64,
) -> *mut u8 {
    let n = arr_len(arr) as i64;
    let mut lo = start.clamp(0, n);
    let mut hi = if inclusive != 0 { end.saturating_add(1) } else { end }.clamp(0, n);
    if lo >= hi {
        lo = 0;
        hi = 0;
    }
    let count = (hi - lo) as usize;
    let out = unsafe { rnx_array_new(count, elem_size) };
    if out.is_null() || count == 0 || elem_size == 0 {
        return out;
    }
    unsafe {
        let src = arr_data(arr).add((lo as usize).wrapping_mul(elem_size));
        let dst = arr_data(out);
        std::ptr::copy_nonoverlapping(src, dst, count.wrapping_mul(elem_size));
        arr_write(out, count, count, dst);
        if retain_elems != 0 && elem_size == 8 {
            for i in 0..count {
                let p = (dst.add(i.wrapping_mul(8)) as *const u64).read_unaligned();
                if !(p as *const u8).is_null() {
                    rnx_retain(p as *mut u8);
                }
            }
        }
    }
    out
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_array_pop(arr: *mut u8, elem_size: usize) -> u64 {    if arr.is_null() || elem_size == 0 {
        return 0;
    }
    unsafe {
        let len = arr_len(arr);
        if len == 0 {
            return 0;
        }
        let data = arr_data(arr);
        if data.is_null() {
            return 0;
        }
        let slot = data.add(len.wrapping_sub(1).wrapping_mul(elem_size));
        let out = if elem_size == 8 {
            (slot as *const u64).read_unaligned()
        } else {
            let mut buf: u64 = 0;
            std::ptr::copy_nonoverlapping(
                slot,
                &mut buf as *mut u64 as *mut u8,
                elem_size.min(8),
            );
            buf
        };
        arr_write(arr, len - 1, arr_cap(arr), data);
        out
    }
}

// Boxed-scalar carrier for `Any` slots on native backends. A scalar stored
// as `Any` is heap-boxed and the pointer is tagged in its low 3 bits
// (all native heap allocations are 8-aligned, so genuine pointers always
// have zero low bits). Box layout is [count: AtomicU64][payload: u64].
// The count is atomic because boxes cross threads through channels, tasks,
// and shared maps; retain is fetch_add and release frees exactly when
// fetch_sub returns 1, so only one thread observes the terminal transition.
// Membership in the ANY_BOXES shards gates every access, so arbitrary
// integers or foreign pointers are never dereferenced and pass through
// untouched. A header magic alone cannot replace the set: validating a
// candidate would dereference addresses derived from arbitrary scalars
// (a large Int whose low bits look like a tag), which need not be mapped.
// Sharding by hash keeps the sound membership test off one global lock.
pub(crate) const ANY_BOX_MASK: u64 = 0b111;
pub(crate) const ANY_BOX_INT: u64 = 0b001;
pub(crate) const ANY_BOX_BOOL: u64 = 0b010;
pub(crate) const ANY_BOX_FLOAT: u64 = 0b011;
pub(crate) const ANY_BOX_STR: u64 = 0b100;
pub(crate) const ANY_BOX_UINT: u64 = 0b101;
pub(crate) const ANY_BOX_SIZE: usize = 16;

// Inline scalar carrier for `Any` slots: Int, Bool, and Uint values that fit
// a 55-bit payload live in the tagged word itself, so no allocation and no
// registry op happen on box, retain, or release. Layout: bits 63..61 hold
// the inline subtype (0b111 int, 0b110 bool, 0b101 uint), bits 60..58 hold a
// fixed check pattern, bits 57..3 hold the payload, and bits 2..0 repeat
// the legacy box marker for the subtype. Keeping the marker lets readers
// outside this file that dispatch on `any & ANY_BOX_MASK` (pretty printing)
// treat an inline word exactly like a heap box. The check pattern keeps
// every in-range raw scalar from forming a canonical inline word: raw
// in-range negatives sign-extend through bits 63..58, which never match
// subtype+check. Heap pointers and boxed pointers are canonical user
// addresses with zero top bits, so the ranges never overlap, and every
// inline word is >= 0xA000_0000_0000_0000, above the scheduler guard in
// scheduler.rs retain_value. Int payloads are 55-bit signed, sign-extended
// on decode; values outside [-2^54, 2^54 - 1] (Uint above 2^55 - 1) fall
// back to the heap box above. Float stays boxed: a 64-bit float cannot fit
// the payload field, and storing float bits as identity (NaN-boxing) would
// make positive float patterns look like heap pointers to outside readers
// (scheduler retain via rnx_retain, pretty class lookup) and would collide
// with the inline tags for negative floats. String stays boxed.
// `rnx_any_box` passes an already-inline word through when its subtype
// matches the requested tag, because generated code re-boxes values that
// are already boxed. Only a raw out-of-range payload whose bits happen to
// form a canonical inline word is mistaken for an already-boxed value.
pub(crate) const ANY_INLINE_INT: u64 = 0b111 << 61;
pub(crate) const ANY_INLINE_BOOL: u64 = 0b110 << 61;
pub(crate) const ANY_INLINE_UINT: u64 = 0b101 << 61;
pub(crate) const ANY_INLINE_CHECK: u64 = 0b101 << 58;
pub(crate) const ANY_INLINE_PAYLOAD_MASK: u64 = (1 << 55) - 1;
pub(crate) const ANY_INLINE_INT_MIN: i64 = -(1 << 54);
pub(crate) const ANY_INLINE_INT_MAX: i64 = (1 << 54) - 1;
pub(crate) const ANY_INLINE_UINT_MAX: u64 = (1 << 55) - 1;

pub(crate) fn any_inline_tag(any: u64) -> Option<u32> {
    if (any >> 58) & 0b111 != 0b101 {
        return None;
    }
    match (any >> 61, any & ANY_BOX_MASK) {
        (0b111, x) if x == ANY_BOX_INT => Some(TAG_INT),
        (0b110, x) if x == ANY_BOX_BOOL => Some(TAG_BOOL),
        (0b101, x) if x == ANY_BOX_UINT => Some(TAG_UINT),
        _ => None,
    }
}

pub(crate) fn any_inline_payload(any: u64) -> u64 {
    match any_inline_tag(any) {
        Some(TAG_INT) => {
            let low = (any >> 3) & ANY_INLINE_PAYLOAD_MASK;
            if low & (1 << 54) != 0 {
                low | !ANY_INLINE_PAYLOAD_MASK
            } else {
                low
            }
        }
        Some(TAG_BOOL) => (any >> 3) & 1,
        _ => (any >> 3) & ANY_INLINE_PAYLOAD_MASK,
    }
}

fn any_inline_encode(tag: u32, payload: u64) -> Option<u64> {
    match tag {
        TAG_INT => {
            let v = payload as i64;
            if v >= ANY_INLINE_INT_MIN && v <= ANY_INLINE_INT_MAX {
                Some(ANY_INLINE_INT | ANY_INLINE_CHECK | ((payload & ANY_INLINE_PAYLOAD_MASK) << 3) | ANY_BOX_INT)
            } else {
                None
            }
        }
        TAG_BOOL => Some(ANY_INLINE_BOOL | ANY_INLINE_CHECK | (u64::from(payload != 0) << 3) | ANY_BOX_BOOL),
        TAG_UINT => {
            if payload <= ANY_INLINE_UINT_MAX {
                Some(ANY_INLINE_UINT | ANY_INLINE_CHECK | (payload << 3) | ANY_BOX_UINT)
            } else {
                None
            }
        }
        _ => None,
    }
}

thread_local! {
    static ANY_INLINE_BOX: std::cell::RefCell<[u64; 2]> = const { std::cell::RefCell::new([1, 0]) };
}

const ANY_BOX_SHARDS: usize = 64;

static ANY_BOXES: std::sync::LazyLock<Vec<std::sync::RwLock<BoxSet>>> =
    std::sync::LazyLock::new(|| {
        (0..ANY_BOX_SHARDS).map(|_| std::sync::RwLock::new(BoxSet::new())).collect()
    });

fn any_box_contains(addr: usize) -> bool {
    let shard = &ANY_BOXES[(box_hash(addr) as usize) & (ANY_BOX_SHARDS - 1)];
    shard.read().unwrap_or_else(|e| e.into_inner()).contains(addr)
}

fn any_box_insert(addr: usize) {
    let shard = &ANY_BOXES[(box_hash(addr) as usize) & (ANY_BOX_SHARDS - 1)];
    shard.write().unwrap_or_else(|e| e.into_inner()).insert(addr);
}

fn any_box_remove(addr: usize) {
    let shard = &ANY_BOXES[(box_hash(addr) as usize) & (ANY_BOX_SHARDS - 1)];
    shard.write().unwrap_or_else(|e| e.into_inner()).remove(addr);
}

pub(crate) const BOX_EMPTY: usize = 0;
pub(crate) const BOX_TOMBSTONE: usize = usize::MAX;

pub(crate) struct BoxSet {
    table: Vec<usize>,
    len: usize,
    tomb: usize,
}

fn box_hash(addr: usize) -> u64 {
    let mut x = ((addr >> 4) as u64).wrapping_add(0x9E3779B97F4A7C15);
    x = (x ^ (x >> 30)).wrapping_mul(0xBF58476D1CE4E5B9);
    x = (x ^ (x >> 27)).wrapping_mul(0x94D049BB133111EB);
    x ^ (x >> 31)
}

impl BoxSet {
    fn new() -> BoxSet {
        BoxSet { table: vec![BOX_EMPTY; 16], len: 0, tomb: 0 }
    }

    fn slot(&self, addr: usize) -> usize {
        (box_hash(addr) as usize) & (self.table.len() - 1)
    }

    fn contains(&self, addr: usize) -> bool {
        if addr == BOX_EMPTY || addr == BOX_TOMBSTONE {
            return false;
        }
        let mut i = self.slot(addr);
        loop {
            let v = self.table[i];
            if v == BOX_EMPTY {
                return false;
            }
            if v == addr {
                return true;
            }
            i = (i + 1) & (self.table.len() - 1);
        }
    }

    fn grow(&mut self) {
        let new_len = self.table.len() * 2;
        let old = std::mem::replace(&mut self.table, vec![BOX_EMPTY; new_len]);
        self.len = 0;
        self.tomb = 0;
        for v in old {
            if v != BOX_EMPTY && v != BOX_TOMBSTONE {
                self.insert_raw(v);
            }
        }
    }

    fn insert_raw(&mut self, addr: usize) {
        let mut i = self.slot(addr);
        loop {
            let v = self.table[i];
            if v == BOX_TOMBSTONE {
                self.table[i] = addr;
                self.len += 1;
                self.tomb -= 1;
                return;
            }
            if v == BOX_EMPTY {
                self.table[i] = addr;
                self.len += 1;
                return;
            }
            if v == addr {
                return;
            }
            i = (i + 1) & (self.table.len() - 1);
        }
    }

    fn insert(&mut self, addr: usize) {
        if addr == BOX_EMPTY || addr == BOX_TOMBSTONE {
            return;
        }
        // Tombstones are dead probe stops: contains and remove skip past
        // them and only terminate on EMPTY, so a table with no EMPTY slot
        // loops forever. removes never consume EMPTY, only inserts do, and
        // every insert passes through here, so counting tombstones toward
        // the load keeps at least one EMPTY slot alive at all times.
        if (self.len + self.tomb) * 4 >= self.table.len() * 3 {
            self.grow();
        }
        self.insert_raw(addr);
    }

    fn remove(&mut self, addr: usize) {
        if addr == BOX_EMPTY || addr == BOX_TOMBSTONE {
            return;
        }
        let mut i = self.slot(addr);
        loop {
            let v = self.table[i];
            if v == BOX_EMPTY {
                return;
            }
            if v == addr {
                self.table[i] = BOX_TOMBSTONE;
                self.len -= 1;
                self.tomb += 1;
                return;
            }
            i = (i + 1) & (self.table.len() - 1);
        }
    }
}

// Tracked-heap registry for erased (`Any`-typed) ownership on native
// backends. The interpreter tags every value, but JIT/LLVM traffic
// untagged u64, so an `Any`-typed slot holding a heap object cannot be
// distinguished from a scalar statically. Registration records how to
// destroy the object; any_retain/any_release consult the registry so
// erased stores and drops pair exactly like their typed counterparts.
// Untracked values pass through untouched, preserving prior behavior.
pub const HEAP_ARRAY: u64 = 1;
pub const HEAP_STR: u64 = 2;
pub const HEAP_OBJ: u64 = 3;
pub const HEAP_ENUM: u64 = 4;
pub const HEAP_BOX: u64 = 5;

#[derive(Clone, Copy)]
pub(crate) struct TrackInfo {
    kind: u64,
    aux1: u64,
    aux2: u64,
}

const HEAP_TRACK_SHARDS: usize = 64;

static HEAP_TRACK: std::sync::LazyLock<
    Vec<RwLock<std::collections::HashMap<usize, TrackInfo, SplitMixBuild>>>,
> = std::sync::LazyLock::new(|| {
    (0..HEAP_TRACK_SHARDS)
        .map(|_| RwLock::new(std::collections::HashMap::with_hasher(SplitMixBuild)))
        .collect()
});

fn heap_track_shard(addr: usize) -> &'static RwLock<std::collections::HashMap<usize, TrackInfo, SplitMixBuild>> {
    &HEAP_TRACK[(box_hash(addr) as usize) & (HEAP_TRACK_SHARDS - 1)]
}

pub(crate) fn heap_kind_of(any: u64) -> Option<u64> {
    heap_tracked(any).map(|t| t.kind)
}

pub(crate) fn gmap_live_ptr(handle: *mut u8) -> *mut u8 {
    if handle.is_null() {
        return std::ptr::null_mut();
    }
    unsafe {
        if tape_is_handle(handle as u64) {
            tape_upgrade(handle as u64)
        } else {
            handle
        }
    }
}

static HEAP_TRACK_REGISTRY_DEFAULT: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
static HEAP_TRACK_REGISTRY_OVERRIDE: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);
static HEAP_TRACK_REGISTRY_OVERRIDE_SET: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

pub(crate) fn heap_track_registry_enabled() -> bool {
    use std::sync::atomic::Ordering;
    if HEAP_TRACK_REGISTRY_OVERRIDE_SET.load(Ordering::Relaxed) {
        return HEAP_TRACK_REGISTRY_OVERRIDE.load(Ordering::Relaxed);
    }
    *HEAP_TRACK_REGISTRY_DEFAULT.get_or_init(|| {
        cfg!(not(target_pointer_width = "64"))
            || std::env::var_os("RNX_HEAP_TRACK").is_some_and(|v| {
                v == "1" || v.to_string_lossy().eq_ignore_ascii_case("true")
            })
    })
}

#[cfg(test)]
pub(crate) fn heap_track_registry_set_for_test(on: bool) {
    use std::sync::atomic::Ordering;
    HEAP_TRACK_REGISTRY_OVERRIDE.store(on, Ordering::Relaxed);
    HEAP_TRACK_REGISTRY_OVERRIDE_SET.store(true, Ordering::Relaxed);
}

#[inline(always)]
pub(crate) fn heap_tracked(any: u64) -> Option<TrackInfo> {
    if any_inline_tag(any).is_some() || any < MIN_HEAP_ADDR || any & ANY_BOX_MASK != 0 {
        return None;
    }
    if any >> 48 != 0 {
        return None;
    }
    #[cfg(all(
        target_pointer_width = "64",
        any(target_os = "linux", target_os = "macos", target_os = "windows")
    ))]
    if any < (1u64 << 40) {
        return None;
    }
    let word = unsafe { ((any as *const u8).sub(8) as *const u64).read_unaligned() };
    if word & TRACKED_BIT != 0 {
        let kind = (word >> HDR_KIND_SHIFT) & 0x7F;
        let align_exp = (word >> 48) & 0xFF;
        let size = word & ((1u64 << 48) - 1);
        if (1..=5).contains(&kind) && (3..=10).contains(&align_exp) && size >= 16 {
            let (aux1, aux2) = unsafe { read_track_aux(any as *const u8) };
            return Some(TrackInfo { kind, aux1, aux2 });
        }
    }
    if heap_track_registry_enabled() {
        heap_track_shard(any as usize)
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .get(&(any as usize))
            .copied()
    } else {
        None
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_heap_track(ptr: *mut u8, kind: u64, aux1: u64, aux2: u64) {
    if ptr.is_null() || kind == 0 {
        return;
    }
    unsafe { mark_tracked(ptr, kind, aux1, aux2) };
    if heap_track_registry_enabled() {
        heap_track_shard(ptr as usize)
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .insert(ptr as usize, TrackInfo { kind, aux1, aux2 });
    }
}

pub(crate) fn heap_untrack(ptr: *mut u8) {
    if ptr.is_null() {
        return;
    }
    let mut was_array = unsafe { tracked_kind(ptr) } == HEAP_ARRAY;
    if heap_track_registry_enabled() {
        let removed = heap_track_shard(ptr as usize)
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&(ptr as usize));
        if let Some(info) = removed {
            if info.kind == HEAP_ARRAY {
                was_array = true;
            }
        }
    }
    if was_array {
        super::super::pretty::pretty_untrack(ptr as usize);
    }
    unsafe { clear_tracked(ptr) };
}

pub(crate) fn heap_destroy(ptr: *mut u8, info: &TrackInfo) {
    unsafe {
        match info.kind {
            HEAP_ARRAY => {
                let cap = arr_cap(ptr);
                let len = arr_len(ptr);
                let data = arr_data(ptr);
                if info.aux2 != 0 {
                    let run: unsafe extern "C" fn(*mut u8) = std::mem::transmute(info.aux2 as usize);
                    for i in 0..len {
                        run(data.add(i.wrapping_mul(info.aux1 as usize)));
                    }
                }
                if !data.is_null() && !arr_data_inline(ptr, data) {
                    rnx_free(data, cap.wrapping_mul(info.aux1 as usize));
                }
                rnx_free(ptr, arr_header_size(ptr));
            }
            HEAP_STR => {
                let len = str_len(ptr);
                rnx_free(ptr, str_body_size(len));
            }
            HEAP_OBJ | HEAP_ENUM => {
                if info.aux1 != 0 {
                    let run: unsafe extern "C" fn(*mut u8) = std::mem::transmute(info.aux1 as usize);
                    run(ptr);
                }
                rnx_free(ptr, info.aux2 as usize);
            }
            HEAP_BOX => {
                rnx_closure_dtor(ptr);
                let ncaps = (ptr.add(16) as *const u64).read_unaligned() as usize;
                rnx_free(ptr, closure_box_size(ncaps));
            }
            _ => {}
        }
    }
}

fn trial_read_word(ptr: *const u8, off: usize) -> u64 {
    unsafe { (ptr.add(off) as *const u64).read_unaligned() }
}

fn trial_edge_target(word: u64, index: &IntHashMap<usize, usize>) -> Option<usize> {
    if word == 0 || any_inline_tag(word).is_some() {
        return None;
    }
    let addr = word as usize;
    if index.contains_key(&addr) {
        return Some(addr);
    }
    if !unsafe { genref_get_borrowed(word) }.is_null() {
        return None;
    }
    let box_addr = any_box_addr(word)?;
    if word & ANY_BOX_MASK == 0 {
        return None;
    }
    let payload = trial_read_word(box_addr as *const u8, 8) as usize;
    if index.contains_key(&payload) {
        Some(payload)
    } else {
        None
    }
}

// Dry run only: a suspect may still be reachable from roots this pass cannot
// enumerate (native stack locals and registries outside this file), so
// suspects are reported here, never freed.
pub(crate) fn heap_cycle_suspects_dry_run() -> Vec<usize> {
    heap_cycle_suspects_dry_run_with_roots(&[])
}

pub(crate) fn heap_cycle_suspects_dry_run_with_roots(roots: &[usize]) -> Vec<usize> {
    // Every other path locks exactly one shard, so taking all shards in
    // index order here cannot invert against them.
    let guards: Vec<_> = HEAP_TRACK
        .iter()
        .map(|shard| shard.read().unwrap_or_else(|e| e.into_inner()))
        .collect();
    let mut nodes: Vec<(usize, TrackInfo)> = guards
        .iter()
        .flat_map(|tracked| tracked.iter().map(|(&addr, &info)| (addr, info)))
        .filter(|&(addr, _)| {
            addr >= MIN_HEAP_ADDR as usize
                && ref_count(addr as *mut u8).load(Ordering::Relaxed) != IMMORTAL
        })
        .collect();
    nodes.sort_unstable_by_key(|&(addr, _)| addr);
    let mut index: IntHashMap<usize, usize> = IntHashMap::default();
    for (i, &(addr, _)) in nodes.iter().enumerate() {
        index.insert(addr, i);
    }
    let real: Vec<u32> = nodes
        .iter()
        .map(|&(addr, _)| ref_count(addr as *mut u8).load(Ordering::Relaxed))
        .collect();
    let mut trial = real.clone();
    let mut edges: Vec<Vec<usize>> = vec![Vec::new(); nodes.len()];
    for (src, &(addr, info)) in nodes.iter().enumerate() {
        let ptr = addr as *const u8;
        let visit = |word: u64, trial: &mut Vec<u32>, out: &mut Vec<usize>| {
            if let Some(target) = trial_edge_target(word, &index) {
                let ti = index[&target];
                trial[ti] = trial[ti].saturating_sub(1);
                out.push(ti);
            }
        };
        match info.kind {
            HEAP_ARRAY if info.aux1 == 8 => {
                let data = arr_data(ptr);
                if !data.is_null() {
                    for i in 0..arr_len(ptr) {
                        let word = trial_read_word(data, i.wrapping_mul(8));
                        visit(word, &mut trial, &mut edges[src]);
                    }
                }
            }
            HEAP_OBJ => {
                let size = info.aux2 as usize;
                let mut off = 16usize;
                while off + 8 <= size {
                    let word = trial_read_word(ptr, off);
                    visit(word, &mut trial, &mut edges[src]);
                    off += 8;
                }
            }
            HEAP_ENUM => {
                let size = info.aux2 as usize;
                let mut off = 24usize;
                while off + 8 <= size {
                    let word = trial_read_word(ptr, off);
                    visit(word, &mut trial, &mut edges[src]);
                    off += 8;
                }
            }
            HEAP_BOX => {
                let ncaps = closure_box_ncaps(ptr);
                if ncaps
                    .checked_mul(16)
                    .and_then(|n| n.checked_add(CLOSURE_CAPTURE_BASE))
                    .is_some()
                    && ncaps <= 65536
                {
                    for i in 0..ncaps {
                        let base = CLOSURE_CAPTURE_BASE + i.wrapping_mul(16);
                        let tag = trial_read_word(ptr, base) as u32;
                        if tag == TAG_GENREF {
                            continue;
                        }
                        if matches!(tag, x if x == TAG_OBJ || x == TAG_ARRAY || x == TAG_CLOSURE || x == TAG_STR || x == TAG_PTR)
                        {
                            let word = trial_read_word(ptr, base + 8);
                            visit(word, &mut trial, &mut edges[src]);
                        }
                    }
                }
            }
            _ => {}
        }
    }
    let mut live = vec![false; nodes.len()];
    let mut stack: Vec<usize> = Vec::new();
    for &word in roots {
        if let Some(target) = trial_edge_target(word as u64, &index) {
            stack.push(index[&target]);
        }
    }
    while let Some(i) = stack.pop() {
        if live[i] {
            continue;
        }
        live[i] = true;
        stack.extend_from_slice(&edges[i]);
    }
    nodes
        .iter()
        .enumerate()
        .filter(|(i, _)| trial[*i] == 0 && real[*i] > 0 && !live[*i])
        .map(|(_, &(addr, _))| addr)
        .collect()
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_debug_cycle_suspects_dry_run(out: *mut u64, cap: usize) -> i64 {
    let suspects = heap_cycle_suspects_dry_run();
    if !out.is_null() {
        for (i, &addr) in suspects.iter().take(cap).enumerate() {
            unsafe { out.add(i).write(addr as u64) };
        }
    }
    suspects.len() as i64
}

// Partial root set from this file only: the PENDING_ERROR word (with the
// ^1 object encoding removed) and active entry key/value words of
// JSON_MAPS-registered maps. Map pointers are untracked Rust boxes, not
// tracked nodes, so they are not included; their entries are. ANY_BOXES,
// HEAP_TRACK, TYPE_NAMES, and GENREF_TABLE hold registry entries, not
// holders, and are not roots. A future freeing pass must union this with
// cross-file roots (scheduler, sync, futures, native stack); this set
// alone is never sufficient.
pub(crate) fn heap_root_words_same_file() -> Vec<usize> {
    let mut out: Vec<usize> = Vec::new();
    let pending = PENDING_ERROR.load(std::sync::atomic::Ordering::SeqCst);
    if pending != 0 {
        let word = if error_is_object(pending) { pending ^ 1 } else { pending };
        if any_inline_tag(word).is_none() {
            out.push(word as usize);
        }
    }
    for shard in JSON_MAPS.iter() {
        let maps = shard.read().unwrap_or_else(|e| e.into_inner());
        for &map in maps.iter() {
            let state = gmap_state(map as *mut u8);
            state.read(|st| {
                for e in st.entries.iter().filter(|e| e.active) {
                    for word in [e.krepr, e.val.bits] {
                        if word != 0 && any_inline_tag(word).is_none() {
                            out.push(word as usize);
                        }
                    }
                }
            });
        }
    }
    out.sort_unstable();
    out
}

// Sorted, deduped union of the verbatim stored words from all five root
// sources (same-file, scheduler, sync, futures, error). Each source is
// snapshotted sequentially under its own locks, so this is not an atomic
// cross-registry point-in-time view; cross-registry handoffs still keep a
// covered holder (futures outcomes land in scheduler Ready, pool results
// stay reachable via LIVE_TASKS until awaited). Words are returned verbatim:
// filtering of zero and inline words stays at the trial_edge_target use
// site. Dedup is sound because root-reachability marking is set-based
// (multiplicity of a root word cannot change the live set), so duplicates
// kept by heap_root_words_same_file collapse here. Still not a complete
// root set for freeing: native stack locals remain outside it.
pub(crate) fn heap_root_words_all() -> Vec<usize> {
    let mut out = heap_root_words_same_file();
    out.extend(super::super::scheduler::heap_root_words_scheduler());
    out.extend(super::super::sync::heap_root_words_sync());
    #[cfg(not(any(target_arch = "wasm32", reactor_stub)))]
    out.extend(super::super::futures::heap_root_words_futures());
    #[cfg(not(any(target_arch = "wasm32", reactor_stub)))]
    out.extend(super::super::error::heap_root_words_error());
    out.sort_unstable();
    out.dedup();
    out
}

pub(crate) fn any_box_marker(tag: u32) -> u64 {
    match tag {
        TAG_INT => ANY_BOX_INT,
        TAG_BOOL => ANY_BOX_BOOL,
        TAG_FLOAT => ANY_BOX_FLOAT,
        TAG_STR => ANY_BOX_STR,
        TAG_UINT => ANY_BOX_UINT,
        _ => 0,
    }
}

// The host allocator never returns an address in the null page, so a value
// below this bound is a scalar (map key, small Int), not a box or object.
pub(crate) const MIN_HEAP_ADDR: u64 = 0x1000;

pub(crate) fn any_box_addr(any: u64) -> Option<usize> {
    if any < MIN_HEAP_ADDR || any & ANY_BOX_MASK == 0 {
        return None;
    }
    if any_inline_tag(any).is_some() {
        // Readers that only read the payload word at addr+8 and dispatch on
        // the low marker bits (pretty printing) must keep working for inline
        // scalars, so decode into a thread-local box image and lend its
        // address. The image is borrowed scratch: the next inline decode on
        // this thread overwrites it, and it must never be freed or retained
        // through. Every retain/release entry point checks
        // `any_inline_tag` before consulting this function.
        let payload = any_inline_payload(any);
        return ANY_INLINE_BOX
            .try_with(|c| {
                let mut c = c.borrow_mut();
                c[0] = 1;
                c[1] = payload;
                c.as_ptr() as usize
            })
            .ok()
            .filter(|addr| *addr != 0);
    }
    let addr = (any & !ANY_BOX_MASK) as usize;
    if any_box_contains(addr) {
        Some(addr)
    } else {
        None
    }
}

pub(crate) fn box_count(addr: usize) -> &'static AtomicU64 {
    debug_assert_eq!(addr % 8, 0);
    unsafe { &*(addr as *const AtomicU64) }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_any_box(tag: u32, payload: u64) -> u64 {
    // Generated code re-boxes values that are already boxed (for example
    // when a nub-marked local is passed as an `Any` argument), so an
    // already-inline word passes through when its subtype matches the tag,
    // mirroring the heap-box passthrough below. A raw payload whose bits
    // form a canonical inline word (for Int: top bits 0b111 and low bits
    // 0b001, which covers in-range values 1 mod 8 such as -7) is therefore
    // decoded as the inline scalar it matches rather than encoded; raw
    // producers must not hand such bare words to this entry point expecting
    // them to be encoded as themselves.
    if any_inline_tag(payload) == Some(tag) {
        return payload;
    }
    if any_inline_tag(payload).is_none() && any_box_addr(payload).is_some() {
        unsafe { rnx_any_retain(payload) };
        return payload;
    }
    let marker = any_box_marker(tag);
    if marker == 0 {
        return payload;
    }
    if let Some(word) = any_inline_encode(tag, payload) {
        return word;
    }
    unsafe {
        let out = rnx_alloc_inner(ANY_BOX_SIZE, 8);
        if out.is_null() {
            return payload;
        }
        if marker == ANY_BOX_STR && payload != 0 && payload % 8 == 0 {
            rnx_retain(payload as *mut u8);
        }
        (out as *mut u64).write_unaligned(1);
        (out.add(8) as *mut u64).write_unaligned(payload);
        any_box_insert(out as usize);
        out as u64 | marker
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_any_unbox(any: u64) -> u64 {
    if any_inline_tag(any).is_some() {
        return any_inline_payload(any);
    }
    match any_box_addr(any) {
        Some(addr) => unsafe { ((addr as *const u8).add(8) as *const u64).read_unaligned() },
        None => any,
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_any_unbox_heap(any: u64) -> u64 {
    if any_inline_tag(any).is_some() {
        return any;
    }
    let payload = match any_box_addr(any) {
        Some(addr) if (any & ANY_BOX_MASK) as u32 == ANY_BOX_STR as u32 => unsafe {
            ((addr as *const u8).add(8) as *const u64).read_unaligned()
        },
        _ => any,
    };
    if payload != 0 && payload % 8 == 0 {
        retain_count(payload as *mut u8);
    }
    payload
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_any_release_box(any: u64) {
    if any_inline_tag(any).is_some() {
        return;
    }
    if let Some(addr) = any_box_addr(any) {
        if box_count(addr).fetch_sub(1, Ordering::Release) == 1 {
            std::sync::atomic::fence(Ordering::Acquire);
            unsafe {
                if any & ANY_BOX_MASK == ANY_BOX_STR {
                    let payload = ((addr as *const u8).add(8) as *const u64).read_unaligned();
                    if payload != 0 && payload % 8 == 0 {
                        rnx_release_str(payload as *mut u8);
                    }
                }
                any_box_remove(addr);
                rnx_free(addr as *mut u8, ANY_BOX_SIZE);
            }
        }
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_any_tag(any: u64) -> u64 {
    if let Some(tag) = any_inline_tag(any) {
        return tag as u64;
    }
    if any_box_addr(any).is_some() {
        match (any & ANY_BOX_MASK) as u32 {
            x if x == ANY_BOX_INT as u32 => TAG_INT as u64,
            x if x == ANY_BOX_BOOL as u32 => TAG_BOOL as u64,
            x if x == ANY_BOX_FLOAT as u32 => TAG_FLOAT as u64,
            x if x == ANY_BOX_UINT as u32 => TAG_UINT as u64,
            _ => TAG_STR as u64,
        }
    } else {
        TAG_PTR as u64
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_obj_class(ptr: *const u8) -> u64 {
    if ptr.is_null() {
        return 0;
    }
    if any_inline_tag(ptr as u64).is_some() {
        return 0;
    }
    if any_box_addr(ptr as u64).is_some() {
        return 0;
    }
    let addr = ptr as u64;
    if addr < MIN_HEAP_ADDR || addr >> 48 != 0 {
        return 0;
    }
    let word = unsafe { ((ptr.add(8)) as *const u64).read_unaligned() };
    if word & (1u64 << 63) != 0 {
        return 0;
    }
    word
}

static PENDING_ERROR: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
static PENDING_ERROR_HANDLE: std::sync::atomic::AtomicI64 = std::sync::atomic::AtomicI64::new(0);

thread_local! {
    static PENDING_FATAL: std::cell::Cell<Option<(String, u32, u32)>> = const { std::cell::Cell::new(None) };
    static LAST_FATAL_BACKTRACE: std::cell::RefCell<Option<String>> = const { std::cell::RefCell::new(None) };
}

pub fn set_pending_error(reason: &str, error: i64) {
    let ptr = alloc_str(reason) as u64;
    if ptr != 0 {
        PENDING_ERROR.store(ptr, std::sync::atomic::Ordering::SeqCst);
    }
    PENDING_ERROR_HANDLE.store(error, std::sync::atomic::Ordering::SeqCst);
}

pub fn resolve_error_handle(error: i64) -> i64 {
    #[cfg(not(any(target_arch = "wasm32", reactor_stub)))]
    {
        if error > 0 {
            error
        } else {
            super::super::error::last_error_handle()
        }
    }
    #[cfg(any(target_arch = "wasm32", reactor_stub))]
    {
        if error > 0 { error } else { 0 }
    }
}

#[cfg(any(debug_assertions, rnx_panic_backtrace))]
fn capture_fatal_backtrace() -> Option<String> {
    if !super::super::io::panic_backtrace_enabled() {
        return None;
    }
    use std::backtrace::{Backtrace, BacktraceStatus};
    let backtrace = Backtrace::capture();
    if !matches!(backtrace.status(), BacktraceStatus::Captured) {
        return None;
    }
    let text = backtrace.to_string();
    let lines: Vec<&str> = text.lines().take(32).collect();
    if lines.is_empty() {
        return None;
    }
    Some(lines.join("\n"))
}

#[cfg(not(any(debug_assertions, rnx_panic_backtrace)))]
fn capture_fatal_backtrace() -> Option<String> {
    None
}

#[inline]
pub(crate) fn error_is_object(w: u64) -> bool {
    w & 1 == 1
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_error_set(payload: u64) {
    PENDING_ERROR.store(payload, std::sync::atomic::Ordering::SeqCst);
    PENDING_ERROR_HANDLE.store(0, std::sync::atomic::Ordering::SeqCst);
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_error_take() -> u64 {
    PENDING_ERROR.swap(0, std::sync::atomic::Ordering::SeqCst)
}

#[cfg(not(any(target_arch = "wasm32", reactor_stub)))]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_async_reject(reason: *const u8, error: i64) -> i64 {
    let handle = resolve_error_handle(error);
    if !reason.is_null() {
        set_pending_error(&native_str(reason), handle);
    }
    1
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_fatal_span(msg: *const u8, start: u64, end: u64) {
    if msg.is_null() {
        return;
    }
    let text = native_str(msg);
    if super::super::export::export_depth() > 0 {
        super::super::export::export_trap(text);
    }
    PENDING_FATAL.with(|c| {
        let cur = c.take();
        match cur {
            Some(held) => c.set(Some(held)),
            None => {
                LAST_FATAL_BACKTRACE.with(|trace| {
                    if let Ok(mut held) = trace.try_borrow_mut()
                        && held.is_none()
                    {
                        *held = capture_fatal_backtrace();
                    }
                });
                c.set(Some((text, start as u32, end as u32)));
            }
        }
    });
}

pub fn take_fatal() -> Option<(String, u32, u32)> {
    PENDING_FATAL.with(|c| c.take())
}

pub fn take_fatal_trace() -> Option<String> {
    LAST_FATAL_BACKTRACE.with(|c| c.try_borrow_mut().ok().and_then(|mut held| held.take()))
}

pub fn fatal_trace() -> Option<String> {
    LAST_FATAL_BACKTRACE.with(|c| c.try_borrow().ok().and_then(|held| (*held).clone()))
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_report_fatal() -> i32 {
    match take_fatal() {
        None => 0,
        Some((msg, _, _)) => {
            eprintln!("fatal: {msg}");
            1
        }
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_error_class(w: u64) -> u64 {
    if !error_is_object(w) {
        return 0;
    }
    unsafe { rnx_obj_class((w ^ 1) as *const u8) }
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
pub unsafe extern "C" fn rnx_error_str(w: u64) -> *mut u8 {    if error_is_object(w) {
        let id = unsafe { rnx_obj_class((w ^ 1) as *const u8) };
        if id == 0 {
            return alloc_str("<object>");
        }
        static ERROR_NAMES: std::sync::LazyLock<std::sync::Mutex<std::collections::BTreeMap<u64, u64>>> =
            std::sync::LazyLock::new(|| std::sync::Mutex::new(std::collections::BTreeMap::new()));
        let mut names = ERROR_NAMES.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(p) = names.get(&id).copied() {
            return p as *mut u8;
        }
        let p = match type_name_get(id) {
            Some(name) => alloc_str(&name) as u64,
            None => alloc_str("<object>") as u64,
        };
        names.insert(id, p);
        return p as *mut u8;
    }
    if w == 0 {
        return alloc_str("");
    }
    w as *mut u8
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_error_release(w: u64) {
    if w == 0 {
        return;
    }
    if error_is_object(w) {
        unsafe { rnx_any_release(w ^ 1) };
    } else {
        unsafe { rnx_release_str(w as *mut u8) };
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_report_uncaught(w: u64) -> i32 {
    if w == 0 {
        return 0;
    }
    let msg = if error_is_object(w) {
        let id = unsafe { rnx_obj_class((w ^ 1) as *const u8) };
        if id == 0 {
            "<object>".to_string()
        } else {
            type_name_get(id).map(|name| name.to_string()).unwrap_or_else(|| "<object>".to_string())
        }
    } else {
        String::from_utf8_lossy(str_bytes(w as *const u8)).into_owned()
    };
    eprintln!("Uncaught exception: {msg}");
    #[cfg(not(any(target_arch = "wasm32", reactor_stub)))]
    {
        let handle = PENDING_ERROR_HANDLE.swap(0, std::sync::atomic::Ordering::SeqCst);
        if handle > 0 {
            let native = super::super::error::error_native_trace_text(handle);
            if !native.is_empty() {
                eprint!("{native}");
            }
            super::super::error::rnx_error_record_release(handle);
        }
    }
    if !error_is_object(w) {
        unsafe { rnx_release_str(w as *mut u8) };
    }
    1
}

pub fn take_uncaught_message() -> Option<String> {
    let w = PENDING_ERROR.swap(0, std::sync::atomic::Ordering::SeqCst);
    if w == 0 {
        return None;
    }
    let msg = if error_is_object(w) {
        let id = unsafe { rnx_obj_class((w ^ 1) as *const u8) };
        if id == 0 {
            "<object>".to_string()
        } else {
            type_name_get(id).map(|name| name.to_string()).unwrap_or_else(|| "<object>".to_string())
        }
    } else {
        String::from_utf8_lossy(str_bytes(w as *const u8)).into_owned()
    };
    if !error_is_object(w) {
        unsafe { rnx_release_str(w as *mut u8) };
    }
    Some(msg)
}

const TYPE_NAME_SHARDS: usize = 16;

fn type_name_shard_idx(idx: u64) -> usize {
    ((idx.wrapping_mul(0x9E37_79B9_7F4A_7C15)) >> 60) as usize
}

pub(crate) static TYPE_NAMES: std::sync::LazyLock<Vec<std::sync::RwLock<IntHashMap<u64, Arc<str>>>>> =
    std::sync::LazyLock::new(|| {
        (0..TYPE_NAME_SHARDS)
            .map(|_| std::sync::RwLock::new(IntHashMap::default()))
            .collect()
    });

fn type_name_shard(idx: u64) -> &'static std::sync::RwLock<IntHashMap<u64, Arc<str>>> {
    &TYPE_NAMES[type_name_shard_idx(idx)]
}

pub(crate) fn type_name_get(idx: u64) -> Option<Arc<str>> {
    type_name_shard(idx)
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .get(&idx)
        .cloned()
}

pub(crate) fn type_name_try_get(idx: u64) -> Option<Arc<str>> {
    type_name_shard(idx).read().ok()?.get(&idx).cloned()
}

pub(crate) fn type_name_insert(idx: u64, name: &str) {
    if type_name_shard(idx)
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .contains_key(&idx)
    {
        return;
    }
    type_name_shard(idx)
        .write()
        .unwrap_or_else(|e| e.into_inner())
        .entry(idx)
        .or_insert_with(|| Arc::<str>::from(name));
}

thread_local! {
    static TYPE_NOTE_CACHE: [std::cell::Cell<u64>; 128] =
        const { [const { std::cell::Cell::new(u64::MAX) }; 128] };
}

fn type_note_cached(idx: u64) -> bool {
    TYPE_NOTE_CACHE.with(|c| c[(idx as usize) & 127].get() == idx)
}

fn type_note_remember(idx: u64) {
    TYPE_NOTE_CACHE.with(|c| c[(idx as usize) & 127].set(idx));
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_note_type(idx: u64, name: *const u8) {
    if name.is_null() {
        return;
    }
    if type_note_cached(idx) {
        return;
    }
    if type_name_get(idx).is_some() {
        type_note_remember(idx);
        return;
    }
    let text = native_str(name);
    type_name_insert(idx, &text);
    type_note_remember(idx);
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_type_name(idx: u64) -> *mut u8 {
    match type_name_get(idx) {
        Some(name) => alloc_str(&name),
        None => alloc_str("Unknown"),
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_typeof_any(val: u64) -> *mut u8 {
    unsafe {
        let tag = rnx_any_tag(val);
        if tag == TAG_INT as u64 {
            return alloc_str("Int");
        }
        if tag == TAG_UINT as u64 {
            return alloc_str("UInt");
        }
        if tag == TAG_BOOL as u64 {
            return alloc_str("Bool");
        }
        if tag == TAG_FLOAT as u64 {
            return alloc_str("Float");
        }
        if tag == TAG_STR as u64 {
            return alloc_str("String");
        }
        let idx = rnx_obj_class(val as *const u8);
        if idx == 0 {
            return alloc_str("Unknown");
        }
        rnx_type_name(idx)
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_any_retain(any: u64) {
    if any < MIN_HEAP_ADDR || any & ANY_BOX_MASK == 0 {
        if heap_tracked(any).is_some() {
            retain_count(any as *mut u8);
        }
        return;
    }
    if any_inline_tag(any).is_some() {
        return;
    }
    if let Some(addr) = any_box_addr(any) {
        box_count(addr).fetch_add(1, Ordering::Relaxed);
        return;
    }
    if heap_tracked(any).is_some() {
        retain_count(any as *mut u8);
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_any_release(any: u64) {
    if any >= MIN_HEAP_ADDR && any & ANY_BOX_MASK == 0 {
        let info = match heap_tracked(any) {
            Some(t) => t,
            None => return,
        };
        let ptr = any as *mut u8;
        if !release_count(ptr) {
            return;
        }
        heap_untrack(ptr);
        heap_destroy(ptr, &info);
        return;
    }
    if any_inline_tag(any).is_some() {
        return;
    }
    if let Some(addr) = any_box_addr(any) {
        if box_count(addr).fetch_sub(1, Ordering::Release) == 1 {
            std::sync::atomic::fence(Ordering::Acquire);
            unsafe {
                if any & ANY_BOX_MASK == ANY_BOX_STR {
                    let payload = ((addr as *const u8).add(8) as *const u64).read_unaligned();
                    if payload != 0 && payload % 8 == 0 {
                        rnx_release_str(payload as *mut u8);
                    }
                }
                any_box_remove(addr);
                rnx_free(addr as *mut u8, ANY_BOX_SIZE);
            }
        }
        return;
    }
    let info = match heap_tracked(any) {
        Some(t) => t,
        None => return,
    };
    let ptr = any as *mut u8;
    if !release_count(ptr) {
        return;
    }
    heap_untrack(ptr);
    heap_destroy(ptr, &info);
}

pub(crate) fn any_box_tag(any: u64) -> Option<u32> {
    if let Some(tag) = any_inline_tag(any) {
        return Some(tag);
    }
    if any_box_addr(any).is_none() {
        return None;
    }
    match any & ANY_BOX_MASK {
        ANY_BOX_INT => Some(TAG_INT),
        ANY_BOX_BOOL => Some(TAG_BOOL),
        ANY_BOX_FLOAT => Some(TAG_FLOAT),
        ANY_BOX_STR => Some(TAG_STR),
        ANY_BOX_UINT => Some(TAG_UINT),
        _ => None,
    }
}

pub(crate) static CLOSURE_CODE: std::sync::LazyLock<std::sync::Mutex<std::collections::BTreeMap<u64, usize>>> =
    std::sync::LazyLock::new(|| std::sync::Mutex::new(std::collections::BTreeMap::new()));

// Epoch residency. A JIT backend frees the memory holding its compiled
// code when the module handle drops, but a worker it detached may still be
// executing that code: `Thread.spawn` returns as soon as the OS thread
// exists, so the entry function can return and drop the handle while a
// worker is still unwinding through the module. Freeing the module then
// unmaps the code the worker is running, which is the SIGSEGV.
//
// Every in-process compile claims an epoch and records the address range
// its code occupies. Running code from an epoch means holding one
// residency token for it:
//
//   * `Jit::call` takes a token on entry and drops it on return.
//   * Every spawn that can run module code later (thread spawn, pool
//     submit) takes the child's token *before* the thread exists, on the
//     spawning thread, and hands it to the child.
//
// Taking the child's token on the spawning side is what makes the count
// trustworthy: a token can only be minted by a thread that is itself
// running the module, so a count of zero proves no worker exists or can
// appear. The backend's `Drop` then blocks until the count reaches zero
// before releasing the code.
//
// Tokens are per epoch, so retiring one module never waits on another's
// workers. Ahead-of-time modules use epoch 0, run in their own process,
// and are never freed, so they record no range and take no tokens.
pub(crate) struct JitEpoch {
    live: std::sync::Mutex<usize>,
    drained: std::sync::Condvar,
}

impl JitEpoch {
    fn new() -> JitEpoch {
        JitEpoch { live: std::sync::Mutex::new(0), drained: std::sync::Condvar::new() }
    }

    fn enter(&self) {
        *self.live.lock().unwrap_or_else(|e| e.into_inner()) += 1;
    }

    fn leave(&self) {
        let mut live = self.live.lock().unwrap_or_else(|e| e.into_inner());
        *live -= 1;
        if *live == 0 {
            self.drained.notify_all();
        }
    }

    fn drain(&self) {
        let mut live = self.live.lock().unwrap_or_else(|e| e.into_inner());
        while *live > 0 {
            live = self.drained.wait(live).unwrap_or_else(|e| e.into_inner());
        }
    }
}

static JIT_EPOCH_SPAN: std::sync::LazyLock<std::sync::Mutex<std::vec::Vec<(usize, usize, u64)>>> =
    std::sync::LazyLock::new(|| std::sync::Mutex::new(std::vec::Vec::new()));

// Bumped with SeqCst ordering while holding JIT_EPOCH_SPAN, before every
// span mutation in register and retire. A TLS entry stamped with an older
// generation can therefore never be served after a mutation: the stamp
// load and the bump are totally ordered, and the entry is filled only
// from a locked lookup that either serialized before the bump (stamp is
// stale) or after the mutation completed (entry matches the new state).
static JIT_SPAN_GEN: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);

thread_local! {
    static JIT_SPAN_CACHE: std::cell::Cell<(usize, usize, u64, u64)> =
        const { std::cell::Cell::new((0, 0, 0, 0)) };
}

const JIT_EPOCH_SHARDS: usize = 16;

static JIT_EPOCHS: std::sync::LazyLock<
    Vec<std::sync::Mutex<std::collections::BTreeMap<u64, std::sync::Arc<JitEpoch>>>>,
> = std::sync::LazyLock::new(|| {
    (0..JIT_EPOCH_SHARDS)
        .map(|_| std::sync::Mutex::new(std::collections::BTreeMap::new()))
        .collect()
});

fn jit_epoch_shard(epoch: u64) -> &'static std::sync::Mutex<std::collections::BTreeMap<u64, std::sync::Arc<JitEpoch>>> {
    &JIT_EPOCHS[(epoch as usize) & (JIT_EPOCH_SHARDS - 1)]
}

/// The epoch this thread last claimed, i.e. the module currently being
/// compiled. JIT backends read it to tag what they finalize.
pub fn current_closure_epoch() -> u64 {
    CLOSURE_TAG_EPOCH.get() & CLOSURE_FID_MASK
}

/// Record the address range of the code just finalized for `epoch`. The
/// spawn paths receive bare function pointers, so the range is what lets
/// them attribute a pointer back to the module that owns it. A hot JIT
/// compiles more functions into the same epoch later, so a repeated call
/// widens the span rather than adding a second one.
pub fn rnx_jit_module_register(epoch: u64, lo: usize, hi: usize) {
    if epoch == 0 || hi < lo {
        return;
    }
    let mut spans = JIT_EPOCH_SPAN.lock().unwrap_or_else(|e| e.into_inner());
    JIT_SPAN_GEN.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    match spans.iter_mut().find(|(_, _, e)| *e == epoch) {
        Some(span) => {
            span.0 = span.0.min(lo);
            span.1 = span.1.max(hi);
        }
        None => spans.push((lo, hi, epoch)),
    }
}

fn jit_epoch_of_addr(addr: usize) -> Option<u64> {
    if addr == 0 {
        return None;
    }
    let generation = JIT_SPAN_GEN.load(std::sync::atomic::Ordering::SeqCst);
    let (lo, hi, epoch, cached_gen) = JIT_SPAN_CACHE.get();
    if cached_gen == generation && epoch != 0 && addr >= lo && addr <= hi {
        return Some(epoch);
    }
    let found = JIT_EPOCH_SPAN
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .iter()
        .find(|(lo, hi, _)| addr >= *lo && addr <= *hi)
        .copied();
    if let Some((lo, hi, epoch)) = found {
        JIT_SPAN_CACHE.set((lo, hi, epoch, generation));
    }
    found.map(|(_, _, epoch)| epoch)
}

fn jit_epoch_cell(epoch: u64) -> std::sync::Arc<JitEpoch> {
    jit_epoch_shard(epoch)
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .entry(epoch)
        .or_insert_with(|| std::sync::Arc::new(JitEpoch::new()))
        .clone()
}

pub(crate) fn jit_epoch_of_tag(tag: u64) -> Option<u64> {
    let epoch = tag >> 32;
    if epoch == 0 { None } else { Some(epoch) }
}

/// Residency token for one epoch, held while a thread runs code from it.
pub struct JitResidency {
    cell: Option<std::sync::Arc<JitEpoch>>,
}

impl JitResidency {
    pub fn enter(epoch: u64) -> JitResidency {
        if epoch == 0 {
            return JitResidency { cell: None };
        }
        let cell = jit_epoch_cell(epoch);
        cell.enter();
        JitResidency { cell: Some(cell) }
    }

    /// Token for a closure tag, which carries its epoch in the high bits.
    pub(crate) fn enter_tag(tag: u64) -> JitResidency {
        Self::enter(jit_epoch_of_tag(tag).unwrap_or(0))
    }

    /// Token for a bare code pointer handed to a spawn call.
    pub fn enter_addr(addr: usize) -> JitResidency {
        Self::enter(jit_epoch_of_addr(addr).unwrap_or(0))
    }

    /// Inert token for work that runs in the interpreter rather than in
    /// JIT'd code, so no module can be freed underneath it.
    pub(crate) fn interp() -> JitResidency {
        JitResidency { cell: None }
    }
}

impl Drop for JitResidency {
    fn drop(&mut self) {
        if let Some(cell) = &self.cell {
            cell.leave();
        }
    }
}

/// Backend teardown: block until every thread that could be running this
/// module's code has left, then forget the range. Called from the
/// backend's `Drop`, before the code memory is released.
pub fn rnx_jit_module_retire(epoch: u64) {
    if epoch == 0 {
        return;
    }
    jit_epoch_cell(epoch).drain();
    {
        let mut spans = JIT_EPOCH_SPAN.lock().unwrap_or_else(|e| e.into_inner());
        JIT_SPAN_GEN.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        spans.retain(|(_, _, e)| *e != epoch);
    }
    jit_epoch_shard(epoch).lock().unwrap_or_else(|e| e.into_inner()).remove(&epoch);
}

// Closure dispatch tags. JIT backends compile many modules in one
// process (tests, REPL, hosts), and every module numbers its closures
// from zero, so a bare function index is not a unique key. Each in-process
// JIT compile claims a fresh epoch; boxes and registry entries carry
// `(epoch << 32) | fid`, which can never collide across modules.
// Epoch 0 means "plain fid" and is used for ahead-of-time objects, which
// are self-consistent single-module processes and must stay byte
// deterministic across builds. Entries are never removed: a stale entry
// is inert because its tag can never be re-minted. Keeping the entry
// after the module is dropped is sound because residency (above) keeps
// the code it points at mapped until every worker has left.

pub const CLOSURE_FID_MASK: u64 = 0xFFFF_FFFF;

pub(crate) static CLOSURE_EPOCH_NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);

thread_local! {
    static CLOSURE_TAG_EPOCH: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

pub fn rnx_claim_closure_epoch() -> u64 {
    let mut e = CLOSURE_EPOCH_NEXT.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    if e == 0 || e > CLOSURE_FID_MASK {
        e = CLOSURE_EPOCH_NEXT.fetch_add(1, std::sync::atomic::Ordering::SeqCst) & CLOSURE_FID_MASK;
        if e == 0 {
            e = 1;
        }
    }
    e
}

pub fn rnx_set_closure_epoch(epoch: u64) {
    CLOSURE_TAG_EPOCH.set(epoch);
}

pub fn rnx_closure_tag(fid: u64) -> u64 {
    let e = CLOSURE_TAG_EPOCH.get() & CLOSURE_FID_MASK;
    if e == 0 {
        return fid;
    }
    (e << 32) | (fid & CLOSURE_FID_MASK)
}

#[unsafe(no_mangle)]
pub fn rnx_closure_register(fid: u64, addr: usize) {
    CLOSURE_CODE.lock().unwrap_or_else(|e| e.into_inner()).insert(fid, addr);
}

// Registration epoch, distinct from the residency/JitEpoch tokens above. Bumped
// only when an unregister actually removes a global entry, so every thread's
// code cache is invalidated lazily on its next lookup (epoch mismatch -> clear +
// refill). This makes retire-then-rebind dispatch the fresh address instead of
// the stale cached one; see rnx_closure_unregister.
static CLOSURE_REG_EPOCH: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_closure_unregister(fid: u64) {
    let removed = CLOSURE_CODE.lock().unwrap_or_else(|e| e.into_inner()).remove(&fid);
    if removed.is_some() {
        CLOSURE_REG_EPOCH.fetch_add(1, std::sync::atomic::Ordering::Release);
    }
}

std::thread_local! {
    static CLOSURE_CODE_CACHE: std::cell::RefCell<(u64, std::collections::BTreeMap<u64, usize>)> =
        const { std::cell::RefCell::new((0, std::collections::BTreeMap::new())) };
}

pub(crate) fn closure_code(fid: u64) -> Option<usize> {
    let cur = CLOSURE_REG_EPOCH.load(std::sync::atomic::Ordering::Acquire);
    let hit = CLOSURE_CODE_CACHE.with(|c| {
        let cell = c.borrow();
        if cell.0 == cur {
            cell.1.get(&fid).copied()
        } else {
            None
        }
    });
    if let Some(code) = hit {
        return Some(code);
    }
    let code = CLOSURE_CODE.lock().unwrap_or_else(|e| e.into_inner()).get(&fid).copied();
    CLOSURE_CODE_CACHE.with(|c| {
        let mut cell = c.borrow_mut();
        if cell.0 != cur || cell.1.len() >= 1024 {
            cell.0 = cur;
            cell.1.clear();
        }
        if let Some(code) = code {
            cell.1.insert(fid, code);
        }
    });
    code
}

pub(crate) fn closure_args(box_ptr: *const u8) -> Option<(u64, [u64; 8], usize)> {
    if box_ptr.is_null() {
        return None;
    }
    unsafe {
        let fid = (box_ptr.add(8) as *const u64).read_unaligned();
        let ncaps = (box_ptr.add(16) as *const u64).read_unaligned() as usize;
        if ncaps > 8 {
            return None;
        }
        let mut caps = [0u64; 8];
        for i in 0..ncaps {
            let base = box_ptr.add(CLOSURE_CAPTURE_BASE).add(i.wrapping_mul(16));
            let tag = (base as *const u64).read_unaligned() as u32;
            let mut val = (base.add(8) as *const u64).read_unaligned();
            if tag == TAG_GENREF {
                val = genref_get_borrowed(val) as u64;
            }
            caps[i] = val;
        }
        Some((fid, caps, ncaps))
    }
}

pub(crate) fn closure_call(code: usize, caps: &[u64]) -> u64 {
    unsafe {
        match caps.len() {
            0 => {
                let f: unsafe extern "C" fn() -> u64 = std::mem::transmute(code);
                f()
            }
            1 => {
                let f: unsafe extern "C" fn(u64) -> u64 = std::mem::transmute(code);
                f(caps[0])
            }
            2 => {
                let f: unsafe extern "C" fn(u64, u64) -> u64 = std::mem::transmute(code);
                f(caps[0], caps[1])
            }
            3 => {
                let f: unsafe extern "C" fn(u64, u64, u64) -> u64 = std::mem::transmute(code);
                f(caps[0], caps[1], caps[2])
            }
            4 => {
                let f: unsafe extern "C" fn(u64, u64, u64, u64) -> u64 = std::mem::transmute(code);
                f(caps[0], caps[1], caps[2], caps[3])
            }
            5 => {
                let f: unsafe extern "C" fn(u64, u64, u64, u64, u64) -> u64 =
                    std::mem::transmute(code);
                f(caps[0], caps[1], caps[2], caps[3], caps[4])
            }
            6 => {
                let f: unsafe extern "C" fn(u64, u64, u64, u64, u64, u64) -> u64 =
                    std::mem::transmute(code);
                f(caps[0], caps[1], caps[2], caps[3], caps[4], caps[5])
            }
            7 => {
                #[allow(clippy::too_many_arguments)]
                let f: unsafe extern "C" fn(u64, u64, u64, u64, u64, u64, u64) -> u64 =
                    std::mem::transmute(code);
                f(caps[0], caps[1], caps[2], caps[3], caps[4], caps[5], caps[6])
            }
            _ => {
                #[allow(clippy::too_many_arguments)]
                let f: unsafe extern "C" fn(u64, u64, u64, u64, u64, u64, u64, u64) -> u64 =
                    std::mem::transmute(code);
                f(caps[0], caps[1], caps[2], caps[3], caps[4], caps[5], caps[6], caps[7])
            }
        }
    }
}

// SNI servername trampoline (Part 17). OpenSSL invokes this during SSL_accept
// when the client offered a server_name extension. arg carries the rnx closure
// fid packed as a pointer-sized word (installed via SSL_CTX_ctrl ctx 54, the
// SSL_CTX_set_tlsext_servername_arg macro); the shim resolves it through the
// closure registry and dispatches the handler with (ssl, alert, servername)
// delivered in GP registers by closure_call. The servername is read here via
// SSL_get_servername (TLSEXT_NAMETYPE_host_name = 0) through the same foreign
// resolver the pocket's `from native "ssl"` decls use, so the handler never
// needs the libssl symbol itself. The handler's return word is clamped to a
// valid SSL_TLSEXT_ERR code (tls1.h: OK 0, ALERT_WARNING 1, ALERT_FATAL 2,
// NOACK 3); an unregistered or retired fid, or a return outside that set,
// yields NOACK so the handshake proceeds without SNI selection instead of
// crashing inside accept. Reentrancy: closure_code holds the registry mutex
// only for the map read and closure_call holds no lock during the invoke, so
// a handler that re-enters the registry cannot deadlock; the callback runs on
// the thread calling SSL_accept.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn __rnx_tls_sni_cb(ssl: *mut u8, alert: *mut i32, arg: *mut u8) -> i32 {
    let fid = arg as u64;
    let code = match closure_code(fid) {
        Some(c) => c,
        None => return 3,
    };
    let mut name: u64 = 0;
    if let Some(p) = resolve_foreign("ssl", "SSL_get_servername") {
        let f: unsafe extern "C" fn(*mut u8, i32) -> *mut u8 = std::mem::transmute(p);
        name = f(ssl, 0) as u64;
    }
    let caps = [ssl as u64, alert as u64, name];
    let ret = closure_call(code, &caps);
    let clamped = ret as u32;
    if clamped <= 3 {
        clamped as i32
    } else {
        3
    }
}

// Address of the SNI trampoline, for the pocket to install as the CTX
// servername callback (SSL_CTX_callback_ctrl ctx 53; the header macro
// SSL_CTX_set_tlsext_servername_callback casts the cb to void (*)(void)).
#[unsafe(no_mangle)]
pub unsafe extern "C" fn __rnx_tls_sni_cb_addr() -> u64 {
    __rnx_tls_sni_cb as *const () as u64
}

#[cfg(test)]
mod sni_cb_tests {
    use super::*;

    unsafe extern "C" fn ok_handler(_ssl: u64, _alert: u64, _name: u64) -> u64 {
        0
    }

    unsafe extern "C" fn fatal_handler(_ssl: u64, _alert: u64, _name: u64) -> u64 {
        2
    }

    unsafe extern "C" fn garbage_handler(_ssl: u64, _alert: u64, _name: u64) -> u64 {
        0x1234
    }

    #[test]
    fn sni_cb_unregistered_fid_returns_noack() {
        // A zeroed 16 KiB buffer stands in for the SSL object: the shim reads
        // the servername through SSL_get_servername, which answers NULL on a
        // zeroed struct, and the unregistered fid path returns NOACK before any
        // dispatch.
        let ssl: &'static mut [u8] = vec![0u8; 16384].leak();
        let alert: &'static mut [i32] = vec![0i32; 4].leak();
        unsafe {
            assert_eq!(__rnx_tls_sni_cb(ssl.as_mut_ptr(), alert.as_mut_ptr(), 987654 as *mut u8), 3);
        }
    }

    #[test]
    fn sni_cb_dispatches_and_clamps() {
        rnx_closure_register(7101, ok_handler as *const () as usize);
        rnx_closure_register(7102, fatal_handler as *const () as usize);
        rnx_closure_register(7103, garbage_handler as *const () as usize);
        let ssl: &'static mut [u8] = vec![0u8; 16384].leak();
        let alert: &'static mut [i32] = vec![0i32; 4].leak();
        unsafe {
            assert_eq!(__rnx_tls_sni_cb(ssl.as_mut_ptr(), alert.as_mut_ptr(), 7101 as *mut u8), 0);
            assert_eq!(__rnx_tls_sni_cb(ssl.as_mut_ptr(), alert.as_mut_ptr(), 7102 as *mut u8), 2);
            assert_eq!(__rnx_tls_sni_cb(ssl.as_mut_ptr(), alert.as_mut_ptr(), 7103 as *mut u8), 3);
        }
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_closure_invoke0(box_ptr: *mut u8) -> u64 {
    if closure_decay_dead(box_ptr) {
        return 0;
    }
    match closure_args(box_ptr) {
        Some((fid, caps, ncaps)) => match closure_code(fid) {
            Some(code) => closure_call(code, &caps[..ncaps]),
            None => unsafe {
                rnx_panic(b"unknown closure\0".as_ptr(), "unknown closure".len());
            }
        },
        None => unsafe {
            rnx_panic(b"bad closure\0".as_ptr(), "bad closure".len());
        }
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_closure_invoke1(box_ptr: *mut u8, arg: u64) -> u64 {
    if closure_decay_dead(box_ptr) {
        return 0;
    }
    match closure_args(box_ptr) {
        Some((fid, caps, ncaps)) => match closure_code(fid) {
            Some(code) => {
                let mut full = [0u64; 8];
                full[0] = arg;
                full[1..=ncaps].copy_from_slice(&caps[..ncaps]);
                closure_call(code, &full[..ncaps + 1])
            }
            None => unsafe {
                rnx_panic(b"unknown closure\0".as_ptr(), "unknown closure".len());
            }
        },
        None => unsafe {
            rnx_panic(b"bad closure\0".as_ptr(), "bad closure".len());
        }
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_closure_invoke_many(box_ptr: *mut u8, argv: *const u64, argc: usize) -> u64 {
    if closure_decay_dead(box_ptr) {
        return 0;
    }
    match closure_args(box_ptr) {
        Some((fid, caps, ncaps)) => match closure_code(fid) {
            Some(code) => {
                if ncaps + argc > 8 {
                    unsafe {
                        rnx_panic(
                            b"callback has too many arguments and captures\0".as_ptr(),
                            "callback has too many arguments and captures".len(),
                        )
                    };
                }
                let mut full = [0u64; 8];
                if argc > 0 {
                    if argv.is_null() {
                        unsafe { rnx_panic(b"callback argument pointer is null\0".as_ptr(), "callback argument pointer is null".len()) };
                    }
                    unsafe {
                        full[..argc].copy_from_slice(std::slice::from_raw_parts(argv, argc))
                    };
                }
                full[argc..argc + ncaps].copy_from_slice(&caps[..ncaps]);
                closure_call(code, &full[..argc + ncaps])
            }
            None => unsafe {
                rnx_panic(b"unknown closure\0".as_ptr(), "unknown closure".len());
            }
        },
        None => unsafe {
            rnx_panic(b"bad closure\0".as_ptr(), "bad closure".len());
        }
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_closure_new(fid: u64, ncaps: usize) -> *mut u8 {
    let size = 32usize.wrapping_add(ncaps.wrapping_mul(48));
    unsafe {
        let out = rnx_alloc(size, 8);
        if out.is_null() {
            return out;
        }
        std::ptr::write_bytes(out, 0, size);
        let id = NEXT_CLOSURE_ID.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let id = if id == 0 {
            NEXT_CLOSURE_ID.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        } else {
            id
        };
        (out as *mut u32).write_unaligned(1);
        (out.add(8) as *mut u64).write_unaligned(fid);
        (out.add(16) as *mut u64).write_unaligned(ncaps as u64);
        (out.add(24).add(ncaps.wrapping_mul(48)) as *mut u64).write_unaligned(id);
        out
    }
}

pub(crate) static NEXT_CLOSURE_ID: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);

pub(crate) fn closure_box_ncaps(b: *const u8) -> usize {
    if b.is_null() {
        return 0;
    }
    unsafe { (b.add(16) as *const u64).read_unaligned() as usize }
}

pub(crate) fn closure_box_id(b: *const u8) -> u64 {
    if b.is_null() {
        return 0;
    }
    unsafe {
        (b.add(24).add(closure_box_ncaps(b).wrapping_mul(48)) as *const u64).read_unaligned()
    }
}

pub(crate) fn closure_desc_at(b: *mut u8, idx: usize, ncaps: usize) -> *mut u64 {
    unsafe { b.add(24).add(ncaps.wrapping_mul(16)).add(idx.wrapping_mul(32)) as *mut u64 }
}

pub(crate) fn closure_box_size(ncaps: usize) -> usize {
    32usize.wrapping_add(ncaps.wrapping_mul(48))
}

pub(crate) fn closure_decay_dead(b: *const u8) -> bool {
    if b.is_null() {
        return false;
    }
    unsafe {
        let ncaps = (b.add(16) as *const u64).read_unaligned() as usize;
        if ncaps == 0 {
            return false;
        }
        let base = b
            .add(CLOSURE_CAPTURE_BASE)
            .add((ncaps - 1).wrapping_mul(16));
        if (base as *const u64).read_unaligned() as u32 != TAG_GENREF {
            return false;
        }
        let packed = (base.add(8) as *const u64).read_unaligned();
        genref_get_borrowed(packed).is_null()
    }
}

pub(crate) const CLOSURE_CAPTURE_BASE: usize = 24;

#[derive(Clone, Copy)]
struct CaptureDesc {
    size: usize,
    dtor: usize,
    elem_size: usize,
    elem_dtor: usize,
}

pub(crate) fn capture_desc_fn(addr: usize) -> Option<unsafe extern "C" fn(*mut u8)> {
    if addr == 0 {
        None
    } else {
        Some(unsafe { std::mem::transmute(addr) })
    }
}

fn release_capture(tag: u32, val: *mut u8, d: &CaptureDesc) {
    if val.is_null() {
        return;
    }
    unsafe {
        if tag == TAG_OBJ {
            rnx_release(val, d.size, capture_desc_fn(d.dtor));
        } else if tag == TAG_ARRAY {
            rnx_release_array(val, d.elem_size, capture_desc_fn(d.elem_dtor));
        } else if tag == TAG_CLOSURE {
            rnx_closure_release(val);
        }
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_closure_set(
    b: *mut u8,
    idx: usize,
    tag: u64,
    val: u64,
    size: usize,
    dtor: usize,
    elem_size: usize,
    elem_dtor: usize,
) {
    if b.is_null() {
        return;
    }
    unsafe {
        let base = b.add(CLOSURE_CAPTURE_BASE).add(idx.wrapping_mul(16));
        let old_tag = (base as *const u64).read_unaligned() as u32;
        if old_tag == TAG_CLOSURE {
            rnx_closure_release((base.add(8) as *const u64).read_unaligned() as *mut u8);
        }
        if old_tag == TAG_OBJ || old_tag == TAG_ARRAY {
            let old_val = (base.add(8) as *const u64).read_unaligned() as *mut u8;
            let ncaps = closure_box_ncaps(b);
            let dbase = closure_desc_at(b, idx, ncaps);
            let old = CaptureDesc {
                size: dbase.read_unaligned() as usize,
                dtor: dbase.add(1).read_unaligned() as usize,
                elem_size: dbase.add(2).read_unaligned() as usize,
                elem_dtor: dbase.add(3).read_unaligned() as usize,
            };
            release_capture(old_tag, old_val, &old);
        }
        (base as *mut u64).write_unaligned(tag);
        (base.add(8) as *mut u64).write_unaligned(val);
        if tag as u32 == TAG_OBJ || tag as u32 == TAG_ARRAY {
            let ncaps = closure_box_ncaps(b);
            let dbase = closure_desc_at(b, idx, ncaps);
            dbase.write_unaligned(size as u64);
            dbase.add(1).write_unaligned(dtor as u64);
            dbase.add(2).write_unaligned(elem_size as u64);
            dbase.add(3).write_unaligned(elem_dtor as u64);
        }
    }
}

unsafe extern "C" fn rnx_closure_dtor(b: *mut u8) {
    unsafe {
        let ncaps = (b.add(16) as *const u64).read_unaligned() as usize;
        for i in 0..ncaps {
            let base = b.add(CLOSURE_CAPTURE_BASE).add(i.wrapping_mul(16));
            let tag = (base as *const u64).read_unaligned() as u32;
            let val = (base.add(8) as *const u64).read_unaligned() as *mut u8;
            if tag == TAG_STR {
                rnx_release_str(val);
            } else if tag == TAG_CLOSURE {
                rnx_closure_release(val);
            } else if tag == TAG_OBJ || tag == TAG_ARRAY {
                rnx_any_release(val as u64);
            }
        }
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_closure_release(b: *mut u8) {
    if b.is_null() {
        return;
    }
    unsafe {
        let ncaps = (b.add(16) as *const u64).read_unaligned() as usize;
        rnx_release(b, closure_box_size(ncaps), Some(rnx_closure_dtor));
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_array_get(arr: *const u8, index: usize, elem_size: usize) -> u64 {
    unsafe {
        if arr.is_null() || index >= arr_len(arr) {
            rnx_panic(b"index out of bounds\0".as_ptr(), "index out of bounds".len());
        }
        let slot = arr_data(arr).add(index.wrapping_mul(elem_size));
        if elem_size == 8 {
            (slot as *const u64).read_unaligned()
        } else {
            let mut out: u64 = 0;
            std::ptr::copy_nonoverlapping(
                slot,
                &mut out as *mut u64 as *mut u8,
                elem_size.min(8),
            );
            out
        }
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_array_set(arr: *mut u8, index: usize, elem_val: u64, elem_size: usize) {
    unsafe {
        if arr.is_null() || index >= arr_len(arr) {
            rnx_panic(b"index out of bounds\0".as_ptr(), "index out of bounds".len());
        }
        let slot = arr_data(arr).add(index.wrapping_mul(elem_size));
        if elem_size == 8 {
            (slot as *mut u64).write_unaligned(elem_val);
        } else {
            std::ptr::copy_nonoverlapping(
                &elem_val as *const u64 as *const u8,
                slot,
                elem_size.min(8),
            );
        }
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_array_get_unchecked(arr: *const u8, index: usize, elem_size: usize) -> u64 {
    unsafe {
        let slot = arr_data(arr).add(index.wrapping_mul(elem_size));
        if elem_size == 8 {
            (slot as *const u64).read_unaligned()
        } else {
            let mut out: u64 = 0;
            std::ptr::copy_nonoverlapping(
                slot,
                &mut out as *mut u64 as *mut u8,
                elem_size.min(8),
            );
            out
        }
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_array_set_unchecked(
    arr: *mut u8,
    index: usize,
    elem_val: u64,
    elem_size: usize,
) {
    unsafe {
        let slot = arr_data(arr).add(index.wrapping_mul(elem_size));
        if elem_size == 8 {
            (slot as *mut u64).write_unaligned(elem_val);
        } else {
            std::ptr::copy_nonoverlapping(
                &elem_val as *const u64 as *const u8,
                slot,
                elem_size.min(8),
            );
        }
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_array_sync_from_any(
    dst: *mut u8,
    src: *const u8,
    tag: i64,
    elem_size: usize,
) {
    if dst.is_null() || src.is_null() || elem_size == 0 {
        return;
    }
    let is_str = tag == TAG_STR as i64;
    let narrow = |raw: u64| -> u64 {
        if tag == TAG_FLOAT as i64 && elem_size == 4 {
            (f64::from_bits(raw) as f32).to_bits() as u64
        } else {
            raw
        }
    };
    unsafe {
        let slen = arr_len(src);
        let dlen = arr_len(dst);
        let shared = slen.min(dlen);
        for i in 0..shared {
            let boxed = rnx_array_get_unchecked(src, i, 8);
            let raw = if is_str {
                rnx_any_unbox_heap(boxed)
            } else {
                rnx_any_unbox(boxed)
            };
            if is_str {
                let old = rnx_array_get_unchecked(dst, i, elem_size);
                rnx_array_set_unchecked(dst, i, narrow(raw), elem_size);
                if old != 0 {
                    rnx_release_str(old as *mut u8);
                }
            } else {
                rnx_array_set_unchecked(dst, i, narrow(raw), elem_size);
            }
        }
        if slen > dlen {
            for i in dlen..slen {
                let boxed = rnx_array_get_unchecked(src, i, 8);
                let raw = if is_str {
                    rnx_any_unbox_heap(boxed)
                } else {
                    rnx_any_unbox(boxed)
                };
                rnx_array_push(dst, narrow(raw), elem_size);
            }
        } else if dlen > slen {
            for _ in slen..dlen {
                let old = rnx_array_pop(dst, elem_size);
                if is_str && old != 0 {
                    rnx_release_str(old as *mut u8);
                }
            }
        }
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_release_array(
    arr: *mut u8,
    elem_size: usize,
    elem_dtor: Option<unsafe extern "C" fn(*mut u8)>,
) {
    if arr.is_null() {
        return;
    }
    unsafe {
        if !release_count(arr) {
            return;
        }
        let (len, cap, data) = (arr_len(arr), arr_cap(arr), arr_data(arr));
        if let Some(run) = elem_dtor {
            for i in 0..len {
                let slot = data.add(i.wrapping_mul(elem_size));
                run((slot as *const *mut u8).read_unaligned());
            }
        }
        if !data.is_null() && !arr_data_inline(arr, data) {
            rnx_free(data, cap.wrapping_mul(elem_size));
        }
        rnx_free(arr, arr_header_size(arr));
    }
}

#[cfg(test)]
mod array_tests {
    use super::*;
    use crate::native::common::*;
    use crate::native::io::*;
    use crate::native::string::*;
    use crate::native::sync::*;
    use std::sync::atomic::{AtomicU32, Ordering};

    static DTOR_HITS: AtomicU32 = AtomicU32::new(0);

    unsafe extern "C" fn counting_dtor(_ptr: *mut u8) {
        DTOR_HITS.fetch_add(1, Ordering::SeqCst);
    }

    #[test]
    fn new_push_get_len() {
        unsafe {
            let a = rnx_array_new(0, 8);
            assert!(!a.is_null());
            assert_eq!(rnx_array_len(a), 0);
            assert_eq!(rnx_array_len(std::ptr::null()), 0);
            for i in 0..10u64 {
                rnx_array_push(a, 10 + i * 10, 8);
            }
            assert_eq!(rnx_array_len(a), 10);
            for i in 0..10usize {
                assert_eq!(rnx_array_get(a, i, 8), 10 + i as u64 * 10);
            }
            rnx_release_array(a, 8, None);
        }
    }

    #[test]
    fn pop_returns_last_and_empties_to_zero() {
        unsafe {
            let a = rnx_array_new(0, 8);
            for i in 1..=3u64 {
                rnx_array_push(a, i * 10, 8);
            }
            assert_eq!(rnx_array_pop(a, 8), 30);
            assert_eq!(rnx_array_pop(a, 8), 20);
            assert_eq!(rnx_array_len(a), 1);
            assert_eq!(rnx_array_pop(a, 8), 10);
            assert_eq!(rnx_array_pop(a, 8), 0);
            assert_eq!(rnx_array_len(a), 0);
            rnx_release_array(a, 8, None);
        }
    }

    #[test]
    fn new_with_cap_set() {
        unsafe {
            let a = rnx_array_new(4, 8);
            assert!(!a.is_null());
            rnx_array_push(a, 1, 8);
            rnx_array_push(a, 2, 8);
            rnx_array_set(a, 0, 9, 8);
            assert_eq!(rnx_array_get(a, 0, 8), 9);
            assert_eq!(rnx_array_get(a, 1, 8), 2);
            rnx_release_array(a, 8, None);
        }
    }

    #[test]
    fn release_runs_dtor_per_element() {
        unsafe {
            DTOR_HITS.store(0, Ordering::SeqCst);
            let a = rnx_array_new(0, 8);
            for i in 0..5u64 {
                rnx_array_push(a, 0x1000 + i, 8);
            }
            rnx_retain(a);
            rnx_release_array(a, 8, Some(counting_dtor));
            assert_eq!(DTOR_HITS.load(Ordering::SeqCst), 0);
            rnx_release_array(a, 8, Some(counting_dtor));
            assert_eq!(DTOR_HITS.load(Ordering::SeqCst), 5);
        }
    }

    #[test]
    fn release_null_is_noop() {
        unsafe {
            rnx_release_array(std::ptr::null_mut(), 8, None);
        }
    }

    #[test]
    fn empty_no_data_buffer() {
        unsafe {
            let a = rnx_array_new(0, 8);
            assert!(!a.is_null());
            assert!(arr_data(a).is_null());
            rnx_release_array(a, 8, None);
        }
    }

    #[test]
    fn new_with_cap_is_single_allocation() {
        unsafe {
            let before = rnx_debug_live_count();
            let a = rnx_array_new(4, 8);
            assert!(!a.is_null());
            assert_eq!(rnx_debug_live_count(), before + 1);
            assert_eq!(arr_data(a), a.add(ARR_HEADER));
            assert_eq!(arr_inline_bytes(a), 32);
            assert_eq!(arr_header_size(a), ARR_HEADER + 32);
            for i in 0..4u64 {
                rnx_array_push(a, 10 + i, 8);
            }
            assert_eq!(rnx_debug_live_count(), before + 1);
            rnx_array_push(a, 99, 8);
            assert_eq!(rnx_debug_live_count(), before + 2);
            assert_ne!(arr_data(a), a.add(ARR_HEADER));
            assert_eq!(arr_header_size(a), ARR_HEADER + 32);
            for i in 0..4u64 {
                assert_eq!(rnx_array_get(a, i as usize, 8), 10 + i);
            }
            assert_eq!(rnx_array_get(a, 4, 8), 99);
            rnx_release_array(a, 8, None);
            assert_eq!(rnx_debug_live_count(), before);
        }
    }

    #[test]
    fn tracked_inline_array_destroy_frees_one_block() {
        unsafe {
            let before = rnx_debug_live_count();
            let a = rnx_array_new(3, 8);
            assert!(!a.is_null());
            rnx_array_push(a, 7, 8);
            rnx_array_push(a, 8, 8);
            let info = TrackInfo { kind: HEAP_ARRAY, aux1: 8, aux2: 0 };
            heap_destroy(a, &info);
            assert_eq!(rnx_debug_live_count(), before);
            let b = rnx_array_new(2, 8);
            for i in 0..5u64 {
                rnx_array_push(b, i, 8);
            }
            heap_destroy(b, &info);
            assert_eq!(rnx_debug_live_count(), before);
        }
    }
}

#[cfg(test)]
mod float_tests {
    use super::*;
    use crate::native::common::*;
    use crate::native::io::*;
    use crate::native::string::*;
    use crate::native::sync::*;

    #[test]
    fn float_specials_print_cleanly() {
        unsafe {
            rnx_print_val((-0.0f64).to_bits(), TAG_FLOAT);
            rnx_print_val(f64::NAN.to_bits(), TAG_FLOAT);
            rnx_print_val(f64::INFINITY.to_bits(), TAG_FLOAT);
            rnx_print_val(f64::NEG_INFINITY.to_bits(), TAG_FLOAT);
        }
    }

    #[test]
    fn float_to_str_values() {
        for (v, want) in [
            (3.0, "3.0"),
            (-0.0, "-0.0"),
            (41.25, "41.25"),
            (f64::INFINITY, "inf"),
            (f64::NEG_INFINITY, "-inf"),
        ] {
            let p = unsafe { rnx_float_to_str(v.to_bits()) };
            assert!(!p.is_null());
            assert_eq!(str_bytes(p), want.as_bytes());
            unsafe { rnx_release(p, str_body_size(str_len(p)), None) };
        }
        let p = unsafe { rnx_float_to_str(f64::NAN.to_bits()) };
        assert!(!p.is_null());
        assert_eq!(str_bytes(p), "NaN".as_bytes());
        unsafe { rnx_release(p, str_body_size(str_len(p)), None) };
    }
}

#[cfg(test)]
mod map_tests {
    use super::*;
    use crate::native::common::*;
    use crate::native::io::*;
    use crate::native::string::*;
    use crate::native::sync::*;

    fn k(s: &str) -> *const u8 {
        let p = alloc_str(s);
        assert!(!p.is_null());
        p
    }

    #[test]
    fn insert_get_update_delete() {
        unsafe {
            let m = rnx_map_new();
            assert!(!m.is_null());
            assert_eq!(rnx_map_len(m), 0);
            assert!(!rnx_map_has(m, k("a")));
            assert_eq!(rnx_map_get(m, k("a")), 0);
            rnx_map_set(m, k("a"), 10);
            rnx_map_set(m, k("b"), 20);
            assert!(rnx_map_has(m, k("a")));
            assert_eq!(rnx_map_get(m, k("a")), 10);
            assert_eq!(rnx_map_len(m), 2);
            rnx_map_set(m, k("a"), 11);
            assert_eq!(rnx_map_get(m, k("a")), 11);
            assert_eq!(rnx_map_len(m), 2);
            assert!(rnx_map_delete(m, k("a")));
            assert!(!rnx_map_has(m, k("a")));
            assert_eq!(rnx_map_get(m, k("a")), 0);
            assert!(!rnx_map_delete(m, k("a")));
            assert_eq!(rnx_map_len(m), 1);
            rnx_map_clear(m);
            assert_eq!(rnx_map_len(m), 0);
            assert!(!rnx_map_has(m, k("b")));
            rnx_release_map(m);
            rnx_release_map(std::ptr::null_mut());
        }
    }

    #[test]
    fn insertion_order_and_resize() {
        unsafe {
            let m = rnx_map_new();
            for i in 0..64u64 {
                let name = format!("k{i:02}");
                rnx_map_set(m, k(&name), 100 + i);
            }
            assert_eq!(rnx_map_len(m), 64);
            for i in 0..64u64 {
                let name = format!("k{i:02}");
                assert_eq!(rnx_map_get(m, k(&name)), 100 + i);
            }
            let keys = rnx_map_keys(m);
            assert_eq!(rnx_array_len(keys), 64);
            let first = rnx_array_get(keys, 0, 8) as *const u8;
            assert_eq!(str_bytes(first), b"k00");
            let last = rnx_array_get(keys, 63, 8) as *const u8;
            assert_eq!(str_bytes(last), b"k63");
            rnx_map_delete(m, k("k00"));
            let keys2 = rnx_map_keys(m);
            assert_eq!(rnx_array_len(keys2), 63);
            let first2 = rnx_array_get(keys2, 0, 8) as *const u8;
            assert_eq!(str_bytes(first2), b"k01");
            let vals = rnx_map_values(m);
            assert_eq!(rnx_array_len(vals), 63);
            assert_eq!(rnx_array_get(vals, 0, 8), 101);
            rnx_release_map(m);
        }
    }

    #[test]
    fn absent_key_probe_terminates_without_empty_slot() {
        unsafe {
            let m = rnx_map_new();
            for i in 0..6u64 {
                let name = format!("key{i}");
                rnx_map_set(m, k(&name), 100 + i);
            }
            assert!(rnx_map_delete(m, k("key2")));
            assert!(rnx_map_delete(m, k("key5")));
            rnx_map_set(m, k("key12"), 112);
            rnx_map_set(m, k("key13"), 113);
            let state = need_map(m);
            let inner = state.inner.read().unwrap();
            assert!(
                inner.slots.iter().all(|s| s.state != SlotState::Empty),
                "precondition: no Empty slot remains"
            );
            drop(inner);
            assert_eq!(rnx_map_get(m, k("key99")), 0);
            assert!(!rnx_map_has(m, k("key99")));
            assert!(!rnx_map_delete(m, k("key99")));
            assert_eq!(rnx_map_get(m, k("key12")), 112);
            assert_eq!(rnx_map_get(m, k("key13")), 113);
            assert_eq!(rnx_map_len(m), 6);
            rnx_release_map(m);
        }
    }

    #[test]
    fn gmap_cursor_skips_tombstones_and_sees_appends() {
        unsafe {
            let m = rnx_gmap_new();
            assert!(!m.is_null());
            rnx_gmap_set(m, 10, 1);
            rnx_gmap_set(m, 20, 2);
            rnx_gmap_set(m, 30, 3);
            assert!(rnx_gmap_delete(m, 20));
            assert_eq!(rnx_gmap_next_key(m, 0), 0);
            assert_eq!(rnx_gmap_key_at(m, 0), 10);
            assert_eq!(rnx_gmap_next_key(m, 1), 2);
            assert_eq!(rnx_gmap_key_at(m, 2), 30);
            assert_eq!(rnx_gmap_key_at(m, 1), 0);
            assert_eq!(rnx_gmap_next_key(m, 3), -1);
            rnx_gmap_set(m, 40, 4);
            assert_eq!(rnx_gmap_next_key(m, 3), 3);
            assert_eq!(rnx_gmap_key_at(m, 3), 40);
            assert_eq!(rnx_gmap_next_key(m, -1), -1);
            assert_eq!(rnx_gmap_next_key(m, 999), -1);
            assert_eq!(rnx_gmap_key_at(m, -1), 0);
            assert_eq!(rnx_gmap_key_at(m, 999), 0);
            rnx_gmap_free(m);
        }
    }
}

#[cfg(test)]
mod any_box_tests {
    use super::*;
    use crate::native::common::*;
    use crate::native::io::*;
    use crate::native::string::*;
    use crate::native::sync::*;

    #[test]
    fn scalar_roundtrip() {
        unsafe {
            let b = rnx_any_box(TAG_INT, 42);
            assert_ne!(b & ANY_BOX_MASK, 0);
            assert_eq!(rnx_any_unbox(b), 42);
            rnx_any_release(b);
            let b = rnx_any_box(TAG_BOOL, 1);
            assert_eq!(rnx_any_unbox(b), 1);
            rnx_any_release(b);
            let f = 2.5f64.to_bits();
            let b = rnx_any_box(TAG_FLOAT, f);
            assert_eq!(rnx_any_unbox(b), f);
            rnx_any_release(b);
        }
    }

    fn registry_len() -> usize {
        ANY_BOXES
            .iter()
            .map(|s| s.read().unwrap_or_else(|e| e.into_inner()).len)
            .sum()
    }

    #[test]
    fn inline_int_bounds_and_box_fallback() {
        unsafe {
            for v in [ANY_INLINE_INT_MIN, ANY_INLINE_INT_MIN + 1, -15, -7, -1, 0, 1, 42, ANY_INLINE_INT_MAX] {
                let before = rnx_debug_live_count();
                let reg = registry_len();
                let b = rnx_any_box(TAG_INT, v as u64);
                assert_eq!(rnx_any_tag(b), TAG_INT as u64);
                assert_eq!(rnx_any_unbox(b) as i64, v);
                assert_eq!(b >> 61, 0b111);
                rnx_any_retain(b);
                rnx_any_release(b);
                rnx_any_release(b);
                assert_eq!(rnx_debug_live_count(), before, "inline int {v} touched the allocator");
                assert_eq!(registry_len(), reg, "inline int {v} touched the registry");
            }
            for v in [ANY_INLINE_INT_MIN - 1, ANY_INLINE_INT_MAX + 1, i64::MIN, i64::MAX] {
                let before = rnx_debug_live_count();
                let b = rnx_any_box(TAG_INT, v as u64);
                assert!(any_box_addr(b).is_some(), "out-of-range int {v} not boxed");
                assert_eq!(rnx_any_tag(b), TAG_INT as u64);
                assert_eq!(rnx_any_unbox(b) as i64, v);
                assert_eq!(rnx_debug_live_count(), before + 1);
                rnx_any_release(b);
                assert_eq!(rnx_debug_live_count(), before);
            }
        }
    }

    #[test]
    fn inline_bool_and_uint() {
        unsafe {
            for (payload, want) in [(0u64, 0u64), (1, 1), (7, 1)] {
                let before = rnx_debug_live_count();
                let b = rnx_any_box(TAG_BOOL, payload);
                assert_eq!(rnx_any_tag(b), TAG_BOOL as u64);
                assert_eq!(rnx_any_unbox(b), want);
                assert_eq!(b >> 61, 0b110);
                rnx_any_release(b);
                assert_eq!(rnx_debug_live_count(), before);
            }
            for v in [0u64, 1, 42, ANY_INLINE_UINT_MAX] {
                let before = rnx_debug_live_count();
                let b = rnx_any_box(TAG_UINT, v);
                assert_eq!(rnx_any_tag(b), TAG_UINT as u64);
                assert_eq!(rnx_any_unbox(b), v);
                assert_eq!(b >> 61, 0b101);
                rnx_any_release(b);
                assert_eq!(rnx_debug_live_count(), before);
            }
            let b = rnx_any_box(TAG_UINT, ANY_INLINE_UINT_MAX + 1);
            assert!(any_box_addr(b).is_some(), "out-of-range uint not boxed");
            assert_eq!(rnx_any_unbox(b), ANY_INLINE_UINT_MAX + 1);
            rnx_any_release(b);
        }
    }

    #[test]
    fn float_stays_boxed_and_preserves_bits() {
        unsafe {
            for bits in [
                (-0.0f64).to_bits(),
                0x7FF8_0000_0000_0001u64,
                0x7FF0_0000_0000_1234u64,
                (-2.0f64).to_bits(),
                2.5f64.to_bits(),
            ] {
                let b = rnx_any_box(TAG_FLOAT, bits);
                assert!(any_box_addr(b).is_some(), "float {:#x} not boxed", bits);
                assert_eq!(rnx_any_tag(b), TAG_FLOAT as u64);
                assert_eq!(rnx_any_unbox(b), bits);
                rnx_any_release(b);
            }
        }
    }

    #[test]
    fn string_stays_boxed() {
        unsafe {
            let s = alloc_str("still boxed");
            let b = rnx_any_box(TAG_STR, s as u64);
            assert!(any_box_addr(b).is_some());
            assert_eq!(rnx_any_tag(b), TAG_STR as u64);
            assert_eq!(rnx_any_unbox(b), s as u64);
            rnx_any_release(b);
            rnx_release_str(s);
        }
    }

    #[test]
    fn inline_scalars_do_not_allocate_in_a_loop() {
        unsafe {
            let before = rnx_debug_live_count();
            let reg = registry_len();
            for i in 0..1000i64 {
                let b = rnx_any_box(TAG_INT, i as u64);
                assert_eq!(rnx_any_unbox(b) as i64, i);
                rnx_any_retain(b);
                rnx_any_release(b);
            }
            let b8 = rnx_any_box(TAG_INT, 8);
            assert_eq!(rnx_any_unbox_heap(b8), b8);
            assert_eq!(rnx_debug_live_count(), before);
            assert_eq!(registry_len(), reg);
        }
    }

    #[test]
    fn inline_gkey_and_json_decode() {
        unsafe {
            let inline = rnx_any_box(TAG_INT, (-5i64) as u64);
            let want = GKey { kind: GKEY_INT, bits: (-5i64) as u64, text: None };
            assert_eq!(gkey_of(inline), want);
            let boxed = rnx_any_box(TAG_INT, i64::MIN as u64);
            assert_eq!(gkey_of(boxed).bits, i64::MIN as u64);
            rnx_any_release(boxed);
            let mut out = String::new();
            json_write_native(&mut out, inline, 0);
            assert_eq!(out, "-5");
            let t = rnx_any_box(TAG_BOOL, 1);
            let mut out = String::new();
            json_write_native(&mut out, t, 0);
            assert_eq!(out, "true");
            rnx_any_release(t);
            let u = rnx_any_box(TAG_UINT, ANY_INLINE_UINT_MAX);
            let mut out = String::new();
            json_write_native(&mut out, u, 0);
            assert_eq!(out, ANY_INLINE_UINT_MAX.to_string());
            rnx_any_release(u);
            rnx_any_release(inline);
        }
    }

    #[test]
    fn pretty_decodes_inline_scalars() {
        unsafe {
            let i = rnx_any_box(TAG_INT, 42);
            assert_eq!(super::super::super::pretty::pretty_any_plain(i), "42");
            let t = rnx_any_box(TAG_BOOL, 1);
            assert_eq!(super::super::super::pretty::pretty_any_plain(t), "true");
            let f = rnx_any_box(TAG_BOOL, 0);
            assert_eq!(super::super::super::pretty::pretty_any_plain(f), "false");
            let u = rnx_any_box(TAG_UINT, 7);
            assert_eq!(super::super::super::pretty::pretty_any_plain(u), "7");
            let neg = rnx_any_box(TAG_INT, (-5i64) as u64);
            assert_eq!(super::super::super::pretty::pretty_any_plain(neg), "-5");
            rnx_any_release(i);
            rnx_any_release(t);
            rnx_any_release(f);
            rnx_any_release(u);
            rnx_any_release(neg);
        }
    }

    #[test]
    fn rebox_of_inline_word_is_idempotent() {
        unsafe {
            let b = rnx_any_box(TAG_INT, 42);
            assert_eq!(rnx_any_box(TAG_INT, b), b);
            assert_eq!(rnx_any_unbox(b), 42);
            rnx_any_release(b);
            let f = rnx_any_box(TAG_BOOL, 0);
            assert_eq!(rnx_any_box(TAG_BOOL, f), f);
            assert_eq!(rnx_any_unbox(f), 0);
            rnx_any_release(f);
            let neg1 = rnx_any_box(TAG_INT, (-1i64) as u64);
            assert_eq!(rnx_any_box(TAG_INT, neg1), neg1);
            assert_eq!(rnx_any_unbox(neg1), (-1i64) as u64);
            rnx_any_release(neg1);
            let neg7 = rnx_any_box(TAG_INT, (-7i64) as u64);
            assert_eq!(rnx_any_unbox(neg7), (-7i64) as u64);
            assert_eq!(rnx_any_box(TAG_INT, neg7), neg7);
            rnx_any_release(neg7);
        }
    }

    #[test]
    fn passthrough_is_identity() {
        unsafe {
            let b = rnx_any_box(TAG_STR, 0x1234);
            assert_ne!(b & ANY_BOX_MASK, 0);
            rnx_any_release(b);
            assert_eq!(rnx_any_unbox(42), 42);
            assert_eq!(rnx_any_unbox(0), 0);
            assert_eq!(rnx_any_unbox(u64::MAX), u64::MAX);
            rnx_any_release(42);
            rnx_any_release(0);
            rnx_any_release(0x7f0012345679);
            let b = rnx_any_box(TAG_INT, 7);
            rnx_any_retain(b);
            rnx_any_release(b);
            assert_eq!(rnx_any_unbox(b), 7);
            rnx_any_release(b);
            rnx_any_release(b);
        }
    }

    #[test]
    fn heap_unbox_retains_string_payload() {
        unsafe {
            let s = alloc_str("owned");
            let b = rnx_any_box(TAG_STR, s as u64);
            let got = rnx_any_unbox_heap(b);
            assert_eq!(got, s as u64);
            rnx_any_release(b);
            assert_eq!(str_bytes(got as *const u8), b"owned");
            rnx_release_str(s);
            rnx_release_str(got as *mut u8);
        }
    }

    #[test]
    fn heap_unbox_retains_raw_string() {
        unsafe {
            let s = alloc_str("raw");
            let got = rnx_any_unbox_heap(s as u64);
            assert_eq!(got, s as u64);
            rnx_release_str(s);
            assert_eq!(str_bytes(got as *const u8), b"raw");
            rnx_release_str(got as *mut u8);
        }
    }

    #[test]
    fn print_decodes_boxes() {
        unsafe {
            let i = rnx_any_box(TAG_INT, 42);
            rnx_print_val(i, TAG_PTR);
            let t = rnx_any_box(TAG_BOOL, 1);
            rnx_print_val(t, TAG_PTR);
            let s = alloc_str("boxed");
            let b = rnx_any_box(TAG_STR, s as u64);
            rnx_print_val(b, TAG_PTR);
            assert_eq!(rnx_any_unbox(b), s as u64);
            rnx_any_release(i);
            rnx_any_release(t);
            rnx_any_release(b);
            rnx_release_str(s);
        }
    }

    #[test]
    fn insert_remove_cycles_keep_an_empty_slot() {
        // Regression test for the 16-worker hang: each spawn/join round
        // inserts one box per worker and removes them all at join. With
        // fresh addresses per round the removes leave tombstones behind,
        // and the old live-only growth check let tombstones crowd out every
        // EMPTY slot. The next contains probe for an absent address then
        // never terminates, spinning forever while holding the ANY_BOXES
        // mutex. Every probe loop below only terminates on EMPTY, so this
        // asserts the invariant directly instead of hanging.
        let mut bs = BoxSet::new();
        let mut addr = 0x10000usize;
        for _ in 0..10 {
            let mut live = Vec::new();
            for _ in 0..16 {
                addr += 64;
                bs.insert(addr);
                live.push(addr);
            }
            assert!(bs.table.iter().any(|&v| v == BOX_EMPTY), "lost EMPTY slot with 16 live");
            for a in &live {
                assert!(bs.contains(*a));
            }
            assert!(!bs.contains(addr + 8));
            for a in live {
                bs.remove(a);
            }
            assert!(bs.table.iter().any(|&v| v == BOX_EMPTY), "lost EMPTY slot after drain");
        }
    }
}

#[cfg(test)]
mod jit_residency_tests {
    use super::*;
    use crate::native::common::*;
    use crate::native::io::*;
    use crate::native::string::*;
    use crate::native::sync::*;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::mpsc;

    fn span_is_registered(epoch: u64) -> bool {
        JIT_EPOCH_SPAN.lock().unwrap_or_else(|e| e.into_inner()).iter().any(|(_, _, e)| *e == epoch)
    }

    #[test]
    fn retire_waits_for_worker_that_still_holds_a_token() {
        let epoch = 9_000_000_001u64;
        rnx_jit_module_register(epoch, 0x1000, 0x2000);
        let (tx, rx) = mpsc::channel();
        let inside = std::sync::Arc::new(AtomicBool::new(true));
        let worker_flag = inside.clone();
        let worker = std::thread::spawn(move || {
            // Stands in for a detached worker: takes its token on the
            // spawning side, then runs long after the caller moves on.
            let _residency = JitResidency::enter(epoch);
            tx.send(()).unwrap();
            while worker_flag.load(Ordering::SeqCst) {
                std::thread::yield_now();
            }
        });
        rx.recv().unwrap();

        let (done_tx, done_rx) = mpsc::channel();
        let retire = std::thread::spawn(move || {
            rnx_jit_module_retire(epoch);
            done_tx.send(()).unwrap();
        });
        assert!(
            done_rx.recv_timeout(std::time::Duration::from_millis(150)).is_err(),
            "retire returned while a worker was still inside the module"
        );
        assert!(span_is_registered(epoch), "span was forgotten before the worker left");

        inside.store(false, Ordering::SeqCst);
        worker.join().unwrap();
        done_rx.recv_timeout(std::time::Duration::from_secs(5)).expect("retire did not finish after the worker left");
        retire.join().unwrap();
        assert!(!span_is_registered(epoch), "retire left the span behind");
    }

    #[test]
    fn token_for_tag_maps_back_to_the_compiling_epoch() {
        let epoch = 9_000_000_002u64;
        let residency = JitResidency::enter_tag((epoch << 32) | 7);
        assert!(residency.cell.is_some(), "tagged closure took no token");
        drop(residency);
        let aot = JitResidency::enter_tag(7);
        assert!(aot.cell.is_none(), "epoch 0 is ahead-of-time and must be inert");
    }

    #[test]
    fn token_for_address_resolves_through_the_registered_span() {
        let epoch = 9_000_000_003u64;
        rnx_jit_module_register(epoch, 0x40_0000, 0x50_0000);
        let inside = JitResidency::enter_addr(0x45_0000);
        assert!(inside.cell.is_some(), "address inside the span took no token");
        drop(inside);
        let outside = JitResidency::enter_addr(0x90_0000);
        assert!(outside.cell.is_none(), "address outside every span must be inert");
    }

    #[test]
    fn registering_twice_widens_the_span_instead_of_duplicating_it() {
        let epoch = 9_000_000_004u64;
        rnx_jit_module_register(epoch, 0x400_0000, 0x410_0000);
        rnx_jit_module_register(epoch, 0x300_0000, 0x500_0000);
        let spans: Vec<_> = JIT_EPOCH_SPAN
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .copied()
            .filter(|(_, _, e)| *e == epoch)
            .collect();
        assert_eq!(spans, vec![(0x300_0000, 0x500_0000, epoch)]);
        rnx_jit_module_retire(epoch);
    }

    #[test]
    fn json_proxy_dtor_stays_distinct_from_elem_dtor() {
        assert_ne!(
            super::super::json_elem_dtor_addr(),
            super::super::json_proxy_dtor_addr(),
            "ICF must not fold the JSON proxy and element dtors"
        );
    }

    #[test]
    fn epoch_cells_are_shared_across_threads() {
        let epoch = 9_100_000_001u64;
        let other = 9_100_000_002u64;
        let cells: Vec<std::sync::Arc<JitEpoch>> = std::thread::scope(|s| {
            let hs: Vec<_> = (0..8)
                .map(|_| {
                    s.spawn(move || {
                        let _residency = JitResidency::enter(epoch);
                        jit_epoch_cell(epoch)
                    })
                })
                .collect();
            hs.into_iter().map(|h| h.join().unwrap()).collect()
        });
        assert!(cells.iter().all(|c| std::sync::Arc::ptr_eq(c, &cells[0])));
        assert!(!std::sync::Arc::ptr_eq(&jit_epoch_cell(other), &cells[0]));
        rnx_jit_module_retire(epoch);
        rnx_jit_module_retire(other);
    }

    #[test]
    fn span_edges_are_inclusive_at_both_ends() {
        let epoch = 9_200_000_001u64;
        rnx_jit_module_register(epoch, 0x700_0000, 0x710_0000);
        assert_eq!(jit_epoch_of_addr(0x6FF_FFFF), None);
        assert_eq!(jit_epoch_of_addr(0x700_0000), Some(epoch));
        assert_eq!(jit_epoch_of_addr(0x710_0000), Some(epoch));
        assert_eq!(jit_epoch_of_addr(0x710_0001), None);
        assert_eq!(jit_epoch_of_addr(0), None);
        rnx_jit_module_retire(epoch);
    }

    #[test]
    fn overlapping_spans_first_registered_wins_and_adjacent_resolves() {
        let first = 9_200_000_002u64;
        let second = 9_200_000_003u64;
        let adjacent = 9_200_000_004u64;
        rnx_jit_module_register(first, 0x720_0000, 0x730_0000);
        rnx_jit_module_register(second, 0x728_0000, 0x738_0000);
        rnx_jit_module_register(adjacent, 0x738_0001, 0x740_0000);
        assert_eq!(jit_epoch_of_addr(0x721_0000), Some(first));
        assert_eq!(jit_epoch_of_addr(0x72A_0000), Some(first));
        assert_eq!(jit_epoch_of_addr(0x735_0000), Some(second));
        assert_eq!(jit_epoch_of_addr(0x738_0001), Some(adjacent));
        rnx_jit_module_retire(first);
        rnx_jit_module_retire(second);
        rnx_jit_module_retire(adjacent);
    }

    #[test]
    fn retire_then_lookup_misses_and_reregister_returns_new_epoch() {
        let old = 9_200_000_005u64;
        let new = 9_200_000_006u64;
        rnx_jit_module_register(old, 0x750_0000, 0x760_0000);
        assert_eq!(jit_epoch_of_addr(0x755_0000), Some(old));
        rnx_jit_module_retire(old);
        assert_eq!(jit_epoch_of_addr(0x755_0000), None);
        rnx_jit_module_register(new, 0x750_0000, 0x760_0000);
        assert_eq!(jit_epoch_of_addr(0x755_0000), Some(new));
        let residency = JitResidency::enter_addr(0x755_0000);
        assert!(residency.cell.is_some(), "re-registered span took no token");
        assert!(std::sync::Arc::ptr_eq(residency.cell.as_ref().unwrap(), &jit_epoch_cell(new)));
        drop(residency);
        rnx_jit_module_retire(new);
    }

    #[test]
    fn widened_span_is_visible_after_a_cached_lookup() {
        let epoch = 9_200_000_007u64;
        rnx_jit_module_register(epoch, 0x770_0000, 0x780_0000);
        assert_eq!(jit_epoch_of_addr(0x775_0000), Some(epoch));
        rnx_jit_module_register(epoch, 0x770_0000, 0x790_0000);
        assert_eq!(jit_epoch_of_addr(0x785_0000), Some(epoch));
        rnx_jit_module_retire(epoch);
    }

    #[test]
    fn span_cache_on_worker_thread_sees_retire_and_reregister() {
        let old = 9_200_000_008u64;
        let new = 9_200_000_009u64;
        rnx_jit_module_register(old, 0x7A0_0000, 0x7B0_0000);
        let (first_tx, first_rx) = mpsc::channel();
        let (go_tx, go_rx) = mpsc::channel::<()>();
        let (second_tx, second_rx) = mpsc::channel();
        std::thread::scope(|s| {
            s.spawn(move || {
                first_tx.send(jit_epoch_of_addr(0x7A5_0000)).unwrap();
                go_rx.recv().unwrap();
                second_tx.send(jit_epoch_of_addr(0x7A5_0000)).unwrap();
            });
            assert_eq!(first_rx.recv().unwrap(), Some(old));
            rnx_jit_module_retire(old);
            rnx_jit_module_register(new, 0x7A0_0000, 0x7B0_0000);
            go_tx.send(()).unwrap();
            assert_eq!(second_rx.recv().unwrap(), Some(new));
        });
        rnx_jit_module_retire(new);
    }

    #[test]
    fn retire_is_a_no_op_for_ahead_of_time_modules() {
        rnx_jit_module_register(0, 0x1000, 0x2000);
        rnx_jit_module_retire(0);
        let spans = JIT_EPOCH_SPAN.lock().unwrap_or_else(|e| e.into_inner()).clone();
        assert!(
            !spans.iter().any(|(_, _, e)| *e == 0),
            "epoch 0 must never register a span"
        );
    }
}

#[cfg(test)]
mod fatal_span_tests {
    use super::*;
    use crate::native::common::*;
    use crate::native::io::*;
    use crate::native::string::*;
    use crate::native::sync::*;

    #[test]
    fn fatal_span_records_message_and_span() {
        let msg = alloc_str("boom at span");
        unsafe { rnx_fatal_span(msg, 11, 22) };
        assert_eq!(take_fatal(), Some(("boom at span".to_string(), 11, 22)));
        let trace = take_fatal_trace();
        #[cfg(any(debug_assertions, rnx_panic_backtrace))]
        if super::super::super::io::panic_backtrace_enabled() {
            if let Some(t) = &trace {
                assert!(!t.is_empty());
            }
        } else {
            assert!(trace.is_none());
        }
        #[cfg(not(any(debug_assertions, rnx_panic_backtrace)))]
        assert!(trace.is_none());
    }

    #[test]
    fn fatal_span_null_message_records_nothing() {
        unsafe { rnx_fatal_span(std::ptr::null(), 1, 2) };
        assert_eq!(take_fatal(), None);
        let _ = take_fatal_trace();
    }
}

#[cfg(test)]
mod cycle_suspects_tests {
    use super::*;
    use crate::native::common::*;
    use crate::native::io::*;
    use crate::native::string::*;
    use crate::native::sync::*;

    fn test_obj(nfields: usize) -> *mut u8 {
        let size = 16 + nfields * 8;
        unsafe {
            let p = rnx_alloc(size, 8);
            assert!(!p.is_null());
            (p as *mut u32).write_unaligned(1);
            ((p as *mut u8).add(4) as *mut u32).write_unaligned(0);
            for i in 0..nfields {
                ((p as *mut u8).add(16 + i * 8) as *mut u64).write_unaligned(0);
            }
            rnx_heap_track(p, HEAP_OBJ, 0, size as u64);
            p
        }
    }

    fn obj_size(nfields: usize) -> usize {
        16 + nfields * 8
    }

    fn set_field(p: *mut u8, idx: usize, word: u64) {
        unsafe { ((p as *mut u8).add(16 + idx * 8) as *mut u64).write_unaligned(word) };
    }

    fn link(from: *mut u8, idx: usize, to: *mut u8) {
        unsafe { rnx_retain(to) };
        set_field(from, idx, to as u64);
    }

    fn drop_ref(p: *mut u8) {
        unsafe { rnx_any_release(p as u64) };
    }

    fn count(p: *mut u8) -> u32 {
        super::super::super::common::live_count(p)
    }

    fn suspects() -> Vec<usize> {
        heap_cycle_suspects_dry_run()
    }

    #[test]
    fn two_object_cycle_detected_and_c_abi_matches() {
        heap_track_registry_set_for_test(true);
        unsafe {
            let a = test_obj(1);
            let b = test_obj(1);
            link(a, 0, b);
            link(b, 0, a);
            assert_eq!(count(a), 2);
            assert_eq!(count(b), 2);
            drop_ref(a);
            drop_ref(b);
            assert_eq!(count(a), 1);
            assert_eq!(count(b), 1);
            let found = suspects();
            assert!(found.contains(&(a as usize)), "a not flagged: {found:x?}");
            assert!(found.contains(&(b as usize)), "b not flagged: {found:x?}");
            let mut buf = [0u64; 4];
            let n = rnx_debug_cycle_suspects_dry_run(buf.as_mut_ptr(), buf.len());
            assert_eq!(n as usize, found.len());
            assert_eq!(&buf[..(found.len().min(4))], &found[..found.len().min(4)].iter().map(|&x| x as u64).collect::<Vec<_>>()[..]);
            set_field(a, 0, 0);
            set_field(b, 0, 0);
            drop_ref(a);
            drop_ref(b);
        }
    }

    #[test]
    fn acyclic_chain_not_flagged() {
        heap_track_registry_set_for_test(true);
        unsafe {
            let r = test_obj(1);
            let a = test_obj(1);
            let b = test_obj(1);
            link(r, 0, a);
            link(a, 0, b);
            assert_eq!(count(r), 1);
            assert_eq!(count(a), 2);
            assert_eq!(count(b), 2);
            let found = suspects();
            assert!(!found.contains(&(r as usize)), "r flagged: {found:x?}");
            assert!(!found.contains(&(a as usize)), "a flagged: {found:x?}");
            assert!(!found.contains(&(b as usize)), "b flagged: {found:x?}");
            set_field(r, 0, 0);
            set_field(a, 0, 0);
            drop_ref(b);
            drop_ref(a);
            drop_ref(r);
            drop_ref(a);
            drop_ref(b);
        }
    }

    #[test]
    fn self_cycle_flagged() {
        heap_track_registry_set_for_test(true);
        unsafe {
            let s = test_obj(1);
            link(s, 0, s);
            drop_ref(s);
            assert_eq!(count(s), 1);
            let found = suspects();
            assert!(found.contains(&(s as usize)), "s not flagged: {found:x?}");
            set_field(s, 0, 0);
            drop_ref(s);
        }
    }

    #[test]
    fn genref_weak_edge_does_not_save_a_suspect() {
        heap_track_registry_set_for_test(true);
        unsafe {
            let r = test_obj(2);
            let x = test_obj(1);
            let packed = rnx_genref_create(x);
            assert_ne!(packed, 0);
            assert_eq!(rnx_genref_get(packed), x);
            rnx_release(x, obj_size(1), None);
            assert_eq!(rnx_genref_get_borrowed(packed), x);
            set_field(r, 0, packed);
            link(x, 0, x);
            drop_ref(x);
            assert_eq!(count(x), 1);
            let found = suspects();
            assert!(found.contains(&(x as usize)), "x not flagged: {found:x?}");
            assert!(!found.contains(&(r as usize)), "r flagged: {found:x?}");
            set_field(x, 0, 0);
            drop_ref(x);
            rnx_genref_invalidate(x);
            set_field(r, 0, 0);
            drop_ref(r);
        }
    }

    #[test]
    fn inline_any_scalar_in_a_field_is_not_an_edge() {
        heap_track_registry_set_for_test(true);
        unsafe {
            let a = test_obj(3);
            let b = test_obj(1);
            let c = test_obj(1);
            link(a, 0, b);
            link(b, 0, a);
            set_field(a, 1, rnx_any_box(TAG_INT, 42));
            set_field(a, 2, rnx_any_box(TAG_BOOL, 1));
            set_field(c, 0, rnx_any_box(TAG_INT, (-5i64) as u64));
            drop_ref(a);
            drop_ref(b);
            let found = suspects();
            assert!(found.contains(&(a as usize)), "a not flagged: {found:x?}");
            assert!(found.contains(&(b as usize)), "b not flagged: {found:x?}");
            assert!(!found.contains(&(c as usize)), "c flagged: {found:x?}");
            set_field(a, 0, 0);
            set_field(a, 1, 0);
            set_field(a, 2, 0);
            set_field(b, 0, 0);
            set_field(c, 0, 0);
            drop_ref(a);
            drop_ref(b);
            drop_ref(c);
        }
    }

    #[test]
    fn boxed_string_payload_is_an_edge() {
        heap_track_registry_set_for_test(true);
        unsafe {
            let a = test_obj(2);
            let b = test_obj(1);
            let s = alloc_str("payload");
            rnx_heap_track(s, HEAP_STR, 0, 0);
            let boxed = rnx_any_box(TAG_STR, s as u64);
            assert!(any_box_addr(boxed).is_some());
            assert_eq!(rnx_any_unbox(boxed), s as u64);
            rnx_release_str(s);
            link(a, 0, b);
            set_field(a, 1, boxed);
            link(b, 0, a);
            drop_ref(a);
            drop_ref(b);
            let found = suspects();
            assert!(found.contains(&(a as usize)), "a not flagged: {found:x?}");
            assert!(found.contains(&(b as usize)), "b not flagged: {found:x?}");
            assert!(found.contains(&(s as usize)), "s not flagged: {found:x?}");
            set_field(a, 0, 0);
            set_field(a, 1, 0);
            set_field(b, 0, 0);
            rnx_any_release(boxed);
            drop_ref(a);
            drop_ref(b);
        }
    }

    #[test]
    fn array_element_edge_forms_a_cycle() {
        heap_track_registry_set_for_test(true);
        unsafe {
            let arr = rnx_array_new(1, 8);
            assert!(!arr.is_null());
            rnx_heap_track(arr, HEAP_ARRAY, 8, 0);
            let b = test_obj(1);
            rnx_retain(b);
            rnx_array_push(arr, b as u64, 8);
            link(b, 0, arr);
            drop_ref(b);
            rnx_any_release(arr as u64);
            let found = suspects();
            assert!(found.contains(&(arr as usize)), "arr not flagged: {found:x?}");
            assert!(found.contains(&(b as usize)), "b not flagged: {found:x?}");
            set_field(b, 0, 0);
            rnx_any_release(arr as u64);
            drop_ref(b);
        }
    }

    #[test]
    fn closure_capture_edge_forms_a_cycle() {
        heap_track_registry_set_for_test(true);
        unsafe {
            let b = test_obj(1);
            let bx = rnx_closure_new(3, 1);
            assert!(!bx.is_null());
            rnx_heap_track(bx, HEAP_BOX, 0, 0);
            rnx_retain(b);
            rnx_closure_set(bx, 0, TAG_OBJ as u64, b as u64, obj_size(1), 0, 0, 0);
            link(b, 0, bx);
            drop_ref(b);
            rnx_any_release(bx as u64);
            let found = suspects();
            assert!(found.contains(&(b as usize)), "b not flagged: {found:x?}");
            assert!(found.contains(&(bx as usize)), "bx not flagged: {found:x?}");
            set_field(b, 0, 0);
            rnx_any_release(bx as u64);
        }
    }

    #[test]
    fn large_ring_detected() {
        heap_track_registry_set_for_test(true);
        const N: usize = 512;
        unsafe {
            let mut objs = Vec::with_capacity(N);
            for _ in 0..N {
                objs.push(test_obj(1));
            }
            for i in 0..N {
                link(objs[i], 0, objs[(i + 1) % N]);
            }
            for &p in &objs {
                drop_ref(p);
            }
            let found = suspects();
            for &idx in &[0usize, 1, N / 2, N - 1] {
                assert!(found.contains(&(objs[idx] as usize)), "objs[{idx}] not flagged");
            }
            for &p in &objs {
                set_field(p, 0, 0);
            }
            for &p in &objs {
                drop_ref(p);
            }
        }
    }

    #[test]
    fn pending_error_word_is_a_same_file_root_until_taken() {
        heap_track_registry_set_for_test(true);
        unsafe {
            let obj = test_obj(1);
            rnx_error_set(obj as u64 | 1);
            let roots = heap_root_words_same_file();
            assert!(roots.contains(&(obj as usize)), "pending word missing: {roots:x?}");
            assert!(!roots.contains(&(obj as usize | 1)), "encoded word kept: {roots:x?}");
            assert!(roots.windows(2).all(|w| w[0] <= w[1]), "roots not sorted: {roots:x?}");
            assert_eq!(rnx_error_take(), obj as u64 | 1);
            let roots = heap_root_words_same_file();
            assert!(!roots.contains(&(obj as usize)), "cleared word kept: {roots:x?}");
            drop_ref(obj);
        }
    }

    #[test]
    fn json_map_entry_words_are_same_file_roots_but_map_ptr_is_not() {
        heap_track_registry_set_for_test(true);
        unsafe {
            let key = test_obj(1);
            let val = test_obj(1);
            let map = rnx_gmap_new();
            assert!(!map.is_null());
            json_map_add(map);
            rnx_gmap_set(map, key as u64, val as u64);
            let roots = heap_root_words_same_file();
            assert!(roots.contains(&(key as usize)), "key missing: {roots:x?}");
            assert!(roots.contains(&(val as usize)), "val missing: {roots:x?}");
            assert!(!roots.contains(&(map as usize)), "map ptr kept: {roots:x?}");
            rnx_gmap_free(map);
            let roots = heap_root_words_same_file();
            assert!(!roots.contains(&(map as usize)), "map ptr kept after free: {roots:x?}");
            drop_ref(key);
            drop_ref(val);
        }
    }

    #[test]
    fn with_roots_excludes_rooted_cycle_and_keeps_unrooted_suspects() {
        heap_track_registry_set_for_test(true);
        unsafe {
            let a = test_obj(1);
            let b = test_obj(1);
            let c = test_obj(1);
            link(a, 0, b);
            link(b, 0, a);
            link(c, 0, c);
            drop_ref(a);
            drop_ref(b);
            drop_ref(c);
            let plain = suspects();
            assert!(plain.contains(&(a as usize)), "a not flagged plain: {plain:x?}");
            assert!(plain.contains(&(b as usize)), "b not flagged plain: {plain:x?}");
            assert!(plain.contains(&(c as usize)), "c not flagged plain: {plain:x?}");
            let rooted = heap_cycle_suspects_dry_run_with_roots(&[a as usize]);
            assert!(!rooted.contains(&(a as usize)), "rooted a still flagged: {rooted:x?}");
            assert!(!rooted.contains(&(b as usize)), "root-reachable b still flagged: {rooted:x?}");
            assert!(rooted.contains(&(c as usize)), "unrooted c lost: {rooted:x?}");
            assert!(rooted.windows(2).all(|w| w[0] < w[1]), "rooted not sorted: {rooted:x?}");
            set_field(a, 0, 0);
            set_field(b, 0, 0);
            set_field(c, 0, 0);
            drop_ref(a);
            drop_ref(b);
            drop_ref(c);
        }
    }

    #[test]
    fn union_contains_same_file_and_sync_words_and_dedups_shared_sentinel() {
        heap_track_registry_set_for_test(true);
        unsafe {
            let obj = test_obj(1);
            rnx_error_set(obj as u64 | 1);
            let roots = heap_root_words_all();
            assert!(roots.contains(&(obj as usize)), "pending word missing from union: {roots:x?}");
            assert_eq!(rnx_error_take(), obj as u64 | 1);
            drop_ref(obj);
            const SENTINEL: usize = 0x778;
            rnx_error_set(SENTINEL as u64);
            rnx_sync_channel_send(9753, SENTINEL as i64);
            let roots = heap_root_words_all();
            assert_eq!(
                roots.iter().filter(|&&w| w == SENTINEL).count(),
                1,
                "sentinel not deduped across sources: {roots:x?}"
            );
            assert!(roots.windows(2).all(|w| w[0] < w[1]), "union not strictly sorted: {roots:x?}");
            #[cfg(not(any(target_arch = "wasm32", reactor_stub)))]
            {
                assert!(super::super::super::futures::heap_root_words_futures().is_empty());
                assert!(super::super::super::error::heap_root_words_error().is_empty());
            }
            assert_eq!(rnx_sync_channel_try_recv(9753), SENTINEL as i64);
            assert_eq!(rnx_error_take(), SENTINEL as u64);
            let roots = heap_root_words_all();
            assert!(!roots.contains(&SENTINEL), "cleared sentinel kept: {roots:x?}");
        }
    }

    #[cfg(not(any(target_arch = "wasm32", reactor_stub)))]
    #[test]
    fn union_contains_scheduler_registered_task_box() {
        unsafe {
            extern "C" fn cb(value: u64, err: u64) -> u64 {
                let _ = (value, err);
                0
            }
            rnx_closure_register(5971, cb as *const () as usize);
            let box_ptr = rnx_closure_new(5971, 0);
            assert!(!box_ptr.is_null());
            let task = super::super::super::scheduler::__rnx_sched_register(box_ptr as u64);
            assert!(task > 0);
            let roots = heap_root_words_all();
            assert!(roots.contains(&(box_ptr as usize)), "scheduler box missing from union: {roots:x?}");
            assert!(roots.windows(2).all(|w| w[0] < w[1]), "union not strictly sorted: {roots:x?}");
            assert_eq!(super::super::super::scheduler::__rnx_sched_cancel(task), 0);
            let roots = heap_root_words_all();
            assert!(!roots.contains(&(box_ptr as usize)), "cancelled box kept in union: {roots:x?}");
            rnx_closure_release(box_ptr);
        }
    }
}
}

#[cfg(not(feature = "freestanding"))]
pub use host_items::*;

#[cfg(feature = "freestanding")]
pub mod freestanding_floor {
    use super::super::common::*;
    use super::super::io::rnx_panic;
    use super::super::string::rnx_release_str;
    use alloc::boxed::Box;
    use alloc::collections::{BTreeMap, BTreeSet};
    use alloc::string::{String, ToString};
    use alloc::format;
    use alloc::sync::{Arc, Weak};
    use alloc::vec;
    use alloc::vec::Vec;
    use core::cell::UnsafeCell;
    use core::sync::atomic::{AtomicBool, AtomicU32, AtomicUsize};

    // Single-core spinlock. Freestanding runtime calls are documented to
    // not happen in ISR context; no floor path re-enters the same lock.
    pub(crate) struct SpinMutex<T> {
        locked: AtomicBool,
        data: UnsafeCell<T>,
    }

    unsafe impl<T: Send> Send for SpinMutex<T> {}
    unsafe impl<T: Send> Sync for SpinMutex<T> {}

    pub(crate) struct SpinGuard<'a, T> {
        mutex: &'a SpinMutex<T>,
    }

    impl<'a, T> core::ops::Deref for SpinGuard<'a, T> {
        type Target = T;
        fn deref(&self) -> &T {
            unsafe { &*self.mutex.data.get() }
        }
    }

    impl<'a, T> core::ops::DerefMut for SpinGuard<'a, T> {
        fn deref_mut(&mut self) -> &mut T {
            unsafe { &mut *self.mutex.data.get() }
        }
    }

    impl<'a, T> Drop for SpinGuard<'a, T> {
        fn drop(&mut self) {
            self.mutex.locked.store(false, Ordering::Release);
        }
    }

    impl<T> SpinMutex<T> {
        pub(crate) const fn new(data: T) -> SpinMutex<T> {
            SpinMutex { locked: AtomicBool::new(false), data: UnsafeCell::new(data) }
        }

        pub(crate) fn lock(&self) -> SpinGuard<'_, T> {
            while self.locked.swap(true, Ordering::Acquire) {
                core::hint::spin_loop();
            }
            SpinGuard { mutex: self }
        }

        pub(crate) fn with<R>(&self, f: impl FnOnce(&T) -> R) -> R {
            let guard = self.lock();
            f(&guard)
        }

        pub(crate) fn with_mut<R>(&self, f: impl FnOnce(&mut T) -> R) -> R {
            let mut guard = self.lock();
            f(&mut guard)
        }
    }

    pub(crate) fn arr_len(ptr: *const u8) -> usize {
        if ptr.is_null() {
            return 0;
        }
        unsafe { (ptr.add(16) as *const u64).read_unaligned() as usize }
    }

    pub(crate) fn arr_cap(ptr: *const u8) -> usize {
        if ptr.is_null() {
            return 0;
        }
        unsafe { (ptr.add(24) as *const u64).read_unaligned() as usize }
    }

    pub(crate) fn arr_data(ptr: *const u8) -> *mut u8 {
        if ptr.is_null() {
            return core::ptr::null_mut();
        }
        unsafe { (ptr.add(32) as *const *mut u8).read_unaligned() }
    }

    pub(crate) fn arr_write(ptr: *mut u8, len: usize, cap: usize, data: *mut u8) {
        unsafe {
            (ptr.add(16) as *mut u64).write_unaligned(len as u64);
            (ptr.add(24) as *mut u64).write_unaligned(cap as u64);
            (ptr.add(32) as *mut *mut u8).write_unaligned(data);
        }
    }

    pub(crate) fn arr_inline_bytes(ptr: *const u8) -> usize {
        if ptr.is_null() {
            return 0;
        }
        unsafe { (ptr.add(4) as *const u32).read_unaligned() as usize }
    }

    fn arr_data_inline(ptr: *const u8, data: *const u8) -> bool {
        !data.is_null() && data == unsafe { ptr.add(ARR_HEADER) }
    }

    fn arr_header_size(ptr: *const u8) -> usize {
        ARR_HEADER + arr_inline_bytes(ptr)
    }

    #[unsafe(no_mangle)]
    pub unsafe extern "C" fn rnx_array_new(initial_cap: usize, elem_size: usize) -> *mut u8 {
        let inline_bytes = if initial_cap > 0 && elem_size > 0 {
            initial_cap
                .checked_mul(elem_size)
                .filter(|b| *b <= u32::MAX as usize && ARR_HEADER.checked_add(*b).is_some())
        } else {
            None
        };
        if let Some(bytes) = inline_bytes {
            let out = unsafe { rnx_alloc(ARR_HEADER + bytes, 8) };
            if out.is_null() {
                return out;
            }
            unsafe {
                (out as *mut u32).write_unaligned(1);
                ((out as *mut u8).add(4) as *mut u32).write_unaligned(bytes as u32);
                ((out as *mut u8).add(8) as *mut u64).write_unaligned(0);
                arr_write(out, 0, initial_cap, out.add(ARR_HEADER));
            }
            return out;
        }
        let out = unsafe { rnx_alloc(ARR_HEADER, 8) };
        if out.is_null() {
            return out;
        }
        unsafe {
            (out as *mut u32).write_unaligned(1);
            ((out as *mut u8).add(4) as *mut u32).write_unaligned(0);
            ((out as *mut u8).add(8) as *mut u64).write_unaligned(0);
        }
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

    #[unsafe(no_mangle)]
    pub unsafe extern "C" fn rnx_array_len(arr: *const u8) -> usize {
        arr_len(arr)
    }

    #[unsafe(no_mangle)]
    pub unsafe extern "C" fn rnx_array_push(arr: *mut u8, elem_val: u64, elem_size: usize) {
        if arr.is_null() || elem_size == 0 {
            return;
        }
        unsafe {
            let (mut len, mut cap) = (arr_len(arr), arr_cap(arr));
            let mut data = arr_data(arr);
            if len == cap {
                let ncap = if cap == 0 { 4 } else { cap.wrapping_mul(2) };
                let nbytes = ncap.wrapping_mul(elem_size);
                let grown = rnx_alloc(nbytes, 8);
                if grown.is_null() {
                    rnx_panic(b"array push out of memory\0".as_ptr(), "array push out of memory".len());
                }
                if !data.is_null() && len > 0 {
                    core::ptr::copy_nonoverlapping(data, grown, len.wrapping_mul(elem_size));
                }
                if !data.is_null() && !arr_data_inline(arr, data) {
                    rnx_free(data, cap.wrapping_mul(elem_size));
                }
                data = grown;
                cap = ncap;
            }
            let slot = data.add(len.wrapping_mul(elem_size));
            if elem_size == 8 {
                (slot as *mut u64).write_unaligned(elem_val);
            } else {
                core::ptr::copy_nonoverlapping(
                    &elem_val as *const u64 as *const u8,
                    slot,
                    elem_size.min(8),
                );
            }
            len += 1;
            arr_write(arr, len, cap, data);
        }
    }

    #[unsafe(no_mangle)]
    pub unsafe extern "C" fn rnx_array_pop(arr: *mut u8, elem_size: usize) -> u64 {
        if arr.is_null() || elem_size == 0 {
            return 0;
        }
        unsafe {
            let len = arr_len(arr);
            if len == 0 {
                return 0;
            }
            let data = arr_data(arr);
            if data.is_null() {
                return 0;
            }
            let slot = data.add(len.wrapping_sub(1).wrapping_mul(elem_size));
            let out = if elem_size == 8 {
                (slot as *const u64).read_unaligned()
            } else {
                let mut buf: u64 = 0;
                core::ptr::copy_nonoverlapping(
                    slot,
                    &mut buf as *mut u64 as *mut u8,
                    elem_size.min(8),
                );
                buf
            };
            arr_write(arr, len - 1, arr_cap(arr), data);
            out
        }
    }

    #[unsafe(no_mangle)]
    pub unsafe extern "C" fn rnx_array_slice(
        arr: *const u8,
        start: i64,
        end: i64,
        inclusive: i64,
        elem_size: usize,
        retain_elems: u64,
    ) -> *mut u8 {
        let n = arr_len(arr) as i64;
        let mut lo = start.clamp(0, n);
        let mut hi = if inclusive != 0 { end.saturating_add(1) } else { end }.clamp(0, n);
        if lo >= hi {
            lo = 0;
            hi = 0;
        }
        let count = (hi - lo) as usize;
        let out = unsafe { rnx_array_new(count, elem_size) };
        if out.is_null() || count == 0 || elem_size == 0 {
            return out;
        }
        unsafe {
            let src = arr_data(arr).add((lo as usize).wrapping_mul(elem_size));
            let dst = arr_data(out);
            core::ptr::copy_nonoverlapping(src, dst, count.wrapping_mul(elem_size));
            arr_write(out, count, count, dst);
            if retain_elems != 0 && elem_size == 8 {
                for i in 0..count {
                    let p = (dst.add(i.wrapping_mul(8)) as *const u64).read_unaligned();
                    if !(p as *const u8).is_null() {
                        rnx_retain(p as *mut u8);
                    }
                }
            }
        }
        out
    }

    #[unsafe(no_mangle)]
    pub unsafe extern "C" fn rnx_array_get(arr: *const u8, index: usize, elem_size: usize) -> u64 {
        unsafe {
            if arr.is_null() || index >= arr_len(arr) {
                rnx_panic(b"index out of bounds\0".as_ptr(), "index out of bounds".len());
            }
            let slot = arr_data(arr).add(index.wrapping_mul(elem_size));
            if elem_size == 8 {
                (slot as *const u64).read_unaligned()
            } else {
                let mut out: u64 = 0;
                core::ptr::copy_nonoverlapping(
                    slot,
                    &mut out as *mut u64 as *mut u8,
                    elem_size.min(8),
                );
                out
            }
        }
    }

    #[unsafe(no_mangle)]
    pub unsafe extern "C" fn rnx_array_set(arr: *mut u8, index: usize, elem_val: u64, elem_size: usize) {
        unsafe {
            if arr.is_null() || index >= arr_len(arr) {
                rnx_panic(b"index out of bounds\0".as_ptr(), "index out of bounds".len());
            }
            let slot = arr_data(arr).add(index.wrapping_mul(elem_size));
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

    #[unsafe(no_mangle)]
    pub unsafe extern "C" fn rnx_array_get_unchecked(arr: *const u8, index: usize, elem_size: usize) -> u64 {
        unsafe {
            let slot = arr_data(arr).add(index.wrapping_mul(elem_size));
            if elem_size == 8 {
                (slot as *const u64).read_unaligned()
            } else {
                let mut out: u64 = 0;
                core::ptr::copy_nonoverlapping(
                    slot,
                    &mut out as *mut u64 as *mut u8,
                    elem_size.min(8),
                );
                out
            }
        }
    }

    #[unsafe(no_mangle)]
    pub unsafe extern "C" fn rnx_array_set_unchecked(
        arr: *mut u8,
        index: usize,
        elem_val: u64,
        elem_size: usize,
    ) {
        unsafe {
            let slot = arr_data(arr).add(index.wrapping_mul(elem_size));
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

    #[unsafe(no_mangle)]
    pub unsafe extern "C" fn rnx_array_sync_from_any(
        dst: *mut u8,
        src: *const u8,
        tag: i64,
        elem_size: usize,
    ) {
        if dst.is_null() || src.is_null() || elem_size == 0 {
            return;
        }
        let is_str = tag == TAG_STR as i64;
        let narrow = |raw: u64| -> u64 {
            if tag == TAG_FLOAT as i64 && elem_size == 4 {
                (f64::from_bits(raw) as f32).to_bits() as u64
            } else {
                raw
            }
        };
        unsafe {
            let slen = arr_len(src);
            let dlen = arr_len(dst);
            let shared = slen.min(dlen);
            for i in 0..shared {
                let boxed = rnx_array_get_unchecked(src, i, 8);
                let raw = rnx_any_unbox(boxed);
                if is_str && raw != 0 {
                    rnx_retain(raw as *mut u8);
                }
                if is_str {
                    let old = rnx_array_get_unchecked(dst, i, elem_size);
                    rnx_array_set_unchecked(dst, i, narrow(raw), elem_size);
                    if old != 0 {
                        rnx_release_str(old as *mut u8);
                    }
                } else {
                    rnx_array_set_unchecked(dst, i, narrow(raw), elem_size);
                }
            }
            if slen > dlen {
                for i in dlen..slen {
                    let boxed = rnx_array_get_unchecked(src, i, 8);
                    let raw = rnx_any_unbox(boxed);
                    if is_str && raw != 0 {
                        rnx_retain(raw as *mut u8);
                    }
                    rnx_array_push(dst, narrow(raw), elem_size);
                }
            } else if dlen > slen {
                for _ in slen..dlen {
                    let old = rnx_array_pop(dst, elem_size);
                    if is_str && old != 0 {
                        rnx_release_str(old as *mut u8);
                    }
                }
            }
        }
    }

    #[unsafe(no_mangle)]
    pub unsafe extern "C" fn rnx_release_array(
        arr: *mut u8,
        elem_size: usize,
        elem_dtor: Option<unsafe extern "C" fn(*mut u8)>,
    ) {
        if arr.is_null() {
            return;
        }
        unsafe {
            if !release_count(arr) {
                return;
            }
            let (len, cap, data) = (arr_len(arr), arr_cap(arr), arr_data(arr));
            if let Some(run) = elem_dtor {
                for i in 0..len {
                    let slot = data.add(i.wrapping_mul(elem_size));
                    run((slot as *const *mut u8).read_unaligned());
                }
            }
            if !data.is_null() && !arr_data_inline(arr, data) {
                rnx_free(data, cap.wrapping_mul(elem_size));
            }
            rnx_free(arr, arr_header_size(arr));
        }
    }

    pub(crate) const ANY_BOX_MASK: u64 = 0b111;
    pub(crate) const ANY_BOX_INT: u64 = 0b001;
    pub(crate) const ANY_BOX_BOOL: u64 = 0b010;
    pub(crate) const ANY_BOX_FLOAT: u64 = 0b011;
    pub(crate) const ANY_BOX_STR: u64 = 0b100;
    pub(crate) const ANY_BOX_UINT: u64 = 0b101;
    pub(crate) const ANY_BOX_SIZE: usize = 16;
    pub(crate) const ANY_INLINE_INT: u64 = 0b111 << 61;
    pub(crate) const ANY_INLINE_BOOL: u64 = 0b110 << 61;
    pub(crate) const ANY_INLINE_UINT: u64 = 0b101 << 61;
    pub(crate) const ANY_INLINE_CHECK: u64 = 0b101 << 58;
    pub(crate) const ANY_INLINE_PAYLOAD_MASK: u64 = (1 << 55) - 1;
    pub(crate) const ANY_INLINE_INT_MIN: i64 = -(1 << 54);
    pub(crate) const ANY_INLINE_INT_MAX: i64 = (1 << 54) - 1;
    pub(crate) const ANY_INLINE_UINT_MAX: u64 = (1 << 55) - 1;
    pub(crate) const MIN_HEAP_ADDR: u64 = 0x1000;

    pub(crate) fn any_inline_tag(any: u64) -> Option<u32> {
        if (any >> 58) & 0b111 != 0b101 {
            return None;
        }
        match (any >> 61, any & ANY_BOX_MASK) {
            (0b111, x) if x == ANY_BOX_INT => Some(TAG_INT),
            (0b110, x) if x == ANY_BOX_BOOL => Some(TAG_BOOL),
            (0b101, x) if x == ANY_BOX_UINT => Some(TAG_UINT),
            _ => None,
        }
    }

    pub(crate) fn any_inline_payload(any: u64) -> u64 {
        match any_inline_tag(any) {
            Some(TAG_INT) => {
                let low = (any >> 3) & ANY_INLINE_PAYLOAD_MASK;
                if low & (1 << 54) != 0 {
                    low | !ANY_INLINE_PAYLOAD_MASK
                } else {
                    low
                }
            }
            Some(TAG_BOOL) => (any >> 3) & 1,
            _ => (any >> 3) & ANY_INLINE_PAYLOAD_MASK,
        }
    }

    fn any_inline_encode(tag: u32, payload: u64) -> Option<u64> {
        match tag {
            TAG_INT => {
                let v = payload as i64;
                if v >= ANY_INLINE_INT_MIN && v <= ANY_INLINE_INT_MAX {
                    Some(ANY_INLINE_INT | ANY_INLINE_CHECK | ((payload & ANY_INLINE_PAYLOAD_MASK) << 3) | ANY_BOX_INT)
                } else {
                    None
                }
            }
            TAG_BOOL => Some(ANY_INLINE_BOOL | ANY_INLINE_CHECK | (u64::from(payload != 0) << 3) | ANY_BOX_BOOL),
            TAG_UINT => {
                if payload <= ANY_INLINE_UINT_MAX {
                    Some(ANY_INLINE_UINT | ANY_INLINE_CHECK | (payload << 3) | ANY_BOX_UINT)
                } else {
                    None
                }
            }
            _ => None,
        }
    }

    // Single global replaces the host TLS scratch image. The image stays
    // borrowed scratch: callers must not retain or free it.
    static ANY_INLINE_BOX_FS: SpinMutex<[u64; 2]> = SpinMutex::new([1, 0]);
    static ANY_BOXES_FS: SpinMutex<BTreeSet<usize>> = SpinMutex::new(BTreeSet::new());
    // Box count word stays plain u64 to keep host layout; its read-modify-write holds this lock.
    static BOX_COUNT_LOCK: SpinMutex<()> = SpinMutex::new(());

    pub(crate) fn any_box_marker(tag: u32) -> u64 {
        match tag {
            TAG_INT => ANY_BOX_INT,
            TAG_BOOL => ANY_BOX_BOOL,
            TAG_FLOAT => ANY_BOX_FLOAT,
            TAG_STR => ANY_BOX_STR,
            TAG_UINT => ANY_BOX_UINT,
            _ => 0,
        }
    }

    fn any_box_contains(addr: usize) -> bool {
        if addr == 0 || addr == usize::MAX {
            return false;
        }
        ANY_BOXES_FS.with(|set| set.contains(&addr))
    }

    fn any_box_insert(addr: usize) {
        if addr != 0 && addr != usize::MAX {
            ANY_BOXES_FS.with_mut(|set| {
                set.insert(addr);
            });
        }
    }

    fn any_box_remove(addr: usize) {
        ANY_BOXES_FS.with_mut(|set| {
            set.remove(&addr);
        });
    }

    pub(crate) fn any_box_addr(any: u64) -> Option<usize> {
        if any_inline_tag(any).is_some() {
            let payload = any_inline_payload(any);
            let mut guard = ANY_INLINE_BOX_FS.lock();
            guard[0] = 1;
            guard[1] = payload;
            let addr = guard.as_ptr() as usize;
            drop(guard);
            return Some(addr).filter(|addr| *addr != 0);
        }
        if any < MIN_HEAP_ADDR || any & ANY_BOX_MASK == 0 {
            return None;
        }
        let addr = (any & !ANY_BOX_MASK) as usize;
        if any_box_contains(addr) { Some(addr) } else { None }
    }

    fn box_count_retain(addr: usize) {
        let _guard = BOX_COUNT_LOCK.lock();
        unsafe {
            let at = addr as *mut u64;
            let cur = at.read_unaligned();
            at.write_unaligned(cur.wrapping_add(1));
        }
    }

    fn box_count_release_terminal(addr: usize) -> bool {
        let _guard = BOX_COUNT_LOCK.lock();
        unsafe {
            let at = addr as *mut u64;
            let cur = at.read_unaligned();
            at.write_unaligned(cur.wrapping_sub(1));
            cur == 1
        }
    }

    #[unsafe(no_mangle)]
    pub unsafe extern "C" fn rnx_any_box(tag: u32, payload: u64) -> u64 {
        if any_inline_tag(payload) == Some(tag) {
            return payload;
        }
        if any_inline_tag(payload).is_none() && any_box_addr(payload).is_some() {
            unsafe { rnx_any_retain(payload) };
            return payload;
        }
        let marker = any_box_marker(tag);
        if marker == 0 {
            return payload;
        }
        if let Some(word) = any_inline_encode(tag, payload) {
            return word;
        }
        unsafe {
            let out = rnx_alloc_inner(ANY_BOX_SIZE, 8);
            if out.is_null() {
                return payload;
            }
            if marker == ANY_BOX_STR && payload != 0 && payload % 8 == 0 {
                rnx_retain(payload as *mut u8);
            }
            (out as *mut u64).write_unaligned(1);
            (out.add(8) as *mut u64).write_unaligned(payload);
            any_box_insert(out as usize);
            out as u64 | marker
        }
    }

    #[unsafe(no_mangle)]
    pub unsafe extern "C" fn rnx_any_unbox(any: u64) -> u64 {
        if any_inline_tag(any).is_some() {
            return any_inline_payload(any);
        }
        match any_box_addr(any) {
            Some(addr) => unsafe { ((addr as *const u8).add(8) as *const u64).read_unaligned() },
            None => any,
        }
    }

    #[unsafe(no_mangle)]
    pub unsafe extern "C" fn rnx_any_tag(any: u64) -> u64 {
        if let Some(tag) = any_inline_tag(any) {
            return tag as u64;
        }
        if any_box_addr(any).is_some() {
            match (any & ANY_BOX_MASK) as u32 {
                x if x == ANY_BOX_INT as u32 => TAG_INT as u64,
                x if x == ANY_BOX_BOOL as u32 => TAG_BOOL as u64,
                x if x == ANY_BOX_FLOAT as u32 => TAG_FLOAT as u64,
                x if x == ANY_BOX_UINT as u32 => TAG_UINT as u64,
                _ => TAG_STR as u64,
            }
        } else {
            TAG_PTR as u64
        }
    }

    #[unsafe(no_mangle)]
    pub unsafe extern "C" fn rnx_any_unbox_heap(any: u64) -> u64 {
        if any_inline_tag(any).is_some() {
            return any;
        }
        let payload = match any_box_addr(any) {
            Some(addr) if (any & ANY_BOX_MASK) as u32 == ANY_BOX_STR as u32 => unsafe {
                ((addr as *const u8).add(8) as *const u64).read_unaligned()
            },
            _ => any,
        };
        if payload != 0 && payload % 8 == 0 {
            retain_count(payload as *mut u8);
        }
        payload
    }

    #[unsafe(no_mangle)]
    pub unsafe extern "C" fn rnx_any_release_box(any: u64) {
        if any_inline_tag(any).is_some() {
            return;
        }
        if let Some(addr) = any_box_addr(any) {
            if box_count_release_terminal(addr) {
                unsafe {
                    if any & ANY_BOX_MASK == ANY_BOX_STR {
                        let payload = ((addr as *const u8).add(8) as *const u64).read_unaligned();
                        if payload != 0 && payload % 8 == 0 {
                            rnx_release_str(payload as *mut u8);
                        }
                    }
                    any_box_remove(addr);
                    rnx_free(addr as *mut u8, ANY_BOX_SIZE);
                }
            }
        }
    }

    pub(crate) const HEAP_ARRAY: u64 = 1;
    pub(crate) const HEAP_STR: u64 = 2;
    pub(crate) const HEAP_OBJ: u64 = 3;
    pub(crate) const HEAP_ENUM: u64 = 4;
    pub(crate) const HEAP_BOX: u64 = 5;

    #[derive(Clone, Copy)]
    pub(crate) struct TrackInfo {
        pub(crate) kind: u64,
        pub(crate) aux1: u64,
        pub(crate) aux2: u64,
    }

    static HEAP_TRACK_FS: SpinMutex<BTreeMap<usize, TrackInfo>> = SpinMutex::new(BTreeMap::new());

    // Parity with host_items heap_tracked: read the allocation header first
    // (TRACKED_BIT + kind/align/size validity), which mark_tracked populates for
    // every tracked pointer, then fall back to the registry. The floor previously
    // read only HEAP_TRACK_FS, so a pointer tracked via mark_tracked without an
    // rnx_heap_track registry entry was missed here while the host found it via
    // the header; that diverged rnx_any_retain/release accounting.
    pub(crate) fn heap_tracked(any: u64) -> Option<TrackInfo> {
        if any_inline_tag(any).is_some() || any < MIN_HEAP_ADDR || any & ANY_BOX_MASK != 0 {
            return None;
        }
        if any >> 48 != 0 {
            return None;
        }
        let word = unsafe { ((any as *const u8).sub(8) as *const u64).read_unaligned() };
        if word & TRACKED_BIT != 0 {
            let kind = (word >> HDR_KIND_SHIFT) & 0x7F;
            let align_exp = (word >> 48) & 0xFF;
            let size = word & ((1u64 << 48) - 1);
            if (1..=5).contains(&kind) && (3..=10).contains(&align_exp) && size >= 16 {
                let (aux1, aux2) = unsafe { read_track_aux(any as *const u8) };
                return Some(TrackInfo { kind, aux1, aux2 });
            }
        }
        HEAP_TRACK_FS.with(|map| map.get(&(any as usize)).copied())
    }

    pub(crate) fn heap_kind_of(any: u64) -> Option<u64> {
        heap_tracked(any).map(|t| t.kind)
    }

    #[unsafe(no_mangle)]
    pub unsafe extern "C" fn rnx_heap_track(ptr: *mut u8, kind: u64, aux1: u64, aux2: u64) {
        if ptr.is_null() || kind == 0 {
            return;
        }
        let addr = ptr as usize;
        HEAP_TRACK_FS.with_mut(|map| {
            map.insert(addr, TrackInfo { kind, aux1, aux2 });
        });
        unsafe { super::super::common::mark_tracked(ptr, kind, aux1, aux2) };
    }

    pub(crate) fn heap_untrack(ptr: *mut u8) {
        if ptr.is_null() {
            return;
        }
        let addr = ptr as usize;
        HEAP_TRACK_FS.with_mut(|map| {
            map.remove(&addr);
        });
        unsafe { super::super::common::clear_tracked(ptr) };
    }

    pub(crate) fn heap_destroy(ptr: *mut u8, info: &TrackInfo) {
        unsafe {
            match info.kind {
                HEAP_ARRAY => {
                    let cap = arr_cap(ptr);
                    let len = arr_len(ptr);
                    let data = arr_data(ptr);
                    if info.aux2 != 0 {
                        let run: unsafe extern "C" fn(*mut u8) = core::mem::transmute(info.aux2 as usize);
                        for i in 0..len {
                            run(data.add(i.wrapping_mul(info.aux1 as usize)));
                        }
                    }
                    if !data.is_null() && !arr_data_inline(ptr, data) {
                        rnx_free(data, cap.wrapping_mul(info.aux1 as usize));
                    }
                    rnx_free(ptr, arr_header_size(ptr));
                }
                HEAP_STR => {
                    let len = str_len(ptr);
                    rnx_free(ptr, str_body_size(len));
                }
                HEAP_OBJ | HEAP_ENUM => {
                    if info.aux1 != 0 {
                        let run: unsafe extern "C" fn(*mut u8) = core::mem::transmute(info.aux1 as usize);
                        run(ptr);
                    }
                    rnx_free(ptr, info.aux2 as usize);
                }
                HEAP_BOX => {
                    rnx_closure_dtor(ptr);
                    let ncaps = (ptr.add(16) as *const u64).read_unaligned() as usize;
                    rnx_free(ptr, closure_box_size(ncaps));
                }
                _ => {}
            }
        }
    }

    pub(crate) const CLOSURE_CAPTURE_BASE: usize = 24;

    pub(crate) fn closure_box_size(ncaps: usize) -> usize {
        32usize.wrapping_add(ncaps.wrapping_mul(16))
    }

    unsafe extern "C" fn rnx_closure_dtor(b: *mut u8) {
        unsafe {
            let id = closure_box_id(b);
            let ncaps = (b.add(16) as *const u64).read_unaligned() as usize;
            for i in 0..ncaps {
                let base = b.add(CLOSURE_CAPTURE_BASE).add(i.wrapping_mul(16));
                let tag = (base as *const u64).read_unaligned() as u32;
                let val = (base.add(8) as *const u64).read_unaligned() as *mut u8;
                if tag == TAG_STR {
                    rnx_release_str(val);
                } else if tag == TAG_CLOSURE {
                    rnx_closure_release(val);
                } else if tag == TAG_OBJ || tag == TAG_ARRAY {
                    CLOSURE_DESCS_FS.with_mut(|descs| {
                        descs.remove(&(id, i));
                    });
                    rnx_any_release(val as u64);
                }
            }
        }
    }

    pub(crate) fn closure_box_ncaps(b: *const u8) -> usize {
        if b.is_null() {
            return 0;
        }
        unsafe { (b.add(16) as *const u64).read_unaligned() as usize }
    }

    pub(crate) fn closure_box_id(b: *const u8) -> u64 {
        if b.is_null() {
            return 0;
        }
        unsafe {
            (b.add(24).add(closure_box_ncaps(b).wrapping_mul(16)) as *const u64).read_unaligned()
        }
    }

    #[derive(Clone, Copy)]
    struct CaptureDesc {
        size: usize,
        dtor: usize,
        elem_size: usize,
        elem_dtor: usize,
    }

    static CLOSURE_DESCS_FS: SpinMutex<BTreeMap<(u64, usize), CaptureDesc>> =
        SpinMutex::new(BTreeMap::new());

    static CLOSURE_CODE_FS: SpinMutex<BTreeMap<u64, usize>> = SpinMutex::new(BTreeMap::new());

    // Parity with the host epoch-aware code cache (host_items CLOSURE_REG_EPOCH
    // + CLOSURE_CODE_CACHE). The floor is single-threaded, so a static cache
    // replaces the host thread_local; the epoch is bumped only when an unregister
    // actually removes a global entry, so a register that overwrites a live fid
    // leaves the cache stale and dispatches the stale address exactly as the host
    // does, while an unregister invalidates the cache and dispatches fresh.
    static CLOSURE_REG_EPOCH_FS: SpinMutex<u64> = SpinMutex::new(0);
    static CLOSURE_CODE_CACHE_FS: SpinMutex<(u64, BTreeMap<u64, usize>)> =
        SpinMutex::new((0, BTreeMap::new()));

    // NEXT_CLOSURE_ID_FS spinlock replaces the host AtomicU64, absent on thumbv7em.
    static NEXT_CLOSURE_ID_FS: SpinMutex<u64> = SpinMutex::new(1);

    fn next_closure_id() -> u64 {
        NEXT_CLOSURE_ID_FS.with_mut(|id| {
            let mut cur = *id;
            *id = cur.wrapping_add(1);
            if cur == 0 {
                cur = *id;
                *id = cur.wrapping_add(1);
                if *id == 0 {
                    *id = 1;
                }
            }
            cur
        })
    }

    #[unsafe(no_mangle)]
    pub fn rnx_closure_register(fid: u64, addr: usize) {
        CLOSURE_CODE_FS.with_mut(|code| {
            code.insert(fid, addr);
        });
    }

    // Parity with host_items: unregister removes the global entry and bumps the
    // registration epoch only when it actually removed one, so every thread's
    // code cache is invalidated lazily on the next lookup (epoch mismatch ->
    // clear + refill). This makes retire-then-rebind dispatch the fresh address
    // instead of the stale cached one.
    #[unsafe(no_mangle)]
    pub unsafe extern "C" fn rnx_closure_unregister(fid: u64) {
        let removed = CLOSURE_CODE_FS.with_mut(|code| code.remove(&fid));
        if removed.is_some() {
            CLOSURE_REG_EPOCH_FS.with_mut(|epoch| {
                *epoch = epoch.wrapping_add(1);
            });
        }
    }

    // Parity with host_items closure_code: consult the static code cache under
    // the current registration epoch; on a miss (or epoch change) read the global
    // map and refill the cache, clearing it when the epoch changed or it reached
    // the 1024-entry cap. A register that overwrites a live fid does not bump the
    // epoch, so a cached fid dispatches the stale address (host behavior); an
    // unregister bumps the epoch, invalidating the cache so the next lookup
    // refills fresh.
    pub(crate) fn closure_code(fid: u64) -> Option<usize> {
        let cur = CLOSURE_REG_EPOCH_FS.with(|epoch| *epoch);
        let hit = CLOSURE_CODE_CACHE_FS.with(|cell| {
            if cell.0 == cur {
                cell.1.get(&fid).copied()
            } else {
                None
            }
        });
        if let Some(code) = hit {
            return Some(code);
        }
        let code = CLOSURE_CODE_FS.with(|code| code.get(&fid).copied());
        CLOSURE_CODE_CACHE_FS.with_mut(|cell| {
            if cell.0 != cur || cell.1.len() >= 1024 {
                cell.0 = cur;
                cell.1.clear();
            }
            if let Some(code) = code {
                cell.1.insert(fid, code);
            }
        });
        code
    }

    pub(crate) fn closure_decay_dead(b: *const u8) -> bool {
        if b.is_null() {
            return false;
        }
        unsafe {
            let ncaps = (b.add(16) as *const u64).read_unaligned() as usize;
            if ncaps == 0 {
                return false;
            }
            let base = b
                .add(CLOSURE_CAPTURE_BASE)
                .add((ncaps - 1).wrapping_mul(16));
            if (base as *const u64).read_unaligned() as u32 != TAG_GENREF {
                return false;
            }
            let packed = (base.add(8) as *const u64).read_unaligned();
            genref_get_borrowed(packed).is_null()
        }
    }

    pub(crate) fn closure_args(box_ptr: *const u8) -> Option<(u64, [u64; 8], usize)> {
        if box_ptr.is_null() {
            return None;
        }
        unsafe {
            let fid = (box_ptr.add(8) as *const u64).read_unaligned();
            let ncaps = (box_ptr.add(16) as *const u64).read_unaligned() as usize;
            if ncaps > 8 {
                return None;
            }
            let mut caps = [0u64; 8];
            for i in 0..ncaps {
                let base = box_ptr.add(CLOSURE_CAPTURE_BASE).add(i.wrapping_mul(16));
                let tag = (base as *const u64).read_unaligned() as u32;
                let mut val = (base.add(8) as *const u64).read_unaligned();
                if tag == TAG_GENREF {
                    val = genref_get_borrowed(val) as u64;
                }
                caps[i] = val;
            }
            Some((fid, caps, ncaps))
        }
    }

    pub(crate) fn closure_call(code: usize, caps: &[u64]) -> u64 {
        unsafe {
            match caps.len() {
                0 => {
                    let f: unsafe extern "C" fn() -> u64 = core::mem::transmute(code);
                    f()
                }
                1 => {
                    let f: unsafe extern "C" fn(u64) -> u64 = core::mem::transmute(code);
                    f(caps[0])
                }
                2 => {
                    let f: unsafe extern "C" fn(u64, u64) -> u64 = core::mem::transmute(code);
                    f(caps[0], caps[1])
                }
                3 => {
                    let f: unsafe extern "C" fn(u64, u64, u64) -> u64 = core::mem::transmute(code);
                    f(caps[0], caps[1], caps[2])
                }
                4 => {
                    let f: unsafe extern "C" fn(u64, u64, u64, u64) -> u64 = core::mem::transmute(code);
                    f(caps[0], caps[1], caps[2], caps[3])
                }
                5 => {
                    let f: unsafe extern "C" fn(u64, u64, u64, u64, u64) -> u64 =
                        core::mem::transmute(code);
                    f(caps[0], caps[1], caps[2], caps[3], caps[4])
                }
                6 => {
                    let f: unsafe extern "C" fn(u64, u64, u64, u64, u64, u64) -> u64 =
                        core::mem::transmute(code);
                    f(caps[0], caps[1], caps[2], caps[3], caps[4], caps[5])
                }
                7 => {
                    #[allow(clippy::too_many_arguments)]
                    let f: unsafe extern "C" fn(u64, u64, u64, u64, u64, u64, u64) -> u64 =
                        core::mem::transmute(code);
                    f(caps[0], caps[1], caps[2], caps[3], caps[4], caps[5], caps[6])
                }
                _ => {
                    #[allow(clippy::too_many_arguments)]
                    let f: unsafe extern "C" fn(u64, u64, u64, u64, u64, u64, u64, u64) -> u64 =
                        core::mem::transmute(code);
                    f(caps[0], caps[1], caps[2], caps[3], caps[4], caps[5], caps[6], caps[7])
                }
            }
        }
    }

    // Freestanding loud stub (Part 17): no closure-dispatch floor for the SNI
    // trampoline. Returns SSL_TLSEXT_ERR_NOACK (tls1.h: `#define
    // SSL_TLSEXT_ERR_NOACK 3`) so a server behind this shim proceeds without
    // acknowledging SNI. The TLS pocket is host-only (system libssl); this
    // exists for the part 12/13 export-parity discipline.
    #[unsafe(no_mangle)]
    pub unsafe extern "C" fn __rnx_tls_sni_cb(_ssl: *mut u8, _alert: *mut i32, _arg: *mut u8) -> i32 {
        3
    }

    #[unsafe(no_mangle)]
    pub unsafe extern "C" fn __rnx_tls_sni_cb_addr() -> u64 {
        __rnx_tls_sni_cb as *const () as u64
    }

    #[unsafe(no_mangle)]
    pub unsafe extern "C" fn rnx_closure_invoke0(box_ptr: *mut u8) -> u64 {
        if closure_decay_dead(box_ptr) {
            return 0;
        }
        match closure_args(box_ptr) {
            Some((fid, caps, ncaps)) => match closure_code(fid) {
                Some(code) => closure_call(code, &caps[..ncaps]),
                None => unsafe {
                    rnx_panic(b"unknown closure\0".as_ptr(), "unknown closure".len());
                }
            },
            None => unsafe {
                rnx_panic(b"bad closure\0".as_ptr(), "bad closure".len());
            }
        }
    }

    #[unsafe(no_mangle)]
    pub unsafe extern "C" fn rnx_closure_invoke1(box_ptr: *mut u8, arg: u64) -> u64 {
        if closure_decay_dead(box_ptr) {
            return 0;
        }
        match closure_args(box_ptr) {
            Some((fid, caps, ncaps)) => match closure_code(fid) {
                Some(code) => {
                    let mut full = [0u64; 8];
                    full[0] = arg;
                    full[1..=ncaps].copy_from_slice(&caps[..ncaps]);
                    closure_call(code, &full[..ncaps + 1])
                }
                None => unsafe {
                    rnx_panic(b"unknown closure\0".as_ptr(), "unknown closure".len());
                }
            },
            None => unsafe {
                rnx_panic(b"bad closure\0".as_ptr(), "bad closure".len());
            }
        }
    }

    #[unsafe(no_mangle)]
    pub unsafe extern "C" fn rnx_closure_invoke_many(box_ptr: *mut u8, argv: *const u64, argc: usize) -> u64 {
        if closure_decay_dead(box_ptr) {
            return 0;
        }
        match closure_args(box_ptr) {
            Some((fid, caps, ncaps)) => match closure_code(fid) {
                Some(code) => {
                    if ncaps + argc > 8 {
                        unsafe {
                            rnx_panic(
                                b"callback has too many arguments and captures\0".as_ptr(),
                                "callback has too many arguments and captures".len(),
                            )
                        };
                    }
                    let mut full = [0u64; 8];
                    if argc > 0 {
                        if argv.is_null() {
                            unsafe { rnx_panic(b"callback argument pointer is null\0".as_ptr(), "callback argument pointer is null".len()) };
                        }
                        unsafe {
                            full[..argc].copy_from_slice(core::slice::from_raw_parts(argv, argc))
                        };
                    }
                    full[argc..argc + ncaps].copy_from_slice(&caps[..ncaps]);
                    closure_call(code, &full[..argc + ncaps])
                }
                None => unsafe {
                    rnx_panic(b"unknown closure\0".as_ptr(), "unknown closure".len());
                }
            },
            None => unsafe {
                rnx_panic(b"bad closure\0".as_ptr(), "bad closure".len());
            }
        }
    }

    #[unsafe(no_mangle)]
    pub unsafe extern "C" fn rnx_closure_new(fid: u64, ncaps: usize) -> *mut u8 {
        let size = 32usize.wrapping_add(ncaps.wrapping_mul(16));
        unsafe {
            let out = rnx_alloc(size, 8);
            if out.is_null() {
                return out;
            }
            core::ptr::write_bytes(out, 0, size);
            let id = next_closure_id();
            (out as *mut u32).write_unaligned(1);
            (out.add(8) as *mut u64).write_unaligned(fid);
            (out.add(16) as *mut u64).write_unaligned(ncaps as u64);
            (out.add(24).add(ncaps.wrapping_mul(16)) as *mut u64).write_unaligned(id);
            out
        }
    }

    pub(crate) fn capture_desc_fn(addr: usize) -> Option<unsafe extern "C" fn(*mut u8)> {
        if addr == 0 {
            None
        } else {
            Some(unsafe { core::mem::transmute(addr) })
        }
    }

    fn release_capture(tag: u32, val: *mut u8, d: &CaptureDesc) {
        if val.is_null() {
            return;
        }
        unsafe {
            if tag == TAG_OBJ {
                rnx_release(val, d.size, capture_desc_fn(d.dtor));
            } else if tag == TAG_ARRAY {
                rnx_release_array(val, d.elem_size, capture_desc_fn(d.elem_dtor));
            } else if tag == TAG_CLOSURE {
                rnx_closure_release(val);
            }
        }
    }

    #[unsafe(no_mangle)]
    pub unsafe extern "C" fn rnx_closure_set(
        b: *mut u8,
        idx: usize,
        tag: u64,
        val: u64,
        size: usize,
        dtor: usize,
        elem_size: usize,
        elem_dtor: usize,
    ) {
        if b.is_null() {
            return;
        }
        unsafe {
            let base = b.add(CLOSURE_CAPTURE_BASE).add(idx.wrapping_mul(16));
            let old_tag = (base as *const u64).read_unaligned() as u32;
            if old_tag == TAG_CLOSURE {
                rnx_closure_release((base.add(8) as *const u64).read_unaligned() as *mut u8);
            }
            if old_tag == TAG_OBJ || old_tag == TAG_ARRAY {
                let old_val = (base.add(8) as *const u64).read_unaligned() as *mut u8;
                let key = (closure_box_id(b), idx);
                let old = CLOSURE_DESCS_FS.with_mut(|descs| descs.remove(&key));
                if let Some(old) = old {
                    release_capture(old_tag, old_val, &old);
                }
            }
            (base as *mut u64).write_unaligned(tag);
            (base.add(8) as *mut u64).write_unaligned(val);
            if tag as u32 == TAG_OBJ || tag as u32 == TAG_ARRAY {
                let id = closure_box_id(b);
                CLOSURE_DESCS_FS.with_mut(|descs| {
                    descs.insert(
                        (id, idx),
                        CaptureDesc { size, dtor, elem_size, elem_dtor },
                    );
                });
            }
        }
    }

    #[unsafe(no_mangle)]
    pub unsafe extern "C" fn rnx_closure_release(b: *mut u8) {
        if b.is_null() {
            return;
        }
        unsafe {
            let ncaps = (b.add(16) as *const u64).read_unaligned() as usize;
            rnx_release(b, closure_box_size(ncaps), Some(rnx_closure_dtor));
        }
    }

    pub(crate) struct GenSlot {
        seq: AtomicU32,
        target: AtomicUsize,
        epoch: AtomicU32,
        pins: AtomicU32,
    }

    impl GenSlot {
        fn new() -> GenSlot {
            GenSlot {
                seq: AtomicU32::new(0),
                target: AtomicUsize::new(0),
                epoch: AtomicU32::new(0),
                pins: AtomicU32::new(0),
            }
        }

        fn write(&self, target: usize, epoch: u32) {
            self.seq.fetch_add(1, Ordering::SeqCst);
            self.target.store(target, Ordering::Relaxed);
            self.epoch.store(epoch, Ordering::Relaxed);
            self.seq.fetch_add(1, Ordering::SeqCst);
        }

        fn wait_unpinned(&self) {
            while self.pins.load(Ordering::SeqCst) != 0 {
                core::hint::spin_loop();
            }
        }

        fn read_matching(&self, want_epoch: u32) -> *mut u8 {
            loop {
                let before = self.seq.load(Ordering::Acquire);
                if before % 2 == 1 {
                    core::hint::spin_loop();
                    continue;
                }
                let target = self.target.load(Ordering::Relaxed);
                let epoch = self.epoch.load(Ordering::Relaxed);
                let after = self.seq.load(Ordering::Acquire);
                if before != after {
                    core::hint::spin_loop();
                    continue;
                }
                return if target != 0 && epoch == want_epoch {
                    target as *mut u8
                } else {
                    core::ptr::null_mut()
                };
            }
        }
    }

    pub(crate) const SLOT_POOL: usize = 1024;
    pub(crate) const GENREF_SHARDS: usize = 16;
    pub(crate) const GENREF_MAX_CHUNKS: usize = 256;

    pub(crate) struct SlotTable {
        chunks: Vec<Arc<[GenSlot]>>,
        slot_count: usize,
        free: Vec<u32>,
        by_target: BTreeMap<usize, Vec<u32>>,
    }

    fn new_chunk() -> Arc<[GenSlot]> {
        let slots: Vec<GenSlot> = (0..SLOT_POOL).map(|_| GenSlot::new()).collect();
        Arc::from(slots.into_boxed_slice())
    }

    impl SlotTable {
        const fn new_const() -> SlotTable {
            SlotTable { chunks: Vec::new(), slot_count: 0, free: Vec::new(), by_target: BTreeMap::new() }
        }

        fn ensure_pool(&mut self) {
            if self.chunks.is_empty() {
                let mut free: Vec<u32> = (0..SLOT_POOL as u32).collect();
                free.reverse();
                self.chunks.push(new_chunk());
                self.slot_count = SLOT_POOL;
                self.free = free;
            }
        }

        fn slot_mut_chunk(&mut self, idx: usize) -> Arc<[GenSlot]> {
            self.chunks[idx / SLOT_POOL].clone()
        }

        fn slot_ptr(&self, idx: usize) -> Option<*const GenSlot> {
            if idx >= self.slot_count {
                return None;
            }
            let chunk = self.chunks.get(idx / SLOT_POOL)?;
            Some(unsafe { (Arc::as_ptr(chunk) as *const GenSlot).add(idx % SLOT_POOL) })
        }

        fn create(&mut self, ptr: *mut u8, obj_epoch: u32, shard: u64) -> u64 {
            self.ensure_pool();
            let idx = match self.free.pop() {
                Some(i) => i as usize,
                None => {
                    let idx = self.slot_count;
                    if idx / SLOT_POOL == self.chunks.len() {
                        if idx / SLOT_POOL >= GENREF_MAX_CHUNKS {
                            return 0;
                        }
                        self.chunks.push(new_chunk());
                    }
                    self.slot_count += 1;
                    idx
                }
            };
            let chunk = self.slot_mut_chunk(idx);
            let slot = &chunk[idx % SLOT_POOL];
            let cur_epoch = slot.epoch.load(Ordering::Relaxed);
            let cur_target = slot.target.load(Ordering::Relaxed);
            let fresh = cur_epoch == 0 && cur_target == 0;
            let epoch = if fresh {
                obj_epoch
            } else {
                cur_epoch.wrapping_add(1).max(obj_epoch).max(1)
            };
            slot.write(ptr as usize, epoch);
            self.by_target.entry(ptr as usize).or_default().push(idx as u32);
            let global = idx as u64 * GENREF_SHARDS as u64 + shard;
            ((global + 1) << 32) | (epoch as u64)
        }

        fn invalidate(&mut self, ptr: *mut u8) {
            if ptr.is_null() {
                return;
            }
            let words = ptr as usize;
            let Some(idxs) = self.by_target.remove(&words) else {
                return;
            };
            for i in idxs {
                let chunk = self.slot_mut_chunk(i as usize);
                let slot = &chunk[i as usize % SLOT_POOL];
                let target = slot.target.load(Ordering::Relaxed);
                if target == words {
                    let epoch = slot.epoch.load(Ordering::Relaxed);
                    slot.write(0, epoch.wrapping_add(1).max(1));
                    slot.wait_unpinned();
                    self.free.push(i);
                }
            }
        }
    }

    pub(crate) struct GenrefShard {
        table: SpinMutex<SlotTable>,
    }

    impl GenrefShard {
        const fn new_const() -> GenrefShard {
            GenrefShard { table: SpinMutex::new(SlotTable::new_const()) }
        }
    }

    static GENREF_TABLE_FS: [GenrefShard; GENREF_SHARDS] =
        [const { GenrefShard::new_const() }; GENREF_SHARDS];

    fn genref_shard_for_ptr(ptr: *const u8) -> usize {
        let addr = ptr as usize as u64;
        ((addr.wrapping_mul(0x9E37_79B9_7F4A_7C15)) >> 60) as usize % GENREF_SHARDS
    }

    fn genref_shard_for_packed(packed: u64) -> usize {
        let sid = (packed >> 32) as u32;
        if sid == 0 {
            0
        } else {
            ((sid - 1) % GENREF_SHARDS as u32) as usize
        }
    }

    fn genref_slot_ptr(packed_ref: u64) -> Option<*const GenSlot> {
        let sid = (packed_ref >> 32) as u32;
        if sid == 0 {
            return None;
        }
        let local = ((sid - 1) / GENREF_SHARDS as u32) as usize;
        GENREF_TABLE_FS[genref_shard_for_packed(packed_ref)].table.with(|t| t.slot_ptr(local))
    }

    fn genref_get_retained(packed_ref: u64) -> *mut u8 {
        let want = packed_ref as u32;
        let Some(slot_ptr) = genref_slot_ptr(packed_ref) else {
            return core::ptr::null_mut();
        };
        let slot = unsafe { &*slot_ptr };
        loop {
            let seq1 = slot.seq.load(Ordering::SeqCst);
            if seq1 % 2 == 1 {
                core::hint::spin_loop();
                continue;
            }
            let target = slot.target.load(Ordering::Relaxed);
            let epoch = slot.epoch.load(Ordering::Relaxed);
            if target == 0 || epoch != want {
                if slot.seq.load(Ordering::SeqCst) == seq1 {
                    return core::ptr::null_mut();
                }
                continue;
            }
            slot.pins.fetch_add(1, Ordering::SeqCst);
            let seq2 = slot.seq.load(Ordering::SeqCst);
            let target2 = slot.target.load(Ordering::Relaxed);
            let epoch2 = slot.epoch.load(Ordering::Relaxed);
            if seq2 != seq1 || target2 != target || epoch2 != epoch {
                slot.pins.fetch_sub(1, Ordering::SeqCst);
                continue;
            }
            let ptr = target as *mut u8;
            retain_count(ptr);
            let stable = slot.seq.load(Ordering::SeqCst) == seq1
                && slot.target.load(Ordering::Relaxed) == target
                && slot.epoch.load(Ordering::Relaxed) == epoch;
            slot.pins.fetch_sub(1, Ordering::SeqCst);
            if stable {
                return ptr;
            }
            let cell = ref_count(ptr);
            if cell.load(Ordering::Relaxed) != IMMORTAL {
                cell.fetch_sub(1, Ordering::Release);
            }
        }
    }

    pub(crate) unsafe fn genref_get_borrowed(packed_ref: u64) -> *mut u8 {
        match genref_slot_ptr(packed_ref) {
            Some(slot_ptr) => unsafe { &*slot_ptr }.read_matching(packed_ref as u32),
            None => core::ptr::null_mut(),
        }
    }

    #[unsafe(no_mangle)]
    pub unsafe extern "C" fn rnx_genref_create(ptr: *mut u8) -> u64 {
        if ptr.is_null() {
            return 0;
        }
        let obj_epoch = unsafe { ((ptr as *const u8).add(4) as *const u32).read_unaligned() };
        let shard_idx = genref_shard_for_ptr(ptr);
        GENREF_TABLE_FS[shard_idx].table.with_mut(|t| t.create(ptr, obj_epoch, shard_idx as u64))
    }

    #[unsafe(no_mangle)]
    pub unsafe extern "C" fn rnx_genref_get(packed_ref: u64) -> *mut u8 {
        genref_get_retained(packed_ref)
    }

    #[unsafe(no_mangle)]
    pub unsafe extern "C" fn rnx_genref_get_borrowed(packed_ref: u64) -> *mut u8 {
        unsafe { genref_get_borrowed(packed_ref) }
    }

    #[unsafe(no_mangle)]
    pub unsafe extern "C" fn rnx_genref_invalidate(ptr: *mut u8) {
        if ptr.is_null() {
            return;
        }
        let shard = genref_shard_for_ptr(ptr);
        GENREF_TABLE_FS[shard].table.with_mut(|t| t.invalidate(ptr));
    }

    #[unsafe(no_mangle)]
    pub unsafe extern "C" fn rnx_obj_class(ptr: *const u8) -> u64 {
        if ptr.is_null() {
            return 0;
        }
        if any_inline_tag(ptr as u64).is_some() {
            return 0;
        }
        if any_box_addr(ptr as u64).is_some() {
            return 0;
        }
        let addr = ptr as u64;
        if addr < MIN_HEAP_ADDR || addr >> 48 != 0 {
            return 0;
        }
        let word = unsafe { ((ptr.add(8)) as *const u64).read_unaligned() };
        if word & (1u64 << 63) != 0 {
            return 0;
        }
        word
    }

    // The host versions use AtomicU64/AtomicI64 and thread locals. These
    // replacements hold the same words under spinning locks.
    static PENDING_ERROR_FS: SpinMutex<u64> = SpinMutex::new(0);
    static PENDING_ERROR_HANDLE_FS: SpinMutex<i64> = SpinMutex::new(0);
    static PENDING_FATAL_FS: SpinMutex<Option<(String, u32, u32)>> = SpinMutex::new(None);
    static LAST_FATAL_TRACE_FS: SpinMutex<Option<String>> = SpinMutex::new(None);
    static TYPE_NAMES_FS: SpinMutex<BTreeMap<u64, Arc<str>>> = SpinMutex::new(BTreeMap::new());

    pub(crate) fn set_pending_error(reason: &str, error: i64) {
        let ptr = alloc_str(reason) as u64;
        if ptr != 0 {
            PENDING_ERROR_FS.with_mut(|held| *held = ptr);
        }
        PENDING_ERROR_HANDLE_FS.with_mut(|held| *held = error);
    }

    pub(crate) fn resolve_error_handle(error: i64) -> i64 {
        if error > 0 { error } else { 0 }
    }

    #[inline]
    pub(crate) fn error_is_object(w: u64) -> bool {
        w & 1 == 1
    }

    #[unsafe(no_mangle)]
    pub unsafe extern "C" fn rnx_error_set(payload: u64) {
        PENDING_ERROR_FS.with_mut(|held| *held = payload);
        PENDING_ERROR_HANDLE_FS.with_mut(|held| *held = 0);
    }

    #[unsafe(no_mangle)]
    pub unsafe extern "C" fn rnx_error_take() -> u64 {
        PENDING_ERROR_FS.with_mut(|held| core::mem::replace(held, 0))
    }

    fn capture_fatal_backtrace() -> Option<String> {
        None
    }

    #[unsafe(no_mangle)]
    pub unsafe extern "C" fn rnx_fatal_span(msg: *const u8, start: u64, end: u64) {
        if msg.is_null() {
            return;
        }
        let text = native_str(msg);
        if super::super::export::export_depth() > 0 {
            super::super::export::export_trap(text);
        }
        PENDING_FATAL_FS.with_mut(|held| {
            if held.is_none() {
                LAST_FATAL_TRACE_FS.with_mut(|trace| {
                    if trace.is_none() {
                        *trace = capture_fatal_backtrace();
                    }
                });
                *held = Some((text, start as u32, end as u32));
            }
        });
    }

    pub(crate) fn take_fatal() -> Option<(String, u32, u32)> {
        PENDING_FATAL_FS.with_mut(|held| held.take())
    }

    pub(crate) fn take_fatal_trace() -> Option<String> {
        LAST_FATAL_TRACE_FS.with_mut(|held| held.take())
    }

    pub(crate) fn fatal_trace() -> Option<String> {
        LAST_FATAL_TRACE_FS.with(|held| held.clone())
    }

    #[unsafe(no_mangle)]
    pub unsafe extern "C" fn rnx_report_fatal() -> i32 {
        match take_fatal() {
            None => 0,
            Some((_msg, _, _)) => 1,
        }
    }

    pub(crate) fn type_name_get(idx: u64) -> Option<Arc<str>> {
        TYPE_NAMES_FS.with(|names| names.get(&idx).cloned())
    }

    pub(crate) fn type_name_insert(idx: u64, name: &str) {
        TYPE_NAMES_FS.with_mut(|names| {
            names.entry(idx).or_insert_with(|| Arc::<str>::from(name));
        });
    }

    #[unsafe(no_mangle)]
    pub unsafe extern "C" fn rnx_report_uncaught(w: u64) -> i32 {
        if w == 0 {
            return 0;
        }
        let msg = if error_is_object(w) {
            let id = unsafe { rnx_obj_class((w ^ 1) as *const u8) };
            if id == 0 {
                "<object>".to_string()
            } else {
                type_name_get(id).map(|name| name.to_string()).unwrap_or_else(|| "<object>".to_string())
            }
        } else {
            String::from_utf8_lossy(str_bytes(w as *const u8)).into_owned()
        };
        // Host prints "Uncaught exception: {msg}" to stderr (eprintln appends a
        // newline). The floor writes the host-identical line through the console
        // hook (the stub io serial writer); the stream is the freestanding console
        // rather than stderr, per the optional REQ-RT-03 console hook.
        let line = format!("Uncaught exception: {}\n", msg);
        unsafe {
            super::super::io::rnx_print_str(line.as_ptr(), line.len());
        }
        // Host consumes the pending-error handle: swap it to 0, then if a handle
        // was pending, print its native trace and release the record. The floor
        // has the handle slot and the record release but not error_native_trace_text
        // (host error.rs), so the native-trace text is a remaining intentional
        // delta (no trace/backtrace on the floor, consistent with the Part 12 list);
        // the record is still released so the pending handle does not leak.
        let handle = PENDING_ERROR_HANDLE_FS.with_mut(|held| core::mem::replace(held, 0));
        if handle > 0 {
            super::super::error::do_release(handle);
        }
        if !error_is_object(w) {
            unsafe { rnx_release_str(w as *mut u8) };
        }
        1
    }

    static ERROR_NAMES_FS: SpinMutex<BTreeMap<u64, u64>> = SpinMutex::new(BTreeMap::new());

    #[unsafe(no_mangle)]
    pub unsafe extern "C" fn rnx_error_class(w: u64) -> u64 {
        if !error_is_object(w) {
            return 0;
        }
        unsafe { rnx_obj_class((w ^ 1) as *const u8) }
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
    pub unsafe extern "C" fn rnx_error_str(w: u64) -> *mut u8 {
        if error_is_object(w) {
            let id = unsafe { rnx_obj_class((w ^ 1) as *const u8) };
            if id == 0 {
                return alloc_str("<object>");
            }
            let cached = ERROR_NAMES_FS.with(|names| names.get(&id).copied());
            if let Some(p) = cached {
                return p as *mut u8;
            }
            let p = match type_name_get(id) {
                Some(name) => alloc_str(&name) as u64,
                None => alloc_str("<object>") as u64,
            };
            ERROR_NAMES_FS.with_mut(|names| { names.insert(id, p); });
            return p as *mut u8;
        }
        if w == 0 {
            return alloc_str("");
        }
        w as *mut u8
    }

    #[unsafe(no_mangle)]
    pub unsafe extern "C" fn rnx_error_release(w: u64) {
        if w == 0 {
            return;
        }
        if error_is_object(w) {
            unsafe { rnx_any_release(w ^ 1) };
        } else {
            unsafe { rnx_release_str(w as *mut u8) };
        }
    }

    #[unsafe(no_mangle)]
    pub unsafe extern "C" fn rnx_note_type(idx: u64, name: *const u8) {
        if name.is_null() || type_name_get(idx).is_some() {
            return;
        }
        let text = native_str(name);
        type_name_insert(idx, &text);
    }

    #[unsafe(no_mangle)]
    pub unsafe extern "C" fn rnx_type_name(idx: u64) -> *mut u8 {
        match type_name_get(idx) {
            Some(name) => alloc_str(&name),
            None => alloc_str("Unknown"),
        }
    }

    #[unsafe(no_mangle)]
    pub unsafe extern "C" fn rnx_typeof_any(val: u64) -> *mut u8 {
        unsafe {
            let tag = rnx_any_tag(val);
            if tag == TAG_INT as u64 {
                return alloc_str("Int");
            }
            if tag == TAG_UINT as u64 {
                return alloc_str("UInt");
            }
            if tag == TAG_BOOL as u64 {
                return alloc_str("Bool");
            }
            if tag == TAG_FLOAT as u64 {
                return alloc_str("Float");
            }
            if tag == TAG_STR as u64 {
                return alloc_str("String");
            }
            let idx = rnx_obj_class(val as *const u8);
            if idx == 0 {
                return alloc_str("Unknown");
            }
            rnx_type_name(idx)
        }
    }

    fn trial_read_word(ptr: *const u8, off: usize) -> u64 {
        unsafe { (ptr.add(off) as *const u64).read_unaligned() }
    }

    fn trial_edge_target(word: u64, index: &BTreeMap<usize, usize>) -> Option<usize> {
        if word == 0 || any_inline_tag(word).is_some() {
            return None;
        }
        let addr = word as usize;
        if index.contains_key(&addr) {
            return Some(addr);
        }
        if !unsafe { genref_get_borrowed(word) }.is_null() {
            return None;
        }
        let box_addr = any_box_addr(word)?;
        if word & ANY_BOX_MASK == 0 {
            return None;
        }
        let payload = trial_read_word(box_addr as *const u8, 8) as usize;
        if index.contains_key(&payload) {
            Some(payload)
        } else {
            None
        }
    }

    // Dry run only: a suspect may still be reachable from roots this pass
    // cannot enumerate, so suspects are reported here, never freed.
    pub(crate) fn heap_cycle_suspects_dry_run() -> Vec<usize> {
        heap_cycle_suspects_dry_run_with_roots(&[])
    }

    pub(crate) fn heap_cycle_suspects_dry_run_with_roots(roots: &[usize]) -> Vec<usize> {
        let mut nodes: Vec<(usize, TrackInfo)> = HEAP_TRACK_FS.with(|map| {
            map.iter()
                .filter(|&(&addr, _)| {
                    addr >= MIN_HEAP_ADDR as usize
                        && ref_count(addr as *mut u8).load(Ordering::Relaxed) != IMMORTAL
                })
                .map(|(&addr, &info)| (addr, info))
                .collect()
        });
        nodes.sort_unstable_by_key(|&(addr, _)| addr);
        let mut index: BTreeMap<usize, usize> = BTreeMap::new();
        for (i, &(addr, _)) in nodes.iter().enumerate() {
            index.insert(addr, i);
        }
        let real: Vec<u32> = nodes
            .iter()
            .map(|&(addr, _)| ref_count(addr as *mut u8).load(Ordering::Relaxed))
            .collect();
        let mut trial = real.clone();
        let mut edges: Vec<Vec<usize>> = vec![Vec::new(); nodes.len()];
        for (src, &(addr, info)) in nodes.iter().enumerate() {
            let ptr = addr as *const u8;
            let visit = |word: u64, trial: &mut Vec<u32>, out: &mut Vec<usize>| {
                if let Some(target) = trial_edge_target(word, &index) {
                    let ti = index[&target];
                    trial[ti] = trial[ti].saturating_sub(1);
                    out.push(ti);
                }
            };
            match info.kind {
                HEAP_ARRAY if info.aux1 == 8 => {
                    let data = arr_data(ptr);
                    if !data.is_null() {
                        for i in 0..arr_len(ptr) {
                            let word = trial_read_word(data, i.wrapping_mul(8));
                            visit(word, &mut trial, &mut edges[src]);
                        }
                    }
                }
                HEAP_OBJ => {
                    let size = info.aux2 as usize;
                    let mut off = 16usize;
                    while off + 8 <= size {
                        let word = trial_read_word(ptr, off);
                        visit(word, &mut trial, &mut edges[src]);
                        off += 8;
                    }
                }
                HEAP_ENUM => {
                    let size = info.aux2 as usize;
                    let mut off = 24usize;
                    while off + 8 <= size {
                        let word = trial_read_word(ptr, off);
                        visit(word, &mut trial, &mut edges[src]);
                        off += 8;
                    }
                }
                HEAP_BOX => {
                    let ncaps = closure_box_ncaps(ptr);
                    if ncaps
                        .checked_mul(16)
                        .and_then(|n| n.checked_add(CLOSURE_CAPTURE_BASE))
                        .is_some()
                        && ncaps <= 65536
                    {
                        for i in 0..ncaps {
                            let base = CLOSURE_CAPTURE_BASE + i.wrapping_mul(16);
                            let tag = trial_read_word(ptr, base) as u32;
                            if tag == TAG_GENREF {
                                continue;
                            }
                            if matches!(tag, x if x == TAG_OBJ || x == TAG_ARRAY || x == TAG_CLOSURE || x == TAG_STR || x == TAG_PTR)
                            {
                                let word = trial_read_word(ptr, base + 8);
                                visit(word, &mut trial, &mut edges[src]);
                            }
                        }
                    }
                }
                _ => {}
            }
        }
        let mut live = vec![false; nodes.len()];
        let mut stack: Vec<usize> = Vec::new();
        for &word in roots {
            if let Some(target) = trial_edge_target(word as u64, &index) {
                stack.push(index[&target]);
            }
        }
        while let Some(i) = stack.pop() {
            if live[i] {
                continue;
            }
            live[i] = true;
            stack.extend_from_slice(&edges[i]);
        }
        nodes
            .iter()
            .enumerate()
            .filter(|(i, _)| trial[*i] == 0 && real[*i] > 0 && !live[*i])
            .map(|(_, &(addr, _))| addr)
            .collect()
    }

    #[unsafe(no_mangle)]
    pub unsafe extern "C" fn rnx_debug_cycle_suspects_dry_run(out: *mut u64, cap: usize) -> i64 {
        let suspects = heap_cycle_suspects_dry_run();
        if !out.is_null() {
            for (i, &addr) in suspects.iter().take(cap).enumerate() {
                unsafe { out.add(i).write(addr as u64) };
            }
        }
        suspects.len() as i64
    }

    #[unsafe(no_mangle)]
    pub unsafe extern "C" fn rnx_any_retain(any: u64) {
        if any_inline_tag(any).is_some() {
            return;
        }
        if let Some(addr) = any_box_addr(any) {
            box_count_retain(addr);
            return;
        }
        if heap_tracked(any).is_some() {
            retain_count(any as *mut u8);
        }
    }

    #[unsafe(no_mangle)]
    pub unsafe extern "C" fn rnx_any_release(any: u64) {
        if any_inline_tag(any).is_some() {
            return;
        }
        if let Some(addr) = any_box_addr(any) {
            if box_count_release_terminal(addr) {
                unsafe {
                    if any & ANY_BOX_MASK == ANY_BOX_STR {
                        let payload = ((addr as *const u8).add(8) as *const u64).read_unaligned();
                        if payload != 0 && payload % 8 == 0 {
                            rnx_release_str(payload as *mut u8);
                        }
                    }
                    any_box_remove(addr);
                    rnx_free(addr as *mut u8, ANY_BOX_SIZE);
                }
            }
            return;
        }
        let info = match heap_tracked(any) {
            Some(t) => t,
            None => return,
        };
        let ptr = any as *mut u8;
        if !release_count(ptr) {
            return;
        }
        heap_untrack(ptr);
        heap_destroy(ptr, &info);
    }

    pub struct ByteBufferState {
        pub data: Vec<u8>,
    }

    pub(crate) fn bytes_state(buf: *mut u8) -> &'static mut ByteBufferState {
        if buf.is_null() {
            unsafe {
                rnx_panic(b"null byte buffer\0".as_ptr(), "null byte buffer".len());
            }
        }
        unsafe { &mut *(buf as *mut ByteBufferState) }
    }

    pub(crate) fn bytes_range(buf: *mut u8, off: i64, size: i64) -> (usize, usize) {
        let st = bytes_state(buf);
        if off < 0 || size < 0 {
            unsafe {
                rnx_panic(b"byte buffer out of bounds\0".as_ptr(), "byte buffer out of bounds".len());
            }
        }
        let start = off as usize;
        let end = start.saturating_add(size as usize);
        if end > st.data.len() {
            unsafe {
                rnx_panic(b"byte buffer out of bounds\0".as_ptr(), "byte buffer out of bounds".len());
            }
        }
        (start, end)
    }

    pub fn bytes_alloc_impl(cap: i64) -> *mut u8 {
        if cap < 0 {
            unsafe {
                rnx_panic(b"negative byte buffer capacity\0".as_ptr(), "negative byte buffer capacity".len());
            }
        }
        Box::into_raw(Box::new(ByteBufferState { data: vec![0u8; cap as usize] })) as *mut u8
    }

    pub fn bytes_len_impl(buf: *mut u8) -> i64 {
        bytes_state(buf).data.len() as i64
    }

    pub fn bytes_free_impl(buf: *mut u8) {
        if buf.is_null() {
            return;
        }
        unsafe {
            drop(Box::from_raw(buf as *mut ByteBufferState));
        }
    }

    pub fn bytes_copy_within_impl(buf: *mut u8, target: i64, start: i64, end: i64) {
        let (s, e) = bytes_range(buf, start, end - start);
        let len = e - s;
        let (t, te) = bytes_range(buf, target, len as i64);
        let st = bytes_state(buf);
        st.data.copy_within(s..e, t);
        let _ = te;
    }

    pub fn bytes_read_impl(buf: *mut u8, off: i64, size: i64) -> u64 {
        let (s, e) = bytes_range(buf, off, size);
        let st = bytes_state(buf);
        let mut v: u64 = 0;
        for (i, b) in st.data[s..e].iter().enumerate() {
            v |= (*b as u64) << (8 * i);
        }
        v
    }

    pub fn bytes_read_be_impl(buf: *mut u8, off: i64, size: i64) -> u64 {
        let (s, e) = bytes_range(buf, off, size);
        let st = bytes_state(buf);
        let mut v: u64 = 0;
        for b in st.data[s..e].iter() {
            v = (v << 8) | (*b as u64);
        }
        v
    }

    pub fn bytes_write_impl(buf: *mut u8, off: i64, size: i64, val: u64) {
        let (s, e) = bytes_range(buf, off, size);
        let st = bytes_state(buf);
        for (i, slot) in st.data[s..e].iter_mut().enumerate() {
            *slot = ((val >> (8 * i)) & 0xFF) as u8;
        }
    }

    pub fn bytes_write_be_impl(buf: *mut u8, off: i64, size: i64, val: u64) {
        let (s, e) = bytes_range(buf, off, size);
        let st = bytes_state(buf);
        let n = e - s;
        for (i, slot) in st.data[s..e].iter_mut().enumerate() {
            *slot = ((val >> (8 * (n - 1 - i))) & 0xFF) as u8;
        }
    }

    pub fn bytes_read_string_impl(buf: *mut u8, off: i64, len: i64) -> String {
        let (s, e) = bytes_range(buf, off, len);
        String::from_utf8_lossy(&bytes_state(buf).data[s..e]).into_owned()
    }

    pub fn bytes_write_string_impl(buf: *mut u8, off: i64, text: &[u8]) -> i64 {
        let (s, e) = bytes_range(buf, off, text.len() as i64);
        bytes_state(buf).data[s..e].copy_from_slice(text);
        text.len() as i64
    }

    #[unsafe(no_mangle)]
    pub unsafe extern "C" fn rnx_bytes_alloc(cap: i64) -> *mut u8 {
        bytes_alloc_impl(cap)
    }

    #[unsafe(no_mangle)]
    pub unsafe extern "C" fn rnx_bytes_free(buf: *mut u8) {
        bytes_free_impl(buf)
    }

    #[unsafe(no_mangle)]
    pub unsafe extern "C" fn rnx_bytes_len(buf: *mut u8) -> i64 {
        bytes_len_impl(buf)
    }

    #[unsafe(no_mangle)]
    pub unsafe extern "C" fn rnx_bytes_data(buf: *mut u8) -> *mut u8 {
        bytes_state(buf).data.as_mut_ptr()
    }

    #[unsafe(no_mangle)]
    pub unsafe extern "C" fn rnx_bytes_cap(buf: *mut u8) -> i64 {
        bytes_len_impl(buf)
    }

    #[unsafe(no_mangle)]
    pub unsafe extern "C" fn rnx_bytes_copy_within(buf: *mut u8, target: i64, start: i64, end: i64) {
        bytes_copy_within_impl(buf, target, start, end)
    }

    #[unsafe(no_mangle)]
    pub unsafe extern "C" fn rnx_bytes_to_array(buf: *mut u8) -> *mut u8 {
        let st = bytes_state(buf);
        let out = unsafe { rnx_array_new(st.data.len(), 8) };
        if out.is_null() {
            return out;
        }
        let data = arr_data(out);
        if !data.is_null() {
            for (i, b) in st.data.iter().enumerate() {
                unsafe { (data.add(i * 8) as *mut i64).write_unaligned(*b as i64) };
            }
        }
        arr_write(out, st.data.len(), st.data.len(), data);
        out
    }

    #[unsafe(no_mangle)]
    pub unsafe extern "C" fn rnx_bytes_from_array(arr: *const u8) -> *mut u8 {
        let len = arr_len(arr);
        let out = bytes_alloc_impl(len as i64);
        let data = arr_data(arr);
        if !data.is_null() {
            let st = bytes_state(out);
            for i in 0..len {
                let v = unsafe { (data.add(i * 8) as *const i64).read_unaligned() };
                st.data[i] = v as u8;
            }
        }
        out
    }

    bytes_read_int!(rnx_bytes_read_u8, rnx_bytes_read_u8_be, 1, zero_extend);
    bytes_read_int!(rnx_bytes_read_i8, rnx_bytes_read_i8_be, 1, sign_extend);
    bytes_read_int!(rnx_bytes_read_u16le, rnx_bytes_read_u16be, 2, zero_extend);
    bytes_read_int!(rnx_bytes_read_i16le, rnx_bytes_read_i16be, 2, sign_extend);
    bytes_read_int!(rnx_bytes_read_u32le, rnx_bytes_read_u32be, 4, zero_extend);
    bytes_read_int!(rnx_bytes_read_i32le, rnx_bytes_read_i32be, 4, sign_extend);
    bytes_read_int!(rnx_bytes_read_i64le, rnx_bytes_read_i64be, 8, sign_extend);

    bytes_write_int!(rnx_bytes_write_u8, rnx_bytes_write_u8_be, 1);
    bytes_write_int!(rnx_bytes_write_u16le, rnx_bytes_write_u16be, 2);
    bytes_write_int!(rnx_bytes_write_u32le, rnx_bytes_write_u32be, 4);
    bytes_write_int!(rnx_bytes_write_u64le, rnx_bytes_write_u64be, 8);

    #[unsafe(no_mangle)]
    pub unsafe extern "C" fn rnx_bytes_read_f32le(buf: *mut u8, off: i64) -> u64 {
        let bits = bytes_read_impl(buf, off, 4) as u32;
        (f32::from_bits(bits) as f64).to_bits()
    }

    #[unsafe(no_mangle)]
    pub unsafe extern "C" fn rnx_bytes_read_f32be(buf: *mut u8, off: i64) -> u64 {
        let bits = bytes_read_be_impl(buf, off, 4) as u32;
        (f32::from_bits(bits) as f64).to_bits()
    }

    #[unsafe(no_mangle)]
    pub unsafe extern "C" fn rnx_bytes_read_f64le(buf: *mut u8, off: i64) -> u64 {
        bytes_read_impl(buf, off, 8)
    }

    #[unsafe(no_mangle)]
    pub unsafe extern "C" fn rnx_bytes_read_f64be(buf: *mut u8, off: i64) -> u64 {
        bytes_read_be_impl(buf, off, 8)
    }

    #[unsafe(no_mangle)]
    pub unsafe extern "C" fn rnx_bytes_write_f32le(buf: *mut u8, off: i64, bits: u64) {
        let v = f64::from_bits(bits) as f32;
        bytes_write_impl(buf, off, 4, v.to_bits() as u64)
    }

    #[unsafe(no_mangle)]
    pub unsafe extern "C" fn rnx_bytes_write_f32be(buf: *mut u8, off: i64, bits: u64) {
        let v = f64::from_bits(bits) as f32;
        bytes_write_be_impl(buf, off, 4, v.to_bits() as u64)
    }

    #[unsafe(no_mangle)]
    pub unsafe extern "C" fn rnx_bytes_write_f64le(buf: *mut u8, off: i64, bits: u64) {
        bytes_write_impl(buf, off, 8, bits)
    }

    #[unsafe(no_mangle)]
    pub unsafe extern "C" fn rnx_bytes_write_f64be(buf: *mut u8, off: i64, bits: u64) {
        bytes_write_be_impl(buf, off, 8, bits)
    }

    #[unsafe(no_mangle)]
    pub unsafe extern "C" fn rnx_bytes_read_string(buf: *mut u8, off: i64, len: i64) -> *mut u8 {
        let text = bytes_read_string_impl(buf, off, len);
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

    #[unsafe(no_mangle)]
    pub unsafe extern "C" fn rnx_bytes_write_string(buf: *mut u8, off: i64, s: *const u8) -> i64 {
        bytes_write_string_impl(buf, off, str_bytes(s))
    }

    pub const GKEY_INT: u8 = 1;
    pub const GKEY_FLOAT: u8 = 2;
    pub const GKEY_BOOL: u8 = 3;
    pub const GKEY_STR: u8 = 4;
    pub const GKEY_OBJ: u8 = 5;

    #[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
    pub struct GKey {
        pub kind: u8,
        pub bits: u64,
        pub text: Option<String>,
    }

    #[derive(Clone, Debug)]
    pub struct GVal {
        pub kind: u8,
        pub bits: u64,
    }

    pub(crate) const GMAP_INDEX_THRESHOLD: usize = 8;

    pub struct GenericMapState {
        inner: SpinMutex<GenericMapStateInner>,
    }

    // alloc has no stable HashMap; the host SplitMix index is lookup-only
    // (iteration reads entries in insertion order), so BTreeMap preserves
    // observable order exactly.
    pub(crate) struct GenericMapStateInner {
        pub(crate) entries: Vec<GEntry>,
        pub(crate) index: Option<BTreeMap<GKey, usize>>,
        pub(crate) count: usize,
    }

    pub(crate) struct GEntry {
        #[allow(dead_code)]
        pub(crate) key: GKey,
        pub(crate) krepr: u64,
        pub(crate) val: GVal,
        pub(crate) active: bool,
    }

    pub(crate) fn gkey_canon_float(bits: u64) -> u64 {
        if f64::from_bits(bits).is_nan() {
            f64::NAN.to_bits()
        } else {
            bits
        }
    }

    pub(crate) fn gkey_of(rep: u64) -> GKey {
        if let Some(tag) = any_inline_tag(rep) {
            return match tag {
                TAG_INT => GKey { kind: GKEY_INT, bits: any_inline_payload(rep), text: None },
                TAG_BOOL => GKey { kind: GKEY_BOOL, bits: any_inline_payload(rep), text: None },
                _ => GKey { kind: GKEY_OBJ, bits: rep, text: None },
            };
        }
        if rep & ANY_BOX_MASK == 0 {
            return GKey { kind: GKEY_OBJ, bits: rep, text: None };
        }
        match any_box_addr(rep) {
            Some(addr) => {
                let payload = unsafe { ((addr as *const u8).add(8) as *const u64).read_unaligned() };
                match (rep & ANY_BOX_MASK) as u32 {
                    x if x == ANY_BOX_INT as u32 => GKey { kind: GKEY_INT, bits: payload, text: None },
                    x if x == ANY_BOX_BOOL as u32 => GKey { kind: GKEY_BOOL, bits: payload & 1, text: None },
                    x if x == ANY_BOX_FLOAT as u32 => {
                        GKey { kind: GKEY_FLOAT, bits: gkey_canon_float(payload), text: None }
                    }
                    _ => {
                        let text = native_str(payload as *const u8);
                        let bits = fnv1a(&text);
                        GKey { kind: GKEY_STR, bits, text: Some(text) }
                    }
                }
            }
            None => GKey { kind: GKEY_OBJ, bits: rep, text: None },
        }
    }

    pub(crate) fn gval_of(rep: u64) -> GVal {
        if let Some(tag) = any_inline_tag(rep) {
            let kind = match tag {
                TAG_INT => GKEY_INT,
                TAG_BOOL => GKEY_BOOL,
                _ => GKEY_OBJ,
            };
            return GVal { kind, bits: rep };
        }
        if rep & ANY_BOX_MASK == 0 {
            return GVal { kind: GKEY_OBJ, bits: rep };
        }
        match any_box_addr(rep) {
            Some(_) => {
                let kind = match (rep & ANY_BOX_MASK) as u32 {
                    x if x == ANY_BOX_INT as u32 => GKEY_INT,
                    x if x == ANY_BOX_BOOL as u32 => GKEY_BOOL,
                    x if x == ANY_BOX_FLOAT as u32 => GKEY_FLOAT,
                    _ => GKEY_STR,
                };
                GVal { kind, bits: rep }
            }
            None => GVal { kind: GKEY_OBJ, bits: rep },
        }
    }

    pub(crate) fn gval_is_box(v: &GVal) -> bool {
        v.bits != 0 && any_inline_tag(v.bits).is_none() && any_box_addr(v.bits).is_some()
    }

    pub(crate) fn gval_retain(v: &GVal) {
        if any_inline_tag(v.bits).is_some() {
            return;
        }
        if v.bits < MIN_HEAP_ADDR {
            return;
        }
        if gval_is_box(v) {
            unsafe { rnx_any_retain(v.bits) };
            return;
        }
        if v.bits != 0 && heap_tracked(v.bits).is_some() {
            unsafe { rnx_any_retain(v.bits) };
        }
    }

    pub(crate) fn gkey_retain(krepr: u64) {
        if any_inline_tag(krepr).is_some() {
            return;
        }
        if krepr < MIN_HEAP_ADDR {
            return;
        }
        if krepr != 0 && any_box_addr(krepr).is_some() {
            unsafe { rnx_any_retain(krepr) };
            return;
        }
        if krepr != 0 && heap_tracked(krepr).is_some() {
            unsafe { rnx_any_retain(krepr) };
        }
    }

    pub(crate) fn gkey_release(krepr: u64) {
        if any_inline_tag(krepr).is_some() {
            return;
        }
        if krepr < MIN_HEAP_ADDR {
            return;
        }
        if krepr != 0 && any_box_addr(krepr).is_some() {
            unsafe { rnx_any_release(krepr) };
            return;
        }
        if krepr != 0 && heap_tracked(krepr).is_some() {
            unsafe { rnx_any_release(krepr) };
        }
    }

    pub(crate) fn gval_release(v: &GVal) {
        if any_inline_tag(v.bits).is_some() {
            return;
        }
        if v.bits < MIN_HEAP_ADDR {
            return;
        }
        if gval_is_box(v) {
            unsafe { rnx_any_release(v.bits) };
            return;
        }
        if v.bits != 0 && heap_tracked(v.bits).is_some() {
            unsafe { rnx_any_release(v.bits) };
        }
    }

    pub(crate) fn fnv1a(key: &str) -> u64 {
        fnv1a_bytes(key.as_bytes())
    }

    pub(crate) fn fnv1a_bytes(key: &[u8]) -> u64 {
        let mut h: u64 = 0xCBF29CE484222325;
        for b in key {
            h ^= u64::from(*b);
            h = h.wrapping_mul(0x100000001B3);
        }
        h
    }

    impl GenericMapState {
        pub fn new() -> GenericMapState {
            GenericMapState {
                inner: SpinMutex::new(GenericMapStateInner {
                    entries: Vec::new(),
                    index: None,
                    count: 0,
                }),
            }
        }

        fn read<R>(&self, f: impl FnOnce(&GenericMapStateInner) -> R) -> R {
            let inner = self.inner.lock();
            f(&inner)
        }

        fn write<R>(&self, f: impl FnOnce(&mut GenericMapStateInner) -> R) -> R {
            let mut inner = self.inner.lock();
            f(&mut *inner)
        }

        pub fn set(&self, krepr: u64, vrepr: u64) {
            self.write(|st| st.set_inner(krepr, vrepr));
        }

        pub fn get(&self, krepr: u64) -> Option<u64> {
            self.read(|st| st.get_inner(krepr))
        }

        pub fn has(&self, krepr: u64) -> bool {
            self.read(|st| st.has_inner(krepr))
        }

        pub fn delete(&self, krepr: u64) -> bool {
            self.write(|st| st.delete_inner(krepr))
        }

        pub fn len(&self) -> usize {
            self.read(|st| st.count)
        }

        pub fn clear(&self) {
            self.write(|st| st.clear_inner());
        }

        pub fn live_key_reprs(&self) -> Vec<u64> {
            self.read(|st| {
                let mut out = Vec::with_capacity(st.count);
                for e in st.entries.iter().filter(|e| e.active) {
                    gkey_retain(e.krepr);
                    out.push(e.krepr);
                }
                out
            })
        }

        pub fn live_vals(&self) -> Vec<u64> {
            self.read(|st| {
                let mut out = Vec::with_capacity(st.count);
                for e in st.entries.iter().filter(|e| e.active) {
                    gval_retain(&e.val);
                    out.push(e.val.bits);
                }
                out
            })
        }

        pub fn next_active_from(&self, pos: usize) -> Option<usize> {
            self.read(|st| (pos..st.entries.len()).find(|&i| st.entries[i].active))
        }

        pub fn key_repr_at(&self, idx: usize) -> Option<u64> {
            self.read(|st| {
                let e = st.entries.get(idx)?;
                if e.active {
                    gkey_retain(e.krepr);
                    Some(e.krepr)
                } else {
                    None
                }
            })
        }
    pub(crate) fn take_all(&self) -> Vec<GEntry> {
        self.write(|st| {
            let entries = core::mem::replace(&mut st.entries, Vec::new());
            st.index = None;
            st.count = 0;
            entries
        })
    }

    pub fn snapshot(&self) -> Vec<(u64, u64)> {
        self.read(|st| {
            let mut out = Vec::with_capacity(st.count);
            for e in st.entries.iter().filter(|e| e.active) {
                gkey_retain(e.krepr);
                gval_retain(&e.val);
                out.push((e.krepr, e.val.bits));
            }
            out
        })
    }
    }

    impl GenericMapStateInner {
        fn lookup(&self, key: &GKey) -> Option<usize> {
            if let Some(index) = self.index.as_ref() {
                return index.get(key).copied();
            }
            self.entries
                .iter()
                .enumerate()
                .find(|(_, e)| e.active && e.key == *key)
                .map(|(i, _)| i)
        }

        fn ensure_index(&mut self) {
            if self.index.is_some() || self.entries.len() <= GMAP_INDEX_THRESHOLD {
                return;
            }
            let mut index = BTreeMap::new();
            for (i, e) in self.entries.iter().enumerate() {
                if e.active {
                    index.insert(e.key.clone(), i);
                }
            }
            self.index = Some(index);
        }

        fn set_inner(&mut self, krepr: u64, vrepr: u64) {
            let key = gkey_of(krepr);
            let val = gval_of(vrepr);
            if let Some(ix) = self.lookup(&key) {
                gval_retain(&val);
                gval_release(&self.entries[ix].val);
                self.entries[ix].val = val;
                if self.entries[ix].krepr != krepr {
                    gkey_retain(krepr);
                    gkey_release(self.entries[ix].krepr);
                    self.entries[ix].krepr = krepr;
                }
                return;
            }
            let ix = self.entries.len();
            gkey_retain(krepr);
            gval_retain(&val);
            self.entries.push(GEntry { key: key.clone(), krepr, val, active: true });
            if let Some(index) = self.index.as_mut() {
                index.insert(key, ix);
            }
            self.count += 1;
            self.ensure_index();
        }

        fn get_inner(&self, krepr: u64) -> Option<u64> {
            let key = gkey_of(krepr);
            self.lookup(&key).and_then(|ix| {
                let e = &self.entries[ix];
                if e.active {
                    gval_retain(&e.val);
                    Some(e.val.bits)
                } else {
                    None
                }
            })
        }

        fn has_inner(&self, krepr: u64) -> bool {
            let key = gkey_of(krepr);
            self.lookup(&key)
                .is_some_and(|ix| self.entries[ix].active)
        }

        fn delete_inner(&mut self, krepr: u64) -> bool {
            let key = gkey_of(krepr);
            let found = match self.index.as_mut() {
                Some(index) => index.remove(&key),
                None => self
                    .entries
                    .iter()
                    .enumerate()
                    .find(|(_, e)| e.active && e.key == key)
                    .map(|(i, _)| i),
            };
            match found {
                Some(ix) => {
                    if self.entries[ix].active {
                        self.entries[ix].active = false;
                        gkey_release(self.entries[ix].krepr);
                        gval_release(&self.entries[ix].val);
                        self.count -= 1;
                        true
                    } else {
                        false
                    }
                }
                None => false,
            }
        }

        fn clear_inner(&mut self) {
            for e in self.entries.iter() {
                if e.active {
                    gkey_release(e.krepr);
                    gval_release(&e.val);
                }
            }
            self.entries.clear();
            self.index = None;
            self.count = 0;
        }
    }

#[derive(Clone, Copy, Default)]
struct ScanCarry {
    in_string: bool,
    ends_backslash: bool,
    trailing_odd: bool,
}

#[derive(Default)]
struct StreamCursor {
    pos: usize,
    carry: ScanCarry,
}

fn stream_next(input: &[u8], cur: &mut StreamCursor, out: &mut Vec<u32>) -> bool {
    if cur.pos >= input.len() {
        return false;
    }
    let end = (cur.pos + 16).min(input.len());
    let block = &input[cur.pos..end];
    scan_tail(block, cur.pos as u32, &mut cur.carry, out);
    cur.pos = end;
    true
}

fn scan_tail(block: &[u8], base: u32, carry: &mut ScanCarry, out: &mut Vec<u32>) {
    let mut escaped = carry.ends_backslash && carry.trailing_odd;
    for (i, &b) in block.iter().enumerate() {
        if escaped {
            escaped = false;
            continue;
        }
        if carry.in_string {
            if b == b'\\' {
                escaped = true;
            } else if b == b'"' {
                carry.in_string = false;
            }
            continue;
        }
        match b {
            b'"' => carry.in_string = true,
            b'{' | b'}' | b'[' | b']' | b':' | b',' => out.push(base + i as u32),
            _ => {}
        }
    }
    carry.ends_backslash = false;
    carry.trailing_odd = false;
}

const TAPE_NULL: u8 = 0;
const TAPE_BOOL: u8 = 1;
const TAPE_INT: u8 = 2;
const TAPE_FLOAT: u8 = 3;
const TAPE_STR: u8 = 4;
const TAPE_ARRAY: u8 = 5;
const TAPE_OBJECT: u8 = 6;
const TAPE_KEY: u8 = 7;

const TAPE_MAX_DEPTH: usize = 64;

const TAPE_INT_WIDE: u32 = 0x80_0000;

#[derive(Debug)]
struct JsonError {
    pub msg: String,
    pub offset: usize,
    pub is_depth: bool,
}

impl JsonError {
    pub fn new(msg: &str, offset: usize) -> JsonError {
        JsonError {
            msg: msg.to_string(),
            offset,
            is_depth: false,
        }
    }

    fn depth() -> JsonError {
        JsonError {
            msg: "json max depth exceeded".to_string(),
            offset: 0,
            is_depth: true,
        }
    }
}

#[derive(Clone, Debug)]
struct JsonDoc {
    pub nodes: Vec<u64>,
    pub strings: Vec<u8>,
    pub keys: Vec<u8>,
    pub key_ends: Vec<u32>,
    pub(crate) key_index: BTreeMap<u64, Vec<u32>>,
}

fn key_hash(bytes: &[u8]) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for &b in bytes {
        h ^= b as u64;
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    h ^= (bytes.len() as u64).wrapping_mul(0x9e37_79b9_7f4a_7c15);
    h
}

fn key_slice_from<'a>(keys: &'a [u8], key_ends: &[u32], idx: u32) -> &'a [u8] {
    let k = idx as usize;
    let end = key_ends[k] as usize;
    let start = if k == 0 { 0 } else { key_ends[k - 1] as usize };
    &keys[start..end]
}

fn tape_tag(word: u64) -> u8 {
    word as u8
}

fn tape_aux(word: u64) -> u32 {
    (word >> 8) as u32 & 0xFF_FFFF
}

fn tape_payload(word: u64) -> u32 {
    (word >> 32) as u32
}

fn mk_word(tag: u8, aux: u32, payload: u32) -> u64 {
    tag as u64 | ((aux & 0xFF_FFFF) as u64) << 8 | (payload as u64) << 32
}

fn node_words(nodes: &[u64], idx: usize) -> usize {
    match tape_tag(nodes[idx]) {
        TAPE_INT => {
            if tape_aux(nodes[idx]) & TAPE_INT_WIDE != 0 {
                2
            } else {
                1
            }
        }
        TAPE_FLOAT => 2,
        TAPE_KEY => 1,
        TAPE_STR | TAPE_NULL | TAPE_BOOL => 1,
        TAPE_ARRAY => {
            let mut n = idx + 1;
            let count = tape_aux(nodes[idx]) as usize;
            for _ in 0..count {
                n += node_words(nodes, n);
            }
            n - idx
        }
        TAPE_OBJECT => {
            let mut n = idx + 1;
            let pairs = tape_aux(nodes[idx]) as usize;
            for _ in 0..pairs {
                n += 1;
                n += node_words(nodes, n);
            }
            n - idx
        }
        _ => 1,
    }
}

fn array_count(nodes: &[u64], idx: usize) -> usize {
    tape_aux(nodes[idx]) as usize
}

fn object_count(nodes: &[u64], idx: usize) -> usize {
    tape_aux(nodes[idx]) as usize
}

fn array_elem_at(nodes: &[u64], idx: usize, elem: usize) -> usize {
    let mut n = idx + 1;
    for _ in 0..elem {
        n += node_words(nodes, n);
    }
    n
}

struct ArrayElems<'a> {
    nodes: &'a [u64],
    cur: usize,
    left: usize,
}

impl<'a> Iterator for ArrayElems<'a> {
    type Item = usize;
    fn next(&mut self) -> Option<usize> {
        if self.left == 0 {
            return None;
        }
        let out = self.cur;
        self.cur += node_words(self.nodes, self.cur);
        self.left -= 1;
        Some(out)
    }
}

fn array_iter(nodes: &[u64], idx: usize) -> ArrayElems<'_> {
    ArrayElems {
        nodes,
        cur: idx + 1,
        left: array_count(nodes, idx),
    }
}

struct ObjectPairs<'a> {
    nodes: &'a [u64],
    cur: usize,
    left: usize,
}

impl<'a> Iterator for ObjectPairs<'a> {
    type Item = (usize, usize);
    fn next(&mut self) -> Option<(usize, usize)> {
        if self.left == 0 {
            return None;
        }
        let k = self.cur;
        let v = k + 1;
        self.cur = v + node_words(self.nodes, v);
        self.left -= 1;
        Some((k, v))
    }
}

fn object_iter(nodes: &[u64], idx: usize) -> ObjectPairs<'_> {
    ObjectPairs {
        nodes,
        cur: idx + 1,
        left: object_count(nodes, idx),
    }
}

fn object_key_at(nodes: &[u64], idx: usize, pair: usize) -> usize {
    let mut n = idx + 1;
    for _ in 0..pair {
        n += 1;
        n += node_words(nodes, n);
    }
    n
}

fn object_val_at(nodes: &[u64], idx: usize, pair: usize) -> usize {
    object_key_at(nodes, idx, pair) + 1
}

fn str_at<'a>(doc: &'a JsonDoc, idx: usize) -> &'a [u8] {
    let off = tape_payload(doc.nodes[idx]) as usize;
    let len = tape_aux(doc.nodes[idx]) as usize;
    &doc.strings[off..off + len]
}

fn key_at<'a>(doc: &'a JsonDoc, idx: usize) -> &'a [u8] {
    let k = tape_payload(doc.nodes[idx]) as usize;
    let end = doc.key_ends[k] as usize;
    let start = if k == 0 { 0 } else { doc.key_ends[k - 1] as usize };
    &doc.keys[start..end]
}

fn intern_key(doc: &mut JsonDoc, bytes: &[u8]) -> u32 {
    if doc.key_index.is_empty() && !doc.key_ends.is_empty() {
        for i in 0..doc.key_ends.len() {
            let k = key_slice_from(&doc.keys, &doc.key_ends, i as u32).to_vec();
            doc.key_index.entry(key_hash(&k)).or_default().push(i as u32);
        }
    }
    let h = key_hash(bytes);
    if let Some(cands) = doc.key_index.get(&h) {
        for &i in cands {
            if tape_key_eq(key_slice_from(&doc.keys, &doc.key_ends, i), bytes) {
                return i;
            }
        }
    }
    doc.keys.extend_from_slice(bytes);
    doc.key_ends.push(doc.keys.len() as u32);
    let idx = doc.key_ends.len() as u32 - 1;
    doc.key_index.entry(h).or_default().push(idx);
    idx
}

fn int_at(doc: &JsonDoc, idx: usize) -> i64 {
    if tape_aux(doc.nodes[idx]) & TAPE_INT_WIDE != 0 {
        doc.nodes[idx + 1] as i64
    } else {
        tape_payload(doc.nodes[idx]) as u32 as i32 as i64
    }
}

fn float_at(doc: &JsonDoc, idx: usize) -> f64 {
    f64::from_bits(doc.nodes[idx + 1])
}

fn bool_at(doc: &JsonDoc, idx: usize) -> bool {
    tape_payload(doc.nodes[idx]) != 0
}

fn tape_key_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let n = a.len();
    let mut i = 0;
    while i + 8 <= n {
        let x = u64::from_le_bytes([a[i], a[i + 1], a[i + 2], a[i + 3], a[i + 4], a[i + 5], a[i + 6], a[i + 7]]);
        let y = u64::from_le_bytes([b[i], b[i + 1], b[i + 2], b[i + 3], b[i + 4], b[i + 5], b[i + 6], b[i + 7]]);
        if x != y {
            return false;
        }
        i += 8;
    }
    while i < n {
        if a[i] != b[i] {
            return false;
        }
        i += 1;
    }
    true
}

fn find_key(doc: &JsonDoc, obj: usize, key: &[u8]) -> Option<usize> {
    for (k, v) in object_iter(&doc.nodes, obj) {
        if tape_key_eq(key_at(doc, k), key) {
            return Some(v);
        }
    }
    None
}

struct StructFeed<'a> {
    input: &'a [u8],
    cur: StreamCursor,
    pending: Vec<u32>,
    base_si: usize,
    done: bool,
}

impl<'a> StructFeed<'a> {
    fn get(&mut self, si: usize) -> Option<u32> {
        while !self.done && self.base_si + self.pending.len() <= si {
            if !stream_next(self.input, &mut self.cur, &mut self.pending) {
                self.done = true;
            }
        }
        if si < self.base_si {
            return None;
        }
        self.pending.get(si - self.base_si).copied()
    }

    fn compact(&mut self, si: usize) {
        if si >= self.base_si + 8192 {
            let drop = si - self.base_si;
            self.pending.drain(..drop);
            self.base_si = si;
        }
    }
}
#[derive(Default)]
struct FloatCache {
    slots: [Option<([u8; 40], usize, u64)>; 8],
}

impl FloatCache {
    fn get(&self, text: &[u8]) -> Option<f64> {
        if text.len() > 40 {
            return None;
        }
        for s in self.slots.iter().flatten() {
            if s.1 == text.len() && s.0[..s.1] == *text {
                return Some(f64::from_bits(s.2));
            }
        }
        None
    }

    fn put(&mut self, text: &[u8], f: f64) {
        if text.len() > 40 {
            return;
        }
        let mut key = [0u8; 40];
        key[..text.len()].copy_from_slice(text);
        for i in (1..8).rev() {
            self.slots[i] = self.slots[i - 1].take();
        }
        self.slots[0] = Some((key, text.len(), f.to_bits()));
    }
}
struct Builder<'a> {
    input: &'a [u8],
    feed: StructFeed<'a>,
    si: usize,
    pos: usize,
    nodes: Vec<u64>,
    strings: Vec<u8>,
    keys: Vec<u8>,
    key_ends: Vec<u32>,
    key_index: BTreeMap<u64, Vec<u32>>,
    floats: FloatCache,
}

fn is_ws(b: u8) -> bool {
    matches!(b, b' ' | b'\t' | b'\n' | b'\r')
}

impl<'a> Builder<'a> {
    fn err(&self, msg: &str) -> JsonError {
        JsonError::new(msg, self.pos)
    }

    fn skip_ws(&mut self) {
        while self.pos < self.input.len() && is_ws(self.input[self.pos]) {
            self.pos += 1;
        }
    }

    fn expect_struct(&mut self, ch: u8) -> Result<(), JsonError> {
        self.skip_ws();
        match self.feed.get(self.si) {
            Some(off) if off as usize == self.pos && self.input.get(self.pos) == Some(&ch) => {
                self.pos += 1;
                self.si += 1;
                self.feed.compact(self.si);
                Ok(())
            }
            _ => Err(self.err("expected structural character")),
        }
    }

    fn peek_struct(&mut self) -> Option<u8> {
        self.skip_ws();
        match self.feed.get(self.si) {
            Some(off) if off as usize == self.pos => self.input.get(self.pos).copied(),
            _ => None,
        }
    }

    fn parse_value(&mut self, depth: usize) -> Result<usize, JsonError> {
        if depth >= TAPE_MAX_DEPTH {
            return Err(JsonError::depth());
        }
        self.skip_ws();
        let c = *self.input.get(self.pos).ok_or_else(|| self.err("unexpected end"))?;
        match c {
            b'{' => self.parse_object(depth),
            b'[' => self.parse_array(depth),
            b'"' => self.parse_string(),
            b't' => self.parse_literal("true"),
            b'f' => self.parse_literal("false"),
            b'n' => self.parse_literal("null"),
            b'-' | b'0'..=b'9' => self.parse_number(),
            _ => Err(self.err("unexpected character")),
        }
    }

    fn parse_literal(&mut self, lit: &str) -> Result<usize, JsonError> {
        let bytes = lit.as_bytes();
        if self.input.len() < self.pos + bytes.len() || &self.input[self.pos..self.pos + bytes.len()] != bytes {
            return Err(self.err("invalid literal"));
        }
        self.pos += bytes.len();
        let idx = self.nodes.len();
        match lit {
            "true" => self.nodes.push(mk_word(TAPE_BOOL, 0, 1)),
            "false" => self.nodes.push(mk_word(TAPE_BOOL, 0, 0)),
            _ => self.nodes.push(mk_word(TAPE_NULL, 0, 0)),
        }
        Ok(idx)
    }

    fn parse_number(&mut self) -> Result<usize, JsonError> {
        let start = self.pos;
        let len = self.input.len();
        let mut p = self.pos;
        let neg = self.input.get(p) == Some(&b'-');
        if neg {
            p += 1;
        }
        let int_start = p;
        let mut mag: u64 = 0;
        let mut mag_over = false;
        if p < len && self.input[p] == b'0' {
            p += 1;
        } else {
            while p < len && self.input[p].is_ascii_digit() {
                let d = (self.input[p] - b'0') as u64;
                match mag.checked_mul(10).and_then(|m| m.checked_add(d)) {
                    Some(m) => mag = m,
                    None => mag_over = true,
                }
                p += 1;
            }
            if p == int_start {
                return Err(self.err("invalid number"));
            }
        }
        let mut is_float = false;
        if p < len && self.input[p] == b'.' {
            is_float = true;
            p += 1;
            let frac = p;
            while p < len && self.input[p].is_ascii_digit() {
                p += 1;
            }
            if p == frac {
                return Err(self.err("invalid number"));
            }
        }
        if p < len && (self.input[p] == b'e' || self.input[p] == b'E') {
            is_float = true;
            p += 1;
            if p < len && (self.input[p] == b'+' || self.input[p] == b'-') {
                p += 1;
            }
            let exp = p;
            while p < len && self.input[p].is_ascii_digit() {
                p += 1;
            }
            if p == exp {
                return Err(self.err("invalid number"));
            }
        }
        let slice = &self.input[start..p];
        self.pos = p;
        let idx = self.nodes.len();
        if !is_float && !mag_over {
            let limit = i64::MAX as u64 + neg as u64;
            if mag <= limit {
                let n = if neg { (mag as i64).wrapping_neg() } else { mag as i64 };
                if n >= i32::MIN as i64 && n <= i32::MAX as i64 {
                    self.nodes.push(mk_word(TAPE_INT, 0, n as u32));
                } else {
                    self.nodes.push(mk_word(TAPE_INT, TAPE_INT_WIDE, 0));
                    self.nodes.push(n as u64);
                }
                return Ok(idx);
            }
        }
        let text = core::str::from_utf8(slice).map_err(|_| self.err("invalid number"))?;
        if !is_float {
            if let Ok(n) = text.parse::<i64>() {
                if n >= i32::MIN as i64 && n <= i32::MAX as i64 {
                    self.nodes.push(mk_word(TAPE_INT, 0, n as u32));
                } else {
                    self.nodes.push(mk_word(TAPE_INT, TAPE_INT_WIDE, 0));
                    self.nodes.push(n as u64);
                }
                return Ok(idx);
            }
        }
        if let Some(f) = self.floats.get(slice) {
            self.nodes.push(mk_word(TAPE_FLOAT, 0, 0));
            self.nodes.push(f.to_bits());
            return Ok(idx);
        }
        match text.parse::<f64>() {
            Ok(f) if f.is_finite() => {
                self.floats.put(slice, f);
                self.nodes.push(mk_word(TAPE_FLOAT, 0, 0));
                self.nodes.push(f.to_bits());
                Ok(idx)
            }
            _ => Err(self.err("invalid number")),
        }
    }

    fn parse_hex4(&mut self) -> Result<u32, JsonError> {
        if self.pos + 4 > self.input.len() {
            return Err(self.err("bad unicode escape"));
        }
        let mut v = 0u32;
        for i in 0..4 {
            let c = self.input[self.pos + i];
            let d = match c {
                b'0'..=b'9' => (c - b'0') as u32,
                b'a'..=b'f' => (c - b'a' + 10) as u32,
                b'A'..=b'F' => (c - b'A' + 10) as u32,
                _ => return Err(self.err("bad unicode escape")),
            };
            v = v * 16 + d;
        }
        self.pos += 4;
        Ok(v)
    }

    fn find_key_idx(&self, bytes: &[u8]) -> Option<u32> {
        let h = key_hash(bytes);
        let cands = self.key_index.get(&h)?;
        for &i in cands {
            if tape_key_eq(key_slice_from(&self.keys, &self.key_ends, i), bytes) {
                return Some(i);
            }
        }
        None
    }

    fn key_fp(&self, kidx: usize) -> (u64, usize) {
        let k = tape_payload(self.nodes[kidx]) as usize;
        let end = self.key_ends[k] as usize;
        let start = if k == 0 { 0 } else { self.key_ends[k - 1] as usize };
        let len = end - start;
        let mut be = 0u64;
        let n = len.min(8);
        for i in 0..n {
            be |= (self.keys[start + i] as u64) << (8 * (7 - i));
        }
        ((be << 1) | ((len > 8) as u64), kidx)
    }

    fn parse_key(&mut self) -> Result<usize, JsonError> {
        let off = self.strings.len();
        let kidx = self.parse_string()?;
        let (ki, klen) = match self.find_key_idx(&self.strings[off..]) {
            Some(i) => (i, self.strings.len() - off),
            None => {
                let klen = self.strings.len() - off;
                let h = key_hash(&self.strings[off..]);
                self.keys.extend_from_slice(&self.strings[off..]);
                self.key_ends.push(self.keys.len() as u32);
                let ki = self.key_ends.len() as u32 - 1;
                self.key_index.entry(h).or_default().push(ki);
                (ki, klen)
            }
        };
        self.strings.truncate(off);
        self.nodes.truncate(kidx);
        if klen > 0xFF_FFFF {
            return Err(self.err("key too long"));
        }
        let idx = self.nodes.len();
        self.nodes.push(mk_word(TAPE_KEY, klen as u32, ki));
        Ok(idx)
    }

    fn parse_string(&mut self) -> Result<usize, JsonError> {
        if self.input.get(self.pos) != Some(&b'"') {
            return Err(self.err("expected string"));
        }
        self.pos += 1;
        let off = self.strings.len();
        let mut simple = true;
        loop {
            let c = *self.input.get(self.pos).ok_or_else(|| self.err("unterminated string"))?;
            if c == b'"' {
                self.pos += 1;
                break;
            }
            if c == b'\\' {
                simple = false;
                break;
            }
            if c < 0x20 {
                return Err(self.err("unescaped control character"));
            }
            self.strings.push(c);
            self.pos += 1;
        }
        if !simple {
            loop {
                let c = *self.input.get(self.pos).ok_or_else(|| self.err("unterminated string"))?;
                if c == b'"' {
                    self.pos += 1;
                    break;
                }
                if c == b'\\' {
                    self.pos += 1;
                    let e = *self.input.get(self.pos).ok_or_else(|| self.err("unterminated string"))?;
                    match e {
                        b'"' => self.strings.push(b'"'),
                        b'\\' => self.strings.push(b'\\'),
                        b'/' => self.strings.push(b'/'),
                        b'b' => self.strings.push(0x08),
                        b'f' => self.strings.push(0x0C),
                        b'n' => self.strings.push(b'\n'),
                        b'r' => self.strings.push(b'\r'),
                        b't' => self.strings.push(b'\t'),
                        b'u' => {
                            self.pos += 1;
                            let mut cp = self.parse_hex4()?;
                            if (0xD800..0xDC00).contains(&cp) {
                                if self.input.get(self.pos) == Some(&b'\\')
                                    && self.input.get(self.pos + 1) == Some(&b'u')
                                {
                                    self.pos += 2;
                                    let lo = self.parse_hex4()?;
                                    if (0xDC00..0xE000).contains(&lo) {
                                        cp = 0x10000 + ((cp - 0xD800) << 10) + (lo - 0xDC00);
                                    } else {
                                        return Err(self.err("bad unicode escape"));
                                    }
                                } else {
                                    return Err(self.err("bad unicode escape"));
                                }
                            } else if (0xDC00..0xE000).contains(&cp) {
                                return Err(self.err("bad unicode escape"));
                            }
                            match char::from_u32(cp) {
                                Some(ch) => {
                                    let mut buf = [0u8; 4];
                                    self.strings.extend_from_slice(ch.encode_utf8(&mut buf).as_bytes());
                                    continue;
                                }
                                None => return Err(self.err("bad unicode escape")),
                            }
                        }
                        _ => return Err(self.err("bad escape")),
                    }
                    self.pos += 1;
                } else {
                    if c < 0x20 {
                        return Err(self.err("unescaped control character"));
                    }
                    self.strings.push(c);
                    self.pos += 1;
                }
            }
        }
        let slen = self.strings.len() - off;
        if slen > 0xFF_FFFF {
            return Err(self.err("string too long"));
        }
        let idx = self.nodes.len();
        self.nodes.push(mk_word(TAPE_STR, slen as u32, off as u32));
        Ok(idx)
    }

    fn parse_array(&mut self, depth: usize) -> Result<usize, JsonError> {
        self.expect_struct(b'[')?;
        let idx = self.nodes.len();
        self.nodes.push(mk_word(TAPE_ARRAY, 0, 0));
        let mut count = 0u32;
        if self.peek_struct() == Some(b']') {
            self.expect_struct(b']')?;
            return Ok(idx);
        }
        loop {
            self.parse_value(depth + 1)?;
            count += 1;
            match self.peek_struct() {
                Some(b',') => {
                    self.expect_struct(b',')?;
                }
                Some(b']') => {
                    self.expect_struct(b']')?;
                    break;
                }
                _ => return Err(self.err("expected , or ]")),
            }
        }
        self.nodes[idx] = mk_word(TAPE_ARRAY, count, 0);
        Ok(idx)
    }

    fn parse_object(&mut self, depth: usize) -> Result<usize, JsonError> {
        self.expect_struct(b'{')?;
        let idx = self.nodes.len();
        self.nodes.push(mk_word(TAPE_OBJECT, 0, 0));
        let mut pairs: Vec<(u64, usize, usize, usize)> = Vec::new();
        if self.peek_struct() == Some(b'}') {
            self.expect_struct(b'}')?;
            return Ok(idx);
        }
        loop {
            self.skip_ws();
            if self.input.get(self.pos) != Some(&b'"') {
                return Err(self.err("expected object key"));
            }
            let kidx = self.parse_key()?;
            let (fp, _) = self.key_fp(kidx);
            self.expect_struct(b':')?;
            let before = self.nodes.len();
            self.parse_value(depth + 1)?;
            let vlen = self.nodes.len() - before;
            pairs.push((fp, kidx, before, vlen));
            match self.peek_struct() {
                Some(b',') => {
                    self.expect_struct(b',')?;
                }
                Some(b'}') => {
                    self.expect_struct(b'}')?;
                    break;
                }
                _ => return Err(self.err("expected , or }")),
            }
        }
        if pairs.len() > 1 {
            let keys = &self.keys;
            let key_ends = &self.key_ends;
            let nodes = &self.nodes;
            pairs.sort_by(|a, b| {
                a.0.cmp(&b.0)
                    .then_with(|| key_slice(nodes, keys, key_ends, a.1).cmp(key_slice(nodes, keys, key_ends, b.1)))
            });
        }
        let mut w = 0usize;
        for r in 0..pairs.len() {
            let dup = if w == 0 {
                false
            } else if pairs[w - 1].0 != pairs[r].0 {
                false
            } else {
                let keys = &self.keys;
                let key_ends = &self.key_ends;
                let nodes = &self.nodes;
                key_slice(nodes, keys, key_ends, pairs[w - 1].1)
                    == key_slice(nodes, keys, key_ends, pairs[r].1)
            };
            if dup {
                pairs[w - 1] = pairs[r];
            } else {
                pairs[w] = pairs[r];
                w += 1;
            }
        }
        pairs.truncate(w);
        let start = idx + 1;
        let mut segs: Vec<(usize, usize, usize)> = Vec::with_capacity(pairs.len());
        let mut dst = start;
        for (_, k, _, l) in pairs.iter() {
            let len = 1 + l;
            segs.push((*k, len, dst));
            dst += len;
        }
        let total = dst - start;
        if total > 0 {
            let end = self.nodes.len();
            let mut by_src: Vec<(usize, usize, usize)> = segs.clone();
            by_src.sort_by_key(|s| s.0);
            let dest_of = |pos: usize| -> Option<usize> {
                let i = by_src.partition_point(|s| s.0 <= pos);
                if i == 0 {
                    return None;
                }
                let (src, len, d) = by_src[i - 1];
                if pos < src + len {
                    Some(d + (pos - src))
                } else {
                    None
                }
            };
            let mut visited = vec![false; end - start];
            for &(src, len, _) in &segs {
                for off in 0..len {
                    let pos = src + off;
                    if visited[pos - start] {
                        continue;
                    }
                    visited[pos - start] = true;
                    let mut tmp = self.nodes[pos];
                    let mut cur = pos;
                    loop {
                        let Some(nxt) = dest_of(cur) else {
                            break;
                        };
                        if nxt == pos {
                            self.nodes[pos] = tmp;
                            break;
                        }
                        if visited[nxt - start] {
                            self.nodes[nxt] = tmp;
                            break;
                        }
                        visited[nxt - start] = true;
                        core::mem::swap(&mut tmp, &mut self.nodes[nxt]);
                        cur = nxt;
                    }
                }
            }
        }
        self.nodes.truncate(start + total);
        let count = w as u32;
        self.nodes[idx] = mk_word(TAPE_OBJECT, count, 0);
        Ok(idx)
    }
}
fn key_slice<'b>(nodes: &[u64], keys: &'b [u8], key_ends: &[u32], kidx: usize) -> &'b [u8] {
    let k = tape_payload(nodes[kidx]) as usize;
    let end = key_ends[k] as usize;
    let start = if k == 0 { 0 } else { key_ends[k - 1] as usize };
    &keys[start..end]
}
fn parse_tape(input: &[u8]) -> Result<JsonDoc, JsonError> {
    // Node capacity without a pre-scan: no valid document needs more than
    // one node per two input bytes (scalars take at least one byte, empty
    // containers two, nesting pairs every opener with a closer), so this
    // bound never under-reserves; per-object compaction may transiently
    // cost one reallocation on giant flat objects, which stays correct.
    let mut b = Builder {
        input,
        feed: StructFeed {
            input,
            cur: StreamCursor::default(),
            pending: Vec::with_capacity(64),
            base_si: 0,
            done: false,
        },
        si: 0,
        pos: 0,
        nodes: Vec::with_capacity(input.len() / 2 + 16),
        strings: Vec::with_capacity(input.len() / 2),
        keys: Vec::with_capacity(64),
        key_ends: Vec::with_capacity(16),
        key_index: BTreeMap::default(),
        floats: FloatCache::default(),
    };
    b.parse_value(0)?;
    b.skip_ws();
    if b.pos != input.len() || b.feed.get(b.si).is_some() {
        return Err(JsonError::new("trailing characters", b.pos));
    }
    Ok(JsonDoc {
        nodes: b.nodes,
        strings: b.strings,
        keys: b.keys,
        key_ends: b.key_ends,
        key_index: b.key_index,
    })
}

struct TapeRef {
    doc: Arc<JsonDoc>,
    root: u32,
    upgraded: *mut u8,
}

struct DocEntry {
    doc: Arc<JsonDoc>,
    refs: AtomicUsize,
}

static TAPE_DOCS_FS: SpinMutex<BTreeMap<u32, Arc<DocEntry>>> = SpinMutex::new(BTreeMap::new());

static NEXT_DOC_ID_FS: AtomicU32 = AtomicU32::new(1);

struct RawMap(*mut u8);
unsafe impl Send for RawMap {}

static TAPE_UPGRADED_FS: SpinMutex<BTreeMap<(u32, u32), RawMap>> =
    SpinMutex::new(BTreeMap::new());

static TLS_DOC_FS: SpinMutex<Option<(u32, Weak<DocEntry>)>> = SpinMutex::new(None);

fn tape_handle_id(handle: u64) -> u32 {
    (handle >> 32) as u32
}

fn tape_handle_root(handle: u64) -> u32 {
    handle as u32
}

fn tape_pack(id: u32, root: u32) -> u64 {
    ((id as u64) << 32) | root as u64
}

const TAPE_ID_BOUND: u32 = 0x00FF_FFFF;

fn tape_id_ok(id: u32) -> bool {
    id != 0 && id <= TAPE_ID_BOUND
}

fn tls_fast_entry(id: u32) -> Option<Arc<DocEntry>> {
    if !tape_id_ok(id) {
        return None;
    }
    let slot = TLS_DOC_FS.lock();
    match slot.as_ref() {
        Some((cid, weak)) if *cid == id => weak.upgrade(),
        _ => None,
    }
}

fn tls_remember(id: u32, entry: &Arc<DocEntry>) {
    let mut slot = TLS_DOC_FS.lock();
    *slot = Some((id, Arc::downgrade(entry)));
}

fn tape_materialize(doc: &Arc<JsonDoc>, root: usize) -> u64 {
    let mut docs = TAPE_DOCS_FS.lock();
    for (id, e) in docs.iter() {
        if Arc::ptr_eq(&e.doc, doc) {
            e.refs.fetch_add(1, Ordering::Relaxed);
            tls_remember(*id, e);
            return tape_pack(*id, root as u32);
        }
    }
    let id = NEXT_DOC_ID_FS.fetch_add(1, Ordering::SeqCst);
    if !tape_id_ok(id) {
        unsafe {
            rnx_panic(b"json doc id exhausted\0".as_ptr(), "json doc id exhausted".len());
        }
    }
    let entry = Arc::new(DocEntry {
        doc: doc.clone(),
        refs: AtomicUsize::new(1),
    });
    docs.insert(id, entry.clone());
    tls_remember(id, &entry);
    tape_pack(id, root as u32)
}

fn tape_materialize_fast(doc: &Arc<JsonDoc>, root: usize) -> Option<u64> {
    let slot = TLS_DOC_FS.lock();
    match slot.as_ref() {
        Some((id, weak)) => match weak.upgrade() {
            Some(e) if Arc::ptr_eq(&e.doc, doc) => {
                e.refs.fetch_add(1, Ordering::Relaxed);
                Some(tape_pack(*id, root as u32))
            }
            _ => None,
        },
        None => None,
    }
}

fn tape_resolve_fast(handle: u64) -> Option<(Arc<JsonDoc>, u32)> {
    let entry = tls_fast_entry(tape_handle_id(handle))?;
    let root = tape_handle_root(handle);
    if root as usize >= entry.doc.nodes.len() {
        return None;
    }
    Some((entry.doc.clone(), root))
}

fn tape_resolve(handle: u64) -> Option<TapeRef> {
    let id = tape_handle_id(handle);
    if !tape_id_ok(id) {
        return None;
    }
    let docs = TAPE_DOCS_FS.lock();
    let e = docs.get(&id)?.clone();
    tls_remember(id, &e);
    let root = tape_handle_root(handle);
    if root as usize >= e.doc.nodes.len() {
        return None;
    }
    let upgraded = TAPE_UPGRADED_FS
        .lock()
        .get(&(id, root))
        .map(|r| r.0)
        .unwrap_or(core::ptr::null_mut());
    Some(TapeRef { doc: e.doc.clone(), root, upgraded })
}

fn tape_handle_magic(handle: u64) -> bool {
    handle >> 56 == 0x54
}

fn tape_retain(handle: u64) -> bool {
    let id = tape_handle_id(handle);
    if !tape_id_ok(id) {
        return false;
    }
    if let Some(entry) = tls_fast_entry(id) {
        entry.refs.fetch_add(1, Ordering::Relaxed);
        return true;
    }
    let docs = TAPE_DOCS_FS.lock();
    match docs.get(&id) {
        Some(e) => {
            e.refs.fetch_add(1, Ordering::Relaxed);
            true
        }
        None => false,
    }
}

fn tape_release_fast(handle: u64) -> bool {
    let entry = match tls_fast_entry(tape_handle_id(handle)) {
        Some(e) => e,
        None => return false,
    };
    let mut cur = entry.refs.load(Ordering::Relaxed);
    loop {
        if cur <= 1 {
            return false;
        }
        match entry.refs.compare_exchange_weak(
            cur,
            cur - 1,
            Ordering::Relaxed,
            Ordering::Relaxed,
        ) {
            Ok(_) => return true,
            Err(v) => cur = v,
        }
    }
}

fn tape_is_handle(handle: u64) -> bool {
    let id = tape_handle_id(handle);
    if !tape_id_ok(id) {
        return false;
    }
    TAPE_DOCS_FS.lock().contains_key(&id)
}

fn tape_upgrade_get(handle: u64) -> *mut u8 {
    let (id, root) = (tape_handle_id(handle), tape_handle_root(handle));
    if !tape_id_ok(id) {
        return core::ptr::null_mut();
    }
    TAPE_UPGRADED_FS
        .lock()
        .get(&(id, root))
        .map(|r| r.0)
        .unwrap_or(core::ptr::null_mut())
}

fn tape_upgrade_set(handle: u64, map: *mut u8) {
    let (id, root) = (tape_handle_id(handle), tape_handle_root(handle));
    if !tape_id_ok(id) {
        return;
    }
    TAPE_UPGRADED_FS.lock().insert((id, root), RawMap(map));
}

fn tape_release(handle: u64) -> Option<*mut u8> {
    let id = tape_handle_id(handle);
    if !tape_id_ok(id) {
        return None;
    }
    let entry = {
        let docs = TAPE_DOCS_FS.lock();
        docs.get(&id)?.clone()
    };
    if entry.refs.fetch_sub(1, Ordering::Release) > 1 {
        return None;
    }
    core::sync::atomic::fence(Ordering::Acquire);
    let mut docs = TAPE_DOCS_FS.lock();
    if entry.refs.load(Ordering::Relaxed) != 0 {
        return None;
    }
    docs.remove(&id);
    Some(
        TAPE_UPGRADED_FS
            .lock()
            .remove(&(id, tape_handle_root(handle)))
            .map(|r| r.0)
            .unwrap_or(core::ptr::null_mut()),
    )
}

fn tape_write_doc(out: &mut impl JsonSink, doc: &JsonDoc, idx: usize, depth: usize) {
    if depth > TAPE_MAX_DEPTH {
        unsafe {
            rnx_panic(
                b"json max depth exceeded\0".as_ptr(),
                "json max depth exceeded".len(),
            );
        }
    }
    match tape_tag(doc.nodes[idx]) {
        TAPE_NULL => out.push_str("null"),
        TAPE_BOOL => out.push_str(if bool_at(doc, idx) { "true" } else { "false" }),
        TAPE_INT => json_push_int(out, int_at(doc, idx)),
        TAPE_FLOAT => {
            json_fmt_float_into(out, float_at(doc, idx));
        }
        TAPE_STR => {
            out.push_byte(b'"');
            match core::str::from_utf8(str_at(doc, idx)) {
                Ok(s) => json_escape_into(out, s),
                Err(_) => out.push_str("<invalid>"),
            }
            out.push_byte(b'"');
        }
        TAPE_ARRAY => {
            out.push_byte(b'[');
            let mut first = true;
            for e in array_iter(&doc.nodes, idx) {
                if !first {
                    out.push_byte(b',');
                }
                first = false;
                tape_write_doc(out, doc, e, depth + 1);
            }
            out.push_byte(b']');
        }
        _ => {
            out.push_byte(b'{');
            let mut first = true;
            for (k, v) in object_iter(&doc.nodes, idx) {
                if !first {
                    out.push_byte(b',');
                }
                first = false;
                out.push_byte(b'"');
                match core::str::from_utf8(key_at(doc, k)) {
                    Ok(s) => json_escape_into(out, s),
                    Err(_) => out.push_str("<invalid>"),
                }
                out.push_byte(b'"');
                out.push_byte(b':');
                tape_write_doc(out, doc, v, depth + 1);
            }
            out.push_byte(b'}');
        }
    }
}

#[derive(Clone, Debug)]
enum TypedVal {
    Null,
    Bool(bool),
    Int(i64),
    Float(f64),
    Str(Vec<u8>),
    Nested(JsonDoc),
}

struct Cursor<'a> {
    input: &'a [u8],
    pos: usize,
}

impl<'a> Cursor<'a> {
    fn err(&self, msg: &str) -> JsonError {
        JsonError::new(msg, self.pos)
    }

    fn skip_ws(&mut self) {
        while self.pos < self.input.len() && is_ws(self.input[self.pos]) {
            self.pos += 1;
        }
    }

    fn peek(&mut self) -> Option<u8> {
        self.skip_ws();
        self.input.get(self.pos).copied()
    }

    fn expect_byte(&mut self, b: u8, what: &str) -> Result<(), JsonError> {
        self.skip_ws();
        if self.input.get(self.pos) == Some(&b) {
            self.pos += 1;
            Ok(())
        } else {
            Err(self.err(what))
        }
    }

    fn hex4(&mut self) -> Result<u32, JsonError> {
        if self.pos + 4 > self.input.len() {
            return Err(self.err("bad unicode escape"));
        }
        let mut v = 0u32;
        for i in 0..4 {
            let c = self.input[self.pos + i];
            let d = match c {
                b'0'..=b'9' => (c - b'0') as u32,
                b'a'..=b'f' => (c - b'a' + 10) as u32,
                b'A'..=b'F' => (c - b'A' + 10) as u32,
                _ => return Err(self.err("bad unicode escape")),
            };
            v = v * 16 + d;
        }
        self.pos += 4;
        Ok(v)
    }

    fn raw_string(&mut self) -> Result<Vec<u8>, JsonError> {
        if self.input.get(self.pos) != Some(&b'"') {
            return Err(self.err("expected string"));
        }
        self.pos += 1;
        let mut out = Vec::new();
        loop {
            let c = *self.input.get(self.pos).ok_or_else(|| self.err("unterminated string"))?;
            if c == b'"' {
                self.pos += 1;
                return Ok(out);
            }
            if c == b'\\' {
                self.pos += 1;
                let e = *self.input.get(self.pos).ok_or_else(|| self.err("unterminated string"))?;
                match e {
                    b'"' => out.push(b'"'),
                    b'\\' => out.push(b'\\'),
                    b'/' => out.push(b'/'),
                    b'b' => out.push(0x08),
                    b'f' => out.push(0x0C),
                    b'n' => out.push(b'\n'),
                    b'r' => out.push(b'\r'),
                    b't' => out.push(b'\t'),
                    b'u' => {
                        self.pos += 1;
                        let mut cp = self.hex4()?;
                        if (0xD800..0xDC00).contains(&cp) {
                            if self.input.get(self.pos) == Some(&b'\\')
                                && self.input.get(self.pos + 1) == Some(&b'u')
                            {
                                self.pos += 2;
                                let lo = self.hex4()?;
                                if (0xDC00..0xE000).contains(&lo) {
                                    cp = 0x10000 + ((cp - 0xD800) << 10) + (lo - 0xDC00);
                                } else {
                                    return Err(self.err("bad unicode escape"));
                                }
                            } else {
                                return Err(self.err("bad unicode escape"));
                            }
                        } else if (0xDC00..0xE000).contains(&cp) {
                            return Err(self.err("bad unicode escape"));
                        }
                        match char::from_u32(cp) {
                            Some(ch) => {
                                let mut buf = [0u8; 4];
                                out.extend_from_slice(ch.encode_utf8(&mut buf).as_bytes());
                                continue;
                            }
                            None => return Err(self.err("bad unicode escape")),
                        }
                    }
                    _ => return Err(self.err("bad escape")),
                }
                self.pos += 1;
            } else {
                if c < 0x20 {
                    return Err(self.err("unescaped control character"));
                }
                out.push(c);
                self.pos += 1;
            }
        }
    }

    fn number(&mut self) -> Result<TypedVal, JsonError> {
        let start = self.pos;
        let len = self.input.len();
        let mut p = self.pos;
        if self.input.get(p) == Some(&b'-') {
            p += 1;
        }
        let int_start = p;
        if p < len && self.input[p] == b'0' {
            p += 1;
        } else {
            while p < len && self.input[p].is_ascii_digit() {
                p += 1;
            }
            if p == int_start {
                return Err(self.err("invalid number"));
            }
        }
        let mut is_float = false;
        if p < len && self.input[p] == b'.' {
            is_float = true;
            p += 1;
            let frac = p;
            while p < len && self.input[p].is_ascii_digit() {
                p += 1;
            }
            if p == frac {
                return Err(self.err("invalid number"));
            }
        }
        if p < len && (self.input[p] == b'e' || self.input[p] == b'E') {
            is_float = true;
            p += 1;
            if p < len && (self.input[p] == b'+' || self.input[p] == b'-') {
                p += 1;
            }
            let exp = p;
            while p < len && self.input[p].is_ascii_digit() {
                p += 1;
            }
            if p == exp {
                return Err(self.err("invalid number"));
            }
        }
        let text = core::str::from_utf8(&self.input[start..p]).map_err(|_| self.err("invalid number"))?;
        self.pos = p;
        if !is_float {
            if let Ok(n) = text.parse::<i64>() {
                return Ok(TypedVal::Int(n));
            }
        }
        match text.parse::<f64>() {
            Ok(f) if f.is_finite() => Ok(TypedVal::Float(f)),
            _ => Err(self.err("invalid number")),
        }
    }

    fn literal(&mut self) -> Result<TypedVal, JsonError> {
        for (lit, val) in [
            ("true", TypedVal::Bool(true)),
            ("false", TypedVal::Bool(false)),
            ("null", TypedVal::Null),
        ] {
            let b = lit.as_bytes();
            if self.input.len() >= self.pos + b.len() && &self.input[self.pos..self.pos + b.len()] == b {
                self.pos += b.len();
                return Ok(val);
            }
        }
        Err(self.err("invalid literal"))
    }

    fn container_end(&self, start: usize) -> Result<usize, JsonError> {
        let open = self.input[start];
        let close = if open == b'{' { b'}' } else { b']' };
        let mut depth = 0usize;
        let mut i = start;
        let len = self.input.len();
        let mut in_str = false;
        let mut esc = false;
        while i < len {
            let c = self.input[i];
            if in_str {
                if esc {
                    esc = false;
                } else if c == b'\\' {
                    esc = true;
                } else if c == b'"' {
                    in_str = false;
                }
            } else if c == b'"' {
                in_str = true;
            } else if c == b'{' || c == b'[' {
                depth += 1;
            } else if c == b'}' || c == b']' {
                if depth == 0 {
                    return Err(JsonError::new("mismatched close", i));
                }
                depth -= 1;
                if depth == 0 {
                    if c != close {
                        return Err(JsonError::new("mismatched close", i));
                    }
                    return Ok(i + 1);
                }
            }
            i += 1;
        }
        Err(JsonError::new("unterminated container", start))
    }

    fn nested(&mut self) -> Result<TypedVal, JsonError> {
        let start = self.pos;
        let end = self.container_end(start)?;
        match parse_tape(&self.input[start..end]) {
            Ok(doc) => {
                self.pos = end;
                Ok(TypedVal::Nested(doc))
            }
            Err(e) => Err(JsonError::new(&e.msg, start + e.offset)),
        }
    }

    fn any_value(&mut self) -> Result<TypedVal, JsonError> {
        self.skip_ws();
        let c = *self.input.get(self.pos).ok_or_else(|| self.err("unexpected end"))?;
        match c {
            b'"' => Ok(TypedVal::Str(self.raw_string()?)),
            b'{' | b'[' => self.nested(),
            b't' | b'f' | b'n' => self.literal(),
            b'-' | b'0'..=b'9' => self.number(),
            _ => Err(self.err("unexpected character")),
        }
    }
}

fn parse_typed(input: &[u8], fields: &[(Vec<u8>, u8)]) -> Result<Vec<TypedVal>, JsonError> {
    let mut c = Cursor { input, pos: 0 };
    c.expect_byte(b'{', "typed decode needs a JSON object")?;
    let mut slots: Vec<TypedVal> = vec![TypedVal::Null; fields.len()];
    if c.peek() == Some(b'}') {
        c.pos += 1;
    } else {
        loop {
            c.skip_ws();
            if c.input.get(c.pos) != Some(&b'"') {
                return Err(c.err("expected object key"));
            }
            let key = c.raw_string()?;
            c.expect_byte(b':', "expected :")?;
            let slot = fields.iter().position(|(k, _)| tape_key_eq(k, &key));
            let val = c.any_value()?;
            if let Some(i) = slot {
                slots[i] = val;
            }
            c.skip_ws();
            match c.input.get(c.pos).copied() {
                Some(b',') => c.pos += 1,
                Some(b'}') => {
                    c.pos += 1;
                    break;
                }
                _ => return Err(c.err("expected , or }")),
            }
        }
    }
    c.skip_ws();
    if c.pos != input.len() {
        return Err(JsonError::new("trailing characters", c.pos));
    }
    Ok(slots)
}

fn split_typed_desc(desc: &str) -> Vec<(Vec<u8>, u8)> {
    let mut out = Vec::new();
    let bytes = desc.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        let mut name = Vec::new();
        while i < bytes.len() {
            let b = bytes[i];
            if b == b'\\' && i + 1 < bytes.len() {
                name.push(bytes[i + 1]);
                i += 2;
                continue;
            }
            if b == b':' {
                i += 1;
                break;
            }
            name.push(b);
            i += 1;
        }
        let kind = if i < bytes.len() {
            let k = bytes[i];
            i += 1;
            k
        } else {
            b'v'
        };
        if i < bytes.len() && bytes[i] == b';' {
            i += 1;
        }
        out.push((name, kind));
    }
    out
}

fn tape_retain_if_handle(bits: u64) {
    if tape_handle_magic(bits) {
        tape_retain(bits);
    }
}

unsafe fn tape_read(handle: u64, key: u64) -> Option<u64> {
    let up = tape_upgrade_get(handle);
    if !up.is_null() {
        return gmap_state(up).get(key);
    }
    let (doc, root) = match tape_resolve_fast(handle).or_else(|| tape_resolve(handle).map(|t| (t.doc, t.root))) {
        Some(v) => v,
        None => return None,
    };
    let root = root as usize;
    for (k, v) in object_iter(&doc.nodes, root) {
        if unsafe { tape_key_matches(key_at(&doc, k), key) } {
            return Some(unsafe { tape_to_any(&doc, v) });
        }
    }
    None
}

unsafe fn tape_has_key(handle: u64, key: u64) -> bool {
    let up = tape_upgrade_get(handle);
    if !up.is_null() {
        return gmap_state(up).has(key);
    }
    let (doc, root) = match tape_resolve_fast(handle).or_else(|| tape_resolve(handle).map(|t| (t.doc, t.root))) {
        Some(v) => v,
        None => return false,
    };
    let root = root as usize;
    for (k, _) in object_iter(&doc.nodes, root) {
        if unsafe { tape_key_matches(key_at(&doc, k), key) } {
            return true;
        }
    }
    false
}

const JSON_MAX_DEPTH: usize = 64;

static JSON_MAPS_FS: SpinMutex<BTreeSet<usize>> = SpinMutex::new(BTreeSet::new());

fn json_map_add(map: *mut u8) {
    JSON_MAPS_FS.lock().insert(map as usize);
}

fn json_map_remove(map: *mut u8) {
    JSON_MAPS_FS.lock().remove(&(map as usize));
}

fn json_map_contains(bits: u64) -> bool {
    if bits == 0 || any_inline_tag(bits).is_some() || bits & ANY_BOX_MASK != 0 {
        return false;
    }
    JSON_MAPS_FS.lock().contains(&(bits as usize))
}

fn json_panic_oom() -> ! {
    unsafe {
        rnx_panic(b"json out of memory\0".as_ptr(), "json out of memory".len());
    }
}

fn json_box_str(s: &str) -> u64 {
    let p = alloc_str(s);
    if p.is_null() {
        json_panic_oom();
    }
    let b = unsafe { rnx_any_box(TAG_STR, p as u64) };
    unsafe { rnx_release_str(p) };
    b
}

fn json_tape_err(msg: &str, offset: usize, is_depth: bool) -> ! {
    if is_depth {
        unsafe {
            rnx_panic(
                b"json max depth exceeded\0".as_ptr(),
                "json max depth exceeded".len(),
            );
        }
    }
    let text = format!("json parse error: {msg} at offset {offset}");
    unsafe {
        rnx_panic(text.as_ptr(), text.len());
    }
}

unsafe fn tape_box_tape_str(bytes: &[u8]) -> u64 {
    match core::str::from_utf8(bytes) {
        Ok(s) => json_box_str(s),
        Err(_) => json_box_str(&String::from_utf8_lossy(bytes)),
    }
}

unsafe fn tape_to_any(doc: &Arc<JsonDoc>, idx: usize) -> u64 {
    unsafe {
        match tape_tag(doc.nodes[idx]) {
            TAPE_NULL => 0,
            TAPE_BOOL => rnx_any_box(TAG_BOOL, bool_at(doc, idx) as u64),
            TAPE_INT => rnx_any_box(TAG_INT, int_at(doc, idx) as u64),
            TAPE_FLOAT => rnx_any_box(TAG_FLOAT, float_at(doc, idx).to_bits()),
            TAPE_STR => tape_box_tape_str(str_at(doc, idx)),
            TAPE_ARRAY => {
                let n = array_count(&doc.nodes, idx);
                let arr = rnx_array_new(n, 8);
                if arr.is_null() {
                    json_panic_oom();
                }
                for e in array_iter(&doc.nodes, idx) {
                    let v = tape_to_any(doc, e);
                    rnx_array_push(arr, v, 8);
                }
                rnx_heap_track(arr, HEAP_ARRAY, 8, json_elem_dtor_addr());
                arr as u64
            }
            _ => tape_materialize_fast(doc, idx).unwrap_or_else(|| tape_materialize(doc, idx)),
        }
    }
}

unsafe fn tape_key_matches(stored: &[u8], key: u64) -> bool {
    if unsafe { rnx_any_tag(key) } != TAG_STR as u64 {
        return false;
    }
    let p = unsafe { rnx_any_unbox(key) } as *const u8;
    if p.is_null() {
        return stored.is_empty();
    }
    tape_key_eq(stored, str_bytes(p))
}

unsafe fn tape_upgrade(handle: u64) -> *mut u8 {
    let live = tape_upgrade_get(handle);
    if !live.is_null() {
        return live;
    }
    let t = match tape_resolve(handle) {
        Some(t) => t,
        None => {
            unsafe {
                rnx_panic(b"null map handle\0".as_ptr(), "null map handle".len());
            }
        }
    };
    unsafe {
        let map = rnx_gmap_new();
        if map.is_null() {
            json_panic_oom();
        }
        json_map_add(map);
        tape_upgrade_set(handle, map);
        let root = t.root as usize;
        for (k, v) in object_iter(&t.doc.nodes, root) {
            let kb = tape_box_tape_str(key_at(&t.doc, k));
            let vb = tape_to_any(&t.doc, v);
            rnx_gmap_set(map, kb, vb);
            rnx_any_release(kb);
            if tape_handle_magic(vb) {
                tape_release_elem(vb);
            } else {
                rnx_any_release(vb);
            }
        }
        map
    }
}

unsafe fn tape_free_map(handle: u64) {
    if let Some(up) = tape_release(handle) {
        if !up.is_null() {
            unsafe { json_deep_free_map(up) };
        }
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_json_parse_typed(text: *const u8, desc: *const u8) -> *mut u8 {
    let bytes = str_bytes(text);
    let dbytes = str_bytes(desc);
    let desc_text = match core::str::from_utf8(dbytes) {
        Ok(s) => s,
        Err(_) => "",
    };
    let fields = split_typed_desc(desc_text);
    let slots = match parse_typed(bytes, &fields) {
        Ok(s) => s,
        Err(e) => json_tape_err(&e.msg, e.offset, e.is_depth),
    };
    let arr = unsafe { rnx_array_new(slots.len(), 8) };
    if arr.is_null() {
        json_panic_oom();
    }
    for v in slots {
        let bits = unsafe {
            match v {
                TypedVal::Null => 0,
                TypedVal::Bool(b) => rnx_any_box(TAG_BOOL, b as u64),
                TypedVal::Int(n) => rnx_any_box(TAG_INT, n as u64),
                TypedVal::Float(f) => rnx_any_box(TAG_FLOAT, f.to_bits()),
                TypedVal::Str(bytes) => match String::from_utf8(bytes) {
                    Ok(s) => json_box_str(&s),
                    Err(e) => json_box_str(&String::from_utf8_lossy(e.as_bytes())),
                },
                TypedVal::Nested(doc) => tape_to_any(&Arc::new(doc), 0),
            }
        };
        unsafe { rnx_array_push(arr, bits, 8) };
    }
    unsafe { rnx_heap_track(arr, HEAP_ARRAY, 8, json_elem_dtor_addr()) };
    arr
}
fn json_elem_dtor_addr() -> u64 {
    rnx_json_release_elem as *const () as u64
}

fn json_proxy_dtor_addr() -> u64 {
    rnx_json_proxy_release as *const () as u64
}

unsafe fn json_release_bits(bits: u64) {
    if json_map_contains(bits) {
        unsafe { json_deep_free_map(bits as *mut u8) };
        return;
    }
    if unsafe { tape_release_elem(bits) } {
        return;
    }
    unsafe { rnx_any_release(bits) };
}

unsafe fn tape_release_elem(bits: u64) -> bool {
    if tape_release_fast(bits) {
        return true;
    }
    if !tape_is_handle(bits) {
        return false;
    }
    unsafe { tape_free_map(bits) };
    true
}

static JSON_PROXY_MARKER: u8 = 0;

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_json_release_elem(slot: *mut u8) {    if slot.is_null() {
        return;
    }
    let bits = unsafe { (slot as *const u64).read_unaligned() };
    unsafe { json_release_bits(bits) };
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_json_proxy_release(slot: *mut u8) {
    // Keep this dtor address distinct from rnx_json_release_elem. Release
    // builds can otherwise fold identical functions and defeat the proxy
    // array tag checked by json_write_native.
    unsafe { core::ptr::read_volatile(&JSON_PROXY_MARKER) };
    if slot.is_null() {
        return;
    }
    let bits = unsafe { (slot as *const u64).read_unaligned() };
    if json_map_contains(bits) {
        unsafe { json_deep_free_map(bits as *mut u8) };
    } else if unsafe { tape_release_elem(bits) } {
    } else {
        unsafe { rnx_any_release(bits) };
    }
}

unsafe fn json_deep_free_map(map: *mut u8) {
    if map.is_null() {
        return;
    }
    json_map_remove(map);
    let entries = gmap_state(map).take_all();
    for e in entries {
        if !e.active {
            continue;
        }
        unsafe { rnx_any_release(e.krepr) };
        let vb = e.val.bits;
        if json_map_contains(vb) {
            unsafe { json_deep_free_map(vb as *mut u8) };
        } else if unsafe { tape_release_elem(vb) } {
        } else {
            unsafe { rnx_any_release(vb) };
        }
    }
    unsafe {
        drop(Box::from_raw(map as *mut GenericMapState));
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_json_parse_err(text: *const u8) -> *mut u8 {
    let bytes = str_bytes(text);
    match parse_tape(bytes) {
        Ok(_) => alloc_str(""),
        Err(e) => {
            if e.is_depth {
                alloc_str("json max depth exceeded")
            } else {
                alloc_str(&format!("json parse error: {} at offset {}", e.msg, e.offset))
            }
        }
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_json_parse(text: *const u8) -> u64 {
    let bytes = str_bytes(text);
    let doc = match parse_tape(bytes) {
        Ok(doc) => Arc::new(doc),
        Err(e) => json_tape_err(&e.msg, e.offset, e.is_depth),
    };
    let bits = unsafe { tape_to_any(&doc, 0) };
    if json_map_contains(bits) || tape_is_handle(bits) {
        let proxy = unsafe { rnx_array_new(1, 8) };
        if proxy.is_null() {
            unsafe { json_release_bits(bits) };
            json_panic_oom();
        }
        unsafe { rnx_array_push(proxy, bits, 8) };
        unsafe { rnx_heap_track(proxy, HEAP_ARRAY, 8, json_proxy_dtor_addr()) };
        return proxy as u64;
    }
    bits
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_json_unwrap(any: u64) -> u64 {
    if any == 0 {
        unsafe {
            rnx_panic(b"json object expected\0".as_ptr(), "json object expected".len());
        }
    }
    if json_map_contains(any) || tape_is_handle(any) {
        tape_retain_if_handle(any);
        return any;
    }
    let tracked = heap_tracked(any);
    let is_proxy = match tracked {
        Some(t) => t.kind == HEAP_ARRAY && t.aux1 == 8 && t.aux2 == json_proxy_dtor_addr(),
        None => false,
    };
    if !is_proxy {
        unsafe {
            rnx_panic(b"json object expected\0".as_ptr(), "json object expected".len());
        }
    }
    let arr = any as *mut u8;
    if unsafe { rnx_array_len(arr as *const u8) } != 1 {
        unsafe {
            rnx_panic(b"json object expected\0".as_ptr(), "json object expected".len());
        }
    }
    let bits = unsafe { rnx_array_get(arr as *const u8, 0, 8) };
    heap_untrack(arr);
    unsafe { rnx_release_array(arr, 8, None) };
    if !json_map_contains(bits) && !tape_is_handle(bits) {
        unsafe {
            rnx_panic(b"json object expected\0".as_ptr(), "json object expected".len());
        }
    }
    bits
}

trait JsonSink {
    fn push_str(&mut self, s: &str);
    fn push_byte(&mut self, b: u8);
    fn reserve(&mut self, additional: usize);
}

impl JsonSink for String {
    fn push_str(&mut self, s: &str) {
        String::push_str(self, s);
    }
    fn push_byte(&mut self, b: u8) {
        String::push(self, b as char);
    }
    fn reserve(&mut self, additional: usize) {
        String::reserve(self, additional);
    }
}

struct JsonBufSink {
    ptr: *mut u8,
    cap: usize,
    len: usize,
}

impl JsonBufSink {
    fn write_bytes(&mut self, bytes: &[u8]) {
        if self.len.saturating_add(bytes.len()) > self.cap {
            unsafe {
                rnx_panic(
                    b"byte buffer out of bounds\0".as_ptr(),
                    "byte buffer out of bounds".len(),
                );
            }
        }
        if !bytes.is_empty() {
            unsafe {
                core::ptr::copy_nonoverlapping(bytes.as_ptr(), self.ptr.add(self.len), bytes.len());
            }
            self.len += bytes.len();
        }
    }
}

impl JsonSink for JsonBufSink {
    fn push_str(&mut self, s: &str) {
        self.write_bytes(s.as_bytes());
    }
    fn push_byte(&mut self, b: u8) {
        self.write_bytes(&[b]);
    }
    fn reserve(&mut self, _additional: usize) {}
}

fn json_push_int(out: &mut impl JsonSink, n: i64) {
    if n == 0 {
        out.push_byte(b'0');
        return;
    }
    let mut buf = [0u8; 20];
    let mut mag = if n < 0 { (n as u64).wrapping_neg() } else { n as u64 };
    let mut i = 20;
    while mag > 0 {
        i -= 1;
        buf[i] = b'0' + (mag % 10) as u8;
        mag /= 10;
    }
    if n < 0 {
        i -= 1;
        buf[i] = b'-';
    }
    out.push_str(unsafe { core::str::from_utf8_unchecked(&buf[i..]) });
}

fn json_escape_into(out: &mut impl JsonSink, s: &str) {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let bytes = s.as_bytes();
    let mut i = 0usize;
    let mut start = 0usize;
    while i < bytes.len() {
        let b = bytes[i];
        let rep: Option<&[u8]> = match b {
            b'"' => Some(b"\\\""),
            b'\\' => Some(b"\\\\"),
            b'\n' => Some(b"\\n"),
            b'\r' => Some(b"\\r"),
            b'\t' => Some(b"\\t"),
            0x08 => Some(b"\\b"),
            0x0C => Some(b"\\f"),
            0x00..=0x1F => None,
            _ => {
                i += 1;
                continue;
            }
        };
        if start < i {
            // Clean runs are cut at ASCII bytes, so they stay valid str slices.
            out.push_str(unsafe { core::str::from_utf8_unchecked(&bytes[start..i]) });
        }
        match rep {
            Some(e) => out.push_str(unsafe { core::str::from_utf8_unchecked(e) }),
            None => {
                let buf = [
                    b'\\',
                    b'u',
                    b'0',
                    b'0',
                    HEX[(b >> 4) as usize],
                    HEX[(b & 15) as usize],
                ];
                out.push_str(unsafe { core::str::from_utf8_unchecked(&buf) });
            }
        }
        i += 1;
        start = i;
    }
    if start < bytes.len() {
        out.push_str(unsafe { core::str::from_utf8_unchecked(&bytes[start..]) });
    }
}

struct SinkFmt<'a, S: JsonSink + ?Sized> {
    out: &'a mut S,
}

impl<S: JsonSink + ?Sized> core::fmt::Write for SinkFmt<'_, S> {
    fn write_str(&mut self, s: &str) -> core::fmt::Result {
        self.out.push_str(s);
        Ok(())
    }
}

static JSON_FLOAT_FMT_FS: SpinMutex<[(u64, String); 8]> =
    SpinMutex::new([
        (u64::MAX, String::new()), (u64::MAX, String::new()),
        (u64::MAX, String::new()), (u64::MAX, String::new()),
        (u64::MAX, String::new()), (u64::MAX, String::new()),
        (u64::MAX, String::new()), (u64::MAX, String::new()),
    ]);

fn json_fmt_float_into(out: &mut impl JsonSink, f: f64) {
    if !f.is_finite() {
        out.push_str("null");
        return;
    }
    let bits = f.to_bits();
    let hit = {
        let memo = JSON_FLOAT_FMT_FS.lock();
        let mut hit = false;
        for (b, s) in memo.iter() {
            if *b == bits {
                out.push_str(s);
                hit = true;
                break;
            }
        }
        hit
    };
    if hit {
        return;
    }
    use core::fmt::Write as _;
    let mut tmp = String::new();
    {
        let mut w = SinkFmt { out: &mut tmp };
        if f % 1.0 == 0.0 {
            let _ = write!(w, "{f:.1}");
        } else {
            let _ = write!(w, "{f}");
        }
    }
    out.push_str(&tmp);
    let mut memo = JSON_FLOAT_FMT_FS.lock();
    for i in (1..memo.len()).rev() {
        memo.swap(i, i - 1);
    }
    memo[0] = (bits, tmp);
}

fn json_fmt_float(out: &mut impl JsonSink, f: f64) {
    json_fmt_float_into(out, f)
}

unsafe fn json_write_gmap(out: &mut impl JsonSink, map: *mut u8, depth: usize) {
    let pairs = gmap_state(map).snapshot();
    out.push_byte(b'{');
    let mut first = true;
    for (krepr, vbits) in &pairs {
        let krepr = *krepr;
        let vbits = *vbits;
        if any_box_addr(krepr).is_none()
            || (krepr & ANY_BOX_MASK) as u32 != ANY_BOX_STR as u32
        {
            continue;
        }
        let key = unsafe { rnx_any_unbox(krepr) } as *const u8;
        if key.is_null() {
            continue;
        }
        let ks = native_str(key);
        if !first {
            out.push_byte(b',');
        }
        first = false;
        out.push_byte(b'"');
        json_escape_into(out, &ks);
        out.push_byte(b'"');
        out.push_byte(b':');
        unsafe { json_write_native(out, vbits, depth + 1) };
    }
    out.push_byte(b'}');
    for (krepr, vbits) in pairs {
        gkey_release(krepr);
        gval_release(&GVal { kind: GKEY_OBJ, bits: vbits });
    }
}

unsafe fn json_write_tape_map(out: &mut impl JsonSink, handle: u64, depth: usize) {
    if let Some((doc, root)) = tape_resolve_fast(handle) {
        let up = tape_upgrade_get(handle);
        if !up.is_null() {
            unsafe { json_write_gmap(out, up, depth) };
            return;
        }
        let root = root as usize;
        out.reserve(object_count(&doc.nodes, root) * 64 + 16);
        tape_write_doc(out, &doc, root, depth);
        return;
    }
    let t = match tape_resolve(handle) {
        Some(t) => t,
        None => {
            out.push_str("null");
            return;
        }
    };
    if !t.upgraded.is_null() {
        unsafe { json_write_gmap(out, t.upgraded, depth) };
        return;
    }
    let root = t.root as usize;
    out.reserve(object_count(&t.doc.nodes, root) * 64 + 16);
    tape_write_doc(out, &t.doc, root, depth);
}

unsafe fn json_write_native(out: &mut impl JsonSink, any: u64, depth: usize) {
    if depth > JSON_MAX_DEPTH {
        unsafe {
            rnx_panic(b"json max depth exceeded\0".as_ptr(), "json max depth exceeded".len());
        }
    }
    if let Some(tag) = any_inline_tag(any) {
        let payload = any_inline_payload(any);
        match tag {
            TAG_BOOL => out.push_str(if payload != 0 { "true" } else { "false" }),
            _ => json_push_int(out, payload as i64),
        }
        return;
    }
    if let Some(addr) = any_box_addr(any) {
        let payload = unsafe { ((addr as *const u8).add(8) as *const u64).read_unaligned() };
        match (any & ANY_BOX_MASK) as u32 {
            x if x == ANY_BOX_INT as u32 => json_push_int(out, payload as i64),
            x if x == ANY_BOX_BOOL as u32 => {
                out.push_str(if payload != 0 { "true" } else { "false" });
            }
            x if x == ANY_BOX_FLOAT as u32 => json_fmt_float(out, f64::from_bits(payload)),
            _ => {
                let s = native_str(payload as *const u8);
                out.push_byte(b'"');
                json_escape_into(out, &s);
                out.push_byte(b'"');
            }
        }
        return;
    }
    if any == 0 {
        out.push_str("null");
        return;
    }
    if tape_handle_id(any) != 0 && tape_resolve_fast(any).is_some() {
        unsafe { json_write_tape_map(out, any, depth) };
        return;
    }
    if json_map_contains(any) {
        unsafe { json_write_gmap(out, any as *mut u8, depth) };
        return;
    }
    if tape_is_handle(any) {
        unsafe { json_write_tape_map(out, any, depth) };
        return;
    }
    match heap_tracked(any) {
        Some(t) if t.kind == HEAP_ARRAY && t.aux1 == 8 && t.aux2 == json_elem_dtor_addr() => {
            let arr = any as *const u8;
            let n = arr_len(arr);
            let data = arr_data(arr);
            out.push_byte(b'[');
            for i in 0..n {
                if i > 0 {
                    out.push_byte(b',');
                }
                let bits = unsafe { (data.add(i.wrapping_mul(8)) as *const u64).read_unaligned() };
                unsafe { json_write_native(out, bits, depth + 1) };
            }
            out.push_byte(b']');
            return;
        }
        Some(t) if t.kind == HEAP_ARRAY && t.aux1 == 8 && t.aux2 == json_proxy_dtor_addr() => {
            let arr = any as *const u8;
            if arr_len(arr) == 1 {
                let data = arr_data(arr);
                let bits = unsafe { (data as *const u64).read_unaligned() };
                unsafe { json_write_native(out, bits, depth + 1) };
                return;
            }
        }
        _ => {}
    }
    out.push_str("null");
}

static JSON_FMT_BUF_FS: SpinMutex<String> = SpinMutex::new(String::new());

fn json_fmt_begin() -> String {
    core::mem::take(&mut *JSON_FMT_BUF_FS.lock())
}

fn json_fmt_end(out: String) {
    let mut slot = JSON_FMT_BUF_FS.lock();
    if slot.capacity() < out.capacity() {
        *slot = out;
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_json_stringify(any: u64) -> *mut u8 {
    let mut out = json_fmt_begin();
    out.clear();
    unsafe { json_write_native(&mut out, any, 0) };
    let p = alloc_str(&out);
    json_fmt_end(out);
    p
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_json_stringify_into(any: u64, buf: *mut u8, pos: i64) -> i64 {
    if buf.is_null() || pos < 0 {
        unsafe {
            rnx_panic(b"byte buffer out of bounds\0".as_ptr(), "byte buffer out of bounds".len());
        }
    }
    let blen = bytes_len_impl(buf) as usize;
    let start = (pos as usize).min(blen);
    let mut out = JsonBufSink {
        ptr: unsafe { bytes_state(buf).data.as_mut_ptr().add(start) },
        cap: blen - start,
        len: 0,
    };
    unsafe { json_write_native(&mut out, any, 0) };
    out.len as i64
}


    pub(crate) fn gmap_state(map: *mut u8) -> &'static GenericMapState {
        if map.is_null() {
            unsafe {
                rnx_panic(b"null map handle\0".as_ptr(), "null map handle".len());
            }
        }
        unsafe { &*(map as *mut GenericMapState) }
    }

    #[unsafe(no_mangle)]
    pub unsafe extern "C" fn rnx_gmap_new() -> *mut u8 {
        Box::into_raw(Box::new(GenericMapState::new())) as *mut u8
    }

    pub(crate) fn gmap_live_ptr(handle: *mut u8) -> *mut u8 {
        if handle.is_null() {
            return core::ptr::null_mut();
        }
        unsafe {
            if tape_is_handle(handle as u64) {
                tape_upgrade(handle as u64)
            } else {
                handle
            }
        }
    }

    // The pretty note-array-kind call in gmap_box_array is omitted
    // freestanding (pretty stays stubbed); tape/json legs below are real.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_gmap_free(map: *mut u8) {
    if map.is_null() {
        return;
    }
    if json_map_contains(map as u64) {
        unsafe { json_deep_free_map(map) };
        return;
    }
    if tape_is_handle(map as u64) {
        unsafe { tape_free_map(map as u64) };
        return;
    }
    let st = gmap_state(map);
    st.clear();
    unsafe {
        drop(Box::from_raw(map as *mut GenericMapState));
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_gmap_set(map: *mut u8, key: u64, val: u64) {
    if tape_is_handle(map as u64) {
        let live = unsafe { tape_upgrade(map as u64) };
        gmap_state(live).set(key, val);
        return;
    }
    gmap_state(map).set(key, val)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_gmap_get(map: *mut u8, key: u64) -> u64 {
    if tape_is_handle(map as u64) {
        return unsafe { tape_read(map as u64, key) }.unwrap_or(0);
    }
    gmap_state(map).get(key).unwrap_or(0)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_gmap_has(map: *const u8, key: u64) -> bool {
    if tape_is_handle(map as u64) {
        return unsafe { tape_has_key(map as u64, key) };
    }
    gmap_state(map as *mut u8).has(key)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_gmap_delete(map: *mut u8, key: u64) -> bool {
    if tape_is_handle(map as u64) {
        let live = unsafe { tape_upgrade(map as u64) };
        return gmap_state(live).delete(key);
    }
    gmap_state(map).delete(key)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_gmap_len(map: *const u8) -> usize {
    if tape_is_handle(map as u64) {
        let up = tape_upgrade_get(map as u64);
        if !up.is_null() {
            return gmap_state(up).len();
        }
        return match tape_resolve(map as u64) {
            Some(t) => object_count(&t.doc.nodes, t.root as usize),
            None => 0,
        };
    }
    gmap_state(map as *mut u8).len()
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_gmap_clear(map: *mut u8) {
    if tape_is_handle(map as u64) {
        let live = unsafe { tape_upgrade(map as u64) };
        gmap_state(live).clear();
        return;
    }
    gmap_state(map).clear()
}

pub(crate) fn gmap_box_array(items: &[u64], release: fn(u64)) -> *mut u8 {
    let out = unsafe { rnx_array_new(items.len(), 8) };
    if out.is_null() {
        for v in items {
            release(*v);
        }
        return out;
    }
    for v in items {
        unsafe {
            rnx_array_push(out, *v, 8);
        }
    }
    out
}

fn gmap_key_release(krepr: u64) {
    gkey_release(krepr);
}

fn gmap_val_release(bits: u64) {
    gval_release(&GVal { kind: GKEY_OBJ, bits });
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_gmap_keys(map: *const u8) -> *mut u8 {
    if tape_is_handle(map as u64) {
        let live = unsafe { tape_upgrade(map as u64) };
        let reprs = gmap_state(live).live_key_reprs();
        return gmap_box_array(&reprs, gmap_key_release);
    }
    let reprs = gmap_state(map as *mut u8).live_key_reprs();
    gmap_box_array(&reprs, gmap_key_release)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_gmap_values(map: *const u8) -> *mut u8 {
    if tape_is_handle(map as u64) {
        let live = unsafe { tape_upgrade(map as u64) };
        let vals = gmap_state(live).live_vals();
        return gmap_box_array(&vals, gmap_val_release);
    }
    let vals = gmap_state(map as *mut u8).live_vals();
    gmap_box_array(&vals, gmap_val_release)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_gmap_next_key(map: *const u8, pos: i64) -> i64 {
    if pos < 0 || map.is_null() {
        return -1;
    }
    let live = gmap_live_ptr(map as *mut u8);
    if live.is_null() {
        return -1;
    }
    gmap_state(live)
        .next_active_from(pos as usize)
        .map(|i| i as i64)
        .unwrap_or(-1)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_gmap_key_at(map: *const u8, idx: i64) -> u64 {
    if idx < 0 || map.is_null() {
        return 0;
    }
    let live = gmap_live_ptr(map as *mut u8);
    if live.is_null() {
        return 0;
    }
    gmap_state(live).key_repr_at(idx as usize).unwrap_or(0)
}

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub(crate) enum SlotState {
        Empty,
        Live,
        Dead,
    }

    #[derive(Clone, Debug)]
    pub(crate) struct MapSlot {
        pub(crate) hash: u64,
        pub(crate) index: usize,
        pub(crate) state: SlotState,
    }

    #[derive(Clone, Debug)]
    pub struct MapEntry {
        pub key: String,
        pub val: u64,
        pub active: bool,
    }

    pub struct NativeMapState {
        inner: SpinMutex<NativeMapStateInner>,
    }

    #[derive(Clone, Debug)]
    pub(crate) struct NativeMapStateInner {
        pub(crate) entries: Vec<MapEntry>,
        pub(crate) slots: Vec<MapSlot>,
        pub(crate) count: usize,
    }

    impl NativeMapState {
        pub fn new() -> NativeMapState {
            NativeMapState {
                inner: SpinMutex::new(NativeMapStateInner {
                    entries: Vec::new(),
                    slots: vec![
                        MapSlot { hash: 0, index: 0, state: SlotState::Empty };
                        8
                    ],
                    count: 0,
                }),
            }
        }

        fn read<R>(&self, f: impl FnOnce(&NativeMapStateInner) -> R) -> R {
            let inner = self.inner.lock();
            f(&inner)
        }

        fn write<R>(&self, f: impl FnOnce(&mut NativeMapStateInner) -> R) -> R {
            let mut inner = self.inner.lock();
            f(&mut *inner)
        }

        pub fn set(&self, key: &str, val: u64) {
            self.set_bytes(key.as_bytes(), val);
        }

        pub fn get(&self, key: &str) -> u64 {
            self.get_bytes(key.as_bytes())
        }

        pub fn has(&self, key: &str) -> bool {
            self.has_bytes(key.as_bytes())
        }

        pub fn delete(&self, key: &str) -> bool {
            self.delete_bytes(key.as_bytes())
        }

        pub fn set_bytes(&self, key: &[u8], val: u64) {
            self.write(|st| st.set_inner(key, val));
        }

        pub fn get_bytes(&self, key: &[u8]) -> u64 {
            self.read(|st| st.get_inner(key))
        }

        pub fn has_bytes(&self, key: &[u8]) -> bool {
            self.read(|st| st.has_inner(key))
        }

        pub fn delete_bytes(&self, key: &[u8]) -> bool {
            self.write(|st| st.delete_inner(key))
        }

        pub fn len(&self) -> usize {
            self.read(|st| st.count)
        }

        pub fn clear(&self) {
            self.write(|st| st.clear_inner());
        }

        pub fn keys(&self) -> Vec<String> {
            self.read(|st| st.keys_inner())
        }

        pub fn values(&self) -> Vec<u64> {
            self.read(|st| st.values_inner())
        }
    }

    impl NativeMapStateInner {

        fn find(&self, key: &[u8], hash: u64) -> Option<usize> {
            let mask = self.slots.len() - 1;
            let mut i = (hash as usize) & mask;
            // Bounded at one full cycle: with no Empty slot (all Live/Dead)
            // an absent-key probe would otherwise cycle forever. A present
            // key is always reached within one cycle (no Empty precedes it
            // on its probe chain), so the bound changes no terminating result.
            for _ in 0..self.slots.len() {
                match self.slots[i].state {
                    SlotState::Empty => return None,
                    SlotState::Live => {
                        if self.slots[i].hash == hash
                            && self.entries[self.slots[i].index].key.as_bytes() == key
                        {
                            return Some(self.slots[i].index);
                        }
                    }
                    SlotState::Dead => {}
                }
                i = (i + 1) & mask;
            }
            None
        }

        fn place(&mut self, hash: u64, index: usize) {
            let mask = self.slots.len() - 1;
            let mut i = (hash as usize) & mask;
            loop {
                if self.slots[i].state != SlotState::Live {
                    self.slots[i] = MapSlot { hash, index, state: SlotState::Live };
                    return;
                }
                i = (i + 1) & mask;
            }
        }

        fn grow(&mut self) -> Vec<usize> {
            let mut remap = vec![usize::MAX; self.entries.len()];
            let mut new_entries: Vec<MapEntry> = Vec::with_capacity(self.count);
            for (old_ix, entry) in self.entries.drain(..).enumerate() {
                if entry.active {
                    remap[old_ix] = new_entries.len();
                    new_entries.push(entry);
                }
            }
            self.entries = new_entries;
            let live: Vec<(u64, usize)> = self
                .slots
                .iter()
                .filter(|s| s.state == SlotState::Live)
                .map(|s| (s.hash, remap[s.index]))
                .collect();
            let mut new_len = self.slots.len();
            while self.count * 4 > new_len * 3 {
                new_len *= 2;
            }
            self.slots = vec![MapSlot { hash: 0, index: 0, state: SlotState::Empty }; new_len];
            for (hash, index) in live {
                self.place(hash, index);
            }
            remap
        }

        fn set_inner(&mut self, key: &[u8], val: u64) {
            let hash = fnv1a_bytes(key);
            if let Some(ix) = self.find(key, hash) {
                self.entries[ix].val = val;
                return;
            }
            let ix = self.entries.len();
            self.entries.push(MapEntry {
                key: String::from_utf8_lossy(key).into_owned(),
                val,
                active: true,
            });
            self.count += 1;
            let ix = if self.count * 4 > self.slots.len() * 3 {
                self.grow()[ix]
            } else {
                ix
            };
            self.place(hash, ix);
        }

        fn get_inner(&self, key: &[u8]) -> u64 {
            let hash = fnv1a_bytes(key);
            self.find(key, hash).map(|ix| self.entries[ix].val).unwrap_or(0)
        }

        fn has_inner(&self, key: &[u8]) -> bool {
            let hash = fnv1a_bytes(key);
            self.find(key, hash).is_some()
        }

        fn delete_inner(&mut self, key: &[u8]) -> bool {
            let hash = fnv1a_bytes(key);
            let mask = self.slots.len() - 1;
            let mut i = (hash as usize) & mask;
            // Bounded at one full cycle, same invariant as find: a present
            // key is reached within one cycle; with no Empty slot an absent
            // key would otherwise cycle forever.
            for _ in 0..self.slots.len() {
                match self.slots[i].state {
                    SlotState::Empty => return false,
                    SlotState::Live => {
                        if self.slots[i].hash == hash
                            && self.entries[self.slots[i].index].key.as_bytes() == key
                        {
                            self.slots[i].state = SlotState::Dead;
                            self.entries[self.slots[i].index].active = false;
                            self.count -= 1;
                            return true;
                        }
                    }
                    SlotState::Dead => {}
                }
                i = (i + 1) & mask;
            }
            false
        }

        fn clear_inner(&mut self) {
            self.entries.clear();
            for s in self.slots.iter_mut() {
                *s = MapSlot { hash: 0, index: 0, state: SlotState::Empty };
            }
            self.count = 0;
        }

        fn keys_inner(&self) -> Vec<String> {
            self.entries.iter().filter(|e| e.active).map(|e| e.key.clone()).collect()
        }

        fn values_inner(&self) -> Vec<u64> {
            self.entries.iter().filter(|e| e.active).map(|e| e.val).collect()
        }
    }

    pub(crate) fn map_of(map: *mut u8) -> Option<&'static NativeMapState> {
        if map.is_null() {
            return None;
        }
        Some(unsafe { &*(map as *mut NativeMapState) })
    }

    pub(crate) fn need_map(map: *mut u8) -> &'static NativeMapState {
        match map_of(map) {
            Some(m) => m,
            None => unsafe {
                rnx_panic(b"null map handle\0".as_ptr(), "null map handle".len());
            },
        }
    }

    #[unsafe(no_mangle)]
    pub unsafe extern "C" fn rnx_map_new() -> *mut u8 {
        Box::into_raw(Box::new(NativeMapState::new())) as *mut u8
    }

    #[unsafe(no_mangle)]
    pub unsafe extern "C" fn rnx_map_set(map: *mut u8, key: *const u8, val: u64) {
        let bytes = str_bytes(key);
        match core::str::from_utf8(bytes) {
            Ok(_) => need_map(map).set_bytes(bytes, val),
            Err(_) => need_map(map).set(&native_str(key), val),
        }
    }

    #[unsafe(no_mangle)]
    pub unsafe extern "C" fn rnx_map_get(map: *const u8, key: *const u8) -> u64 {
        let bytes = str_bytes(key);
        match core::str::from_utf8(bytes) {
            Ok(_) => need_map(map as *mut u8).get_bytes(bytes),
            Err(_) => need_map(map as *mut u8).get(&native_str(key)),
        }
    }

    #[unsafe(no_mangle)]
    pub unsafe extern "C" fn rnx_map_has(map: *const u8, key: *const u8) -> bool {
        let bytes = str_bytes(key);
        match core::str::from_utf8(bytes) {
            Ok(_) => need_map(map as *mut u8).has_bytes(bytes),
            Err(_) => need_map(map as *mut u8).has(&native_str(key)),
        }
    }

    #[unsafe(no_mangle)]
    pub unsafe extern "C" fn rnx_map_delete(map: *mut u8, key: *const u8) -> bool {
        let bytes = str_bytes(key);
        match core::str::from_utf8(bytes) {
            Ok(_) => need_map(map).delete_bytes(bytes),
            Err(_) => need_map(map).delete(&native_str(key)),
        }
    }

    #[unsafe(no_mangle)]
    pub unsafe extern "C" fn rnx_map_len(map: *const u8) -> usize {
        need_map(map as *mut u8).len()
    }

    #[unsafe(no_mangle)]
    pub unsafe extern "C" fn rnx_map_clear(map: *mut u8) {
        need_map(map).clear();
    }

    pub(crate) fn map_str_array(items: &[String]) -> *mut u8 {
        let out = unsafe { rnx_array_new(items.len(), 8) };
        if out.is_null() {
            return out;
        }
        for k in items {
            let s = alloc_str(k);
            if s.is_null() {
                return core::ptr::null_mut();
            }
            unsafe {
                rnx_array_push(out, s as u64, 8);
            }
        }
        out
    }

    pub(crate) fn map_int_array(items: &[u64]) -> *mut u8 {
        let out = unsafe { rnx_array_new(items.len(), 8) };
        if out.is_null() {
            return out;
        }
        for v in items {
            unsafe {
                rnx_array_push(out, *v, 8);
            }
        }
        out
    }

    #[unsafe(no_mangle)]
    pub unsafe extern "C" fn rnx_map_keys(map: *const u8) -> *mut u8 {
        map_str_array(&need_map(map as *mut u8).keys())
    }

    #[unsafe(no_mangle)]
    pub unsafe extern "C" fn rnx_map_values(map: *const u8) -> *mut u8 {
        map_int_array(&need_map(map as *mut u8).values())
    }

    #[unsafe(no_mangle)]
    pub unsafe extern "C" fn rnx_release_map(map: *mut u8) {
        if map.is_null() {
            return;
        }
        unsafe {
            drop(Box::from_raw(map as *mut NativeMapState));
        }
    }
}

#[cfg(feature = "freestanding")]
pub use freestanding_floor::*;
