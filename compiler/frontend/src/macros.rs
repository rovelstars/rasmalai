use crate::ast as A;
use crate::parser::Parser;
use diagnostics::{Code, Diagnostic, Span};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

pub const FUEL_STEPS: u64 = 1_000_000;
pub const CALL_DEPTH_MAX: u32 = 64;
pub const NODE_CAP: usize = 10_000;
pub const ITER_CAP: usize = 8;

pub fn toolchain() -> String {
    format!("rasmalai-macros/{}", env!("CARGO_PKG_VERSION"))
}

static COMPTIME_RUNS: AtomicU64 = AtomicU64::new(0);

pub fn comptime_runs() -> u64 {
    COMPTIME_RUNS.load(Ordering::SeqCst)
}

pub fn note_comptime_run() {
    COMPTIME_RUNS.fetch_add(1, Ordering::SeqCst);
}

pub fn reset_comptime_runs() {
    COMPTIME_RUNS.store(0, Ordering::SeqCst);
}

static IS_TEST_MODE: AtomicBool = AtomicBool::new(false);

pub fn set_test_mode(on: bool) {
    IS_TEST_MODE.store(on, Ordering::SeqCst);
}

pub fn test_mode() -> bool {
    IS_TEST_MODE.load(Ordering::SeqCst)
}

pub fn content_hash(bytes: &[u8]) -> String {
    let mut h = Sha256::new();
    h.update(bytes);
    hex_bytes(&h.finalize())
}

fn hex_bytes(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        out.push(hex_digit(*b >> 4));
        out.push(hex_digit(*b & 15));
    }
    out
}

fn hex_digit(n: u8) -> char {
    (b'0' + n + if n > 9 { 39 } else { 0 }) as char
}

fn hash_str(parts: &[&str]) -> String {
    let mut h = Sha256::new();
    for p in parts {
        h.update(p.as_bytes());
        h.update([0u8]);
    }
    hex_bytes(&h.finalize())
}

pub fn str_lit(s: &str, span: Span) -> A::Spanned<A::Expr> {
    A::sp(
        A::Expr::Interp(vec![A::InterpPart::Text(s.to_string())]),
        span,
    )
}

pub fn as_str_lit(expr: &A::Expr) -> Option<String> {
    if let A::Expr::Interp(parts) = expr {
        if parts.len() == 1 {
            if let A::InterpPart::Text(s) = &parts[0] {
                return Some(s.clone());
            }
        }
    }
    None
}

#[derive(Clone, Debug)]
pub struct CachedExpansion {
    pub expr: A::Expr,
    pub span: Span,
}

#[derive(Default)]
pub struct ExpansionCache {
    entries: BTreeMap<String, CachedExpansion>,
    methods: BTreeMap<String, Vec<String>>,
}

impl ExpansionCache {
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty() && self.methods.is_empty()
    }
}

pub struct MacroOptions {
    pub base_dir: PathBuf,
    pub dump_dir: Option<PathBuf>,
    pub cache: ExpansionCache,
}

impl MacroOptions {
    pub fn new(base_dir: PathBuf) -> MacroOptions {
        MacroOptions {
            base_dir,
            dump_dir: None,
            cache: ExpansionCache::default(),
        }
    }

    pub fn cache_key(&self, macro_name: &str, args_debug: &str, file_hashes: &[String]) -> String {
        let tc = toolchain();
        let mut parts: Vec<&str> = vec![macro_name, args_debug, tc.as_str()];
        for f in file_hashes {
            parts.push(f.as_str());
        }
        hash_str(&parts)
    }

    pub fn cache_get(&self, key: &str) -> Option<&CachedExpansion> {
        self.cache.entries.get(key)
    }

    pub fn cache_insert(&mut self, key: String, value: CachedExpansion) {
        self.cache.entries.insert(key, value);
    }

    pub fn methods_get(&self, key: &str) -> Option<&Vec<String>> {
        self.cache.methods.get(key)
    }

    pub fn methods_insert(&mut self, key: String, value: Vec<String>) {
        self.cache.methods.insert(key, value);
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum ComptimeValue {
    Int(i64),
    Float(f64),
    Bool(bool),
    Str(String),
    Array(Vec<ComptimeValue>),
}

impl ComptimeValue {
    pub fn to_expr(&self, span: Span) -> A::Expr {
        match self {
            ComptimeValue::Int(v) => A::Expr::Int(*v),
            ComptimeValue::Float(v) => A::Expr::Float(*v),
            ComptimeValue::Bool(v) => A::Expr::Bool(*v),
            ComptimeValue::Str(s) => str_lit(s, span).node,
            ComptimeValue::Array(items) => A::Expr::Array(
                items
                    .iter()
                    .map(|i| A::ArrayElem {
                        spread: false,
                        expr: A::sp(i.to_expr(span), span),
                    })
                    .collect(),
            ),
        }
    }
}

pub trait ComptimeRunner {
    fn call(
        &self,
        fn_name: &str,
        fn_span: Span,
        args: Vec<ComptimeValue>,
        use_span: Span,
    ) -> Result<ComptimeValue, Diagnostic>;
}

const KNOWN_ATTRS: &[&str] = &[
    "Derive",
    "CompTime",
    "Inline",
    "Layout",
    "Section",
    "Allow",
    "Snapshot",
    "HotReload",
    "FastMath",
    "AllowUnsafe",
    "PgoScenario",
    "Macro",
    "Monomorph",
    "RustSpecialization",
    "Target",
    "TargetFeature",
    "Deprecated",
    "MustUse",
    "InferFrom",
    "RootASM",
    "GlobalAllocator",
    "PanicHandler",
    "Align",
    "Export",
    "Ignore",
    "ShouldThrow",
    "Serial",
    "Concurrent",
    "BeforeAll",
    "BeforeEach",
    "AfterEach",
    "AfterAll",
];

pub fn is_syntax_macro(name: &str) -> bool {
    matches!(name, "vec" | "EmbedBytes" | "EmbedString")
}

#[derive(Clone, Copy)]
struct FnKind {
    is_macro: bool,
    def_span: Span,
}

fn fn_table(module: &A::Module) -> (BTreeMap<String, FnKind>, BTreeMap<String, String>) {
    let mut fns: BTreeMap<String, FnKind> = BTreeMap::new();
    let mut shorts: BTreeMap<String, String> = BTreeMap::new();
    let mut short_owner: BTreeMap<String, Option<String>> = BTreeMap::new();
    for decl in module.decls.iter() {
        let A::Decl::Fn(f) = &decl.node else {
            continue;
        };
        fns.insert(
            f.name.to_string(),
            FnKind {
                is_macro: f.is_macro,
                def_span: decl.span,
            },
        );
        let short = f.name.rsplit('.').next().unwrap_or(&*f.name).to_string();
        if short.as_str() == &*f.name {
            continue;
        }
        match short_owner.get_mut(&short) {
            Some(owner) => *owner = None,
            None => {
                short_owner.insert(short.clone(), Some(f.name.to_string()));
            }
        }
    }
    for (short, owner) in short_owner {
        if let Some(full) = owner {
            shorts.insert(short, full);
        }
    }
    (fns, shorts)
}

fn macro_attr<'a>(attrs: &'a [A::Attr]) -> Vec<&'a A::Attr> {
    attrs.iter().filter(|a| &*a.name == "Macro").collect()
}

fn macro_attr_misuse(attrs: &[A::Attr], where_: &str, diags: &mut Vec<Diagnostic>) -> bool {
    let found = macro_attr(attrs);
    if found.is_empty() {
        return false;
    }
    for attr in &found {
        if !attr.args.is_empty() {
            diags.push(
                Diagnostic::new(
                    Code::E108,
                    "`#[Macro]` takes no arguments",
                )
                .with_span(attr.span)
                .with_hint("write `#[Macro]` on its own"),
            );
        }
    }
    if found.len() > 1 {
        diags.push(
            Diagnostic::new(Code::E108, "duplicate `#[Macro]` attribute")
                .with_span(found[1].span)
                .with_hint("mark the function once"),
        );
    }
    if where_ != "fn" {
        diags.push(
            Diagnostic::new(
                Code::E108,
                format!("`#[Macro]` is only valid on a top-level function, not a {where_}"),
            )
            .with_span(found[0].span)
            .with_hint("move the macro function to the module scope and export it"),
        );
    }
    true
}

fn array_any_ty(t: &A::Type) -> bool {
    t.fn_sig.is_none()
        && t.tuple.is_empty()
        && !t.nullable
        && t.path.last().is_some_and(|p| p.rsplit('.').next() == Some("Array"))
        && t.args.len() == 1
        && {
            let inner = &t.args[0];
            inner.fn_sig.is_none()
                && inner.tuple.is_empty()
                && !inner.nullable
                && inner.path.last().is_some_and(|p| p.rsplit('.').next() == Some("Any"))
                && inner.args.is_empty()
        }
}

fn void_or_any(t: &A::Type) -> bool {
    t.fn_sig.is_none()
        && t.tuple.is_empty()
        && !t.nullable
        && t.path.last().is_some_and(|p| {
            let short = p.rsplit('.').next().unwrap_or(p);
            short == "Void" || short == "Any"
        })
}

fn validate_macro_signature(f: &A::FnDecl, span: Span, diags: &mut Vec<Diagnostic>) {
    let short = f.name.rsplit('.').next().unwrap_or(&f.name);
    if f.params.len() != 1 || !f.params[0].ty.as_ref().is_some_and(array_any_ty) {
        let got = if f.params.is_empty() {
            "none".to_string()
        } else {
            f.params
                .iter()
                .map(|p| p.ty.as_ref().map(type_to_string).unwrap_or_else(|| "Any".to_string()))
                .collect::<Vec<_>>()
                .join(", ")
        };
        diags.push(
            Diagnostic::new(
                Code::E108,
                format!(
                    "macro function `{short}` needs exactly one parameter of type `Array<Any>`, found ({got})"
                ),
            )
            .with_span(span)
            .with_hint("write `fn name(args: Array<Any>)` and read each argument from `args`"),
        );
    }
    if let Some(ret) = f.ret.as_ref()
        && !void_or_any(ret)
    {
        diags.push(
            Diagnostic::new(
                Code::E108,
                format!(
                    "macro function `{short}` must return `Void` or `Any`, found `{}`",
                    type_to_string(ret)
                ),
            )
            .with_span(span)
            .with_hint("omit the return type or declare `Void` or `Any`"),
        );
    }
}

fn validate_macro_members(
    members: &[A::Spanned<A::ClassMember>],
    where_: &str,
    diags: &mut Vec<Diagnostic>,
) {
    for member in members {
        match &member.node {
            A::ClassMember::Method(f) => {
                macro_attr_misuse(&f.attrs, where_, diags);
            }
            A::ClassMember::Field(f) => {
                macro_attr_misuse(&f.attrs, "field", diags);
            }
            _ => {}
        }
    }
}

fn validate_macro_decls(module: &A::Module, diags: &mut Vec<Diagnostic>) {
    for decl in module.decls.iter() {
        match &decl.node {
            A::Decl::Fn(f) => {
                if f.is_test || f.is_bench {
                    if !macro_attr(&f.attrs).is_empty() {
                        macro_attr_misuse(&f.attrs, "test or bench function", diags);
                    }
                    continue;
                }
                if macro_attr_misuse(&f.attrs, "fn", diags) {
                    validate_macro_signature(f, decl.span, diags);
                }
            }
            A::Decl::Class { attrs, members, .. }
            | A::Decl::Struct { attrs, members, .. } => {
                macro_attr_misuse(attrs, "type", diags);
                validate_macro_members(members, "method", diags);
            }
            A::Decl::Trait { members, .. } | A::Decl::Interface { members, .. } => {
                validate_macro_members(members, "method", diags);
            }
            A::Decl::Extension { members, .. } => {
                validate_macro_members(members, "method", diags);
            }
            A::Decl::Enum { attrs, .. } => {
                macro_attr_misuse(attrs, "enum", diags);
            }
            A::Decl::Record { attrs, .. } => {
                macro_attr_misuse(attrs, "record", diags);
            }
            _ => {}
        }
    }
}

fn hash_tag(h: &mut Sha256, tag: u8) {
    h.update([tag]);
}

fn hash_len_str(h: &mut Sha256, s: &str) {
    h.update(&(s.len() as u64).to_le_bytes());
    h.update(s.as_bytes());
}

fn hash_debug<T: std::fmt::Debug>(h: &mut Sha256, value: &T) {
    let text = format!("{value:?}");
    hash_len_str(h, &text);
}

fn hash_span(h: &mut Sha256, span: Span) {
    h.update(&span.start.to_le_bytes());
    h.update(&span.end.to_le_bytes());
}

fn hash_spanned(h: &mut Sha256, e: &A::Spanned<A::Expr>) {
    hash_span(h, e.span);
    hash_expr(h, &e.node);
}

fn hash_call_args(h: &mut Sha256, args: &[A::CallArg]) {
    h.update(&(args.len() as u64).to_le_bytes());
    for a in args {
        match &a.name {
            Some(n) => {
                hash_tag(h, 1);
                hash_len_str(h, n);
            }
            None => hash_tag(h, 0),
        }
        hash_spanned(h, &a.value);
    }
}

fn hash_pattern(h: &mut Sha256, p: &A::Pattern) {
    match p {
        A::Pattern::Literal(e) => {
            hash_tag(h, 0);
            hash_spanned(h, e);
        }
        A::Pattern::Range { lo, hi, inclusive } => {
            hash_tag(h, 1);
            h.update([u8::from(*inclusive)]);
            hash_spanned(h, lo);
            hash_spanned(h, hi);
        }
        A::Pattern::Is(t) => {
            hash_tag(h, 2);
            hash_debug(h, t);
        }
        A::Pattern::Enum { path, args } => {
            hash_tag(h, 3);
            h.update(&(path.len() as u64).to_le_bytes());
            for s in path {
                hash_len_str(h, s);
            }
            h.update(&(args.len() as u64).to_le_bytes());
            for a in args {
                hash_pattern(h, a);
            }
        }
        A::Pattern::Wildcard => hash_tag(h, 4),
    }
}

fn hash_expr(h: &mut Sha256, e: &A::Expr) {
    use A::Expr::*;
    match e {
        Ident(s) => {
            hash_tag(h, 0);
            hash_len_str(h, s);
        }
        This => hash_tag(h, 1),
        Super => hash_tag(h, 2),
        Bool(b) => {
            hash_tag(h, 3);
            h.update([u8::from(*b)]);
        }
        Null => hash_tag(h, 4),
        Int(v) => {
            hash_tag(h, 5);
            h.update(&v.to_le_bytes());
        }
        UInt(v) => {
            hash_tag(h, 35);
            h.update(&v.to_le_bytes());
        }
        Float(v) => {
            hash_tag(h, 6);
            h.update(&v.to_bits().to_le_bytes());
        }
        Interp(parts) => {
            hash_tag(h, 7);
            h.update(&(parts.len() as u64).to_le_bytes());
            for part in parts {
                match part {
                    A::InterpPart::Text(s) => {
                        hash_tag(h, 0);
                        hash_len_str(h, s);
                    }
                    A::InterpPart::Expr(x) => {
                        hash_tag(h, 1);
                        hash_spanned(h, x);
                    }
                }
            }
        }
        Array(items) => {
            hash_tag(h, 8);
            h.update(&(items.len() as u64).to_le_bytes());
            for it in items {
                h.update([u8::from(it.spread)]);
                hash_spanned(h, &it.expr);
            }
        }
        Record(entries) => {
            hash_tag(h, 9);
            h.update(&(entries.len() as u64).to_le_bytes());
            for entry in entries {
                match entry {
                    A::RecordEntry::Field(name, v) => {
                        hash_tag(h, 0);
                        hash_len_str(h, name);
                        hash_spanned(h, v);
                    }
                    A::RecordEntry::Spread(v) => {
                        hash_tag(h, 1);
                        hash_spanned(h, v);
                    }
                }
            }
        }
        MapLiteral(entries) => {
            hash_tag(h, 10);
            h.update(&(entries.len() as u64).to_le_bytes());
            for entry in entries {
                match entry {
                    A::MapEntry::Field(name, v) => {
                        hash_tag(h, 0);
                        hash_len_str(h, name);
                        hash_spanned(h, v);
                    }
                    A::MapEntry::Spread(v) => {
                        hash_tag(h, 1);
                        hash_spanned(h, v);
                    }
                }
            }
        }
        Binary { op, lhs, rhs } => {
            hash_tag(h, 11);
            hash_debug(h, op);
            hash_spanned(h, lhs);
            hash_spanned(h, rhs);
        }
        Unary { op, rhs } => {
            hash_tag(h, 12);
            hash_debug(h, op);
            hash_spanned(h, rhs);
        }
        Postfix { op, expr } => {
            hash_tag(h, 13);
            hash_debug(h, op);
            hash_spanned(h, expr);
        }
        Ternary { cond, then, otherwise } => {
            hash_tag(h, 14);
            hash_spanned(h, cond);
            hash_spanned(h, then);
            hash_spanned(h, otherwise);
        }
        Coalesce { lhs, rhs } => {
            hash_tag(h, 15);
            hash_spanned(h, lhs);
            hash_spanned(h, rhs);
        }
        OptChain { base, field } => {
            hash_tag(h, 16);
            hash_spanned(h, base);
            hash_len_str(h, field);
        }
        OptCall { base, field, args } => {
            hash_tag(h, 17);
            hash_spanned(h, base);
            hash_len_str(h, field);
            hash_call_args(h, args);
        }
        Range { lo, hi, inclusive } => {
            hash_tag(h, 18);
            h.update([u8::from(*inclusive)]);
            hash_spanned(h, lo);
            hash_spanned(h, hi);
        }
        Call { callee, type_args, args, trailing } => {
            hash_tag(h, 19);
            hash_spanned(h, callee);
            hash_debug(h, type_args);
            hash_call_args(h, args);
            match trailing {
                Some(b) => {
                    hash_tag(h, 1);
                    hash_debug(h, b);
                }
                None => hash_tag(h, 0),
            }
        }
        New { target, type_args, args } => {
            hash_tag(h, 20);
            hash_len_str(h, target);
            hash_debug(h, type_args);
            hash_call_args(h, args);
        }
        Index { base, index } => {
            hash_tag(h, 21);
            hash_spanned(h, base);
            hash_spanned(h, index);
        }
        Member { base, field } => {
            hash_tag(h, 22);
            hash_spanned(h, base);
            hash_len_str(h, field);
        }
        Cast { expr, ty } => {
            hash_tag(h, 23);
            hash_spanned(h, expr);
            hash_debug(h, ty);
        }
        Is { base, target } => {
            hash_tag(h, 24);
            hash_spanned(h, base);
            hash_debug(h, target);
        }
        ImplicitMember(path) => {
            hash_tag(h, 25);
            h.update(&(path.len() as u64).to_le_bytes());
            for s in path {
                hash_len_str(h, s);
            }
        }
        Macro { name, args, bracket } => {
            hash_tag(h, 26);
            hash_len_str(h, name);
            h.update([u8::from(*bracket)]);
            h.update(&(args.len() as u64).to_le_bytes());
            for a in args {
                hash_spanned(h, a);
            }
        }
        Closure { decay, is_async, params, ret, throws, body } => {
            hash_tag(h, 27);
            h.update([u8::from(*decay), u8::from(*is_async), u8::from(*throws)]);
            hash_debug(h, params);
            hash_debug(h, ret);
            hash_debug(h, body);
        }
        UnsafeBlock(b) => {
            hash_tag(h, 28);
            hash_debug(h, b);
        }
        Await(x) => {
            hash_tag(h, 29);
            hash_spanned(h, x);
        }
        Propagate(x) => {
            hash_tag(h, 30);
            hash_spanned(h, x);
        }
        Tuple(items) => {
            hash_tag(h, 31);
            h.update(&(items.len() as u64).to_le_bytes());
            for it in items {
                hash_spanned(h, it);
            }
        }
        TupleGet { base, index } => {
            hash_tag(h, 32);
            hash_spanned(h, base);
            h.update(&index.to_le_bytes());
        }
        Bytes(bytes) => {
            hash_tag(h, 34);
            h.update(&(bytes.len() as u64).to_le_bytes());
            h.update(bytes);
        }
        RegexLit { pattern, flags, .. } => {
            hash_tag(h, 36);
            hash_len_str(h, pattern);
            hash_len_str(h, flags);
        }
        Markup(m) => {
            hash_tag(h, 37);
            match &m.callee {
                Some(c) => {
                    hash_tag(h, 1);
                    hash_spanned(h, c);
                }
                None => hash_tag(h, 0),
            }
            h.update(&(m.type_args.len() as u64).to_le_bytes());
            for t in &m.type_args {
                hash_debug(h, t);
            }
            h.update([u8::from(m.self_closing)]);
            h.update(&(m.attrs.len() as u64).to_le_bytes());
            for attr in &m.attrs {
                hash_len_str(h, &attr.name);
                match &attr.value {
                    Some(v) => {
                        hash_tag(h, 1);
                        hash_spanned(h, v);
                    }
                    None => hash_tag(h, 0),
                }
            }
            h.update(&(m.children.len() as u64).to_le_bytes());
            for child in &m.children {
                match child {
                    A::MarkupChild::Text { text, .. } => {
                        hash_tag(h, 0);
                        hash_len_str(h, text);
                    }
                    A::MarkupChild::Expr(x) => {
                        hash_tag(h, 1);
                        hash_spanned(h, x);
                    }
                    A::MarkupChild::Element(x) => {
                        hash_tag(h, 2);
                        hash_spanned(h, x);
                    }
                }
            }
        }
        Switch { scrutinee, cases, default } => {
            hash_tag(h, 33);
            hash_spanned(h, scrutinee);
            h.update(&(cases.len() as u64).to_le_bytes());
            for c in cases {
                hash_pattern(h, &c.pattern);
                match &c.guard {
                    Some(g) => {
                        hash_tag(h, 1);
                        hash_spanned(h, g);
                    }
                    None => hash_tag(h, 0),
                }
                match &c.body {
                    A::SwitchExprBody::Expr(x) => {
                        hash_tag(h, 0);
                        hash_spanned(h, x);
                    }
                    A::SwitchExprBody::Block(b) => {
                        hash_tag(h, 1);
                        hash_debug(h, b);
                    }
                }
            }
            match default {
                Some(d) => {
                    hash_tag(h, 1);
                    match d {
                        A::SwitchExprBody::Expr(x) => {
                            hash_tag(h, 0);
                            hash_spanned(h, x);
                        }
                        A::SwitchExprBody::Block(b) => {
                            hash_tag(h, 1);
                            hash_debug(h, b);
                        }
                    }
                }
                None => hash_tag(h, 0),
            }
        }
    }
}

fn macro_key_args(args: &[A::Spanned<A::Expr>]) -> String {
    let mut h = Sha256::new();
    h.update(&(args.len() as u64).to_le_bytes());
    for a in args {
        hash_spanned(&mut h, a);
    }
    hex_bytes(&h.finalize())
}

struct PassCtx<'a> {
    opts: &'a mut MacroOptions,
    fns: &'a BTreeMap<String, FnKind>,
    shorts: &'a BTreeMap<String, String>,
    check_calls: bool,
    diags: Vec<Diagnostic>,
    changed: bool,
    node_count: usize,
    capped: bool,
}

impl PassCtx<'_> {
    fn add_nodes(&mut self, count: usize, span: Span) {
        self.node_count += count;
        if self.node_count > NODE_CAP && !self.capped {
            self.capped = true;
            self.diags.push(
                Diagnostic::new(
                    Code::E119,
                    format!("macro output exceeds {NODE_CAP} nodes"),
                )
                .with_span(span)
                .with_hint("split the expansion across smaller macros"),
            );
        }
    }
}

/// Expand syntax macros and comptime macros in order. Callers that resolve a
/// module and then lower it must run both passes; skipping the syntax pass
/// leaves `println!` as an unresolved call.
pub fn expand_module(module: &mut A::Module, base_dir: PathBuf) -> Vec<Diagnostic> {
    let mut opts = MacroOptions::new(base_dir);
    let mut diags = expand_syntax(module, &mut opts);
    if diags.iter().any(|d| !d.code.is_warning()) {
        return diags;
    }
    diags.extend(expand_comptime(module, &mut opts, None));
    if diags.iter().all(|d| d.code.is_warning()) {
        let facts = TargetFacts::current();
        diags.extend(strip_target(module, &facts));
    }
    diags
}

pub fn expand_syntax(
    module: &mut A::Module,
    opts: &mut MacroOptions,
) -> Vec<Diagnostic> {
    if let Some(dir) = opts.dump_dir.clone() {
        let _ = std::fs::create_dir_all(&dir);
        let _ = std::fs::write(dir.join("syntax.before"), format!("{module:#?}"));
    }
    let mut diags = Vec::new();
    let (fns, shorts) = fn_table(module);
    validate_macro_decls(module, &mut diags);
    if diags.iter().any(|d| !d.code.is_warning()) {
        if let Some(dir) = opts.dump_dir.clone() {
            let _ = std::fs::write(dir.join("syntax.after"), format!("{module:#?}"));
        }
        return diags;
    }
    fn expr_hit_a(
        e: &A::Spanned<A::Expr>,
        fns: &BTreeMap<String, FnKind>,
        shorts: &BTreeMap<String, String>,
        check_calls: bool,
    ) -> bool {
        if check_calls
            && !(e.span.start == 0 && e.span.end == 0)
            && let A::Expr::Call { callee, .. } = &e.node
            && let A::Expr::Ident(name) = &callee.node
            && let Some(kind) = fns.get(&**name)
            && kind.is_macro
        {
            return true;
        }
        let children = match &e.node {
            A::Expr::Markup(m) => {
                m.attrs.iter().any(|a| a.value.as_ref().is_some_and(|v| expr_hit_a(v, fns, shorts, check_calls)))
                    || m.children.iter().any(|c| match c {
                        A::MarkupChild::Text { .. } => false,
                        A::MarkupChild::Expr(x) => expr_hit_a(x, fns, shorts, check_calls),
                        A::MarkupChild::Element(x) => expr_hit_a(x, fns, shorts, check_calls),
                    })
            }
            A::Expr::Array(items) => items.iter().any(|i| expr_hit_a(&i.expr, fns, shorts, check_calls)),
            A::Expr::Call { callee, args, trailing, .. } => {
                expr_hit_a(callee, fns, shorts, check_calls)
                    || args.iter().any(|a| expr_hit_a(&a.value, fns, shorts, check_calls))
                    || trailing.as_ref().is_some_and(|b| block_hit_a(b, fns, shorts, check_calls))
            }
            A::Expr::Binary { lhs, rhs, .. } => {
                expr_hit_a(lhs, fns, shorts, check_calls) || expr_hit_a(rhs, fns, shorts, check_calls)
            }
            A::Expr::Unary { rhs, .. } | A::Expr::Postfix { expr: rhs, .. } => {
                expr_hit_a(rhs, fns, shorts, check_calls)
            }
            A::Expr::Ternary { cond, then, otherwise } => {
                expr_hit_a(cond, fns, shorts, check_calls)
                    || expr_hit_a(then, fns, shorts, check_calls)
                    || expr_hit_a(otherwise, fns, shorts, check_calls)
            }
            A::Expr::Range { lo, hi, .. } => {
                expr_hit_a(lo, fns, shorts, check_calls) || expr_hit_a(hi, fns, shorts, check_calls)
            }
            A::Expr::Index { base, index } => {
                expr_hit_a(base, fns, shorts, check_calls) || expr_hit_a(index, fns, shorts, check_calls)
            }
            A::Expr::Member { base, .. } => expr_hit_a(base, fns, shorts, check_calls),
            A::Expr::Cast { expr: x, .. } | A::Expr::Is { base: x, .. } => {
                expr_hit_a(x, fns, shorts, check_calls)
            }
            A::Expr::New { args, .. } => {
                args.iter().any(|a| expr_hit_a(&a.value, fns, shorts, check_calls))
            }
            A::Expr::Macro { args, .. } => {
                args.iter().any(|a| expr_hit_a(a, fns, shorts, check_calls))
            }
            A::Expr::Closure { body, .. } => match body {
                A::FnBody::Block(b) => block_hit_a(b, fns, shorts, check_calls),
                A::FnBody::Expr(x) => expr_hit_a(x, fns, shorts, check_calls),
            },
            A::Expr::Interp(parts) => parts.iter().any(|p| match p {
                A::InterpPart::Expr(x) => expr_hit_a(x, fns, shorts, check_calls),
                A::InterpPart::Text(_) => false,
            }),
            A::Expr::Record(fields) => {
                fields.iter().any(|f| expr_hit_a(f.value(), fns, shorts, check_calls))
            }
            A::Expr::MapLiteral(entries) => {
                entries.iter().any(|en| expr_hit_a(en.value(), fns, shorts, check_calls))
            }
            A::Expr::Tuple(items) => items.iter().any(|i| expr_hit_a(i, fns, shorts, check_calls)),
            A::Expr::TupleGet { base, .. } => expr_hit_a(base, fns, shorts, check_calls),
            A::Expr::Switch { scrutinee, cases, default } => {
                expr_hit_a(scrutinee, fns, shorts, check_calls)
                    || cases.iter().any(|c| {
                        c.guard.as_ref().is_some_and(|g| expr_hit_a(g, fns, shorts, check_calls))
                            || match &c.body {
                                A::SwitchExprBody::Expr(x) => expr_hit_a(x, fns, shorts, check_calls),
                                A::SwitchExprBody::Block(b) => block_hit_a(b, fns, shorts, check_calls),
                            }
                    })
                    || default.as_ref().is_some_and(|d| match d {
                        A::SwitchExprBody::Expr(x) => expr_hit_a(x, fns, shorts, check_calls),
                        A::SwitchExprBody::Block(b) => block_hit_a(b, fns, shorts, check_calls),
                    })
            }
            A::Expr::Coalesce { lhs, rhs } => {
                expr_hit_a(lhs, fns, shorts, check_calls) || expr_hit_a(rhs, fns, shorts, check_calls)
            }
            A::Expr::OptChain { base, .. } => expr_hit_a(base, fns, shorts, check_calls),
            A::Expr::OptCall { base, args, .. } => {
                expr_hit_a(base, fns, shorts, check_calls)
                    || args.iter().any(|a| expr_hit_a(&a.value, fns, shorts, check_calls))
            }
            A::Expr::Await(x) | A::Expr::Propagate(x) => expr_hit_a(x, fns, shorts, check_calls),
            A::Expr::UnsafeBlock(b) => block_hit_a(b, fns, shorts, check_calls),
            _ => false,
        };
        if children {
            return true;
        }
        let A::Expr::Macro { name, .. } = &e.node else {
            return false;
        };
        is_syntax_macro(name)
            || fns.contains_key(&**name)
            || shorts.get(&**name).is_some_and(|full| fns.contains_key(full.as_str()))
    }
    fn block_hit_a(
        b: &A::Block,
        fns: &BTreeMap<String, FnKind>,
        shorts: &BTreeMap<String, String>,
        check_calls: bool,
    ) -> bool {
        b.stmts.iter().any(|s| stmt_hit_a(&s.node, fns, shorts, check_calls))
    }
    fn stmt_hit_a(
        s: &A::Stmt,
        fns: &BTreeMap<String, FnKind>,
        shorts: &BTreeMap<String, String>,
        check_calls: bool,
    ) -> bool {
        match s {
            A::Stmt::Var { value, .. } => expr_hit_a(value, fns, shorts, check_calls),
            A::Stmt::DestructureTuple { value, .. }
            | A::Stmt::DestructureRecord { value, .. }
            | A::Stmt::DestructureArray { value, .. } => expr_hit_a(value, fns, shorts, check_calls),
            A::Stmt::Assign { target, value, .. } => {
                expr_hit_a(target, fns, shorts, check_calls) || expr_hit_a(value, fns, shorts, check_calls)
            }
            A::Stmt::Expr(x) => expr_hit_a(x, fns, shorts, check_calls),
            A::Stmt::If { cond, then, otherwise } => {
                let c = match cond {
                    A::IfCond::Expr(x) => expr_hit_a(x, fns, shorts, check_calls),
                    A::IfCond::Let { value, .. } => expr_hit_a(value, fns, shorts, check_calls),
                };
                c || block_hit_a(then, fns, shorts, check_calls)
                    || match otherwise {
                        Some(A::Else::Block(b)) => block_hit_a(b, fns, shorts, check_calls),
                        _ => false,
                    }
            }
            A::Stmt::For { iter, body, .. } => {
                expr_hit_a(iter, fns, shorts, check_calls) || block_hit_a(body, fns, shorts, check_calls)
            }
            A::Stmt::While { cond, body } | A::Stmt::DoWhile { cond, body } => {
                expr_hit_a(cond, fns, shorts, check_calls) || block_hit_a(body, fns, shorts, check_calls)
            }
            A::Stmt::Switch { scrutinee, cases, default } => {
                expr_hit_a(scrutinee, fns, shorts, check_calls)
                    || cases.iter().any(|c| {
                        c.guard.as_ref().is_some_and(|g| expr_hit_a(g, fns, shorts, check_calls))
                            || c.body.iter().any(|st| stmt_hit_a(&st.node, fns, shorts, check_calls))
                    })
                    || default.as_ref().is_some_and(|d| {
                        d.iter().any(|st| stmt_hit_a(&st.node, fns, shorts, check_calls))
                    })
            }
            A::Stmt::Return(x) | A::Stmt::Throw(x) => {
                x.as_ref().is_some_and(|x| expr_hit_a(x, fns, shorts, check_calls))
            }
            A::Stmt::Assert(x) => expr_hit_a(x, fns, shorts, check_calls),
            A::Stmt::Defer(b) | A::Stmt::UnsafeBlock(b) => block_hit_a(b, fns, shorts, check_calls),
            A::Stmt::ArenaBlock { arena, body } => {
                expr_hit_a(arena, fns, shorts, check_calls)
                    || block_hit_a(body, fns, shorts, check_calls)
            }
            A::Stmt::Guard { value, otherwise, .. } => {
                expr_hit_a(value, fns, shorts, check_calls)
                    || block_hit_a(otherwise, fns, shorts, check_calls)
            }
            A::Stmt::Try { body, catch, finally } => {
                block_hit_a(body, fns, shorts, check_calls)
                    || catch.as_ref().is_some_and(|(_, b)| block_hit_a(b, fns, shorts, check_calls))
                    || finally.as_ref().is_some_and(|b| block_hit_a(b, fns, shorts, check_calls))
            }
            A::Stmt::Slot { body, .. } => block_hit_a(body, fns, shorts, check_calls),
            A::Stmt::Spread { value, .. } => expr_hit_a(value, fns, shorts, check_calls),
            A::Stmt::Break | A::Stmt::Continue | A::Stmt::Fallthrough | A::Stmt::Pass | A::Stmt::Empty => false,
        }
    }
    fn fn_hit_a(f: &A::FnDecl, fns: &BTreeMap<String, FnKind>, shorts: &BTreeMap<String, String>, check_calls: bool) -> bool {
        match &f.body {
            A::FnBody::Block(b) => block_hit_a(b, fns, shorts, check_calls),
            A::FnBody::Expr(x) => expr_hit_a(x, fns, shorts, check_calls),
        }
    }
    fn member_hit_a(m: &A::ClassMember, fns: &BTreeMap<String, FnKind>, shorts: &BTreeMap<String, String>, check_calls: bool) -> bool {
        match m {
            A::ClassMember::Field(f) => {
                f.value.as_ref().is_some_and(|v| expr_hit_a(v, fns, shorts, check_calls))
            }
            A::ClassMember::Method(f) => fn_hit_a(f, fns, shorts, check_calls),
            A::ClassMember::Init { body, .. }
            | A::ClassMember::Deinit(body)
            | A::ClassMember::OnReload { body, .. } => block_hit_a(body, fns, shorts, check_calls),
        }
    }
    fn decl_hit_a(d: &A::Decl, fns: &BTreeMap<String, FnKind>, shorts: &BTreeMap<String, String>, check_calls: bool) -> bool {
        match d {
            A::Decl::Class { members, .. }
            | A::Decl::Struct { members, .. }
            | A::Decl::Trait { members, .. }
            | A::Decl::Interface { members, .. }
            | A::Decl::Extension { members, .. } => {
                members.iter().any(|m| member_hit_a(&m.node, fns, shorts, check_calls))
            }
            A::Decl::Fn(f) => fn_hit_a(f, fns, shorts, check_calls),
            A::Decl::Const { value, .. } => expr_hit_a(value, fns, shorts, check_calls),
            A::Decl::Stmt(s) => stmt_hit_a(&s.node, fns, shorts, check_calls),
            _ => false,
        }
    }
    for iter in 0..ITER_CAP {
        let mut ctx = PassCtx {
            opts,
            fns: &fns,
            shorts: &shorts,
            check_calls: iter == 0,
            diags: Vec::new(),
            changed: false,
            node_count: 0,
            capped: false,
        };
        for decl in Arc::make_mut(&mut module.decls).iter_mut() {
            if matches!(
                &decl.node,
                A::Decl::Class { .. }
                    | A::Decl::Struct { .. }
                    | A::Decl::Trait { .. }
                    | A::Decl::Interface { .. }
                    | A::Decl::Extension { .. }
                    | A::Decl::Fn(_)
                    | A::Decl::Const { .. }
                    | A::Decl::Stmt(_)
            ) {
                if Arc::strong_count(decl) == 1 || decl_hit_a(&decl.node, ctx.fns, ctx.shorts, ctx.check_calls) {
                    rewrite_decl_a(&mut Arc::make_mut(decl).node, &mut ctx);
                }
            }
            if ctx.capped {
                break;
            }
        }
        let PassCtx {
            opts: _,
            diags: mut d,
            changed,
            ..
        } = ctx;
        diags.append(&mut d);
        if diags.iter().any(|x| x.code == Code::E119) {
            break;
        }
        if !changed {
            break;
        }
        if iter + 1 >= ITER_CAP {
            diags.push(
                Diagnostic::new(
                    Code::E120,
                    format!("macro expansion did not reach a fixed point after {ITER_CAP} iterations"),
                )
                .with_hint("a macro is emitting macros that expand forever"),
            );
        }
    }
    if let Some(dir) = opts.dump_dir.clone() {
        let _ = std::fs::write(dir.join("syntax.after"), format!("{module:#?}"));
    }
    diags
}

fn rewrite_decl_a(node: &mut A::Decl, ctx: &mut PassCtx) {
    match node {
        A::Decl::Class { members, .. }
        | A::Decl::Struct { members, .. }
        | A::Decl::Trait { members, .. }
        | A::Decl::Interface { members, .. }
        | A::Decl::Extension { members, .. } => {
            for m in members {
                rewrite_member_a(&mut m.node, ctx);
            }
        }
        A::Decl::Fn(f) => rewrite_fn_a(f, ctx),
        A::Decl::Const { value, .. } => rewrite_expr_a(&mut value.node, value.span, ctx),
        A::Decl::Stmt(s) => rewrite_stmt_a(&mut s.node, ctx),
        _ => {}
    }
}

fn rewrite_member_a(node: &mut A::ClassMember, ctx: &mut PassCtx) {
    match node {
        A::ClassMember::Field(f) => {
            if let Some(v) = f.value.as_mut() {
                rewrite_expr_a(&mut v.node, v.span, ctx);
            }
        }
        A::ClassMember::Method(f) => rewrite_fn_a(f, ctx),
        A::ClassMember::Init { body, .. }
        | A::ClassMember::Deinit(body)
        | A::ClassMember::OnReload { body, .. } => rewrite_block_a(body, ctx),
    }
}

fn rewrite_fn_a(f: &mut A::FnDecl, ctx: &mut PassCtx) {
    match &mut f.body {
        A::FnBody::Block(b) => rewrite_block_a(b, ctx),
        A::FnBody::Expr(e) => rewrite_expr_a(&mut e.node, e.span, ctx),
    }
}

fn rewrite_block_a(block: &mut A::Block, ctx: &mut PassCtx) {
    for s in &mut block.stmts {
        rewrite_stmt_a(&mut s.node, ctx);
        if ctx.capped {
            return;
        }
    }
}

fn rewrite_stmt_a(stmt: &mut A::Stmt, ctx: &mut PassCtx) {
    if ctx.capped {
        return;
    }
    match stmt {
        A::Stmt::Var { value, .. } => rewrite_expr_a(&mut value.node, value.span, ctx),
        A::Stmt::DestructureTuple { value, .. }
        | A::Stmt::DestructureRecord { value, .. }
        | A::Stmt::DestructureArray { value, .. } => {
            rewrite_expr_a(&mut value.node, value.span, ctx)
        }
        A::Stmt::Assign { target, value, .. } => {
            rewrite_expr_a(&mut target.node, target.span, ctx);
            rewrite_expr_a(&mut value.node, value.span, ctx);
        }
        A::Stmt::Expr(e) => rewrite_expr_a(&mut e.node, e.span, ctx),
        A::Stmt::If { cond, then, otherwise } => {
            match cond {
                A::IfCond::Expr(e) => rewrite_expr_a(&mut e.node, e.span, ctx),
                A::IfCond::Let { value, .. } => rewrite_expr_a(&mut value.node, value.span, ctx),
            }
            rewrite_block_a(then, ctx);
            if let Some(A::Else::Block(b)) = otherwise {
                rewrite_block_a(b, ctx);
            }
        }
        A::Stmt::For { iter, body, .. } => {
            rewrite_expr_a(&mut iter.node, iter.span, ctx);
            rewrite_block_a(body, ctx);
        }
        A::Stmt::While { cond, body } | A::Stmt::DoWhile { cond, body } => {
            rewrite_expr_a(&mut cond.node, cond.span, ctx);
            rewrite_block_a(body, ctx);
        }
        A::Stmt::Switch {
            scrutinee,
            cases,
            default,
        } => {
            rewrite_expr_a(&mut scrutinee.node, scrutinee.span, ctx);
            for c in cases {
                if let Some(g) = c.guard.as_mut() {
                    rewrite_expr_a(&mut g.node, g.span, ctx);
                }
                for s in &mut c.body {
                    rewrite_stmt_a(&mut s.node, ctx);
                }
            }
            if let Some(stmts) = default {
                for s in stmts {
                    rewrite_stmt_a(&mut s.node, ctx);
                }
            }
        }
        A::Stmt::Return(e) => {
            if let Some(e) = e {
                rewrite_expr_a(&mut e.node, e.span, ctx);
            }
        }
        A::Stmt::Assert(e) => rewrite_expr_a(&mut e.node, e.span, ctx),
        A::Stmt::Defer(b) | A::Stmt::UnsafeBlock(b) => rewrite_block_a(b, ctx),
        A::Stmt::ArenaBlock { arena, body } => {
            rewrite_expr_a(&mut arena.node, arena.span, ctx);
            rewrite_block_a(body, ctx);
        }
        A::Stmt::Guard { value, otherwise, .. } => {
            rewrite_expr_a(&mut value.node, value.span, ctx);
            rewrite_block_a(otherwise, ctx);
        }
        A::Stmt::Try { body, catch, finally } => {
            rewrite_block_a(body, ctx);
            if let Some((_, b)) = catch {
                rewrite_block_a(b, ctx);
            }
            if let Some(b) = finally {
                rewrite_block_a(b, ctx);
            }
        }
        A::Stmt::Throw(e) => {
            if let Some(e) = e {
                rewrite_expr_a(&mut e.node, e.span, ctx);
            }
        }
        A::Stmt::Slot { body, .. } => rewrite_block_a(body, ctx),
        A::Stmt::Spread { value, .. } => rewrite_expr_a(&mut value.node, value.span, ctx),
        A::Stmt::Break | A::Stmt::Continue | A::Stmt::Fallthrough | A::Stmt::Pass | A::Stmt::Empty => {}
    }
}

fn call_macro_expr(name: &str, args: &[A::Spanned<A::Expr>], span: Span) -> A::Expr {
    A::Expr::Call {
        callee: Box::new(A::sp(A::Expr::Ident(name.into()), span)),
        type_args: Vec::new(),
        args: vec![A::CallArg {
            name: None,
            value: A::sp(array_of(args.to_vec()), span),
        }],
        trailing: None,
    }
}

fn rewrite_expr_a(expr: &mut A::Expr, span: Span, ctx: &mut PassCtx) {
    if ctx.capped {
        return;
    }
    if ctx.check_calls
        && !(span.start == 0 && span.end == 0)
        && let A::Expr::Call { callee, .. } = expr
        && let A::Expr::Ident(name) = &callee.node
        && let Some(kind) = ctx.fns.get(&**name)
        && kind.is_macro
    {
        let short = name.rsplit('.').next().unwrap_or(name);
        ctx.diags.push(
            Diagnostic::new(
                Code::E108,
                format!("`{short}` is a call macro; call it with `!`"),
            )
            .with_span(span)
            .with_hint(format!(
                "write `{short}!(...)`; macro function defined at {}..{}",
                kind.def_span.start, kind.def_span.end
            )),
        );
        return;
    }
    recurse_expr_a(expr, ctx);
    if ctx.capped {
        return;
    }
    let A::Expr::Macro { name, args, .. } = expr else {
        return;
    };
    if is_syntax_macro(name) {
        let name = name.clone();
        let args = args.clone();
        match expand_builtin_a(&name, &args, span, ctx.opts) {
            Ok(Some(new_expr)) => {
                ctx.add_nodes(crate::semantic_tokens::expr_node_count(&new_expr), span);
                *expr = new_expr;
                ctx.changed = true;
            }
            Ok(None) => {}
            Err(d) => ctx.diags.push(d),
        }
        return;
    }
    let resolved = ctx
        .fns
        .get_key_value(&**name)
        .or_else(|| {
            ctx.shorts
                .get(&**name)
                .and_then(|full| ctx.fns.get_key_value(full.as_str()))
        });
    let Some((full, kind)) = resolved else {
        return;
    };
    let full = full.clone();
    let kind = *kind;
    if kind.is_macro {
        let new_expr = call_macro_expr(&full, args, span);
        ctx.add_nodes(crate::semantic_tokens::expr_node_count(&new_expr), span);
        *expr = new_expr;
        ctx.changed = true;
    } else {
        let short = full.rsplit('.').next().unwrap_or(&full);
        ctx.diags.push(
            Diagnostic::new(
                Code::E108,
                format!("`{short}` is not a call macro; remove `!`"),
            )
            .with_span(span)
            .with_hint(format!(
                "write `{short}(...)`; defined at {}..{}",
                kind.def_span.start, kind.def_span.end
            )),
        );
    }
}

fn recurse_expr_a(expr: &mut A::Expr, ctx: &mut PassCtx) {
    match expr {
        A::Expr::Bytes(_) => {}
        A::Expr::Array(items) => {
            for i in items {
                rewrite_expr_a(&mut i.expr.node, i.expr.span, ctx);
            }
        }
        A::Expr::Call { callee, args, trailing, .. } => {
            rewrite_expr_a(&mut callee.node, callee.span, ctx);
            for a in args {
                rewrite_expr_a(&mut a.value.node, a.value.span, ctx);
            }
            if let Some(b) = trailing {
                rewrite_block_a(b, ctx);
            }
        }
        A::Expr::Binary { lhs, rhs, .. } => {
            rewrite_expr_a(&mut lhs.node, lhs.span, ctx);
            rewrite_expr_a(&mut rhs.node, rhs.span, ctx);
        }
        A::Expr::Unary { rhs, .. } => rewrite_expr_a(&mut rhs.node, rhs.span, ctx),
        A::Expr::Postfix { expr: e, .. } => rewrite_expr_a(&mut e.node, e.span, ctx),
        A::Expr::Ternary { cond, then, otherwise } => {
            rewrite_expr_a(&mut cond.node, cond.span, ctx);
            rewrite_expr_a(&mut then.node, then.span, ctx);
            rewrite_expr_a(&mut otherwise.node, otherwise.span, ctx);
        }
        A::Expr::Range { lo, hi, .. } => {
            rewrite_expr_a(&mut lo.node, lo.span, ctx);
            rewrite_expr_a(&mut hi.node, hi.span, ctx);
        }
        A::Expr::Index { base, index } => {
            rewrite_expr_a(&mut base.node, base.span, ctx);
            rewrite_expr_a(&mut index.node, index.span, ctx);
        }
        A::Expr::Member { base, .. } => rewrite_expr_a(&mut base.node, base.span, ctx),
        A::Expr::Cast { expr: e, .. } | A::Expr::Is { base: e, .. } => {
            rewrite_expr_a(&mut e.node, e.span, ctx)
        }
        A::Expr::New { args, .. } => {
            for a in args {
                rewrite_expr_a(&mut a.value.node, a.value.span, ctx);
            }
        }
        A::Expr::Macro { args, .. } => {
            for a in args {
                rewrite_expr_a(&mut a.node, a.span, ctx);
            }
        }
        A::Expr::Closure { body, .. } => match body {
            A::FnBody::Block(b) => rewrite_block_a(b, ctx),
            A::FnBody::Expr(e) => rewrite_expr_a(&mut e.node, e.span, ctx),
        },
        A::Expr::Interp(parts) => {
            for p in parts {
                if let A::InterpPart::Expr(e) = p {
                    rewrite_expr_a(&mut e.node, e.span, ctx);
                }
            }
        }
        A::Expr::Record(fields) => {
            for f in fields {
                let v = f.value_mut();
                rewrite_expr_a(&mut v.node, v.span, ctx);
            }
        }
        A::Expr::MapLiteral(entries) => {
            for e in entries {
                let v = e.value_mut();
                rewrite_expr_a(&mut v.node, v.span, ctx);
            }
        }
        A::Expr::Tuple(items) => {
            for i in items {
                rewrite_expr_a(&mut i.node, i.span, ctx);
            }
        }
        A::Expr::TupleGet { base, .. } => rewrite_expr_a(&mut base.node, base.span, ctx),
        A::Expr::Switch { scrutinee, cases, default } => {
            rewrite_expr_a(&mut scrutinee.node, scrutinee.span, ctx);
            for c in cases {
                if let Some(g) = c.guard.as_mut() {
                    rewrite_expr_a(&mut g.node, g.span, ctx);
                }
                match &mut c.body {
                    A::SwitchExprBody::Expr(e) => rewrite_expr_a(&mut e.node, e.span, ctx),
                    A::SwitchExprBody::Block(b) => rewrite_block_a(b, ctx),
                }
            }
            if let Some(d) = default {
                match d {
                    A::SwitchExprBody::Expr(e) => rewrite_expr_a(&mut e.node, e.span, ctx),
                    A::SwitchExprBody::Block(b) => rewrite_block_a(b, ctx),
                }
            }
        }
        A::Expr::Coalesce { lhs, rhs } => {
            rewrite_expr_a(&mut lhs.node, lhs.span, ctx);
            rewrite_expr_a(&mut rhs.node, rhs.span, ctx);
        }
        A::Expr::OptChain { base, .. } => {
            rewrite_expr_a(&mut base.node, base.span, ctx);
        }
        A::Expr::OptCall { base, args, .. } => {
            rewrite_expr_a(&mut base.node, base.span, ctx);
            for a in args {
                rewrite_expr_a(&mut a.value.node, a.value.span, ctx);
            }
        }
        A::Expr::Markup(m) => {
            for attr in m.attrs.iter_mut() {
                if let Some(v) = &mut attr.value {
                    rewrite_expr_a(&mut v.node, v.span, ctx);
                }
            }
            for child in m.children.iter_mut() {
                match child {
                    A::MarkupChild::Expr(x) | A::MarkupChild::Element(x) => {
                        rewrite_expr_a(&mut x.node, x.span, ctx)
                    }
                    A::MarkupChild::Text { .. } => {}
                }
            }
        }
        A::Expr::Await(e) | A::Expr::Propagate(e) => rewrite_expr_a(&mut e.node, e.span, ctx),
        A::Expr::UnsafeBlock(b) => rewrite_block_a(b, ctx),
        _ => {}
    }
}

fn array_of(items: Vec<A::Spanned<A::Expr>>) -> A::Expr {
    A::Expr::Array(
        items
            .into_iter()
            .map(|e| A::ArrayElem { spread: false, expr: e })
            .collect(),
    )
}

fn expand_builtin_a(
    name: &str,
    args: &[A::Spanned<A::Expr>],
    use_span: Span,
    opts: &mut MacroOptions,
) -> Result<Option<A::Expr>, Diagnostic> {
    match name {
        "vec" => {
            let key = opts.cache_key(name, &macro_key_args(args), &[]);
            if let Some(hit) = opts.cache_get(&key).cloned() {
                let _ = hit.span;
                return Ok(Some(hit.expr));
            }
            let expanded = array_of(args.to_vec());
            opts.cache_insert(
                key,
                CachedExpansion { expr: expanded.clone(), span: use_span },
            );
            Ok(Some(expanded))
        }
        "EmbedBytes" | "EmbedString" => {
            if args.len() != 1 {
                return Err(Diagnostic::new(
                    Code::E122,
                    format!("`{name}!` takes exactly one path literal"),
                )
                .with_span(use_span)
                .with_hint(format!("example: {name}!(\"assets/icon.bin\")")));
            }
            let path_text = match as_str_lit(&args[0].node) {
                Some(s) => s,
                None => {
                    return Err(Diagnostic::new(
                        Code::E122,
                        format!("`{name}!` path must be a string literal"),
                    )
                    .with_span(args[0].span)
                    .with_hint("file contents enter only through a literal path"));
                }
            };
            let rel = std::path::Path::new(&path_text);
            if rel.is_absolute() {
                return Err(Diagnostic::new(
                    Code::E122,
                    format!("`{name}!` rejects absolute paths"),
                )
                .with_span(args[0].span)
                .with_hint("use a crate-relative path"));
            }
            if path_text.contains("..") {
                return Err(Diagnostic::new(
                    Code::E122,
                    format!("`{name}!` rejects parent escapes"),
                )
                .with_span(args[0].span)
                .with_hint("keep embedded files inside the crate directory"));
            }
            let joined = opts.base_dir.join(rel);
            let bytes = std::fs::read(&joined).map_err(|_| {
                Diagnostic::new(
                    Code::E122,
                    format!("`{name}!` cannot read `{path_text}`"),
                )
                .with_span(args[0].span)
                .with_hint("the file must exist at build time")
            })?;
            let file_hash = content_hash(&bytes);
            let key = opts.cache_key(name, &macro_key_args(args), &[file_hash]);
            if let Some(hit) = opts.cache_get(&key).cloned() {
                return Ok(Some(hit.expr));
            }
            let expanded = if name == "EmbedString" {
                let text = String::from_utf8(bytes).map_err(|_| {
                    Diagnostic::new(
                        Code::E122,
                        format!("`EmbedString!` file `{path_text}` is not valid UTF-8"),
                    )
                    .with_span(args[0].span)
                    .with_hint("EmbedString! embeds text; use EmbedBytes! for binary files")
                })?;
                str_lit(&text, use_span).node
            } else {
                A::Expr::Bytes(bytes)
            };
            opts.cache_insert(
                key,
                CachedExpansion { expr: expanded.clone(), span: use_span },
            );
            Ok(Some(expanded))
        }
        _ => Ok(None),
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum ConstVal {
    Int(i64),
    Float(f64),
    Bool(bool),
    Str(String),
}

impl ConstVal {
    pub fn to_expr(&self, span: Span) -> A::Expr {
        match self {
            ConstVal::Int(v) => A::Expr::Int(*v),
            ConstVal::Float(v) => A::Expr::Float(*v),
            ConstVal::Bool(v) => A::Expr::Bool(*v),
            ConstVal::Str(s) => str_lit(s, span).node,
        }
    }

    pub fn to_comptime(&self) -> ComptimeValue {
        match self {
            ConstVal::Int(v) => ComptimeValue::Int(*v),
            ConstVal::Float(v) => ComptimeValue::Float(*v),
            ConstVal::Bool(v) => ComptimeValue::Bool(*v),
            ConstVal::Str(s) => ComptimeValue::Str(s.clone()),
        }
    }

    pub fn truthy(&self) -> Option<bool> {
        match self {
            ConstVal::Bool(b) => Some(*b),
            ConstVal::Int(i) => Some(*i != 0),
            ConstVal::Float(f) => Some(*f != 0.0),
            ConstVal::Str(s) => Some(!s.is_empty()),
        }
    }
}

pub fn eval_const(expr: &A::Expr) -> Result<ConstVal, ()> {
    match expr {
        A::Expr::Bool(b) => Ok(ConstVal::Bool(*b)),
        A::Expr::Int(i) => Ok(ConstVal::Int(*i)),
        A::Expr::UInt(_) => Err(()),
        A::Expr::Float(f) => Ok(ConstVal::Float(*f)),
        e if as_str_lit(e).is_some() => Ok(ConstVal::Str(as_str_lit(e).unwrap_or_default())),
        A::Expr::Unary { op, rhs } => {
            let v = eval_const(&rhs.node)?;
            match (op, v) {
                (A::UnOp::Neg, ConstVal::Int(i)) => Ok(ConstVal::Int(i.wrapping_neg())),
                (A::UnOp::Neg, ConstVal::Float(f)) => Ok(ConstVal::Float(-f)),
                (A::UnOp::Not, ConstVal::Bool(b)) => Ok(ConstVal::Bool(!b)),
                _ => Err(()),
            }
        }
        A::Expr::Binary { op, lhs, rhs } => {
            let l = eval_const(&lhs.node)?;
            let r = eval_const(&rhs.node)?;
            eval_binary(*op, l, r)
        }
        _ => Err(()),
    }
}

fn eval_binary(op: A::BinOp, l: ConstVal, r: ConstVal) -> Result<ConstVal, ()> {
    match (op, l, r) {
        (A::BinOp::Add, ConstVal::Int(a), ConstVal::Int(b)) => Ok(ConstVal::Int(a.wrapping_add(b))),
        (A::BinOp::Sub, ConstVal::Int(a), ConstVal::Int(b)) => Ok(ConstVal::Int(a.wrapping_sub(b))),
        (A::BinOp::Mul, ConstVal::Int(a), ConstVal::Int(b)) => Ok(ConstVal::Int(a.wrapping_mul(b))),
        (A::BinOp::Div, ConstVal::Int(a), ConstVal::Int(b)) => {
            if b == 0 {
                return Err(());
            }
            Ok(ConstVal::Int(a.wrapping_div(b)))
        }
        (A::BinOp::Mod, ConstVal::Int(a), ConstVal::Int(b)) => {
            if b == 0 {
                return Err(());
            }
            Ok(ConstVal::Int(a.wrapping_rem(b)))
        }
        (A::BinOp::Add, ConstVal::Float(a), ConstVal::Float(b)) => Ok(ConstVal::Float(a + b)),
        (A::BinOp::Sub, ConstVal::Float(a), ConstVal::Float(b)) => Ok(ConstVal::Float(a - b)),
        (A::BinOp::Mul, ConstVal::Float(a), ConstVal::Float(b)) => Ok(ConstVal::Float(a * b)),
        (A::BinOp::Div, ConstVal::Float(a), ConstVal::Float(b)) => Ok(ConstVal::Float(a / b)),
        (A::BinOp::Add, ConstVal::Str(a), ConstVal::Str(b)) => Ok(ConstVal::Str(a + &b)),
        (A::BinOp::Eq, a, b) => Ok(ConstVal::Bool(a == b)),
        (A::BinOp::NotEq, a, b) => Ok(ConstVal::Bool(a != b)),
        (A::BinOp::Lt, ConstVal::Int(a), ConstVal::Int(b)) => Ok(ConstVal::Bool(a < b)),
        (A::BinOp::LtEq, ConstVal::Int(a), ConstVal::Int(b)) => Ok(ConstVal::Bool(a <= b)),
        (A::BinOp::Gt, ConstVal::Int(a), ConstVal::Int(b)) => Ok(ConstVal::Bool(a > b)),
        (A::BinOp::GtEq, ConstVal::Int(a), ConstVal::Int(b)) => Ok(ConstVal::Bool(a >= b)),
        (A::BinOp::Lt, ConstVal::Float(a), ConstVal::Float(b)) => Ok(ConstVal::Bool(a < b)),
        (A::BinOp::LtEq, ConstVal::Float(a), ConstVal::Float(b)) => Ok(ConstVal::Bool(a <= b)),
        (A::BinOp::Gt, ConstVal::Float(a), ConstVal::Float(b)) => Ok(ConstVal::Bool(a > b)),
        (A::BinOp::GtEq, ConstVal::Float(a), ConstVal::Float(b)) => Ok(ConstVal::Bool(a >= b)),
        (A::BinOp::And, ConstVal::Bool(a), ConstVal::Bool(b)) => Ok(ConstVal::Bool(a && b)),
        (A::BinOp::Or, ConstVal::Bool(a), ConstVal::Bool(b)) => Ok(ConstVal::Bool(a || b)),
        _ => Err(()),
    }
}

fn type_to_string(ty: &A::Type) -> String {
    let mut out = ty.path.join(".");
    if !ty.args.is_empty() {
        let inner: Vec<String> = ty.args.iter().map(type_to_string).collect();
        out.push('<');
        out.push_str(&inner.join(", "));
        out.push('>');
    }
    if ty.nullable {
        out.push('?');
    }
    out
}

struct TypeShape {
    name: Arc<str>,
    fields: Vec<(Arc<str>, String, Span)>,
}

fn shape_of(decl: &A::Decl) -> Option<TypeShape> {
    match decl {
        A::Decl::Struct { name, members, .. } => {
            let mut fields = Vec::new();
            for m in members {
                if let A::ClassMember::Field(f) = &m.node {
                    let ty = f.ty.as_ref().map(type_to_string).unwrap_or_else(|| "Any".to_string());
                    fields.push((f.name.clone(), ty, m.span));
                }
            }
            Some(TypeShape { name: name.clone(), fields })
        }
        A::Decl::Class { name, members, .. } => {
            let mut fields = Vec::new();
            for m in members {
                if let A::ClassMember::Field(f) = &m.node {
                    let ty = f.ty.as_ref().map(type_to_string).unwrap_or_else(|| "Any".to_string());
                    fields.push((f.name.clone(), ty, m.span));
                }
            }
            Some(TypeShape { name: name.clone(), fields })
        }
        _ => None,
    }
}

fn member_names(decl: &A::Decl) -> Vec<(String, Span)> {
    match decl {
        A::Decl::Class { members, .. } | A::Decl::Struct { members, .. } => members
            .iter()
            .filter_map(|m| match &m.node {
                A::ClassMember::Field(f) => Some((f.name.to_string(), m.span)),
                A::ClassMember::Method(f) => Some((f.name.to_string(), m.span)),
                A::ClassMember::Init { .. } => Some(("init".to_string(), m.span)),
                A::ClassMember::Deinit(_) => Some(("deinit".to_string(), m.span)),
                A::ClassMember::OnReload { .. } => Some(("onReload".to_string(), m.span)),
            })
            .collect(),
        _ => Vec::new(),
    }
}

fn derive_names(attr: &A::Attr) -> Vec<(String, Span)> {
    attr.args
        .iter()
        .filter_map(|a| match &a.node {
            A::Expr::Ident(n) => Some((n.to_string(), a.span)),
            _ => None,
        })
        .collect()
}

fn debug_method(shape: &TypeShape, use_span: Span) -> A::FnDecl {
    let mut parts: Vec<A::InterpPart> = Vec::new();
    parts.push(A::InterpPart::Text(format!("{}(", shape.name)));
    for (i, (fname, _, _)) in shape.fields.iter().enumerate() {
        if i > 0 {
            parts.push(A::InterpPart::Text(", ".to_string()));
        }
        parts.push(A::InterpPart::Text(format!("{fname}=")));
        parts.push(A::InterpPart::Expr(A::sp(
            A::Expr::Member {
                base: Box::new(A::sp(A::Expr::This, use_span)),
                field: fname.clone(),
            },
            use_span,
        )));
    }
    parts.push(A::InterpPart::Text(")".to_string()));
    A::FnDecl {
        access: A::Access::Internal,
        name: "debug".into(),
        type_params: Vec::new(),
        params: Vec::new(),
        ret: Some(A::Type::named("String")),
        throws: false,
        is_unsafe: false,
        is_async: false,
        is_static: false,
        is_test: false,
        is_bench: false,
        is_macro: false,
        body: A::FnBody::Block(A::Block {
            attrs: Vec::new(),
            stmts: vec![A::sp(
                A::Stmt::Return(Some(A::sp(A::Expr::Interp(parts), use_span))),
                use_span,
            )],
        }),
        attrs: Vec::new(),
        docs: A::empty_docs(),
    }
}

fn call_arg(value: A::Spanned<A::Expr>) -> A::CallArg {
    A::CallArg { name: None, value }
}

fn this_field_exprs(shape: &TypeShape, use_span: Span) -> Vec<A::Spanned<A::Expr>> {
    shape
        .fields
        .iter()
        .map(|(fname, _, _)| {
            A::sp(
                A::Expr::Member {
                    base: Box::new(A::sp(A::Expr::This, use_span)),
                    field: fname.clone(),
                },
                use_span,
            )
        })
        .collect()
}

fn clone_method(shape: &TypeShape, use_span: Span, is_class: bool) -> A::FnDecl {
    let field_exprs = this_field_exprs(shape, use_span);
    let ctor = if is_class {
        A::Expr::New {
            target: shape.name.clone(),
            type_args: Vec::new(),
            args: field_exprs.into_iter().map(call_arg).collect(),
        }
    } else {
        A::Expr::Call {
            callee: Box::new(A::sp(A::Expr::Ident(shape.name.clone()), use_span)),
            type_args: Vec::new(),
            args: field_exprs.into_iter().map(call_arg).collect(),
            trailing: None,
        }
    };
    A::FnDecl {
        access: A::Access::Internal,
        name: "clone".into(),
        type_params: Vec::new(),
        params: Vec::new(),
        ret: Some(A::Type::named(&shape.name)),
        throws: false,
        is_unsafe: false,
        is_async: false,
        is_static: false,
        is_test: false,
        is_bench: false,
        is_macro: false,
        body: A::FnBody::Block(A::Block {
            attrs: Vec::new(),
            stmts: vec![A::sp(
                A::Stmt::Return(Some(A::sp(ctor, use_span))),
                use_span,
            )],
        }),
        attrs: Vec::new(),
        docs: A::empty_docs(),
    }
}

fn retag_expr(expr: &mut A::Expr, span: Span) {
    match expr {
        A::Expr::Bytes(_) => {}
        A::Expr::Array(items) => {
            for i in items {
                i.expr.span = span;
                retag_expr(&mut i.expr.node, span);
            }
        }
        A::Expr::Call { callee, args, trailing, .. } => {
            callee.span = span;
            retag_expr(&mut callee.node, span);
            for a in args {
                a.value.span = span;
                retag_expr(&mut a.value.node, span);
            }
            if let Some(b) = trailing {
                retag_block(b, span);
            }
        }
        A::Expr::Binary { lhs, rhs, .. } => {
            lhs.span = span;
            rhs.span = span;
            retag_expr(&mut lhs.node, span);
            retag_expr(&mut rhs.node, span);
        }
        A::Expr::Unary { rhs, .. } => {
            rhs.span = span;
            retag_expr(&mut rhs.node, span);
        }
        A::Expr::Member { base, .. } => {
            base.span = span;
            retag_expr(&mut base.node, span);
        }
        A::Expr::Interp(parts) => {
            for p in parts {
                if let A::InterpPart::Expr(e) = p {
                    e.span = span;
                    retag_expr(&mut e.node, span);
                }
            }
        }
        A::Expr::Closure { params, body, .. } => {
            for p in params {
                p.span = span;
            }
            match body {
                A::FnBody::Block(b) => retag_block(b, span),
                A::FnBody::Expr(e) => {
                    e.span = span;
                    retag_expr(&mut e.node, span);
                }
            }
        }
        _ => {}
    }
}

fn retag_block(block: &mut A::Block, span: Span) {
    for s in &mut block.stmts {
        s.span = span;
        retag_stmt(&mut s.node, span);
    }
}

fn retag_stmt(stmt: &mut A::Stmt, span: Span) {
    match stmt {
        A::Stmt::Var { value, .. } => {
            value.span = span;
            retag_expr(&mut value.node, span);
        }
        A::Stmt::Expr(e) | A::Stmt::Assert(e) => {
            e.span = span;
            retag_expr(&mut e.node, span);
        }
        A::Stmt::Return(e) => {
            if let Some(e) = e {
                e.span = span;
                retag_expr(&mut e.node, span);
            }
        }
        A::Stmt::If { then, otherwise, .. } => {
            retag_block(then, span);
            if let Some(A::Else::Block(b)) = otherwise {
                retag_block(b, span);
            }
        }
        _ => {}
    }
}

fn retag_fn(f: &mut A::FnDecl, span: Span) {
    for p in &mut f.params {
        p.span = span;
    }
    match &mut f.body {
        A::FnBody::Block(b) => retag_block(b, span),
        A::FnBody::Expr(e) => {
            e.span = span;
            retag_expr(&mut e.node, span);
        }
    }
}

struct Gensym {
    counter: u64,
}

impl Gensym {
    fn fresh(&mut self, name: &str) -> Arc<str> {
        self.counter += 1;
        format!("__m{}_{}", self.counter, name).into()
    }
}

fn hygienize_fn(f: &mut A::FnDecl, gensym: &mut Gensym) {
    let mut scopes: Vec<Vec<(Arc<str>, Arc<str>)>> = vec![Vec::new()];
    for p in &mut f.params {
        let fresh = gensym.fresh(&p.name);
        scopes[0].push((p.name.clone(), fresh.clone()));
        p.name = fresh;
    }
    match &mut f.body {
        A::FnBody::Block(b) => hygienize_block(b, &mut scopes, gensym),
        A::FnBody::Expr(e) => hygienize_expr(&mut e.node, &mut scopes, gensym),
    }
}

fn lookup(scopes: &[Vec<(Arc<str>, Arc<str>)>], name: &str) -> Option<Arc<str>> {
    for scope in scopes.iter().rev() {
        for (old, new) in scope.iter().rev() {
            if &**old == name {
                return Some(new.clone());
            }
        }
    }
    None
}

fn hygienize_block(
    block: &mut A::Block,
    scopes: &mut Vec<Vec<(Arc<str>, Arc<str>)>>,
    gensym: &mut Gensym,
) {
    scopes.push(Vec::new());
    for s in &mut block.stmts {
        hygienize_stmt(&mut s.node, scopes, gensym);
    }
    scopes.pop();
}

fn hygienize_stmt(
    stmt: &mut A::Stmt,
    scopes: &mut Vec<Vec<(Arc<str>, Arc<str>)>>,
    gensym: &mut Gensym,
) {
    match stmt {
        A::Stmt::Var { name, value, .. } => {
            hygienize_expr(&mut value.node, scopes, gensym);
            let fresh = gensym.fresh(name);
            if let Some(top) = scopes.last_mut() {
                top.push((name.clone(), fresh.clone()));
            }
            *name = fresh;
        }
        A::Stmt::Expr(e) => hygienize_expr(&mut e.node, scopes, gensym),
        A::Stmt::Return(e) => {
            if let Some(e) = e {
                hygienize_expr(&mut e.node, scopes, gensym);
            }
        }
        A::Stmt::If { cond, then, otherwise } => {
            match cond {
                A::IfCond::Expr(e) => hygienize_expr(&mut e.node, scopes, gensym),
                A::IfCond::Let { name, value } => {
                    hygienize_expr(&mut value.node, scopes, gensym);
                    let fresh = gensym.fresh(name);
                    scopes.push(vec![(name.clone(), fresh.clone())]);
                    *name = fresh;
                    hygienize_block(then, scopes, gensym);
                    scopes.pop();
                    if let Some(A::Else::Block(b)) = otherwise {
                        hygienize_block(b, scopes, gensym);
                    }
                    return;
                }
            }
            hygienize_block(then, scopes, gensym);
            if let Some(A::Else::Block(b)) = otherwise {
                hygienize_block(b, scopes, gensym);
            }
        }
        A::Stmt::For { binding, iter, body } => {
            hygienize_expr(&mut iter.node, scopes, gensym);
            let rename = |names: &mut Vec<Arc<str>>, gensym: &mut Gensym| {
                let fresh: Vec<Arc<str>> = names.iter().map(|n| gensym.fresh(n)).collect();
                let pairs: Vec<(Arc<str>, Arc<str>)> =
                    names.iter().cloned().zip(fresh.clone()).collect();
                *names = fresh;
                pairs
            };
            let pairs = match binding {
                A::ForBinding::One(n) => {
                    let mut v = vec![n.clone()];
                    let p = rename(&mut v, gensym);
                    *n = v.pop().unwrap_or_else(|| Arc::from(""));
                    p
                }
                A::ForBinding::Many(v) => rename(v, gensym),
            };
            scopes.push(pairs);
            hygienize_block(body, scopes, gensym);
            scopes.pop();
        }
        _ => {}
    }
}

fn hygienize_expr(
    expr: &mut A::Expr,
    scopes: &mut Vec<Vec<(Arc<str>, Arc<str>)>>,
    gensym: &mut Gensym,
) {
    match expr {
        A::Expr::Ident(n) => {
            if let Some(fresh) = lookup(scopes, n) {
                *n = fresh;
            }
        }
        A::Expr::Bytes(_) => {}
        A::Expr::Array(items) => {
            for i in items {
                hygienize_expr(&mut i.expr.node, scopes, gensym);
            }
        }
        A::Expr::Call { callee, args, .. } => {
            hygienize_expr(&mut callee.node, scopes, gensym);
            for a in args {
                hygienize_expr(&mut a.value.node, scopes, gensym);
            }
        }
        A::Expr::Binary { lhs, rhs, .. } => {
            hygienize_expr(&mut lhs.node, scopes, gensym);
            hygienize_expr(&mut rhs.node, scopes, gensym);
        }
        A::Expr::Member { base, .. } => hygienize_expr(&mut base.node, scopes, gensym),
        A::Expr::Closure { params, body, .. } => {
            let mut pairs = Vec::new();
            for p in params.iter_mut() {
                let fresh = gensym.fresh(&p.name);
                pairs.push((p.name.clone(), fresh.clone()));
                p.name = fresh;
            }
            scopes.push(pairs);
            match body {
                A::FnBody::Block(b) => hygienize_block(b, scopes, gensym),
                A::FnBody::Expr(e) => hygienize_expr(&mut e.node, scopes, gensym),
            }
            scopes.pop();
        }
        _ => {}
    }
}

fn check_member_attrs(members: &[A::Spanned<A::ClassMember>], diags: &mut Vec<Diagnostic>) {
    for member in members {
        match &member.node {
            A::ClassMember::Field(field) => check_attrs_closed("field", &field.attrs, diags),
            A::ClassMember::Method(method) => check_attrs_closed("method", &method.attrs, diags),
            _ => {}
        }
    }
}

fn check_attrs_closed(decl_kind: &str, attrs: &[A::Attr], diags: &mut Vec<Diagnostic>) {
    for a in attrs {
        if a.inner {
            continue;
        }
        if !KNOWN_ATTRS.contains(&&*a.name) {
            diags.push(
                Diagnostic::new(
                    Code::E108,
                    format!("unknown attribute `#[{}]` on {decl_kind}", a.name),
                )
                .with_span(a.span)
                .with_hint("the attribute namespace is closed; user extensions use #[Derive(Name)]"),
            );
        }
    }
}

fn strip_consumed_derives(node: &mut A::Decl, consumed: &[String]) {
    if consumed.is_empty() {
        return;
    }
    let attrs: Option<&mut Vec<A::Attr>> = match node {
        A::Decl::Class { attrs, .. }
        | A::Decl::Struct { attrs, .. }
        | A::Decl::Record { attrs, .. }
        | A::Decl::Enum { attrs, .. } => Some(attrs),
        _ => None,
    };
    if let Some(attrs) = attrs {
        for a in attrs.iter_mut() {
            if &*a.name != "Derive" {
                continue;
            }
            a.args.retain(|x| match &x.node {
                A::Expr::Ident(n) => !consumed.iter().any(|c| c.as_str() == &**n),
                _ => true,
            });
        }
        attrs.retain(|a| &*a.name != "Derive" || !a.args.is_empty());
    }
}

pub fn expand_comptime(
    module: &mut A::Module,
    opts: &mut MacroOptions,
    runner: Option<&dyn ComptimeRunner>,
) -> Vec<Diagnostic> {
    if let Some(dir) = opts.dump_dir.clone() {
        let _ = std::fs::create_dir_all(&dir);
        let _ = std::fs::write(dir.join("comptime.before"), format!("{module:#?}"));
    }
    let mut diags = Vec::new();
    let mut comptime_fns: BTreeMap<String, Span> = BTreeMap::new();
    let mut short_counts: BTreeMap<String, usize> = BTreeMap::new();
    for decl in module.decls.iter() {
        if let A::Decl::Fn(f) = &decl.node {
            if f.attrs.iter().any(|a| &*a.name == "CompTime") {
                comptime_fns.insert(f.name.to_string(), decl.span);
                if let Some(short) = f.name.rsplit('.').next() {
                    *short_counts.entry(short.to_string()).or_insert(0) += 1;
                }
            }
        }
    }
    for (full, span) in comptime_fns.clone() {
        if let Some(short) = full.rsplit('.').next() {
            if short != full && short_counts.get(short) == Some(&1) {
                comptime_fns.entry(short.to_string()).or_insert(span);
            }
        }
    }
    for decl in module.decls.iter() {
        match &decl.node {
            A::Decl::Class { attrs, members, .. } => {
                check_attrs_closed("class", attrs, &mut diags);
                check_member_attrs(members, &mut diags);
            }
            A::Decl::Struct { attrs, members, .. } => {
                check_attrs_closed("struct", attrs, &mut diags);
                check_member_attrs(members, &mut diags);
            }
            A::Decl::Record { attrs, .. } => check_attrs_closed("record", attrs, &mut diags),
            A::Decl::Enum { attrs, .. } => check_attrs_closed("enum", attrs, &mut diags),
            A::Decl::Fn(f) => check_attrs_closed("fn", &f.attrs, &mut diags),
            _ => {}
        }
    }
    if diags.iter().any(|d| !d.code.is_warning()) {
        return diags;
    }
    let mut gensym = Gensym { counter: 0 };
    for iter in 0..ITER_CAP {
        let mut changed = false;
        for idx in 0..module.decls.len() {
            let derives: Vec<(String, Span)> = match &module.decls[idx].node {
                A::Decl::Class { attrs, .. }
                | A::Decl::Struct { attrs, .. }
                | A::Decl::Record { attrs, .. }
                | A::Decl::Enum { attrs, .. } => attrs
                    .iter()
                    .filter(|a| &*a.name == "Derive")
                    .flat_map(derive_names)
                    .collect(),
                _ => Vec::new(),
            };
            if derives.is_empty() {
                continue;
            }
            let mut consumed: Vec<String> = Vec::new();
            for (dname, dspan) in derives {
                if dname == "Clone" || dname == "Debug" {
                    let shape = shape_of(&module.decls[idx].node);
                    match apply_builtin_derive(
                        &mut module.decl_at_mut(idx).node,
                        &dname,
                        shape.as_ref(),
                        dspan,
                        &mut gensym,
                    ) {
                        Ok(did) => {
                            changed = changed || did;
                            if did {
                                consumed.push(dname.clone());
                            }
                        }
                        Err(d) => diags.push(d),
                    }
                    continue;
                }
                if dname == "Serde" {
                    diags.push(
                        Diagnostic::new(
                            Code::E108,
                            "`#[Derive(Serde)]` is out of scope for v1; derive Clone or Debug, or a #[CompTime] fn",
                        )
                        .with_span(dspan)
                        .with_hint("Serde is deferred past v1"),
                    );
                    continue;
                }
                let shape = shape_of(&module.decls[idx].node);
                let Some(shape) = shape.as_ref() else {
                    diags.push(
                        Diagnostic::new(
                            Code::E108,
                            format!("`#[Derive({dname})]` needs a struct, class, or record"),
                        )
                        .with_span(dspan),
                    );
                    continue;
                };
                let Some(cspan) = comptime_fns.get(&dname).cloned() else {
                    diags.push(
                        Diagnostic::new(
                            Code::E108,
                            format!("`#[Derive({dname})]` resolves to no #[CompTime] fn (crate-local only in v1)"),
                        )
                        .with_span(dspan)
                        .with_hint("define a crate-local #[CompTime] fn with that name"),
                    );
                    continue;
                };
                let Some(r) = runner else {
                    continue;
                };
                match apply_user_derive(
                    &mut module.decl_at_mut(idx).node,
                    shape,
                    &dname,
                    cspan,
                    dspan,
                    r,
                    &mut gensym,
                    opts,
                ) {
                    Ok(did) => {
                        changed = changed || did;
                        if did {
                            consumed.push(dname.clone());
                        }
                    }
                    Err(d) => diags.push(d),
                }
            }
            if !consumed.is_empty() {
                strip_consumed_derives(&mut module.decl_at_mut(idx).node, &consumed);
            }
        }
        if !changed {
            let _ = iter;
            break;
        }
        if iter + 1 >= ITER_CAP {
            diags.push(
                Diagnostic::new(
                    Code::E120,
                    format!("derive expansion did not settle after {ITER_CAP} iterations"),
                )
                .with_hint("a derive is emitting derives that expand forever"),
            );
        }
    }
    fn expr_hit_b(e: &A::Spanned<A::Expr>) -> bool {
        if let A::Expr::Macro { name, .. } = &e.node {
            if &**name == "StaticAssert" || &**name == "CompTime" {
                return true;
            }
        }
        match &e.node {
            A::Expr::Markup(m) => {
                m.attrs.iter().any(|a| a.value.as_ref().is_some_and(|v| expr_hit_b(v)))
                    || m.children.iter().any(|c| match c {
                        A::MarkupChild::Text { .. } => false,
                        A::MarkupChild::Expr(x) => expr_hit_b(x),
                        A::MarkupChild::Element(x) => expr_hit_b(x),
                    })
            }
            A::Expr::Array(items) => items.iter().any(|i| expr_hit_b(&i.expr)),
            A::Expr::Call { callee, args, .. } => {
                expr_hit_b(callee) || args.iter().any(|a| expr_hit_b(&a.value))
            }
            A::Expr::Binary { lhs, rhs, .. } => expr_hit_b(lhs) || expr_hit_b(rhs),
            A::Expr::Macro { args, .. } => args.iter().any(expr_hit_b),
            _ => false,
        }
    }
    fn block_hit_b(b: &A::Block) -> bool {
        b.stmts.iter().any(|s| {
            let static_hit = matches!(&s.node, A::Stmt::Var { is_static: true, value, .. } if expr_hit_b(value));
            static_hit || stmt_hit_b(&s.node)
        })
    }
    fn stmt_hit_b(s: &A::Stmt) -> bool {
        match s {
            A::Stmt::Var { value, .. } => expr_hit_b(value),
            A::Stmt::Expr(x) => expr_hit_b(x),
            A::Stmt::Return(x) => x.as_ref().is_some_and(expr_hit_b),
            A::Stmt::If { cond, then, otherwise } => {
                let c = match cond {
                    A::IfCond::Expr(x) => expr_hit_b(x),
                    A::IfCond::Let { value, .. } => expr_hit_b(value),
                };
                c || block_hit_b(then)
                    || matches!(otherwise, Some(A::Else::Block(b)) if block_hit_b(b))
            }
            A::Stmt::For { iter, body, .. } => expr_hit_b(iter) || block_hit_b(body),
            A::Stmt::While { cond, body } | A::Stmt::DoWhile { cond, body } => {
                expr_hit_b(cond) || block_hit_b(body)
            }
            _ => false,
        }
    }
    fn fn_hit_b(f: &A::FnDecl) -> bool {
        match &f.body {
            A::FnBody::Block(b) => block_hit_b(b),
            A::FnBody::Expr(x) => expr_hit_b(x),
        }
    }
    fn decl_hit_b(d: &A::Decl) -> bool {
        match d {
            A::Decl::Fn(f) => fn_hit_b(f),
            A::Decl::Const { value, .. } => expr_hit_b(value),
            A::Decl::Class { members, .. } | A::Decl::Struct { members, .. } => {
                members.iter().any(|m| match &m.node {
                    A::ClassMember::Field(f) => f.value.as_ref().is_some_and(expr_hit_b),
                    A::ClassMember::Method(f) => fn_hit_b(f),
                    A::ClassMember::Init { body, .. }
                    | A::ClassMember::Deinit(body)
                    | A::ClassMember::OnReload { body, .. } => block_hit_b(body),
                })
            }
            A::Decl::Stmt(s) => stmt_hit_b(&s.node),
            _ => false,
        }
    }
    let mut bctx = PhaseBCtx {
        opts,
        runner,
        comptime_fns: comptime_fns.clone(),
        diags: Vec::new(),
        changed: false,
        node_count: 0,
        capped: false,
    };
    for decl in Arc::make_mut(&mut module.decls).iter_mut() {
        if matches!(
            &decl.node,
            A::Decl::Fn(_)
                | A::Decl::Const { .. }
                | A::Decl::Class { .. }
                | A::Decl::Struct { .. }
                | A::Decl::Stmt(_)
        ) {
            if Arc::strong_count(decl) == 1 || decl_hit_b(&decl.node) {
                let span = decl.span;
                bctx.rewrite_decl(&mut Arc::make_mut(decl).node, span);
            }
        }
        if bctx.capped {
            break;
        }
    }
    diags.append(&mut bctx.diags);
    if let Some(dir) = opts.dump_dir.clone() {
        let _ = std::fs::write(dir.join("comptime.after"), format!("{module:#?}"));
    }
    diags
}

fn apply_builtin_derive(
    node: &mut A::Decl,
    dname: &str,
    shape: Option<&TypeShape>,
    use_span: Span,
    gensym: &mut Gensym,
) -> Result<bool, Diagnostic> {
    let Some(shape) = shape else {
        return Err(Diagnostic::new(
            Code::E108,
            format!("`#[Derive({dname})]` needs a struct or class"),
        )
        .with_span(use_span));
    };
    let existing = member_names(node);
    let is_class = matches!(node, A::Decl::Class { .. });
    let mut method = match dname {
        "Debug" => debug_method(shape, use_span),
        "Clone" => {
            if is_class {
                match class_init_arity(node) {
                    Some(n) if n == shape.fields.len() => {}
                    Some(n) => {
                        return Err(Diagnostic::new(
                            Code::E108,
                            format!(
                                "`#[Derive(Clone)]` needs a positional init matching {} fields, found {n}",
                                shape.fields.len()
                            ),
                        )
                        .with_span(use_span));
                    }
                    None => {
                        return Err(Diagnostic::new(
                            Code::E108,
                            "`#[Derive(Clone)]` needs an explicit init with positional params",
                        )
                        .with_span(use_span));
                    }
                }
            }
            clone_method(shape, use_span, is_class)
        }
        _ => {
            return Err(Diagnostic::new(Code::E108, "unknown builtin derive").with_span(use_span));
        }
    };
    if let Some((_, prev)) = existing.iter().find(|(n, _)| n.as_str() == &*method.name) {
        return Err(Diagnostic::new(
            Code::E121,
            format!(
                "derive would collide with existing member `{}` (derive at {}..{})",
                method.name, use_span.start, use_span.end
            ),
        )
        .with_span(*prev)
        .with_hint("rename the existing member or drop the derive"));
    }
    hygienize_fn(&mut method, gensym);
    match node {
        A::Decl::Class { members, .. } | A::Decl::Struct { members, .. } => {
            members.push(A::sp(A::ClassMember::Method(method), use_span));
            Ok(true)
        }
        _ => Err(Diagnostic::new(
            Code::E108,
            format!("`#[Derive({dname})]` needs a struct or class"),
        )
        .with_span(use_span)),
    }
}

fn class_init_arity(node: &A::Decl) -> Option<usize> {
    match node {
        A::Decl::Class { members, .. } => members.iter().find_map(|m| match &m.node {
            A::ClassMember::Init { params, .. } => Some(params.len()),
            _ => None,
        }),
        _ => None,
    }
}

fn apply_user_derive(
    node: &mut A::Decl,
    shape: &TypeShape,
    dname: &str,
    cspan: Span,
    use_span: Span,
    runner: &dyn ComptimeRunner,
    gensym: &mut Gensym,
    opts: &mut MacroOptions,
) -> Result<bool, Diagnostic> {
    let mut sorted = shape.fields.clone();
    sorted.sort_by(|a, b| a.0.cmp(&b.0).then(a.1.cmp(&b.1)));
    let mut info_items = vec![ComptimeValue::Str(shape.name.to_string())];
    for (fname, fty, _) in &sorted {
        info_items.push(ComptimeValue::Str(format!("{fname}:{fty}")));
    }
    let info_debug = format!("{info_items:?}");
    let key = opts.cache_key(dname, &info_debug, &[]);
    let sources: Vec<String> = if let Some(hit) = opts.methods_get(&key).cloned() {
        hit
    } else {
        let out = runner.call(dname, cspan, vec![ComptimeValue::Array(info_items)], use_span)?;
        let items = match out {
            ComptimeValue::Array(items) => items,
            _ => {
                return Err(Diagnostic::new(
                    Code::E122,
                    format!("derive fn `{dname}` must return an Array of method sources"),
                )
                .with_span(use_span)
                .with_hint(format!("defined at {}..{}", cspan.start, cspan.end)));
            }
        };
        let mut sources = Vec::new();
        for item in items {
            match item {
                ComptimeValue::Str(s) => sources.push(s),
                _ => {
                    return Err(Diagnostic::new(
                        Code::E122,
                        format!("derive fn `{dname}` must return method source strings"),
                    )
                    .with_span(use_span));
                }
            }
        }
        opts.methods_insert(key.clone(), sources.clone());
        sources
    };
    let existing = member_names(node);
    let mut added = false;
    for src in sources {
        let mut m = Parser::parse_module(&src).map_err(|e| {
            Diagnostic::new(
                Code::E122,
                format!("derive fn `{dname}` returned unparseable code: {e}"),
            )
            .with_span(use_span)
            .with_hint(format!("defined at {}..{}", cspan.start, cspan.end))
        })?;
        if m.decls.len() != 1 {
            return Err(Diagnostic::new(
                Code::E122,
                format!("derive fn `{dname}` must return one method per item"),
            )
            .with_span(use_span));
        }
        let first =
            Arc::try_unwrap(m.decls[0].clone()).unwrap_or_else(|a| (*a).clone());
        match first.node {
            A::Decl::Fn(mut f) => {
                if let Some((_, prev)) = existing.iter().find(|(n, _)| n.as_str() == &*f.name) {
                    return Err(Diagnostic::new(
                        Code::E121,
                        format!(
                            "derive would collide with existing member `{}` (derive at {}..{})",
                            f.name, use_span.start, use_span.end
                        ),
                    )
                    .with_span(*prev)
                    .with_hint(format!("derive fn defined at {}..{}", cspan.start, cspan.end)));
                }
                retag_fn(&mut f, use_span);
                hygienize_fn(&mut f, gensym);
                match node {
                    A::Decl::Class { members, .. } | A::Decl::Struct { members, .. } => {
                        members.push(A::sp(A::ClassMember::Method(f), use_span));
                        added = true;
                    }
                    _ => {
                        return Err(Diagnostic::new(
                            Code::E108,
                            format!("`#[Derive({dname})]` needs a struct or class"),
                        )
                        .with_span(use_span));
                    }
                }
            }
            _ => {
                return Err(Diagnostic::new(
                    Code::E122,
                    format!("derive fn `{dname}` must return method sources"),
                )
                .with_span(use_span));
            }
        }
    }
    Ok(added)
}

struct PhaseBCtx<'a> {
    opts: &'a mut MacroOptions,
    runner: Option<&'a dyn ComptimeRunner>,
    comptime_fns: BTreeMap<String, Span>,
    diags: Vec<Diagnostic>,
    changed: bool,
    node_count: usize,
    capped: bool,
}

impl PhaseBCtx<'_> {
    fn add_nodes(&mut self, count: usize, span: Span) {
        self.node_count += count;
        if self.node_count > NODE_CAP && !self.capped {
            self.capped = true;
            self.diags.push(
                Diagnostic::new(
                    Code::E119,
                    format!("macro output exceeds {NODE_CAP} nodes"),
                )
                .with_span(span),
            );
        }
    }

    fn rewrite_decl(&mut self, node: &mut A::Decl, span: Span) {
        match node {
            A::Decl::Fn(f) => self.rewrite_fn(f),
            A::Decl::Const { value, .. } => {
                let vs = value.span;
                if self.rewrite_comptime_value(&mut value.node, vs) {
                    self.add_nodes(
                        crate::semantic_tokens::expr_node_count(&value.node),
                        vs,
                    );
                    self.changed = true;
                }
                self.rewrite_expr(&mut value.node, vs);
            }
            A::Decl::Class { members, .. } | A::Decl::Struct { members, .. } => {
                for m in members {
                    match &mut m.node {
                        A::ClassMember::Field(f) => {
                            if let Some(v) = f.value.as_mut() {
                                let vs = v.span;
                                self.rewrite_expr(&mut v.node, vs);
                            }
                        }
                        A::ClassMember::Method(f) => self.rewrite_fn(f),
                        A::ClassMember::Init { body, .. }
                        | A::ClassMember::Deinit(body)
                        | A::ClassMember::OnReload { body, .. } => self.rewrite_block(body),
                    }
                }
            }
            A::Decl::Stmt(s) => self.rewrite_stmt(&mut s.node),
            _ => {}
        }
        let _ = span;
    }

    fn rewrite_fn(&mut self, f: &mut A::FnDecl) {
        match &mut f.body {
            A::FnBody::Block(b) => self.rewrite_block(b),
            A::FnBody::Expr(e) => {
                let s = e.span;
                self.rewrite_expr(&mut e.node, s);
            }
        }
    }

    fn rewrite_block(&mut self, block: &mut A::Block) {
        for s in &mut block.stmts {
            if self.capped {
                return;
            }
            if let A::Stmt::Var { is_static: true, value, .. } = &mut s.node {
                let vs = value.span;
                if self.rewrite_comptime_value(&mut value.node, vs) {
                    self.add_nodes(
                        crate::semantic_tokens::expr_node_count(&value.node),
                        vs,
                    );
                    self.changed = true;
                }
            }
            self.rewrite_stmt(&mut s.node);
        }
    }

    fn rewrite_stmt(&mut self, stmt: &mut A::Stmt) {
        if self.capped {
            return;
        }
        match stmt {
            A::Stmt::Var { value, .. } => {
                let s = value.span;
                self.rewrite_expr(&mut value.node, s);
            }
            A::Stmt::Expr(e) => {
                let s = e.span;
                self.rewrite_expr(&mut e.node, s);
                if !matches!(&e.node, A::Expr::Macro { .. }) {
                    return;
                }
                if let A::Expr::Macro { name, args, .. } = &e.node {
                    if &**name == "StaticAssert" {
                        let owned = args.clone();
                        self.apply_static_assert(&owned, s);
                    }
                }
            }
            A::Stmt::Return(e) => {
                if let Some(e) = e {
                    let s = e.span;
                    self.rewrite_expr(&mut e.node, s);
                }
            }
            A::Stmt::If { cond, then, otherwise } => {
                match cond {
                    A::IfCond::Expr(e) => {
                        let s = e.span;
                        self.rewrite_expr(&mut e.node, s);
                    }
                    A::IfCond::Let { value, .. } => {
                        let s = value.span;
                        self.rewrite_expr(&mut value.node, s);
                    }
                }
                self.rewrite_block(then);
                if let Some(A::Else::Block(b)) = otherwise {
                    self.rewrite_block(b);
                }
            }
            A::Stmt::For { iter, body, .. } => {
                let s = iter.span;
                self.rewrite_expr(&mut iter.node, s);
                self.rewrite_block(body);
            }
            A::Stmt::While { cond, body } | A::Stmt::DoWhile { cond, body } => {
                let s = cond.span;
                self.rewrite_expr(&mut cond.node, s);
                self.rewrite_block(body);
            }
            _ => {}
        }
    }

    fn rewrite_expr(&mut self, expr: &mut A::Expr, span: Span) {
        if self.capped {
            return;
        }
        let is_sa = matches!(expr, A::Expr::Macro { name, .. } if &**name == "StaticAssert");
        let is_ct = matches!(expr, A::Expr::Macro { name, .. } if &**name == "CompTime");
        if is_sa {
            if let A::Expr::Macro { args, .. } = expr {
                for a in args.iter_mut() {
                    let s = a.span;
                    self.rewrite_expr(&mut a.node, s);
                }
                let owned: Vec<A::Spanned<A::Expr>> = args.clone();
                self.apply_static_assert(&owned, span);
            }
            if !self.diags.iter().any(|d| d.span == Some(span)) {
                *expr = A::Expr::Bool(true);
                self.changed = true;
            }
            return;
        }
        if is_ct {
            if let A::Expr::Macro { args, .. } = expr {
                if let Some(first) = args.first().cloned() {
                    let mut owned = std::mem::replace(expr, A::Expr::Bool(true));
                    if self.rewrite_comptime_call(&mut owned, &first, span) {
                        self.add_nodes(crate::semantic_tokens::expr_node_count(&owned), span);
                        *expr = owned;
                        self.changed = true;
                        return;
                    }
                    *expr = owned;
                    return;
                }
            }
        }
        match expr {
            A::Expr::Bytes(_) => {}
            A::Expr::Array(items) => {
                for i in items {
                    let s = i.expr.span;
                    self.rewrite_expr(&mut i.expr.node, s);
                }
            }
            A::Expr::Call { callee, args, .. } => {
                let s = callee.span;
                self.rewrite_expr(&mut callee.node, s);
                for a in args {
                    let s = a.value.span;
                    self.rewrite_expr(&mut a.value.node, s);
                }
            }            A::Expr::Binary { lhs, rhs, .. } => {
                let (ls, rs) = (lhs.span, rhs.span);
                self.rewrite_expr(&mut lhs.node, ls);
                self.rewrite_expr(&mut rhs.node, rs);
            }
            A::Expr::Markup(m) => {
                for attr in m.attrs.iter_mut() {
                    if let Some(v) = &mut attr.value {
                        let s = v.span;
                        self.rewrite_expr(&mut v.node, s);
                    }
                }
                for child in m.children.iter_mut() {
                    match child {
                        A::MarkupChild::Expr(x) | A::MarkupChild::Element(x) => {
                            let s = x.span;
                            self.rewrite_expr(&mut x.node, s)
                        }
                        A::MarkupChild::Text { .. } => {}
                    }
                }
            }
            A::Expr::Macro { args, .. } => {
                for a in args.iter_mut() {
                    let s = a.span;
                    self.rewrite_expr(&mut a.node, s);
                }
            }
            _ => {}
        }
    }

    fn apply_static_assert(&mut self, args: &[A::Spanned<A::Expr>], span: Span) {
        let msg = args
            .get(1)
            .and_then(|a| as_str_lit(&a.node))
            .unwrap_or_else(|| "static assertion failed".to_string());
        let Some(first) = args.first() else {
            self.diags.push(
                Diagnostic::new(Code::E123, "StaticAssert! needs a condition").with_span(span),
            );
            return;
        };
        match eval_const(&first.node) {
            Ok(v) => match v.truthy() {
                Some(true) => {}
                _ => {
                    self.diags.push(
                        Diagnostic::new(Code::E123, format!("static assertion failed: {msg}"))
                            .with_span(first.span)
                            .with_hint("StaticAssert! evaluates at build time"),
                    );
                }
            },
            Err(()) => match eval_pred_bool(&first.node, &TargetFacts::current()) {
                Ok(true) => {}
                Ok(false) => {
                    self.diags.push(
                        Diagnostic::new(Code::E123, format!("static assertion failed: {msg}"))
                            .with_span(first.span)
                            .with_hint("StaticAssert! evaluates at build time"),
                    );
                }
                Err(_) => {
                    self.diags.push(
                        Diagnostic::new(
                            Code::E123,
                            format!("StaticAssert! condition is not constant: {msg}"),
                        )
                        .with_span(first.span)
                        .with_hint("use literals and constant arithmetic"),
                    );
                }
            },
        }
    }

    fn rewrite_comptime_value(&mut self, expr: &mut A::Expr, span: Span) -> bool {
        let inner = match expr {
            A::Expr::Macro { name, args, .. } if &**name == "CompTime" => {
                args.first().cloned()
            }
            _ => None,
        };
        if let Some(first) = inner {
            let mut owned = std::mem::replace(expr, A::Expr::Bool(true));
            if self.rewrite_comptime_call(&mut owned, &first, span) {
                *expr = owned;
                return true;
            }
            *expr = owned;
        }
        false
    }

    fn rewrite_comptime_call(
        &mut self,
        slot: &mut A::Expr,
        inner: &A::Spanned<A::Expr>,
        span: Span,
    ) -> bool {
        if let Ok(v) = eval_const(&inner.node) {
            *slot = v.to_expr(span);
            return true;
        }
        if let A::Expr::Call { callee, args, .. } = &inner.node {
            if let A::Expr::Ident(fname) = &callee.node {
                let fname = fname.clone();
                let Some(cspan) = self.comptime_fns.get(&*fname).cloned() else {
                    self.diags.push(
                        Diagnostic::new(
                            Code::E122,
                            format!("CompTime! calls unknown comptime fn `{fname}`"),
                        )
                        .with_span(inner.span)
                        .with_hint("only #[CompTime] fns run at build time"),
                    );
                    return false;
                };
                let mut cargs = Vec::new();
                for a in args {
                    match eval_const(&a.value.node) {
                        Ok(v) => cargs.push(v.to_comptime()),
                        Err(()) => {
                            self.diags.push(
                                Diagnostic::new(
                                    Code::E122,
                                    "CompTime! arguments must be constant",
                                )
                                .with_span(a.value.span),
                            );
                            return false;
                        }
                    }
                }
                let key = self.opts.cache_key(&fname, &format!("{cargs:?}"), &[]);
                if let Some(hit) = self.opts.cache_get(&key).cloned() {
                    *slot = hit.expr;
                    return true;
                }
                let Some(runner) = self.runner else {
                    return false;
                };
                match runner.call(&fname, cspan, cargs, span) {
                    Ok(v) => {
                        let e = v.to_expr(span);
                        self.opts
                            .cache_insert(key, CachedExpansion { expr: e.clone(), span });
                        *slot = e;
                        return true;
                    }
                    Err(d) => {
                        self.diags.push(d);
                        return false;
                    }
                }
            }
        }
        self.diags.push(
            Diagnostic::new(Code::E122, "CompTime! takes a constant or #[CompTime] call")
                .with_span(inner.span),
        );
        false
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TargetFacts {
    pub arch: String,
    pub os: String,
    pub pointer_bits: i64,
    pub level: i64,
    pub has_threads: bool,
    pub is_test: bool,
}

impl Default for TargetFacts {
    fn default() -> TargetFacts {
        TargetFacts {
            arch: "X86_64".to_string(),
            os: "Linux".to_string(),
            pointer_bits: 64,
            level: 0,
            has_threads: false,
            is_test: false,
        }
    }
}

impl TargetFacts {
    pub fn current() -> TargetFacts {
        TargetFacts::from_target(&sysroot::target::active_target())
    }

    pub fn from_target(t: &sysroot::target::Target) -> TargetFacts {
        let arch = match t.arch {
            sysroot::target::Arch::X86_64 => "X86_64",
            sysroot::target::Arch::Aarch64 => "Aarch64",
            sysroot::target::Arch::Wasm32 => "Wasm32",
        }
        .to_string();
        let os = match t.os {
            sysroot::target::Os::Linux => "Linux",
            sysroot::target::Os::Windows => "Windows",
            sysroot::target::Os::Macos => "macOS",
            sysroot::target::Os::Uefi => "UEFI",
            sysroot::target::Os::Wasi => "WASI",
            sysroot::target::Os::FreeBsd => "FreeBSD",
            sysroot::target::Os::None => "None",
        }
        .to_string();
        let level = if t.cpu.features.contains("x86-64-v4") {
            4
        } else if t.cpu.features.contains("x86-64-v3") {
            3
        } else if t.cpu.features.contains("x86-64-v2") {
            2
        } else {
            0
        };
        TargetFacts {
            arch,
            os,
            pointer_bits: i64::from(t.pointer_width),
            level,
            has_threads: t.facilities.contains(&sysroot::target::Facility::Threads),
            is_test: test_mode(),
        }
    }
}

const ARCH_VARIANTS: &[&str] = &["X86_64", "Aarch64", "Wasm32"];
const OS_VARIANTS: &[&str] = &["Linux", "Windows", "macOS", "UEFI", "WASI", "FreeBSD", "None"];
const TARGET_FIELDS: &[&str] = &[
    "arch",
    "os",
    "pointerBits",
    "level",
    "hasThreads",
    "isTest",
    "isX86_64",
    "isAarch64",
    "isWasm32",
];

fn is_target_field(name: &str) -> bool {
    TARGET_FIELDS.contains(&name)
}

#[derive(Clone, Debug, PartialEq)]
enum PredVal {
    Bool(bool),
    Int(i64),
    Str(String),
    Enum(String, String),
}

#[derive(Clone, Debug, PartialEq)]
enum EvalErr {
    NotConst,
    Unknown(String),
}

fn is_catalog_root(name: &str, catalog: &str) -> bool {
    name == catalog || name.ends_with(&format!(".{catalog}"))
}

fn target_member(field: &str, facts: &TargetFacts) -> Option<PredVal> {
    match field {
        "arch" => Some(PredVal::Enum("Arch".to_string(), facts.arch.clone())),
        "os" => Some(PredVal::Enum("OS".to_string(), facts.os.clone())),
        "pointerBits" => Some(PredVal::Int(facts.pointer_bits)),
        "level" => Some(PredVal::Int(facts.level)),
        "hasThreads" => Some(PredVal::Bool(facts.has_threads)),
        "isTest" => Some(PredVal::Bool(facts.is_test)),
        "isX86_64" => Some(PredVal::Bool(facts.arch == "X86_64")),
        "isAarch64" => Some(PredVal::Bool(facts.arch == "Aarch64")),
        "isWasm32" => Some(PredVal::Bool(facts.arch == "Wasm32")),
        _ => None,
    }
}

fn implicit_variant_name(expr: &A::Expr) -> Option<String> {
    if let A::Expr::ImplicitMember(path) = expr
        && path.len() == 1
        && !is_target_field(&path[0])
        && (ARCH_VARIANTS.contains(&&*path[0]) || OS_VARIANTS.contains(&&*path[0]))
    {
        return Some(path[0].to_string());
    }
    None
}

fn variant_typed_eq(other: &PredVal, variant: &str) -> Result<bool, EvalErr> {
    match other {
        PredVal::Enum(ty, v) => {
            let known = if ty == "Arch" {
                ARCH_VARIANTS.contains(&variant)
            } else if ty == "OS" {
                OS_VARIANTS.contains(&variant)
            } else {
                false
            };
            if !known {
                return Err(EvalErr::NotConst);
            }
            Ok(v == variant)
        }
        PredVal::Str(s) => Ok(s == variant),
        _ => Err(EvalErr::NotConst),
    }
}

fn pred_eq(l: &PredVal, r: &PredVal) -> Result<bool, EvalErr> {
    match (l, r) {
        (PredVal::Enum(ty_a, va), PredVal::Enum(ty_b, vb)) => {
            if ty_a != ty_b {
                return Err(EvalErr::NotConst);
            }
            Ok(va == vb)
        }
        (PredVal::Enum(_, v), PredVal::Str(s)) | (PredVal::Str(s), PredVal::Enum(_, v)) => {
            Ok(v == s)
        }
        _ => Ok(l == r),
    }
}

fn eval_pred_bool(expr: &A::Expr, facts: &TargetFacts) -> Result<bool, EvalErr> {
    eval_pred_bool_inner(expr, facts, false)
}

fn eval_pred_bool_inner(expr: &A::Expr, facts: &TargetFacts, bare: bool) -> Result<bool, EvalErr> {
    match eval_pred_inner(expr, facts, bare)? {
        PredVal::Bool(b) => Ok(b),
        PredVal::Int(i) => Ok(i != 0),
        _ => Err(EvalErr::NotConst),
    }
}

fn eval_pred_inner(expr: &A::Expr, facts: &TargetFacts, bare: bool) -> Result<PredVal, EvalErr> {
    match expr {
        A::Expr::Bool(b) => Ok(PredVal::Bool(*b)),
        A::Expr::Int(i) => Ok(PredVal::Int(*i)),
        A::Expr::UInt(v) => i64::try_from(*v)
            .map(PredVal::Int)
            .map_err(|_| EvalErr::NotConst),
        e if as_str_lit(e).is_some() => Ok(PredVal::Str(as_str_lit(e).unwrap_or_default())),
        A::Expr::Ident(name) => match &**name {
            "true" => Ok(PredVal::Bool(true)),
            "false" => Ok(PredVal::Bool(false)),
            _ if bare && is_target_field(name) => {
                target_member(name, facts).ok_or_else(|| EvalErr::Unknown(name.to_string()))
            }
            _ => Err(EvalErr::NotConst),
        },
        A::Expr::Member { base, field } => {
            if let A::Expr::Ident(name) = &base.node {
                if is_catalog_root(name, "Target") {
                    return target_member(field, facts)
                        .ok_or_else(|| EvalErr::Unknown(field.to_string()));
                }
                if is_catalog_root(name, "Arch") {
                    return if ARCH_VARIANTS.contains(&&**field) {
                        Ok(PredVal::Enum("Arch".to_string(), field.to_string()))
                    } else {
                        Err(EvalErr::Unknown(field.to_string()))
                    };
                }
                if is_catalog_root(name, "OS") {
                    return if OS_VARIANTS.contains(&&**field) {
                        Ok(PredVal::Enum("OS".to_string(), field.to_string()))
                    } else {
                        Err(EvalErr::Unknown(field.to_string()))
                    };
                }
            }
            Err(EvalErr::NotConst)
        }
        A::Expr::ImplicitMember(path) if path.len() == 1 => {
            target_member(&path[0], facts)
                .ok_or_else(|| EvalErr::Unknown(path[0].to_string()))
        }
        A::Expr::Unary { op, rhs } => {
            let v = eval_pred_inner(&rhs.node, facts, bare)?;
            match (op, v) {
                (A::UnOp::Not, PredVal::Bool(b)) => Ok(PredVal::Bool(!b)),
                (A::UnOp::Neg, PredVal::Int(i)) => Ok(PredVal::Int(i.wrapping_neg())),
                _ => Err(EvalErr::NotConst),
            }
        }
        A::Expr::Binary { op, lhs, rhs } => eval_pred_binary(*op, lhs, rhs, facts, bare),
        A::Expr::Ternary {
            cond,
            then,
            otherwise,
        } => {
            if eval_pred_bool_inner(&cond.node, facts, bare)? {
                eval_pred_inner(&then.node, facts, bare)
            } else {
                eval_pred_inner(&otherwise.node, facts, bare)
            }
        }
        A::Expr::Cast { expr: inner, .. } => eval_pred_inner(&inner.node, facts, bare),
        _ => Err(EvalErr::NotConst),
    }
}

fn eval_pred(expr: &A::Expr, facts: &TargetFacts) -> Result<PredVal, EvalErr> {
    eval_pred_inner(expr, facts, false)
}

fn eval_pred_bool_bare(expr: &A::Expr, facts: &TargetFacts) -> Result<bool, EvalErr> {
    eval_pred_bool_inner(expr, facts, true)
}

fn eval_pred_binary(
    op: A::BinOp,
    lhs: &A::Spanned<A::Expr>,
    rhs: &A::Spanned<A::Expr>,
    facts: &TargetFacts,
    bare: bool,
) -> Result<PredVal, EvalErr> {
    match op {
        A::BinOp::And => {
            let l = eval_pred_bool_inner(&lhs.node, facts, bare)?;
            let r = eval_pred_bool_inner(&rhs.node, facts, bare)?;
            Ok(PredVal::Bool(l && r))
        }
        A::BinOp::Or => {
            let l = eval_pred_bool_inner(&lhs.node, facts, bare)?;
            let r = eval_pred_bool_inner(&rhs.node, facts, bare)?;
            Ok(PredVal::Bool(l || r))
        }
        A::BinOp::Eq | A::BinOp::NotEq => {
            let eq = if let Some(variant) = implicit_variant_name(&lhs.node) {
                let other = eval_pred_inner(&rhs.node, facts, bare)?;
                variant_typed_eq(&other, &variant)?
            } else if let Some(variant) = implicit_variant_name(&rhs.node) {
                let other = eval_pred_inner(&lhs.node, facts, bare)?;
                variant_typed_eq(&other, &variant)?
            } else {
                let l = eval_pred_inner(&lhs.node, facts, bare)?;
                let r = eval_pred_inner(&rhs.node, facts, bare)?;
                pred_eq(&l, &r)?
            };
            Ok(PredVal::Bool(if op == A::BinOp::Eq { eq } else { !eq }))
        }
        A::BinOp::Lt | A::BinOp::LtEq | A::BinOp::Gt | A::BinOp::GtEq => {
            let l = eval_pred_inner(&lhs.node, facts, bare)?;
            let r = eval_pred_inner(&rhs.node, facts, bare)?;
            let ord = match (&l, &r) {
                (PredVal::Int(a), PredVal::Int(b)) => a.cmp(b),
                (PredVal::Str(a), PredVal::Str(b)) => a.cmp(b),
                _ => return Err(EvalErr::NotConst),
            };
            let v = match op {
                A::BinOp::Lt => ord == std::cmp::Ordering::Less,
                A::BinOp::LtEq => ord != std::cmp::Ordering::Greater,
                A::BinOp::Gt => ord == std::cmp::Ordering::Greater,
                _ => ord != std::cmp::Ordering::Less,
            };
            Ok(PredVal::Bool(v))
        }
        A::BinOp::Add | A::BinOp::Sub | A::BinOp::Mul | A::BinOp::Div | A::BinOp::Mod => {
            let l = eval_pred_inner(&lhs.node, facts, bare)?;
            let r = eval_pred_inner(&rhs.node, facts, bare)?;
            match (op, l, r) {
                (A::BinOp::Add, PredVal::Str(a), PredVal::Str(b)) => Ok(PredVal::Str(a + &b)),
                (op, PredVal::Int(a), PredVal::Int(b)) => {
                    let v = match op {
                        A::BinOp::Add => a.wrapping_add(b),
                        A::BinOp::Sub => a.wrapping_sub(b),
                        A::BinOp::Mul => a.wrapping_mul(b),
                        A::BinOp::Div => {
                            if b == 0 {
                                return Err(EvalErr::NotConst);
                            }
                            a.wrapping_div(b)
                        }
                        _ => {
                            if b == 0 {
                                return Err(EvalErr::NotConst);
                            }
                            a.wrapping_rem(b)
                        }
                    };
                    Ok(PredVal::Int(v))
                }
                _ => Err(EvalErr::NotConst),
            }
        }
        _ => Err(EvalErr::NotConst),
    }
}

fn eval_err_diag(err: &EvalErr, span: Span, what: &str) -> Diagnostic {
    match err {
        EvalErr::Unknown(field) => Diagnostic::new(
            Code::E123,
            format!("unknown `Target.{field}` in {what}"),
        )
        .with_span(span)
        .with_hint(
            "use Target.arch, Target.os, Target.pointerBits, Target.level, Target.hasThreads, Target.isTest, Target.isX86_64, or Target.isAarch64",
        ),
        EvalErr::NotConst => Diagnostic::new(
            Code::E123,
            format!("{what} is not a constant predicate"),
        )
        .with_span(span)
        .with_hint("use Target members, literals, comparisons, !, &&, and ||"),
    }
}

fn target_literal_expr(field: &str, facts: &TargetFacts, span: Span) -> Option<A::Expr> {
    match field {
        "pointerBits" => Some(A::Expr::Int(facts.pointer_bits)),
        "level" => Some(A::Expr::Int(facts.level)),
        "hasThreads" => Some(A::Expr::Bool(facts.has_threads)),
        "isTest" => Some(A::Expr::Bool(facts.is_test)),
        "isX86_64" => Some(A::Expr::Bool(facts.arch == "X86_64")),
        "isAarch64" => Some(A::Expr::Bool(facts.arch == "Aarch64")),
        "isWasm32" => Some(A::Expr::Bool(facts.arch == "Wasm32")),
        "arch" => Some(A::Expr::Member {
            base: Box::new(A::sp(A::Expr::Ident("Arch".into()), span)),
            field: facts.arch.clone().into(),
        }),
        "os" => Some(A::Expr::Member {
            base: Box::new(A::sp(A::Expr::Ident("OS".into()), span)),
            field: facts.os.clone().into(),
        }),
        _ => None,
    }
}

fn is_target_scrutinee(expr: &A::Expr) -> bool {
    match expr {
        A::Expr::Member { base, .. } => {
            matches!(&base.node, A::Expr::Ident(n) if is_catalog_root(n, "Target"))
        }
        A::Expr::ImplicitMember(path) => path.len() == 1 && is_target_field(&path[0]),
        _ => false,
    }
}

fn pattern_matches(
    pattern: &A::Pattern,
    value: &PredVal,
    facts: &TargetFacts,
) -> Option<bool> {
    match pattern {
        A::Pattern::Wildcard => Some(true),
        A::Pattern::Literal(e) => match eval_pred(&e.node, facts) {
            Ok(pv) => pred_eq(&pv, value).ok(),
            Err(_) => None,
        },
        A::Pattern::Range {
            lo,
            hi,
            inclusive,
        } => {
            let lo_v = eval_pred(&lo.node, facts).ok()?;
            let hi_v = eval_pred(&hi.node, facts).ok()?;
            match (value, lo_v, hi_v) {
                (PredVal::Int(v), PredVal::Int(lo), PredVal::Int(hi)) => {
                    Some(if *inclusive {
                        *v >= lo && *v <= hi
                    } else {
                        *v >= lo && *v < hi
                    })
                }
                _ => None,
            }
        }
        A::Pattern::Enum { path, args } => {
            if !args.is_empty() || path.is_empty() {
                return None;
            }
            let variant = path.last()?;
            match value {
                PredVal::Enum(ty, v) => {
                    if path.len() > 1 {
                        let ty_seg = &path[path.len() - 2];
                        if &**ty_seg != &**ty && !ty_seg.ends_with(&format!(".{ty}")) {
                            return Some(false);
                        }
                    }
                    Some(&**variant == v.as_str())
                }
                PredVal::Str(s) => Some(&**variant == s.as_str()),
                _ => Some(false),
            }
        }
        A::Pattern::Is(_) => None,
    }
}

enum SwitchDecision {
    Taken(usize),
    Default,
    Empty,
    Fallback,
}

fn decide_switch(
    value: &PredVal,
    cases: &[(A::Pattern, Option<A::Spanned<A::Expr>>)],
    has_default: bool,
    facts: &TargetFacts,
) -> SwitchDecision {
    for (i, (pattern, guard)) in cases.iter().enumerate() {
        match pattern_matches(pattern, value, facts) {
            None => return SwitchDecision::Fallback,
            Some(false) => continue,
            Some(true) => match guard {
                None => return SwitchDecision::Taken(i),
                Some(g) => match eval_pred_bool(&g.node, facts) {
                    Ok(true) => return SwitchDecision::Taken(i),
                    Ok(false) => continue,
                    Err(_) => return SwitchDecision::Fallback,
                },
            },
        }
    }
    if has_default {
        SwitchDecision::Default
    } else {
        SwitchDecision::Empty
    }
}

fn eval_target_attr(
    args: &[A::Spanned<A::Expr>],
    span: Span,
    facts: &TargetFacts,
    diags: &mut Vec<Diagnostic>,
) -> bool {
    if args.len() != 1 {
        diags.push(
            Diagnostic::new(Code::E123, "`#[Target(...)]` needs exactly one predicate")
                .with_span(span)
                .with_hint("write #[Target(Target.isX86_64)]"),
        );
        return true;
    }
    match eval_pred_bool_bare(&args[0].node, facts) {
        Ok(v) => v,
        Err(e) => {
            diags.push(eval_err_diag(&e, span, "`#[Target(...)]` predicate"));
            true
        }
    }
}

#[derive(Clone)]
struct InferMethod {
    name: String,
    kinds: Vec<&'static str>,
    reg_enum: Option<String>,
}

#[derive(Clone)]
enum InferCtx {
    Catalog { name: String, methods: Vec<InferMethod> },
    EnumVar { enum_name: String },
}

type InferStack = Vec<Vec<InferCtx>>;

const PHASE1_CATALOGS: &[(&str, &[&str])] = &[
    (
        "Asm",
        &[
            "waitForInterrupt",
            "pause",
            "memoryBarrier",
            "rdtsc",
            "dsb",
            "dmb",
            "isb",
        ],
    ),
    ("Ports", &["in", "out"]),
    ("SysRegs", &["read", "write"]),
    ("Msrs", &["read", "write"]),
    ("Cpuid", &["eax", "ebx", "ecx", "edx"]),
    ("Paging", &["cr3Read", "cr3Write", "invlpg"]),
    ("Cache", &["dcCvac", "icIvau"]),
    (
        "Interrupts",
        &["register", "enable", "disable", "enabled", "end"],
    ),
];

fn phase1_catalog(name: &str) -> Option<InferCtx> {
    PHASE1_CATALOGS
        .iter()
        .find(|(n, _)| *n == name)
        .map(|(n, methods)| InferCtx::Catalog {
            name: (*n).to_string(),
            methods: methods
                .iter()
                .map(|m| InferMethod {
                    name: (*m).to_string(),
                    kinds: Vec::new(),
                    reg_enum: None,
                })
                .collect(),
        })
}

fn asm_catalog_ctx(info: &crate::asm_names::AsmCatalogInfo) -> InferCtx {
    let mut methods: Vec<InferMethod> = info
        .methods
        .iter()
        .map(|m| InferMethod {
            name: m.name.to_string(),
            kinds: m.kinds.to_vec(),
            reg_enum: Some(info.reg_enum.to_string()),
        })
        .collect();
    if !methods.iter().any(|m| m.name == "mem") {
        methods.push(InferMethod {
            name: "mem".to_string(),
            kinds: vec!["reg", "reg", "imm", "imm"],
            reg_enum: Some(info.reg_enum.to_string()),
        });
    }
    if !methods.iter().any(|m| m.name == "read") {
        methods.push(InferMethod {
            name: "read".to_string(),
            kinds: vec!["reg"],
            reg_enum: Some(info.reg_enum.to_string()),
        });
    }
    if !methods.iter().any(|m| m.name == "sym") {
        methods.push(InferMethod {
            name: "sym".to_string(),
            kinds: vec!["imm"],
            reg_enum: Some(info.reg_enum.to_string()),
        });
    }
    InferCtx::Catalog {
        name: info.catalog.to_string(),
        methods,
    }
}

fn arch_infer_ctxs(arch: &str) -> Vec<InferCtx> {
    let mut out = Vec::new();
    if let Some(asm) = phase1_catalog("Asm") {
        out.push(asm);
    }
    if let Some(info) = crate::asm_names::ASM_CATALOGS.iter().find(|c| c.arch == arch) {
        out.push(asm_catalog_ctx(info));
        out.push(InferCtx::EnumVar {
            enum_name: info.reg_enum.to_string(),
        });
    }
    out
}

fn dotted_expr_name(expr: &A::Expr) -> Option<String> {
    match expr {
        A::Expr::Ident(n) => Some(n.to_string()),
        A::Expr::Member { base, field } => {
            let b = dotted_expr_name(&base.node)?;
            Some(format!("{b}.{field}"))
        }
        _ => None,
    }
}

fn infer_arg_name(expr: &A::Expr) -> Option<String> {
    match expr {
        A::Expr::ImplicitMember(path) if path.len() == 1 => Some(path[0].to_string()),
        _ => dotted_expr_name(expr).map(|p| p.rsplit('.').next().unwrap_or(&p).to_string()),
    }
}

fn resolve_infer_arg(arg: &A::Spanned<A::Expr>, diags: &mut Vec<Diagnostic>) -> Vec<InferCtx> {
    let Some(name) = infer_arg_name(&arg.node) else {
        diags.push(
            Diagnostic::new(Code::E108, "`InferFrom` argument must name an arch, catalog, or enum")
                .with_span(arg.span)
                .with_hint("use an arch variant (`.X86_64`, `.Aarch64`, `.Wasm32`), a catalog name, or an enum name"),
        );
        return Vec::new();
    };
    match name.as_str() {
        "X86_64" => return arch_infer_ctxs("x86_64"),
        "Aarch64" => return arch_infer_ctxs("aarch64"),
        "Wasm32" => return arch_infer_ctxs("wasm32"),
        "Reg" | "SysReg" | "Irq" => {
            return vec![InferCtx::EnumVar { enum_name: name }];
        }
        _ => {}
    }
    if let Some(info) = crate::asm_names::ASM_CATALOGS
        .iter()
        .find(|c| c.catalog == name)
    {
        return vec![asm_catalog_ctx(info)];
    }
    if let Some(cat) = phase1_catalog(&name) {
        return vec![cat];
    }
    diags.push(
        Diagnostic::new(
            Code::E108,
            format!("`InferFrom` argument `{name}` does not name a known arch, catalog, or enum"),
        )
        .with_span(arg.span)
        .with_hint("use `.X86_64`, `.Aarch64`, a catalog such as `X86Asm` or `Ports`, or an enum such as `Reg`"),
    );
    Vec::new()
}

fn infer_level(attrs: &[A::Attr], diags: &mut Vec<Diagnostic>) -> Vec<InferCtx> {
    let mut out = Vec::new();
    for a in attrs.iter().filter(|a| &*a.name == "InferFrom") {
        for arg in &a.args {
            out.extend(resolve_infer_arg(arg, diags));
        }
    }
    out
}

#[derive(Clone)]
enum InferMatch {
    Catalog { name: String, method: InferMethod },
    Enum { name: String },
}

impl InferMatch {
    fn qualifier(&self) -> &str {
        match self {
            InferMatch::Catalog { name, .. } => name,
            InferMatch::Enum { name } => name,
        }
    }
}

fn infer_matches_at_level(level: &[InferCtx], name: &str, callee: bool) -> Vec<InferMatch> {
    let mut out: Vec<InferMatch> = Vec::new();
    for ctx in level {
        if let InferCtx::Catalog {
            name: cat,
            methods,
        } = ctx
            && let Some(m) = methods.iter().find(|m| m.name == name)
            && !out.iter().any(|e: &InferMatch| e.qualifier() == cat.as_str())
        {
            out.push(InferMatch::Catalog {
                name: cat.clone(),
                method: m.clone(),
            });
        }
    }
    if !callee && out.is_empty() {
        for ctx in level {
            if let InferCtx::EnumVar { enum_name } = ctx {
                out.push(InferMatch::Enum {
                    name: enum_name.clone(),
                });
            }
        }
    }
    out
}

fn infer_search(stack: &InferStack, name: &str, callee: bool) -> Option<Vec<InferMatch>> {
    for level in stack.iter().rev() {
        let m = infer_matches_at_level(level, name, callee);
        if !m.is_empty() {
            return Some(m);
        }
    }
    None
}

fn infer_ambiguous_diag(
    name: &str,
    matches: &[InferMatch],
    span: Span,
    diags: &mut Vec<Diagnostic>,
) {
    let cands: Vec<&str> = matches.iter().map(|m| m.qualifier()).collect();
    diags.push(
        Diagnostic::new(
            Code::E108,
            format!(
                "`{name}` is ambiguous in this `InferFrom` context: it matches {}",
                cands.join(", ")
            ),
        )
        .with_span(span)
        .with_hint(format!("qualify as `{}.{name}(...)`", cands[0])),
    );
}

fn qualified_member(span: Span, qualifier: &str, field: &str) -> A::Expr {
    A::Expr::Member {
        base: Box::new(A::sp(A::Expr::Ident(Arc::from(qualifier)), span)),
        field: Arc::from(field),
    }
}

fn strip_block_stmts(
    block: &mut A::Block,
    facts: &TargetFacts,
    diags: &mut Vec<Diagnostic>,
    ctx: &mut InferStack,
) {
    for a in &block.attrs {
        if &*a.name != "InferFrom" {
            diags.push(
                Diagnostic::new(
                    Code::E108,
                    format!("attribute `#[{}]` is not supported on a block", a.name),
                )
                .with_span(a.span)
                .with_hint("use `#[InferFrom(...)]` before `unsafe`, `if`, `while`, or `for`"),
            );
        }
    }
    let level = infer_level(&block.attrs, diags);
    let pushed = !level.is_empty();
    if pushed {
        ctx.push(level);
    }
    block.stmts = strip_stmts(std::mem::take(&mut block.stmts), facts, diags, ctx);
    if pushed {
        ctx.pop();
    }
}

fn strip_target_attrs(
    attrs: &mut Vec<A::Attr>,
    facts: &TargetFacts,
    diags: &mut Vec<Diagnostic>,
) -> bool {
    let targets: Vec<(Span, Vec<A::Spanned<A::Expr>>)> = attrs
        .iter()
        .filter(|a| &*a.name == "Target")
        .map(|a| (a.span, a.args.clone()))
        .collect();
    if targets.is_empty() {
        return true;
    }
    let mut keep = true;
    for (span, args) in &targets {
        if !eval_target_attr(args, *span, facts, diags) {
            keep = false;
        }
    }
    attrs.retain(|a| &*a.name != "Target");
    keep
}

pub fn strip_target(module: &mut A::Module, facts: &TargetFacts) -> Vec<Diagnostic> {
    let mut diags = Vec::new();
    let mut ctx: InferStack = Vec::new();
    let old: Vec<Arc<A::Spanned<A::Decl>>> = module.decls.iter().cloned().collect();
    let mut kept: Vec<Arc<A::Spanned<A::Decl>>> = Vec::new();
    for arc in old {
        let mut decl = match Arc::try_unwrap(arc) {
            Ok(d) => d,
            Err(a) => (*a).clone(),
        };
        let attrs: Option<&mut Vec<A::Attr>> = match &mut decl.node {
            A::Decl::Class { attrs, .. }
            | A::Decl::Struct { attrs, .. }
            | A::Decl::Enum { attrs, .. }
            | A::Decl::Record { attrs, .. } => Some(attrs),
            A::Decl::Fn(f) => Some(&mut f.attrs),
            _ => None,
        };
        let keep = match attrs {
            Some(attrs) => strip_target_attrs(attrs, facts, &mut diags),
            None => true,
        };
        if !keep {
            continue;
        }
        let owned = std::mem::replace(&mut decl.node, A::Decl::ExportList(Vec::new()));
        match owned {
            A::Decl::Stmt(inner) => {
                let (stmts, _) = strip_stmt(*inner, facts, &mut diags, &mut ctx);
                for s in stmts {
                    let span = s.span;
                    kept.push(Arc::new(A::sp(
                        A::Decl::Stmt(Box::new(s)),
                        span,
                    )));
                }
            }
            other => {
                decl.node = other;
                strip_decl_body(&mut decl.node, facts, &mut diags, &mut ctx);
                kept.push(Arc::new(decl));
            }
        }
    }
    module.decls = Arc::from(kept);
    diags
}

fn strip_decl_body(node: &mut A::Decl, facts: &TargetFacts, diags: &mut Vec<Diagnostic>, ctx: &mut InferStack) {
    match node {
        A::Decl::Fn(f) => strip_fn(f, facts, diags, ctx),
        A::Decl::Const { value, .. } => {
            let span = value.span;
            strip_expr(&mut value.node, span, facts, diags, ctx);
        }
        A::Decl::Class { attrs, members, .. } | A::Decl::Struct { attrs, members, .. } => {
            let level = infer_level(attrs, diags);
            let pushed = !level.is_empty();
            if pushed {
                ctx.push(level);
            }
            strip_members(members, facts, diags, ctx);
            if pushed {
                ctx.pop();
            }
        }
        A::Decl::Trait { members, .. }
        | A::Decl::Interface { members, .. }
        | A::Decl::Extension { members, .. } => {
            strip_members(members, facts, diags, ctx);
        }
        _ => {}
    }
}

fn strip_members(
    members: &mut Vec<A::Spanned<A::ClassMember>>,
    facts: &TargetFacts,
    diags: &mut Vec<Diagnostic>,
    ctx: &mut InferStack,
) {
    let old = std::mem::take(members);
    let mut kept = Vec::new();
    for mut m in old {
        let attrs: Option<&mut Vec<A::Attr>> = match &mut m.node {
            A::ClassMember::Field(f) => Some(&mut f.attrs),
            A::ClassMember::Method(f) => Some(&mut f.attrs),
            _ => None,
        };
        let keep = match attrs {
            Some(attrs) => strip_target_attrs(attrs, facts, diags),
            None => true,
        };
        if !keep {
            continue;
        }
        match &mut m.node {
            A::ClassMember::Field(f) => {
                if let Some(v) = f.value.as_mut() {
                    let span = v.span;
                    strip_expr(&mut v.node, span, facts, diags, ctx);
                }
            }
            A::ClassMember::Method(f) => strip_fn(f, facts, diags, ctx),
            A::ClassMember::Init { body, .. }
            | A::ClassMember::Deinit(body)
            | A::ClassMember::OnReload { body, .. } => {
                strip_block_stmts(body, facts, diags, ctx);
            }
        }
        kept.push(m);
    }
    *members = kept;
}

fn strip_fn(f: &mut A::FnDecl, facts: &TargetFacts, diags: &mut Vec<Diagnostic>, ctx: &mut InferStack) {
    let level = infer_level(&f.attrs, diags);
    let pushed = !level.is_empty();
    if pushed {
        ctx.push(level);
    }
    for p in &mut f.params {
        if let Some(d) = p.default.as_mut() {
            let span = d.span;
            strip_expr(&mut d.node, span, facts, diags, ctx);
        }
    }
    match &mut f.body {
        A::FnBody::Block(b) => {
            strip_block_stmts(b, facts, diags, ctx);
        }
        A::FnBody::Expr(e) => {
            let span = e.span;
            strip_expr(&mut e.node, span, facts, diags, ctx);
        }
    }
    if pushed {
        ctx.pop();
    }
}


fn expr_mentions_target(expr: &A::Expr) -> bool {
    match expr {
        A::Expr::Member { base, .. } => {
            matches!(&base.node, A::Expr::Ident(n) if is_catalog_root(n, "Target"))
                || expr_mentions_target(&base.node)
        }
        A::Expr::ImplicitMember(path) => path.len() == 1 && is_target_field(&path[0]),
        A::Expr::Binary { lhs, rhs, .. } | A::Expr::Coalesce { lhs, rhs } => {
            expr_mentions_target(&lhs.node) || expr_mentions_target(&rhs.node)
        }
        A::Expr::Unary { rhs, .. } => expr_mentions_target(&rhs.node),
        A::Expr::Postfix { expr, .. } => expr_mentions_target(&expr.node),
        A::Expr::Ternary {
            cond,
            then,
            otherwise,
        } => {
            expr_mentions_target(&cond.node)
                || expr_mentions_target(&then.node)
                || expr_mentions_target(&otherwise.node)
        }
        A::Expr::OptChain { base, .. } => expr_mentions_target(&base.node),
        A::Expr::OptCall { base, args, .. } => {
            expr_mentions_target(&base.node)
                || args.iter().any(|a| expr_mentions_target(&a.value.node))
        }
        A::Expr::Range { lo, hi, .. } => {
            expr_mentions_target(&lo.node) || expr_mentions_target(&hi.node)
        }
        A::Expr::Call { callee, args, .. } => {
            expr_mentions_target(&callee.node)
                || args.iter().any(|a| expr_mentions_target(&a.value.node))
        }
        A::Expr::New { args, .. } => args.iter().any(|a| expr_mentions_target(&a.value.node)),
        A::Expr::Index { base, index } => {
            expr_mentions_target(&base.node) || expr_mentions_target(&index.node)
        }
        A::Expr::Cast { expr, .. } => expr_mentions_target(&expr.node),
        A::Expr::Is { base, .. } => expr_mentions_target(&base.node),
        A::Expr::Markup(m) => {
            m.attrs.iter().any(|a| a.value.as_ref().is_some_and(|v| expr_mentions_target(&v.node)))
                || m.children.iter().any(|c| match c {
                    A::MarkupChild::Text { .. } => false,
                    A::MarkupChild::Expr(x) => expr_mentions_target(&x.node),
                    A::MarkupChild::Element(x) => expr_mentions_target(&x.node),
                })
        }
        A::Expr::Array(items) => items.iter().any(|i| expr_mentions_target(&i.expr.node)),
        A::Expr::Macro { args, .. } => args.iter().any(|a| expr_mentions_target(&a.node)),
        A::Expr::Interp(parts) => parts
            .iter()
            .any(|part| matches!(part, A::InterpPart::Expr(e) if expr_mentions_target(&e.node))),
        A::Expr::Switch { scrutinee, .. } => expr_mentions_target(&scrutinee.node),
        _ => false,
    }
}

fn branch_declares(stmts: &[A::Spanned<A::Stmt>]) -> bool {
    stmts.iter().any(|s| {
        matches!(
            s.node,
            A::Stmt::Var { .. }
                | A::Stmt::DestructureTuple { .. }
                | A::Stmt::DestructureRecord { .. }
                | A::Stmt::DestructureArray { .. }
        )
    })
}

fn stmts_diverge(stmts: &[A::Spanned<A::Stmt>]) -> bool {
    matches!(
        stmts.last().map(|s| &s.node),
        Some(A::Stmt::Return(_) | A::Stmt::Throw(_))
    )
}

fn else_branch_declares(otherwise: &Option<A::Else>) -> bool {
    match otherwise {
        None => false,
        Some(A::Else::Block(b)) => branch_declares(&b.stmts),
        Some(A::Else::If(_)) => true,
    }
}

fn strip_stmts(
    stmts: Vec<A::Spanned<A::Stmt>>,
    facts: &TargetFacts,
    diags: &mut Vec<Diagnostic>,
    ctx: &mut InferStack,
) -> Vec<A::Spanned<A::Stmt>> {
    let mut out = Vec::new();
    for s in stmts {
        let (stmts, fold_diverged) = strip_stmt(s, facts, diags, ctx);
        out.extend(stmts);
        if fold_diverged {
            break;
        }
    }
    out
}

fn rebuild_else(
    otherwise: Option<A::Else>,
    facts: &TargetFacts,
    diags: &mut Vec<Diagnostic>,
    ctx: &mut InferStack,
) -> Option<A::Else> {
    match otherwise {
        None => None,
        Some(A::Else::Block(mut b)) => {
            strip_block_stmts(&mut b, facts, diags, ctx);
            Some(A::Else::Block(b))
        }
        Some(A::Else::If(inner)) => {
            let (stripped, _) = strip_stmt(*inner, facts, diags, ctx);
            if stripped.len() == 1 {
                let mut it = stripped.into_iter();
                match it.next() {
                    Some(s) => Some(A::Else::If(Box::new(s))),
                    None => Some(A::Else::Block(A::Block { attrs: Vec::new(), stmts: Vec::new() })),
                }
            } else {
                Some(A::Else::Block(A::Block { attrs: Vec::new(), stmts: stripped }))
            }
        }
    }
}

fn else_stmts(
    otherwise: Option<A::Else>,
    facts: &TargetFacts,
    diags: &mut Vec<Diagnostic>,
    ctx: &mut InferStack,
) -> Vec<A::Spanned<A::Stmt>> {
    match otherwise {
        None => Vec::new(),
        Some(A::Else::Block(mut b)) => {
            strip_block_stmts(&mut b, facts, diags, ctx);
            b.stmts
        }
        Some(A::Else::If(inner)) => strip_stmt(*inner, facts, diags, ctx).0,
    }
}

fn strip_stmt(
    spanned: A::Spanned<A::Stmt>,
    facts: &TargetFacts,
    diags: &mut Vec<Diagnostic>,
    ctx: &mut InferStack,
) -> (Vec<A::Spanned<A::Stmt>>, bool) {
    let A::Spanned { node, span } = spanned;
    match node {
        A::Stmt::If {
            cond,
            then: mut then_block,
            otherwise,
        } => {
            if let A::IfCond::Expr(e) = &cond {
                if expr_mentions_target(&e.node) {
                    match eval_pred_bool(&e.node, facts) {
                        Ok(true) => {
                            let declares = branch_declares(&then_block.stmts);
                            strip_block_stmts(&mut then_block, facts, diags, ctx);
                            let taken = std::mem::take(&mut then_block.stmts);
                            let diverges = stmts_diverge(&taken);
                            if declares {
                                let lit = A::sp(A::Expr::Bool(true), e.span);
                                return (
                                    vec![A::sp(
                                        A::Stmt::If {
                                            cond: A::IfCond::Expr(lit),
                                            then: A::Block { attrs: then_block.attrs, stmts: taken },
                                            otherwise: None,
                                        },
                                        span,
                                    )],
                                    false,
                                );
                            }
                            return (taken, diverges);
                        }
                        Ok(false) => {
                            let declares = else_branch_declares(&otherwise);
                            if declares {
                                let otherwise = rebuild_else(otherwise, facts, diags, ctx);
                                let lit = A::sp(A::Expr::Bool(false), e.span);
                                return (
                                    vec![A::sp(
                                        A::Stmt::If {
                                            cond: A::IfCond::Expr(lit),
                                            then: A::Block { attrs: then_block.attrs, stmts: Vec::new() },
                                            otherwise,
                                        },
                                        span,
                                    )],
                                    false,
                                );
                            }
                            let taken = else_stmts(otherwise, facts, diags, ctx);
                            let diverges = stmts_diverge(&taken);
                            return (taken, diverges);
                        }
                        Err(err) => {
                            if matches!(err, EvalErr::Unknown(_)) {
                                diags.push(eval_err_diag(&err, e.span, "`if` condition"));
                            }
                        }
                    }
                }
            }
            strip_block_stmts(&mut then_block, facts, diags, ctx);
            let otherwise = rebuild_else(otherwise, facts, diags, ctx);
            let mut cond = cond;
            match &mut cond {
                A::IfCond::Expr(e) => {
                    let s = e.span;
                    strip_expr(&mut e.node, s, facts, diags, ctx);
                }
                A::IfCond::Let { value, .. } => {
                    let s = value.span;
                    strip_expr(&mut value.node, s, facts, diags, ctx);
                }
            }
            (
                vec![A::sp(
                    A::Stmt::If {
                        cond,
                        then: then_block,
                        otherwise,
                    },
                    span,
                )],
                false,
            )
        }
        A::Stmt::Switch {
            scrutinee,
            cases,
            default,
        } => strip_stmt_switch(scrutinee, cases, default, span, facts, diags, ctx),
        mut other => {
            strip_stmt_inner(&mut other, facts, diags, ctx);
            (vec![A::sp(other, span)], false)
        }
    }
}

fn strip_stmt_switch(
    mut scrutinee: A::Spanned<A::Expr>,
    mut cases: Vec<A::SwitchCase>,
    mut default: Option<Vec<A::Spanned<A::Stmt>>>,
    span: Span,
    facts: &TargetFacts,
    diags: &mut Vec<Diagnostic>,
    ctx: &mut InferStack,
) -> (Vec<A::Spanned<A::Stmt>>, bool) {
    for c in &mut cases {
        c.body = strip_stmts(std::mem::take(&mut c.body), facts, diags, ctx);
    }
    if let Some(d) = default.as_mut() {
        *d = strip_stmts(std::mem::take(d), facts, diags, ctx);
    }
    if is_target_scrutinee(&scrutinee.node) {
        match eval_pred(&scrutinee.node, facts) {
            Ok(value) => {
                let keys: Vec<(A::Pattern, Option<A::Spanned<A::Expr>>)> = cases
                    .iter()
                    .map(|c| (c.pattern.clone(), c.guard.clone()))
                    .collect();
                match decide_switch(&value, &keys, default.is_some(), facts) {
                    SwitchDecision::Taken(i) => {
                        if !branch_declares(&cases[i].body) {
                            let body = std::mem::take(&mut cases[i].body);
                            let diverges = stmts_diverge(&body);
                            return (body, diverges);
                        }
                        for (j, c) in cases.iter_mut().enumerate() {
                            if j != i {
                                c.body = Vec::new();
                            }
                        }
                        default = Some(Vec::new());
                    }
                    SwitchDecision::Default => {
                        let d = default.clone().unwrap_or_default();
                        if !branch_declares(&d) {
                            let diverges = stmts_diverge(&d);
                            return (d, diverges);
                        }
                        for c in &mut cases {
                            c.body = Vec::new();
                        }
                        default = Some(Vec::new());
                    }
                    SwitchDecision::Empty => {
                        return (Vec::new(), false);
                    }
                    SwitchDecision::Fallback => {}
                }
            }
            Err(err) => {
                diags.push(eval_err_diag(&err, scrutinee.span, "switch scrutinee"));
            }
        }
    }
    let s = scrutinee.span;
    strip_expr(&mut scrutinee.node, s, facts, diags, ctx);
    for c in &mut cases {
        if let Some(g) = c.guard.as_mut() {
            let gs = g.span;
            strip_expr(&mut g.node, gs, facts, diags, ctx);
        }
    }
    (
        vec![A::sp(
            A::Stmt::Switch {
                scrutinee,
                cases,
                default,
            },
            span,
        )],
        false,
    )
}

fn strip_stmt_inner(stmt: &mut A::Stmt, facts: &TargetFacts, diags: &mut Vec<Diagnostic>, ctx: &mut InferStack) {
    match stmt {
        A::Stmt::Var { value, .. } => {
            let s = value.span;
            strip_expr(&mut value.node, s, facts, diags, ctx);
        }
        A::Stmt::DestructureTuple { value, .. }
        | A::Stmt::DestructureRecord { value, .. }
        | A::Stmt::DestructureArray { value, .. } => {
            let s = value.span;
            strip_expr(&mut value.node, s, facts, diags, ctx);
        }
        A::Stmt::Assign { target, value, .. } => {
            let s = target.span;
            strip_expr(&mut target.node, s, facts, diags, ctx);
            let s = value.span;
            strip_expr(&mut value.node, s, facts, diags, ctx);
        }
        A::Stmt::Expr(e) | A::Stmt::Assert(e) => {
            let s = e.span;
            strip_expr(&mut e.node, s, facts, diags, ctx);
        }
        A::Stmt::If {
            cond,
            then: then_block,
            otherwise,
        } => {
            match cond {
                A::IfCond::Expr(e) => {
                    let s = e.span;
                    strip_expr(&mut e.node, s, facts, diags, ctx);
                }
                A::IfCond::Let { value, .. } => {
                    let s = value.span;
                    strip_expr(&mut value.node, s, facts, diags, ctx);
                }
            }
            strip_block_stmts(then_block, facts, diags, ctx);
            if let Some(other) = otherwise {
                *other = rebuild_else(Some(std::mem::replace(other, A::Else::Block(A::Block { attrs: Vec::new(), stmts: Vec::new() }))), facts, diags, ctx).unwrap_or(A::Else::Block(A::Block { attrs: Vec::new(), stmts: Vec::new() }));
            }
        }
        A::Stmt::For { iter, body, .. } => {
            let s = iter.span;
            strip_expr(&mut iter.node, s, facts, diags, ctx);
            strip_block_stmts(body, facts, diags, ctx);
        }
        A::Stmt::While { cond, body } | A::Stmt::DoWhile { cond, body } => {
            let s = cond.span;
            strip_expr(&mut cond.node, s, facts, diags, ctx);
            strip_block_stmts(body, facts, diags, ctx);
        }
        A::Stmt::Switch {
            scrutinee,
            cases,
            default,
        } => {
            for c in cases.iter_mut() {
                if let Some(g) = c.guard.as_mut() {
                    let s = g.span;
                    strip_expr(&mut g.node, s, facts, diags, ctx);
                }
                c.body = strip_stmts(std::mem::take(&mut c.body), facts, diags, ctx);
            }
            if let Some(d) = default {
                *d = strip_stmts(std::mem::take(d), facts, diags, ctx);
            }
            let s = scrutinee.span;
            strip_expr(&mut scrutinee.node, s, facts, diags, ctx);
        }
        A::Stmt::Return(e) | A::Stmt::Throw(e) => {
            if let Some(e) = e {
                let s = e.span;
                strip_expr(&mut e.node, s, facts, diags, ctx);
            }
        }
        A::Stmt::Defer(b) | A::Stmt::UnsafeBlock(b) => {
            strip_block_stmts(b, facts, diags, ctx);
        }
        A::Stmt::ArenaBlock { arena, body } => {
            let s = arena.span;
            strip_expr(&mut arena.node, s, facts, diags, ctx);
            strip_block_stmts(body, facts, diags, ctx);
        }
        A::Stmt::Guard {
            value, otherwise, ..
        } => {
            let s = value.span;
            strip_expr(&mut value.node, s, facts, diags, ctx);
            strip_block_stmts(otherwise, facts, diags, ctx);
        }
        A::Stmt::Try {
            body,
            catch,
            finally,
        } => {
            strip_block_stmts(body, facts, diags, ctx);
            if let Some((_, b)) = catch {
                strip_block_stmts(b, facts, diags, ctx);
            }
            if let Some(b) = finally {
                strip_block_stmts(b, facts, diags, ctx);
            }
        }
        A::Stmt::Slot { body, .. } => {
            strip_block_stmts(body, facts, diags, ctx);
        }
        A::Stmt::Spread { value, .. } => {
            let s = value.span;
            strip_expr(&mut value.node, s, facts, diags, ctx);
        }
        _ => {}
    }
}

fn strip_switch_expr_body(
    body: &mut A::SwitchExprBody,
    facts: &TargetFacts,
    diags: &mut Vec<Diagnostic>,
    ctx: &mut InferStack,
) {
    match body {
        A::SwitchExprBody::Expr(e) => {
            let s = e.span;
            strip_expr(&mut e.node, s, facts, diags, ctx);
        }
        A::SwitchExprBody::Block(b) => {
            strip_block_stmts(b, facts, diags, ctx);
        }
    }
}

fn strip_expr(expr: &mut A::Expr, span: Span, facts: &TargetFacts, diags: &mut Vec<Diagnostic>, ctx: &mut InferStack) {
    if matches!(expr, A::Expr::Switch { .. }) {
        strip_switch_expr(expr, span, facts, diags, ctx);
        return;
    }
    let implicit_callee: Option<(String, Span)> = match expr {
        A::Expr::Call { callee, .. } => match &callee.node {
            A::Expr::ImplicitMember(path) if path.len() == 1 => {
                Some((path[0].to_string(), callee.span))
            }
            _ => None,
        },
        _ => None,
    };
    if let Some((name, cspan)) = implicit_callee {
        let found = infer_search(ctx, &name, true);
        let resolved: Option<(String, InferMethod)> = match &found {
            Some(m) if m.len() == 1 => match &m[0] {
                InferMatch::Catalog {
                    name: cat,
                    method,
                } => Some((cat.clone(), method.clone())),
                InferMatch::Enum { .. } => None,
            },
            _ => None,
        };
        if let Some(matches) = &found
            && matches.len() > 1
        {
            infer_ambiguous_diag(&name, matches, cspan, diags);
        }
        if let A::Expr::Call {
            callee,
            args,
            trailing,
            ..
        } = expr
        {
            if let Some((cat, method)) = &resolved {
                callee.node = qualified_member(cspan, cat, &name);
                for (i, a) in args.iter_mut().enumerate() {
                    let reg_enum = method
                        .reg_enum
                        .clone()
                        .filter(|_| method.kinds.get(i).is_some_and(|k| *k == "reg" || *k == "vreg"));
                    let arg_implicit: Option<String> = if reg_enum.is_some() {
                        match &a.value.node {
                            A::Expr::ImplicitMember(path) if path.len() == 1 => {
                                Some(path[0].to_string())
                            }
                            _ => None,
                        }
                    } else {
                        None
                    };
                    if let (Some(reg), Some(argname)) = (reg_enum, &arg_implicit) {
                        a.value.node = qualified_member(a.value.span, &reg, argname);
                    } else {
                        let s = a.value.span;
                        strip_expr(&mut a.value.node, s, facts, diags, ctx);
                    }
                }
            } else {
                for a in args.iter_mut() {
                    let s = a.value.span;
                    strip_expr(&mut a.value.node, s, facts, diags, ctx);
                }
            }
            if let Some(b) = trailing {
                strip_block_stmts(b, facts, diags, ctx);
            }
        }
        return;
    }
    let implicit_name: Option<String> = match expr {
        A::Expr::ImplicitMember(path) if path.len() == 1 => Some(path[0].to_string()),
        _ => None,
    };
    if let Some(name) = implicit_name {
        if !is_target_field(&name)
            && let Some(matches) = infer_search(ctx, &name, false)
        {
            if matches.len() == 1 {
                let q = matches[0].qualifier().to_string();
                *expr = qualified_member(span, &q, &name);
            } else {
                infer_ambiguous_diag(&name, &matches, span, diags);
            }
        }
        return;
    }
    match expr {
        A::Expr::Array(items) => {
            for i in items {
                let s = i.expr.span;
                strip_expr(&mut i.expr.node, s, facts, diags, ctx);
            }
        }
        A::Expr::Record(entries) => {
            for e in entries {
                let v = e.value_mut();
                let s = v.span;
                strip_expr(&mut v.node, s, facts, diags, ctx);
            }
        }
        A::Expr::MapLiteral(entries) => {
            for e in entries {
                let v = e.value_mut();
                let s = v.span;
                strip_expr(&mut v.node, s, facts, diags, ctx);
            }
        }
        A::Expr::Binary { lhs, rhs, .. } => {
            let s = lhs.span;
            strip_expr(&mut lhs.node, s, facts, diags, ctx);
            let s = rhs.span;
            strip_expr(&mut rhs.node, s, facts, diags, ctx);
        }
        A::Expr::Unary { rhs, .. } => {
            let s = rhs.span;
            strip_expr(&mut rhs.node, s, facts, diags, ctx);
        }
        A::Expr::Postfix { expr: e, .. } => {
            let s = e.span;
            strip_expr(&mut e.node, s, facts, diags, ctx);
        }
        A::Expr::Ternary {
            cond,
            then,
            otherwise,
        } => {
            let s = cond.span;
            strip_expr(&mut cond.node, s, facts, diags, ctx);
            let s = then.span;
            strip_expr(&mut then.node, s, facts, diags, ctx);
            let s = otherwise.span;
            strip_expr(&mut otherwise.node, s, facts, diags, ctx);
        }
        A::Expr::Coalesce { lhs, rhs } => {
            let s = lhs.span;
            strip_expr(&mut lhs.node, s, facts, diags, ctx);
            let s = rhs.span;
            strip_expr(&mut rhs.node, s, facts, diags, ctx);
        }
        A::Expr::Range { lo, hi, .. } => {
            let s = lo.span;
            strip_expr(&mut lo.node, s, facts, diags, ctx);
            let s = hi.span;
            strip_expr(&mut hi.node, s, facts, diags, ctx);
        }
        A::Expr::Call {
            callee,
            args,
            trailing,
            ..
        } => {
            let s = callee.span;
            strip_expr(&mut callee.node, s, facts, diags, ctx);
            for a in args {
                let s = a.value.span;
                strip_expr(&mut a.value.node, s, facts, diags, ctx);
            }
            if let Some(b) = trailing {
                strip_block_stmts(b, facts, diags, ctx);
            }
        }
        A::Expr::New { args, .. } => {
            for a in args {
                let s = a.value.span;
                strip_expr(&mut a.value.node, s, facts, diags, ctx);
            }
        }
        A::Expr::Index { base, index } => {
            let s = base.span;
            strip_expr(&mut base.node, s, facts, diags, ctx);
            let s = index.span;
            strip_expr(&mut index.node, s, facts, diags, ctx);
        }
        A::Expr::Member { base, .. } => {
            let s = base.span;
            strip_expr(&mut base.node, s, facts, diags, ctx);
        }
        A::Expr::Cast { expr: e, .. } | A::Expr::Is { base: e, .. } => {
            let s = e.span;
            strip_expr(&mut e.node, s, facts, diags, ctx);
        }
        A::Expr::Macro { args, .. } => {
            for a in args {
                let s = a.span;
                strip_expr(&mut a.node, s, facts, diags, ctx);
            }
        }
        A::Expr::Closure { body, .. } => match body {
            A::FnBody::Block(b) => {
                strip_block_stmts(b, facts, diags, ctx);
            }
            A::FnBody::Expr(e) => {
                let s = e.span;
                strip_expr(&mut e.node, s, facts, diags, ctx);
            }
        },
        A::Expr::Interp(parts) => {
            for p in parts {
                if let A::InterpPart::Expr(e) = p {
                    let s = e.span;
                    strip_expr(&mut e.node, s, facts, diags, ctx);
                }
            }
        }
        A::Expr::Tuple(items) => {
            for i in items {
                let s = i.span;
                strip_expr(&mut i.node, s, facts, diags, ctx);
            }
        }
        A::Expr::TupleGet { base, .. } => {
            let s = base.span;
            strip_expr(&mut base.node, s, facts, diags, ctx);
        }
        A::Expr::Await(e) | A::Expr::Propagate(e) => {
            let s = e.span;
            strip_expr(&mut e.node, s, facts, diags, ctx);
        }
        A::Expr::UnsafeBlock(b) => {
            strip_block_stmts(b, facts, diags, ctx);
        }
        A::Expr::OptChain { base, .. } => {
            let s = base.span;
            strip_expr(&mut base.node, s, facts, diags, ctx);
        }
        A::Expr::OptCall { base, args, .. } => {
            let s = base.span;
            strip_expr(&mut base.node, s, facts, diags, ctx);
            for a in args {
                let s = a.value.span;
                strip_expr(&mut a.value.node, s, facts, diags, ctx);
            }
        }
        _ => {}
    }
    if let A::Expr::Member { base, field } = expr
        && matches!(&base.node, A::Expr::Ident(n) if is_catalog_root(n, "Target"))
    {
        let field = field.to_string();
        match target_literal_expr(&field, facts, span) {
            Some(lit) => *expr = lit,
            None => {
                diags.push(
                    Diagnostic::new(Code::E123, format!("unknown `Target.{field}`"))
                        .with_span(span)
                        .with_hint(
                            "use Target.arch, Target.os, Target.pointerBits, Target.level, Target.hasThreads, Target.isTest, Target.isX86_64, or Target.isAarch64",
                        ),
                );
            }
        }
    }
}

fn strip_switch_expr(
    expr: &mut A::Expr,
    span: Span,
    facts: &TargetFacts,
    diags: &mut Vec<Diagnostic>,
    ctx: &mut InferStack,
) {
    let owned = std::mem::replace(expr, A::Expr::Bool(true));
    let A::Expr::Switch {
        scrutinee,
        mut cases,
        mut default,
    } = owned
    else {
        *expr = owned;
        return;
    };
    let mut scrutinee = scrutinee;
    for c in &mut cases {
        strip_switch_expr_body(&mut c.body, facts, diags, ctx);
    }
    if let Some(d) = default.as_mut() {
        strip_switch_expr_body(d, facts, diags, ctx);
    }
    let mut replacement: Option<A::Expr> = None;
    let mut fallback = true;
    if is_target_scrutinee(&scrutinee.node) {
        match eval_pred(&scrutinee.node, facts) {
            Ok(value) => {
                let keys: Vec<(A::Pattern, Option<A::Spanned<A::Expr>>)> = cases
                    .iter()
                    .map(|c| (c.pattern.clone(), c.guard.clone()))
                    .collect();
                match decide_switch(&value, &keys, default.is_some(), facts) {
                    SwitchDecision::Taken(i) => {
                        if let A::SwitchExprBody::Expr(e) = &cases[i].body {
                            replacement = Some(e.node.clone());
                            fallback = false;
                        }
                    }
                    SwitchDecision::Default => {
                        if let Some(A::SwitchExprBody::Expr(e)) = &default {
                            replacement = Some(e.node.clone());
                            fallback = false;
                        }
                    }
                    SwitchDecision::Empty => {
                        diags.push(
                            Diagnostic::new(
                                Code::E108,
                                "switch on a `Target` value has no matching case",
                            )
                            .with_span(span)
                            .with_hint("add a default case"),
                        );
                        fallback = false;
                    }
                    SwitchDecision::Fallback => {}
                }
            }
            Err(err) => {
                diags.push(eval_err_diag(&err, scrutinee.span, "switch scrutinee"));
            }
        }
    }
    if let Some(e) = replacement {
        *expr = e;
        return;
    }
    if fallback {
        let s = scrutinee.span;
        strip_expr(&mut scrutinee.node, s, facts, diags, ctx);
        for c in &mut cases {
            if let Some(g) = c.guard.as_mut() {
                let gs = g.span;
                strip_expr(&mut g.node, gs, facts, diags, ctx);
            }
        }
    }
    *expr = A::Expr::Switch {
        scrutinee,
        cases,
        default,
    };
}

#[cfg(test)]
mod target_strip_tests {
    use super::*;

    fn facts() -> TargetFacts {
        TargetFacts {
            arch: "X86_64".to_string(),
            os: "Linux".to_string(),
            pointer_bits: 64,
            level: 3,
            has_threads: true,
            is_test: false,
        }
    }

    fn parse(src: &str) -> A::Module {
        Parser::parse_module(src).expect("parse")
    }

    fn fn_decl<'a>(m: &'a A::Module, name: &str) -> &'a A::FnDecl {
        for d in m.decls.iter() {
            if let A::Decl::Fn(f) = &d.node
                && &*f.name == name
            {
                return f;
            }
        }
        panic!("fn {name} not found");
    }

    fn block_stmts<'a>(f: &'a A::FnDecl) -> &'a [A::Spanned<A::Stmt>] {
        match &f.body {
            A::FnBody::Block(b) => &b.stmts,
            A::FnBody::Expr(_) => panic!("expected block body"),
        }
    }

    #[test]
    fn target_attr_drops_and_keeps() {
        let mut m = parse(
            "#[Target(Target.isAarch64)] fn Dead(): Int { return 1; }\n#[Target(.isX86_64 && Target.pointerBits == 64)] fn Live(): Int { return 2; }\nfn Main(): Int { return Live(); }\n",
        );
        let diags = strip_target(&mut m, &facts());
        assert!(diags.is_empty(), "{diags:?}");
        let names: Vec<String> = m
            .decls
            .iter()
            .filter_map(|d| match &d.node {
                A::Decl::Fn(f) => Some(f.name.to_string()),
                _ => None,
            })
            .collect();
        assert_eq!(names, vec!["Live".to_string(), "Main".to_string()]);
        assert!(
            fn_decl(&m, "Live")
                .attrs
                .iter()
                .all(|a| &*a.name != "Target")
        );
    }

    #[test]
    fn if_splice_and_live_rewrite() {
        let mut m = parse(
            "fn F(): Int { if (.arch == .X86_64) { return 1; } else { return 2; } }\nfn G(): Int { return Target.pointerBits; }\nfn H(): Int { if (Target.level >= 2 && Target.isX86_64) { return 7; } return 0; }\nfn M(flag: Bool): Int { if (flag && Target.isX86_64) { return 1; } return 0; }\n",
        );
        let diags = strip_target(&mut m, &facts());
        assert!(diags.is_empty(), "{diags:?}");
        let f = block_stmts(fn_decl(&m, "F"));
        assert_eq!(f.len(), 1);
        assert!(matches!(&f[0].node, A::Stmt::Return(Some(e)) if matches!(e.node, A::Expr::Int(1))));
        let g = block_stmts(fn_decl(&m, "G"));
        assert!(matches!(&g[0].node, A::Stmt::Return(Some(e)) if matches!(e.node, A::Expr::Int(64))));
        let h = block_stmts(fn_decl(&m, "H"));
        assert_eq!(h.len(), 1);
        assert!(matches!(&h[0].node, A::Stmt::Return(Some(e)) if matches!(e.node, A::Expr::Int(7))));
        let mm = block_stmts(fn_decl(&m, "M"));
        match &mm[0].node {
            A::Stmt::If {
                cond: A::IfCond::Expr(e),
                ..
            } => match &e.node {
                A::Expr::Binary { rhs, .. } => {
                    assert!(matches!(rhs.node, A::Expr::Bool(true)));
                }
                other => panic!("unexpected cond {other:?}"),
            },
            other => panic!("unexpected stmt {other:?}"),
        }
    }

    #[test]
    fn switch_stmt_and_expr_splice() {
        let mut m = parse(
            "fn F(): Int { let x = 0; switch (Target.os) { case .macOS: x = 2; case .Linux: x = 1; } return x; }\nfn G(): Int { return switch (Target.arch) { case .Aarch64: 2, case .X86_64: 1, default: 0 }; }\n",
        );
        let diags = strip_target(&mut m, &facts());
        assert!(diags.is_empty(), "{diags:?}");
        let f = block_stmts(fn_decl(&m, "F"));
        assert_eq!(f.len(), 3, "{f:?}");
        assert!(matches!(&f[1].node, A::Stmt::Assign { value, .. } if matches!(value.node, A::Expr::Int(1))));
        let g = block_stmts(fn_decl(&m, "G"));
        assert!(matches!(&g[0].node, A::Stmt::Return(Some(e)) if matches!(e.node, A::Expr::Int(1))));
    }

    #[test]
    fn switch_expr_no_match_is_e108() {
        let mut m = parse(
            "fn Bad(): Int { return switch (Target.os) { case .macOS: 2 }; }\n",
        );
        let diags = strip_target(&mut m, &facts());
        assert!(
            diags.iter().any(|d| d.code == Code::E108),
            "{diags:?}"
        );
    }

    #[test]
    fn unknown_target_member_is_e123() {
        let mut m = parse("#[Target(Target.nope)] fn F(): Int { return 1; }\n");
        let diags = strip_target(&mut m, &facts());
        assert!(
            diags.iter().any(|d| d.code == Code::E123),
            "{diags:?}"
        );
        let mut m = parse("fn F(): Int { return Target.nope; }\n");
        let diags = strip_target(&mut m, &facts());
        assert!(
            diags.iter().any(|d| d.code == Code::E123),
            "{diags:?}"
        );
    }

    #[test]
    fn embed_string_expands_and_rejects_non_utf8() {
        let dir = std::env::temp_dir().join(format!(
            "rnx-embed-string-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("note.txt"), "hello text").unwrap();
        std::fs::write(dir.join("bad.bin"), [0xffu8, 0xfe]).unwrap();
        let mut m = parse(
            "fn F(): String { return EmbedString!(\"note.txt\"); }\nfn G(): String { return EmbedString!(\"bad.bin\"); }\n",
        );
        let mut opts = MacroOptions::new(dir.clone());
        let diags = expand_syntax(&mut m, &mut opts);
        let f = block_stmts(fn_decl(&m, "F"));
        match &f[0].node {
            A::Stmt::Return(Some(e)) => {
                assert_eq!(as_str_lit(&e.node).as_deref(), Some("hello text"));
            }
            other => panic!("unexpected stmt {other:?}"),
        }
        assert!(
            diags.iter().any(|d| d.code == Code::E122),
            "{diags:?}"
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }

    fn call_parts<'a>(e: &'a A::Expr) -> (&'a A::Spanned<A::Expr>, &'a [A::CallArg]) {
        match e {
            A::Expr::Call { callee, args, .. } => (callee, args),
            other => panic!("expected call, got {other:?}"),
        }
    }

    fn qualified(e: &A::Expr) -> (String, String) {
        match e {
            A::Expr::Member { base, field } => match &base.node {
                A::Expr::Ident(root) => (root.to_string(), field.to_string()),
                other => panic!("expected ident base, got {other:?}"),
            },
            other => panic!("expected qualified member, got {other:?}"),
        }
    }

    #[test]
    fn infer_from_rewrites_every_implicit_call_in_scope() {
        let mut m = parse(
            "#[InferFrom(.X86_64)] fn F(): Int { unsafe { .mov(.Rax, 7); .mov(.Rcx, 0); .cpuid(); return .read(.Rbx); } }\n",
        );
        let diags = strip_target(&mut m, &facts());
        assert!(diags.is_empty(), "{diags:?}");
        let stmts = block_stmts(fn_decl(&m, "F"));
        let b = match &stmts[0].node {
            A::Stmt::UnsafeBlock(b) => b,
            other => panic!("expected unsafe block, got {other:?}"),
        };
        let callees: Vec<(String, String)> = b
            .stmts
            .iter()
            .filter_map(|s| match &s.node {
                A::Stmt::Expr(e) => match &e.node {
                    A::Expr::Call { callee, .. } => Some(qualified(&callee.node)),
                    _ => None,
                },
                A::Stmt::Return(Some(e)) => match &e.node {
                    A::Expr::Call { callee, .. } => Some(qualified(&callee.node)),
                    _ => None,
                },
                _ => None,
            })
            .collect();
        assert_eq!(
            callees,
            vec![
                ("X86Asm".to_string(), "mov".to_string()),
                ("X86Asm".to_string(), "mov".to_string()),
                ("X86Asm".to_string(), "cpuid".to_string()),
                ("X86Asm".to_string(), "read".to_string()),
            ]
        );
    }

    #[test]
    fn infer_from_fn_level_rewrites_implicit_call() {
        let mut m = parse(
            "#[InferFrom(.X86_64)] fn F(): Int { .mov(.Rax, 7); return 0; }\n",
        );
        let diags = strip_target(&mut m, &facts());
        assert!(diags.is_empty(), "{diags:?}");
        let stmts = block_stmts(fn_decl(&m, "F"));
        let expr = match &stmts[0].node {
            A::Stmt::Expr(e) => &e.node,
            other => panic!("expected expr stmt, got {other:?}"),
        };
        let (callee, args) = call_parts(expr);
        assert_eq!(qualified(&callee.node), ("X86Asm".to_string(), "mov".to_string()));
        assert_eq!(
            qualified(&args[0].value.node),
            ("Reg".to_string(), "Rax".to_string())
        );
    }

    #[test]
    fn infer_from_unsafe_block_rewrites_implicit_call() {
        let mut m = parse(
            "fn F(): Int { #[InferFrom(.X86_64)] unsafe { .mov(.Rax, 7); } return 0; }\n",
        );
        let diags = strip_target(&mut m, &facts());
        assert!(diags.is_empty(), "{diags:?}");
        let stmts = block_stmts(fn_decl(&m, "F"));
        let b = match &stmts[0].node {
            A::Stmt::UnsafeBlock(b) => b,
            other => panic!("expected unsafe block, got {other:?}"),
        };
        assert_eq!(b.attrs.len(), 1);
        assert_eq!(&*b.attrs[0].name, "InferFrom");
        let expr = match &b.stmts[0].node {
            A::Stmt::Expr(e) => &e.node,
            other => panic!("expected expr stmt, got {other:?}"),
        };
        let (callee, args) = call_parts(expr);
        assert_eq!(qualified(&callee.node), ("X86Asm".to_string(), "mov".to_string()));
        assert_eq!(
            qualified(&args[0].value.node),
            ("Reg".to_string(), "Rax".to_string())
        );
    }

    #[test]
    fn unsupported_block_attr_is_e108() {
        let mut m = parse("fn F(): Int { #[Bogus] unsafe { } return 0; }\n");
        let diags = strip_target(&mut m, &facts());
        assert!(
            diags.iter().any(|d| d.code == Code::E108),
            "{diags:?}"
        );
    }

    #[test]
    fn infer_from_ambiguous_name_is_e108() {
        let mut m = parse(
            "#[InferFrom(Msrs, SysRegs)] fn F(): Int { .read(1); return 0; }\n",
        );
        let diags = strip_target(&mut m, &facts());
        assert!(
            diags.iter().any(|d| d.code == Code::E108
                && d.message.contains("ambiguous")
                && d.message.contains("Msrs")
                && d.message.contains("SysRegs")),
            "{diags:?}"
        );
        let stmts = block_stmts(fn_decl(&m, "F"));
        let expr = match &stmts[0].node {
            A::Stmt::Expr(e) => &e.node,
            other => panic!("expected expr stmt, got {other:?}"),
        };
        let (callee, _) = call_parts(expr);
        assert!(
            matches!(&callee.node, A::Expr::ImplicitMember(path) if path.len() == 1 && &*path[0] == "read"),
            "{:?}",
            callee.node
        );
    }
}
