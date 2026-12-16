use lir::instr::FloatKind;
use std::sync::{Arc, Mutex};

#[derive(Clone, Debug, PartialEq)]
pub enum Value {
    Int(i64),
    UInt(u64),
    Float(f64, FloatKind),
    Bool(bool),
    Str(Arc<str>),
    Null,
    Array { id: usize },
    Obj { slot: usize, epoch: u32 },
    Struct { class: usize, fields: Arc<[Value]> },
    Enum(Arc<EnumVal>),
    Pointer(i64),
    StackToken(i64),
    Vec4f([f32; 4]),
    Vec4i([i32; 4]),
    Closure(Arc<ClosureVal>),
    GenRef { slot: Option<usize>, epoch: u32 },
    Range(Arc<RangeVal>),
    Error(Arc<ErrorVal>),
    Module(Arc<str>),
}

const _: () = assert!(std::mem::size_of::<Value>() <= 32);

#[derive(Clone, Debug, PartialEq)]
pub struct RangeVal {
    pub lo: i64,
    pub hi: i64,
    pub inclusive: bool,
    pub step: i64,
}

#[derive(Clone, Debug, PartialEq)]
pub struct EnumVal {
    pub enu: usize,
    pub variant: usize,
    pub name: String,
    pub payload: Arc<[Value]>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ClosureVal {
    pub func: usize,
    pub captures: Vec<Value>,
    pub decay: bool,
    pub decay_this: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ErrorVal {
    pub tag: String,
    pub message: String,
}

impl Value {
    pub fn type_tag(&self, module: &lir::instr::Module) -> String {
        match self {
            Value::Int(_) => "Int".to_string(),
            Value::UInt(_) => "UInt".to_string(),
            Value::Float(_, _) => "Float".to_string(),
            Value::Bool(_) => "Bool".to_string(),
            Value::Str(_) => "String".to_string(),
            Value::Null => "Null".to_string(),
            Value::Array { .. } => "Array".to_string(),
            Value::Obj { .. } => "Object".to_string(),
            Value::Struct { class, .. } => module.classes.get(*class).map(|c| c.name.to_string()).unwrap_or_default(),
            Value::Enum(e) => module.enums.get(e.enu).map(|e| e.name.to_string()).unwrap_or_default(),
            Value::Pointer(_) => "Pointer".to_string(),
            Value::StackToken(_) => "Pointer".to_string(),
            Value::Vec4f(_) => "Vec4f".to_string(),
            Value::Vec4i(_) => "Vec4i".to_string(),
            Value::Closure(_) => "Closure".to_string(),
            Value::GenRef { .. } => "GenRef".to_string(),
            Value::Range { .. } => "Range".to_string(),
            Value::Error(e) => e.tag.clone(),
            Value::Module(m) => m.to_string(),
        }
    }

    pub fn truthy(&self) -> bool {
        match self {
            Value::Bool(b) => *b,
            Value::Null => false,
            Value::Int(i) => *i != 0,
            Value::UInt(i) => *i != 0,
            _ => true,
        }
    }

    pub fn pretty(&self, ctx: &PrettyCtx, depth: usize, stack: &mut Vec<PrettyId>, out: &mut String) {
        use std::fmt::Write as _;
        match self {
            Value::Int(i) => ctx.num_i64(*i, out),
            Value::UInt(i) => ctx.num_u64(*i, out),
            Value::Float(f, _) => ctx.num_float(*f, out),
            Value::Bool(b) => ctx.boolean(if *b { "true" } else { "false" }, out),
            Value::Str(s) => ctx.str_tok(s, out),
            Value::Null => ctx.boolean("null", out),
            Value::Array { id } => {
                if depth >= PRETTY_MAX_DEPTH {
                    out.push_str("...");
                    return;
                }
                if stack.contains(&PrettyId::Array(*id)) {
                    out.push_str("<cycle>");
                    return;
                }
                match ctx.arrays.with_live(*id, |live| live.elems.clone()) {
                    None => out.push_str("<unknown>"),
                    Some(elems) => {
                        stack.push(PrettyId::Array(*id));
                        out.push('[');
                        for (i, e) in elems.iter().enumerate() {
                            if i > 0 {
                                out.push_str(", ");
                            }
                            e.pretty(ctx, depth + 1, stack, out);
                        }
                        out.push(']');
                        stack.pop();
                    }
                }
            }
            Value::Obj { slot, epoch } => {
                if depth >= PRETTY_MAX_DEPTH {
                    out.push_str("...");
                    return;
                }
                if stack.contains(&PrettyId::Obj(*slot, *epoch)) {
                    out.push_str("<cycle>");
                    return;
                }
                match ctx.arena.get(*slot, *epoch) {
                    None => ctx.boolean("null", out),
                    Some(class) => {
                        let desc = ctx.module.classes.get(class);
                        let full: &str = desc.map(|c| &*c.name).unwrap_or_default();
                        if let Some(ns) = ctx.module.namespaces.get(full) {
                            stack.push(PrettyId::Obj(*slot, *epoch));
                            Self::pretty_namespace(ctx, ns, depth, stack, out);
                            stack.pop();
                            return;
                        }
                        let name = desc.map(|c| short_class_name(&c.name)).unwrap_or("Unknown");
                        if name == "Map" {
                            stack.push(PrettyId::Obj(*slot, *epoch));
                            self.pretty_gmap(ctx, depth, stack, out);
                            stack.pop();
                            return;
                        }
                        if name == "Set" {
                            stack.push(PrettyId::Obj(*slot, *epoch));
                            self.pretty_set(ctx, depth, stack, out);
                            stack.pop();
                            return;
                        }
                        match ctx.arena.fields(*slot, *epoch) {
                            None => ctx.boolean("null", out),
                            Some(fields) => {
                                stack.push(PrettyId::Obj(*slot, *epoch));
                                out.push_str(name);
                                out.push('{');
                                for (i, v) in fields.iter().enumerate() {
                                    if i > 0 {
                                        out.push_str(", ");
                                    }
                                    let fname = desc
                                        .and_then(|d| d.fields.get(i))
                                        .map(|f| &*f.name)
                                        .unwrap_or("?");
                                    ctx.key(fname, out);
                                    out.push_str(": ");
                                    v.pretty(ctx, depth + 1, stack, out);
                                }
                                out.push('}');
                                stack.pop();
                            }
                        }
                    }
                }
            }
            Value::Struct { class, fields } => {
                if depth >= PRETTY_MAX_DEPTH {
                    out.push_str("...");
                    return;
                }
                let id = PrettyId::Struct(*class, value_digest(self, 0));
                if stack.contains(&id) {
                    out.push_str("<cycle>");
                    return;
                }
                stack.push(id);
                let desc = ctx.module.classes.get(*class);
                let name = desc.map(|c| short_class_name(&c.name)).unwrap_or("Unknown");
                out.push_str(name);
                out.push('{');
                for (i, v) in fields.iter().enumerate() {
                    if i > 0 {
                        out.push_str(", ");
                    }
                    let fname = desc
                        .and_then(|d| d.fields.get(i))
                        .map(|f| &*f.name)
                        .unwrap_or("?");
                    ctx.key(fname, out);
                    out.push_str(": ");
                    v.pretty(ctx, depth + 1, stack, out);
                }
                out.push('}');
                stack.pop();
            }
            Value::Enum(ev) => {
                if depth >= PRETTY_MAX_DEPTH {
                    out.push_str("...");
                    return;
                }
                let id = PrettyId::Enum(ev.enu, ev.variant, value_digest(self, 0));
                if stack.contains(&id) {
                    out.push_str("<cycle>");
                    return;
                }
                stack.push(id);
                let vname = ctx
                    .module
                    .enums
                    .get(ev.enu)
                    .and_then(|e| e.variants.get(ev.variant))
                    .map(|v| short_class_name(&v.name))
                    .unwrap_or_else(|| short_class_name(&ev.name));
                out.push_str(vname);
                if !ev.payload.is_empty() {
                    out.push('(');
                    for (i, p) in ev.payload.iter().enumerate() {
                        if i > 0 {
                            out.push_str(", ");
                        }
                        p.pretty(ctx, depth + 1, stack, out);
                    }
                    out.push(')');
                }
                stack.pop();
            }
            Value::GenRef { slot: None, .. } => out.push_str("<empty>"),
            Value::GenRef { slot: Some(s), epoch } => match ctx.arena.get(*s, *epoch) {
                None => ctx.boolean("null", out),
                Some(_) => Value::Obj { slot: *s, epoch: *epoch }.pretty(ctx, depth, stack, out),
            },
            Value::Range(r) => {
                let _ = write!(out, "{}..{}", r.lo, r.hi);
            }
            Value::Error(e) => ctx.str_tok(&e.message, out),
            Value::Closure(_) => out.push_str("<fn>"),
            Value::Pointer(h) => {
                let _ = write!(out, "<ptr#{h}>");
            }
            Value::StackToken(h) => {
                let _ = write!(out, "<stack#{h}>");
            }
            Value::Vec4f(v) => {
                let _ = write!(out, "Vec4f({}, {}, {}, {})", v[0], v[1], v[2], v[3]);
            }
            Value::Vec4i(v) => {
                let _ = write!(out, "Vec4i({}, {}, {}, {})", v[0], v[1], v[2], v[3]);
            }
            Value::Module(m) => {
                out.push('<');
                out.push_str(m);
                out.push('>');
            }
        }
    }

    fn pretty_namespace(ctx: &PrettyCtx, ns: &lir::instr::NamespaceDesc, depth: usize, stack: &mut Vec<PrettyId>, out: &mut String) {
        if depth >= PRETTY_MAX_DEPTH {
            out.push_str("...");
            return;
        }
        out.push_str("[Module ");
        out.push_str(&ns.alias);
        if ns.exports.is_empty() {
            out.push_str("] {}");
            return;
        }
        out.push_str("] { ");
        for (i, e) in ns.exports.iter().enumerate() {
            if i > 0 {
                out.push_str(", ");
            }
            ctx.key(&e.name, out);
            out.push_str(": ");
            match &e.kind {
                lir::instr::NsKind::Function => {
                    out.push_str("[Function: ");
                    out.push_str(&e.name);
                    out.push(']');
                }
                lir::instr::NsKind::Class => {
                    out.push_str("[Class: ");
                    out.push_str(&e.name);
                    out.push(']');
                }
                lir::instr::NsKind::Enum => {
                    out.push_str("[Enum: ");
                    out.push_str(&e.name);
                    out.push(']');
                }
                lir::instr::NsKind::Const(lit) => {
                    let v = match lit {
                        lir::instr::Lit::Int(n) => Value::Int(*n),
                        lir::instr::Lit::UInt(n) => Value::UInt(*n),
                        lir::instr::Lit::Float(x, k) => Value::Float(*x, *k),
                        lir::instr::Lit::Bool(b) => Value::Bool(*b),
                        lir::instr::Lit::Str(s) => Value::Str(std::sync::Arc::clone(s)),
                        lir::instr::Lit::Null => Value::Null,
                    };
                    v.pretty(ctx, depth + 1, stack, out);
                }
            }
        }
        out.push_str(" }");
    }

    fn pretty_gmap(&self, ctx: &PrettyCtx, depth: usize, stack: &mut Vec<PrettyId>, out: &mut String) {
        let entries = match self {
            Value::Obj { slot, epoch } => {
                let handle = ctx.arena.get(*slot, *epoch).and_then(|class| {
                    ctx.arena
                        .with_fields(*slot, *epoch, |fields| map_handle(ctx, class, fields))
                        .flatten()
                });
                handle.and_then(|h| ctx.gmaps.active_entries(h))
            }
            _ => None,
        };
        match entries {
            None => out.push_str("{}"),
            Some(entries) => {
                out.push('{');
                let mut first = true;
                for e in entries.iter().filter(|e| e.active) {
                    if !first {
                        out.push_str(", ");
                    }
                    first = false;
                    if ctx.color {
                        ctx.key_owned(gmap_key_string(ctx, &e.key, depth, stack), out);
                    } else {
                        gmap_key_value(ctx, &e.key, depth, stack, out);
                    }
                    out.push_str(": ");
                    e.val.pretty(ctx, depth + 1, stack, out);
                }
                out.push('}');
            }
        }
    }

    fn pretty_set(&self, ctx: &PrettyCtx, depth: usize, stack: &mut Vec<PrettyId>, out: &mut String) {
        let entries = match self {
            Value::Obj { slot, epoch } => ctx.arena.get(*slot, *epoch).and_then(|class| {
                let inner = ctx
                    .arena
                    .with_fields(*slot, *epoch, |fields| set_inner(ctx, class, fields))
                    .flatten()?;
                match inner {
                    Value::Obj { slot, epoch } => {
                        let mclass = ctx.arena.get(slot, epoch)?;
                        let handle = ctx
                            .arena
                            .with_fields(slot, epoch, |mfields| map_handle(ctx, mclass, mfields))
                            .flatten()?;
                        ctx.gmaps.active_entries(handle)
                    }
                    _ => None,
                }
            }),
            _ => None,
        };
        match entries {
            None => out.push_str("Set{...}"),
            Some(entries) => {
                out.push('[');
                let mut first = true;
                for e in entries.iter().filter(|e| e.active) {
                    if !first {
                        out.push_str(", ");
                    }
                    first = false;
                    gmap_key_value(ctx, &e.key, depth, stack, out);
                }
                out.push(']');
            }
        }
    }

    pub fn display(&self) -> String {
        let mut out = String::new();
        self.display_into(&mut out);
        out
    }

    fn display_into(&self, out: &mut String) {
        use std::fmt::Write as _;
        match self {
            Value::Int(i) => {
                let _ = write!(out, "{i}");
            }
            Value::UInt(i) => {
                let _ = write!(out, "{i}");
            }
            Value::Float(f, _) => {
                if f.fract() == 0.0 && f.is_finite() {
                    let _ = write!(out, "{f:.1}");
                } else {
                    let _ = write!(out, "{f}");
                }
            }
            Value::Bool(b) => out.push_str(if *b { "true" } else { "false" }),
            Value::Str(s) => out.push_str(s),
            Value::Null => out.push_str("null"),
            Value::Array { id } => {
                let _ = write!(out, "<array#{id}>");
            }
            Value::Obj { slot, .. } => {
                let _ = write!(out, "<obj#{slot}>");
            }
            Value::Struct { fields, .. } => {
                out.push('(');
                for (i, v) in fields.iter().enumerate() {
                    if i > 0 {
                        out.push_str(", ");
                    }
                    v.display_into(out);
                }
                out.push(')');
            }
            Value::Enum(ev) => {
                out.push_str(&ev.name);
                if !ev.payload.is_empty() {
                    out.push('(');
                    for (i, v) in ev.payload.iter().enumerate() {
                        if i > 0 {
                            out.push_str(", ");
                        }
                        v.display_into(out);
                    }
                    out.push(')');
                }
            }
            Value::Pointer(h) => {
                let _ = write!(out, "<ptr#{h}>");
            }
            Value::StackToken(h) => {
                let _ = write!(out, "<stack#{h}>");
            }
            Value::Vec4f(v) => {
                let _ = write!(out, "Vec4f({}, {}, {}, {})", v[0], v[1], v[2], v[3]);
            }
            Value::Vec4i(v) => {
                let _ = write!(out, "Vec4i({}, {}, {}, {})", v[0], v[1], v[2], v[3]);
            }
            Value::Closure(_) => out.push_str("<fn>"),
            Value::GenRef { slot: None, .. } => out.push_str("<empty>"),
            Value::GenRef { slot: Some(s), .. } => {
                let _ = write!(out, "<ref#{s}>");
            }
            Value::Range(r) => {
                let _ = write!(out, "{}..{}", r.lo, r.hi);
            }
            Value::Error(e) => out.push_str(&e.message),
            Value::Module(m) => {
                out.push('<');
                out.push_str(m);
                out.push('>');
            }
        }
    }
}

pub const PRETTY_MAX_DEPTH: usize = 3;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PrettyId {
    Array(usize),
    Obj(usize, u32),
    Struct(usize, u64),
    Enum(usize, usize, u64),
}

fn value_digest(v: &Value, depth: usize) -> u64 {
    fn mix(h: u64, x: u64) -> u64 {
        (h ^ x).wrapping_mul(0x100000001b3)
    }
    const OFF: u64 = 0xcbf29ce484222325;
    const CAP: usize = 8;
    if depth > CAP {
        return mix(OFF, 0x9e3779b97f4a7c15);
    }
    let mut h = OFF;
    match v {
        Value::Int(i) => {
            h = mix(h, 1);
            h = mix(h, *i as u64);
        }
        Value::UInt(i) => {
            h = mix(h, 10);
            h = mix(h, *i);
        }
        Value::Float(f, _) => {
            h = mix(h, 3);
            h = mix(h, f.to_bits());
        }
        Value::Bool(b) => {
            h = mix(h, 2);
            h = mix(h, *b as u64);
        }
        Value::Str(s) => {
            h = mix(h, 4);
            for b in s.as_bytes() {
                h = mix(h, *b as u64);
            }
        }
        Value::Null => {
            h = mix(h, 5);
        }
        Value::Array { id } => {
            h = mix(h, 6);
            h = mix(h, *id as u64);
        }
        Value::Obj { slot, epoch } => {
            h = mix(h, 7);
            h = mix(h, *slot as u64);
            h = mix(h, *epoch as u64);
        }
        Value::Struct { class, fields } => {
            h = mix(h, 8);
            h = mix(h, *class as u64);
            for f in fields.iter() {
                h = mix(h, value_digest(f, depth + 1));
            }
        }
        Value::Enum(ev) => {
            h = mix(h, 9);
            h = mix(h, ev.enu as u64);
            h = mix(h, ev.variant as u64);
            for p in ev.payload.iter() {
                h = mix(h, value_digest(p, depth + 1));
            }
        }
        Value::Pointer(x) => {
            h = mix(h, 10);
            h = mix(h, *x as u64);
        }
        Value::StackToken(x) => {
            h = mix(h, 11);
            h = mix(h, *x as u64);
        }
        Value::Vec4f(a) => {
            h = mix(h, 12);
            for x in a {
                h = mix(h, x.to_bits() as u64);
            }
        }
        Value::Vec4i(a) => {
            h = mix(h, 13);
            for x in a {
                h = mix(h, *x as u64);
            }
        }
        Value::Closure(c) => {
            h = mix(h, 14);
            h = mix(h, c.func as u64);
            for x in &c.captures {
                h = mix(h, value_digest(x, depth + 1));
            }
        }
        Value::GenRef { slot, epoch } => {
            h = mix(h, 15);
            h = mix(h, slot.unwrap_or(usize::MAX) as u64);
            h = mix(h, *epoch as u64);
        }
        Value::Range(r) => {
            h = mix(h, 16);
            h = mix(h, r.lo as u64);
            h = mix(h, r.hi as u64);
            h = mix(h, r.inclusive as u64);
            h = mix(h, r.step as u64);
        }
        Value::Error(e) => {
            h = mix(h, 17);
            for b in e.tag.as_bytes().iter().chain(e.message.as_bytes()) {
                h = mix(h, *b as u64);
            }
        }
        Value::Module(m) => {
            h = mix(h, 18);
            for b in m.as_bytes() {
                h = mix(h, *b as u64);
            }
        }
    }
    h
}

pub struct PrettyCtx<'a> {
    pub module: &'a lir::instr::Module,
    pub arena: &'a Arena,
    pub arrays: &'a ArrayTable,
    pub gmaps: &'a GenericMapTable,
    pub color: bool,
}

impl PrettyCtx<'_> {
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
        self.num(dec_i64_str(v, &mut buf), out);
    }

    fn num_u64(&self, v: u64, out: &mut String) {
        let mut buf = [0u8; 20];
        self.num(dec_u64_str(v, &mut buf), out);
    }

    fn num_float(&self, v: f64, out: &mut String) {
        if self.color {
            out.push_str("\x1b[36m");
            crate::native::fmt_float_into(v, out);
            out.push_str("\x1b[0m");
        } else {
            crate::native::fmt_float_into(v, out);
        }
    }

    fn str_tok(&self, text: &str, out: &mut String) {
        self.paint("32", text, out);
    }

    fn boolean(&self, text: &str, out: &mut String) {
        self.paint("35", text, out);
    }

    fn key(&self, text: &str, out: &mut String) {
        self.paint("33", text, out);
    }

    fn key_owned(&self, text: String, out: &mut String) {
        self.paint("33", &text, out);
    }
}

fn short_class_name(name: &str) -> &str {
    name.rsplit('.').next().unwrap_or(name)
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

fn map_handle(ctx: &PrettyCtx, class: usize, fields: &[Value]) -> Option<i64> {
    let desc = ctx.module.classes.get(class)?;
    let i = *desc.field_index.get("handle")?;
    match fields.get(i) {
        Some(Value::Int(h)) => Some(*h),
        _ => None,
    }
}

fn set_inner(ctx: &PrettyCtx, class: usize, fields: &[Value]) -> Option<Value> {
    let desc = ctx.module.classes.get(class)?;
    let i = *desc.field_index.get("inner")?;
    fields.get(i).cloned()
}

fn gmap_key_string(ctx: &PrettyCtx, key: &GMapKey, depth: usize, stack: &mut Vec<PrettyId>) -> String {
    let mut tmp = String::new();
    let plain = PrettyCtx {
        module: ctx.module,
        arena: ctx.arena,
        arrays: ctx.arrays,
        gmaps: ctx.gmaps,
        color: false,
    };
    gmap_key_value(&plain, key, depth, stack, &mut tmp);
    tmp
}

fn gmap_key_value(ctx: &PrettyCtx, key: &GMapKey, depth: usize, stack: &mut Vec<PrettyId>, out: &mut String) {
    match key {
        GMapKey::Int(i) => ctx.num_i64(*i, out),
        GMapKey::Float(bits) => ctx.num_float(f64::from_bits(*bits), out),
        GMapKey::Bool(b) => ctx.boolean(if *b { "true" } else { "false" }, out),
        GMapKey::Str(s) => ctx.str_tok(s, out),
        GMapKey::Obj(slot, epoch) => Value::Obj { slot: *slot, epoch: *epoch }.pretty(ctx, depth, stack, out),
    }
}

pub struct Slot {
    pub epoch: u32,
    pub live: Option<LiveObj>,
}

pub struct LiveObj {
    pub class: usize,
    pub fields: Vec<Value>,
    pub count: i64,
}

struct ObjState {
    slots: Vec<Slot>,
    free: Vec<usize>,
}

// Sole-owner fast path: a thread may skip the mutex only while it holds the
// only handle (Arc strong count 1) and is the recorded owner. Handles are
// Send but not Sync, so a second thread can only appear by taking a clone,
// which raises the count above 1 and forces every later access through the
// mutex. Callback accesses (with_fields/with_live) additionally claim
// `active`; the slow path spins while another thread holds that claim, and
// a same-thread nested entry is only allowed read-inside-read.
struct Shared<T> {
    lock: Mutex<()>,
    data: std::cell::UnsafeCell<T>,
    owner: std::sync::atomic::AtomicU64,
    active: std::sync::atomic::AtomicU64,
    depth: std::sync::atomic::AtomicU32,
    mutating: std::sync::atomic::AtomicBool,
    #[cfg(test)]
    fast_hits: std::sync::atomic::AtomicU64,
    #[cfg(test)]
    slow_locks: std::sync::atomic::AtomicU64,
}

unsafe impl<T: Send> Send for Shared<T> {}

thread_local! {
    static HEAP_THREAD_TOKEN: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

static NEXT_HEAP_THREAD_TOKEN: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);

fn heap_thread_token() -> u64 {
    HEAP_THREAD_TOKEN.with(|cell| {
        let token = cell.get();
        if token != 0 {
            token
        } else {
            let token = NEXT_HEAP_THREAD_TOKEN.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            cell.set(token);
            token
        }
    })
}

enum HeapGuard<'a, T> {
    Fast {
        shared: &'a Shared<T>,
    },
    Active {
        shared: &'a Shared<T>,
        nested: bool,
    },
    Slow {
        shared: &'a Shared<T>,
        _lock: std::sync::MutexGuard<'a, ()>,
    },
}

impl<T> HeapGuard<'_, T> {
    fn get(&self) -> &T {
        let shared = match self {
            HeapGuard::Fast { shared }
            | HeapGuard::Active { shared, .. }
            | HeapGuard::Slow { shared, .. } => shared,
        };
        unsafe { &*shared.data.get() }
    }

    fn get_mut(&self) -> &mut T {
        let shared = match self {
            HeapGuard::Fast { shared }
            | HeapGuard::Active { shared, .. }
            | HeapGuard::Slow { shared, .. } => shared,
        };
        unsafe { &mut *shared.data.get() }
    }
}

impl<T> Drop for HeapGuard<'_, T> {
    fn drop(&mut self) {
        if let HeapGuard::Active { shared, nested } = self {
            use std::sync::atomic::Ordering;
            if *nested {
                shared.depth.fetch_sub(1, Ordering::Relaxed);
            } else {
                shared.depth.store(0, Ordering::Relaxed);
                shared.mutating.store(false, Ordering::Relaxed);
                shared.active.store(0, Ordering::Release);
            }
        }
    }
}

impl<T> Shared<T> {
    fn new(data: T) -> Shared<T> {
        Shared {
            lock: Mutex::new(()),
            data: std::cell::UnsafeCell::new(data),
            owner: std::sync::atomic::AtomicU64::new(0),
            active: std::sync::atomic::AtomicU64::new(0),
            depth: std::sync::atomic::AtomicU32::new(0),
            mutating: std::sync::atomic::AtomicBool::new(false),
            #[cfg(test)]
            fast_hits: std::sync::atomic::AtomicU64::new(0),
            #[cfg(test)]
            slow_locks: std::sync::atomic::AtomicU64::new(0),
        }
    }

    fn claim_owner(&self, me: u64) -> bool {
        use std::sync::atomic::Ordering;
        loop {
            let current = self.owner.load(Ordering::Acquire);
            if current == me {
                return true;
            }
            if self
                .owner
                .compare_exchange_weak(current, me, Ordering::AcqRel, Ordering::Acquire)
                .is_ok()
            {
                return true;
            }
        }
    }

    fn enter_slow<'a>(&'a self, me: u64) -> HeapGuard<'a, T> {
        use std::sync::atomic::Ordering;
        loop {
            while {
                let active = self.active.load(Ordering::Acquire);
                active != 0 && active != me
            } {
                std::hint::spin_loop();
            }
            let lock = self.lock.lock().unwrap_or_else(|e| e.into_inner());
            let active = self.active.load(Ordering::Acquire);
            if active == 0 || active == me {
                #[cfg(test)]
                self.slow_locks.fetch_add(1, Ordering::Relaxed);
                return HeapGuard::Slow { shared: self, _lock: lock };
            }
            drop(lock);
            std::hint::spin_loop();
        }
    }

    fn enter<'a>(&'a self, strong_count: usize, mutating: bool, callback: bool) -> HeapGuard<'a, T> {
        use std::sync::atomic::Ordering;
        let me = heap_thread_token();
        if self.active.load(Ordering::Acquire) == me {
            if mutating || self.mutating.load(Ordering::Relaxed) {
                panic!("reentrant interpreter heap access");
            }
            if callback {
                self.depth.fetch_add(1, Ordering::Relaxed);
                return HeapGuard::Active { shared: self, nested: true };
            }
            #[cfg(test)]
            self.fast_hits.fetch_add(1, Ordering::Relaxed);
            return HeapGuard::Fast { shared: self };
        }
        if callback {
            if self
                .active
                .compare_exchange(0, me, Ordering::AcqRel, Ordering::Acquire)
                .is_ok()
            {
                if strong_count == 1 && self.claim_owner(me) && strong_count == 1 {
                    self.depth.store(1, Ordering::Relaxed);
                    self.mutating.store(mutating, Ordering::Relaxed);
                    #[cfg(test)]
                    self.fast_hits.fetch_add(1, Ordering::Relaxed);
                    return HeapGuard::Active { shared: self, nested: false };
                }
                self.active.store(0, Ordering::Release);
            }
            return self.enter_slow(me);
        }
        if strong_count == 1 && self.active.load(Ordering::Acquire) == 0 && self.claim_owner(me) {
            #[cfg(test)]
            self.fast_hits.fetch_add(1, Ordering::Relaxed);
            return HeapGuard::Fast { shared: self };
        }
        self.enter_slow(me)
    }
}

pub struct Arena {
    state: Arc<Shared<ObjState>>,
}

unsafe impl Send for Arena {}

impl Arena {
    pub fn new() -> Arena {
        Arena {
            state: Arc::new(Shared::new(ObjState { slots: Vec::new(), free: Vec::new() })),
        }
    }

    pub fn share(&self) -> Arena {
        Arena { state: Arc::clone(&self.state) }
    }

    pub fn same(&self, other: &Arena) -> bool {
        Arc::ptr_eq(&self.state, &other.state)
    }

    fn enter(&self, mutating: bool) -> HeapGuard<'_, ObjState> {
        self.state.enter(Arc::strong_count(&self.state), mutating, false)
    }

    #[cfg(test)]
    pub(crate) fn fast_hits(&self) -> u64 {
        self.state.fast_hits.load(std::sync::atomic::Ordering::Relaxed)
    }

    #[cfg(test)]
    pub(crate) fn slow_locks(&self) -> u64 {
        self.state.slow_locks.load(std::sync::atomic::Ordering::Relaxed)
    }

    pub fn alloc(&mut self, class: usize, fields: Vec<Value>) -> (usize, u32) {
        let obj = LiveObj { class, fields, count: 1 };
        let guard = self.enter(true);
        let st = guard.get_mut();
        if let Some(s) = st.free.pop() {
            let epoch = st.slots[s].epoch;
            st.slots[s].live = Some(obj);
            (s, epoch)
        } else {
            let s = st.slots.len();
            st.slots.push(Slot { epoch: 0, live: Some(obj) });
            (s, 0)
        }
    }

    pub fn retain(&mut self, slot: usize) {
        let guard = self.enter(true);
        let st = guard.get_mut();
        if let Some(live) = st.slots.get_mut(slot).and_then(|s| s.live.as_mut()) {
            live.count += 1;
        }
    }

    pub fn release(&mut self, slot: usize) -> Option<usize> {
        let guard = self.enter(true);
        let st = guard.get_mut();
        let prev = match st.slots.get_mut(slot).and_then(|s| s.live.as_mut()) {
            Some(live) => {
                let prev = live.count;
                live.count -= 1;
                prev
            }
            None => return None,
        };
        if prev <= 0 {
            if let Some(live) = st.slots.get_mut(slot).and_then(|s| s.live.as_mut()) {
                live.count += 1;
            }
        }
        if prev > 1 {
            return None;
        }
        let class = st.slots.get(slot).and_then(|s| s.live.as_ref()).map(|l| l.class)?;
        st.slots[slot].live = None;
        st.slots[slot].epoch += 1;
        st.free.push(slot);
        Some(class)
    }

    pub fn count(&self, slot: usize) -> Option<usize> {
        let guard = self.enter(false);
        let st = guard.get();
        st.slots
            .get(slot)
            .and_then(|s| s.live.as_ref())
            .map(|live| live.count.max(0) as usize)
    }

    pub fn live_count(&self) -> usize {
        let guard = self.enter(false);
        let st = guard.get();
        st.slots.iter().filter(|s| s.live.is_some()).count()
    }

    pub fn get(&self, slot: usize, epoch: u32) -> Option<usize> {
        let guard = self.enter(false);
        let st = guard.get();
        let s = st.slots.get(slot)?;
        match &s.live {
            Some(live) if s.epoch == epoch => Some(live.class),
            _ => None,
        }
    }

    pub fn inspect(&self, slot: usize, epoch: u32) -> Option<(usize, usize)> {
        let guard = self.enter(false);
        let st = guard.get();
        let s = st.slots.get(slot)?;
        match &s.live {
            Some(live) if s.epoch == epoch => {
                Some((live.class, live.count.max(0) as usize))
            }
            _ => None,
        }
    }

    pub fn release_if_last(&mut self, slot: usize) -> bool {
        let guard = self.enter(true);
        let st = guard.get_mut();
        let prev = match st.slots.get_mut(slot).and_then(|s| s.live.as_mut()) {
            Some(live) => {
                let prev = live.count;
                live.count -= 1;
                prev
            }
            None => return false,
        };
        if prev <= 0 {
            if let Some(live) = st.slots.get_mut(slot).and_then(|s| s.live.as_mut()) {
                live.count += 1;
            }
        }
        if prev > 1 {
            return false;
        }
        if slot >= st.slots.len() {
            return false;
        }
        st.slots[slot].live = None;
        st.slots[slot].epoch += 1;
        st.free.push(slot);
        true
    }

    pub fn fields(&self, slot: usize, epoch: u32) -> Option<Vec<Value>> {
        let guard = self.enter(false);
        let st = guard.get();
        let s = st.slots.get(slot)?;
        match &s.live {
            Some(live) if s.epoch == epoch => Some(live.fields.clone()),
            _ => None,
        }
    }

    pub fn field(&self, slot: usize, epoch: u32, index: usize) -> Option<Value> {
        let guard = self.enter(false);
        let st = guard.get();
        let s = st.slots.get(slot)?;
        match &s.live {
            Some(live) if s.epoch == epoch => live.fields.get(index).cloned(),
            _ => None,
        }
    }

    pub fn with_fields<R>(
        &self,
        slot: usize,
        epoch: u32,
        f: impl FnOnce(&[Value]) -> R,
    ) -> Option<R> {
        let guard = self.state.enter(Arc::strong_count(&self.state), false, true);
        let st = guard.get();
        let s = st.slots.get(slot)?;
        match &s.live {
            Some(live) if s.epoch == epoch => Some(f(&live.fields)),
            _ => None,
        }
    }

    pub fn replace_field(
        &mut self,
        slot: usize,
        epoch: u32,
        field: usize,
        value: Value,
    ) -> Option<Value> {
        let guard = self.enter(true);
        let st = guard.get_mut();
        match st.slots.get_mut(slot) {
            Some(s) => match &mut s.live {
                Some(live) if s.epoch == epoch && field < live.fields.len() => {
                    Some(std::mem::replace(&mut live.fields[field], value))
                }
                _ => None,
            },
            None => None,
        }
    }

    pub fn set_field(&mut self, slot: usize, epoch: u32, field: usize, value: Value) -> bool {
        let guard = self.enter(true);
        let st = guard.get_mut();
        match st.slots.get_mut(slot) {
            Some(s) => match &mut s.live {
                Some(live) if s.epoch == epoch && field < live.fields.len() => {
                    live.fields[field] = value;
                    true
                }
                _ => false,
            },
            None => false,
        }
    }
}

impl Default for Arena {
    fn default() -> Self {
        Self::new()
    }
}

pub struct ArrayLive {
    pub count: i64,
    pub elems: Vec<Value>,
}

struct ArrayState {
    entries: Vec<Option<ArrayLive>>,
    free: Vec<usize>,
}

pub struct ArrayTable {
    state: Arc<Shared<ArrayState>>,
}

unsafe impl Send for ArrayTable {}

impl ArrayTable {
    pub fn new() -> ArrayTable {
        ArrayTable {
            state: Arc::new(Shared::new(ArrayState { entries: Vec::new(), free: Vec::new() })),
        }
    }

    pub fn share(&self) -> ArrayTable {
        ArrayTable { state: Arc::clone(&self.state) }
    }

    pub fn same(&self, other: &ArrayTable) -> bool {
        Arc::ptr_eq(&self.state, &other.state)
    }

    fn enter(&self, mutating: bool) -> HeapGuard<'_, ArrayState> {
        self.state.enter(Arc::strong_count(&self.state), mutating, false)
    }

    #[cfg(test)]
    pub(crate) fn fast_hits(&self) -> u64 {
        self.state.fast_hits.load(std::sync::atomic::Ordering::Relaxed)
    }

    #[cfg(test)]
    pub(crate) fn slow_locks(&self) -> u64 {
        self.state.slow_locks.load(std::sync::atomic::Ordering::Relaxed)
    }

    pub fn alloc(&mut self, cap: usize) -> usize {
        let entry = ArrayLive {
            count: 1,
            elems: Vec::with_capacity(cap),
        };
        let guard = self.enter(true);
        let st = guard.get_mut();
        if let Some(id) = st.free.pop() {
            st.entries[id] = Some(entry);
            id
        } else {
            let id = st.entries.len();
            st.entries.push(Some(entry));
            id
        }
    }

    pub fn alloc_with(&mut self, elems: Vec<Value>) -> usize {
        let entry = ArrayLive { count: 1, elems };
        let guard = self.enter(true);
        let st = guard.get_mut();
        if let Some(id) = st.free.pop() {
            st.entries[id] = Some(entry);
            id
        } else {
            let id = st.entries.len();
            st.entries.push(Some(entry));
            id
        }
    }

    pub fn retain(&mut self, id: usize) {
        let guard = self.enter(true);
        let st = guard.get_mut();
        if let Some(live) = st.entries.get_mut(id).and_then(|e| e.as_mut()) {
            live.count += 1;
        }
    }

    pub fn release(&mut self, id: usize) -> Option<Vec<Value>> {
        let guard = self.enter(true);
        let st = guard.get_mut();
        let prev = match st.entries.get_mut(id).and_then(|e| e.as_mut()) {
            Some(live) => {
                let prev = live.count;
                live.count -= 1;
                prev
            }
            None => return None,
        };
        if prev <= 0 {
            if let Some(live) = st.entries.get_mut(id).and_then(|e| e.as_mut()) {
                live.count += 1;
            }
        }
        if prev > 1 {
            return None;
        }
        let elems = st.entries.get_mut(id)?.take().map(|l| l.elems).unwrap_or_default();
        st.free.push(id);
        Some(elems)
    }

    pub fn count(&self, id: usize) -> Option<usize> {
        let guard = self.enter(false);
        let st = guard.get();
        st.entries
            .get(id)
            .and_then(|e| e.as_ref())
            .map(|l| l.count.max(0) as usize)
    }

    pub fn len(&self, id: usize) -> Option<usize> {
        let guard = self.enter(false);
        let st = guard.get();
        st.entries.get(id).and_then(|e| e.as_ref()).map(|l| l.elems.len())
    }

    pub fn with_live<R>(&self, id: usize, f: impl FnOnce(&mut ArrayLive) -> R) -> Option<R> {
        let guard = self.state.enter(Arc::strong_count(&self.state), true, true);
        let st = guard.get_mut();
        let live = st.entries.get_mut(id)?.as_mut()?;
        Some(f(live))
    }

    pub fn live_count(&self) -> usize {
        let guard = self.enter(false);
        let st = guard.get();
        st.entries.iter().filter(|e| e.is_some()).count()
    }
}

impl Default for ArrayTable {
    fn default() -> Self {
        Self::new()
    }
}

#[derive(Clone, Debug, Hash, PartialEq, Eq)]
pub enum GMapKey {
    Int(i64),
    Float(u64),
    Bool(bool),
    Str(String),
    Obj(usize, u32),
}

#[derive(Clone, Debug)]
pub struct GMapEntry {
    pub key: GMapKey,
    pub val: Value,
    pub active: bool,
}

#[derive(Debug, Default)]
pub struct GenericMapState {
    pub entries: Vec<GMapEntry>,
    pub index: std::collections::HashMap<GMapKey, usize, crate::native::SplitMixBuild>,
    pub count: usize,
}

impl GenericMapState {
    pub fn new() -> GenericMapState {
        GenericMapState {
            entries: Vec::new(),
            index: std::collections::HashMap::with_hasher(crate::native::SplitMixBuild),
            count: 0,
        }
    }

    pub fn set(&mut self, key: GMapKey, val: Value) -> Option<Value> {
        if let Some(ix) = self.index.get(&key).copied() {
            return Some(std::mem::replace(&mut self.entries[ix].val, val));
        }
        let ix = self.entries.len();
        self.entries.push(GMapEntry { key: key.clone(), val, active: true });
        self.index.insert(key, ix);
        self.count += 1;
        None
    }

    pub fn get(&self, key: &GMapKey) -> Option<Value> {
        self.index.get(key).and_then(|ix| {
            let e = &self.entries[*ix];
            if e.active {
                Some(e.val.clone())
            } else {
                None
            }
        })
    }

    pub fn has(&self, key: &GMapKey) -> bool {
        self.index.get(key).is_some_and(|ix| self.entries[*ix].active)
    }

    pub fn delete(&mut self, key: &GMapKey) -> Option<Value> {
        match self.index.remove(key) {
            Some(ix) => {
                if self.entries[ix].active {
                    self.entries[ix].active = false;
                    self.count -= 1;
                    Some(std::mem::replace(&mut self.entries[ix].val, Value::Null))
                } else {
                    None
                }
            }
            None => None,
        }
    }

    pub fn len(&self) -> usize {
        self.count
    }

    pub fn clear(&mut self) -> Vec<Value> {
        let mut out = Vec::new();
        for e in self.entries.iter_mut() {
            if e.active {
                e.active = false;
                out.push(std::mem::replace(&mut e.val, Value::Null));
            }
        }
        self.index.clear();
        self.count = 0;
        out
    }

    pub fn live_keys(&self) -> Vec<Value> {
        self.entries
            .iter()
            .filter(|e| e.active)
            .map(|e| match &e.key {
                GMapKey::Int(i) => Value::Int(*i),
                GMapKey::Float(b) => Value::Float(f64::from_bits(*b), lir::instr::FloatKind::Strict),
                GMapKey::Bool(b) => Value::Bool(*b),
                GMapKey::Str(s) => Value::Str(std::sync::Arc::from(s.clone())),
                GMapKey::Obj(slot, epoch) => Value::Obj { slot: *slot, epoch: *epoch },
            })
            .collect()
    }

    pub fn live_vals(&self) -> Vec<Value> {
        self.entries.iter().filter(|e| e.active).map(|e| e.val.clone()).collect()
    }

    pub fn next_active_from(&self, pos: usize) -> Option<usize> {
        (pos..self.entries.len()).find(|&i| self.entries[i].active)
    }

    pub fn key_at(&self, idx: usize) -> Option<Value> {
        let e = self.entries.get(idx)?;
        if !e.active {
            return None;
        }
        Some(match &e.key {
            GMapKey::Int(i) => Value::Int(*i),
            GMapKey::Float(b) => Value::Float(f64::from_bits(*b), lir::instr::FloatKind::Strict),
            GMapKey::Bool(b) => Value::Bool(*b),
            GMapKey::Str(s) => Value::Str(std::sync::Arc::from(s.clone())),
            GMapKey::Obj(slot, epoch) => Value::Obj { slot: *slot, epoch: *epoch },
        })
    }

    pub fn drain(&mut self) -> Vec<Value> {
        let mut out = Vec::new();
        for e in self.entries.drain(..) {
            if e.active {
                out.push(e.val);
            }
        }
        self.index.clear();
        self.count = 0;
        out
    }
}

#[derive(Debug, Default, Clone)]
pub struct MapTable {
    state: Arc<Mutex<MapState>>,
}

#[derive(Debug, Default)]
struct MapState {
    entries: Vec<Option<crate::native::NativeMapState>>,
    free: Vec<i64>,
    next: i64,
}

#[derive(Debug, Default, Clone)]
pub struct GenericMapTable {
    state: Arc<Mutex<GenericMapStateInner>>,
}

#[derive(Debug, Default)]
struct GenericMapStateInner {
    entries: Vec<Option<GenericMapState>>,
    free: Vec<i64>,
    next: i64,
}

impl GenericMapTable {
    pub fn share(&self) -> GenericMapTable {
        GenericMapTable { state: Arc::clone(&self.state) }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, GenericMapStateInner> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn alloc(&self) -> i64 {
        let mut inner = self.lock();
        let state = GenericMapState::new();
        if let Some(id) = inner.free.pop() {
            inner.entries[id as usize] = Some(state);
            return id + 1;
        }
        let id = inner.next;
        inner.next += 1;
        let idx = inner.entries.len();
        inner.entries.push(Some(state));
        debug_assert_eq!(id as usize, idx);
        id + 1
    }

    pub fn with<R>(&self, id: i64, f: impl FnOnce(&GenericMapState) -> R) -> Option<R> {
        let inner = self.lock();
        let idx = (id - 1) as usize;
        inner.entries.get(idx).and_then(|e| e.as_ref()).map(f)
    }

    pub fn active_entries(&self, id: i64) -> Option<Vec<GMapEntry>> {
        let inner = self.lock();
        let idx = (id - 1) as usize;
        inner
            .entries
            .get(idx)
            .and_then(|e| e.as_ref())
            .map(|m| m.entries.iter().filter(|e| e.active).cloned().collect())
    }

    pub fn with_mut<R>(&self, id: i64, f: impl FnOnce(&mut GenericMapState) -> R) -> Option<R> {
        let mut inner = self.lock();
        let idx = (id - 1) as usize;
        inner.entries.get_mut(idx).and_then(|e| e.as_mut()).map(f)
    }

    pub fn remove(&self, id: i64) -> Option<GenericMapState> {
        let mut inner = self.lock();
        let idx = (id - 1) as usize;
        let st = inner.entries.get_mut(idx)?.take()?;
        inner.free.push(idx as i64);
        Some(st)
    }
}

impl MapTable {
    pub fn share(&self) -> MapTable {
        MapTable { state: Arc::clone(&self.state) }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, MapState> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn alloc(&self) -> i64 {
        let mut inner = self.lock();
        let state = crate::native::NativeMapState::new();
        if let Some(id) = inner.free.pop() {
            inner.entries[id as usize] = Some(state);
            return id;
        }
        let id = inner.next;
        inner.next += 1;
        let idx = inner.entries.len();
        inner.entries.push(Some(state));
        debug_assert_eq!(id as usize, idx);
        id + 1
    }

    pub fn with<R>(
        &self,
        id: i64,
        f: impl FnOnce(&crate::native::NativeMapState) -> R,
    ) -> Option<R> {
        let inner = self.lock();
        let idx = (id - 1) as usize;
        inner.entries.get(idx).and_then(|e| e.as_ref()).map(f)
    }

    pub fn with_mut<R>(
        &self,
        id: i64,
        f: impl FnOnce(&mut crate::native::NativeMapState) -> R,
    ) -> Option<R> {
        let mut inner = self.lock();
        let idx = (id - 1) as usize;
        inner.entries.get_mut(idx).and_then(|e| e.as_mut()).map(f)
    }
}

#[cfg(test)]
mod heap_fast_path_tests {
    use super::*;

    #[test]
    fn sole_owner_access_skips_the_mutex() {
        let mut arena = Arena::new();
        let slow_before = arena.slow_locks();
        let (slot, epoch) = arena.alloc(0, vec![Value::Int(1)]);
        assert_eq!(arena.get(slot, epoch), Some(0));
        assert_eq!(arena.field(slot, epoch, 0), Some(Value::Int(1)));
        assert!(arena.set_field(slot, epoch, 0, Value::Int(2)));
        assert!(arena.fast_hits() >= 4, "fast hits {}", arena.fast_hits());
        assert_eq!(arena.slow_locks(), slow_before);
        assert!(arena.release_if_last(slot));

        let mut arrays = ArrayTable::new();
        let slow_before = arrays.slow_locks();
        let id = arrays.alloc_with(vec![Value::Int(3)]);
        assert_eq!(arrays.len(id), Some(1));
        arrays.with_live(id, |live| live.elems.push(Value::Int(4)));
        assert_eq!(arrays.len(id), Some(2));
        assert!(arrays.fast_hits() >= 4, "fast hits {}", arrays.fast_hits());
        assert_eq!(arrays.slow_locks(), slow_before);
    }

    #[test]
    fn shared_handle_takes_the_mutex_on_both_threads() {
        let mut arena = Arena::new();
        let (slot, epoch) = arena.alloc(0, vec![Value::Int(1)]);
        let mut other = arena.share();
        let slow_before = arena.slow_locks();
        assert_eq!(arena.get(slot, epoch), Some(0));
        let seen = std::thread::spawn(move || {
            let value = other.field(slot, epoch, 0);
            other.retain(slot);
            value
        })
        .join()
        .expect("shared arena thread");
        assert_eq!(seen, Some(Value::Int(1)));
        assert!(arena.slow_locks() > slow_before, "slow locks {}", arena.slow_locks());
        assert_eq!(arena.count(slot), Some(2));
    }

    #[test]
    fn moved_handle_claims_fast_path_on_the_new_thread() {
        let mut arrays = ArrayTable::new();
        let id = arrays.alloc_with(vec![Value::Int(9)]);
        let moved = arrays.share();
        drop(arrays);
        let slow_before = moved.slow_locks();
        let len = std::thread::spawn(move || {
            let before = moved.slow_locks();
            let len = moved.len(id);
            assert_eq!(moved.slow_locks(), before, "sole handle on new thread took the mutex");
            len
        })
        .join()
        .expect("moved arrays thread");
        assert_eq!(len, Some(1));
        let _ = slow_before;
    }
}

#[cfg(test)]
mod value_rt003_tests {
    use super::*;

    #[test]
    fn display_composite_exact() {
        let enu = Value::Enum(Arc::new(EnumVal {
            enu: 0,
            variant: 1,
            name: "Some".to_string(),
            payload: Arc::from(vec![
                Value::Float(2.0, FloatKind::Strict),
                Value::Bool(true),
            ]),
        }));
        let s = Value::Struct {
            class: 0,
            fields: Arc::from(vec![Value::Int(1), Value::Str(Arc::from("hi")), enu]),
        };
        assert_eq!(s.display(), "(1, hi, Some(2.0, true))");
        assert_eq!(Value::Int(i64::MIN).display(), "-9223372036854775808");
        assert_eq!(
            Value::Vec4i([1, -2, 3, 4]).display(),
            "Vec4i(1, -2, 3, 4)"
        );
        assert_eq!(
            Value::Error(Arc::new(ErrorVal {
                tag: "Panic".to_string(),
                message: "boom".to_string(),
            }))
            .display(),
            "boom"
        );
    }

    #[test]
    fn replace_field_returns_old_once() {
        let mut arena = Arena::new();
        let (slot, epoch) = arena.alloc(0, vec![Value::Int(1), Value::Int(2)]);
        assert_eq!(
            arena.replace_field(slot, epoch, 0, Value::Int(9)),
            Some(Value::Int(1))
        );
        assert_eq!(arena.field(slot, epoch, 0), Some(Value::Int(9)));
        assert_eq!(arena.replace_field(slot, epoch + 1, 0, Value::Int(0)), None);
        assert_eq!(arena.replace_field(slot, epoch, 5, Value::Int(0)), None);
        assert_eq!(arena.field(slot, epoch, 0), Some(Value::Int(9)));
    }

    #[test]
    fn active_entries_skips_deleted() {
        let table = GenericMapTable::default();
        let id = table.alloc();
        table.with_mut(id, |m| {
            m.set(GMapKey::Int(1), Value::Int(10));
            m.set(GMapKey::Int(2), Value::Int(20));
            m.set(GMapKey::Str("k".to_string()), Value::Int(30));
            m.delete(&GMapKey::Int(1));
        });
        let entries = table.active_entries(id).unwrap();
        let keys: Vec<GMapKey> = entries.iter().map(|e| e.key.clone()).collect();
        assert_eq!(
            keys,
            vec![GMapKey::Int(2), GMapKey::Str("k".to_string())]
        );
        assert!(table.active_entries(999).is_none());
    }
}




