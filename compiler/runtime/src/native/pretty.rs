use super::common::*;
use super::collections::*;

pub const PRETTY_MAX_DEPTH: usize = 3;

pub const KIND_INT: u64 = 1;
pub const KIND_BOOL: u64 = 2;
pub const KIND_FLOAT: u64 = 3;
pub const KIND_STR: u64 = 4;
pub const KIND_ANY: u64 = 5;
pub const KIND_ARRAY: u64 = 6;
pub const KIND_OBJ: u64 = 7;
pub const KIND_ENUM: u64 = 8;
pub const KIND_UINT: u64 = 10;

pub fn pretty_profile() -> u64 {
    if std::env::var_os("NO_COLOR").is_some() {
        return 0;
    }
    match std::env::var("COLORTERM") {
        Ok(ct) if ct == "truecolor" || ct == "24bit" => return 3,
        _ => {}
    }
    match std::env::var("TERM") {
        Ok(term) if term.contains("256color") => return 2,
        Ok(term) if !term.is_empty() && term != "dumb" => return 1,
        _ => return 0,
    }
}

fn cached_pretty_profile() -> u64 {
    static PROFILE: std::sync::OnceLock<u64> = std::sync::OnceLock::new();
    *PROFILE.get_or_init(pretty_profile)
}

fn tty_cache_probe<F: FnOnce(i64) -> bool>(
    cache: &std::sync::Mutex<std::collections::BTreeMap<i64, bool>>,
    fd: i64,
    probe: F,
) -> bool {
    {
        let guard = cache.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(v) = guard.get(&fd) {
            return *v;
        }
    }
    // The isatty syscall runs with no lock held. Two threads missing the
    // same fd concurrently probe twice and both insert the same value;
    // that duplicate syscall is benign. The re-lock insert is
    // unconditional, matching the previous insert-under-lock behavior.
    let v = probe(fd);
    cache.lock().unwrap_or_else(|e| e.into_inner()).insert(fd, v);
    v
}

fn cached_is_tty(fd: i64) -> bool {
    static CACHE: std::sync::OnceLock<
        std::sync::Mutex<std::collections::BTreeMap<i64, bool>>,
    > = std::sync::OnceLock::new();
    let cache = CACHE.get_or_init(|| std::sync::Mutex::new(std::collections::BTreeMap::new()));
    tty_cache_probe(cache, fd, super::io::io_is_tty_impl)
}

pub fn pretty_color_on(fd: i64) -> bool {
    cached_is_tty(fd) && cached_pretty_profile() != 0
}

const ARRAY_KIND_MAGIC: u64 = 0x4B4E;

fn pack_array_kind(kind: u64, aux: u64) -> u64 {
    (kind & 0xFF) | ((aux & 0xFFFF_FFFF_FF) << 8) | (ARRAY_KIND_MAGIC << 48)
}

fn unpack_array_kind(word: u64) -> Option<(u64, u64)> {
    if (word >> 48) != ARRAY_KIND_MAGIC {
        return None;
    }
    let kind = word & 0xFF;
    if kind == 0 || kind > 10 {
        return None;
    }
    Some((kind, (word >> 8) & 0xFFFF_FFFF_FF))
}

static CLASS_FIELDS: std::sync::LazyLock<
    std::sync::Mutex<std::collections::BTreeMap<u64, std::sync::Arc<[(String, String)]>>>,
> = std::sync::LazyLock::new(|| std::sync::Mutex::new(std::collections::BTreeMap::new()));

static ENUM_SCHEMA: std::sync::LazyLock<
    std::sync::Mutex<
        std::collections::BTreeMap<
            (u64, u64),
            std::sync::Arc<(std::sync::Arc<str>, std::sync::Arc<[String]>)>,
        >,
    >,
> = std::sync::LazyLock::new(|| std::sync::Mutex::new(std::collections::BTreeMap::new()));

static NAMESPACES: std::sync::LazyLock<
    std::sync::Mutex<
        std::collections::BTreeMap<
            u64,
            std::sync::Arc<(std::sync::Arc<str>, std::sync::Arc<[(String, String)]>)>,
        >,
    >,
> = std::sync::LazyLock::new(|| std::sync::Mutex::new(std::collections::BTreeMap::new()));

fn parse_pairs(desc: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
    for part in desc.split(',') {
        let part = part.trim();
        if part.is_empty() {
            continue;
        }
        match part.split_once(':') {
            Some((name, kind)) => out.push((name.trim().to_string(), kind.trim().to_string())),
            None => out.push((part.to_string(), String::new())),
        }
    }
    out
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_note_array_kind(ptr: *mut u8, kind: u64, aux: u64) {
    if ptr.is_null() {
        return;
    }
    unsafe {
        (ptr.add(8) as *mut u64).write_unaligned(pack_array_kind(kind, aux));
    }
}

thread_local! {
    static FIELDS_NOTE_CACHE: [std::cell::Cell<u64>; 128] =
        const { [const { std::cell::Cell::new(u64::MAX) }; 128] };
    static NAMESPACE_NOTE_CACHE: [std::cell::Cell<u64>; 128] =
        const { [const { std::cell::Cell::new(u64::MAX) }; 128] };
    static ENUM_NOTE_CACHE_U: [std::cell::Cell<u64>; 64] =
        const { [const { std::cell::Cell::new(u64::MAX) }; 64] };
    static ENUM_NOTE_CACHE_V: [std::cell::Cell<u64>; 64] =
        const { [const { std::cell::Cell::new(u64::MAX) }; 64] };
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_note_fields(idx: u64, desc: *const u8) {
    if desc.is_null() {
        return;
    }
    let slot = (idx as usize) & 127;
    if FIELDS_NOTE_CACHE.with(|c| c[slot].get() == idx) {
        return;
    }
    {
        let table = CLASS_FIELDS.lock().unwrap_or_else(|e| e.into_inner());
        if table.contains_key(&idx) {
            FIELDS_NOTE_CACHE.with(|c| c[slot].set(idx));
            return;
        }
    }
    let fields = parse_pairs(&native_str(desc));
    CLASS_FIELDS.lock().unwrap_or_else(|e| e.into_inner()).insert(idx, std::sync::Arc::from(fields));
    FIELDS_NOTE_CACHE.with(|c| c[slot].set(idx));
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_note_enum(_ptr: *mut u8, enu: u64, variant: u64, desc: *const u8) {
    if desc.is_null() {
        return;
    }
    let key = (enu, variant);
    let slot = ((enu as usize) ^ (variant as usize).wrapping_mul(0x9E37_79B9)) & 63;
    if ENUM_NOTE_CACHE_U.with(|c| c[slot].get()) == enu
        && ENUM_NOTE_CACHE_V.with(|c| c[slot].get()) == variant
    {
        return;
    }
    {
        let schema = ENUM_SCHEMA.lock().unwrap_or_else(|e| e.into_inner());
        if schema.contains_key(&key) {
            ENUM_NOTE_CACHE_U.with(|c| c[slot].set(enu));
            ENUM_NOTE_CACHE_V.with(|c| c[slot].set(variant));
            return;
        }
    }
    let text = native_str(desc);
    let (name, kinds) = match text.split_once(':') {
        Some((n, rest)) => (n.trim().to_string(), rest.split(',').map(|s| s.trim().to_string()).collect()),
        None => (text.trim().to_string(), Vec::new()),
    };
    ENUM_SCHEMA.lock().unwrap_or_else(|e| e.into_inner()).insert(
        key,
        std::sync::Arc::new((std::sync::Arc::from(name.as_str()), std::sync::Arc::from(kinds))),
    );
    ENUM_NOTE_CACHE_U.with(|c| c[slot].set(enu));
    ENUM_NOTE_CACHE_V.with(|c| c[slot].set(variant));
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_note_namespace(idx: u64, desc: *const u8) {
    if desc.is_null() {
        return;
    }
    let slot = (idx as usize) & 127;
    if NAMESPACE_NOTE_CACHE.with(|c| c[slot].get() == idx) {
        return;
    }
    {
        let table = NAMESPACES.lock().unwrap_or_else(|e| e.into_inner());
        if table.contains_key(&idx) {
            NAMESPACE_NOTE_CACHE.with(|c| c[slot].set(idx));
            return;
        }
    }
    let text = native_str(desc);
    let Some((alias, rest)) = text.split_once('|') else {
        return;
    };
    let mut exports = Vec::new();
    for part in split_escaped(rest, ',') {
        let part = part.trim();
        if part.is_empty() {
            continue;
        }
        let Some((name, kind)) = part.split_once(':') else {
            continue;
        };
        exports.push((unescape(name.trim()), kind.trim().to_string()));
    }
    NAMESPACES.lock().unwrap_or_else(|e| e.into_inner()).insert(
        idx,
        std::sync::Arc::new((
            std::sync::Arc::from(unescape(alias.trim()).as_str()),
            std::sync::Arc::from(exports),
        )),
    );
    NAMESPACE_NOTE_CACHE.with(|c| c[slot].set(idx));
}

fn split_escaped(s: &str, sep: char) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut it = s.chars();
    while let Some(c) = it.next() {
        if c == '\\' {
            match it.next() {
                Some(o) => {
                    cur.push('\\');
                    cur.push(o);
                }
                None => cur.push('\\'),
            }
        } else if c == sep {
            out.push(cur);
            cur = String::new();
        } else {
            cur.push(c);
        }
    }
    out.push(cur);
    out
}

fn unescape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut it = s.chars();
    while let Some(c) = it.next() {
        if c == '\\' {
            match it.next() {
                Some('p') => out.push('|'),
                Some('s') => out.push(';'),
                Some('c') => out.push(':'),
                Some('m') => out.push(','),
                Some('e') => out.push('='),
                Some('\\') => out.push('\\'),
                Some(o) => {
                    out.push('\\');
                    out.push(o);
                }
                None => out.push('\\'),
            }
        } else {
            out.push(c);
        }
    }
    out
}

fn escape_note(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '|' => out.push_str("\\p"),
            ';' => out.push_str("\\s"),
            ':' => out.push_str("\\c"),
            ',' => out.push_str("\\m"),
            '=' => out.push_str("\\e"),
            _ => out.push(c),
        }
    }
    out
}

pub(crate) fn pretty_untrack(ptr: usize) {
    if ptr != 0 {
        unsafe {
            ((ptr as *mut u8).add(8) as *mut u64).write_unaligned(0);
        }
    }
}

fn array_kind_of(ptr: usize) -> Option<(u64, u64)> {
    if ptr == 0 || ptr & 7 != 0 || (ptr as u64) >> 48 != 0 {
        return None;
    }
    #[cfg(all(
        target_pointer_width = "64",
        any(target_os = "linux", target_os = "macos", target_os = "windows")
    ))]
    if ptr < (1usize << 40) {
        return None;
    }
    let word = unsafe { ((ptr as *const u8).add(8) as *const u64).read_unaligned() };
    unpack_array_kind(word)
}

fn class_fields_of(idx: u64) -> Option<std::sync::Arc<[(String, String)]>> {
    CLASS_FIELDS.lock().unwrap_or_else(|e| e.into_inner()).get(&idx).cloned()
}

fn class_fields_position(idx: u64, field_name: &str) -> Option<usize> {
    CLASS_FIELDS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&idx)
        .and_then(|fields| fields.iter().position(|(n, _)| n == field_name))
}

fn class_fields_present(idx: u64) -> bool {
    CLASS_FIELDS.lock().unwrap_or_else(|e| e.into_inner()).contains_key(&idx)
}

fn enum_schema_of(
    enu: u64,
    variant: u64,
) -> Option<std::sync::Arc<(std::sync::Arc<str>, std::sync::Arc<[String]>)>> {
    ENUM_SCHEMA.lock().unwrap_or_else(|e| e.into_inner()).get(&(enu, variant)).cloned()
}

fn enum_inst_of(ptr: usize) -> Option<(u64, u64)> {
    let word = read_word(ptr as *const u8, 8);
    if word & (1u64 << 63) == 0 {
        return None;
    }
    Some((word & !(1u64 << 63), read_word(ptr as *const u8, 16)))
}

fn namespace_of(
    idx: u64,
) -> Option<std::sync::Arc<(std::sync::Arc<str>, std::sync::Arc<[(String, String)]>)>> {
    NAMESPACES.lock().unwrap_or_else(|e| e.into_inner()).get(&idx).cloned()
}

fn short_name(name: &str) -> &str {
    name.rsplit('.').next().unwrap_or(name)
}

fn box_payload(any: u64) -> Option<(u64, u64)> {
    let addr = any_box_addr(any)?;
    let payload = unsafe { ((addr as *const u8).add(8) as *const u64).read_unaligned() };
    Some((payload, any & ANY_BOX_MASK))
}

fn read_word(ptr: *const u8, off: usize) -> u64 {
    unsafe { (ptr.add(off) as *const u64).read_unaligned() }
}

fn dec_u64_str(mut v: u64, buf: &mut [u8; 20]) -> &str {
    let mut i = buf.len();
    if v == 0 {
        i -= 1;
        buf[i] = b'0';
    } else {
        while v > 0 {
            i -= 1;
            buf[i] = b'0' + (v % 10) as u8;
            v /= 10;
        }
    }
    unsafe { std::str::from_utf8_unchecked(&buf[i..]) }
}

fn dec_i64_str(v: i64, buf: &mut [u8; 20]) -> &str {
    let neg = v < 0;
    let mut mag = v.unsigned_abs();
    let mut i = buf.len();
    if mag == 0 {
        i -= 1;
        buf[i] = b'0';
    } else {
        while mag > 0 {
            i -= 1;
            buf[i] = b'0' + (mag % 10) as u8;
            mag /= 10;
        }
    }
    if neg {
        i -= 1;
        buf[i] = b'-';
    }
    unsafe { std::str::from_utf8_unchecked(&buf[i..]) }
}

struct Walker {
    color: bool,
    stack: Vec<usize>,
}

impl Walker {
    fn paint(&self, code: &str, text: &str, out: &mut String) {
        if self.color {
            out.push_str("\x1b[");
            out.push_str(code);
            out.push('m');
            out.push_str(text);
            out.push_str("\x1b[0m");
        } else {
            out.push_str(text);
        }
    }

    fn num(&self, text: &str, out: &mut String) {
        self.paint("36", text, out);
    }

    fn num_i64(&self, v: i64, out: &mut String) {
        let mut buf = [0u8; 20];
        let text = dec_i64_str(v, &mut buf);
        self.num(text, out);
    }

    fn num_u64(&self, v: u64, out: &mut String) {
        let mut buf = [0u8; 20];
        let text = dec_u64_str(v, &mut buf);
        self.num(text, out);
    }

    fn num_float(&self, v: f64, out: &mut String) {
        if self.color {
            out.push_str("\x1b[36m");
            fmt_float_into(v, out);
            out.push_str("\x1b[0m");
        } else {
            fmt_float_into(v, out);
        }
    }

    fn str_tok(&self, text: &str, out: &mut String) {
        self.paint("32", text, out);
    }

    fn boolean(&self, text: &str, out: &mut String) {
        self.paint("35", text, out);
    }

    fn key<F>(&mut self, render: F, out: &mut String)
    where
        F: FnOnce(&mut Walker, &mut String),
    {
        if self.color {
            self.color = false;
            out.push_str("\x1b[33m");
            render(self, out);
            self.color = true;
            out.push_str("\x1b[0m");
        } else {
            render(self, out);
        }
    }

    fn fmt_null(&self, out: &mut String) {
        self.boolean("null", out);
    }

    fn fmt_scalar_box(&self, payload: u64, marker: u64, out: &mut String) {
        match marker as u32 {
            x if x == ANY_BOX_INT as u32 => self.num_i64(payload as i64, out),
            x if x == ANY_BOX_UINT as u32 => self.num_u64(payload, out),
            x if x == ANY_BOX_BOOL as u32 => self.boolean(if payload & 1 != 0 { "true" } else { "false" }, out),
            x if x == ANY_BOX_FLOAT as u32 => self.num_float(f64::from_bits(payload), out),
            _ => {
                if payload == 0 {
                    self.fmt_null(out);
                } else {
                    self.str_tok(&String::from_utf8_lossy(str_bytes(payload as *const u8)), out);
                }
            }
        }
    }

    fn fmt_any(&mut self, bits: u64, depth: usize, out: &mut String) {
        if bits == 0 {
            self.fmt_null(out);
            return;
        }
        if let Some((payload, marker)) = box_payload(bits) {
            self.fmt_scalar_box(payload, marker, out);
            return;
        }
        if let Some(kind) = heap_kind_of(bits) {
            let ptr = bits as *mut u8;
            match kind {
                HEAP_STR => self.str_tok(&String::from_utf8_lossy(str_bytes(ptr as *const u8)), out),
                HEAP_ARRAY => self.fmt_array_ptr(ptr, depth, out),
                HEAP_OBJ => self.fmt_obj_ptr(ptr, depth, out),
                HEAP_ENUM => self.fmt_enum_ptr(ptr, depth, out),
                _ => out.push_str("<fn>"),
            }
            return;
        }
        if let Some((kind, aux)) = array_kind_of(bits as usize) {
            let _ = (kind, aux);
            self.fmt_array_ptr(bits as *mut u8, depth, out);
            return;
        }
        if enum_inst_of(bits as usize).is_some() {
            self.fmt_enum_ptr(bits as *mut u8, depth, out);
            return;
        }
        let idx = unsafe { rnx_obj_class(bits as *const u8) };
        if idx == 0 {
            self.str_tok(&String::from_utf8_lossy(str_bytes(bits as *const u8)), out);
        } else if class_fields_present(idx) {
            self.fmt_obj_ptr(bits as *mut u8, depth, out);
        } else {
            out.push_str("<unknown>");
        }
    }

    fn fmt_elem(&mut self, kind: u64, aux: u64, bits: u64, depth: usize, out: &mut String) {
        match kind {
            KIND_INT => self.num_i64(bits as i64, out),
            KIND_UINT => self.num_u64(bits, out),
            KIND_BOOL => self.boolean(if bits & 1 != 0 { "true" } else { "false" }, out),
            KIND_FLOAT => self.num_float(f64::from_bits(bits), out),
            KIND_STR => {
                if bits == 0 {
                    self.fmt_null(out);
                } else {
                    self.str_tok(&String::from_utf8_lossy(str_bytes(bits as *const u8)), out);
                }
            }
            KIND_ARRAY => {
                if bits == 0 {
                    self.fmt_null(out);
                } else {
                    self.fmt_array_ptr(bits as *mut u8, depth, out);
                }
            }
            KIND_OBJ => {
                if bits == 0 {
                    self.fmt_null(out);
                } else {
                    self.fmt_obj_ptr(bits as *mut u8, depth, out);
                }
            }
            KIND_ENUM => {
                if bits == 0 {
                    self.fmt_null(out);
                } else {
                    self.fmt_enum_noted(bits as *mut u8, aux, depth, out);
                }
            }
            _ => self.fmt_any(bits, depth, out),
        }
    }

    fn fmt_array_ptr(&mut self, ptr: *mut u8, depth: usize, out: &mut String) {
        if depth >= PRETTY_MAX_DEPTH {
            out.push_str("...");
            return;
        }
        let key = ptr as usize;
        if self.stack.contains(&key) {
            out.push_str("<cycle>");
            return;
        }
        let (kind, aux) = array_kind_of(key).unwrap_or((KIND_ANY, 0));
        let len = arr_len(ptr as *const u8);
        self.stack.push(key);
        out.push('[');
        for i in 0..len {
            if i > 0 {
                out.push_str(", ");
            }
            let bits = unsafe { rnx_array_get(ptr as *const u8, i, 8) };
            self.fmt_elem(kind, aux, bits, depth + 1, out);
        }
        out.push(']');
        self.stack.pop();
    }

    fn fmt_obj_ptr(&mut self, ptr: *mut u8, depth: usize, out: &mut String) {
        if depth >= PRETTY_MAX_DEPTH {
            out.push_str("...");
            return;
        }
        let key = ptr as usize;
        if self.stack.contains(&key) {
            out.push_str("<cycle>");
            return;
        }
        let idx = unsafe { rnx_obj_class(ptr as *const u8) };
        if let Some(ns) = namespace_of(idx) {
            self.stack.push(key);
            self.fmt_namespace(&ns.0, &ns.1, depth, out);
            self.stack.pop();
            return;
        }
        let full = type_name_get(idx);
        let name = full.as_deref().map(short_name).unwrap_or("Unknown");
        if name == "Map" {
            self.stack.push(key);
            self.fmt_gmap(ptr, depth, out);
            self.stack.pop();
            return;
        }
        if name == "Set" {
            self.stack.push(key);
            self.fmt_set(ptr, depth, out);
            self.stack.pop();
            return;
        }
        let fields = class_fields_of(idx);
        match fields {
            None => {
                out.push_str(name);
                out.push_str("{...}");
            }
            Some(fields) => {
                self.stack.push(key);
                out.push_str(name);
                out.push('{');
                for (i, (fname, fkind)) in fields.iter().enumerate() {
                    if i > 0 {
                        out.push_str(", ");
                    }
                    let slot = read_word(ptr as *const u8, 16 + i * 8);
                    self.key(|_w, o| o.push_str(fname), out);
                    out.push_str(": ");
                    self.fmt_field(fkind, slot, depth + 1, out);
                }
                out.push('}');
                self.stack.pop();
            }
        }
    }

    fn fmt_namespace(&mut self, alias: &str, exports: &[(String, String)], depth: usize, out: &mut String) {
        if depth >= PRETTY_MAX_DEPTH {
            out.push_str("...");
            return;
        }
        out.push_str("[Module ");
        out.push_str(alias);
        if exports.is_empty() {
            out.push_str("] {}");
            return;
        }
        out.push_str("] { ");
        for (i, (name, kind)) in exports.iter().enumerate() {
            if i > 0 {
                out.push_str(", ");
            }
            self.key(|_w, o| o.push_str(name), out);
            out.push_str(": ");
            if kind == "fn" {
                out.push_str("[Function: ");
                out.push_str(name);
                out.push_str("]");
            } else if kind == "class" {
                out.push_str("[Class: ");
                out.push_str(name);
                out.push_str("]");
            } else if kind == "enum" {
                out.push_str("[Enum: ");
                out.push_str(name);
                out.push_str("]");
            } else if kind == "null" {
                self.fmt_null(out);
            } else if let Some(v) = kind.strip_prefix("int=") {
                self.num_i64(v.parse::<i64>().unwrap_or(0), out);
            } else if let Some(v) = kind.strip_prefix("bool=") {
                self.boolean(if v == "true" { "true" } else { "false" }, out);
            } else if let Some(v) = kind.strip_prefix("float=") {
                let bits = v.parse::<u64>().unwrap_or(0);
                self.num_float(f64::from_bits(bits), out);
            } else if let Some(v) = kind.strip_prefix("str=") {
                if v.contains('\\') {
                    self.str_tok(&unescape(v), out);
                } else {
                    self.str_tok(v, out);
                }
            } else {
                out.push_str("<unknown>");
            }
        }
        out.push_str(" }");
    }

    fn fmt_field(&mut self, fkind: &str, slot: u64, depth: usize, out: &mut String) {
        let (kind, aux) = field_kind(fkind);
        self.fmt_elem(kind, aux, slot, depth, out);
    }

    fn fmt_gmap(&mut self, ptr: *mut u8, depth: usize, out: &mut String) {
        let inner =
            class_fields_position(unsafe { rnx_obj_class(ptr as *const u8) }, "handle").map(|i| read_word(ptr as *const u8, 16 + i * 8));
        let handle = match inner {
            Some(h) if h != 0 => h as *mut u8,
            _ => {
                out.push_str("{}");
                return;
            }
        };
        let live = gmap_live_ptr(handle);
        if live.is_null() {
            out.push_str("{}");
            return;
        }
        let pairs = gmap_state(live).snapshot();
        out.push('{');
        for (i, (k, v)) in pairs.iter().enumerate() {
            if i > 0 {
                out.push_str(", ");
            }
            self.key(|w, o| w.fmt_any(*k, depth + 1, o), out);
            out.push_str(": ");
            self.fmt_any(*v, depth + 1, out);
            unsafe {
                rnx_any_release(*k);
                rnx_any_release(*v);
            }
        }
        out.push('}');
    }

    fn fmt_set(&mut self, ptr: *mut u8, depth: usize, out: &mut String) {
        let inner =
            class_fields_position(unsafe { rnx_obj_class(ptr as *const u8) }, "inner").map(|i| read_word(ptr as *const u8, 16 + i * 8));
        let map_ptr = match inner {
            Some(p) if p != 0 => p as *mut u8,
            _ => {
                out.push_str("Set{...}");
                return;
            }
        };
        let midx = unsafe { rnx_obj_class(map_ptr as *const u8) };
        let handle = class_fields_position(midx, "handle").map(|i| read_word(map_ptr as *const u8, 16 + i * 8));
        let handle = match handle {
            Some(h) if h != 0 => h as *mut u8,
            _ => {
                out.push_str("Set{...}");
                return;
            }
        };
        let live = gmap_live_ptr(handle);
        if live.is_null() {
            out.push_str("Set{...}");
            return;
        }
        let pairs = gmap_state(live).snapshot();
        out.push('[');
        for (i, (k, v)) in pairs.iter().enumerate() {
            if i > 0 {
                out.push_str(", ");
            }
            self.fmt_any(*k, depth + 1, out);
            unsafe {
                rnx_any_release(*k);
                rnx_any_release(*v);
            }
        }
        out.push(']');
    }

    fn fmt_enum_noted(&mut self, ptr: *mut u8, enu_hint: u64, depth: usize, out: &mut String) {
        if depth >= PRETTY_MAX_DEPTH {
            out.push_str("...");
            return;
        }
        let key = ptr as usize;
        if self.stack.contains(&key) {
            out.push_str("<cycle>");
            return;
        }
        let variant = read_word(ptr as *const u8, 16);
        let enu = enum_inst_of(key).map(|(e, _)| e).unwrap_or(enu_hint);
        self.stack.push(key);
        self.fmt_enum_parts(ptr, enu, variant, depth, out);
        self.stack.pop();
    }

    fn fmt_enum_ptr(&mut self, ptr: *mut u8, depth: usize, out: &mut String) {
        if depth >= PRETTY_MAX_DEPTH {
            out.push_str("...");
            return;
        }
        let key = ptr as usize;
        if self.stack.contains(&key) {
            out.push_str("<cycle>");
            return;
        }
        let variant = read_word(ptr as *const u8, 16);
        let enu = enum_inst_of(key).map(|(e, _)| e).unwrap_or(u64::MAX);
        self.stack.push(key);
        self.fmt_enum_parts(ptr, enu, variant, depth, out);
        self.stack.pop();
    }

    fn fmt_enum_parts(&mut self, ptr: *mut u8, enu: u64, variant: u64, depth: usize, out: &mut String) {
        match enum_schema_of(enu, variant) {
            None => {
                out.push_str("Unknown");
            }
            Some(schema) => {
                out.push_str(short_name(&schema.0));
                if !schema.1.is_empty() {
                    out.push('(');
                    for (i, k) in schema.1.iter().enumerate() {
                        if i > 0 {
                            out.push_str(", ");
                        }
                        let slot = read_word(ptr as *const u8, 24 + i * 8);
                        let (kind, aux) = field_kind(k);
                        self.fmt_elem(kind, aux, slot, depth + 1, out);
                    }
                    out.push(')');
                }
            }
        }
    }
}

fn field_kind(desc: &str) -> (u64, u64) {
    let desc = desc.trim();
    if let Some(rest) = desc.strip_prefix("enum:") {
        return (KIND_ENUM, rest.trim().parse::<u64>().unwrap_or(u64::MAX));
    }
    match desc {
        "int" => (KIND_INT, 0),
        "bool" => (KIND_BOOL, 0),
        "float" => (KIND_FLOAT, 0),
        "str" => (KIND_STR, 0),
        "array" => (KIND_ARRAY, 0),
        "obj" => (KIND_OBJ, 0),
        "any" => (KIND_ANY, 0),
        _ => (KIND_ANY, 0),
    }
}

pub fn pretty_any_plain(bits: u64) -> String {
    let mut w = Walker { color: false, stack: Vec::new() };
    let mut out = String::new();
    w.fmt_any(bits, 0, &mut out);
    out
}

pub fn pretty_any_colored(bits: u64, fd: i64) -> String {
    let mut w = Walker { color: pretty_color_on(fd), stack: Vec::new() };
    let mut out = String::new();
    w.fmt_any(bits, 0, &mut out);
    out
}

pub fn pretty_scalar_tagged(bits: u64, tag: u32) -> String {
    match tag {
        TAG_INT => (bits as i64).to_string(),
        TAG_BOOL => (if bits != 0 { "true" } else { "false" }).to_string(),
        TAG_FLOAT => fmt_float(f64::from_bits(bits)),
        TAG_STR => {
            if bits == 0 {
                "null".to_string()
            } else {
                String::from_utf8_lossy(str_bytes(bits as *const u8)).into_owned()
            }
        }
        _ => pretty_any_plain(bits),
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_io_pretty(any: u64, fd: i64) -> *mut u8 {
    alloc_str(&pretty_any_colored(any, fd))
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn __rnx_pretty_color_on(fd: i64) -> i64 {
    if pretty_color_on(fd) { 1 } else { 0 }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn __rnx_note_fields_desc(idx: u64) -> *mut u8 {
    let Some(fields) = class_fields_of(idx) else {
        return std::ptr::null_mut();
    };
    let mut out = String::new();
    for (i, (name, kind)) in fields.iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        out.push_str(name);
        out.push(':');
        out.push_str(kind);
    }
    alloc_str(&out)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn __rnx_note_enum_desc(enu: u64, variant: u64) -> *mut u8 {
    let Some(schema) = enum_schema_of(enu, variant) else {
        return std::ptr::null_mut();
    };
    let mut out = schema.0.to_string();
    if !schema.1.is_empty() {
        out.push(':');
        out.push_str(&schema.1.join(","));
    }
    alloc_str(&out)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn __rnx_note_namespace_desc(idx: u64) -> *mut u8 {
    let Some(ns) = namespace_of(idx) else {
        return std::ptr::null_mut();
    };
    let mut out = escape_note(&ns.0);
    out.push('|');
    for (i, (name, kind)) in ns.1.iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        out.push_str(&escape_note(name));
        out.push(':');
        out.push_str(kind);
    }
    alloc_str(&out)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn __rnx_heap_kind(any: u64) -> i64 {
    heap_kind_of(any).map(|kind| kind as i64).unwrap_or(-1)
}

// An inline scalar's address is borrowed thread-local scratch (see any_box_addr): read the payload word at addr + 8 before any other inline decode on this thread, and never free or retain through it.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn __rnx_any_box_addr(any: u64) -> i64 {
    any_box_addr(any).map(|addr| addr as i64).unwrap_or(0)
}

// The returned substrate array holds flat retained key/value words in snapshot order (null when the live pointer is null). The caller releases each pair with rnx_any_release and the shell with rnx_release_array(arr, 8, None).
#[unsafe(no_mangle)]
pub unsafe extern "C" fn __rnx_gmap_snapshot(handle: *mut u8) -> *mut u8 {
    let live = gmap_live_ptr(handle);
    if live.is_null() {
        return std::ptr::null_mut();
    }
    let pairs = gmap_state(live).snapshot();
    let out = unsafe { rnx_array_new(pairs.len() * 2, 8) };
    if out.is_null() {
        for (key, val) in &pairs {
            unsafe {
                rnx_any_release(*key);
                rnx_any_release(*val);
            }
        }
        return std::ptr::null_mut();
    }
    for (key, val) in &pairs {
        unsafe {
            rnx_array_push(out, *key, 8);
            rnx_array_push(out, *val, 8);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn profile_rules_in_order() {
        unsafe { std::env::set_var("NO_COLOR", "1") };
        assert_eq!(pretty_profile(), 0);
        unsafe { std::env::set_var("NO_COLOR", "") };
        assert_eq!(pretty_profile(), 0);
        unsafe { std::env::remove_var("NO_COLOR") };
        unsafe { std::env::set_var("COLORTERM", "truecolor") };
        unsafe { std::env::set_var("TERM", "xterm") };
        assert_eq!(pretty_profile(), 3);
        unsafe { std::env::remove_var("COLORTERM") };
        unsafe { std::env::set_var("TERM", "xterm-256color") };
        assert_eq!(pretty_profile(), 2);
        unsafe { std::env::set_var("TERM", "dumb") };
        assert_eq!(pretty_profile(), 0);
        unsafe { std::env::remove_var("TERM") };
        assert_eq!(pretty_profile(), 0);
        unsafe { std::env::set_var("TERM", "xterm") };
        assert_eq!(pretty_profile(), 1);
        unsafe { std::env::remove_var("TERM") };
    }

    #[test]
    fn plain_scalars_have_no_escapes() {
        assert_eq!(pretty_any_plain(0), "null");
    }

    #[test]
    fn walker_key_color_wraps_without_inner_color() {
        let mut w = Walker { color: true, stack: Vec::new() };
        let mut out = String::new();
        w.key(|w, o| w.str_tok("abc", o), &mut out);
        assert_eq!(out, "\x1b[33mabc\x1b[0m");
        assert!(w.color);
        let mut plain = Walker { color: false, stack: Vec::new() };
        let mut out = String::new();
        plain.key(|w, o| w.str_tok("abc", o), &mut out);
        assert_eq!(out, "abc");
    }

    #[test]
    fn short_name_takes_suffix_without_allocating() {
        assert_eq!(short_name("a.b.Map"), "Map");
        assert_eq!(short_name("Map"), "Map");
        assert_eq!(short_name("a.b."), "");
    }

    #[test]
    fn dec_helpers_match_to_string() {
        let mut buf = [0u8; 20];
        for v in [0i64, 1, -1, 42, -5, 100, -100, i64::MAX, i64::MIN, i64::MIN + 1] {
            assert_eq!(dec_i64_str(v, &mut buf), v.to_string().as_str());
        }
        for v in [0u64, 1, 7, 42, 100, u64::MAX, u64::MAX - 1] {
            assert_eq!(dec_u64_str(v, &mut buf), v.to_string().as_str());
        }
        assert_eq!(dec_i64_str(i64::MIN, &mut buf), "-9223372036854775808");
        assert_eq!(dec_u64_str(u64::MAX, &mut buf), "18446744073709551615");
    }

    #[test]
    fn pretty_boxed_int_edges() {
        unsafe {
            let min = rnx_any_box(TAG_INT, i64::MIN as u64);
            assert_eq!(pretty_any_plain(min), "-9223372036854775808");
            rnx_any_release(min);
            let max = rnx_any_box(TAG_UINT, u64::MAX);
            assert_eq!(pretty_any_plain(max), "18446744073709551615");
            rnx_any_release(max);
            let zero = rnx_any_box(TAG_INT, 0);
            assert_eq!(pretty_any_plain(zero), "0");
            rnx_any_release(zero);
        }
    }

    #[test]
    fn pretty_boxed_float_edges() {
        for v in [0.0, -0.0, 1.0, 1.5, -2.25, f64::INFINITY, f64::NEG_INFINITY, f64::NAN] {
            unsafe {
                let boxed = rnx_any_box(TAG_FLOAT, v.to_bits());
                assert_eq!(pretty_any_plain(boxed), fmt_float(v), "{v:?}");
                rnx_any_release(boxed);
            }
        }
        assert_eq!(pretty_scalar_tagged(1.0f64.to_bits(), TAG_FLOAT), "1.0");
        assert_eq!(pretty_scalar_tagged(f64::NAN.to_bits(), TAG_FLOAT), "NaN");
    }

    #[test]
    fn tty_cache_miss_probes_without_holding_lock() {
        let cache = std::sync::Mutex::new(std::collections::BTreeMap::new());
        let probed = tty_cache_probe(&cache, 1, |fd| {
            assert_eq!(fd, 1);
            assert!(cache.try_lock().is_ok());
            true
        });
        assert!(probed);
        assert_eq!(cache.lock().unwrap().get(&1), Some(&true));
        let hit = tty_cache_probe(&cache, 1, |_| panic!("probe ran on cache hit"));
        assert!(hit);
        let miss2 = tty_cache_probe(&cache, 2, |_| false);
        assert!(!miss2);
        assert_eq!(cache.lock().unwrap().get(&1), Some(&true));
        assert_eq!(cache.lock().unwrap().get(&2), Some(&false));
    }

    #[test]
    fn cached_is_tty_matches_impl_and_is_fd_independent() {
        for fd in [-1i64, 1, 65_535] {
            let want = super::super::io::io_is_tty_impl(fd);
            assert_eq!(cached_is_tty(fd), want);
            assert_eq!(cached_is_tty(fd), want);
        }
        assert_eq!(cached_is_tty(-1), false);
        assert_eq!(cached_is_tty(65_535), false);
    }

    #[test]
    fn cached_is_tty_concurrent_miss_agrees() {
        const THREADS: usize = 8;
        let want = super::super::io::io_is_tty_impl(1);
        std::thread::scope(|s| {
            for _ in 0..THREADS {
                s.spawn(move || {
                    for _ in 0..50 {
                        assert_eq!(cached_is_tty(1), want);
                    }
                });
            }
        });
    }

    #[test]
    fn array_kind_body_word_parallel_balance() {
        const THREADS: usize = 8;
        const ITERS: usize = 400;
        std::thread::scope(|s| {
            for t in 0..THREADS {
                s.spawn(move || unsafe {
                    for i in 0..ITERS {
                        let addr = crate::native::rnx_alloc(48, 8);
                        assert!(!addr.is_null());
                        let addr = addr as usize;
                        rnx_note_array_kind(addr as *mut u8, 6, i as u64);
                        assert_eq!(array_kind_of(addr), Some((6, i as u64)));
                        rnx_note_array_kind(addr as *mut u8, 1, 0);
                        assert_eq!(array_kind_of(addr), Some((1, 0)));
                        pretty_untrack(addr);
                        assert_eq!(array_kind_of(addr), None);
                        crate::native::rnx_free(addr as *mut u8, 48);
                    }
                });
            }
        });
    }

    fn desc_text(ptr: *mut u8) -> String {
        assert!(!ptr.is_null());
        let text = native_str(ptr);
        unsafe { crate::native::rnx_str_free(ptr) };
        text
    }

    #[test]
    fn note_fields_desc_round_trip() {
        unsafe {
            assert!(__rnx_note_fields_desc(0x10BC_0FF1).is_null());
            let planted = alloc_str("width:int,height:float,label:str");
            rnx_note_fields(0x10BC_0001, planted);
            assert_eq!(
                desc_text(__rnx_note_fields_desc(0x10BC_0001)),
                "width:int,height:float,label:str"
            );
            let fields = class_fields_of(0x10BC_0001).expect("fields noted");
            assert_eq!(fields.as_ref(), [
                ("width".to_string(), "int".to_string()),
                ("height".to_string(), "float".to_string()),
                ("label".to_string(), "str".to_string()),
            ]);
            crate::native::rnx_str_free(planted);
            let planted = alloc_str("lonely");
            rnx_note_fields(0x10BC_0002, planted);
            assert_eq!(desc_text(__rnx_note_fields_desc(0x10BC_0002)), "lonely:");
            crate::native::rnx_str_free(planted);
            let planted = alloc_str("");
            rnx_note_fields(0x10BC_0003, planted);
            assert_eq!(desc_text(__rnx_note_fields_desc(0x10BC_0003)), "");
            crate::native::rnx_str_free(planted);
        }
    }

    #[test]
    fn note_enum_desc_round_trip() {
        unsafe {
            assert!(__rnx_note_enum_desc(0x10BC_1001, 99).is_null());
            let planted = alloc_str("Shape:int,str");
            rnx_note_enum(std::ptr::null_mut(), 0x10BC_1001, 3, planted);
            assert_eq!(desc_text(__rnx_note_enum_desc(0x10BC_1001, 3)), "Shape:int,str");
            let schema = enum_schema_of(0x10BC_1001, 3).expect("enum noted");
            assert_eq!(&*schema.0, "Shape");
            assert_eq!(schema.1.as_ref(), ["int".to_string(), "str".to_string()]);
            crate::native::rnx_str_free(planted);
            let planted = alloc_str("Bare");
            rnx_note_enum(std::ptr::null_mut(), 0x10BC_1001, 4, planted);
            assert_eq!(desc_text(__rnx_note_enum_desc(0x10BC_1001, 4)), "Bare");
            crate::native::rnx_str_free(planted);
            let planted = alloc_str("Odd:");
            rnx_note_enum(std::ptr::null_mut(), 0x10BC_1001, 5, planted);
            assert_eq!(desc_text(__rnx_note_enum_desc(0x10BC_1001, 5)), "Odd:");
            crate::native::rnx_str_free(planted);
        }
    }

    #[test]
    fn note_namespace_desc_round_trip() {
        unsafe {
            assert!(__rnx_note_namespace_desc(0x10BC_2FF1).is_null());
            let planted = alloc_str(r"a\pb|n\cm:int=1,plain:str=a\sb");
            rnx_note_namespace(0x10BC_2001, planted);
            assert_eq!(
                desc_text(__rnx_note_namespace_desc(0x10BC_2001)),
                r"a\pb|n\cm:int=1,plain:str=a\sb"
            );
            let ns = namespace_of(0x10BC_2001).expect("namespace noted");
            assert_eq!(&*ns.0, "a|b");
            assert_eq!(ns.1.as_ref(), [
                ("n:m".to_string(), "int=1".to_string()),
                ("plain".to_string(), r"str=a\sb".to_string()),
            ]);
            crate::native::rnx_str_free(planted);
            let planted = alloc_str(r"x\\y|z:bool=true");
            rnx_note_namespace(0x10BC_2002, planted);
            assert_eq!(desc_text(__rnx_note_namespace_desc(0x10BC_2002)), r"x\\y|z:bool=true");
            assert_eq!(&*namespace_of(0x10BC_2002).expect("namespace noted").0, r"x\y");
            crate::native::rnx_str_free(planted);
        }
    }

    #[test]
    fn heap_kind_export_matrix() {
        unsafe {
            for kind in [HEAP_ARRAY, HEAP_STR, HEAP_OBJ, HEAP_ENUM, HEAP_BOX] {
                let ptr = rnx_alloc(16, 8);
                assert!(!ptr.is_null());
                (ptr as *mut u32).write(1);
                rnx_heap_track(ptr, kind, 8, 0);
                assert_eq!(__rnx_heap_kind(ptr as u64), kind as i64);
                heap_untrack(ptr);
                assert_eq!(__rnx_heap_kind(ptr as u64), -1);
                rnx_free(ptr, 16);
            }
            assert_eq!(__rnx_heap_kind(0), -1);
            assert_eq!(__rnx_heap_kind(42), -1);
            let inline = rnx_any_box(TAG_INT, 5);
            assert_eq!(__rnx_heap_kind(inline), -1);
            rnx_any_release(inline);
            let boxed = rnx_any_box(TAG_FLOAT, 1.5f64.to_bits());
            assert_eq!(__rnx_heap_kind(boxed), -1);
            rnx_any_release(boxed);
        }
    }

    #[test]
    fn any_box_addr_export_membership() {
        unsafe {
            assert_eq!(__rnx_any_box_addr(0), 0);
            assert_eq!(__rnx_any_box_addr(42), 0);
            let ptr = rnx_alloc(16, 8);
            assert!(!ptr.is_null());
            assert_eq!(__rnx_any_box_addr(ptr as u64 | ANY_BOX_INT), 0);
            rnx_free(ptr, 16);
            let boxed = rnx_any_box(TAG_FLOAT, 1.5f64.to_bits());
            let addr = __rnx_any_box_addr(boxed);
            assert_eq!(addr, (boxed & !ANY_BOX_MASK) as i64);
            assert_eq!(
                ((addr as *const u8).add(8) as *const u64).read_unaligned(),
                1.5f64.to_bits()
            );
            rnx_any_release(boxed);
            let inline = rnx_any_box(TAG_INT, 42);
            assert!(any_inline_tag(inline).is_some());
            let addr = __rnx_any_box_addr(inline);
            assert_ne!(addr, 0);
            assert_eq!(((addr as *const u8).add(8) as *const u64).read_unaligned(), 42);
            rnx_any_release(inline);
        }
    }

    #[test]
    fn gmap_snapshot_export_contents() {
        unsafe {
            assert!(__rnx_gmap_snapshot(std::ptr::null_mut()).is_null());
            let map = rnx_gmap_new();
            assert!(!map.is_null());
            let empty = __rnx_gmap_snapshot(map);
            assert!(!empty.is_null());
            assert_eq!(rnx_array_len(empty), 0);
            rnx_release_array(empty, 8, None);
            let key1 = rnx_any_box(TAG_FLOAT, 1.5f64.to_bits());
            let val1 = rnx_any_box(TAG_INT, i64::MIN as u64);
            let val1b = rnx_any_box(TAG_INT, 1_234_567_890_123_456_789u64);
            let key2 = rnx_any_box(TAG_FLOAT, 2.5f64.to_bits());
            let val2 = rnx_any_box(TAG_INT, i64::MAX as u64);
            let key3 = rnx_any_box(TAG_FLOAT, 3.5f64.to_bits());
            let val3 = rnx_any_box(TAG_INT, (i64::MIN + 12_345) as u64);
            rnx_gmap_set(map, key1, val1);
            rnx_gmap_set(map, key2, val2);
            rnx_gmap_set(map, key3, val3);
            assert!(rnx_gmap_delete(map, key3));
            rnx_gmap_set(map, key1, val1b);
            let snap = __rnx_gmap_snapshot(map);
            assert!(!snap.is_null());
            assert_eq!(rnx_array_len(snap), 4);
            let words: Vec<u64> = (0..4).map(|i| rnx_array_get(snap, i, 8)).collect();
            assert_eq!(words, [key1, val1b, key2, val2]);
            for pair in words.chunks_exact(2) {
                rnx_any_release(pair[0]);
                rnx_any_release(pair[1]);
            }
            rnx_release_array(snap, 8, None);
            for word in [key1, val1, val1b, key2, val2, key3, val3] {
                rnx_any_release(word);
            }
            rnx_gmap_free(map);
        }
    }

    #[test]
    fn pretty_color_on_export_matches_cached_decision() {
        for fd in [-1i64, 1, 65_535] {
            let want = if pretty_color_on(fd) { 1 } else { 0 };
            assert_eq!(unsafe { __rnx_pretty_color_on(fd) }, want);
            assert_eq!(unsafe { __rnx_pretty_color_on(fd) }, want);
        }
    }

    #[test]
    fn pretty_color_on_export_profile_first_wins() {
        if std::env::var_os("RNX_PRETTY_COLOR_CHILD").is_some() {
            unsafe {
                std::env::remove_var("NO_COLOR");
                std::env::remove_var("COLORTERM");
                std::env::set_var("TERM", "dumb");
            }
            assert_eq!(cached_pretty_profile(), 0);
            unsafe { std::env::set_var("TERM", "xterm-256color") };
            assert_eq!(cached_pretty_profile(), 0);
            assert_eq!(unsafe { __rnx_pretty_color_on(-1) }, 0);
            return;
        }
        let exe = std::env::current_exe().expect("current exe");
        let out = std::process::Command::new(exe)
            .arg("pretty_color_on_export_profile_first_wins")
            .arg("--nocapture")
            .env("RNX_PRETTY_COLOR_CHILD", "1")
            .output()
            .expect("spawn child test binary");
        let stdout = String::from_utf8_lossy(&out.stdout);
        assert!(
            out.status.success() && stdout.contains("1 passed"),
            "child failed: {} {}",
            stdout,
            String::from_utf8_lossy(&out.stderr)
        );
    }
}
