use crate::instr::*;
use diagnostics::{Code, Diagnostic, Span};
use frontend::ast as A;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

mod builder;
mod calls;
mod classes;
mod closure;
mod closures;
mod expr;
mod parallel;
mod signatures;
mod stmt;
mod traits;
mod views;

use closure::*;
pub use parallel::lower_parallel;

pub fn lower(m: &A::Module) -> Result<Module, Diagnostic> {
    lower_impl(m, None)
}

/// Reuse LIR bodies from `prev` for functions that did not change. The caller
/// must pass the names reported by the CLI delta pass, with no declaration,
/// signature, or type-shape change in between.
pub fn lower_incremental(
    m: &A::Module,
    mut prev: Module,
    changed: &BTreeSet<String>,
) -> Result<Module, Diagnostic> {
    lower_impl(m, Some(Reuse::Owned(&mut prev, changed)))
}

/// Read-only form of `lower_incremental`: reused bodies are cloned on read
/// from the shared `prev`, which is left untouched. A `&Arc` cannot give up
/// its contents, so there is no move fast path here; use
/// `lower_incremental_arc_owned` to take an `Arc` by value.
pub fn lower_incremental_arc(
    m: &A::Module,
    prev: &Arc<Module>,
    changed: &BTreeSet<String>,
) -> Result<Module, Diagnostic> {
    lower_impl(m, Some(Reuse::Borrowed(prev.as_ref(), changed)))
}

/// `Arc`-by-value form of `lower_incremental`. Dispatch is on
/// `Arc::try_unwrap`: a uniquely owned `Arc` drains its functions by move
/// (the same path as `lower_incremental`); a shared `Arc` keeps the retained
/// clones alive and its functions are cloned on read instead.
pub fn lower_incremental_arc_owned(
    m: &A::Module,
    prev: Arc<Module>,
    changed: &BTreeSet<String>,
) -> Result<Module, Diagnostic> {
    match Arc::try_unwrap(prev) {
        Ok(mut module) => lower_impl(m, Some(Reuse::Owned(&mut module, changed))),
        Err(arc) => lower_impl(m, Some(Reuse::Borrowed(arc.as_ref(), changed))),
    }
}

fn stage_trace(step: &mut Option<std::time::Instant>, label: &str) {
    let Some(start) = *step else {
        return;
    };
    eprintln!("[rnx dev] {label}: {}ms", start.elapsed().as_millis());
    *step = Some(std::time::Instant::now());
}

fn expand_cow<'a>(
    l: &mut Lower,
    m: &'a A::Module,
    step: &mut Option<std::time::Instant>,
) -> Result<std::borrow::Cow<'a, A::Module>, Diagnostic> {
    let expanded = l.expand_traits(m);
    stage_trace(step, "lir trait-expand");
    let expanded2 = l.expand_inheritance(&expanded);
    stage_trace(step, "lir inherit-expand");
    if let Some(d) = std::mem::take(&mut l.diags).into_iter().next() {
        return Err(d);
    }
    Ok(match expanded2 {
        std::borrow::Cow::Owned(out) => std::borrow::Cow::Owned(out),
        std::borrow::Cow::Borrowed(_) => match expanded {
            std::borrow::Cow::Borrowed(mm) => std::borrow::Cow::Borrowed(mm),
            std::borrow::Cow::Owned(out) => std::borrow::Cow::Owned(out),
        },
    })
}

pub fn expand(m: &A::Module) -> Result<A::Module, Diagnostic> {
    let trace = std::env::var_os("RNX_DEV_TRACE").is_some();
    let mut step = trace.then(std::time::Instant::now);
    let mut l = Lower::new(m);
    let expanded = expand_cow(&mut l, m, &mut step)?;
    Ok(expanded.into_owned())
}

pub fn lower_expanded(m: &A::Module) -> Result<Module, Diagnostic> {
    lower_expanded_impl(m, None)
}

pub fn lower_expanded_incremental(
    m: &A::Module,
    mut prev: Module,
    changed: &BTreeSet<String>,
) -> Result<Module, Diagnostic> {
    lower_expanded_impl(m, Some(Reuse::Owned(&mut prev, changed)))
}

/// Read-only form of `lower_expanded_incremental`; see `lower_incremental_arc`.
pub fn lower_expanded_incremental_arc(
    m: &A::Module,
    prev: &Arc<Module>,
    changed: &BTreeSet<String>,
) -> Result<Module, Diagnostic> {
    lower_expanded_impl(m, Some(Reuse::Borrowed(prev.as_ref(), changed)))
}

/// `Arc`-by-value form of `lower_expanded_incremental`; see
/// `lower_incremental_arc_owned` for the `try_unwrap` dispatch.
pub fn lower_expanded_incremental_arc_owned(
    m: &A::Module,
    prev: Arc<Module>,
    changed: &BTreeSet<String>,
) -> Result<Module, Diagnostic> {
    match Arc::try_unwrap(prev) {
        Ok(mut module) => lower_expanded_impl(m, Some(Reuse::Owned(&mut module, changed))),
        Err(arc) => lower_expanded_impl(m, Some(Reuse::Borrowed(arc.as_ref(), changed))),
    }
}

/// Previous-module reuse source for one lowering. `Owned` drains functions
/// out by move; `Borrowed` clones each reused function on read and never
/// mutates the previous module.
enum Reuse<'a> {
    Owned(&'a mut Module, &'a BTreeSet<String>),
    Borrowed(&'a Module, &'a BTreeSet<String>),
}

impl Reuse<'_> {
    fn changed(&self) -> &BTreeSet<String> {
        match self {
            Reuse::Owned(_, changed) | Reuse::Borrowed(_, changed) => changed,
        }
    }

    fn statics(&self) -> &[LirType] {
        match self {
            Reuse::Owned(prev, _) => &prev.statics,
            Reuse::Borrowed(prev, _) => &prev.statics,
        }
    }

    fn has_function(&self, id: usize, name: &str) -> bool {
        match self {
            Reuse::Owned(prev, _) => prev.functions.get(id).is_some_and(|f| &*f.name == name),
            Reuse::Borrowed(prev, _) => prev.functions.get(id).is_some_and(|f| &*f.name == name),
        }
    }

    fn take_function(&mut self, id: usize) -> Option<Function> {
        match self {
            Reuse::Owned(prev, _) => {
                if id >= prev.functions.len() {
                    return None;
                }
                Some(std::mem::replace(
                    &mut prev.functions[id],
                    empty_function(),
                ))
            }
            Reuse::Borrowed(prev, _) => prev.functions.get(id).cloned(),
        }
    }
}

fn lower_impl(m: &A::Module, reuse: Option<Reuse<'_>>) -> Result<Module, Diagnostic> {
    let mut l = Lower::new(m);
    let mut step = None;
    let expanded = expand_cow(&mut l, m, &mut step)?;
    lower_expanded_impl(&expanded, reuse)
}

fn lower_expanded_impl<'x>(
    m: &'x A::Module,
    reuse: Option<Reuse<'_>>,
) -> Result<Module, Diagnostic> {
    let mut l = Lower::new(m);
    let trace = std::env::var_os("RNX_DEV_TRACE").is_some();
    let mut step = trace.then(std::time::Instant::now);
    l.classes(m)?;
    l.link_parents(m)?;
    l.signatures(m)?;
    stage_trace(&mut step, "lir classes/sigs");
    l.collect_foreign(m)?;
    l.collect_consts(m)?;
    l.collect_namespaces();
    l.link_members(m)?;
    l.build_variant_index();
    stage_trace(&mut step, "lir links");
    l.bodies(m, reuse)?;
    stage_trace(&mut step, "lir bodies");
    l.out.statics = l
        .static_alloc
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .finish();
    l.synthesize_dtors();
    l.resolve_arena_dtors();
    l.synthesize_global_allocator(m);
    l.synthesize_panic_handler(m);
    stage_trace(&mut step, "lir dtors");
    if let Some(d) = l.diags.into_iter().next() {
        return Err(d);
    }
    Ok(l.out)
}

impl<'x> Lower<'x> {
    fn new(m: &A::Module) -> Self {
        Lower {
            out: Module::default(),
            defaults: BTreeMap::new(),
            param_info: BTreeMap::new(),
            param_tys: BTreeMap::new(),
            field_opt: BTreeMap::new(),
            field_targs: BTreeMap::new(),
            ret_tys: BTreeMap::new(),
            nub_fields: BTreeSet::new(),
            generic_fns: BTreeMap::new(),
            extensions: BTreeMap::new(),
            ext_self: BTreeMap::new(),
            mod_consts: BTreeMap::new(),
            runtime_alias: BTreeMap::new(),
            explicit_std_collections: m.explicit_std_collections,
            macro_fns: m
                .decls
                .iter()
                .filter_map(|d| match &d.node {
                    A::Decl::Fn(f) if f.is_macro => Some(f.name.to_string()),
                    _ => None,
                })
                .collect(),
            diags: Vec::new(),
            variant_all: BTreeMap::new(),
            static_alloc: std::sync::Mutex::new(StaticAlloc::default()),
        }
    }
}

#[derive(Default)]
pub(crate) struct StaticAlloc {
    map: BTreeMap<(String, u32, u32, String), (usize, usize)>,
    types: Vec<Option<LirType>>,
}

impl StaticAlloc {
    fn slot(&mut self, key: (String, u32, u32, String)) -> (usize, usize) {
        if let Some(p) = self.map.get(&key) {
            return *p;
        }
        let value = self.types.len();
        self.types.push(None);
        let flag = self.types.len();
        self.types.push(Some(LirType::I64));
        self.map.insert(key, (value, flag));
        (value, flag)
    }

    fn set_type(&mut self, slot: usize, ty: LirType) {
        if let Some(slot_ty) = self.types.get_mut(slot) {
            if slot_ty.is_none() {
                *slot_ty = Some(ty);
            }
        }
    }

    fn finish(&self) -> Arc<[LirType]> {
        Arc::from(
            self.types
                .iter()
                .cloned()
                .map(|t| t.unwrap_or(LirType::Any))
                .collect::<Vec<_>>(),
        )
    }
}

struct Lower<'x> {
    out: Module,
    defaults: BTreeMap<String, Vec<(String, &'x A::Spanned<A::Expr>)>>,
    param_info: BTreeMap<String, Vec<(String, Option<&'x A::Spanned<A::Expr>>)>>,
    param_tys: BTreeMap<String, Vec<(String, A::Type)>>,
    field_opt: BTreeMap<String, LirType>,
    field_targs: BTreeMap<String, Vec<LirType>>,
    ret_tys: BTreeMap<String, A::Type>,
    nub_fields: BTreeSet<String>,
    generic_fns: BTreeMap<String, GenericSig>,
    extensions: BTreeMap<(String, String), usize>,
    ext_self: BTreeMap<String, A::Type>,
    mod_consts: BTreeMap<String, (Lit, LirType, Simple)>,
    runtime_alias: BTreeMap<String, String>,
    explicit_std_collections: bool,
    macro_fns: BTreeSet<String>,
    diags: Vec<Diagnostic>,
    variant_all: BTreeMap<String, Vec<(usize, usize)>>,
    static_alloc: std::sync::Mutex<StaticAlloc>,
}

#[derive(Clone)]
struct GenericSig {
    tparams: Vec<String>,
    params: Vec<(String, A::Type)>,
    ret: A::Type,
}

#[derive(Clone, Copy, PartialEq)]
enum Simple {
    Int,
    UInt,
    Strict,
    Fast,
    Strict32,
    Fast32,
    Other,
}

fn type_resolved(module: &Module, ty: &LirType) -> bool {
    match ty {
        LirType::Obj(n) => module.class_index.contains_key(&**n),
        LirType::Array(inner) => type_resolved(module, inner),
        LirType::Tuple(items) => items.iter().all(|t| type_resolved(module, t)),
        LirType::GenRef(inner) => inner
            .as_ref()
            .map(|n| module.class_index.contains_key(&**n))
            .unwrap_or(true),
        _ => true,
    }
}

fn named_ty(module: &Module, t: &A::Type) -> LirType {
    // `Thread` is compiler-recognized, so it can be named without importing
    // `@std/sync`. Without that import the handle class is not in the module, and
    // `Thread.spawn` lowers to a raw i64 handle, so the annotation has to name
    // that raw type rather than an object class that does not exist.
    if t.fn_sig.is_none()
        && t.tuple.is_empty()
        && t.args.is_empty()
        && t.path.len() == 1
        && short_name(&t.path[0]) == "Thread"
        && !module.class_index.contains_key(&*t.path[0])
        && !module.enum_index.contains_key(&*t.path[0])
    {
        return LirType::I64;
    }
    map_ty(t)
}

fn array_elem_ty(module: &Module, t: &A::Type) -> LirType {
    match t.args.first() {
        Some(a) if a.fn_sig.is_none() && !a.path.is_empty() => {
            if let Some(first) = a.path.first() {
                if short_name(first) == "Array" {
                    return LirType::Array(Arc::new(array_elem_ty(module, a)));
                }
                if let Some(id) = module.enum_index.get(&**first) {
                    return LirType::Enum(*id);
                }
            }
            named_ty(module, a)
        }
        _ => LirType::Any,
    }
}

fn short_name(n: &str) -> &str {
    n.rsplit('.').next().unwrap_or(n)
}

fn valid_asm_label_name(n: &str) -> bool {
    let mut chars = n.chars();
    match chars.next() {
        Some(c) if c.is_ascii_alphabetic() || c == '_' => {}
        _ => return false,
    }
    chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
}

fn ns_key_of_ty(ty: &LirType) -> Option<String> {
    match ty {
        LirType::Obj(n) => frontend::modules::parse_ns_class(n).map(|(_, key)| key),
        _ => None,
    }
}
fn nub_ty(t: &A::Type) -> bool {
    if !t.nullable {
        return false;
    }
    if !t.args.is_empty() || t.fn_sig.is_some() || !t.tuple.is_empty() {
        return false;
    }
    matches!(
        t.path.last().map(|s| short_name(s)).as_deref(),
        Some("Int") | Some("Bool") | Some("Float")
    )
}

fn removed_option_hint(n: &str) -> Option<String> {
    match short_name(n) {
        "Option" => Some(
            "`Option` was removed; use a nullable type (`T?`) and `null` for absent values"
                .to_string(),
        ),
        "Some" => Some(
            "`Option.Some` was removed; use the value directly with a nullable type (`T?`)"
                .to_string(),
        ),
        "None" => Some("`Option.None` was removed; use `null` instead".to_string()),
        _ => None,
    }
}

fn option_arg(t: &A::Type) -> Option<&A::Type> {
    let is_opt = t.path.len() == 1 && matches!(short_name(&t.path[0]), "Result")
        || t.path.join(".") == "std.prelude.Result";
    if is_opt && t.args.len() == 1 {
        Some(&t.args[0])
    } else {
        None
    }
}

fn result_err_arg(t: &A::Type) -> Option<&A::Type> {
    let is_result = t.path.len() == 1 && matches!(short_name(&t.path[0]), "Result")
        || t.path.join(".") == "std.prelude.Result";
    if is_result && t.args.len() == 2 {
        t.args.get(1)
    } else {
        None
    }
}

// Result tags for cross-thread transport. Values mirror
// runtime::native TAG_* (lir must not depend on runtime): 0 Int, 1 Bool,
// 2 Float, 3 String, 6 Null. Unannotated/opaque types map to Null: only
// the tag travels for untyped workers, so awaiting yields Null.
fn result_tag(ty: &LirType) -> Option<u32> {
    match ty {
        LirType::I64 => Some(0),
        LirType::Bool => Some(1),
        LirType::F64(_) | LirType::F32(_) => Some(2),
        LirType::Str => Some(3),
        LirType::Void | LirType::Null | LirType::Any => Some(6),
        _ => None,
    }
}

fn vec_name(n: &str) -> Option<VecKind> {
    if n == "Vec4f" || n.ends_with(".Vec4f") {
        Some(VecKind::F)
    } else if n == "Vec4i" || n.ends_with(".Vec4i") {
        Some(VecKind::I)
    } else {
        None
    }
}

fn lane_ty_name(kind: VecKind) -> &'static str {
    if kind == VecKind::F { "Float" } else { "Int" }
}

fn ty_name(ty: &LirType) -> String {
    match ty {
        LirType::F64(_) => "Float".to_string(),
        LirType::F32(_) => "Float32".to_string(),
        LirType::I64 => "Int".to_string(),
        LirType::Vec4f => "Vec4f".to_string(),
        LirType::Vec4i => "Vec4i".to_string(),
        _ => "other".to_string(),
    }
}

fn switch_ty_name(ty: &LirType) -> String {
    match ty {
        LirType::I64 => "Int".to_string(),
        LirType::F64(_) => "Float".to_string(),
        LirType::F32(_) => "Float32".to_string(),
        LirType::Bool => "Bool".to_string(),
        LirType::Str => "String".to_string(),
        LirType::Null => "Null".to_string(),
        LirType::Any => "Any".to_string(),
        LirType::Array(inner) => format!("Array<{}>", switch_ty_name(inner)),
        LirType::Obj(n) => n.to_string(),
        _ => crate::instr::type_key(ty),
    }
}

pub(super) fn unsigned_width(t: &A::Type) -> Option<u32> {
    match t.path.first().map(|s| s.rsplit('.').next().unwrap_or(s))? {
        "UInt8" => Some(8),
        "UInt16" => Some(16),
        "UInt32" => Some(32),
        "UInt" | "UInt64" => Some(64),
        _ => None,
    }
}

fn map_ty(t: &A::Type) -> LirType {
    if t.fn_sig.is_some() {
        return LirType::Closure;
    }
    if !t.tuple.is_empty() {
        return LirType::Tuple(t.tuple.iter().map(map_ty).collect());
    }
    if t.path.len() > 1 {
        match t.path.last().map(|s| &**s) {
            Some("Vec4f") => return LirType::Vec4f,
            Some("Vec4i") => return LirType::Vec4i,
            _ => {}
        }
    }
    if let Some(first) = t.path.first() {
        if &**first == "Vec4f" || first.ends_with(".Vec4f") {
            return LirType::Vec4f;
        }
        if &**first == "Vec4i" || first.ends_with(".Vec4i") {
            return LirType::Vec4i;
        }
    }
    let base = match t
        .path
        .first()
        .map(|s| &**s)
        .map(|h| h.rsplit('.').next().unwrap_or(h))
    {
        Some("Int") | Some("Int64") | Some("Int32") | Some("Int16") | Some("Int8")
        | Some("Short") => LirType::I64,
        Some("UInt") | Some("UInt64") | Some("UInt32") | Some("UInt16") | Some("UInt8") => {
            LirType::U64
        }
        Some("Byte") => LirType::I8,
        Some("Float") | Some("Float64") => LirType::F64(FloatKind::Strict),
        Some("Float32") => LirType::F32(FloatKind::Strict),
        Some("FastFloat") | Some("FastFloat64") => LirType::F64(FloatKind::Fast),
        Some("FastFloat32") => LirType::F32(FloatKind::Fast),
        Some("Bool") => LirType::Bool,
        Some("Vec4f") => LirType::Vec4f,
        Some("Vec4i") => LirType::Vec4i,
        Some("String") | Some("Char") => LirType::Str,
        Some("Array") => LirType::Array(Arc::new(LirType::Any)),
        Some("Range") => LirType::Range,
        Some("Any") => LirType::Any,
        Some("GenRef") => genref_ty(t),
        Some("Pointer") | Some("Address") => {
            let inner = t.args.first().map(map_ty).unwrap_or(LirType::Any);
            LirType::Pointer(Arc::new(inner))
        }
        Some("Void") => LirType::Void,
        Some(_) => LirType::Obj(t.path.join(".").into()),
        None => LirType::Any,
    };
    let _ = t.nullable;
    base
}

fn is_type_param<P: AsRef<str>>(params: &[P], t: &A::Type) -> bool {
    t.fn_sig.is_none()
        && t.args.is_empty()
        && t.path.len() == 1
        && params.iter().any(|p| p.as_ref() == &*t.path[0])
}

fn meth_ty(
    module: &Module,
    self_class: Option<&str>,
    fn_tparams: &[impl AsRef<str>],
    t: &A::Type,
) -> LirType {
    if let Some(cn) = self_class {
        if let Some(ci) = module.class_index.get(cn) {
            if is_type_param(&module.classes[*ci].type_params, t) {
                return LirType::Any;
            }
        }
    }
    if is_type_param(fn_tparams, t) {
        return LirType::Any;
    }
    let class_tps: &[Arc<str>] = match self_class.and_then(|cn| module.class_index.get(cn)) {
        Some(ci) => &module.classes[*ci].type_params,
        None => &[],
    };
    erase_tparams(resolve_ty(module, t), class_tps, fn_tparams)
}

fn erase_tparams<P: AsRef<str>, Q: AsRef<str>>(ty: LirType, class_tps: &[P], fn_tps: &[Q]) -> LirType {
    match ty {
        LirType::Obj(n) => {
            let short = n.rsplit('.').next().unwrap_or(&n);
            if class_tps.iter().any(|p| p.as_ref() == &*n || p.as_ref() == short)
                || fn_tps.iter().any(|p| p.as_ref() == &*n || p.as_ref() == short)
            {
                LirType::Any
            } else {
                LirType::Obj(n)
            }
        }
        LirType::Array(inner) => LirType::Array(Arc::new(erase_tparams((*inner).clone(), class_tps, fn_tps))),
        LirType::Tuple(items) => LirType::Tuple(
            items
                .into_iter()
                .map(|t| erase_tparams(t.clone(), class_tps, fn_tps))
                .collect(),
        ),
        other => other,
    }
}

fn resolve_ty(module: &Module, t: &A::Type) -> LirType {
    if t.fn_sig.is_some() {
        return LirType::Closure;
    }
    if !t.tuple.is_empty() {
        return LirType::Tuple(t.tuple.iter().map(|x| resolve_ty(module, x)).collect());
    }
    if let Some(first) = t.path.first() {
        if let Some(id) = module.enum_index.get(&**first) {
            return LirType::Enum(*id);
        }
        if t.path.len() == 1 {
            let want = format!(".{first}");
            let mut hit: Option<usize> = None;
            let mut ambiguous = false;
            for (name, id) in &module.enum_index {
                if &**name == &**first || name.ends_with(want.as_str()) {
                    if hit.is_some() {
                        ambiguous = true;
                        break;
                    }
                    hit = Some(*id);
                }
            }
            if !ambiguous {
                if let Some(id) = hit {
                    return LirType::Enum(id);
                }
            }
        } else if let Some(id) = module.enum_index.get(t.path.join(".").as_str()) {
            return LirType::Enum(*id);
        }
        if short_name(first) == "Array" {
            return LirType::Array(Arc::new(array_elem_ty(module, t)));
        }
    }
    named_ty(module, t)
}

fn genref_ty(t: &A::Type) -> LirType {
    match t.args.first() {
        Some(a) if a.fn_sig.is_none() && !a.path.is_empty() => {
            LirType::GenRef(Some(a.path.join(".").into()))
        }
        _ => LirType::GenRef(None),
    }
}

fn math_arity(n: &str) -> Option<usize> {
    let decl = frontend::runtime::lookup(n)?;
    if decl.module != "math" || decl.ret != "Float" {
        return None;
    }
    if decl.params.iter().all(|p| *p == "Float") {
        return Some(decl.params.len());
    }
    None
}

fn intrin_sig(n: &str) -> Option<(usize, LirType, Simple)> {
    let decl = frontend::runtime::lookup(n)?;
    let ret = match decl.ret {
        "Int" => LirType::I64,
        "Bool" => LirType::Bool,
        "String" => LirType::Str,
        "Void" => LirType::Null,
        "Float" | "Float64" => LirType::F64(FloatKind::Strict),
        "Float32" => LirType::F32(FloatKind::Strict),
        "Array<Int>" => LirType::Array(Arc::new(LirType::I64)),
        "Array<String>" => LirType::Array(Arc::new(LirType::Str)),
        "Array<Any>" => LirType::Array(Arc::new(LirType::Any)),
        "Array" => LirType::Array(Arc::new(LirType::Any)),
        "Any" => LirType::Any,
        _ => return None,
    };
    let simple = match decl.ret {
        "Int" => Simple::Int,
        "Float" => Simple::Strict,
        _ => Simple::Other,
    };
    Some((decl.params.len(), ret, simple))
}

fn simple_of(ty: &LirType) -> Simple {
    match ty {
        LirType::I64 | LirType::I8 => Simple::Int,
        LirType::U64 => Simple::UInt,
        LirType::F64(FloatKind::Strict) => Simple::Strict,
        LirType::F64(FloatKind::Fast) => Simple::Fast,
        LirType::F32(FloatKind::Strict) => Simple::Strict32,
        LirType::F32(FloatKind::Fast) => Simple::Fast32,
        _ => Simple::Other,
    }
}

#[derive(Clone)]
enum BodySrc<'ast> {
    Fn(&'ast A::FnDecl),
    Init(&'ast [A::Param], &'ast A::Block),
    Bare(&'ast [A::Param], &'ast A::Block),
    Closure(PendingClosure<'ast>),
}

#[derive(Clone)]
struct PendingClosure<'ast> {
    name: String,
    params: &'ast [A::Param],
    param_hints: Vec<LirType>,
    ret: Option<&'ast A::Type>,
    erase_ret: bool,
    throws: bool,
    body: &'ast A::FnBody,
    captures: Vec<Capture>,
    decay_this: bool,
    prefix: String,
    enclosing: Option<String>,
}

#[derive(Clone)]
struct Capture {
    name: Option<String>,
    ty: LirType,
    src: Local,
    is_this: bool,
    ret: Option<LirType>,
}

fn target_features(attrs: &[A::Attr]) -> Arc<[Arc<str>]> {
    let mut out: Vec<Arc<str>> = Vec::new();
    for attr in attrs {
        if &*attr.name != "TargetFeature" {
            continue;
        }
        for arg in &attr.args {
            if let Some(s) = frontend::macros::as_str_lit(&arg.node) {
                out.push(Arc::from(s.as_str()));
            }
        }
    }
    Arc::from(out)
}

fn has_root_asm(attrs: &[A::Attr]) -> bool {
    attrs.iter().any(|attr| &*attr.name == "RootASM")
}

fn fn_section(attrs: &[A::Attr]) -> Arc<str> {
    for attr in attrs {
        if &*attr.name != "Section" {
            continue;
        }
        for arg in &attr.args {
            if let Some(s) = frontend::macros::as_str_lit(&arg.node) {
                return Arc::from(s.as_str());
            }
        }
    }
    Arc::from("")
}

fn fn_align(attrs: &[A::Attr]) -> usize {
    for attr in attrs {
        if &*attr.name != "Align" {
            continue;
        }
        for arg in &attr.args {
            match &arg.node {
                A::Expr::Int(n) if *n > 0 => return *n as usize,
                A::Expr::UInt(n) if *n > 0 => return *n as usize,
                _ => {}
            }
        }
    }
    0
}

fn fn_export(attrs: &[A::Attr], name: &str) -> Option<Arc<str>> {
    for attr in attrs {
        if &*attr.name != "Export" {
            continue;
        }
        for arg in &attr.args {
            if let Some(s) = frontend::macros::as_str_lit(&arg.node) {
                return Some(Arc::from(s.as_str()));
            }
        }
        return Some(Arc::from(name));
    }
    None
}

fn closure_function(out: &Module, p: &PendingClosure) -> Function {
    let mut params: Vec<LirType> = p
        .params
        .iter()
        .map(|x| {
            x.ty.as_ref()
                .map(|t| resolve_ty(out, t))
                .unwrap_or(LirType::Any)
        })
        .collect();
    for c in &p.captures {
        params.push(c.ty.clone());
    }
    let params_arc: Arc<[LirType]> = Arc::from(params.as_slice());
    Function {
        name: p.name.clone().into(),
        params: Arc::clone(&params_arc),
        sig_params: params_arc,
        // A closure passed to an erased generic parameter returns `Any` so a
        // scalar result is boxed; otherwise the generic callee would return
        // raw bits that the `Any` printer dereferences as a pointer.
        ret: if p.erase_ret {
            LirType::Any
        } else {
            p.ret
                .as_ref()
                .map(|t| resolve_ty(out, t))
                .unwrap_or(LirType::Any)
        },
        throws: p.throws,
        is_unsafe: false,
        method_self: false,
        is_pub: false,
        is_closure: false,
        target_features: Arc::from(Vec::<Arc<str>>::new()),
        naked: false,
        section: std::sync::Arc::from(""),
        align: 0,
        asm_export: None,
        locals: params,
        blocks: vec![],
    }
}

fn shell(
    module: &Module,
    name: &str,
    params: &[A::Param],
    ret: Option<&A::Type>,
    throws: bool,
    is_unsafe: bool,
    self_class: Option<String>,
    fn_tparams: &[impl AsRef<str>],
    attrs: &[A::Attr],
) -> Function {
    let mut locals = Vec::new();
    let mut lparams = Vec::new();
    let mut sig_params = Vec::new();
    let method_self = self_class.is_some();
    let self_name = self_class.clone();
    if let Some(cn) = self_class {
        let t = LirType::Obj(cn.into());
        locals.push(t.clone());
        lparams.push(t.clone());
        sig_params.push(t);
    }
    for p in params {
        let t =
            p.ty.as_ref()
                .map(|t| meth_ty(module, self_name.as_deref(), fn_tparams, t))
                .unwrap_or(LirType::Any);
        sig_params.push(t.clone());
        for e in crate::instr::flat_sig(&t).iter().cloned() {
            locals.push(e.clone());
            lparams.push(e);
        }
    }
    Function {
        name: Arc::from(name),
        params: Arc::from(lparams),
        sig_params: Arc::from(sig_params),
        ret: ret
            .map(|t| meth_ty(module, self_name.as_deref(), fn_tparams, t))
            .unwrap_or(LirType::Any),
        throws,
        is_unsafe,
        method_self,
        is_pub: false,
        is_closure: false,
        target_features: target_features(attrs),
        naked: has_root_asm(attrs),
        section: fn_section(attrs),
        align: fn_align(attrs),
        asm_export: fn_export(attrs, name),
        locals,
        blocks: vec![],
    }
}

struct LoopCtx {
    break_bb: BlockId,
    cont_bb: BlockId,
    defer_depth: usize,
    arena_depth: usize,
}

struct CatchCtx {
    catch_bb: Option<BlockId>,
    err_local: Local,
    defer_depth: usize,
    arena_depth: usize,
    arena_seq_mark: usize,
}

struct ArenaCtx {
    handle: Local,
    obj: Local,
    classes: std::collections::BTreeSet<usize>,
    locals: std::collections::BTreeSet<Local>,
    seq: usize,
}

struct ArenaDone {
    handle: Local,
    obj: Local,
    classes: std::collections::BTreeSet<usize>,
    seq: usize,
}

struct Builder<'a, 'ast> {
    module: &'a Module,
    defaults: &'a BTreeMap<String, Vec<(String, &'ast A::Spanned<A::Expr>)>>,
    param_info: &'a BTreeMap<String, Vec<(String, Option<&'ast A::Spanned<A::Expr>>)>>,
    param_tys: &'a BTreeMap<String, Vec<(String, A::Type)>>,
    field_opt: &'a BTreeMap<String, LirType>,
    field_targs: &'a BTreeMap<String, Vec<LirType>>,
    ret_tys: &'a BTreeMap<String, A::Type>,
    nub_fields: &'a BTreeSet<String>,
    nub: BTreeSet<Local>,
    precise: BTreeMap<Local, LirType>,
    precise_err: BTreeMap<Local, LirType>,
    payload_chain: BTreeMap<Local, Vec<LirType>>,
    local_targs: BTreeMap<Local, Vec<LirType>>,
    expected_specialization: Option<(Arc<str>, Vec<Arc<str>>)>,
    var_targs: BTreeMap<String, Vec<LirType>>,
    targ_log: Vec<(String, Option<Vec<LirType>>)>,
    scope_marks: Vec<usize>,
    generic_fns: &'a BTreeMap<String, GenericSig>,
    extensions: &'a BTreeMap<(String, String), usize>,
    ext_self: &'a BTreeMap<String, A::Type>,
    mod_consts: &'a BTreeMap<String, (Lit, LirType, Simple)>,
    runtime_alias: &'a BTreeMap<String, String>,
    explicit_std_collections: bool,
    macro_fns: &'a BTreeSet<String>,
    variant_all: &'a BTreeMap<String, Vec<(usize, usize)>>,
    static_alloc: &'a std::sync::Mutex<StaticAlloc>,
    static_backing: BTreeMap<Local, usize>,
    tls_backing: BTreeMap<Local, usize>,
    func: Function,
    blocks: Vec<Vec<Instr>>,
    terms: Vec<Option<Terminator>>,
    current: BlockId,
    terminated: bool,
    scopes: Vec<BTreeMap<String, (Local, Simple, LirType)>>,
    self_local: Option<Local>,
    this_alias: Option<Local>,
    throws_fn: bool,
    is_init: bool,
    implicit_super: Option<usize>,
    loop_stack: Vec<LoopCtx>,
    catch_stack: Vec<CatchCtx>,
    arena_stack: Vec<ArenaCtx>,
    arena_done: Vec<ArenaDone>,
    arena_seq_next: usize,
    fallthrough: Option<(Vec<BlockId>, usize)>,
    defer_count: usize,
    unsafe_depth: usize,
    enclosing: Option<String>,
    fn_tparams: Vec<String>,
    moved: BTreeSet<Local>,
    fresh_arrays: BTreeSet<Local>,
    empty_arrays: BTreeSet<Local>,
    array_elem_hint: Option<LirType>,
    tuples: BTreeMap<Local, Vec<Local>>,
    records: BTreeMap<Local, Vec<(String, Local)>>,
    ranges: BTreeMap<Local, (Local, Local, Local, Local)>,
    closure_seq: usize,
    closure_prefix: String,
    closure_hints: Vec<Vec<LirType>>,
    closure_erase_ret: Vec<bool>,
    closure_ret: BTreeMap<Local, LirType>,
    closure_captures: BTreeSet<Local>,
    child_sink: Option<Local>,
    collect_sink: Option<(Local, LirType)>,
    closure_throws: BTreeMap<Local, bool>,
    collect_loop_floor: Option<usize>,
    synth_seq: usize,
    asm_labels: BTreeSet<String>,
    asm_label_refs: Vec<(String, Span)>,
    pending: Vec<PendingClosure<'ast>>,
    patches: Vec<(BlockId, usize, String)>,
    diags: Vec<Diagnostic>,
    failed: bool,
}

const NO_ARGS: &[A::CallArg] = &[];

#[derive(Clone)]
struct ReadyArg {
    name: Option<Arc<str>>,
    local: Local,
    simple: Simple,
    span: Span,
    ident_name: Option<Arc<str>>,
}

#[derive(Clone)]
enum ArgView<'ast> {
    Ast(&'ast A::CallArg),
    Ready(ReadyArg),
    Expr(&'ast A::Spanned<A::Expr>),
    SynthArray { elems: &'ast [A::Spanned<A::Expr>], span: Span },
}

trait ArgList<'ast> {
    fn len(&self) -> usize;
    fn view(&self, i: usize) -> ArgView<'ast>;
    fn is_empty(&self) -> bool {
        self.len() == 0
    }
    fn any_named(&self) -> bool {
        (0..self.len()).any(|i| self.view(i).name().is_some())
    }
    fn all_positional(&self) -> bool {
        !self.any_named()
    }
    fn first_node(&self) -> Option<&'ast A::Expr> {
        if self.is_empty() {
            None
        } else {
            self.view(0).node()
        }
    }
}

impl<'ast> ArgList<'ast> for &'ast [A::CallArg] {
    fn len(&self) -> usize {
        (**self).len()
    }
    fn view(&self, i: usize) -> ArgView<'ast> {
        ArgView::Ast(&self[i])
    }
}

impl<'ast> ArgList<'ast> for &'ast Vec<A::CallArg> {
    fn len(&self) -> usize {
        (**self).len()
    }
    fn view(&self, i: usize) -> ArgView<'ast> {
        ArgView::Ast(&self[i])
    }
}

impl<'ast> ArgList<'ast> for Vec<ReadyArg> {
    fn len(&self) -> usize {
        self.len()
    }
    fn view(&self, i: usize) -> ArgView<'ast> {
        ArgView::Ready(self[i].clone())
    }
}

impl<'r, 'ast> ArgList<'ast> for &'r [&'ast A::Spanned<A::Expr>] {
    fn len(&self) -> usize {
        (**self).len()
    }
    fn view(&self, i: usize) -> ArgView<'ast> {
        ArgView::Expr(self[i])
    }
}

struct MacroCallArgs<'ast> {
    elems: &'ast [A::Spanned<A::Expr>],
    span: Span,
}

impl<'ast> ArgList<'ast> for MacroCallArgs<'ast> {
    fn len(&self) -> usize {
        1
    }
    fn view(&self, _i: usize) -> ArgView<'ast> {
        ArgView::SynthArray {
            elems: self.elems,
            span: self.span,
        }
    }
}

impl<'ast> ArgView<'ast> {
    fn name(&self) -> Option<&str> {
        match self {
            ArgView::Ast(a) => a.name.as_deref(),
            ArgView::Ready(r) => r.name.as_deref(),
            ArgView::Expr(_) | ArgView::SynthArray { .. } => None,
        }
    }
    fn span(&self) -> Span {
        match self {
            ArgView::Ast(a) => a.value.span,
            ArgView::Ready(r) => r.span,
            ArgView::Expr(e) => e.span,
            ArgView::SynthArray { span, .. } => *span,
        }
    }
    fn ident_name(&self) -> Option<Arc<str>> {
        match self {
            ArgView::Ast(a) => match &a.value.node {
                A::Expr::Ident(n) => Some(n.clone()),
                _ => None,
            },
            ArgView::Ready(r) => r.ident_name.clone(),
            ArgView::Expr(e) => match &e.node {
                A::Expr::Ident(n) => Some(n.clone()),
                _ => None,
            },
            ArgView::SynthArray { .. } => None,
        }
    }
    fn lower_with_slot(
        &self,
        b: &mut Builder<'_, 'ast>,
        slot: &LirType,
    ) -> Result<(Local, Simple), Diagnostic> {
        match self {
            ArgView::Ast(a) => b.lower_arg_with_slot(slot, &a.value),
            ArgView::Ready(r) => Ok((r.local, r.simple)),
            ArgView::Expr(e) => b.lower_arg_with_slot(slot, e),
            ArgView::SynthArray { .. } => self.lower(b),
        }
    }
    fn node(&self) -> Option<&'ast A::Expr> {
        match self {
            ArgView::Ast(a) => Some(&a.value.node),
            ArgView::Expr(e) => Some(&e.node),
            ArgView::Ready(_) | ArgView::SynthArray { .. } => None,
        }
    }
    fn lower(&self, b: &mut Builder<'_, 'ast>) -> Result<(Local, Simple), Diagnostic> {
        match self {
            ArgView::Ast(a) => b.lower_expr(&a.value.node, a.value.span),
            ArgView::Ready(r) => Ok((r.local, r.simple)),
            ArgView::Expr(e) => b.lower_expr(&e.node, e.span),
            ArgView::SynthArray { elems, span } => {
                b.lower_array_elems(elems.iter().map(|e| (false, e)), elems.is_empty(), *span)
            }
        }
    }
    fn lower_declared(
        &self,
        b: &mut Builder<'_, 'ast>,
        declared: Option<&A::Type>,
    ) -> Result<(Local, Simple), Diagnostic> {
        match self {
            ArgView::Ast(a) => b.lower_call_arg(declared, a),
            ArgView::Ready(r) => Ok((r.local, r.simple)),
            ArgView::Expr(e) => b.lower_value_arg(declared, e),
            ArgView::SynthArray { elems, span } => match declared {
                Some(d) => {
                    let slot = b.resolve_here(d);
                    if matches!(&slot, LirType::Array(inner) if matches!(**inner, LirType::Any)) {
                        let prev = b.array_elem_hint.replace(LirType::Any);
                        let out = b.lower_array_elems(
                            elems.iter().map(|e| (false, e)),
                            elems.is_empty(),
                            *span,
                        );
                        b.array_elem_hint = prev;
                        return out;
                    }
                    b.lower_array_elems(elems.iter().map(|e| (false, e)), elems.is_empty(), *span)
                }
                None => b.lower_array_elems(elems.iter().map(|e| (false, e)), elems.is_empty(), *span),
            },
        }
    }
}

#[derive(Clone)]
enum MemberBase<'ast> {
    Ast(&'ast Box<A::Spanned<A::Expr>>),
    Synth(Local, Arc<str>, Span),
}

#[derive(Clone)]
enum CalleeRef<'ast> {
    Expr(&'ast A::Spanned<A::Expr>),
    SynthIdent { name: &'ast str, span: Span },
    SynthMember {
        obj: Local,
        recv: Arc<str>,
        field: &'ast str,
        base_span: Span,
        callee_span: Span,
    },
}

fn scope_ty_of(
    scopes: &[std::collections::BTreeMap<String, (Local, Simple, LirType)>],
    name: &str,
) -> Option<LirType> {
    for scope in scopes.iter().rev() {
        if let Some((_, _, t)) = scope.get(name) {
            return Some(t.clone());
        }
    }
    None
}

fn heap_type(t: &LirType) -> bool {
    matches!(
        t,
        LirType::Obj(_)
            | LirType::Str
            | LirType::Array(_)
            | LirType::Enum(_)
            | LirType::Any
            | LirType::Error
            | LirType::Closure
    )
}

fn block_can_throw(b: &A::Block) -> bool {
    b.stmts.iter().any(|s| stmt_can_throw(&s.node))
}

fn body_can_throw(body: &A::FnBody) -> bool {
    match body {
        A::FnBody::Block(b) => block_can_throw(b),
        A::FnBody::Expr(e) => expr_can_throw(&e.node),
    }
}

fn stmt_can_throw(s: &A::Stmt) -> bool {
    match s {
        A::Stmt::Throw(_) => true,
        A::Stmt::Var { value, .. } => expr_can_throw(&value.node),
        A::Stmt::DestructureTuple { value, .. }
        | A::Stmt::DestructureRecord { value, .. }
        | A::Stmt::DestructureArray { value, .. } => expr_can_throw(&value.node),
        A::Stmt::Assign { target, value, .. } => {
            expr_can_throw(&target.node) || expr_can_throw(&value.node)
        }
        A::Stmt::Expr(e) | A::Stmt::Assert(e) => expr_can_throw(&e.node),
        A::Stmt::Return(e) => e.as_ref().is_some_and(|x| expr_can_throw(&x.node)),
        A::Stmt::If { cond, then, .. } => {
            let c = match cond {
                A::IfCond::Expr(e) | A::IfCond::Let { value: e, .. } => expr_can_throw(&e.node),
            };
            c || then.stmts.iter().any(|x| stmt_can_throw(&x.node))
        }
        A::Stmt::While { cond, body } => {
            expr_can_throw(&cond.node) || body.stmts.iter().any(|x| stmt_can_throw(&x.node))
        }
        A::Stmt::DoWhile { body, cond } => {
            body.stmts.iter().any(|x| stmt_can_throw(&x.node)) || expr_can_throw(&cond.node)
        }
        A::Stmt::For { iter, body, .. } => {
            expr_can_throw(&iter.node) || body.stmts.iter().any(|x| stmt_can_throw(&x.node))
        }
        A::Stmt::Switch {
            scrutinee,
            cases,
            default,
        } => {
            let mut out = expr_can_throw(&scrutinee.node);
            for c in cases {
                if let Some(g) = &c.guard {
                    out = out || expr_can_throw(&g.node);
                }
                out = out || c.body.iter().any(|s| stmt_can_throw(&s.node));
            }
            if let Some(d) = default {
                out = out || d.iter().any(|s| stmt_can_throw(&s.node));
            }
            out
        }
        A::Stmt::ArenaBlock { arena, body } => {
            expr_can_throw(&arena.node) || body.stmts.iter().any(|x| stmt_can_throw(&x.node))
        }
        A::Stmt::Defer(b) | A::Stmt::UnsafeBlock(b) | A::Stmt::Guard { otherwise: b, .. } => {
            b.stmts.iter().any(|x| stmt_can_throw(&x.node))
        }
        A::Stmt::Try { body, .. } => body.stmts.iter().any(|x| stmt_can_throw(&x.node)),
        _ => false,
    }
}

fn expr_can_throw(e: &A::Expr) -> bool {
    match e {
        A::Expr::Propagate(_) => true,
        A::Expr::Binary { lhs, rhs, .. } => expr_can_throw(&lhs.node) || expr_can_throw(&rhs.node),
        A::Expr::Unary { rhs, .. } => expr_can_throw(&rhs.node),
        A::Expr::Postfix { expr, .. } => expr_can_throw(&expr.node),
        A::Expr::Await(inner) => expr_can_throw(&inner.node),
        A::Expr::Tuple(items) => items.iter().any(|i| expr_can_throw(&i.node)),
        A::Expr::TupleGet { base, .. } => expr_can_throw(&base.node),
        A::Expr::Switch {
            scrutinee,
            cases,
            default,
        } => {
            let mut out = expr_can_throw(&scrutinee.node);
            for c in cases {
                if let Some(g) = &c.guard {
                    out = out || expr_can_throw(&g.node);
                }
                out = out
                    || match &c.body {
                        A::SwitchExprBody::Expr(x) => expr_can_throw(&x.node),
                        A::SwitchExprBody::Block(b) => {
                            b.stmts.iter().any(|s| stmt_can_throw(&s.node))
                        }
                    };
            }
            if let Some(d) = default {
                out = out
                    || match d {
                        A::SwitchExprBody::Expr(x) => expr_can_throw(&x.node),
                        A::SwitchExprBody::Block(b) => {
                            b.stmts.iter().any(|s| stmt_can_throw(&s.node))
                        }
                    };
            }
            out
        }
        A::Expr::Ternary {
            cond,
            then,
            otherwise,
        } => {
            expr_can_throw(&cond.node)
                || expr_can_throw(&then.node)
                || expr_can_throw(&otherwise.node)
        }
        A::Expr::Range { lo, hi, .. } => expr_can_throw(&lo.node) || expr_can_throw(&hi.node),
        A::Expr::Call { callee, args, .. } => {
            expr_can_throw(&callee.node) || args.iter().any(|a| expr_can_throw(&a.value.node))
        }
        A::Expr::Index { base, index } => expr_can_throw(&base.node) || expr_can_throw(&index.node),
        A::Expr::Member { base, .. } => expr_can_throw(&base.node),
        A::Expr::Cast { expr, .. } => expr_can_throw(&expr.node),
        A::Expr::Interp(parts) => parts.iter().any(|p| match p {
            A::InterpPart::Expr(x) => expr_can_throw(&x.node),
            _ => false,
        }),
        A::Expr::Bytes(_) => false,
        A::Expr::Array(items) => items.iter().any(|i| expr_can_throw(&i.expr.node)),
        A::Expr::Record(fields) => fields.iter().any(|e| expr_can_throw(&e.value().node)),
        A::Expr::MapLiteral(entries) => entries.iter().any(|e| expr_can_throw(&e.value().node)),
        A::Expr::Macro { args, .. } => args.iter().any(|a| expr_can_throw(&a.node)),
        A::Expr::Closure { body, .. } => body_can_throw(body),
        A::Expr::UnsafeBlock(b) => b.stmts.iter().any(|s| stmt_can_throw(&s.node)),
        _ => false,
    }
}

fn collect_drop_arrays(ty: &LirType, out: &mut Vec<LirType>) {
    if let LirType::Array(inner) = ty {
        if matches!(
            **inner,
            LirType::Obj(_)
                | LirType::Str
                | LirType::Array(_)
                | LirType::Enum(_)
                | LirType::Closure
        ) {
            out.push((**inner).clone());
        }
    }
}

impl<'x> Lower<'x> {
    fn build_variant_index(&mut self) {
        let mut index: BTreeMap<String, Vec<(usize, usize)>> = BTreeMap::new();
        for (id, e) in self.out.enums.iter().enumerate() {
            for (vname, vi) in &e.variant_index {
                index.entry(vname.to_string()).or_default().push((id, *vi));
            }
        }
        self.variant_all = index;
    }

    fn collect_foreign(&mut self, m: &A::Module) -> Result<(), Diagnostic> {
        for decl in m.decls.iter() {
            match &decl.node {
                A::Decl::Import(d) => {
                    if let A::ImportSource::Native(lib) = &d.source {
                        match &d.clause {
                            A::ImportClause::Named(specs)
                            | A::ImportClause::DefaultAndNamed(_, specs) => {
                                for spec in specs {
                                    if let Some(sig) = &spec.native_fn {
                                        self.register_foreign(lib, sig, decl.span)?;
                                    }
                                }
                            }
                            _ => {}
                        }
                    }
                    if let A::ImportSource::Runtime(_) = &d.source
                        && let A::ImportClause::Named(specs) = &d.clause
                    {
                        for spec in specs {
                            if let Some(sig) = &spec.native_fn {
                                let local = sig.alias.clone().map(|a| a.to_string()).unwrap_or_else(|| sig.name.to_string());
                                self.runtime_alias
                                    .entry(local)
                                    .or_insert_with(|| sig.name.to_string());
                            }
                        }
                    }
                }
                A::Decl::ExportFrom(d) => {
                    if let A::ImportSource::Native(lib) = &d.source
                        && let A::ExportClause::Native(sigs) = &d.clause
                    {
                        for sig in sigs {
                            self.register_foreign(lib, sig, decl.span)?;
                        }
                    }
                }
                _ => {}
            }
        }
        Ok(())
    }

    fn register_foreign(
        &mut self,
        lib: &str,
        sig: &A::NativeFnSig,
        span: Span,
    ) -> Result<(), Diagnostic> {
        let lib = crate::instr::clean_native_lib(lib);
        if lib.is_empty() {
            return Err(Self::derr(
                Code::E108,
                "native library name must not be empty",
                span,
            ));
        }
        let local = sig.alias.clone().map(|a| a.to_string()).unwrap_or_else(|| sig.name.to_string());
        if self.out.fn_index.contains_key(local.as_str()) || self.out.foreign_index.contains_key(local.as_str()) {
            return Err(Self::derr(
                Code::E108,
                format!("duplicate foreign function `{local}`"),
                span,
            ));
        }
        let mut params = Vec::with_capacity(sig.params.len());
        for p in &sig.params {
            let ty = match &p.ty {
                Some(t) => t,
                None => {
                    return Err(Self::derr(
                        Code::E108,
                        format!(
                            "foreign fn `{}` param `{}` needs an explicit C-ABI type",
                            sig.name, p.name
                        ),
                        p.span,
                    ));
                }
            };
            let lt = map_ty(ty);
            if !is_c_abi(&lt) {
                return Err(Self::derr(
                    Code::E108,
                    format!(
                        "foreign fn `{}` param `{}` has non-C-ABI type; use Int, Float, Byte, Bool, or Pointer<T>",
                        sig.name, p.name
                    ),
                    p.span,
                ));
            }
            params.push(lt);
        }
        let ret = match &sig.ret {
            Some(t) => {
                let lt = map_ty(t);
                if !is_c_abi(&lt) && !matches!(lt, LirType::Void) {
                    return Err(Self::derr(
                        Code::E108,
                        format!(
                            "foreign fn `{}` has non-C-ABI return type; use Int, Float, Byte, Bool, Pointer<T>, or Void",
                            sig.name
                        ),
                        span,
                    ));
                }
                lt
            }
            None => LirType::Void,
        };
        let id = self.out.foreign.len();
        self.out.foreign.push(crate::instr::ForeignFn {
            local: local.clone().into(),
            lib: lib.into(),
            symbol: sig.name.clone(),
            params: Arc::from(params),
            ret,
        });
        self.out.foreign_index.insert(local.into(), id);
        Ok(())
    }

    fn collect_consts(&mut self, m: &A::Module) -> Result<(), Diagnostic> {
        for decl in m.decls.iter() {
            let (name, ty, value) = match &decl.node {
                A::Decl::Const {
                    name, ty, value, ..
                } => (name.clone(), ty.clone(), value.clone()),
                _ => continue,
            };
            let lit = self.const_lit(&value)?;
            let lt = match &lit {
                Lit::Int(_) => LirType::I64,
                Lit::UInt(_) => LirType::U64,
                Lit::Float(_, _) => LirType::F64(FloatKind::Strict),
                Lit::Bool(_) => LirType::Bool,
                Lit::Str(_) => LirType::Str,
                Lit::Null => {
                    return Err(Lower::derr(
                        Code::E108,
                        format!(
                            "const `{name}` needs a constant Int, Float, Bool, or String value"
                        ),
                        value.span,
                    ));
                }
            };
            if let Some(t) = &ty {
                let want = t.path.last().map(|s| &**s).unwrap_or("");
                let ok = matches!(
                    (want.rsplit('.').next().unwrap_or(want), &lit),
                    ("Int", Lit::Int(_))
                        | ("UInt64", Lit::UInt(_))
                        | ("UInt", Lit::UInt(_))
                        | ("Float", Lit::Float(_, _))
                        | ("Bool", Lit::Bool(_))
                        | ("String", Lit::Str(_))
                );
                if !ok {
                    return Err(Lower::derr(
                        Code::E108,
                        format!(
                            "const `{name}` is declared `{want}` but its value is not constant of that type"
                        ),
                        value.span,
                    ));
                }
            }
            self.mod_consts.insert(
                name.to_string(),
                (
                    lit,
                    lt.clone(),
                    match lt {
                        LirType::I64 => Simple::Int,
                        LirType::U64 => Simple::UInt,
                        LirType::F64(_) => Simple::Strict,
                        _ => Simple::Other,
                    },
                ),
            );
        }
        Ok(())
    }

    fn const_lit(&self, e: &A::Spanned<A::Expr>) -> Result<Lit, Diagnostic> {
        match &e.node {
            A::Expr::Int(n) => Ok(Lit::Int(*n)),
            A::Expr::UInt(n) => Ok(Lit::UInt(*n)),
            A::Expr::Float(x) => Ok(Lit::Float(*x, FloatKind::Strict)),
            A::Expr::Bool(b) => Ok(Lit::Bool(*b)),
            A::Expr::Interp(parts) => {
                let mut out = String::new();
                for p in parts {
                    match p {
                        A::InterpPart::Text(t) => out.push_str(t),
                        A::InterpPart::Expr(ex) => {
                            return Err(Lower::derr(
                                Code::E108,
                                "const string values cannot interpolate runtime expressions",
                                ex.span,
                            ));
                        }
                    }
                }
                Ok(Lit::Str(std::sync::Arc::from(out)))
            }
            A::Expr::Ident(n) => match self.mod_consts.get(&**n) {
                Some((lit, _, _)) => Ok(lit.clone()),
                None => Err(Lower::derr(
                    Code::E108,
                    format!("const value reads `{n}` before its declaration"),
                    e.span,
                )),
            },
            A::Expr::Unary { op, rhs } if op == &A::UnOp::Neg => match self.const_lit(rhs)? {
                Lit::Int(n) => Ok(Lit::Int(n.wrapping_neg())),
                Lit::Float(x, k) => Ok(Lit::Float(-x, k)),
                _ => Err(Lower::derr(
                    Code::E108,
                    "unary `-` in a const value needs an Int or Float",
                    e.span,
                )),
            },
            _ => Err(Lower::derr(
                Code::E108,
                "const values must be Int, Float, Bool, or String literals",
                e.span,
            )),
        }
    }

    fn collect_namespaces(&mut self) {
        let mut infos: Vec<(Arc<str>, Arc<str>, Arc<str>)> = Vec::new();
        for name in self.out.class_index.keys() {
            if !name.starts_with("__ns_") {
                continue;
            }
            let rest = name.strip_prefix("__ns_").unwrap_or("");
            let Some((key, alias)) = rest.rsplit_once('.') else {
                continue;
            };
            if key.is_empty() || alias.is_empty() {
                continue;
            }
            infos.push((name.clone(), Arc::from(alias), Arc::from(key)));
        }
        infos.sort();
        for (synth, alias, key) in infos {
            let prefix = format!("{key}.");
            let mut names: BTreeSet<String> = BTreeSet::new();
            for n in self.out.fn_index.keys() {
                if let Some(rest) = n.strip_prefix(&prefix) {
                    if let Some((first, _)) = rest.split_once('.') {
                        names.insert(first.to_string());
                    } else {
                        names.insert(rest.to_string());
                    }
                }
            }
            for n in self.out.class_index.keys() {
                if n.starts_with("__ns_") {
                    continue;
                }
                if let Some(rest) = n.strip_prefix(&prefix) {
                    if let Some((first, _)) = rest.split_once('.') {
                        names.insert(first.to_string());
                    } else {
                        names.insert(rest.to_string());
                    }
                }
            }
            for n in self.out.enum_index.keys() {
                if let Some(rest) = n.strip_prefix(&prefix) {
                    if let Some((first, _)) = rest.split_once('.') {
                        names.insert(first.to_string());
                    } else {
                        names.insert(rest.to_string());
                    }
                }
            }
            for n in self.mod_consts.keys() {
                if let Some(rest) = n.strip_prefix(&prefix) {
                    if !rest.contains('.') {
                        names.insert(rest.to_string());
                    }
                }
            }
            let mut exports = Vec::with_capacity(names.len());
            for plain in names {
                let mangled = format!("{key}.{plain}");
                let kind = if self.out.class_index.contains_key(mangled.as_str()) {
                    crate::instr::NsKind::Class
                } else if self.out.enum_index.contains_key(mangled.as_str()) {
                    crate::instr::NsKind::Enum
                } else if let Some((lit, _, _)) = self.mod_consts.get(&mangled).cloned() {
                    crate::instr::NsKind::Const(lit)
                } else if self.out.fn_index.contains_key(mangled.as_str()) {
                    crate::instr::NsKind::Function
                } else {
                    continue;
                };
                exports.push(crate::instr::NsExport { name: plain.into(), kind });
            }
            self.out.namespaces.insert(
                synth,
                crate::instr::NamespaceDesc {
                    alias,
                    key,
                    exports,
                },
            );
        }
    }
}
impl<'x> Lower<'x> {
    fn record_specialization(&mut self, name: &str, attrs: &[A::Attr]) {
        for attr in attrs {
            if &*attr.name != "RustSpecialization" || attr.args.len() != 2 {
                continue;
            }
            let (A::Expr::Ident(facade), A::Expr::Ident(nominal)) =
                (&attr.args[0].node, &attr.args[1].node)
            else {
                continue;
            };
            let key = frontend::rustdep::docs::canonical_specialization_name(nominal);
            let Some(base) = name.strip_suffix(&key) else {
                continue;
            };
            if base.rsplit('.').next() == Some(&**facade) {
                self.out
                    .specializations
                    .insert((Arc::from(base), Arc::from(key.as_str())), Arc::from(name));
            }
        }
    }

    fn classes(&mut self, m: &'x A::Module) -> Result<(), Diagnostic> {
        for decl in m.decls.iter() {
            if let A::Decl::Enum {
                name,
                type_params,
                members,
                ..
            } = &decl.node
            {
                self.enum_desc(name, type_params, members, decl.span)?;
            }
        }
        for decl in m.decls.iter() {
            match &decl.node {
                A::Decl::Enum { .. } => {}
                A::Decl::Class {
                    name,
                    type_params,
                    members,
                    attrs,
                    ..
                } => {
                    self.record_specialization(name, attrs);
                    self.class_desc(name, type_params, members, false)?
                }
                A::Decl::Struct {
                    name,
                    type_params,
                    members,
                    ..
                } => self.class_desc(name, type_params, members, true)?,
                A::Decl::Record { name, fields, .. } => {
                    self.record_desc(name, fields, decl.span)?
                }
                A::Decl::Interface {
                    name,
                    type_params,
                    members,
                    ..
                } => self.iface_desc(name, type_params, members, decl.span)?,
                _ => {}
            }
        }
        for decl in m.decls.iter() {
            if let A::Decl::Trait { name, members, .. } = &decl.node {
                if let Err(d) = self.trait_iface_desc(name, members, decl.span) {
                    self.diags.push(d);
                }
            }
        }
        Ok(())
    }

    // GenRefInvalidate on a class dtor is elided only when no GenRef can
    // target an instance of the class: no GenRefOf operand is the class (or
    // a supertype/subtype of it), no GenRef<T> type mentions it, no erased
    // GenRef/Any/foreign/inline-asm channel could have registered it. Every
    // imprecise case marks the class, or every class, conservatively.
    // Scans cover only code reachable from the entry point when the module
    // has one; a module with no Main/main entry is scanned whole.
    fn genref_invalidate_classes(&self) -> Vec<bool> {
        let module = &self.out;
        let n = module.classes.len();
        let mut marked = vec![false; n];
        let mut all = false;
        let hits = |name: &str| -> Vec<usize> {
            let suffix = format!(".{name}");
            module
                .classes
                .iter()
                .enumerate()
                .filter(|(_, c)| {
                    &*c.name == name
                        || c.name.ends_with(suffix.as_str())
                        || name.ends_with(format!(".{}", c.name).as_str())
                })
                .map(|(i, _)| i)
                .collect()
        };
        fn mark_related(module: &Module, marked: &mut [bool], target: usize) {
            marked[target] = true;
            let mut ci = target;
            loop {
                match module.classes.get(ci).and_then(|c| c.parent) {
                    Some(p) => {
                        marked[p] = true;
                        ci = p;
                    }
                    None => break,
                }
            }
            for (i, c) in module.classes.iter().enumerate() {
                let mut cur = c.parent;
                let mut guard = 0;
                while let Some(p) = cur {
                    guard += 1;
                    if guard > module.classes.len() + 1 {
                        break;
                    }
                    if p == target {
                        marked[i] = true;
                        break;
                    }
                    cur = module.classes.get(p).and_then(|x| x.parent);
                }
            }
        }
        let mark_name = |marked: &mut Vec<bool>, name: &str| {
            for ci in hits(name) {
                mark_related(module, marked, ci);
            }
        };
        fn scan_ty(
            module: &Module,
            ty: &LirType,
            marked: &mut Vec<bool>,
            all: &mut bool,
            hits: &dyn Fn(&str) -> Vec<usize>,
            erased_marks_all: bool,
        ) {
            match ty {
                LirType::GenRef(Some(name)) => {
                    for ci in hits(name) {
                        mark_related(module, marked, ci);
                    }
                }
                LirType::GenRef(None) => {
                    if erased_marks_all {
                        *all = true;
                    }
                }
                LirType::Array(inner) | LirType::Pointer(inner) => {
                    scan_ty(module, inner, marked, all, hits, erased_marks_all)
                }
                LirType::Tuple(items) => {
                    for t in items.iter() {
                        scan_ty(module, t, marked, all, hits, erased_marks_all);
                    }
                }
                _ => {}
            }
        }
        fn scan_foreign_ty(
            module: &Module,
            ty: &LirType,
            marked: &mut Vec<bool>,
            all: &mut bool,
            hits: &dyn Fn(&str) -> Vec<usize>,
            enums_seen: &mut Vec<usize>,
        ) {
            match ty {
                LirType::Obj(name) => {
                    let found = hits(name);
                    if found.is_empty() {
                        *all = true;
                    }
                    for ci in found {
                        mark_related(module, marked, ci);
                    }
                }
                LirType::Any => {
                    *all = true;
                }
                LirType::Enum(ei) => {
                    if !enums_seen.contains(ei) {
                        enums_seen.push(*ei);
                        if let Some(en) = module.enums.get(*ei) {
                            for v in &en.variants {
                                for t in v.payload.iter() {
                                    scan_foreign_ty(module, t, marked, all, hits, enums_seen);
                                }
                            }
                        }
                    }
                }
                LirType::Array(inner) | LirType::Pointer(inner) => {
                    scan_foreign_ty(module, inner, marked, all, hits, enums_seen)
                }
                LirType::Tuple(items) => {
                    for t in items.iter() {
                        scan_foreign_ty(module, t, marked, all, hits, enums_seen);
                    }
                }
                other => scan_ty(module, other, marked, all, hits, true),
            }
        }
        fn collect_refs(
            module: &Module,
            ty: &LirType,
            hits: &dyn Fn(&str) -> Vec<usize>,
            classes: &mut BTreeSet<usize>,
            enums: &mut BTreeSet<usize>,
            ifaces: &mut BTreeSet<usize>,
        ) {
            match ty {
                LirType::Obj(name) => {
                    for ci in hits(name) {
                        classes.insert(ci);
                    }
                    for (iname, ii) in &module.interface_index {
                        if &**iname == &**name
                            || iname.ends_with(format!(".{name}").as_str())
                            || name.ends_with(format!(".{iname}").as_str())
                        {
                            ifaces.insert(*ii);
                        }
                    }
                }
                LirType::Enum(ei) => {
                    enums.insert(*ei);
                }
                LirType::Array(inner) | LirType::Pointer(inner) => {
                    collect_refs(module, inner, hits, classes, enums, ifaces)
                }
                LirType::Tuple(items) => {
                    for t in items.iter() {
                        collect_refs(module, t, hits, classes, enums, ifaces);
                    }
                }
                LirType::GenRef(Some(name)) => {
                    for ci in hits(name) {
                        classes.insert(ci);
                    }
                }
                _ => {}
            }
        }
        fn push_class(
            module: &Module,
            ci: usize,
            work: &mut Vec<usize>,
            classes: &mut BTreeSet<usize>,
            done: &mut BTreeSet<usize>,
        ) {
            let mut cur = Some(ci);
            let mut guard = 0;
            while let Some(c) = cur {
                guard += 1;
                if guard > module.classes.len() + 1 {
                    break;
                }
                classes.insert(c);
                if done.insert(c) {
                    if let Some(class) = module.classes.get(c) {
                        for m in class.methods.values() {
                            work.push(m.id);
                        }
                        if let Some(d) = class.deinit {
                            work.push(d);
                        }
                        for ii in &class.ifaces {
                            if let Some(iface) = module.interfaces.get(*ii) {
                                for im in &iface.methods {
                                    let mut c2 = Some(c);
                                    let mut g2 = 0;
                                    while let Some(cc) = c2 {
                                        g2 += 1;
                                        if g2 > module.classes.len() + 1 {
                                            break;
                                        }
                                        if let Some(mr) = module
                                            .classes
                                            .get(cc)
                                            .and_then(|x| x.methods.get(&im.name))
                                        {
                                            work.push(mr.id);
                                            break;
                                        }
                                        c2 = module.classes.get(cc).and_then(|x| x.parent);
                                    }
                                }
                            }
                        }
                        let short = class.name.rsplit('.').next().unwrap_or(&class.name);
                        for cand in [format!("{}.init", class.name), format!("{short}.init")] {
                            if let Some(id) = module.fn_index.get(cand.as_str()) {
                                work.push(*id);
                            }
                        }
                    }
                }
                cur = module.classes.get(c).and_then(|x| x.parent);
            }
        }
        let mut live: BTreeSet<usize> = (0..module.functions.len()).collect();
        let mut ref_classes: BTreeSet<usize> = (0..n).collect();
        let mut ref_enums: BTreeSet<usize> = (0..module.enums.len()).collect();
        let mut ref_ifaces: BTreeSet<usize> = (0..module.interfaces.len()).collect();
        let mut used_slots: BTreeSet<usize> = (0..module.statics.len()).collect();
        let mut used_foreign: BTreeSet<(Arc<str>, Arc<str>)> = module
            .foreign
            .iter()
            .map(|f| (f.lib.clone(), f.symbol.clone()))
            .collect();
        let mut roots: Vec<usize> = Vec::new();
        for entry in ["Main", "main"] {
            if let Some(id) = module.fn_id(entry) {
                roots.push(id);
            }
        }
        let restricted = !roots.is_empty();
        if restricted {
            for (i, f) in module.functions.iter().enumerate() {
                if f.asm_export.is_some() {
                    roots.push(i);
                }
                if f.is_pub && !f.name.contains('.') && !f.name.contains('#') {
                    roots.push(i);
                }
            }
            live.clear();
            ref_classes.clear();
            ref_enums.clear();
            ref_ifaces.clear();
            used_slots.clear();
            used_foreign.clear();
            let mut methods_done: BTreeSet<usize> = BTreeSet::new();
            let mut work: Vec<usize> = roots;
            let mut saw_value = false;
            let mut value_done = false;
            while !work.is_empty() || (saw_value && !value_done) {
                if work.is_empty() && saw_value && !value_done {
                    for (i, f) in module.functions.iter().enumerate() {
                        if f.is_closure {
                            work.push(i);
                        }
                    }
                    value_done = true;
                }
                let Some(fi) = work.pop() else { continue };
                if !live.insert(fi) {
                    continue;
                }
                let Some(func) = module.functions.get(fi) else {
                    continue;
                };
                for t in func
                    .locals
                    .iter()
                    .chain(func.params.iter())
                    .chain(func.sig_params.iter())
                    .chain(std::iter::once(&func.ret))
                {
                    collect_refs(
                        module,
                        t,
                        &hits,
                        &mut ref_classes,
                        &mut ref_enums,
                        &mut ref_ifaces,
                    );
                }
                for ci in ref_classes.clone() {
                    push_class(module, ci, &mut work, &mut ref_classes, &mut methods_done);
                }
                for block in &func.blocks {
                    walk_instrs(&block.instrs, &mut |ins| match ins {
                        Instr::Call(call) => match &call.target {
                            CallTarget::Fn(id) => work.push(*id),
                            CallTarget::Method { method, .. } => work.push(*method),
                            CallTarget::Dyn { method, .. } => {
                                let suffix = format!(".{method}");
                                for (fname, id) in &module.fn_index {
                                    if fname.ends_with(suffix.as_str()) {
                                        work.push(*id);
                                    }
                                }
                                for class in &module.classes {
                                    if let Some(mr) = class.methods.get(method.as_ref()) {
                                        work.push(mr.id);
                                    }
                                }
                            }
                            CallTarget::Value(_) => saw_value = true,
                            CallTarget::Foreign { lib, symbol } => {
                                used_foreign.insert((lib.clone(), symbol.clone()));
                            }
                            CallTarget::Builtin(_) => {}
                        },
                        Instr::ClosureNew { func, .. } => {
                            if *func != usize::MAX {
                                work.push(*func);
                            }
                        }
                        Instr::ThreadSpawn { func, .. }
                        | Instr::PoolSubmit { func, .. }
                        | Instr::PoolParallelFor { func, .. } => {
                            if *func != usize::MAX {
                                work.push(*func);
                            }
                        }
                        Instr::ObjNew { class, .. }
                        | Instr::ObjNewArena { class, .. }
                        | Instr::StackAlloc { class, .. } => {
                            if *class < module.classes.len() {
                                push_class(
                                    module,
                                    *class,
                                    &mut work,
                                    &mut ref_classes,
                                    &mut methods_done,
                                );
                            }
                        }
                        Instr::EnumNew { enu, .. } => {
                            ref_enums.insert(*enu);
                        }
                        Instr::StaticLoad { slot, .. } | Instr::StaticStore { slot, .. } | Instr::TlsLoad { slot, .. } | Instr::TlsStore { slot, .. } => {
                            used_slots.insert(*slot);
                        }
                        Instr::Cast { dst, .. } => {
                            if let Some(t) = func.locals.get(*dst as usize) {
                                collect_refs(
                                    module,
                                    t,
                                    &hits,
                                    &mut ref_classes,
                                    &mut ref_enums,
                                    &mut ref_ifaces,
                                );
                            }
                        }
                        Instr::InlineAsm(data) => {
                            for op in &data.operands {
                                if let AsmOperand::Sym { name } = op {
                                    if let Some(id) = module.fn_index.get(name.as_ref()) {
                                        work.push(*id);
                                    }
                                }
                            }
                        }
                        _ => {}
                    });
                }
            }
            loop {
                let before_classes = ref_classes.len();
                let before_enums = ref_enums.len();
                let add_fields = |ci: usize,
                                      classes: &mut BTreeSet<usize>,
                                      enums: &mut BTreeSet<usize>,
                                      ifaces: &mut BTreeSet<usize>| {
                    if let Some(class) = module.classes.get(ci) {
                        for ii in &class.ifaces {
                            ifaces.insert(*ii);
                        }
                        for f in &class.fields {
                            collect_refs(module, &f.ty, &hits, classes, enums, ifaces);
                        }
                    }
                };
                for ci in ref_classes.clone() {
                    add_fields(ci, &mut ref_classes, &mut ref_enums, &mut ref_ifaces);
                }
                for ei in ref_enums.clone() {
                    if let Some(en) = module.enums.get(ei) {
                        for v in &en.variants {
                            for t in v.payload.iter() {
                                collect_refs(
                                    module,
                                    t,
                                    &hits,
                                    &mut ref_classes,
                                    &mut ref_enums,
                                    &mut ref_ifaces,
                                );
                            }
                        }
                    }
                }
                if ref_classes.len() == before_classes && ref_enums.len() == before_enums {
                    break;
                }
            }
        }
        for (ci, c) in module.classes.iter().enumerate() {
            if !ref_classes.contains(&ci) {
                continue;
            }
            for f in &c.fields {
                scan_ty(module, &f.ty, &mut marked, &mut all, &hits, true);
            }
        }
        for (ei, e) in module.enums.iter().enumerate() {
            if !ref_enums.contains(&ei) {
                continue;
            }
            for v in &e.variants {
                for t in v.payload.iter() {
                    scan_ty(module, t, &mut marked, &mut all, &hits, true);
                }
            }
        }
        for (si, t) in module.statics.iter().enumerate() {
            if !used_slots.contains(&si) {
                continue;
            }
            scan_ty(module, t, &mut marked, &mut all, &hits, true);
        }
        for (ii, iface) in module.interfaces.iter().enumerate() {
            if !ref_ifaces.contains(&ii) {
                continue;
            }
            for m in &iface.methods {
                for t in m.params.iter() {
                    scan_ty(module, t, &mut marked, &mut all, &hits, true);
                }
                scan_ty(module, &m.ret, &mut marked, &mut all, &hits, true);
            }
        }
        for f in &module.foreign {
            if !used_foreign.contains(&(f.lib.clone(), f.symbol.clone())) {
                continue;
            }
            let mut seen = Vec::new();
            for t in f.params.iter() {
                scan_foreign_ty(module, t, &mut marked, &mut all, &hits, &mut seen);
            }
            scan_foreign_ty(module, &f.ret, &mut marked, &mut all, &hits, &mut seen);
        }
        for (fi, func) in module.functions.iter().enumerate() {
            if restricted && !live.contains(&fi) {
                continue;
            }
            if func.naked {
                all = true;
            }
            for t in func.locals.iter() {
                scan_ty(module, t, &mut marked, &mut all, &hits, false);
            }
            for t in func.params.iter().chain(func.sig_params.iter()) {
                scan_ty(module, t, &mut marked, &mut all, &hits, true);
            }
            scan_ty(module, &func.ret, &mut marked, &mut all, &hits, true);
            for block in &func.blocks {
                walk_instrs(&block.instrs, &mut |ins| match ins {
                    Instr::GenRefOf { obj, .. } => match func.locals.get(*obj as usize) {
                        Some(LirType::Obj(name)) => {
                            let found = hits(name);
                            if found.is_empty() {
                                all = true;
                            }
                            for ci in found {
                                mark_related(module, &mut marked, ci);
                            }
                        }
                        _ => {
                            all = true;
                        }
                    },
                    Instr::GenRefGet { gref, .. } => {
                        match func.locals.get(*gref as usize) {
                            Some(LirType::GenRef(Some(name))) => mark_name(&mut marked, name),
                            _ => {
                                all = true;
                            }
                        }
                    }
                    Instr::Cast { src, .. } => {
                        if matches!(func.locals.get(*src as usize), Some(LirType::Any)) {
                            all = true;
                        }
                    }
                    Instr::Call(call) => {
                        if !matches!(call.target, CallTarget::Fn(_) | CallTarget::Method { .. })
                            && call.dsts.iter().any(|d| {
                                matches!(
                                    func.locals.get(*d as usize),
                                    Some(LirType::GenRef(None))
                                )
                            })
                        {
                            all = true;
                        }
                    }
                    Instr::InlineAsm(_) => {
                        all = true;
                    }
                    _ => {}
                });
            }
        }
        if all {
            return vec![true; n];
        }
        marked
    }

    fn resolve_arena_dtors(&mut self) {
        fn rewrite(instrs: &mut [Instr], classes: &[ClassDesc]) {
            for ins in instrs.iter_mut() {
                match ins {
                    Instr::Call(call) => {
                        let target = match &call.target {
                            CallTarget::Builtin(name) => Some(name.clone()),
                            _ => None,
                        };
                        if let Some(name) = target {
                            if let Some(rest) = name.strip_prefix("__rnx_arena_dtor:") {
                                if let Ok(ci) = rest.parse::<usize>() {
                                    match classes.get(ci).and_then(|c| c.dtor) {
                                        Some(id) => call.target = CallTarget::Fn(id),
                                        None => {
                                            let arg = call.args.first().copied().unwrap_or(0);
                                            let span = call.span;
                                            *ins = Instr::Copy { span, dst: arg, src: arg };
                                        }
                                    }
                                }
                            }
                        }
                    }
                    Instr::Defer { body, .. } => {
                        let body = std::sync::Arc::make_mut(body);
                        rewrite(body, classes);
                    }
                    _ => {}
                }
            }
        }
        let classes = std::mem::take(&mut self.out.classes);
        for f in &mut self.out.functions {
            for b in &mut f.blocks {
                rewrite(&mut b.instrs, &classes);
            }
        }
        self.out.classes = classes;
    }

    fn synthesize_global_allocator(&mut self, m: &A::Module) {
        for decl in m.decls.iter() {
            let A::Decl::Class { name, attrs, .. } = &decl.node else {
                continue;
            };
            if !attrs.iter().any(|a| &*a.name == "GlobalAllocator") {
                continue;
            }
            let Some(ci) = self.out.class_index.get(name.as_ref()).copied() else {
                continue;
            };
            let class = &self.out.classes[ci];
            let alloc_id = class
                .methods
                .get("alloc")
                .map(|m| m.id)
                .or_else(|| self.out.fn_index.get(format!("{name}.alloc").as_str()).copied());
            let free_id = class
                .methods
                .get("free")
                .map(|m| m.id)
                .or_else(|| self.out.fn_index.get(format!("{name}.free").as_str()).copied());
            let (Some(alloc_id), Some(free_id)) = (alloc_id, free_id) else {
                continue;
            };
            let span = decl.span;
            let id = self.out.functions.len();
            self.out.functions.push(Function {
                name: Arc::from("__rnx_global_allocator_init"),
                params: Arc::from(Vec::new()),
                sig_params: Arc::from(Vec::new()),
                ret: LirType::Void,
                throws: false,
                is_unsafe: false,
                method_self: false,
                is_pub: true,
                is_closure: false,
                target_features: Arc::from(Vec::new()),
                naked: false,
                section: Arc::from(""),
                align: 0,
                asm_export: None,
                locals: vec![LirType::Closure, LirType::Closure],
                blocks: vec![Block {
                    instrs: vec![
                        Instr::ClosureNew { span, dst: 0, func: alloc_id, captures: Vec::new(), decay: false, decay_this: false },
                        Instr::ClosureNew { span, dst: 1, func: free_id, captures: Vec::new(), decay: false, decay_this: false },
                        Instr::Call(Box::new(CallData {
                            span,
                            dsts: Vec::new(),
                            err: None,
                            target: CallTarget::Builtin(Arc::from("__rnx_set_global_allocator")),
                            args: vec![0, 1],
                        })),
                    ],
                    term: Terminator::Ret(Vec::new()),
                }],
            });
            self.out.fn_index.insert(Arc::from("__rnx_global_allocator_init"), id);
            return;
        }
    }

    fn synthesize_panic_handler(&mut self, m: &A::Module) {
        for decl in m.decls.iter() {
            let A::Decl::Fn(f) = &decl.node else {
                continue;
            };
            if !f.attrs.iter().any(|a| &*a.name == "PanicHandler") {
                continue;
            }
            let Some(handler_id) = self.out.fn_index.get(f.name.as_ref()).copied() else {
                continue;
            };
            let span = decl.span;
            let id = self.out.functions.len();
            self.out.functions.push(Function {
                name: Arc::from("__rnx_panic_handler_init"),
                params: Arc::from(Vec::new()),
                sig_params: Arc::from(Vec::new()),
                ret: LirType::Void,
                throws: false,
                is_unsafe: false,
                method_self: false,
                is_pub: true,
                is_closure: false,
                target_features: Arc::from(Vec::new()),
                naked: false,
                section: Arc::from(""),
                align: 0,
                asm_export: None,
                locals: vec![LirType::Closure],
                blocks: vec![Block {
                    instrs: vec![
                        Instr::ClosureNew { span, dst: 0, func: handler_id, captures: Vec::new(), decay: false, decay_this: false },
                        Instr::Call(Box::new(CallData {
                            span,
                            dsts: Vec::new(),
                            err: None,
                            target: CallTarget::Builtin(Arc::from("__rnx_set_panic_handler")),
                            args: vec![0],
                        })),
                    ],
                    term: Terminator::Ret(Vec::new()),
                }],
            });
            self.out.fn_index.insert(Arc::from("__rnx_panic_handler_init"), id);
            return;
        }
    }

    fn synthesize_dtors(&mut self) {
        let needs_invalidate = self.genref_invalidate_classes();
        let mut dtors: Vec<(usize, usize)> = Vec::new();
        for (ci, class) in self.out.classes.iter().enumerate() {
            if class.is_struct {
                continue;
            }
            let owned: Vec<usize> = class
                .fields
                .iter()
                .enumerate()
                .filter(|(_, f)| {
                    matches!(
                        f.ty,
                        LirType::Obj(_)
                            | LirType::Str
                            | LirType::Array(_)
                            | LirType::Enum(_)
                            | LirType::Any
                            | LirType::Closure
                    )
                })
                .map(|(i, _)| i)
                .collect();
            let locals = vec![LirType::Obj(class.name.clone().into())];
            let mut instrs = Vec::new();
            if let Some(deinit) = class.deinit {
                instrs.push(Instr::Call(Box::new(CallData {
                    span: crate::instr::UNKNOWN_SPAN,
                    dsts: vec![],
                    err: None,
                    target: CallTarget::Fn(deinit),
                    args: vec![0],
                })));
            }
            for i in &owned {
                instrs.push(Instr::ReleaseField {
                    span: crate::instr::UNKNOWN_SPAN,
                    obj: 0,
                    field: *i, local: false,
                });
            }
            if needs_invalidate[ci] {
                instrs.push(Instr::GenRefInvalidate {
                    span: crate::instr::UNKNOWN_SPAN,
                    obj: 0,
                });
            }
            let id = self.out.functions.len();
            self.out.functions.push(Function {
                name: format!("__dtor_{}", class.name).into(),
                params: Arc::from(vec![LirType::Obj(class.name.clone().into())]),
                sig_params: Arc::from(vec![LirType::Obj(class.name.clone().into())]),
                ret: LirType::Void,
                throws: false,
                is_unsafe: false,
                method_self: false,
                is_pub: false,
                is_closure: false,
                target_features: Arc::from(Vec::<Arc<str>>::new()),
                naked: false,
                section: std::sync::Arc::from(""),
                align: 0,
                asm_export: None,
                locals,
                blocks: vec![crate::instr::Block {
                    instrs,
                    term: Terminator::Ret(vec![]),
                }],
            });
            dtors.push((ci, id));
        }
        for (ci, id) in dtors {
            self.out.classes[ci].dtor = Some(id);
        }
        self.synthesize_array_dtors();
        self.synthesize_enum_dtors();
    }

    fn synthesize_enum_dtors(&mut self) {
        // Dtor payload loads are destructive takes: backends must not
        // retain there (see in_enum_dtor); the Release drops the enum's own ref.
        for ei in 0..self.out.enums.len() {
            let owned: Vec<(usize, Vec<(usize, LirType)>)> = self.out.enums[ei]
                .variants
                .iter()
                .enumerate()
                .map(|(vi, v)| {
                    let slots = v
                        .payload
                        .iter()
                        .enumerate()
                        .filter(|(_, t)| {
                            matches!(
                                t,
                                LirType::Obj(_)
                                    | LirType::Str
                                    | LirType::Array(_)
                                    | LirType::Enum(_)
                                    | LirType::Any
                                    | LirType::Closure
                            )
                        })
                        .map(|(i, t)| (i, t.clone()))
                        .collect::<Vec<_>>();
                    (vi, slots)
                })
                .filter(|(_, slots)| !slots.is_empty())
                .collect();
            if owned.is_empty() {
                continue;
            }
            let ename = self.out.enums[ei].name.clone();
            let mut locals = vec![LirType::Enum(ei), LirType::I64];
            let exit_bb = 2 + owned.len();
            let default_bb = 1 + owned.len();
            let mut blocks = vec![crate::instr::Block {
                instrs: vec![Instr::EnumTag {
                    span: crate::instr::UNKNOWN_SPAN,
                    dst: 1,
                    scrut: 0,
                }],
                term: Terminator::Br(default_bb),
            }];
            let mut cases: Vec<(SwitchPat, usize)> = Vec::new();
            for (n, (vi, slots)) in owned.iter().enumerate() {
                let mut instrs = Vec::new();
                for (slot, ty) in slots {
                    let dst = locals.len() as Local;
                    locals.push(ty.clone());
                    instrs.push(Instr::EnumPayload {
                        span: crate::instr::UNKNOWN_SPAN,
                        dst,
                        scrut: 0,
                        index: *slot,
                    });
                    instrs.push(Instr::Release {
                        span: crate::instr::UNKNOWN_SPAN,
                        obj: dst, local: false,
                    });
                }
                blocks.push(crate::instr::Block {
                    instrs,
                    term: Terminator::Br(exit_bb),
                });
                cases.push((SwitchPat::Int(*vi as i64), 1 + n));
            }
            blocks.push(crate::instr::Block {
                instrs: Vec::new(),
                term: Terminator::Br(exit_bb),
            });
            blocks.push(crate::instr::Block {
                instrs: Vec::new(),
                term: Terminator::Ret(vec![]),
            });
            blocks[0].term = Terminator::Switch {
                span: crate::instr::UNKNOWN_SPAN,
                scrut: 1,
                cases,
                default: default_bb,
            };
            let id = self.out.functions.len();
            self.out.functions.push(Function {
                name: format!("__enum_dtor_{ename}").into(),
                params: Arc::from(vec![LirType::Enum(ei)]),
                sig_params: Arc::from(vec![LirType::Enum(ei)]),
                ret: LirType::Void,
                throws: false,
                is_unsafe: false,
                method_self: false,
                is_pub: false,
                is_closure: false,
                target_features: Arc::from(Vec::<Arc<str>>::new()),
                naked: false,
                section: std::sync::Arc::from(""),
                align: 0,
                asm_export: None,
                locals,
                blocks,
            });
            self.out.enums[ei].dtor = Some(id);
        }
    }

    fn synthesize_array_dtors(&mut self) {
        let mut seen: Vec<String> = Vec::new();
        let mut queue: Vec<LirType> = Vec::new();
        for f in &self.out.functions {
            for t in f.locals.iter().chain(f.params.iter()) {
                collect_drop_arrays(t, &mut queue);
            }
        }
        for c in &self.out.classes {
            for fld in &c.fields {
                collect_drop_arrays(&fld.ty, &mut queue);
            }
        }
        while let Some(elem) = queue.pop() {
            let key = type_key(&elem);
            if seen.contains(&key) || self.out.array_dtors.contains_key(key.as_str()) {
                continue;
            }
            seen.push(key.clone());
            if let LirType::Array(inner) = &elem {
                collect_drop_arrays(inner, &mut queue);
            }
            let id = self.out.functions.len();
            let name = format!("__arrdtor_{id}");
            let locals = vec![elem.clone()];
            let known_class = match &elem {
                LirType::Obj(n) => self.out.class_index.contains_key(&**n),
                _ => false,
            };
            let instrs = match &elem {
                LirType::Obj(_) if known_class => {
                    vec![Instr::Release {
                        span: crate::instr::UNKNOWN_SPAN,
                        obj: 0, local: false,
                    }]
                }
                LirType::Str
                | LirType::Array(_)
                | LirType::Enum(_)
                | LirType::Any
                | LirType::Error
                | LirType::Closure => {
                    vec![Instr::Release {
                        span: crate::instr::UNKNOWN_SPAN,
                        obj: 0, local: false,
                    }]
                }
                _ => Vec::new(),
            };
            let body = crate::instr::Block {
                instrs,
                term: Terminator::Ret(vec![]),
            };
            self.out.functions.push(Function {
                name: name.clone().into(),
                params: Arc::from(vec![elem.clone()]),
                sig_params: Arc::from(vec![elem]),
                ret: LirType::Void,
                throws: false,
                is_unsafe: false,
                method_self: false,
                is_pub: false,
                is_closure: false,
                target_features: Arc::from(Vec::<Arc<str>>::new()),
                naked: false,
                section: std::sync::Arc::from(""),
                align: 0,
                asm_export: None,
                locals,
                blocks: vec![body],
            });
            self.out.fn_index.insert(name.into(), id);
            self.out.array_dtors.insert(key.into(), id);
        }
    }

    fn collect_statics(&mut self, m: &A::Module) {
        fn walk_block(
            alloc: &std::sync::Mutex<StaticAlloc>,
            unit: &str,
            b: &A::Block,
        ) {
            for st in &b.stmts {
                walk_stmt(alloc, unit, st);
            }
        }
        fn walk_stmt(
            alloc: &std::sync::Mutex<StaticAlloc>,
            unit: &str,
            st: &A::Spanned<A::Stmt>,
        ) {
            match &st.node {
                A::Stmt::Var {
                    is_static: true,
                    name,
                    ..
                } => {
                    alloc
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .slot((unit.to_string(), st.span.start, st.span.end, name.to_string()));
                }
                A::Stmt::Var {
                    is_threadlocal: true,
                    name,
                    ..
                } => {
                    alloc
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .slot((unit.to_string(), st.span.start, st.span.end, name.to_string()));
                }
                A::Stmt::If { then, otherwise, .. } => {
                    walk_block(alloc, unit, then);
                    match otherwise {
                        Some(A::Else::Block(b)) => walk_block(alloc, unit, b),
                        Some(A::Else::If(s)) => walk_stmt(alloc, unit, s),
                        None => {}
                    }
                }
                A::Stmt::While { body, .. }
                | A::Stmt::DoWhile { body, .. }
                | A::Stmt::For { body, .. }
                | A::Stmt::Defer(body)
                | A::Stmt::UnsafeBlock(body)
                | A::Stmt::ArenaBlock { body, .. }
                | A::Stmt::Slot { body, .. } => walk_block(alloc, unit, body),
                A::Stmt::Guard { otherwise, .. } => walk_block(alloc, unit, otherwise),
                A::Stmt::Switch { cases, default, .. } => {
                    for case in cases {
                        for s in &case.body {
                            walk_stmt(alloc, unit, s);
                        }
                    }
                    if let Some(stmts) = default {
                        for s in stmts {
                            walk_stmt(alloc, unit, s);
                        }
                    }
                }
                A::Stmt::Try {
                    body, catch, finally, ..
                } => {
                    walk_block(alloc, unit, body);
                    if let Some((_, b)) = catch {
                        walk_block(alloc, unit, b);
                    }
                    if let Some(b) = finally {
                        walk_block(alloc, unit, b);
                    }
                }
                _ => {}
            }
        }
        fn walk_body(
            alloc: &std::sync::Mutex<StaticAlloc>,
            unit: &str,
            body: &A::FnBody,
        ) {
            if let A::FnBody::Block(b) = body {
                walk_block(alloc, unit, b);
            }
        }
        fn walk_member(
            alloc: &std::sync::Mutex<StaticAlloc>,
            class: &str,
            mem: &A::ClassMember,
        ) {
            match mem {
                A::ClassMember::Method(f) => {
                    walk_body(alloc, &format!("{class}.{}", f.name), &f.body)
                }
                A::ClassMember::Init { body, .. } => {
                    walk_block(alloc, &format!("{class}.init"), body)
                }
                A::ClassMember::Deinit(body) => {
                    walk_block(alloc, &format!("{class}.deinit"), body)
                }
                A::ClassMember::OnReload { body, .. } => {
                    walk_block(alloc, &format!("{class}.onReload"), body)
                }
                _ => {}
            }
        }
        let alloc = &self.static_alloc;
        for decl in m.decls.iter() {
            match &decl.node {
                A::Decl::Fn(f) => walk_body(alloc, &f.name, &f.body),
                A::Decl::Class { name, members, .. }
                | A::Decl::Struct { name, members, .. }
                | A::Decl::Trait { name, members, .. }
                | A::Decl::Interface { name, members, .. } => {
                    for mem in members {
                        walk_member(alloc, name, &mem.node);
                    }
                }
                A::Decl::Extension {
                    target, members, ..
                } => {
                    let tname = self
                        .ext_target_name(target, crate::instr::UNKNOWN_SPAN)
                        .unwrap_or_default();
                    for mem in members {
                        if let A::ClassMember::Method(f) = &mem.node {
                            walk_body(
                                alloc,
                                &format!("__ext_{tname}__{}", f.name),
                                &f.body,
                            );
                        }
                    }
                }
                A::Decl::Stmt(s) => walk_stmt(alloc, "Main", s),
                _ => {}
            }
        }
    }

    fn bodies(
        &mut self,
        m: &'x A::Module,
        mut reuse: Option<Reuse<'_>>,
    ) -> Result<(), Diagnostic> {
        let mut jobs: Vec<(usize, BodySrc<'_>)> = Vec::new();
        let mut implicit_super: BTreeMap<usize, usize> = BTreeMap::new();
        self.propagate_init_throws(m);
        if let Some(prev) = reuse.as_ref() {
            let mut alloc = self
                .static_alloc
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            alloc.types = prev.statics().iter().cloned().map(Some).collect();
        }
        self.collect_statics(m);
        for decl in m.decls.iter() {
            match &decl.node {
                A::Decl::Fn(f) => {
                    let id = self.out.fn_index[&*f.name];
                    jobs.push((id, BodySrc::Fn(f)));
                }
                A::Decl::Class { name, members, .. } | A::Decl::Struct { name, members, .. } => {
                    for mem in members {
                        match &mem.node {
                            A::ClassMember::Method(f) => {
                                let q = format!("{}.{}", name, f.name);
                                jobs.push((self.out.fn_index[q.as_str()], BodySrc::Fn(f)));
                            }
                            A::ClassMember::Init { params, body } => {
                                let q = format!("{name}.init");
                                let id = self.out.fn_index[q.as_str()];
                                self.plan_super(m, name, body, mem.span, id, &mut implicit_super);
                                jobs.push((id, BodySrc::Init(params.as_slice(), body)));
                            }
                            A::ClassMember::Deinit(body) => {
                                let q = format!("{name}.deinit");
                                jobs.push((self.out.fn_index[q.as_str()], BodySrc::Bare(&[], body)));
                            }
                            A::ClassMember::OnReload { params, body } => {
                                let q = format!("{name}.onReload");
                                jobs.push((
                                    self.out.fn_index[q.as_str()],
                                    BodySrc::Bare(params.as_slice(), body),
                                ));
                            }
                            _ => {}
                        }
                    }
                }
                A::Decl::Extension {
                    target, members, ..
                } => {
                    let tname = self
                        .ext_target_name(target, crate::instr::UNKNOWN_SPAN)
                        .unwrap_or_default();
                    for mem in members {
                        if let A::ClassMember::Method(f) = &mem.node {
                            let q = format!("__ext_{tname}__{}", f.name);
                            if let Some(id) = self.out.fn_index.get(q.as_str()).copied() {
                                jobs.push((id, BodySrc::Fn(f)));
                            }
                        }
                    }
                }
                _ => {}
            }
        }
        let named_count = self.out.functions.len();
        let mut copied: BTreeMap<usize, usize> = BTreeMap::new();
        let mut queue: std::collections::VecDeque<(usize, BodySrc<'_>)> = jobs.into();
        let mut reused = 0usize;
        let mut lowered = 0usize;
        while let Some((id, src)) = queue.pop_front() {
            if let Some(prev) = reuse.as_mut()
                && !matches!(src, BodySrc::Closure(_))
            {
                let name = self
                    .out
                    .functions
                    .get(id)
                    .map(|f| f.name.clone())
                    .unwrap_or_default();
                if !prev.changed().contains(&*name)
                    && prev.has_function(id, &name)
                    && copy_function_with_closures(
                        prev,
                        id,
                        named_count,
                        &mut self.out,
                        &mut copied,
                    )
                {
                    reused += 1;
                    continue;
                }
            }
            lowered += 1;
            let module = std::mem::replace(&mut self.out, Module::default());
            let prefix = module
                .functions
                .get(id)
                .map(|f| format!("{}::", f.name))
                .unwrap_or_default();
            let mut b = Builder::new(
                &module,
                &self.defaults,
                &self.param_info,
                &self.param_tys,
                &self.field_opt,
                &self.field_targs,
                &self.ret_tys,
                &self.nub_fields,
                &self.generic_fns,
                &self.extensions,
                &self.ext_self,
                &self.mod_consts,
                &self.runtime_alias,
                self.explicit_std_collections,
                &self.macro_fns,
                &self.variant_all,
                &self.static_alloc,
                id,
                prefix,
            );
            b.implicit_super = implicit_super.get(&id).copied();
            let is_closure_body = matches!(src, BodySrc::Closure(_));
            if let BodySrc::Fn(f) = &src {
                b.fn_tparams = f.type_params.iter().map(|t| t.to_string()).collect();
                if let Some(fname) = module.functions.get(id).map(|f| f.name.clone()) {
                    if let Some(target) = self.ext_self.get(&*fname) {
                        for a in &target.args {
                            if a.fn_sig.is_none()
                                && a.args.is_empty()
                                && a.tuple.is_empty()
                                && a.path.len() == 1
                                && !b.fn_tparams.iter().any(|p| p.as_str() == &*a.path[0])
                            {
                                b.fn_tparams.push(a.path[0].to_string());
                            }
                        }
                    }
                }
            }
            let r = match src {
                BodySrc::Fn(f) => b.lower_fn_body(&f),
                BodySrc::Init(params, body) => b.lower_init_body(params, body),
                BodySrc::Bare(params, body) => b.lower_bare_body(params, body),
                BodySrc::Closure(p) => {
                    b.closure_prefix = p.prefix.clone();
                    b.enclosing = p.enclosing.clone();
                    b.lower_closure_body(p)
                }
            };
            let (mut func, patches, pending, mut diags) = b.finish();
            if is_closure_body {
                func.is_closure = true;
            }
            self.out = module;
            self.out.functions[id] = func;
            self.diags.append(&mut diags);
            r?;
            for p in pending {
                let cid = self.out.functions.len();
                self.out.functions.push(closure_function(&self.out, &p));
                self.out.fn_index.insert(p.name.clone().into(), cid);
                queue.push_back((cid, BodySrc::Closure(p)));
            }
            for (bb, ix, name) in patches {
                let cid = *self
                    .out
                    .fn_index
                    .get(name.as_str())
                    .ok_or_else(|| Diagnostic::new(Code::E108, "closure target lost"))?;
                match &mut self.out.functions[id].blocks[bb].instrs[ix] {
                    Instr::ClosureNew { func, .. } => *func = cid,
                    _ => {
                        return Err(Diagnostic::new(Code::E108, "closure patch lost"));
                    }
                }
            }
        }
        mark_direct_closure_targets(&mut self.out);
        if std::env::var_os("RNX_DEV_TRACE").is_some() {
            eprintln!("[rnx dev] lir reuse: {reused} reused, {lowered} lowered");
        }
        Ok(())
    }
}

fn mark_direct_closure_targets(module: &mut Module) {
    let mut marked: BTreeSet<usize> = BTreeSet::new();
    for f in &module.functions {
        for block in &f.blocks {
            for ins in &block.instrs {
                if let Instr::ClosureNew { func, .. } = ins
                    && *func != usize::MAX
                    && *func < module.functions.len()
                {
                    marked.insert(*func);
                }
            }
        }
    }
    for id in marked {
        module.functions[id].is_closure = true;
    }
}

fn closure_targets(f: &Function) -> BTreeSet<usize> {
    let mut out = BTreeSet::new();
    for block in &f.blocks {
        for ins in &block.instrs {
            if let Instr::ClosureNew { func, .. } = ins
                && *func != usize::MAX
            {
                out.insert(*func);
            }
        }
    }
    out
}

fn patch_closure_targets(f: &mut Function, map: &BTreeMap<usize, usize>) {
    for block in &mut f.blocks {
        for ins in &mut block.instrs {
            if let Instr::ClosureNew { func, .. } = ins
                && let Some(new) = map.get(func)
            {
                *func = *new;
            }
        }
    }
}

fn empty_function() -> Function {
    Function {
        name: Arc::from(""),
        params: Arc::from(Vec::new()),
        sig_params: Arc::from(Vec::new()),
        ret: LirType::Any,
        throws: false,
        is_unsafe: false,
        method_self: false,
        is_pub: false,
        is_closure: false,
        target_features: Arc::from(Vec::<Arc<str>>::new()),
        naked: false,
        section: std::sync::Arc::from(""),
        align: 0,
        asm_export: None,
        locals: Vec::new(),
        blocks: Vec::new(),
    }
}

fn copy_function_with_closures(
    prev: &mut Reuse<'_>,
    old_id: usize,
    named_count: usize,
    out: &mut Module,
    copied: &mut BTreeMap<usize, usize>,
) -> bool {
    if copied.contains_key(&old_id) {
        return true;
    }
    let Some(original) = prev.take_function(old_id) else {
        return false;
    };
    let new_id = if old_id < named_count {
        if out.functions.get(old_id).map(|f| &f.name) != Some(&original.name) {
            return false;
        }
        old_id
    } else {
        out.functions.len()
    };
    if let Some(existing) = out.fn_index.get(&original.name)
        && *existing != new_id
        && old_id >= named_count
    {
        return false;
    }
    copied.insert(old_id, new_id);
    let orig_name = original.name.clone();
    let targets = closure_targets(&original);
    if new_id == out.functions.len() {
        out.functions.push(original);
    } else {
        out.functions[new_id] = original;
    }
    out.fn_index.insert(orig_name, new_id);
    for target in targets {
        if !copy_function_with_closures(prev, target, named_count, out, copied) {
            return false;
        }
    }
    let mut patched = std::mem::replace(&mut out.functions[new_id], empty_function());
    patch_closure_targets(&mut patched, copied);
    out.functions[new_id] = patched;
    true
}

impl<'a, 'ast> Builder<'a, 'ast> {
    fn variant_of(&self, name: &str) -> Option<(usize, usize)> {
        self.variant_all.get(name).and_then(|v| v.first().copied())
    }

    fn enum_by_name(&self, name: &str) -> Option<usize> {
        if let Some(id) = self.module.enum_index.get(name) {
            return Some(*id);
        }
        let short = short_name(name);
        let mut found = None;
        for (id, e) in self.module.enums.iter().enumerate() {
            if short_name(&e.name) == short {
                if found.is_some() {
                    return None;
                }
                found = Some(id);
            }
        }
        found
    }

    fn variant_of_path<P: AsRef<str>>(&self, path: &[P]) -> Option<(usize, usize)> {
        let vname = path.last()?;
        for &(id, vi) in self.variant_all.get(vname.as_ref())? {
            if path.len() > 1
                && short_name(&self.module.enums[id].name) != short_name(path[path.len() - 2].as_ref())
            {
                continue;
            }
            return Some((id, vi));
        }
        None
    }

    fn variant_of_path_typed<P: AsRef<str>>(&self, path: &[P], ty: &LirType) -> Option<(usize, usize)> {
        if path.len() == 1 {
            if let LirType::Enum(enu) = ty {
                if let Some(vname) = path.last() {
                    if let Some(vi) = self.module.enums[*enu].variant_index.get(vname.as_ref()) {
                        return Some((*enu, *vi));
                    }
                }
            }
        }
        self.variant_of_path(path)
    }

    fn variant_of_path_with_arity<P: AsRef<str>>(&self, path: &[P], arity: usize) -> Option<(usize, usize)> {
        let vname = path.last()?;
        for &(id, vi) in self.variant_all.get(vname.as_ref())? {
            let e = &self.module.enums[id];
            if path.len() > 1 && short_name(&e.name) != short_name(path[path.len() - 2].as_ref()) {
                continue;
            }
            if e.variants[vi].payload.len() == arity {
                return Some((id, vi));
            }
        }
        None
    }

    fn current_class(&self) -> Option<&str> {
        self.enclosing.as_deref()
    }

    fn check_field(&mut self, ci: usize, field: &str, span: Span) -> Result<usize, Diagnostic> {
        let desc = &self.module.classes[ci];
        let current = self.current_class().map(|c| c.to_string());
        let fi = *desc
            .field_index
            .get(field)
            .ok_or_else(|| self.err(Code::E108, format!("unknown field `{field}`"), span))?;
        if desc.fields[fi].private && current.as_deref() != Some(&*desc.fields[fi].owner) {
            return self.fail(self.err(
                Code::E203,
                format!(
                    "private field `{}.{field}` accessed outside its class",
                    desc.fields[fi].owner
                ),
                span,
            ));
        }
        Ok(fi)
    }

    fn check_method(&mut self, ci: usize, method: &str, span: Span) -> Result<usize, Diagnostic> {
        let desc = &self.module.classes[ci];
        let current = self.current_class().map(|c| c.to_string());
        let target = desc
            .methods
            .get(method)
            .cloned()
            .ok_or_else(|| self.err(Code::E108, format!("unknown method `{method}`"), span))?;
        if target.private && current.as_deref() != Some(&*target.owner) {
            return self.fail(self.err(
                Code::E203,
                format!(
                    "private method `{}.{method}` accessed outside its class",
                    target.owner
                ),
                span,
            ));
        }
        Ok(target.id)
    }

    fn super_parent(&self, span: Span) -> Result<usize, Diagnostic> {
        let cname = self
            .current_class()
            .ok_or_else(|| self.err(Code::E108, "`super` used outside of a class method", span))?;
        let ci =
            *self.module.class_index.get(cname).ok_or_else(|| {
                self.err(Code::E108, "`super` used outside of a class method", span)
            })?;
        self.module.classes[ci]
            .parent
            .ok_or_else(|| self.err(Code::E108, format!("`{cname}` has no parent class"), span))
    }

    fn lower_super_call(
        &mut self,
        field: &str,
        args: &impl ArgList<'ast>,
        targs: &'ast [A::Type],
        span: Span,
    ) -> Result<(Local, Simple), Diagnostic> {
        let pi = self.super_parent(span)?;
        let mid = self.check_method(pi, field, span)?;
        let mname = self.module.functions[mid].name.clone();
        let slf = self
            .self_local
            .ok_or_else(|| self.err(Code::E108, "`super` used outside of a class method", span))?;
        let needs_resolve = args.any_named()
            || self
                .param_info
                .get(&*mname)
                .map(|p| p.iter().any(|(_, d)| d.is_some()))
                .unwrap_or(false);
        let mut full = vec![slf];
        let mut seed = BTreeMap::new();
        if needs_resolve {
            let (rv, rs) = self.resolve_call_args(mid, args, span)?;
            full.extend(rv);
            seed = rs;
        } else {
            let mname = self.module.functions[mid].name.clone();
            let pmap: &'a BTreeMap<String, Vec<(String, A::Type)>> = self.param_tys;
            let ptys = pmap.get(&*mname);
            for i in 0..args.len() {
            let a = args.view(i);
                match ptys.and_then(|v| v.get(i)) {
                    Some((_, d)) => full.push(a.lower_declared(self, Some(d))?.0),
                    None => full.push(a.lower(self)?.0),
                }
            }
        }
        let slf0 = full.first().copied();
        self.call_fn_ex(mid, targs, full, &seed, span, slf0)
    }

    fn lower_super_init(
        &mut self,
        args: &impl ArgList<'ast>,
        span: Span,
    ) -> Result<(Local, Simple), Diagnostic> {
        let pi = self.super_parent(span)?;
        let pname = self.module.classes[pi].name.clone();
        let q = format!("{pname}.init");
        let id = self.module.fn_index.get(q.as_str()).copied().ok_or_else(|| {
            self.err(
                Code::E108,
                format!("`{pname}` has no initializer to call with `super(...)`"),
                span,
            )
        })?;
        let slf = self
            .self_local
            .ok_or_else(|| self.err(Code::E108, "`super` used outside of a class method", span))?;
        let needs_resolve = args.any_named()
            || self
                .param_info
                .get(&q)
                .map(|p| p.iter().any(|(_, d)| d.is_some()))
                .unwrap_or(false);
        let mut argv = vec![slf];
        if needs_resolve {
            let (rv, _) = self.resolve_call_args(id, args, span)?;
            argv.extend(rv);
        } else {
            let pmap: &'a BTreeMap<String, Vec<(String, A::Type)>> = self.param_tys;
            let ptys = pmap.get(&q);
            for i in 0..args.len() {
            let a = args.view(i);
                match ptys.and_then(|v| v.get(i)) {
                    Some((_, d)) => argv.push(a.lower_declared(self, Some(d))?.0),
                    None => argv.push(a.lower(self)?.0),
                }
            }
        }
        self.emit_checked_call(id, &[], &argv, span)?;
        let dst = self.local(LirType::Null);
        self.emit(Instr::Const {
            span,
            dst,
            lit: Lit::Null,
        });
        Ok((dst, Simple::Other))
    }

    fn lookup(&self, name: &str) -> Option<(Local, Simple, LirType)> {
        for s in self.scopes.iter().rev() {
            if let Some(v) = s.get(name) {
                return Some(v.clone());
            }
        }
        None
    }

    fn mod_const_emit(&mut self, name: &str, span: Span) -> Option<(Local, Simple)> {
        let (lit, lt, s) = self.mod_consts.get(name).cloned()?;
        let dst = self.local(lt);
        self.emit(Instr::Const { span, dst, lit });
        Some((dst, s))
    }

    fn push_scope(&mut self) {
        self.scopes.push(BTreeMap::new());
        self.scope_marks.push(self.targ_log.len());
    }

    fn emit_scope_releases(&mut self) {
        if !self.terminated {
            enum Release {
                Local(Local),
                Iface(Local, usize),
            }
            let mut releases: Vec<Release> = Vec::new();
            if let Some(scope) = self.scopes.last() {
                for (_, (l, _, t)) in scope.iter() {
                    if self.moved.contains(l) {
                        continue;
                    }
                    if let LirType::Obj(name) = t {
                        if let Some(ci) = self.module.class_index.get(&**name) {
                            if !self.module.classes[*ci].is_struct {
                                releases.push(Release::Local(*l));
                            }
                        } else if let Some(ii) = self.module.interface_index.get(&**name).copied() {
                            releases.push(Release::Iface(*l, ii));
                        }
                    } else if matches!(
                        t,
                        LirType::Str | LirType::Array(_) | LirType::Any | LirType::Error
                    ) {
                        releases.push(Release::Local(*l));
                    }
                }
            }
            for release in releases {
                match release {
                    Release::Local(l) => {
                        self.emit(Instr::Release {
                            span: crate::instr::UNKNOWN_SPAN,
                            obj: l, local: false,
                        });
                    }
                    Release::Iface(l, ii) => {
                        self.emit_iface_release(l, ii, crate::instr::UNKNOWN_SPAN);
                    }
                }
            }
        }
    }

    fn pop_scope(&mut self) {
        self.emit_scope_releases();
        self.scopes.pop();
        if let Some(mark) = self.scope_marks.pop() {
            while self.targ_log.len() > mark {
                if let Some((name, old)) = self.targ_log.pop() {
                    match old {
                        Some(t) => self.var_targs.insert(name, t),
                        None => self.var_targs.remove(&name),
                    };
                }
            }
        }
    }

    fn record_construct_targs(&mut self, name: &str, value: &A::Expr) {
        let targs = match value {
            A::Expr::Call {
                callee, type_args, ..
            } => match &callee.node {
                A::Expr::Ident(cn) => {
                    let is_generic = self
                        .module
                        .class_index
                        .get(&**cn)
                        .is_some_and(|ci| !self.module.classes[*ci].type_params.is_empty());
                    if is_generic && !type_args.is_empty() {
                        Some(type_args.iter().map(|t| self.resolve_here(t)).collect())
                    } else {
                        None
                    }
                }
                _ => None,
            },
            A::Expr::New {
                target, type_args, ..
            } => {
                let is_generic = self
                    .module
                    .class_index
                    .get(&**target)
                    .is_some_and(|ci| !self.module.classes[*ci].type_params.is_empty());
                if is_generic && !type_args.is_empty() {
                    Some(type_args.iter().map(|t| self.resolve_here(t)).collect())
                } else {
                    None
                }
            }
            _ => None,
        };
        self.record_targs(name, targs);
    }

    fn record_targs(&mut self, name: &str, targs: Option<Vec<LirType>>) {
        let old = self.var_targs.get(name).cloned();
        self.targ_log.push((name.to_string(), old));
        match targs {
            Some(t) => self.var_targs.insert(name.to_string(), t),
            None => self.var_targs.remove(name),
        };
    }

    fn resolve_targ<P: AsRef<str>>(&self, t: &A::Type, tps: &[P], args: &[LirType]) -> LirType {
        if t.fn_sig.is_some() {
            return LirType::Closure;
        }
        if !t.tuple.is_empty() {
            return LirType::Tuple(
                t.tuple
                    .iter()
                    .map(|x| self.resolve_targ(x, tps, args))
                    .collect(),
            );
        }
        if t.path.len() == 1 {
            if let Some(i) = tps.iter().position(|p| p.as_ref() == &*t.path[0]) {
                return args.get(i).cloned().unwrap_or(LirType::Any);
            }
        }
        if t.args.len() == 1
            && t.args[0].fn_sig.is_none()
            && t.args[0].args.is_empty()
            && t.args[0].tuple.is_empty()
        {
            let full = t.path.join(".");
            let short = short_name(&full).to_string();
            if full == "std.prelude.Result" || short == "Result" {
                let inner = self.resolve_targ(&t.args[0], tps, args);
                if let Some(ei) = self.module.enum_index.get("std.prelude.Result").copied() {
                    let _ = inner;
                    return LirType::Enum(ei);
                }
            }
            if t.path.len() == 1 && &*t.path[0] == "Array" {
                return LirType::Array(Arc::new(self.resolve_targ(&t.args[0], tps, args)));
            }
        }
        self.resolve_here(t)
    }

    fn recv_opt_payload(&self, recv: &str, fname: &str, class: &str) -> Option<LirType> {
        let targs = self.var_targs.get(recv)?;
        let ci = *self.module.class_index.get(class)?;
        let tps = &self.module.classes[ci].type_params;
        if tps.len() != targs.len() || tps.is_empty() {
            return None;
        }
        let rmap: &'a BTreeMap<String, A::Type> = self.ret_tys;
        let ret = rmap.get(fname)?;
        let arg = option_arg(ret)?;
        let inner = self.resolve_targ(arg, tps, targs);
        if matches!(inner, LirType::Any) {
            return None;
        }
        Some(inner)
    }

    fn expand_value(&mut self, v: Local, span: Span) -> Result<Vec<Local>, Diagnostic> {
        if let Some(elems) = self.tuples.get(&v).cloned() {
            let mut out = Vec::with_capacity(elems.len());
            for e in elems {
                out.extend(self.expand_value(e, span)?);
            }
            return Ok(out);
        }
        if let Some((lo, hi, incl, step)) = self.ranges.get(&v).cloned() {
            return Ok(vec![lo, hi, incl, step]);
        }
        Ok(vec![v])
    }

    fn lower_return_value(&mut self, v: Local, span: Span) -> Result<Vec<Local>, Diagnostic> {
        let rt = self.func.ret.clone();
        if self.tuples.contains_key(&v) || self.ranges.contains_key(&v) {
            let want_tuple = self.tuples.contains_key(&v);
            let want_range = self.ranges.contains_key(&v);
            if want_tuple && !matches!(rt, LirType::Tuple(_)) {
                return self.fail(self.err(
                    Code::E108,
                    "tuple value cannot be used in a return value",
                    span,
                ));
            }
            if want_range && !matches!(rt, LirType::Range) {
                return self.fail(self.err(
                    Code::E108,
                    "range value cannot be used in a return value",
                    span,
                ));
            }
            let slots = crate::instr::flat_sig(&rt);
            let elems = self.expand_value(v, span)?;
            if elems.len() != slots.len() {
                return self.fail(self.err(
                    Code::E108,
                    format!(
                        "multi-value return has {} values but the signature needs {}",
                        elems.len(),
                        slots.len()
                    ),
                    span,
                ));
            }
            return Ok(elems
                .into_iter()
                .zip(slots.iter())
                .map(|(el, st)| self.coerce_to_slot(el, st, span))
                .collect());
        }
        if matches!(rt, LirType::Tuple(_)) {
            return self.fail(self.err(Code::E108, "tuple return needs a tuple value", span));
        }
        if matches!(rt, LirType::Range) {
            return self.fail(self.err(Code::E108, "range return needs a range value", span));
        }
        let ret_nub = self.ret_tys.get(&*self.func.name).is_some_and(|t| nub_ty(t));
        if ret_nub {
            if self.nub_has(v) {
                return Ok(vec![v]);
            }
            let vt = self
                .func
                .locals
                .get(v as usize)
                .cloned()
                .unwrap_or(LirType::Any);
            match vt {
                LirType::I64 | LirType::Bool | LirType::F64(_) | LirType::F32(_) => {
                    let dst = self.local(vt);
                    self.nub_box(dst, v, span);
                    return Ok(vec![dst]);
                }
                LirType::Null => return Ok(vec![v]),
                _ => {}
            }
        }
        let v = self.nub_use(v, span);
        let out = self.coerce_to_slot(v, &rt, span);
        if out == v && self.closure_captures.contains(&v) {
            let ty = self
                .func
                .locals
                .get(v as usize)
                .cloned()
                .unwrap_or(LirType::Any);
            if heap_type(&ty) {
                self.emit(Instr::Retain { span, obj: v, local: false, });
            }
        }
        Ok(vec![out])
    }

    fn resolve_here(&self, t: &A::Type) -> LirType {
        meth_ty(self.module, self.enclosing.as_deref(), &self.fn_tparams, t)
    }

    fn result_chain(&self, t: &A::Type) -> Vec<LirType> {
        let mut out = Vec::new();
        let mut cur = t;
        loop {
            let is_result = cur.path.len() == 1 && short_name(&cur.path[0]) == "Result"
                || cur.path.join(".") == "std.prelude.Result";
            if !is_result || cur.args.is_empty() {
                break;
            }
            let arg = &cur.args[0];
            let pt = self.resolve_here(arg);
            if matches!(pt, LirType::Any | LirType::Null) || !type_resolved(self.module, &pt) {
                break;
            }
            out.push(pt);
            cur = arg;
        }
        out
    }

    fn result_chain_from_targs(&self, targs: &[A::Type]) -> Vec<LirType> {
        let Some(first) = targs.first() else {
            return Vec::new();
        };
        let pt = self.resolve_here(first);
        if matches!(pt, LirType::Any | LirType::Null) || !type_resolved(self.module, &pt) {
            return Vec::new();
        }
        let mut out = vec![pt];
        out.extend(self.result_chain(first));
        out
    }

    fn shifted_result_chain(&self, src: Local) -> Vec<LirType> {
        self.payload_chain
            .get(&src)
            .map(|c| {
                if c.len() > 1 {
                    c[1..].to_vec()
                } else {
                    Vec::new()
                }
            })
            .unwrap_or_default()
    }

    fn note_extracted(&mut self, dst: Local, inner_ty: LirType, chain: Vec<LirType>) {
        let is_result_value = matches!(&inner_ty, LirType::Enum(ei) if self.module.enums.get(*ei).is_some_and(|d| &*d.name == "std.prelude.Result"));
        if is_result_value {
            if let Some(first) = chain.first() {
                self.precise.insert(dst, first.clone());
                self.payload_chain.insert(dst, chain);
            } else {
                self.payload_chain.remove(&dst);
                self.precise.remove(&dst);
            }
        } else {
            self.payload_chain.remove(&dst);
            self.precise.insert(dst, inner_ty);
        }
    }

    fn eff_span(child: Span, parent: Span) -> Span {
        if child == crate::instr::UNKNOWN_SPAN {
            parent
        } else {
            child
        }
    }

    fn lower_vec_method(
        &mut self,
        obj: Local,
        ty: LirType,
        field: &str,
        argv: Vec<Local>,
        span: Span,
    ) -> Result<(Local, Simple), Diagnostic> {
        let is_f = ty == LirType::Vec4f;
        let lane_ty = if is_f {
            LirType::F64(FloatKind::Strict)
        } else {
            LirType::I64
        };
        let lane_simple = if is_f { Simple::Strict } else { Simple::Int };
        match field {
            "x" | "y" | "z" | "w" => {
                if !argv.is_empty() {
                    return self.fail(self.err(
                        Code::E108,
                        format!("`{field}` takes no args"),
                        span,
                    ));
                }
                let lane = match field {
                    "x" => 0,
                    "y" => 1,
                    "z" => 2,
                    _ => 3,
                };
                let li = self.local(LirType::I64);
                self.emit(Instr::Const {
                    span,
                    dst: li,
                    lit: Lit::Int(lane as i64),
                });
                let dst = self.local(lane_ty);
                self.emit(Instr::VecExtract {
                    span,
                    dst,
                    vec: obj,
                    lane: li,
                });
                Ok((dst, lane_simple))
            }
            "get" => {
                if argv.len() != 1 {
                    return self.fail(self.err(Code::E108, "`get` takes 1 arg", span));
                }
                if self.func.locals[argv[0] as usize] != LirType::I64 {
                    return self.fail(self.err(Code::E108, "`get` needs an Int lane", span));
                }
                let dst = self.local(lane_ty);
                self.emit(Instr::VecExtract {
                    span,
                    dst,
                    vec: obj,
                    lane: argv[0],
                });
                Ok((dst, lane_simple))
            }
            "dot" => {
                if !is_f {
                    return self.fail(self.err(Code::E108, "`dot` needs Vec4f", span));
                }
                if argv.len() != 1 {
                    return self.fail(self.err(Code::E108, "`dot` takes 1 arg", span));
                }
                if self.func.locals[argv[0] as usize] != LirType::Vec4f {
                    return self.fail(self.err(Code::E108, "`dot` needs a Vec4f argument", span));
                }
                let dst = self.local(LirType::F64(FloatKind::Strict));
                self.emit(Instr::VecDot {
                    span,
                    dst,
                    lhs: obj,
                    rhs: argv[0],
                });
                Ok((dst, Simple::Strict))
            }
            "min" | "max" => {
                if !is_f {
                    return self.fail(self.err(Code::E108, format!("`{field}` needs Vec4f"), span));
                }
                if argv.len() != 1 {
                    return self.fail(self.err(Code::E108, format!("`{field}` takes 1 arg"), span));
                }
                if self.func.locals[argv[0] as usize] != LirType::Vec4f {
                    return self.fail(self.err(
                        Code::E108,
                        format!("`{field}` needs a Vec4f argument"),
                        span,
                    ));
                }
                let op = if field == "min" {
                    VecOp::Min
                } else {
                    VecOp::Max
                };
                let dst = self.local(LirType::Vec4f);
                self.emit(Instr::VecArith {
                    span,
                    dst,
                    op,
                    kind: VecKind::F,
                    lhs: obj,
                    rhs: argv[0],
                });
                Ok((dst, Simple::Other))
            }
            "sqrt" => {
                if !is_f {
                    return self.fail(self.err(Code::E108, "`sqrt` needs Vec4f", span));
                }
                if !argv.is_empty() {
                    return self.fail(self.err(Code::E108, "`sqrt` takes no args", span));
                }
                let dst = self.local(LirType::Vec4f);
                self.emit(Instr::VecUnary {
                    span,
                    dst,
                    op: VecUnaryOp::Sqrt,
                    src: obj,
                });
                Ok((dst, Simple::Other))
            }
            _ => self.fail(self.err(Code::E108, format!("unknown vector method `{field}`"), span)),
        }
    }
}

#[cfg(test)]
mod incremental_tests {
    use super::*;
    use frontend::parser::Parser;

    fn parse(src: &str) -> A::Module {
        Parser::parse_module(src).expect("test source parses")
    }

    fn dump(module: &Module, name: &str) -> String {
        let id = module.fn_index[name];
        format!("{:?}", module.functions[id])
    }

    #[test]
    fn reuses_unchanged_function_bodies() {
        let old = parse(
            "fn A(): Int { return 1; }\nfn B(): Int { return A(); }\nfn Main(): Int { return B(); }",
        );
        let prev = lower(&old).expect("initial lower");
        let new = parse(
            "fn A(): Int { return 2; }\nfn B(): Int { return A(); }\nfn Main(): Int { return B(); }",
        );
        let changed = BTreeSet::from(["A".to_string()]);
        let next = lower_incremental(&new, prev.clone(), &changed).expect("incremental lower");
        assert_eq!(next.functions.len(), prev.functions.len());
        assert_eq!(dump(&next, "B"), dump(&prev, "B"));
        assert_eq!(dump(&next, "Main"), dump(&prev, "Main"));
        assert_ne!(dump(&next, "A"), dump(&prev, "A"));
    }

    #[test]
    fn switch_pattern_resolves_shared_variant_name_by_payload_arity() {
        let module = parse(
            "enum LineHeightValue {\n\
                Absolute(Float)\n\
             }\n\
             enum Position {\n\
                Static,\n\
                Absolute,\n\
             }\n\
             fn tag(p: Position): Int {\n\
                return switch (p) {\n\
                case .Static: 0,\n\
                case .Absolute: 2,\n\
                default: 0,\n\
                }\n\
             }\n\
             fn Main(): Int { return tag(Position.Absolute) }\n",
        );
        lower(&module).expect("fieldless variant resolves against the scrutinee enum");
    }

    #[test]
    fn reuses_methods_and_rebuilds_closure_parents() {
        let old = parse(
            "class C { fn run(): Int { return 1; } }\nfn Main(): Int { let f = () => C.run(); return f(); }",
        );
        let prev = lower(&old).expect("initial lower");
        let new = parse(
            "class C { fn run(): Int { return 2; } }\nfn Main(): Int { let f = () => C.run(); return f(); }",
        );
        let changed = BTreeSet::from(["C.run".to_string()]);
        let next = lower_incremental(&new, prev.clone(), &changed).expect("incremental lower");
        assert_eq!(dump(&next, "Main"), dump(&prev, "Main"));
        assert_ne!(dump(&next, "C.run"), dump(&prev, "C.run"));
    }

    #[test]
    fn arc_reuse_matches_owned_output_and_leaves_prev_untouched() {
        let old = parse(
            "class C { fn run(): Int { return 1; } }\nfn A(): Int { return 1; }\nfn Main(): Int { let f = () => C.run() + A(); return f(); }",
        );
        let prev = lower(&old).expect("initial lower");
        let new = parse(
            "class C { fn run(): Int { return 2; } }\nfn A(): Int { return 1; }\nfn Main(): Int { let f = () => C.run() + A(); return f(); }",
        );
        let changed = BTreeSet::from(["C.run".to_string()]);
        let expected =
            lower_incremental(&new, prev.clone(), &changed).expect("owned incremental lower");

        let prev_arc = Arc::new(prev.clone());
        let retained = prev_arc.clone();
        let before = format!("{:?}", retained.as_ref());
        let statics_ptr = retained.statics.as_ptr();
        let functions_ptr = retained.functions.as_ptr();
        let got = lower_incremental_arc(&new, &prev_arc, &changed)
            .expect("arc incremental lower");
        assert_eq!(format!("{:?}", got), format!("{:?}", expected));
        assert_eq!(format!("{:?}", retained.as_ref()), before);
        assert_eq!(retained.statics.as_ptr(), statics_ptr);
        assert_eq!(retained.functions.as_ptr(), functions_ptr);
        assert_eq!(dump(&got, "Main"), dump(&prev, "Main"));
        assert_eq!(dump(&got, "A"), dump(&prev, "A"));
        assert_ne!(dump(&got, "C.run"), dump(&prev, "C.run"));
    }

    #[test]
    fn arc_owned_shared_and_unique_match_owned_output() {
        let old = parse(
            "fn A(): Int { return 1; }\nfn B(): Int { return A(); }\nfn Main(): Int { return B(); }",
        );
        let prev = lower(&old).expect("initial lower");
        let new = parse(
            "fn A(): Int { return 2; }\nfn B(): Int { return A(); }\nfn Main(): Int { return B(); }",
        );
        let changed = BTreeSet::from(["A".to_string()]);
        let expected =
            lower_incremental(&new, prev.clone(), &changed).expect("owned incremental lower");

        let shared = Arc::new(prev.clone());
        let retained = shared.clone();
        let before = format!("{:?}", retained.as_ref());
        let got_shared = lower_incremental_arc_owned(&new, shared, &changed)
            .expect("shared arc incremental lower");
        assert_eq!(format!("{:?}", got_shared), format!("{:?}", expected));
        assert_eq!(format!("{:?}", retained.as_ref()), before);

        let got_unique =
            lower_incremental_arc_owned(&new, Arc::new(prev.clone()), &changed)
                .expect("unique arc incremental lower");
        assert_eq!(format!("{:?}", got_unique), format!("{:?}", expected));
    }

    fn asm_prelude() -> &'static str {
        "enum Reg { Rax, Rcx, Rdx, Rbx, None }\nclass X86Asm {}\nfn Target(): Int { return 1 }\n"
    }

    #[test]
    fn naked_label_jmp_and_sym_operands_lower() {
        let module = parse(&format!(
            "{pre}#[RootASM]\nunsafe fn Code(): Int {{\n\
             X86Asm.mov(Reg.Rax, sym(Target));\n\
             X86Asm.jmp(done);\n\
             label(done);\n\
             X86Asm.ret();\n\
             }}\n\
             fn Caller(): Int {{\n\
             unsafe {{ X86Asm.mov(Reg.Rax, X86Asm.sym(Target)); return X86Asm.read(Reg.Rax); }}\n\
             }}\n\
             fn Main(): Int {{ return Caller(); }}\n",
            pre = asm_prelude()
        ));
        let lowered = lower(&module).expect("label and sym operands lower");
        let code = &lowered.functions[lowered.fn_index["Code"]];
        assert!(code.naked);
        assert!(code.blocks.iter().flat_map(|b| b.instrs.iter()).any(|ins| {
            matches!(ins, Instr::AsmLabel { name, .. } if &**name == "done")
        }));
        let has_label_op = code.blocks.iter().flat_map(|b| b.instrs.iter()).any(|ins| {
            matches!(ins, Instr::InlineAsm(data) if data.operands.iter().any(|op| matches!(op, AsmOperand::Label { name } if &**name == "done")))
        });
        assert!(has_label_op);
        let caller = &lowered.functions[lowered.fn_index["Caller"]];
        let has_sym_op = |f: &Function| {
            f.blocks.iter().flat_map(|b| b.instrs.iter()).any(|ins| {
                matches!(ins, Instr::InlineAsm(data) if data.operands.iter().any(|op| matches!(op, AsmOperand::Sym { name } if &**name == "Target")))
            })
        };
        assert!(has_sym_op(code));
        assert!(has_sym_op(caller));
    }

    #[test]
    fn naked_label_and_sym_errors() {
        let err = |body: &str| -> String {
            let module = parse(&format!("{}#[RootASM]\nunsafe fn Code(): Int {{\n{body}\n}}\nfn Main(): Int {{ return 0 }}\n", asm_prelude()));
            lower(&module).expect_err("must fail").message
        };
        assert!(err("X86Asm.jmp(missing);\nX86Asm.ret();").contains("unknown label `missing` in `#[RootASM]` function"));
        assert!(err("label(done);\nlabel(done);\nX86Asm.ret();").contains("duplicate label `done` in `#[RootASM]` function"));
        assert!(err("X86Asm.mov(Reg.Rax, sym(Nope));\nX86Asm.ret();").contains("unknown function `Nope` in `sym(...)`"));
        assert!(err("X86Asm.mov(Reg.Rax, sym(1));\nX86Asm.ret();").contains("`sym(...)` needs a function name"));
        let module = parse(&format!(
            "{}fn F(): Int {{ unsafe {{ X86Asm.jmp(done); return 0 }} }}\nfn Main(): Int {{ return F(); }}\n",
            asm_prelude()
        ));
        let e = lower(&module).expect_err("label operand outside naked fn must fail");
        assert_eq!(e.code.as_str(), "E108");
        assert!(e.message.contains("`#[RootASM]` labels are not supported yet"), "{}", e.message);
    }

    #[test]
    fn arc_expanded_reuse_matches_owned_output_and_leaves_prev_untouched() {
        let old = parse(
            "fn A(): Int { return 1; }\nfn B(): Int { return A(); }\nfn Main(): Int { return B(); }",
        );
        let prev = lower_expanded(&expand(&old).expect("expand old"))
            .expect("initial expanded lower");
        let new = parse(
            "fn A(): Int { return 2; }\nfn B(): Int { return A(); }\nfn Main(): Int { return B(); }",
        );
        let expanded_new = expand(&new).expect("expand new");
        let changed = BTreeSet::from(["A".to_string()]);
        let expected = lower_expanded_incremental(&expanded_new, prev.clone(), &changed)
            .expect("owned expanded incremental lower");

        let prev_arc = Arc::new(prev.clone());
        let retained = prev_arc.clone();
        let before = format!("{:?}", retained.as_ref());
        let got = lower_expanded_incremental_arc(&expanded_new, &prev_arc, &changed)
            .expect("arc expanded incremental lower");
        assert_eq!(format!("{:?}", got), format!("{:?}", expected));
        assert_eq!(format!("{:?}", retained.as_ref()), before);

        let shared = Arc::new(prev.clone());
        let retained_shared = shared.clone();
        let before_shared = format!("{:?}", retained_shared.as_ref());
        let got_shared = lower_expanded_incremental_arc_owned(&expanded_new, shared, &changed)
            .expect("shared arc expanded incremental lower");
        assert_eq!(format!("{:?}", got_shared), format!("{:?}", expected));
        assert_eq!(format!("{:?}", retained_shared.as_ref()), before_shared);
    }
}
