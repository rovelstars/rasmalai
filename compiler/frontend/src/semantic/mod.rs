use crate::ast::*;
use diagnostics::{decl_file, tag_new, Code, DeclFiles, Diagnostic, Span};
use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::sync::Arc;

mod lints;
mod walker;

use self::lints::{check_cyclic_defaults, check_w104, check_w108, check_w109, deprecated_message, has_must_use};

pub fn check(module: &Module) -> Vec<Diagnostic> {
    check_with_files(module, &DeclFiles::new())
}

pub fn check_with_files(module: &Module, files: &DeclFiles) -> Vec<Diagnostic> {
    check_with_files_and_surface(module, files, None)
}

pub fn check_with_files_and_surface(
    module: &Module,
    files: &DeclFiles,
    cabi_surface: Option<&Path>,
) -> Vec<Diagnostic> {
    check_with_files_surface_misuse(module, files, cabi_surface, false)
}

pub fn check_with_files_and_surface_cached(
    module: &Module,
    files: &DeclFiles,
    cabi_surface: Option<&Path>,
    taint: &mut crate::unsafe_taint::TaintCache,
    scope: &mut ScopeCache,
    changed: Option<&std::collections::BTreeSet<String>>,
) -> Vec<Diagnostic> {
    check_with_files_surface_misuse_inner(
        module,
        files,
        cabi_surface,
        false,
        Some((taint, changed)),
        Some((scope, changed)),
    )
}

pub fn check_with_files_surface_misuse(
    module: &Module,
    files: &DeclFiles,
    cabi_surface: Option<&Path>,
    surface_misuse: bool,
) -> Vec<Diagnostic> {
    check_with_files_surface_misuse_inner(module, files, cabi_surface, surface_misuse, None, None)
}

fn check_with_files_surface_misuse_inner(
    module: &Module,
    files: &DeclFiles,
    cabi_surface: Option<&Path>,
    surface_misuse: bool,
    mut taint: Option<(
        &mut crate::unsafe_taint::TaintCache,
        Option<&std::collections::BTreeSet<String>>,
    )>,
    mut scope: Option<(&mut ScopeCache, Option<&std::collections::BTreeSet<String>>)>,
) -> Vec<Diagnostic> {
    let trace = std::env::var_os("RNX_DEV_TRACE").is_some();
    let mut step = trace.then(std::time::Instant::now);
    let mut diags = Vec::new();
    for decl in module.decls.iter() {
        if let Decl::Class { name, members, .. } = &decl.node {
            let from = diags.len();
            check_w104(name, members, &mut diags);
            check_w109(name, members, &mut diags);
            tag_new(&mut diags, from, decl_file(files, decl.span));
        }
    }
    crate::modules::trace_step(&mut step, "sem w104/w109");
    check_w108(module, &mut diags, files);
    check_cyclic_defaults(module, &mut diags, files);
    crate::modules::trace_step(&mut step, "sem cyclic");
    check_scopes(module, &mut diags, files, scope.take());
    crate::modules::trace_step(&mut step, "sem scopes");
    check_export_cabi(module, &mut diags, files, cabi_surface, surface_misuse);
    crate::modules::trace_step(&mut step, "sem cabi");
    let taint_from = diags.len();
    match taint.take() {
        Some((cache, changed)) => diags.extend(crate::unsafe_taint::check_module_cached(
            module, cache, changed,
        )),
        None => diags.extend(crate::unsafe_taint::check_module(module)),
    }
    crate::modules::trace_step(&mut step, "sem taint");
    for d in &mut diags[taint_from..] {
        if d.file.is_none()
            && let Some(span) = d.span
            && let Some(path) = decl_file(files, span) {
                d.file = Some(path);
            }
    }
    diags.sort_by(|a, b| {
        a.code
            .as_str()
            .cmp(b.code.as_str())
            .then(a.message.cmp(&b.message))
    });
    diags
}
pub(crate) const SCOPE_BUILTINS: &[&str] = &[
    "assert",
    "typeOf",
    "sizeof",
    "alignof",
    "offsetof",
    "Pointer",
    "Address",
    "CPU",
    "__testCheck",
];

pub(crate) fn scope_builtin(name: &str) -> bool {
    if SCOPE_BUILTINS.contains(&name) {
        return true;
    }
    if matches!(name, "IO" | "Thread" | "ThreadPool") {
        return crate::modules::selected_prelude().is_none() || crate::prelude::provides(name);
    }
    false
}

fn starts_uppercase(name: &str) -> bool {
    name.chars().next().is_some_and(|c| c.is_ascii_uppercase())
}

fn canon_ty<'a>(name: &'a str) -> Cow<'a, str> {
    match crate::prelude::short_name(name) {
        "Char" => Cow::Borrowed("String"),
        "Float64" => Cow::Borrowed("Float"),
        "FastFloat64" => Cow::Borrowed("FastFloat"),
        short => Cow::Borrowed(short),
    }
}

const REMOVED_TYPES: &[(&str, &str)] = &[("Str", "String"), ("Poll", "Promise")];

fn is_removed_poll_base(e: &Expr) -> bool {
    matches!(e, Expr::Ident(n) if &**n == "Poll")
}

fn first_generic_arg(ty: &str) -> Option<String> {
    let start = ty.find('<')?;
    let end = ty.rfind('>')?;
    if end <= start + 1 {
        return None;
    }
    let inner = &ty[start + 1..end];
    let mut depth = 0usize;
    let mut seg_start = 0usize;
    let mut first: Option<&str> = None;
    for (i, &b) in inner.as_bytes().iter().enumerate() {
        match b {
            b'<' => depth += 1,
            b'>' => depth = depth.saturating_sub(1),
            b',' if depth == 0 => {
                let seg = inner[seg_start..i].trim();
                if seg.is_empty() {
                    return None;
                }
                if first.is_none() {
                    first = Some(seg);
                }
                seg_start = i + 1;
            }
            _ => {}
        }
    }
    let seg = inner[seg_start..].trim();
    if seg.is_empty() {
        return None;
    }
    Some(first.unwrap_or(seg).to_string())
}

pub(crate) fn array_element(ty: &str) -> Option<String> {
    if crate::prelude::short_name(ty) != "Array" {
        return None;
    }
    first_generic_arg(ty)
}


fn result_payload(ty: &str) -> Option<String> {
    if crate::prelude::short_name(ty) != "Result" {
        return None;
    }
    first_generic_arg(ty)
}

fn builtin_method_sig(base_ty: &str, method: &str) -> Option<(usize, Cow<'static, [Cow<'static, str>]>, Option<Cow<'static, str>>)> {
    let base = crate::prelude::short_name(base_ty);
    let sig: (usize, Cow<'static, [Cow<'static, str>]>, Option<Cow<'static, str>>) = match (base, method) {
        ("String", "length") => (0, Cow::Borrowed(&[]), Some(Cow::Borrowed("Int"))),
        ("String", "len") => (0, Cow::Borrowed(&[]), Some(Cow::Borrowed("Int"))),
        ("String", "slice") => (2, Cow::Borrowed(&[Cow::Borrowed("Int"), Cow::Borrowed("Int")]), Some(Cow::Borrowed("String"))),
        ("String", "indexOf") => (1, Cow::Borrowed(&[Cow::Borrowed("String")]), Some(Cow::Borrowed("Int"))),
        ("String", "trim") => (0, Cow::Borrowed(&[]), Some(Cow::Borrowed("String"))),
        ("String", "concat") => (1, Cow::Borrowed(&[Cow::Borrowed("String")]), Some(Cow::Borrowed("String"))),
        ("String", "charCodeAt") => (1, Cow::Borrowed(&[Cow::Borrowed("Int")]), Some(Cow::Borrowed("Int"))),
        ("Int", "toString") => (0, Cow::Borrowed(&[]), Some(Cow::Borrowed("String"))),
        ("Float", "toString") => (0, Cow::Borrowed(&[]), Some(Cow::Borrowed("String"))),
        ("Float", "toBits") => (0, Cow::Borrowed(&[]), Some(Cow::Borrowed("Int"))),
        ("Float", "asFast") => (0, Cow::Borrowed(&[]), Some(Cow::Borrowed("FastFloat"))),
        ("Float", "asStrict") => (0, Cow::Borrowed(&[]), Some(Cow::Borrowed("Float"))),
        ("Float64", "toString") => (0, Cow::Borrowed(&[]), Some(Cow::Borrowed("String"))),
        ("Float64", "toBits") => (0, Cow::Borrowed(&[]), Some(Cow::Borrowed("Int"))),
        ("Float64", "asFast") => (0, Cow::Borrowed(&[]), Some(Cow::Borrowed("FastFloat"))),
        ("Float64", "asStrict") => (0, Cow::Borrowed(&[]), Some(Cow::Borrowed("Float"))),
        ("FastFloat", "toString") => (0, Cow::Borrowed(&[]), Some(Cow::Borrowed("String"))),
        ("FastFloat", "toBits") => (0, Cow::Borrowed(&[]), Some(Cow::Borrowed("Int"))),
        ("FastFloat", "asFast") => (0, Cow::Borrowed(&[]), Some(Cow::Borrowed("FastFloat"))),
        ("FastFloat", "asStrict") => (0, Cow::Borrowed(&[]), Some(Cow::Borrowed("Float"))),
        ("FastFloat64", "toString") => (0, Cow::Borrowed(&[]), Some(Cow::Borrowed("String"))),
        ("FastFloat64", "toBits") => (0, Cow::Borrowed(&[]), Some(Cow::Borrowed("Int"))),
        ("FastFloat64", "asFast") => (0, Cow::Borrowed(&[]), Some(Cow::Borrowed("FastFloat"))),
        ("FastFloat64", "asStrict") => (0, Cow::Borrowed(&[]), Some(Cow::Borrowed("Float"))),
        ("Float32", "toString") => (0, Cow::Borrowed(&[]), Some(Cow::Borrowed("String"))),
        ("Float32", "toBits") => (0, Cow::Borrowed(&[]), Some(Cow::Borrowed("Int"))),
        ("Float32", "asFast") => (0, Cow::Borrowed(&[]), Some(Cow::Borrowed("FastFloat32"))),
        ("Float32", "asStrict") => (0, Cow::Borrowed(&[]), Some(Cow::Borrowed("Float32"))),
        ("FastFloat32", "toString") => (0, Cow::Borrowed(&[]), Some(Cow::Borrowed("String"))),
        ("FastFloat32", "toBits") => (0, Cow::Borrowed(&[]), Some(Cow::Borrowed("Int"))),
        ("FastFloat32", "asFast") => (0, Cow::Borrowed(&[]), Some(Cow::Borrowed("FastFloat32"))),
        ("FastFloat32", "asStrict") => (0, Cow::Borrowed(&[]), Some(Cow::Borrowed("Float32"))),
        ("Bool", "toString") => (0, Cow::Borrowed(&[]), Some(Cow::Borrowed("String"))),
        ("Array", "length") => (0, Cow::Borrowed(&[]), Some(Cow::Borrowed("Int"))),
        ("Array", "len") => (0, Cow::Borrowed(&[]), Some(Cow::Borrowed("Int"))),
        ("Array", "isEmpty") => (0, Cow::Borrowed(&[]), Some(Cow::Borrowed("Bool"))),
        ("Array", "push") => (1, Cow::Borrowed(&[]), None),
        ("Array", "pop") => (0, Cow::Borrowed(&[]), None),
        ("Result", "isOk") => (0, Cow::Borrowed(&[]), Some(Cow::Borrowed("Bool"))),
        ("Result", "isErr") => (0, Cow::Borrowed(&[]), Some(Cow::Borrowed("Bool"))),
        ("Result", "unwrap") => (0, Cow::Borrowed(&[]), result_payload(base_ty).map(Cow::Owned)),
        ("Result", "unwrapOr") => match result_payload(base_ty) {
            Some(payload) => (1, Cow::Owned(vec![Cow::Owned(payload.clone())]), Some(Cow::Owned(payload))),
            None => (1, Cow::Borrowed(&[]), None),
        },
        _ => return None,
    };
    Some(sig)
}

fn is_higher_order(base: &str, method: &str) -> bool {
    (base == "Array" || base == "Result") && method == "map"
        || (base == "Array" && method == "filter")
}

fn removed_replacement(name: &str) -> Option<&'static str> {
    REMOVED_TYPES.iter().find(|(old, _)| *old == name).map(|(_, new)| *new)
}

fn ty_name_into(out: &mut String, t: &Type) -> bool {
    if !t.union.is_empty() {
        for (i, m) in t.union.iter().enumerate() {
            if i > 0 {
                out.push_str(" | ");
            }
            if !ty_name_into(out, m) {
                return false;
            }
        }
        return true;
    }
    if t.fn_sig.is_some() || !t.tuple.is_empty() {
        return false;
    }
    let Some(base) = t.path.last() else {
        return false;
    };
    out.push_str(crate::prelude::short_name(base));
    if t.args.is_empty() {
        return true;
    }
    out.push('<');
    for (i, a) in t.args.iter().enumerate() {
        if i > 0 {
            out.push_str(", ");
        }
        if !ty_name_into(out, a) {
            return false;
        }
    }
    out.push('>');
    true
}

fn ty_name(t: &Type) -> Option<String> {
    let mut out = String::new();
    ty_name_into(&mut out, t).then_some(out)
}

fn array_elem(t: &Type) -> Option<String> {
    let last = t.path.last()?;
    if crate::prelude::short_name(last) != "Array" {
        return None;
    }
    t.args.first().and_then(ty_name)
}

fn promise_inner(ty: &str) -> Option<String> {
    if crate::prelude::short_name(ty) != "Promise" {
        return None;
    }
    let start = ty.find('<')?;
    let end = ty.rfind('>')?;
    if end <= start + 1 {
        return None;
    }
    let inner = ty[start + 1..end].trim();
    if inner.is_empty() {
        return None;
    }
    Some(inner.to_string())
}

struct VarInfo {
    ty: Option<String>,
    elem: Option<String>,
    mutable: bool,
}

struct ScopeCheck<'a> {
    module: &'a Module,
    globals: BTreeSet<Arc<str>>,
    consts: BTreeSet<Arc<str>>,
    let_names: BTreeSet<Arc<str>>,
    classes: BTreeSet<Arc<str>>,
    structs: BTreeSet<Arc<str>>,
    methods: BTreeMap<Arc<str>, BTreeMap<Arc<str>, (usize, usize)>>,
    statics: BTreeMap<Arc<str>, BTreeSet<Arc<str>>>,
    fields: BTreeMap<Arc<str>, BTreeSet<Arc<str>>>,
    field_types: BTreeMap<Arc<str>, BTreeMap<Arc<str>, String>>,
    current_class: Option<String>,
    known_types: BTreeSet<Arc<str>>,
    fn_rets: BTreeMap<Arc<str>, Option<String>>,
    runtime_any: BTreeSet<Arc<str>>,
    fn_arity: BTreeMap<Arc<str>, (usize, usize)>,
    ctors: BTreeMap<Arc<str>, (usize, usize)>,
    fn_params: BTreeMap<Arc<str>, Vec<(Arc<str>, Option<String>)>>,
    method_params: BTreeMap<Arc<str>, BTreeMap<Arc<str>, Vec<(Arc<str>, Option<String>)>>>,
    ctor_params: BTreeMap<Arc<str>, Vec<(Arc<str>, Option<String>)>>,
    ext_params: BTreeMap<Arc<str>, BTreeMap<Arc<str>, Vec<(Arc<str>, Option<String>)>>>,
    extensions: BTreeMap<Arc<str>, BTreeMap<Arc<str>, (usize, usize)>>,
    conforms: BTreeMap<Arc<str>, Vec<Arc<str>>>,
    variants: BTreeMap<Arc<str>, Arc<str>>,
    union_members: BTreeMap<Arc<str>, Vec<String>>,
    async_fns: BTreeSet<Arc<str>>,
    async_methods: BTreeMap<Arc<str>, BTreeSet<Arc<str>>>,
    deprecated_fns: BTreeMap<Arc<str>, String>,
    deprecated_types: BTreeMap<Arc<str>, String>,
    deprecated_methods: BTreeMap<String, String>,
    deprecated_fields: BTreeMap<String, String>,
    must_use_fns: BTreeSet<Arc<str>>,
    must_use_methods: BTreeSet<String>,
    frame_arena_locals: BTreeSet<Arc<str>>,
    scopes: Vec<BTreeMap<Arc<str>, VarInfo>>,
    used_prelude: BTreeSet<Arc<str>>,
    allow_this: bool,
    in_rootasm: bool,
    expected: Option<String>,
    enum_hint: Option<String>,
    stmt_span: Span,
    diags: Vec<Diagnostic>,
}
fn check_returns_for_fn(
    checker: &mut ScopeCheck,
    params: &[Param],
    ret: &Option<Type>,
    body: &FnBody,
    allow_this: bool,
    is_async: bool,
    sig_span: Span,
) {
    checker.walk_fn_body(params, ret, body, allow_this, is_async, sig_span);
}

fn let_names_decl(decl: &Decl, out: &mut BTreeSet<Arc<str>>) {
    match decl {
        Decl::Fn(f) => let_names_body(&f.body, out),
        Decl::Class { members, .. } | Decl::Struct { members, .. } => {
            for m in members {
                match &m.node {
                    ClassMember::Method(f) => let_names_body(&f.body, out),
                    ClassMember::Init { body: b, .. } => let_names_block(b, out),
                    ClassMember::Deinit(b) => let_names_block(b, out),
                    ClassMember::OnReload { body: b, .. } => let_names_block(b, out),
                    _ => {}
                }
            }
        }
        Decl::Stmt(st) => let_names_stmt(&st.node, out),
        _ => {}
    }
}

fn let_names_block(b: &Block, out: &mut BTreeSet<Arc<str>>) {
    for s in &b.stmts {
        let_names_stmt(&s.node, out);
    }
}
fn let_names_body(b: &FnBody, out: &mut BTreeSet<Arc<str>>) {
    match b {
        FnBody::Block(b) => let_names_block(b, out),
        FnBody::Expr(_) => {}
    }
}
fn let_names_stmt(s: &Stmt, out: &mut BTreeSet<Arc<str>>) {
    match s {
        Stmt::Var { name, .. } => {
            out.insert(name.clone());
        }
        Stmt::DestructureTuple { names, .. } => {
            for n in names {
                out.insert(n.clone());
            }
        }
        Stmt::DestructureArray { names, rest, .. } => {
            for n in names {
                out.insert(n.clone());
            }
            if let Some(r) = rest {
                out.insert(r.clone());
            }
        }
        Stmt::DestructureRecord { fields, rest, .. } => {
            for (_, local) in fields {
                out.insert(local.clone());
            }
            if let Some(r) = rest {
                out.insert(r.clone());
            }
        }
        Stmt::If { then, otherwise, .. } => {
            let_names_block(then, out);
            if let Some(e) = otherwise {
                match e {
                    Else::Block(b) => let_names_block(b, out),
                    Else::If(s) => let_names_stmt(&s.node, out),
                }
            }
        }
        Stmt::For { binding, body: b, .. } => {
            match binding {
                ForBinding::One(n) => {
                    out.insert(n.clone());
                }
                ForBinding::Many(ns) => {
                    for n in ns {
                        out.insert(n.clone());
                    }
                }
            }
            let_names_block(b, out);
        }
        Stmt::While { body: b, .. } | Stmt::DoWhile { body: b, .. } => let_names_block(b, out),
        Stmt::Switch { cases, default, .. } => {
            for c in cases {
                for s in &c.body {
                    let_names_stmt(&s.node, out);
                }
            }
            if let Some(d) = default {
                for s in d {
                    let_names_stmt(&s.node, out);
                }
            }
        }
        Stmt::Defer(b) | Stmt::UnsafeBlock(b) => let_names_block(b, out),
        Stmt::ArenaBlock { body: b, .. } => let_names_block(b, out),
        Stmt::Guard { name, otherwise, .. } => {
            out.insert(name.clone());
            let_names_block(otherwise, out);
        }
        Stmt::Try { body: b, catch, finally, .. } => {
            let_names_block(b, out);
            if let Some((n, cb)) = catch {
                out.insert(n.clone());
                let_names_block(cb, out);
            }
            if let Some(f) = finally {
                let_names_block(f, out);
            }
        }
        _ => {}
    }
}
fn index_fn_attrs(
    name: &str,
    attrs: &[Attr],
    deprecated: &mut BTreeMap<Arc<str>, String>,
    must_use: &mut BTreeSet<Arc<str>>,
) {
    let short = name.rsplit('.').next().unwrap_or(name);
    if let Some(msg) = deprecated_message(attrs) {
        deprecated.insert(Arc::from(name), msg.clone());
        deprecated.insert(Arc::from(short), msg);
    }
    if has_must_use(attrs) {
        must_use.insert(Arc::from(name));
        must_use.insert(Arc::from(short));
    }
}

fn index_type_attrs(name: &str, attrs: &[Attr], deprecated: &mut BTreeMap<Arc<str>, String>) {
    let short = crate::prelude::short_name(name);
    if let Some(msg) = deprecated_message(attrs) {
        deprecated.insert(Arc::from(name), msg.clone());
        deprecated.insert(Arc::from(short), msg);
    }
}

fn index_method_attrs(
    type_short: &str,
    f: &FnDecl,
    deprecated: &mut BTreeMap<String, String>,
    must_use: &mut BTreeSet<String>,
) {
    let short = f.name.rsplit('.').next().unwrap_or(&*f.name);
    let key = format!("{type_short}.{short}");
    if let Some(msg) = deprecated_message(&f.attrs) {
        deprecated.insert(key.clone(), msg);
    }
    if has_must_use(&f.attrs) {
        must_use.insert(key);
    }
}

fn run_scope_check<'m>(module: &'m Module, files: &DeclFiles) -> ScopeCheck<'m> {
    run_scope_check_with(module, files, None)
}

fn run_scope_check_with<'m>(
    module: &'m Module,
    files: &DeclFiles,
    mut cache: Option<(&mut ScopeCache, Option<&BTreeSet<String>>)>,
) -> ScopeCheck<'m> {
    let mut globals = BTreeSet::new();
    let mut consts = BTreeSet::new();
    let mut classes = BTreeSet::new();
    let mut structs = BTreeSet::new();
    let mut fn_rets: BTreeMap<Arc<str>, Option<String>> = BTreeMap::new();
    let mut runtime_any: BTreeSet<Arc<str>> = BTreeSet::new();
    let mut async_fns: BTreeSet<Arc<str>> = BTreeSet::new();
    let mut async_methods: BTreeMap<Arc<str>, BTreeSet<Arc<str>>> = BTreeMap::new();
    let mut conforms: BTreeMap<Arc<str>, Vec<Arc<str>>> = BTreeMap::new();
    let mut runtime_issues: Vec<Diagnostic> = Vec::new();
    let mut variants: BTreeMap<Arc<str>, Arc<str>> = BTreeMap::new();
    let mut union_members: BTreeMap<Arc<str>, Vec<String>> = BTreeMap::new();
    let mut links: Vec<(Arc<str>, Arc<str>)> = Vec::new();
    let mut fn_arity: BTreeMap<Arc<str>, (usize, usize)> = BTreeMap::new();
    let mut fn_params: BTreeMap<Arc<str>, Vec<(Arc<str>, Option<String>)>> = BTreeMap::new();
    let mut methods: BTreeMap<Arc<str>, BTreeMap<Arc<str>, (usize, usize)>> = BTreeMap::new();
    let mut statics: BTreeMap<Arc<str>, BTreeSet<Arc<str>>> = BTreeMap::new();
    let mut method_params: BTreeMap<Arc<str>, BTreeMap<Arc<str>, Vec<(Arc<str>, Option<String>)>>> =
        BTreeMap::new();
    let mut fields: BTreeMap<Arc<str>, BTreeSet<Arc<str>>> = BTreeMap::new();
    let mut field_types: BTreeMap<Arc<str>, BTreeMap<Arc<str>, String>> = BTreeMap::new();
    let mut ctors: BTreeMap<Arc<str>, (usize, usize)> = BTreeMap::new();
    let mut ctor_params: BTreeMap<Arc<str>, Vec<(Arc<str>, Option<String>)>> = BTreeMap::new();
    let mut let_names: BTreeSet<Arc<str>> = BTreeSet::new();
    let mut deprecated_fns: BTreeMap<Arc<str>, String> = BTreeMap::new();
    let mut deprecated_types: BTreeMap<Arc<str>, String> = BTreeMap::new();
    let mut deprecated_methods: BTreeMap<String, String> = BTreeMap::new();
    let mut deprecated_fields: BTreeMap<String, String> = BTreeMap::new();
    let mut must_use_fns: BTreeSet<Arc<str>> = BTreeSet::new();
    let mut must_use_methods: BTreeSet<String> = BTreeSet::new();
    let mut frame_arena_locals: BTreeSet<Arc<str>> = BTreeSet::new();
    let mut extensions: BTreeMap<Arc<str>, BTreeMap<Arc<str>, (usize, usize)>> = BTreeMap::new();
    let mut ext_params: BTreeMap<Arc<str>, BTreeMap<Arc<str>, Vec<(Arc<str>, Option<String>)>>> =
        BTreeMap::new();
    for decl in module.decls.iter() {
        match &decl.node {
            Decl::Fn(f) => {
                globals.insert(f.name.clone());
                fn_rets.insert(f.name.clone(), f.ret.as_ref().and_then(ty_name));
                fn_arity.insert(
                    f.name.clone(),
                    (
                        f.params.iter().filter(|p| p.default.is_none()).count(),
                        f.params.len(),
                    ),
                );
                fn_params.insert(
                    f.name.clone(),
                    f.params
                        .iter()
                        .map(|p| (p.name.clone(), p.ty.as_ref().and_then(ty_name)))
                        .collect(),
                );
                if f.is_async {
                    async_fns.insert(f.name.clone());
                }
                index_fn_attrs(&f.name, &f.attrs, &mut deprecated_fns, &mut must_use_fns);
            }
            Decl::Class { name, extends, with, attrs, .. } => {
                index_type_attrs(name, attrs, &mut deprecated_types);
                if crate::prelude::short_name(name) == "FrameArena"
                    && (&**name == "std.alloc.FrameArena"
                        || decl_file(files, decl.span).is_some_and(|p| {
                            let s = p.to_string_lossy();
                            s.starts_with("@std/alloc") || s.contains("/alloc/lib.rnx")
                        }))
                {
                    frame_arena_locals.insert(name.clone());
                    frame_arena_locals.insert(Arc::from("FrameArena"));
                }
                globals.insert(name.clone());
                classes.insert(name.clone());
                let cshort: Arc<str> = Arc::from(crate::prelude::short_name(name));
                for t in with {
                    if let Some(last) = t.path.last() {
                        let ishort: Arc<str> =
                            Arc::from(last.rsplit('.').next().unwrap_or(last));
                        conforms.entry(cshort.clone()).or_default().push(ishort);
                    }
                }
                if let Some(p) = extends {
                    if let Some(last) = p.path.last() {
                        links.push((
                            cshort.clone(),
                            Arc::from(crate::prelude::short_name(last)),
                        ));
                    }
                }
                for t in with {
                    if let Some(last) = t.path.last() {
                        links.push((
                            cshort.clone(),
                            Arc::from(crate::prelude::short_name(last)),
                        ));
                    }
                }
            }
            Decl::Struct { name, attrs, .. } => {
                globals.insert(name.clone());
                structs.insert(name.clone());
                index_type_attrs(name, attrs, &mut deprecated_types);
            }
            Decl::Enum { name, members, attrs, .. } => {
                index_type_attrs(name, attrs, &mut deprecated_types);
                globals.insert(name.clone());
                let eshort: Arc<str> = Arc::from(crate::prelude::short_name(name));
                if eshort.starts_with("__rnx_union_") {
                    let payloads: Vec<String> = members
                        .iter()
                        .filter_map(|m| m.payload.first().and_then(ty_name))
                        .collect();
                    union_members.insert(eshort.clone(), payloads);
                }
                for m in members {
                    globals.insert(m.name.clone());
                    variants.insert(
                        Arc::from(crate::prelude::short_name(&m.name)),
                        eshort.clone(),
                    );
                }
            }
            Decl::Record { name, attrs, .. } => {
                globals.insert(name.clone());
                index_type_attrs(name, attrs, &mut deprecated_types);
            }
            Decl::Const { name, .. } => {
                globals.insert(name.clone());
                consts.insert(name.clone());
            }
            Decl::Import(d) => {
                match &d.clause {
                    ImportClause::Named(specs) | ImportClause::DefaultAndNamed(_, specs) => {
                        for spec in specs {
                            globals.insert(Arc::from(crate::modules::import_local_name(spec).as_str()));
                            if let Some(sig) = &spec.native_fn {
                                let local: Arc<str> = sig.alias.as_ref().map(|a| a.clone()).unwrap_or_else(|| sig.name.clone());
                                fn_rets.insert(local, sig.ret.as_ref().and_then(ty_name));
                            }
                        }
                    }
                    _ => {}
                }
                match &d.clause {
                    ImportClause::Namespace(ns) | ImportClause::Default(ns) => {
                        globals.insert(ns.clone());
                    }
                    ImportClause::DefaultAndNamed(d, _) => {
                        globals.insert(d.clone());
                    }
                    _ => {}
                }
                if let ImportSource::Native(_) = &d.source {
                    for local in crate::modules::native_import_locals(&d.clause) {
                        globals.insert(local.into());
                    }
                }
                if let ImportSource::Runtime(module) = &d.source {
                    for local in crate::modules::runtime_import_locals(&d.clause) {
                        globals.insert(local.into());
                    }
                    match &d.clause {
                        ImportClause::Named(specs) => {
                            for spec in specs {
                                if let Some(sig) = &spec.native_fn {
                                    let local: Arc<str> =
                                        sig.alias.as_ref().map(|a| a.clone()).unwrap_or_else(|| sig.name.clone());
                                    fn_rets.insert(local.clone(), sig.ret.as_ref().and_then(ty_name));
                                    fn_arity.insert(
                                        local.clone(),
                                        (
                                            sig.params
                                                .iter()
                                                .filter(|p| p.default.is_none())
                                                .count(),
                                            sig.params.len(),
                                        ),
                                    );
                                    fn_params.insert(
                                        local.clone(),
                                        sig.params
                                            .iter()
                                            .map(|p| {
                                                (p.name.clone(), p.ty.as_ref().and_then(ty_name))
                                            })
                                            .collect(),
                                    );
                                    if crate::runtime::lookup(&sig.name)
                                        .is_some_and(|d| d.ret == "Any")
                                    {
                                        runtime_any.insert(local);
                                    }
                                    if let Some(diag) =
                                        crate::security::check_runtime_sig(module, sig, d.source_span)
                                    {
                                        runtime_issues.push(diag);
                                    }
                                }
                            }
                        }
                        _ => {}
                    }
                }
                if let ImportSource::Module(source) = &d.source
                    && source == "@std/alloc"
                {
                    match &d.clause {
                        ImportClause::Named(specs) | ImportClause::DefaultAndNamed(_, specs) => {
                            for spec in specs {
                                if &*spec.name == "FrameArena" {
                                    frame_arena_locals.insert(Arc::from(
                                        crate::modules::import_local_name(spec).as_str(),
                                    ));
                                }
                            }
                        }
                        ImportClause::Namespace(ns) | ImportClause::Default(ns) => {
                            frame_arena_locals.insert(Arc::from(format!("{ns}.FrameArena")));
                        }
                        _ => {}
                    }
                }
            }
            Decl::ExportFrom(d) => {
                if let ImportSource::Native(_) = &d.source
                    && let ExportClause::Native(sigs) = &d.clause
                {
                    for sig in sigs {
                        let local: Arc<str> = sig.alias.as_ref().map(|a| a.clone()).unwrap_or_else(|| sig.name.clone());
                        globals.insert(local.clone());
                        fn_rets.insert(local, sig.ret.as_ref().and_then(ty_name));
                    }
                }
                if let ImportSource::Runtime(module) = &d.source {
                    runtime_issues.push(
                        Diagnostic::new(
                            Code::E108,
                            "runtime functions cannot be re-exported; import them where they are used",
                        )
                        .with_span(d.source_span)
                        .with_hint(format!(
                            "use `import {{ fn name(params): Ret }} from runtime \"{module}\"`"
                        )),
                    );
                }
            }
            Decl::ExportList(specs) => {
                for spec in specs {
                    globals.insert(spec.alias.as_ref().map(|a| a.clone()).unwrap_or_else(|| spec.name.clone()));
                }
            }
            Decl::ExportDefault(_) => {
                globals.insert(Arc::from("__default_export"));
                consts.insert(Arc::from("__default_export"));
            }
            _ => {}
        }
        match &decl.node {
            Decl::Class { name, members, .. }
            | Decl::Struct { name, members, .. }
            | Decl::Trait { name, members, .. }
            | Decl::Interface { name, members, .. } => {
        let cshort: Arc<str> = Arc::from(crate::prelude::short_name(name));
        for m in members {
            match &m.node {
                ClassMember::Method(f) => {
                    let total = f.params.len();
                    let mandatory = f.params.iter().filter(|p| p.default.is_none()).count();
                    if f.is_static {
                        statics.entry(cshort.clone()).or_default().insert(f.name.clone());
                    }
                    methods
                        .entry(cshort.clone())
                        .or_default()
                        .insert(f.name.clone(), (mandatory, total));
                    method_params.entry(cshort.clone()).or_default().insert(
                        f.name.clone(),
                        f.params
                            .iter()
                            .map(|p| (p.name.clone(), p.ty.as_ref().and_then(ty_name)))
                            .collect(),
                    );
                    if f.is_async {
                        async_methods.entry(cshort.clone()).or_default().insert(f.name.clone());
                    }
                    index_method_attrs(&cshort, f, &mut deprecated_methods, &mut must_use_methods);
                }
                ClassMember::Field(f) => {
                    if let Some(msg) = deprecated_message(&f.attrs) {
                        deprecated_fields.insert(format!("{cshort}.{}", f.name), msg);
                    }
                    fields.entry(cshort.clone()).or_default().insert(f.name.clone());
                    if let Some(t) = f.ty.as_ref().and_then(ty_name) {
                        field_types
                            .entry(cshort.clone())
                            .or_default()
                            .insert(f.name.clone(), t);
                    }
                }
                ClassMember::Init { params, .. } => {
                    let total = params.len();
                    let mandatory = params.iter().filter(|p| p.default.is_none()).count();
                    let tys: Vec<(Arc<str>, Option<String>)> = params
                        .iter()
                        .map(|p| (p.name.clone(), p.ty.as_ref().and_then(ty_name)))
                        .collect();
                    ctors.insert(name.clone(), (mandatory, total));
                    ctor_params.insert(name.clone(), tys.clone());
                    ctors.insert(cshort.clone(), (mandatory, total));
                    ctor_params.insert(cshort.clone(), tys);
                }
                _ => {}
            }
        }
            }
            _ => {}
        }
        match &decl.node {
            Decl::Extension { target, members, .. } => {
            let tname: Arc<str> = target
                .path
                .last()
                .map(|s| Arc::from(s.rsplit('.').next().unwrap_or(s)))
                .unwrap_or_else(|| Arc::from(""));
            for m in members {
                if let ClassMember::Method(f) = &m.node {
                    let total = f.params.len();
                    let mandatory = f.params.iter().filter(|p| p.default.is_none()).count();
                    extensions
                        .entry(tname.clone())
                        .or_default()
                        .insert(f.name.clone(), (mandatory, total));
                    ext_params.entry(tname.clone()).or_default().insert(
                        f.name.clone(),
                        f.params
                            .iter()
                            .map(|p| (p.name.clone(), p.ty.as_ref().and_then(ty_name)))
                            .collect(),
                    );
                    index_method_attrs(&tname, f, &mut deprecated_methods, &mut must_use_methods);
                }
            }
            }
            _ => {}
        }
        let_names_decl(&decl.node, &mut let_names);
    }
    links.sort();
    links.dedup();
    let mut children_of: BTreeMap<Arc<str>, Vec<Arc<str>>> = BTreeMap::new();
    for (child, parent) in &links {
        if child != parent {
            children_of.entry(parent.clone()).or_default().push(child.clone());
        }
    }
    let mut queue: Vec<(Arc<str>, Arc<str>)> =
        links.iter().filter(|(child, parent)| child != parent).cloned().collect();
    let mut head = 0;
    while head < queue.len() {
        let (child, parent) = queue[head].clone();
        head += 1;
        let mut changed = false;
        let additions: Vec<(Arc<str>, (usize, usize))> = methods
            .get(&*parent)
            .map(|parent_methods| {
                let child_map = methods.get(&*child);
                parent_methods
                    .iter()
                    .filter(|(m, _)| child_map.is_none_or(|c| !c.contains_key(*m)))
                    .map(|(m, sig)| (m.clone(), *sig))
                    .collect()
            })
            .unwrap_or_default();
        if !additions.is_empty() {
            let child_map = methods.entry(child.clone()).or_default();
            for (m, sig) in additions {
                child_map.entry(m).or_insert(sig);
            }
            changed = true;
        }
        let field_additions: Vec<Arc<str>> = fields
            .get(&*parent)
            .map(|parent_fields| {
                let child_set = fields.get(&*child);
                parent_fields
                    .iter()
                    .filter(|f| child_set.is_none_or(|c| !c.contains(*f)))
                    .cloned()
                    .collect()
            })
            .unwrap_or_default();
        if !field_additions.is_empty() {
            let child_set = fields.entry(child.clone()).or_default();
            for f in field_additions {
                child_set.insert(f);
            }
            changed = true;
        }
        let field_type_additions: Vec<(Arc<str>, String)> = field_types
            .get(&*parent)
            .map(|parent_fields| {
                let child_map = field_types.get(&*child);
                parent_fields
                    .iter()
                    .filter(|(f, _)| child_map.is_none_or(|c| !c.contains_key(*f)))
                    .map(|(f, t)| (f.clone(), t.clone()))
                    .collect()
            })
            .unwrap_or_default();
        if !field_type_additions.is_empty() {
            let child_map = field_types.entry(child.clone()).or_default();
            for (f, t) in field_type_additions {
                child_map.entry(f).or_insert(t);
            }
            changed = true;
        }
        if changed {
            if let Some(kids) = children_of.get(&*child) {
                for kid in kids {
                    queue.push((kid.clone(), child.clone()));
                }
            }
        }
    }
    let mut known_types = classes.clone();
    known_types.extend(methods.keys().cloned());
    known_types.extend(fields.keys().cloned());
    let mut checker = ScopeCheck {
        module,
        globals,
        consts,
        let_names,
        classes,
        structs,
        methods,
        statics,
        fields,
        field_types,
        current_class: None,
        known_types,
        fn_rets,
        runtime_any,
        fn_arity,
        ctors,
        fn_params,
        method_params,
        ctor_params,
        ext_params,
        extensions,
        conforms,
        variants,
        union_members,
        async_fns,
        async_methods,
        deprecated_fns,
        deprecated_types,
        deprecated_methods,
        deprecated_fields,
        must_use_fns,
        must_use_methods,
        frame_arena_locals,
        scopes: Vec::new(),
        used_prelude: BTreeSet::new(),
        allow_this: false,
        in_rootasm: false,
        expected: None,
        enum_hint: None,
        stmt_span: Span { start: 0, end: 0 },
        diags: Vec::new(),
    };
    for diag in runtime_issues {
        checker.diags.push(diag);
    }
    checker.check_global_allocator(module);
    checker.check_panic_handler(module);
    for decl in module.decls.iter() {
        let cache_key = if cache.is_some() {
            scope_cache_key(decl)
        } else {
            None
        };
        if let Some((cache, changed)) = cache.as_mut()
            && let Some(cache_key) = cache_key.as_ref()
            && let Some(changed) = changed
            && !changed
                .iter()
                .any(|c| {
                    c.as_str() == &*cache_key.0
                        || c.strip_prefix(&*cache_key.0)
                            .is_some_and(|rest| rest.starts_with('.'))
                })
            && let Some(cached) = cache.diags.get(cache_key)
        {
            let from = checker.diags.len();
            checker.diags.extend(cached.clone());
            tag_new(&mut checker.diags, from, decl_file(files, decl.span));
            continue;
        }
        let from = checker.diags.len();
        let file = decl_file(files, decl.span);
        match &decl.node {
            Decl::Fn(f) => {
                checker.check_target_feature_attrs(&f.attrs);
                checker.check_rootasm_attrs(f, decl.span);
                check_returns_for_fn(&mut checker, &f.params, &f.ret, &f.body, false, f.is_async, decl.span);
            }
            Decl::Class { name, members, attrs, .. } | Decl::Struct { name, members, attrs, .. } => {
                checker.check_rootasm_attrs_non_fn(attrs);
                let outer_class = checker.current_class.take();
                checker.current_class =
                    Some(crate::prelude::short_name(name).to_string());
                let ctors = members
                    .iter()
                    .filter(|m| {
                        matches!(
                            &m.node,
                            ClassMember::Init { .. }
                        )
                    })
                    .count();
                if ctors > 1 {
                    checker.diags.push(
                        Diagnostic::new(Code::E108, "a class declares at most one constructor")
                            .with_span(checker.span(decl.span))
                            .with_hint("keep only one `init`, not both"),
                    );
                }
                for m in members {
                    match &m.node {
                        ClassMember::Method(f) => {
                            checker.check_target_feature_attrs(&f.attrs);
                            checker.check_rootasm_attrs(f, m.span);
                            check_returns_for_fn(&mut checker, &f.params, &f.ret, &f.body, true, f.is_async, m.span);
                        }
                        ClassMember::Field(fd) => {
                            checker.check_rootasm_attrs_non_fn(&fd.attrs);
                            if let Some(t) = &fd.ty {
                                checker.deny_removed_ty(t, m.span);
                            }
                            if let Some(v) = &fd.value {
                                let hint = fd.ty.as_ref().and_then(ty_name);
                                checker.walk_with_hint(hint, v);
                            }
                        }
                        ClassMember::Init { params, body } => {
                            checker.walk_block_body(params, &None, body, true, false, m.span);
                        }
                        ClassMember::Deinit(b) => {
                            checker.scopes.push(BTreeMap::new());
                            let outer = checker.allow_this;
                            checker.allow_this = true;
                            checker.walk_block(b);
                            checker.allow_this = outer;
                            checker.scopes.pop();
                        }
                        ClassMember::OnReload { params, body } => {
                            checker.walk_block_body(params, &None, body, true, false, m.span);
                        }
                    }
                }
                checker.current_class = outer_class;
            }
            Decl::Const { ty, value, .. } => {
                if let Some(t) = ty {
                    checker.deny_removed_ty(t, decl.span);
                }
                let hint = ty.as_ref().and_then(ty_name);
                checker.walk_with_hint(hint, value);
            }
            Decl::Record { fields, attrs, .. } => {
                checker.check_rootasm_attrs_non_fn(attrs);
                for f in fields {
                    checker.deny_removed_ty(&f.ty, decl.span);
                }
            }
            Decl::Enum { members, attrs, .. } => {
                checker.check_rootasm_attrs_non_fn(attrs);
                for m in members {
                    for p in &m.payload {
                        checker.deny_removed_ty(p, decl.span);
                    }
                }
            }
            Decl::Trait { members, .. }
            | Decl::Interface { members, .. }
            | Decl::Extension { members, .. } => {
                for m in members {
                    match &m.node {
                        ClassMember::Method(f) => {
                            checker.check_target_feature_attrs(&f.attrs);
                            checker.check_rootasm_attrs(f, m.span);
                        }
                        ClassMember::Field(fd) => {
                            checker.check_rootasm_attrs_non_fn(&fd.attrs);
                        }
                        _ => {}
                    }
                }
            }
            _ => {}
        }
        let untagged = cache_key
            .as_ref()
            .map(|_| checker.diags[from..].to_vec());
        tag_new(&mut checker.diags, from, file);
        if let Some((cache, _)) = cache.as_mut()
            && let Some(key) = cache_key
        {
            cache.diags.insert(key, untagged.unwrap());
        }
    }
    checker
}

pub fn prelude_uses(module: &Module) -> BTreeSet<Arc<str>> {
    run_scope_check(module, &DeclFiles::new()).used_prelude
}

const CABI_SIGNATURE_HINT: &str = "change the signature to a C-representable one (Int, Float, Byte, Bool, String params, Pointer<Byte> with a `_len: Int` sibling, Int/Float/Bool/Void returns), pass the value as a `Pointer<Byte>` handle, or move this declaration out of the cabi file. `export struct`, `export class`, and `export enum` in the cabi file are package API and never become symbols.";

fn check_export_cabi(
    module: &Module,
    diags: &mut Vec<Diagnostic>,
    files: &DeclFiles,
    cabi_surface: Option<&Path>,
    surface_misuse: bool,
) {
    use crate::header::CABI;
    let vendor_root = std::env::var(crate::fetch::LOCAL_VENDOR_ENV)
        .ok()
        .filter(|v| !v.trim().is_empty())
        .map(|v| {
            let trimmed = v.trim_end_matches('/');
            format!("{trimmed}/")
        });
    let mut seen = BTreeSet::new();
    let mut surface_fns = 0usize;
    // Canonicalize the surface once; decl files are canonicalized lazily
    // through this cache (many decls share one file).
    let surface_canon = cabi_surface
        .map(|s| std::fs::canonicalize(s).unwrap_or_else(|_| s.to_path_buf()));
    let mut surface_cache: BTreeMap<std::path::PathBuf, bool> = BTreeMap::new();
    for decl in module.decls.iter() {
        let file = decl_file(files, decl.span);
        let in_surface = match (&surface_canon, file.as_deref()) {
            (Some(surface), Some(path)) => {
                *surface_cache.entry(path.to_path_buf()).or_insert_with(|| {
                    std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf()) == *surface
                })
            }
            _ => false,
        };
        if let Decl::ExportFrom(_) = &decl.node {
            if in_surface {
                diags.push(
                    Diagnostic::new(
                        Code::E108,
                        "an `export { ... } from` re-export writes no C symbol",
                    )
                    .with_span(decl.span)
                    .with_hint(
                        "declare a wrapper with a C-representable signature in the cabi file; the surface is declarations, not re-exports",
                    ),
                );
            }
            continue;
        }
        let f = match &decl.node {
            Decl::Fn(f) => f,
            _ => continue,
        };
        if f.access != Access::Export || f.is_test {
            continue;
        }
        if f.is_macro {
            continue;
        }
        // Dependency library decls merged into this module are package API,
        // never C symbols, whatever surface this build has: @std/app's
        // renderCpuNative(ByteBuffer, ...) must not trip the gate when the
        // app library is pulled into an eval or app graph. Merged stdlib
        // decls carry the `std.` name prefix and virtual `@std/` files;
        // vendored trees resolve to real paths under the vendor root.
        if f.name.starts_with("std.") {
            continue;
        }
        if in_surface {
            surface_fns += 1;
        }
        if let Some(path) = file.as_deref()
            && (path.to_string_lossy().starts_with("@std/")
                || vendor_root
                    .as_ref()
                    .is_some_and(|root| path.to_string_lossy().starts_with(root.as_str())))
        {
            continue;
        }
        if cabi_surface.is_some() && !in_surface {
            continue;
        }
        let from = diags.len();
        let short = f.name.rsplit('.').next().unwrap_or(&f.name);
        if !seen.insert(short) {
            diags.push(
                Diagnostic::new(Code::E108, format!("duplicate C export `{short}`"))
                    .with_span(decl.span),
            );
        }
        if f.is_async {
            diags.push(
                Diagnostic::new(
                    Code::E108,
                    format!("export fn `{short}` is async and has no C ABI"),
                )
                .with_span(decl.span),
            );
        } else if f.throws {
            diags.push(
                Diagnostic::new(
                    Code::E108,
                    format!("export fn `{short}` cannot throw across the C boundary"),
                )
                .with_span(decl.span)
                .with_hint(
                    "return a status code or sentinel and report details with rnx_last_error()",
                ),
            );
        } else {
            let mut ok = true;
            for p in &f.params {
                let t = match &p.ty {
                    Some(t) => t,
                    None => {
                        diags.push(
                            Diagnostic::new(
                                Code::E108,
                                format!(
                                    "export fn `{short}` param `{}` needs a C-ABI type annotation",
                                    p.name
                                ),
                            )
                            .with_span(decl.span),
                        );
                        ok = false;
                        continue;
                    }
                };
                match CABI::of_ast(t) {
                    Some(CABI::Void) | None => {
                        let shown = ty_name(t).unwrap_or_else(|| "unknown".to_string());
                        let mut d = Diagnostic::new(
                            Code::E108,
                            format!(
                                "export fn `{short}` param `{}` has non-C-ABI type `{shown}`; use Int, Float, Byte, Bool, String, or Pointer<Byte>",
                                p.name
                            ),
                        )
                        .with_span(decl.span);
                        if cabi_surface.is_some() {
                            d = d.with_hint(CABI_SIGNATURE_HINT);
                        }
                        diags.push(d);
                        ok = false;
                    }
                    _ => {}
                }
            }
            if ok {
                for p in &f.params {
                    let is_ptr = p
                        .ty
                        .as_ref()
                        .is_some_and(|t| matches!(CABI::of_ast(t), Some(CABI::PtrByte)));
                    if !is_ptr {
                        continue;
                    }
                    let has_len = f.params.iter().any(|q| {
                        q.name.len() == p.name.len() + 4
                            && q.name.starts_with(&*p.name)
                            && q.name.ends_with("_len")
                            && q.ty
                                .as_ref()
                                .is_some_and(|t| matches!(CABI::of_ast(t), Some(CABI::Int)))
                    });
                    if !has_len {
                        let want = format!("{}_len", p.name);
                        diags.push(
                            Diagnostic::new(
                                Code::E108,
                                format!(
                                    "export fn `{short}` param `{}` is Pointer<Byte> without an explicit length; add `{want}: Int`",
                                    p.name
                                ),
                            )
                            .with_span(decl.span),
                        );
                    }
                }
            }
            match &f.ret {
                None => {
                    diags.push(
                        Diagnostic::new(
                            Code::E108,
                            format!("export fn `{short}` needs a C-ABI return type annotation"),
                        )
                        .with_span(decl.span),
                    );
                }
                Some(t) => match CABI::of_ast(t) {
                    Some(CABI::Int) | Some(CABI::Float) | Some(CABI::Float32) | Some(CABI::Bool)
                    | Some(CABI::Void) => {}
                    _ => {
                        let shown = ty_name(t).unwrap_or_else(|| "unknown".to_string());
                        let mut d = Diagnostic::new(
                            Code::E108,
                            format!(
                                "export fn `{short}` has non-C-ABI return type `{shown}`; use Int, Float, Byte, Bool, or Void",
                            ),
                        )
                        .with_span(decl.span);
                        if cabi_surface.is_some() {
                            d = d.with_hint(CABI_SIGNATURE_HINT);
                        }
                        diags.push(d);
                    }
                },
            }
        }
        tag_new(&mut *diags, from, file);
    }
    if let Some(surface) = cabi_surface
        && surface_fns == 0
        && !surface_misuse
    {
        diags.push(Diagnostic::new(
            Code::E108,
            format!("{}: the cabi surface declares no `export fn`", surface.display()),
        )
        .with_hint("add a wrapper with a C-representable signature, or remove `entries.cabi` from the manifest"));
    }
}

struct FnvWriter(u64);

impl std::fmt::Write for FnvWriter {
    fn write_str(&mut self, s: &str) -> std::fmt::Result {
        for &b in s.as_bytes() {
            self.0 ^= u64::from(b);
            self.0 = self.0.wrapping_mul(0x0000_0100_0000_01b3);
        }
        Ok(())
    }
}

fn decl_fingerprint(decl: &Spanned<Decl>) -> u64 {
    let mut w = FnvWriter(0xcbf2_9ce4_8422_2325);
    let _ = std::fmt::Write::write_fmt(&mut w, format_args!("{decl:?}"));
    w.0
}

fn scope_cache_key(decl: &Spanned<Decl>) -> Option<(Arc<str>, u64)> {
    scope_decl_key(&decl.node).map(|name| (name, decl_fingerprint(decl)))
}

#[derive(Default)]
pub struct ScopeCache {
    diags: BTreeMap<(Arc<str>, u64), Vec<Diagnostic>>,
}

impl ScopeCache {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn clear(&mut self) {
        self.diags.clear();
    }
}

fn scope_decl_key(node: &Decl) -> Option<Arc<str>> {
    match node {
        Decl::Fn(f) => Some(f.name.clone()),
        Decl::Class { name, .. }
        | Decl::Struct { name, .. }
        | Decl::Trait { name, .. }
        | Decl::Interface { name, .. }
        | Decl::Enum { name, .. }
        | Decl::Record { name, .. } => Some(name.clone()),
        _ => None,
    }
}

fn check_scopes(
    module: &Module,
    diags: &mut Vec<Diagnostic>,
    files: &DeclFiles,
    cache: Option<(&mut ScopeCache, Option<&BTreeSet<String>>)>,
) {
    let checker = run_scope_check_with(module, files, cache);
    diags.extend(checker.diags);
    diags.sort_by(|a, b| {
        a.code
            .as_str()
            .cmp(b.code.as_str())
            .then(a.message.cmp(&b.message))
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ambiguous_enum_payload_does_not_depend_on_declaration_order() {
        for (first, second) in [
            ("enum Alpha { Item(String) }", "enum Beta { Item(Int) }"),
            ("enum Beta { Item(Int) }", "enum Alpha { Item(String) }"),
        ] {
            let source = format!(
                "{first}\n{second}\n\
                 class Box<T> {{ let value: T; init(value: T) {{ this.value = value; }} }}\n\
                 fn extract(box: Box<Alpha>): String {{\n\
                     switch box.value {{ case .Item(v): return v; default: return \"\"; }}\n\
                 }}"
            );
            let module = crate::parser::Parser::parse_module(&source).unwrap();
            let diagnostics = check(&module);
            assert!(diagnostics.is_empty(), "{source}\n{diagnostics:?}");
        }
    }

    #[test]
    fn known_enum_owner_rejects_wrong_payload_type() {
        let module = crate::parser::Parser::parse_module(
            "enum Alpha { Item(String) }
             enum Beta { Item(Int) }
             fn extract(value: Beta): String {
                 switch value { case .Item(v): return v; default: return \"\"; }
             }",
        )
        .unwrap();
        let diagnostics = check(&module);
        assert!(diagnostics.iter().any(|d| d.code == Code::E205 || d.code == Code::E304),
            "{diagnostics:?}");
    }

    #[test]
    fn async_fn_wrapped_return_accepts_inner_value() {
        let module = crate::parser::Parser::parse_module(
            "async fn Twice(x: Int): Promise<Int> { return x * 2; }",
        )
        .unwrap();
        assert!(check(&module).iter().all(|d| d.code != Code::E304));
    }

    #[test]
    fn async_fn_bare_return_accepts_inner_value() {
        let module = crate::parser::Parser::parse_module(
            "async fn Twice(x: Int): Int { return x * 2; }",
        )
        .unwrap();
        assert!(check(&module).iter().all(|d| d.code != Code::E304));
    }

    #[test]
    fn plain_fn_wrapped_return_rejects_inner_value() {
        let module = crate::parser::Parser::parse_module(
            "fn Twice(x: Int): Promise<Int> { return x * 2; }",
        )
        .unwrap();
        assert!(check(&module).iter().any(|d| d.code == Code::E304));
    }

    fn cached_check(
        module: &Module,
        files: &DeclFiles,
        scope: &mut ScopeCache,
        taint: &mut crate::unsafe_taint::TaintCache,
        changed: &BTreeSet<String>,
    ) -> Vec<Diagnostic> {
        check_with_files_and_surface_cached(module, files, None, taint, scope, Some(changed))
    }

    #[test]
    fn duplicate_name_decls_keep_distinct_cached_diags() {
        let module = crate::parser::Parser::parse_module(
            "fn f(): Int { return missingOne; }\nfn f(): Int { return missingTwo; }\n",
        )
        .unwrap();
        let mut scope = ScopeCache::new();
        let mut taint = crate::unsafe_taint::TaintCache::new();
        let empty = BTreeSet::new();
        let files = DeclFiles::new();
        let first = cached_check(&module, &files, &mut scope, &mut taint, &empty);
        let second = cached_check(&module, &files, &mut scope, &mut taint, &empty);
        for run in [&first, &second] {
            assert_eq!(
                run.iter()
                    .filter(|d| d.message.contains("missingOne"))
                    .count(),
                1,
                "{run:?}"
            );
            assert_eq!(
                run.iter()
                    .filter(|d| d.message.contains("missingTwo"))
                    .count(),
                1,
                "{run:?}"
            );
        }
    }

    #[test]
    fn identical_duplicate_decls_share_cached_diags() {
        let mut module = crate::parser::Parser::parse_module(
            "fn f(): Int { return missingSame; }\n",
        )
        .unwrap();
        let mut decls: Vec<Arc<Spanned<Decl>>> = module.decls.to_vec();
        decls.push(module.decls[0].clone());
        module.decls = Arc::from(decls);
        let mut scope = ScopeCache::new();
        let mut taint = crate::unsafe_taint::TaintCache::new();
        let empty = BTreeSet::new();
        let files = DeclFiles::new();
        let first = cached_check(&module, &files, &mut scope, &mut taint, &empty);
        let second = cached_check(&module, &files, &mut scope, &mut taint, &empty);
        for run in [&first, &second] {
            assert_eq!(
                run.iter()
                    .filter(|d| d.message.contains("missingSame"))
                    .count(),
                2,
                "{run:?}"
            );
        }
    }

    #[test]
    fn span_shifted_decl_misses_scope_cache() {
        let before =
            crate::parser::Parser::parse_module("fn f(): Int { return missingShift; }\n")
                .unwrap();
        let after =
            crate::parser::Parser::parse_module("\n\nfn f(): Int { return missingShift; }\n")
                .unwrap();
        let mut scope = ScopeCache::new();
        let mut taint = crate::unsafe_taint::TaintCache::new();
        let empty = BTreeSet::new();
        let files = DeclFiles::new();
        let first = cached_check(&before, &files, &mut scope, &mut taint, &empty);
        let second = cached_check(&after, &files, &mut scope, &mut taint, &empty);
        let fresh = check(&after);
        let spans = |diags: &[Diagnostic]| {
            let mut v: Vec<Option<Span>> = diags
                .iter()
                .filter(|d| d.message.contains("missingShift"))
                .map(|d| d.span)
                .collect();
            v.sort_by_key(|s| s.map(|s| (s.start, s.end)));
            v
        };
        assert_eq!(spans(&first).len(), 1, "{first:?}");
        assert_eq!(spans(&second), spans(&fresh), "{second:?} vs {fresh:?}");
        assert_ne!(spans(&second), spans(&first));
    }

    #[test]
    fn scope_cache_reuse_retags_with_current_decl_files() {
        let module = crate::parser::Parser::parse_module(
            "fn f(): Int { return missingFile; }\n",
        )
        .unwrap();
        let span = module.decls[0].span;
        let mut first_files = DeclFiles::new();
        first_files.insert((span.start, span.end), Path::new("first.rnx").to_path_buf());
        let mut second_files = DeclFiles::new();
        second_files.insert((span.start, span.end), Path::new("second.rnx").to_path_buf());
        let mut scope = ScopeCache::new();
        let mut taint = crate::unsafe_taint::TaintCache::new();
        let empty = BTreeSet::new();
        let first = cached_check(&module, &first_files, &mut scope, &mut taint, &empty);
        let second = cached_check(&module, &second_files, &mut scope, &mut taint, &empty);
        let file_of = |diags: &[Diagnostic]| {
            diags
                .iter()
                .find(|d| d.message.contains("missingFile"))
                .and_then(|d| d.file.clone())
        };
        assert_eq!(file_of(&first), Some(Path::new("first.rnx").to_path_buf()), "{first:?}");
        assert_eq!(
            file_of(&second),
            Some(Path::new("second.rnx").to_path_buf()),
            "{second:?}"
        );
    }
}
