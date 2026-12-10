use crate::rustdep::docs::{CallbackKind, FnSig, RnxTy, RustItem, RustItemKind, TraitBound, TraitDef, TraitSetKind, TypeShape, docs_to_rnx, rnx_function_name, rnx_ident, rnx_type_name, specialization_type_name};
use std::collections::{BTreeMap, BTreeSet};

const MAX_PAYLOAD_DEPTH: usize = 8;

thread_local! {
    static MEDIA_MODULES: std::cell::RefCell<BTreeSet<String>> = std::cell::RefCell::new(BTreeSet::new());
    static CALL_SITE_HINTS: std::cell::RefCell<BTreeMap<String, BTreeSet<Vec<String>>>> = std::cell::RefCell::new(BTreeMap::new());
}

pub fn set_call_site_hints(hints: BTreeMap<String, BTreeSet<Vec<String>>>) {
    CALL_SITE_HINTS.with(|map| *map.borrow_mut() = hints);
}

pub fn call_site_hints_snapshot() -> BTreeMap<String, BTreeSet<Vec<String>>> {
    CALL_SITE_HINTS.with(|map| map.borrow().clone())
}

#[derive(Debug, Clone)]
pub struct AbiSnapshot {
    pub media_modules: std::sync::Arc<BTreeSet<String>>,
    pub call_site_hints: std::sync::Arc<BTreeMap<String, BTreeSet<Vec<String>>>>,
    pub type_identities: std::sync::Arc<BTreeMap<String, (String, String)>>,
}

pub fn install_abi_snapshot(snapshot: &AbiSnapshot) {
    MEDIA_MODULES.with(|modules| *modules.borrow_mut() = (*snapshot.media_modules).clone());
    CALL_SITE_HINTS.with(|hints| *hints.borrow_mut() = (*snapshot.call_site_hints).clone());
    set_type_identities((*snapshot.type_identities).clone());
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BitFlagsAccessor {
    pub name: String,
    pub rust_name: String,
    pub symbol: String,
    pub alias: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BitFlagsInfo {
    pub rust_path: String,
    pub bits: RnxTy,
    pub accessors: Vec<BitFlagsAccessor>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EnumSlicePlan {
    pub rust_path: String,
    pub view: String,
    pub tag_rust: String,
    pub arms: String,
    pub reverse_arms: String,
    pub fallback: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SliceStorage {
    Slice,
    Vec,
    Cow,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StructFieldKind {
    Scalar { rust_ty: String },
    BitFlags { rust_path: String, bits_rust: String },
    Convert { conv: StdConversion },
    Array { rust_ty: String, view: String, len: usize },
    EnumSlice { plan: EnumSlicePlan, owned: bool },
    String,
    BorrowedString,
    StringPairSlice { value_rust: String, value_float: bool },
    View { rust_ty: String, view: String, owned: bool },
    TupleView { view: String, stride: usize, field_from_bits: Vec<String>, field_to_bits: Vec<String> },
    Opaque { rust_path: String },
    BorrowedOpaque { rust_path: String },
    Tagged { info: TaggedInfo },
    Optional { inner: Box<StructFieldKind> },
    Struct { rust_path: String, fields: Vec<StructField> },
    BorrowedStruct { rust_path: String, fields: Vec<StructField> },
    Tuple { fields: Vec<StructField> },
    PayloadSlice { elem_rnx: String, elem: Box<StructFieldKind>, storage: SliceStorage },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StructField {
    pub name: String,
    pub rnx_type: String,
    pub slot: Slot,
    pub kind: StructFieldKind,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StructConversion {
    pub to_rust: String,
    pub from_rust: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StructInfo {
    pub rnx_name: String,
    pub rust_path: String,
    pub module_path: Vec<String>,
    pub fields: Vec<StructField>,
    pub convert: Option<StructConversion>,
    pub bitflags: Option<BitFlagsInfo>,
    pub doc: String,
    pub generic_args: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EnumInfo {
    pub rnx_name: String,
    pub rust_path: String,
    pub module_path: Vec<String>,
    pub type_params: Vec<String>,
    pub variants: Vec<(String, Vec<RnxTy>)>,
    pub field_names: BTreeMap<String, Vec<String>>,
    pub doc: String,
    pub partial: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OpaqueInfo {
    pub rnx_name: String,
    pub rust_path: String,
    pub module_path: Vec<String>,
    pub destroy_symbol: String,
    pub destroy_alias: String,
    pub doc: String,
    pub has_default_ctor: bool,
    pub facade_name: String,
    pub facade_suffix_override: Option<String>,
    pub variant_index: usize,
    pub generic_types: Vec<String>,
    pub type_params: Vec<String>,
    pub from_config: bool,
}

fn last_path_segment(value: &str) -> &str {
    value.rsplit("::").next().unwrap_or(value)
}

fn plain_segment(part: &str) -> String {
    let base = part.split('<').next().unwrap_or(part);
    base.chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '_')
        .collect()
}

fn clean_path(path: &[String]) -> impl Iterator<Item = String> + '_ {
    path.iter()
        .filter(|part| !matches!(part.as_str(), "crate" | "self" | "super"))
        .map(|part| plain_segment(part))
        .filter(|part| !part.is_empty())
}

fn symbol_stem(parts: &[String]) -> String {
    parts
        .iter()
        .map(|part| plain_segment(part))
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join("_")
}

fn safe_rnx_name(name: &str) -> String {
    const BUILTINS: [&str; 27] = [
        "Int", "Int8", "Int16", "Int32", "Int64", "UInt", "UInt8", "UInt16", "UInt32", "UInt64",
        "Byte", "Short", "Float", "Float32", "FastFloat", "Bool", "String", "Char", "Array", "Map",
        "Set", "Error", "Any", "Void", "Null", "Result", "Option",
    ];
    if BUILTINS.contains(&name) {
        format!("{name}Rust")
    } else {
        name.to_string()
    }
}

fn type_key(name: &str, args: &[RnxTy]) -> String {
    if args.is_empty() {
        return name.to_string();
    }
    format!("{}{}", name, args.iter().map(type_suffix).collect::<Vec<_>>().join(""))
}

fn owner_arg_suffix(args: &[String]) -> String {
    args.iter()
        .filter(|arg| !arg.starts_with('\''))
        .map(|arg| {
            if arg == "()" {
                "Unit".to_string()
            } else {
                let short = arg.rsplit("::").next().unwrap_or(arg);
                let clean: String = short.chars().filter(|c| c.is_ascii_alphanumeric() || *c == '_').collect();
                rnx_type_name(&clean)
            }
        })
        .collect()
}

fn bitflags_conversion(ty: &RnxTy, structs: &BTreeMap<String, StructInfo>) -> Option<StdConversion> {
    let info = struct_for(ty, structs)?;
    let bitflags = info.bitflags.as_ref()?;
    let (rust_ty, _, _) = rust_scalar(&bitflags.bits)?;
    Some(StdConversion {
        inner: PayloadKind::Scalar { rust_ty: rust_ty.to_string(), float: false },
        rnx_type: "Int".to_string(),
        to_rust: format!("{}::from_bits_truncate(({{value}}) as _)", bitflags.rust_path),
        from_rust: "({value}).bits()".to_string(),
    })
}

fn enum_slice_plan(ty: &RnxTy, enums: &BTreeMap<String, EnumInfo>) -> Option<EnumSlicePlan> {
    let inner = match ty {
        RnxTy::Vec(inner) | RnxTy::Slice(inner) => inner.as_ref(),
        RnxTy::Ref { inner, .. } => match inner.as_ref() {
            RnxTy::Slice(inner) => inner.as_ref(),
            _ => return None,
        },
        _ => return None,
    };
    let RnxTy::Named { path, args } = inner else { return None };
    if !args.is_empty() {
        return None;
    }
    let info = enum_for(inner, enums)?;
    if info.variants.is_empty() || info.variants.iter().any(|(_, fields)| !fields.is_empty()) {
        return None;
    }
    let (view, tag_rust) = if info.variants.len() <= 256 {
        ("UInt8View", "u8")
    } else if info.variants.len() <= 65536 {
        ("UInt16View", "u16")
    } else {
        ("UInt64View", "u64")
    };
    let arms = info.variants.iter().enumerate()
        .map(|(index, (variant, _))| format!("{index} => {}::{variant}", info.rust_path))
        .collect::<Vec<_>>().join(", ");
    let reverse_arms = info.variants.iter().enumerate()
        .map(|(index, (variant, _))| format!("{}::{variant} => {index}", info.rust_path))
        .collect::<Vec<_>>().join(", ");
    let fallback = format!("{}::{}", info.rust_path, info.variants[0].0);
    Some(EnumSlicePlan {
        rust_path: info.rust_path.clone(),
        view: view.to_string(),
        tag_rust: tag_rust.to_string(),
        arms,
        reverse_arms,
        fallback,
    })
}

fn enum_slice_lift(plan: &EnumSlicePlan, raw: &str) -> String {
    format!(
        "{{ let __raw = {raw}; __raw.iter().map(|__tag| match *__tag as usize {{ {}, _ => {} }}).collect::<Vec<_>>() }}",
        plan.arms, plan.fallback
    )
}

fn find_opaque<'a>(opaques: &'a BTreeMap<String, OpaqueInfo>, name: &str, args: &[RnxTy]) -> Option<&'a OpaqueInfo> {
    let key = type_key(name, args);
    opaques.get(&key)
        .or_else(|| if args.is_empty() { None } else {
            opaques.get(name).filter(|info| info.generic_types.len() == args.len())
        })
        .or_else(|| opaques.values().find(|info| {
            info.rnx_name == name && info.generic_types.len() == args.len()
        }))
}

fn find_opaque_path<'a>(opaques: &'a BTreeMap<String, OpaqueInfo>, path: &[String], args: &[RnxTy]) -> Option<&'a OpaqueInfo> {
    let name = path.last().map(String::as_str).unwrap_or("");
    if path.len() > 1 {
        let suffix = args.iter().map(type_suffix).collect::<String>();
        let clean: Vec<String> = clean_path(path).collect();
        let target_rust_suffix = format!("::{}", clean.join("::"));
        let matched: Vec<&OpaqueInfo> = opaques.values().filter(|info| {
            let args_match = if info.from_config && info.generic_types.is_empty() {
                true
            } else if args.is_empty() {
                info.generic_types.is_empty()
            } else {
                info.generic_types.len() == args.len()
                    && info.rnx_name.ends_with(&suffix)
            };
            let base_rust = info.rust_path.split('<').next().unwrap_or(&info.rust_path);
            args_match
                && (info.module_path.ends_with(&clean)
                    || base_rust == clean.join("::")
                    || base_rust.ends_with(&target_rust_suffix))
        }).collect();
        if matched.len() == 1 {
            return Some(matched[0]);
        }
        let exact: Vec<&OpaqueInfo> = matched.iter().copied().filter(|info| {
            info.module_path == clean || info.module_path.len() == clean.len() + 1
        }).collect();
        if exact.len() == 1 {
            return Some(exact[0]);
        }
    }
    if let Some(info) = find_opaque(opaques, name, args) {
        return Some(info);
    }
    if args.is_empty() && !name.is_empty() {
        let mut by_last = opaques.values().filter(|info| {
            info.generic_types.is_empty()
                && info.module_path.last().map(String::as_str) == Some(name)
        });
        if let Some(first) = by_last.next() {
            if by_last.next().is_none() {
                return Some(first);
            }
        }
    }
    None
}

fn find_opaque_path_strict<'a>(
    opaques: &'a BTreeMap<String, OpaqueInfo>,
    path: &[String],
    args: &[RnxTy],
) -> Option<&'a OpaqueInfo> {
    if path.len() <= 1 {
        return find_opaque_path(opaques, path, args);
    }
    let suffix = args.iter().map(type_suffix).collect::<String>();
    if let Some(name) = path.last().map(String::as_str)
        && matches!(name, "Instant" | "NonNullCVoid" | "Duration" | "SystemTime")
        && let Some(info) = opaques.get(name)
    {
        return Some(info);
    }
    let clean: Vec<String> = clean_path(path).collect();
    let target_rust_suffix = format!("::{}", clean.join("::"));
    let mut matched = opaques.values().filter(|info| {
        let args_match = if info.from_config && info.generic_types.is_empty() {
            true
        } else if args.is_empty() {
            true
        } else {
            info.generic_types.len() == args.len() && info.rnx_name.ends_with(&suffix)
        };
        let base = info.rust_path.split('<').next().unwrap_or(&info.rust_path);
        args_match && (info.module_path.ends_with(&clean)
            || base == clean.join("::")
            || base.ends_with(&target_rust_suffix))
    });
    let first = matched.next()?;
    matched.next().is_none().then_some(first)
}

fn is_type_placeholder(ty: &RnxTy) -> bool {
    matches!(ty, RnxTy::Named { path, args }
        if args.is_empty() && path.len() == 1
            && path[0].len() == 1 && path[0].chars().all(|c| c.is_ascii_uppercase()))
}

fn type_suffix(ty: &RnxTy) -> String {
    match ty {
        RnxTy::I8 => "I8".into(), RnxTy::I16 => "I16".into(), RnxTy::I32 => "I32".into(),
        RnxTy::I64 => "I64".into(), RnxTy::Isize => "Isize".into(), RnxTy::U8 => "U8".into(),
        RnxTy::U16 => "U16".into(), RnxTy::U32 => "U32".into(), RnxTy::U64 => "U64".into(),
        RnxTy::Usize => "Usize".into(), RnxTy::Bool => "Bool".into(), RnxTy::Char => "Char".into(),
        RnxTy::F32 => "F32".into(), RnxTy::F64 => "F64".into(),
        RnxTy::Str => "Str".into(), RnxTy::Unit => String::new(), RnxTy::Never => "Never".into(),
        RnxTy::Unsupported(_) => "Unsupported".into(),
        RnxTy::Named { path, args } => {
            let mut out = path.last().cloned().unwrap_or_default();
            for arg in args {
                out.push_str(&type_suffix(arg));
            }
            out
        }
        RnxTy::Slice(inner) => format!("Slice{}", type_suffix(inner)),
        RnxTy::Array(inner, len) => format!("Array{len}_{}", type_suffix(inner)),
        RnxTy::Vec(inner) => format!("Vec{}", type_suffix(inner)),
        RnxTy::Option(inner) => format!("Option{}", type_suffix(inner)),
        RnxTy::Result(ok, err) => format!("Result{}{}", type_suffix(ok), type_suffix(err)),
        RnxTy::Tuple(items) => format!("Tuple{}", items.iter().map(type_suffix).collect::<Vec<_>>().join("_")),
        RnxTy::Ref { mutable, inner } => format!("Ref{}{}", if *mutable { "Mut" } else { "" }, type_suffix(inner)),
        RnxTy::Ptr { mutable, inner } => format!("Ptr{}{}", if *mutable { "Mut" } else { "" }, type_suffix(inner)),
        RnxTy::Future(inner) => format!("Future{}", type_suffix(inner)),
        RnxTy::Iterator(inner) => format!("Iterator{}", type_suffix(inner)),
        RnxTy::Callback { inputs, output, .. } => {
            let mut out = format!("Callback{}", inputs.iter().map(type_suffix).collect::<Vec<_>>().join("_"));
            if let Some(output) = output {
                out.push_str(&type_suffix(output));
            }
            out
        }
        RnxTy::ImplTrait { traits, trait_name, target, .. } => {
            if traits.is_empty() {
                format!("Impl{trait_name}{}", type_suffix(target))
            } else {
                let mut out = String::from("Impl");
                for bound in traits {
                    out.push_str(&bound.short_name());
                    for arg in &bound.args {
                        out.push_str(&type_suffix(arg));
                    }
                }
                out.push_str(&type_suffix(target));
                out
            }
        }
        RnxTy::Assoc { self_ty, name, args, .. } => {
            let mut out = format!("Assoc{}{}", type_suffix(self_ty), name);
            for arg in args {
                out.push_str(&type_suffix(arg));
            }
            out
        }
    }
}

fn rust_ty_text(ty: &RnxTy) -> Option<String> {
    match ty {
        RnxTy::I8 => Some("i8".into()), RnxTy::I16 => Some("i16".into()), RnxTy::I32 => Some("i32".into()),
        RnxTy::I64 => Some("i64".into()), RnxTy::Isize => Some("isize".into()), RnxTy::U8 => Some("u8".into()),
        RnxTy::U16 => Some("u16".into()), RnxTy::U32 => Some("u32".into()), RnxTy::U64 => Some("u64".into()),
        RnxTy::Usize => Some("usize".into()), RnxTy::Bool => Some("bool".into()), RnxTy::Char => Some("char".into()),
        RnxTy::F32 => Some("f32".into()), RnxTy::F64 => Some("f64".into()), RnxTy::Str => Some("str".into()),
        RnxTy::Unit => Some("()".into()),
        RnxTy::Slice(inner) => Some(format!("[{}]", rust_ty_text(inner)?)),
        RnxTy::Array(elem, len) => Some(format!("[{}; {len}]", rust_ty_text(elem)?)),
        RnxTy::Vec(inner) => Some(format!("Vec<{}>", rust_ty_text(inner)?)),
        RnxTy::Option(inner) => Some(format!("Option<{}>", rust_ty_text(inner)?)),
        RnxTy::Result(ok, err) => Some(format!("std::result::Result<{}, {}>", rust_ty_text(ok)?, rust_ty_text(err)?)),
        RnxTy::Tuple(items) => {
            let rendered = items.iter().map(rust_ty_text).collect::<Option<Vec<_>>>()?;
            let suffix = if rendered.len() == 1 { "," } else { "" };
            Some(format!("({}{suffix})", rendered.join(", ")))
        }
        RnxTy::Named { path, args } => {
            let base = path.join("::");
            if args.is_empty() {
                Some(base)
            } else {
                let rendered = args.iter().map(rust_ty_text).collect::<Option<Vec<_>>>()?;
                Some(format!("{base}<{}>", rendered.join(", ")))
            }
        }
        RnxTy::Ref { inner, .. } => rust_ty_text(inner).map(|name| format!("&{name}")),
        RnxTy::Ptr { mutable, inner } => rust_ty_text(inner).map(|name| format!("*{}{name}", if *mutable { "mut " } else { "const " })),
        RnxTy::Assoc { self_ty, trait_path, trait_args, name, args } => {
            let base = rust_ty_text(self_ty)?;
            let trait_text = if trait_path.is_empty() {
                String::new()
            } else {
                let rendered = trait_args.iter().map(rust_ty_text).collect::<Option<Vec<_>>>()?;
                if rendered.is_empty() {
                    format!(" as {}", trait_path.join("::"))
                } else {
                    format!(" as {}<{}>", trait_path.join("::"), rendered.join(", "))
                }
            };
            let args_text = if args.is_empty() {
                String::new()
            } else {
                let rendered = args.iter().map(rust_ty_text).collect::<Option<Vec<_>>>()?;
                format!("<{}>", rendered.join(", "))
            };
            Some(format!("<{}{}>::{}{}", base, trait_text, name, args_text))
        }
        _ => None,
    }
}

fn concrete_bound_arg(ty: &RnxTy) -> Option<String> {
    match ty {
        RnxTy::Named { path, args } if args.is_empty() && path.last().map(String::as_str) == Some("Path") => {
            Some("std::path::PathBuf".into())
        }
        RnxTy::Str => Some("std::string::String".into()),
        RnxTy::Slice(inner) if matches!(inner.as_ref(), RnxTy::U8) => Some("Vec<u8>".into()),
        RnxTy::Named { path, args } if args.is_empty() => path.last().cloned(),
        RnxTy::Option(_) | RnxTy::Named { .. } => rust_ty_text(ty),
        _ => None,
    }
}

fn collect_type_param_names(ty: &RnxTy, params: &BTreeSet<String>, out: &mut BTreeSet<String>) {
    match ty {
        RnxTy::Named { path, args } => {
            if path.len() == 1 && params.contains(&path[0]) {
                out.insert(path[0].clone());
            }
            for arg in args {
                collect_type_param_names(arg, params, out);
            }
        }
        RnxTy::Slice(inner) | RnxTy::Vec(inner) | RnxTy::Option(inner) | RnxTy::Future(inner) | RnxTy::Iterator(inner)
        | RnxTy::Ref { inner, .. } | RnxTy::Ptr { inner, .. } => collect_type_param_names(inner, params, out),
        RnxTy::Array(inner, _) => collect_type_param_names(inner, params, out),
        RnxTy::Result(ok, err) => {
            collect_type_param_names(ok, params, out);
            collect_type_param_names(err, params, out);
        }
        RnxTy::Tuple(items) => for item in items { collect_type_param_names(item, params, out); },
        RnxTy::Assoc { self_ty, trait_args, args, .. } => {
            collect_type_param_names(self_ty, params, out);
            for arg in trait_args.iter().chain(args.iter()) {
                collect_type_param_names(arg, params, out);
            }
        }
        RnxTy::ImplTrait { traits, target, .. } => { for arg in traits.iter().flat_map(|b| b.args.iter()) { collect_type_param_names(arg, params, out); } collect_type_param_names(target, params, out); },
        _ => {}
    }
}

fn leftover_projection(ty: &RnxTy, generic_params: &BTreeSet<String>) -> Option<String> {
    match ty {
        RnxTy::Named { path, args } => {
            let head = path.first().map(String::as_str).unwrap_or("");
            if head == "Self" && !path.is_empty() {
                let mut text = path.join("::");
                if !args.is_empty() {
                    text.push_str(&format!("<{}>", args.iter().map(RnxTy::ty_text).collect::<Vec<_>>().join(", ")));
                }
                return Some(text);
            }
            if path.len() > 1 && generic_params.contains(head) {
                let mut text = path.join("::");
                if !args.is_empty() {
                    text.push_str(&format!("<{}>", args.iter().map(RnxTy::ty_text).collect::<Vec<_>>().join(", ")));
                }
                return Some(text);
            }
            for arg in args {
                if let Some(found) = leftover_projection(arg, generic_params) {
                    return Some(found);
                }
            }
            None
        }
        RnxTy::Slice(inner) | RnxTy::Vec(inner) | RnxTy::Option(inner) | RnxTy::Future(inner) | RnxTy::Iterator(inner)
        | RnxTy::Ref { inner, .. } | RnxTy::Ptr { inner, .. } => leftover_projection(inner, generic_params),
        RnxTy::Array(inner, _) => leftover_projection(inner, generic_params),
        RnxTy::Result(ok, err) => leftover_projection(ok, generic_params).or_else(|| leftover_projection(err, generic_params)),
        RnxTy::Tuple(items) => items.iter().find_map(|item| leftover_projection(item, generic_params)),
        RnxTy::Assoc { self_ty, trait_args, args, .. } => {
            let self_bad = match self_ty.as_ref() {
                RnxTy::Named { path, .. } => matches!(path.last().map(String::as_str), Some("Self"))
                    || path.first().is_some_and(|head| generic_params.contains(head)),
                _ => false,
            };
            if self_bad {
                return Some(ty.ty_text());
            }
            leftover_projection(self_ty, generic_params)
                .or_else(|| trait_args.iter().find_map(|arg| leftover_projection(arg, generic_params)))
                .or_else(|| args.iter().find_map(|arg| leftover_projection(arg, generic_params)))
        }
        RnxTy::ImplTrait { traits, target, .. } => traits.iter().flat_map(|b| b.args.iter())
            .find_map(|arg| leftover_projection(arg, generic_params))
            .or_else(|| leftover_projection(target, generic_params)),
        RnxTy::Callback { inputs, output, .. } => inputs
            .iter()
            .find_map(|input| leftover_projection(input, generic_params))
            .or_else(|| output.as_ref().and_then(|ty| leftover_projection(ty, generic_params))),
        _ => None,
    }
}

fn cow_numeric_slice(ty: &RnxTy) -> Option<(&'static str, &'static str)> {
    let RnxTy::Named { path, args } = ty else { return None };
    if path.last().map(String::as_str) != Some("Cow") {
        return None;
    }
    let [RnxTy::Slice(inner)] = args.as_slice() else { return None };
    numeric_view(inner)
}

fn fixed_numeric_array(ty: &RnxTy) -> Option<(&'static str, &'static str, usize)> {
    let RnxTy::Array(inner, len) = ty else { return None };
    let (rust_ty, view) = numeric_view(inner)?;
    Some((rust_ty, view, *len))
}

fn buffer_return_bits(value_expr: &str, rust_ty: &str) -> String {
    format!(
        "{{ let __v = ({value_expr}); let __len = __v.len() * std::mem::size_of::<{rust_ty}>(); \
         let __h = rnx_bytes_alloc(__len as i64); \
         if __h.is_null() {{ rnx_panic(b\"byte buffer out of memory\\0\".as_ptr(), 25) }} \
         if __len > 0 {{ std::ptr::copy_nonoverlapping(__v.as_ptr() as *const u8, rnx_bytes_data(__h), __len); }} \
         __h as i64 }}"
    )
}

fn array_lift_expr(read_expr: &str, rust_ty: &str, len: usize) -> String {
    format!(
        "{{ let __s = {read_expr}; let mut __a = [{rust_ty}::default(); {len}]; \
         let __k = __s.len().min({len}); __a[..__k].copy_from_slice(&__s[..__k]); __a }}"
    )
}

fn tuple_type_name(name: &str) -> String {
    let trimmed = name.trim();
    let Some(inner) = trimmed.strip_prefix('(').and_then(|rest| rest.strip_suffix(')')) else {
        return trimmed.to_string();
    };
    let parts: Vec<String> = inner.split(',').map(|part| {
        part.trim().chars().filter(|ch| ch.is_ascii_alphanumeric() || *ch == '_').collect()
    }).collect();
    format!("Tuple_{}", parts.join("_"))
}

fn payload_rnx_type(ty: &RnxTy, structs: Option<&BTreeMap<String, StructInfo>>) -> Option<String> {
    if let Some(structs) = structs {
        if let Some(conv) = bitflags_conversion(ty, structs) {
            return Some(conv.rnx_type);
        }
        if matches!(ty, RnxTy::Named { .. })
            && let Some(info) = struct_for(ty, structs)
        {
            return Some(info.rnx_name.clone());
        }
    }
    if let Some(conv) = std_scalar_conversion(ty) {
        return Some(conv.rnx_type);
    }
    match ty {
        RnxTy::Bool => Some("Bool".to_string()),
        RnxTy::Unit => Some("Int".to_string()),
        RnxTy::I8 | RnxTy::I16 | RnxTy::I32 | RnxTy::I64 | RnxTy::Isize
        | RnxTy::U8 | RnxTy::U16 | RnxTy::U32 | RnxTy::U64 | RnxTy::Usize
        | RnxTy::Char => Some("Int".to_string()),
        RnxTy::F32 | RnxTy::F64 => Some("Float".to_string()),
        RnxTy::Str => Some("String".to_string()),
        RnxTy::Named { path, .. } => {
            let name = path.last().map(String::as_str).unwrap_or("");
            if name == "String" {
                Some("String".to_string())
            } else {
                Some(rnx_type_name(name))
            }
        }
        RnxTy::Vec(inner) | RnxTy::Slice(inner) | RnxTy::Array(inner, _) => numeric_view(inner).map(|(_, view)| view.to_string()),
        _ if cow_numeric_slice(ty).is_some() => cow_numeric_slice(ty).map(|(_, view)| view.to_string()),
        RnxTy::Option(inner) => payload_rnx_type(inner, structs).map(|name| format!("{}?", tuple_type_name(&name))),
        RnxTy::Result(ok, err) => {
            let ok = payload_rnx_type(ok, structs)?;
            let err = payload_rnx_type(err, structs)?;
            Some(format!("Result<{ok}, {err}>"))
        }
        RnxTy::Ref { inner, .. } | RnxTy::Ptr { inner, .. } | RnxTy::Future(inner) | RnxTy::Iterator(inner) => payload_rnx_type(inner, structs),
        RnxTy::Tuple(items) => {
            let names = items.iter().map(|ty| payload_rnx_type(ty, structs)).collect::<Option<Vec<_>>>()?;
            Some(format!("({})", names.join(", ")))
        }
        _ => None,
    }
}

fn generic_variant_field_type(
    ty: &RnxTy,
    structs: &BTreeMap<String, StructInfo>,
    type_params: &[String],
    known: &BTreeSet<String>,
) -> Option<String> {
    let text = payload_rnx_type(ty, Some(structs))?;
    let lowerable = text
        .split(|ch: char| !ch.is_ascii_alphanumeric() && ch != '_')
        .filter(|part| part.chars().next().is_some_and(|ch| ch.is_ascii_uppercase()))
        .all(|part| type_params.iter().any(|param| param == part) || known.contains(part));
    lowerable.then_some(text)
}

fn tuple_vec_view_shape(
    inner: &RnxTy,
    shapes: &BTreeMap<String, (Vec<String>, Vec<(String, RnxTy)>)>,
    opaque_shapes: &BTreeSet<String>,
    opaques: &BTreeMap<String, OpaqueInfo>,
    prefix: &[String],
) -> Option<(usize, Vec<String>, Vec<String>)> {
    let RnxTy::Tuple(items) = inner else { return None };
    let mut from_bits = Vec::new();
    let mut to_bits = Vec::new();
    for (index, item) in items.iter().enumerate() {
        let raw = format!("__raw[{index}]");
        let value = format!("__v.{index}");
        if let Some((rust_ty, _, _)) = rust_scalar(item) {
            from_bits.push(format!("({raw}) as {rust_ty}"));
            to_bits.push(format!("({value}) as i64"));
            continue;
        }
        if let RnxTy::Named { path, args } = item {
            let name = path.last().map(String::as_str).unwrap_or("");
            if matches!(name, "NodeId" | "Node" | "AccesskitNodeId" | "AccesskitNode") {
            }
            if args.is_empty() && let Some(info) = find_opaque_path(opaques, path, &[]) {
                let rust_path = info.rust_path.clone();
                from_bits.push(format!("*Box::from_raw(({raw}) as *mut {rust_path})"));
                to_bits.push(format!("Box::into_raw(Box::new({value})) as i64"));
                continue;
            }
            if args.is_empty() && opaque_shapes.contains(name) {
                let rust_path = if path.len() == 1 && !prefix.is_empty() {
                    format!("crate::{}::{}", prefix.join("::"), name)
                } else {
                    path.join("::")
                };
                from_bits.push(format!("*Box::from_raw(({raw}) as *mut {rust_path})"));
                to_bits.push(format!("Box::into_raw(Box::new({value})) as i64"));
                continue;
            }
            if args.is_empty() {
                if let Some((params, fields)) = shapes.get(name) {
                    if params.is_empty() && fields.len() == 1 {
                        let (field_name, field_ty) = &fields[0];
                        if let Some((rust_ty, _, _)) = rust_scalar(field_ty) {
                            from_bits.push(format!("{name} {{ {field_name}: ({raw}) as {rust_ty} }}"));
                            to_bits.push(format!("({value}.{field_name}) as i64"));
                            continue;
                        }
                    }
                }
            }
        }
        return None;
    }
    Some((items.len(), from_bits, to_bits))
}

fn optional_inner_field(
    inner: &RnxTy,
    module: &str,
    type_params: &[String],
    shapes: &BTreeMap<String, (Vec<String>, Vec<(String, RnxTy)>)>,
    shape_prefixes: &BTreeMap<String, Vec<String>>,
    structs: &BTreeMap<String, StructInfo>,
    opaques: &BTreeMap<String, OpaqueInfo>,
    bitflags: &BTreeMap<String, BitFlagsInfo>,
    enums: &BTreeMap<String, EnumInfo>,
    opaque_shapes: &BTreeSet<String>,
    external_opaques: &BTreeSet<String>,
    prefix: &[String],
    depth: usize,
) -> Option<StructField> {
    if matches!(inner, RnxTy::Option(_)) {
        return None;
    }
    let (fields, reason) = lower_struct_fields(
        &[("value".to_string(), inner.clone())],
        module, type_params, FieldArgs::Names(&[]), shapes, shape_prefixes, structs, opaques, bitflags, enums, opaque_shapes, external_opaques, prefix, depth + 1,
    );
    if reason.is_some() {
        return None;
    }
    let field = fields.into_iter().next()?;
    if matches!(field.kind,
        StructFieldKind::String | StructFieldKind::TupleView { .. } | StructFieldKind::Optional { .. })
    {
        return None;
    }
    let payload = struct_field_payload(&field);
    if payload_slot_count(&payload) == 1 {
        single_slot_from_bits(&payload, "__raw")?;
        single_slot_to_bits(&payload, "__value")?;
    }
    Some(field)
}

#[derive(Clone, Copy)]
enum FieldArgs<'a> {
    Names(&'a [String]),
    Types(&'a [RnxTy]),
}

impl FieldArgs<'_> {
    fn is_empty(&self) -> bool {
        match self {
            FieldArgs::Names(args) => args.is_empty(),
            FieldArgs::Types(args) => args.is_empty(),
        }
    }
}

fn try_lower_payload_slice_field(
    name: &str,
    ty: &RnxTy,
    module: &str,
    type_params: &[String],
    args: FieldArgs<'_>,
    shapes: &BTreeMap<String, (Vec<String>, Vec<(String, RnxTy)>)>,
    shape_prefixes: &BTreeMap<String, Vec<String>>,
    structs: &BTreeMap<String, StructInfo>,
    opaques: &BTreeMap<String, OpaqueInfo>,
    bitflags: &BTreeMap<String, BitFlagsInfo>,
    enums: &BTreeMap<String, EnumInfo>,
    opaque_shapes: &BTreeSet<String>,
    external_opaques: &BTreeSet<String>,
    prefix: &[String],
    depth: usize,
) -> Option<StructField> {
    if depth >= 4 {
        return None;
    }
    let (elem_ty, storage) = payload_slice_shape(ty)?;
    let known_external: BTreeSet<String> = if matches!(elem_ty, RnxTy::Tuple(_)) {
        external_opaques.clone()
    } else {
        BTreeSet::new()
    };
    let (elem_fields, reason) = lower_struct_fields(
        &[("elem".to_string(), elem_ty.clone())],
        module, type_params, args, shapes, shape_prefixes, structs, opaques,
        bitflags, enums, opaque_shapes, &known_external, prefix, depth + 1,
    );
    if reason.is_some() {
        return None;
    }
    let elem = elem_fields.into_iter().next()?;
    if has_string_pair_slice(&elem.kind) {
        return None;
    }
    Some(StructField {
        name: name.to_string(),
        rnx_type: format!("Array<{}>", elem.rnx_type),
        slot: Slot::Int,
        kind: StructFieldKind::PayloadSlice {
            elem_rnx: elem.rnx_type,
            elem: Box::new(elem.kind),
            storage,
        },
    })
}

fn lower_named_struct_field(
    inner_ty: &RnxTy,
    path: &[String],
    named_args: &[RnxTy],
    module: &str,
    parent_args: &FieldArgs<'_>,
    shapes: &BTreeMap<String, (Vec<String>, Vec<(String, RnxTy)>)>,
    shape_prefixes: &BTreeMap<String, Vec<String>>,
    structs: &BTreeMap<String, StructInfo>,
    opaques: &BTreeMap<String, OpaqueInfo>,
    bitflags: &BTreeMap<String, BitFlagsInfo>,
    enums: &BTreeMap<String, EnumInfo>,
    opaque_shapes: &BTreeSet<String>,
    external_opaques: &BTreeSet<String>,
    prefix: &[String],
    depth: usize,
) -> Option<Result<(String, String, Vec<StructField>), String>> {
    let path_last = path.last().map(String::as_str);
    if let Some(info) = struct_for(inner_ty, structs) {
        let base = path_last
            .and_then(|last| structs.values().find(|candidate| {
                candidate.rnx_name.as_str() == last
                    && !candidate.fields.is_empty()
                    && candidate.rnx_name != info.rnx_name
            }))
            .unwrap_or(info);
        return Some(Ok((base.rnx_name.clone(), base.rust_path.clone(), base.fields.clone())));
    }
    if let Some(last) = path.last() {
        let base = structs.get(last).or_else(|| {
            structs.values()
                .filter(|info| !info.fields.is_empty() && last.as_str() != info.rnx_name.as_str() && last.starts_with(info.rnx_name.as_str()))
                .max_by_key(|info| info.rnx_name.len())
        });
        if let Some(info) = base {
            return Some(Ok((info.rnx_name.clone(), info.rust_path.clone(), info.fields.clone())));
        }
    }
    if depth >= 4 {
        return None;
    }
    let last = path.last().map(String::as_str).unwrap_or("");
    let (nested_params, nested_fields) = shapes.get(last)?;
    if named_args.len() != nested_params.len() {
        return None;
    }
    let nested_prefix = shape_prefixes.get(last).map(Vec::as_slice).unwrap_or(prefix);
    let (nested_args, suffix) = if !nested_params.is_empty() {
        (
            FieldArgs::Types(named_args),
            named_args.iter().map(type_suffix).collect::<Vec<_>>().join(""),
        )
    } else {
        let nested = nested_prefix.len() > prefix.len();
        match parent_args {
            FieldArgs::Names(names) if nested => (
                FieldArgs::Names(&[]),
                owner_arg_suffix(names),
            ),
            FieldArgs::Types(_) if nested => (
                FieldArgs::Types(named_args),
                named_args.iter().map(type_suffix).collect::<Vec<_>>().join(""),
            ),
            _ => (FieldArgs::Names(&[]), String::new()),
        }
    };
    let (inner, reason) = lower_struct_fields(
        nested_fields, module, nested_params, nested_args, shapes, shape_prefixes,
        structs, opaques, bitflags, enums, opaque_shapes, external_opaques, nested_prefix, depth + 1,
    );
    if let Some(reason) = reason {
        return Some(Err(reason));
    }
    let nested_name = format!("{}{}", rnx_type_name(last), suffix);
    Some(Ok((safe_rnx_name(&nested_name), named_rust_path(path, named_args, nested_prefix), inner)))
}

fn collect_nested_struct_fields(field: &StructField, out: &mut Vec<(String, String, Vec<StructField>)>) {
    let nested = match &field.kind {
        StructFieldKind::Struct { rust_path, fields } => Some((rust_path.clone(), fields.clone())),
        StructFieldKind::BorrowedStruct { rust_path, fields } => Some((rust_path.clone(), fields.clone())),
        _ => None,
    };
    if let Some((rust_path, fields)) = nested {
        out.push((field.rnx_type.clone(), rust_path, fields.clone()));
        for inner in &fields {
            collect_nested_struct_fields(inner, out);
        }
    }
}

fn register_nested_structs(structs: &mut BTreeMap<String, StructInfo>) -> BTreeSet<String> {
    let mut additions = Vec::new();
    for info in structs.values() {
        for field in &info.fields {
            collect_nested_struct_fields(field, &mut additions);
        }
    }
    let mut registered = BTreeSet::new();
    for (name, rust_path, fields) in additions {
        if structs.values().any(|info| info.rnx_name == name) {
            continue;
        }
        registered.insert(name.clone());
        structs.insert(name.clone(), StructInfo {
            rnx_name: name,
            rust_path,
            module_path: Vec::new(),
            fields,
            convert: None,
            bitflags: None,
            doc: String::new(),
            generic_args: Vec::new(),
        });
    }
    registered
}

fn specialized_opaque_base_struct<'a>(
    info: &OpaqueInfo,
    structs: &'a BTreeMap<String, StructInfo>,
) -> Option<&'a StructInfo> {
    if info.facade_name == info.rnx_name && info.variant_index == 0 {
        return None;
    }
    let base_name = if info.facade_name != info.rnx_name {
        info.facade_name.as_str()
    } else {
        info.rnx_name.as_str()
    };
    structs.values()
        .filter(|candidate| {
            !candidate.fields.is_empty()
                && (candidate.rnx_name.as_str() == base_name
                    || (base_name.starts_with(&candidate.rnx_name) && base_name != candidate.rnx_name))
                && !candidate.fields.iter().any(|field| field.name == "handle")
        })
        .max_by_key(|candidate| candidate.rnx_name.len())
}

fn lower_struct_fields(
    fields: &[(String, RnxTy)],
    module: &str,
    type_params: &[String],
    args: FieldArgs<'_>,
    shapes: &BTreeMap<String, (Vec<String>, Vec<(String, RnxTy)>)>,
    shape_prefixes: &BTreeMap<String, Vec<String>>,
    structs: &BTreeMap<String, StructInfo>,
    opaques: &BTreeMap<String, OpaqueInfo>,
    bitflags: &BTreeMap<String, BitFlagsInfo>,
    enums: &BTreeMap<String, EnumInfo>,
    opaque_shapes: &BTreeSet<String>,
    external_opaques: &BTreeSet<String>,
    prefix: &[String],
    depth: usize,
) -> (Vec<StructField>, Option<String>) {
    let mut mapped = Vec::new();
    for (name, field_ty) in fields {
        let mut ty = field_ty.clone();
        match args {
            FieldArgs::Names(names) => substitute(&mut ty, type_params, names),
            FieldArgs::Types(types) => substitute_ty(&mut ty, type_params, types),
        }
        if let Some((rust_ty, slot, rnx_ty)) = rust_scalar(&ty) {
            mapped.push(StructField {
                name: name.clone(), rnx_type: rnx_ty.to_string(), slot,
                kind: StructFieldKind::Scalar { rust_ty: rust_ty.to_string() },
            });
        } else if let Some(conv) = std_scalar_conversion(&ty) {
            let slot = match &conv.inner {
                PayloadKind::Scalar { float: true, .. } => Slot::Float,
                _ => Slot::Int,
            };
            mapped.push(StructField {
                name: name.clone(), rnx_type: conv.rnx_type.clone(), slot,
                kind: StructFieldKind::Convert { conv },
            });
        } else if let Some((rust_ty, view, len)) = fixed_numeric_array(&ty) {
            mapped.push(StructField {
                name: name.clone(), rnx_type: view.to_string(), slot: Slot::Int,
                kind: StructFieldKind::Array { rust_ty: rust_ty.to_string(), view: view.to_string(), len },
            });
        } else if let RnxTy::Option(inner) = &ty {
            let Some(inner_field) = optional_inner_field(
                inner, module, type_params, shapes, shape_prefixes, structs, opaques, bitflags, enums, opaque_shapes, external_opaques, prefix, depth,
            ) else {
                return (Vec::new(), Some(format!("field `{name}` has type {}", ty.ty_text())));
            };
            let inner_rnx = if matches!(inner_field.kind, StructFieldKind::BitFlags { .. }) {
                "Int".to_string()
            } else if matches!(inner_field.kind,
                StructFieldKind::Struct { .. }
                | StructFieldKind::BorrowedStruct { .. }
                | StructFieldKind::Tagged { .. }
                | StructFieldKind::PayloadSlice { .. }
                | StructFieldKind::Tuple { .. })
            {
                inner_field.rnx_type.clone()
            } else {
                payload_rnx_type(inner, Some(structs)).unwrap_or_else(|| inner_field.rnx_type.clone())
            };
            let nullable = if inner_rnx.ends_with('?') { inner_rnx } else { format!("{inner_rnx}?") };
            mapped.push(StructField {
                name: name.clone(), rnx_type: nullable, slot: Slot::Int,
                kind: StructFieldKind::Optional { inner: Box::new(inner_field.kind) },
            });
        } else if matches!(&ty, RnxTy::Str)
            || matches!(&ty, RnxTy::Named { path, args }
                if args.is_empty() && path.last().map(String::as_str) == Some("String"))
        {
            mapped.push(StructField {
                name: name.clone(), rnx_type: "String".to_string(), slot: Slot::Int,
                kind: StructFieldKind::String,
            });
        } else if let Some((rust_ty, view)) = numeric_vec(&ty).or_else(|| numeric_slice(&ty)) {
            mapped.push(StructField {
                name: name.clone(), rnx_type: view.to_string(), slot: Slot::Int,
                kind: StructFieldKind::View { rust_ty: rust_ty.to_string(), view: view.to_string(), owned: numeric_vec(&ty).is_some() },
            });
        } else if let Some((rust_ty, view)) = cow_numeric_slice(&ty) {
            mapped.push(StructField {
                name: name.clone(),
                rnx_type: view.to_string(),
                slot: Slot::Int,
                kind: StructFieldKind::Convert {
                    conv: StdConversion {
                        inner: PayloadKind::Buffer { rust_ty: rust_ty.to_string(), view: view.to_string(), owned: false },
                        rnx_type: view.to_string(),
                        to_rust: "std::borrow::Cow::Borrowed({value})".to_string(),
                        from_rust: "({value}).as_ref()".to_string(),
                    },
                },
            });
        } else if let Some(plan) = enum_slice_plan(&ty, enums) {
            mapped.push(StructField {
                name: name.clone(), rnx_type: plan.view.clone(), slot: Slot::Int,
                kind: StructFieldKind::EnumSlice { plan, owned: matches!(ty, RnxTy::Vec(_)) },
            });
        } else if let RnxTy::Vec(inner) = &ty
            && let Some((stride, field_from_bits, field_to_bits)) = tuple_vec_view_shape(inner, shapes, opaque_shapes, opaques, prefix)
        {
            mapped.push(StructField {
                name: name.clone(), rnx_type: "UInt64View".to_string(), slot: Slot::Int,
                kind: StructFieldKind::TupleView {
                    view: "UInt64View".to_string(), stride, field_from_bits, field_to_bits,
                },
            });
            continue;
        } else if let RnxTy::Ref { inner, .. } = &ty {
            if matches!(inner.as_ref(), RnxTy::Str) {
                mapped.push(StructField {
                    name: name.clone(), rnx_type: "String".to_string(), slot: Slot::Int,
                    kind: StructFieldKind::BorrowedString,
                });
                continue;
            }
            if let Some(conv) = std_scalar_conversion(inner) {
                if matches!(conv.inner, PayloadKind::String) {
                    mapped.push(StructField {
                        name: name.clone(), rnx_type: conv.rnx_type.clone(), slot: Slot::Int,
                        kind: StructFieldKind::Convert { conv },
                    });
                    continue;
                }
            }
            if let RnxTy::Slice(tuple) = inner.as_ref() {
                if let RnxTy::Tuple(items) = tuple.as_ref() {
                    if items.len() == 2 && is_borrowed_str(&items[0]) {
                        if let Some((rust_ty, _, rnx_ty)) = rust_scalar(&items[1]) {
                            let value_rnx = payload_rnx_type(&items[1], None).unwrap_or_else(|| rnx_ty.to_string());
                            mapped.push(StructField {
                                name: name.clone(),
                                rnx_type: format!("Array<Tuple_String_{value_rnx}>"),
                                slot: Slot::Int,
                                kind: StructFieldKind::StringPairSlice {
                                    value_rust: rust_ty.to_string(),
                                    value_float: matches!(&items[1], RnxTy::F32 | RnxTy::F64),
                                },
                            });
                            continue;
                        }
                    }
                }
            }
            if let RnxTy::Named { path, args: ref_args } = inner.as_ref() {
                let last = path.last().map(String::as_str).unwrap_or("");
                if let Some(info) = find_opaque_path(opaques, path, ref_args) {
                    mapped.push(StructField {
                        name: name.clone(), rnx_type: info.rnx_name.clone(), slot: Slot::Int,
                        kind: StructFieldKind::BorrowedOpaque { rust_path: info.rust_path.clone() },
                    });
                    continue;
                } else if opaque_shapes.contains(last) || external_opaques.contains(last) && !type_params.contains(&last.to_string()) {
                    mapped.push(StructField {
                        name: name.clone(), rnx_type: safe_rnx_name(&rnx_type_name(last)), slot: Slot::Int,
                        kind: StructFieldKind::BorrowedOpaque { rust_path: if prefix.first().map(String::as_str) == Some(crate::rustdep::docs::EXTERNAL_PREFIX) && external_opaques.contains(last) && prefix.len() > 1 {
                            format!("{}::{}", prefix[1..].join("::"), last.strip_prefix(&rnx_type_name(&prefix[1])).unwrap_or(last))
                        } else if prefix.first().map(String::as_str) == Some(crate::rustdep::docs::EXTERNAL_PREFIX) && external_opaques.contains(last) {
                            format!("crate::{}::{}", module, last)
                        } else {
                            structs.get(&type_key(last, ref_args)).map(|info| info.rust_path.clone()).unwrap_or_else(|| named_rust_path(path, ref_args, prefix))
                        } },
                    });
                    continue;
                } else if let Some(res) = lower_named_struct_field(
                    inner.as_ref(), path, ref_args, module, &args, shapes, shape_prefixes,
                    structs, opaques, bitflags, enums, opaque_shapes, external_opaques, prefix, depth,
                ) {
                    match res {
                        Ok((rnx_type, rust_path, inner_fields)) => {
                            mapped.push(StructField {
                                name: name.clone(), rnx_type, slot: Slot::Int,
                                kind: StructFieldKind::BorrowedStruct { rust_path, fields: inner_fields },
                            });
                            continue;
                        }
                        Err(reason) => return (Vec::new(), Some(reason)),
                    }
                }
            }
            if let Some(field) = try_lower_payload_slice_field(
                name, &ty, module, type_params, args, shapes, shape_prefixes,
                structs, opaques, bitflags, enums, opaque_shapes, external_opaques, prefix, depth,
            ) {
                mapped.push(field);
                continue;
            }
            return (Vec::new(), Some(format!("field `{name}` has type {}", ty.ty_text())));
        } else if let RnxTy::Tuple(items) = &ty
            && depth < 4
            && !items.is_empty()
        {
            let tuple_fields: Vec<(String, RnxTy)> = items.iter().enumerate()
                .map(|(i, item)| (format!("{i}"), item.clone()))
                .collect();
            let (inner, reason) = lower_struct_fields(
                &tuple_fields, module, type_params, args, shapes, shape_prefixes, structs, opaques,
                bitflags, enums, opaque_shapes, external_opaques, prefix, depth + 1,
            );
            if let Some(reason) = reason {
                return (Vec::new(), Some(reason));
            }
            let field_types: Vec<&str> = inner.iter().map(|f| f.rnx_type.as_str()).collect();
            let rnx_type = if field_types.iter().all(|ty| ty.chars().all(|c| c.is_ascii_alphanumeric())) {
                format!("Tuple_{}", field_types.join("_"))
            } else {
                format!("({})", field_types.join(", "))
            };
            mapped.push(StructField {
                name: name.clone(), rnx_type, slot: Slot::Int,
                kind: StructFieldKind::Tuple { fields: inner },
            });
        } else if let Some(field) = try_lower_payload_slice_field(
            name, &ty, module, type_params, args, shapes, shape_prefixes,
            structs, opaques, bitflags, enums, opaque_shapes, external_opaques, prefix, depth,
        ) {
            mapped.push(field);
            continue;
        } else if payload_slice_shape(&ty).is_some() {
            return (Vec::new(), Some(format!("field `{name}` has type {}", ty.ty_text())));
        } else if let RnxTy::Named { path, args: named_args } = &ty {
            let last = path.last().map(String::as_str).unwrap_or("");
            let bitflags_info = structs.get(&path.join("::"))
                .and_then(|s| s.bitflags.as_ref())
                .or_else(|| bitflags.get(&path.join("::")))
                .or_else(|| bitflags.get(last));
            if let Some(info) = bitflags_info {
                if let Some((bits_rust, _, _)) = rust_scalar(&info.bits) {
                    mapped.push(StructField {
                        name: name.clone(), rnx_type: "Int".to_string(), slot: Slot::Int,
                        kind: StructFieldKind::BitFlags {
                            rust_path: info.rust_path.clone(), bits_rust: bits_rust.to_string(),
                        },
                    });
                    continue;
                }
            }
            if let Some(info) = find_opaque_path(opaques, path, named_args)
                .filter(|info| info.rnx_name == last)
            {
                mapped.push(StructField {
                    name: name.clone(),
                    rnx_type: info.rnx_name.clone(),
                    slot: Slot::Int,
                    kind: StructFieldKind::Opaque { rust_path: info.rust_path.clone() },
                });
                continue;
            }
            if let Some(info) = tagged_info(&ty, enums, structs, opaques, &BTreeSet::new(), 0) {
                let mut rnx_type = info.rnx_name.clone();
                if let Some(enum_info) = enum_for(&ty, enums)
                    && !enum_info.type_params.is_empty()
                    && named_args.len() == enum_info.type_params.len()
                    && let Some(arg_tys) = named_args.iter().map(|arg| payload_rnx_type(arg, Some(structs))).collect::<Option<Vec<_>>>()
                {
                    rnx_type = format!("{}<{}>", info.rnx_name, arg_tys.join(", "));
                }
                mapped.push(StructField {
                    name: name.clone(), rnx_type, slot: Slot::Int,
                    kind: StructFieldKind::Tagged { info },
                });
            } else if let Some(info) = named_args.is_empty().then(|| {
                opaques.values().find(|info| info.rnx_name == last)
            }).flatten() {
                if let Some(base) = specialized_opaque_base_struct(info, structs) {
                    mapped.push(StructField {
                        name: name.clone(), rnx_type: base.rnx_name.clone(), slot: Slot::Int,
                        kind: StructFieldKind::Struct { rust_path: base.rust_path.clone(), fields: base.fields.clone() },
                    });
                } else {
                    mapped.push(StructField {
                        name: name.clone(), rnx_type: info.rnx_name.clone(), slot: Slot::Int,
                        kind: StructFieldKind::Opaque { rust_path: info.rust_path.clone() },
                    });
                }
            } else if let Some(res) = lower_named_struct_field(
                &ty, path, named_args, module, &args, shapes, shape_prefixes,
                structs, opaques, bitflags, enums, opaque_shapes, external_opaques, prefix, depth,
            ) {
                match res {
                    Ok((rnx_type, rust_path, inner)) => {
                        if let Some(opaque) = opaques.values().find(|info| info.rnx_name == rnx_type) {
                            mapped.push(StructField {
                                name: name.clone(),
                                rnx_type: opaque.rnx_name.clone(),
                                slot: Slot::Int,
                                kind: StructFieldKind::Opaque { rust_path: opaque.rust_path.clone() },
                            });
                        } else {
                            mapped.push(StructField {
                                name: name.clone(), rnx_type, slot: Slot::Int,
                                kind: StructFieldKind::Struct { rust_path, fields: inner },
                            });
                        }
                        continue;
                    }
                    Err(reason) => return (Vec::new(), Some(reason)),
                }
            } else if let Some(info) = find_opaque_path(opaques, path, named_args) {
                if let Some(base) = specialized_opaque_base_struct(info, structs) {
                    mapped.push(StructField {
                        name: name.clone(), rnx_type: base.rnx_name.clone(), slot: Slot::Int,
                        kind: StructFieldKind::Struct { rust_path: base.rust_path.clone(), fields: base.fields.clone() },
                    });
                } else {
                    mapped.push(StructField {
                        name: name.clone(), rnx_type: info.rnx_name.clone(), slot: Slot::Int,
                        kind: StructFieldKind::Opaque { rust_path: info.rust_path.clone() },
                    });
                }
            } else if opaque_shapes.contains(last) || external_opaques.contains(last) && !type_params.contains(&last.to_string()) {
                let rnx_type = safe_rnx_name(&rnx_type_name(last));
                let base = structs.values().find(|candidate| {
                    !candidate.fields.is_empty()
                        && candidate.rnx_name.as_str() != rnx_type
                        && (rnx_type.starts_with(candidate.rnx_name.as_str())
                            || candidate.rnx_name.starts_with(rnx_type.as_str()))
                });
                if let Some(base) = base {
                    mapped.push(StructField {
                        name: name.clone(), rnx_type: base.rnx_name.clone(), slot: Slot::Int,
                        kind: StructFieldKind::Struct { rust_path: base.rust_path.clone(), fields: base.fields.clone() },
                    });
                } else {
                    mapped.push(StructField {
                        name: name.clone(), rnx_type, slot: Slot::Int,
                        kind: StructFieldKind::Opaque { rust_path: if prefix.first().map(String::as_str) == Some(crate::rustdep::docs::EXTERNAL_PREFIX) && external_opaques.contains(last) && prefix.len() > 1 {
                            format!("{}::{}", prefix[1..].join("::"), last.strip_prefix(&rnx_type_name(&prefix[1])).unwrap_or(last))
                        } else if prefix.first().map(String::as_str) == Some(crate::rustdep::docs::EXTERNAL_PREFIX) && external_opaques.contains(last) {
                            format!("crate::{}::{}", module, last)
                        } else {
                            structs.get(&type_key(last, named_args)).map(|info| info.rust_path.clone()).unwrap_or_else(|| named_rust_path(path, named_args, prefix))
                        } },
                    });
                }
            } else {
                return (Vec::new(), Some(format!("field `{name}` has type {}", ty.ty_text())));
            }
        } else {
            return (Vec::new(), Some(format!("field `{name}` has type {}", ty.ty_text())));
        }
    }
    (mapped, None)
}

fn is_borrowed_str(ty: &RnxTy) -> bool {
    match ty {
        RnxTy::Str => true,
        RnxTy::Ref { inner, .. } | RnxTy::Ptr { inner, .. } => matches!(inner.as_ref(), RnxTy::Str),
        _ => false,
    }
}

fn has_string_pair_slice(kind: &StructFieldKind) -> bool {
    match kind {
        StructFieldKind::StringPairSlice { .. } => true,
        StructFieldKind::Struct { fields, .. }
        | StructFieldKind::BorrowedStruct { fields, .. }
        | StructFieldKind::Tuple { fields } => fields.iter().any(|field| has_string_pair_slice(&field.kind)),
        StructFieldKind::Optional { inner } | StructFieldKind::PayloadSlice { elem: inner, .. } => {
            has_string_pair_slice(inner)
        }
        _ => false,
    }
}

fn payload_slice_shape(ty: &RnxTy) -> Option<(&RnxTy, SliceStorage)> {
    match ty {
        RnxTy::Vec(inner) => Some((inner.as_ref(), SliceStorage::Vec)),
        RnxTy::Slice(inner) => Some((inner.as_ref(), SliceStorage::Slice)),
        RnxTy::Ref { inner, .. } => match inner.as_ref() {
            RnxTy::Slice(nested) => Some((nested.as_ref(), SliceStorage::Slice)),
            _ => None,
        },
        RnxTy::Named { path, args }
            if path.last().map(String::as_str) == Some("Cow")
                && path.first().is_some_and(|first| matches!(first.as_str(), "std" | "core" | "alloc"))
                && args.len() == 1 =>
        {
            match &args[0] {
                RnxTy::Slice(nested) => Some((nested.as_ref(), SliceStorage::Cow)),
                _ => None,
            }
        }
        _ => None,
    }
}

fn named_rust_path(path: &[String], args: &[RnxTy], prefix: &[String]) -> String {
    let external = prefix.first().map(String::as_str) == Some(crate::rustdep::docs::EXTERNAL_PREFIX);
    let path = if external && path.first().map(String::as_str) == Some("crate") {
        &path[path.len().saturating_sub(1)..]
    } else {
        path
    };
    let last = path.last().map(String::as_str).unwrap_or("");
    let base: Vec<&str> = if external {
        prefix.iter().skip(1).map(String::as_str).collect()
    } else {
        prefix.iter().map(String::as_str).collect()
    };
    let mut field_path = if !base.is_empty()
        && (path.len() == 1 || (external && path.first().map(String::as_str) == base.first().copied()))
    {
        let joined = base.join("::");
        if external {
            format!("{joined}::{last}")
        } else {
            format!("crate::{joined}::{last}")
        }
    } else {
        path.join("::")
    };
    let rendered: Vec<String> = args.iter().filter_map(rust_ty_text).collect();
    if rendered.len() == args.len() && !args.is_empty() {
        field_path.push_str(&format!("<{}>", rendered.join(", ")));
    }
    field_path
}

fn lower_struct_literal(
    value: &str,
    slot_prefix: &str,
    rust_path: &str,
    generics: &str,
    fields: &[StructField],
    convert: Option<&StructConversion>,
    slots: &mut Vec<(String, Slot)>,
    rnx_args: &mut Vec<String>,
    prelude: &mut Vec<String>,
    buffer_types: &mut BTreeSet<String>,
    structs: &BTreeMap<String, StructInfo>,
    enums: &BTreeMap<String, EnumInfo>,
    opaques: &BTreeMap<String, OpaqueInfo>,
    trait_impls: &BTreeSet<(String, String)>,
    needs_plain_fn: &mut bool,
    needs_byte_buffer: &mut bool,
) -> Option<String> {
    let mut field_exprs = Vec::new();
    for field in fields {
        let slot_name = format!("{slot_prefix}_{}", field.name);
        let access = if !field.name.is_empty() && field.name.chars().all(|c| c.is_ascii_digit()) {
            format!("field{}", field.name)
        } else {
            rnx_ident(&field.name)
        };
        let source = format!("{value}.{}", access);
        let lift = match &field.kind {
            StructFieldKind::Scalar { rust_ty } => {
                let arg = if rust_ty == "bool" {
                    let flag = format!("{slot_name}_bits");
                    prelude.push(format!("let {flag}: Int = 0"));
                    prelude.push(format!("if {source} {{ {flag} = 1 }}"));
                    flag
                } else {
                    source.clone()
                };
                slots.push((slot_name.clone(), field.slot));
                rnx_args.push(arg);
                scalar_expr(&slot_name, rust_ty)
            }
            StructFieldKind::BitFlags { rust_path, bits_rust } => {
                slots.push((slot_name.clone(), field.slot));
                rnx_args.push(source);
                format!("{rust_path}::from_bits_truncate(({}) as _)", scalar_expr(&slot_name, bits_rust))
            }
            StructFieldKind::Convert { conv } => match &conv.inner {
                PayloadKind::Scalar { rust_ty, .. } => {
                    slots.push((slot_name.clone(), field.slot));
                    rnx_args.push(source);
                    conv.to_rust
                        .replace("{value}", &scalar_expr(&slot_name, rust_ty))
                        .replace("{param}", &field.name)
                }
                PayloadKind::String => {
                    let buf = format!("{slot_name}_buf");
                    prelude.push(format!("let {buf} = ByteBuffer.fromString({source})"));
                    prelude.push(format!("let {slot_name}: Int = {buf}.handle"));
                    slots.push((slot_name.clone(), field.slot));
                    rnx_args.push(slot_name.clone());
                    buffer_types.insert("ByteBuffer".to_string());
                    *needs_byte_buffer = true;
                    let str_expr = format!(
                        "unsafe {{ std::str::from_utf8_unchecked(std::slice::from_raw_parts(rnx_bytes_data({slot_name} as *mut u8), rnx_bytes_len({slot_name} as *mut u8) as usize)) }}"
                    );
                    conv.to_rust.replace("{value}", &str_expr).replace("{param}", &field.name)
                }
                PayloadKind::Buffer { rust_ty, view, owned } => {
                    slots.push((slot_name.clone(), field.slot));
                    buffer_types.insert(view.clone());
                    prelude.push(format!("let {slot_name}: Int = {source}.handle()"));
                    rnx_args.push(slot_name.clone());
                    let read = buffer_read(rust_ty, &slot_name);
                    let expr = if *owned { format!("{read}.to_vec()") } else { read };
                    conv.to_rust.replace("{value}", &expr).replace("{param}", &field.name)
                }
                _ => return None,
            },
            StructFieldKind::Array { rust_ty, view, len } => {
                slots.push((slot_name.clone(), field.slot));
                buffer_types.insert(view.clone());
                prelude.push(format!("let {slot_name}: Int = {source}.handle()"));
                rnx_args.push(slot_name.clone());
                let read = buffer_read(rust_ty, &slot_name);
                array_lift_expr(&read, rust_ty, *len)
            }
            StructFieldKind::EnumSlice { plan, owned } => {
                slots.push((slot_name.clone(), field.slot));
                buffer_types.insert(plan.view.clone());
                prelude.push(format!("let {slot_name}: Int = {source}.handle()"));
                rnx_args.push(slot_name.clone());
                let raw = buffer_read(&plan.tag_rust, &slot_name);
                let lift = enum_slice_lift(plan, &raw);
                if *owned { lift } else { format!("&({lift})[..]") }
            }
            StructFieldKind::String => {
                let buf = format!("{slot_name}_buf");
                prelude.push(format!("let {buf} = ByteBuffer.fromString({source})"));
                prelude.push(format!("let {slot_name}: Int = {buf}.handle"));
                slots.push((slot_name.clone(), field.slot));
                rnx_args.push(slot_name.clone());
                buffer_types.insert("ByteBuffer".to_string());
                *needs_byte_buffer = true;
                format!(
                    "String::from_utf8_lossy(std::slice::from_raw_parts(rnx_bytes_data({slot_name} as *mut u8), rnx_bytes_len({slot_name} as *mut u8) as usize)).into_owned()"
                )
            }
            StructFieldKind::BorrowedString => {
                let buf = format!("{slot_name}_buf");
                prelude.push(format!("let {buf} = ByteBuffer.fromString({source})"));
                prelude.push(format!("let {slot_name}: Int = {buf}.handle"));
                slots.push((slot_name.clone(), field.slot));
                rnx_args.push(slot_name.clone());
                buffer_types.insert("ByteBuffer".to_string());
                *needs_byte_buffer = true;
                format!(
                    "unsafe {{ std::str::from_utf8_unchecked(std::slice::from_raw_parts(rnx_bytes_data({slot_name} as *mut u8), rnx_bytes_len({slot_name} as *mut u8) as usize)) }}"
                )
            }
            StructFieldKind::StringPairSlice { value_rust, value_float } => {
                let bufs = format!("{slot_name}_bufs");
                let len = format!("{slot_name}_len");
                let idx = format!("{slot_name}_i");
                let buf = format!("{slot_name}_buf");
                let value_bits = if *value_float {
                    format!("{source}[{idx}].field1.toBits()")
                } else if value_rust == "bool" {
                    format!("if {source}[{idx}].field1 {{ 1 }} else {{ 0 }}")
                } else {
                    format!("{source}[{idx}].field1")
                };
                prelude.push(format!("let {len}: Int = {source}.length()"));
                prelude.push(format!("let {bufs}: Array<ByteBuffer> = []"));
                prelude.push(format!("let {buf} = ByteBuffer.allocate({len} * 16)"));
                prelude.push(format!("let {idx}: Int = 0"));
                prelude.push(format!(
                    "while {idx} < {len} {{ let {slot_name}_s = ByteBuffer.fromString({source}[{idx}].field0); {bufs}.push({slot_name}_s); {buf}.writeInt64LE({idx} * 16, {slot_name}_s.handle); {buf}.writeInt64LE({idx} * 16 + 8, {value_bits}); {idx} = {idx} + 1; }}"
                ));
                slots.push((buf.clone(), Slot::Int));
                rnx_args.push(format!("{buf}.handle"));
                buffer_types.insert("ByteBuffer".to_string());
                *needs_byte_buffer = true;
                let value_from = if *value_float {
                    format!("f64::from_bits((__r[1]) as u64) as {value_rust}")
                } else if value_rust == "bool" {
                    "(__r[1]) != 0".to_string()
                } else {
                    format!("(__r[1]) as {value_rust}")
                };
                format!("&{{ let __raw = std::slice::from_raw_parts(rnx_bytes_data({buf} as *mut u8) as *const i64, rnx_bytes_len({buf} as *mut u8) as usize / 8); __raw.chunks(2).map(|__r| (unsafe {{ std::str::from_utf8_unchecked(std::slice::from_raw_parts(rnx_bytes_data(__r[0] as *mut u8), rnx_bytes_len(__r[0] as *mut u8) as usize)) }}, {value_from})).collect::<Vec<_>>() }}")
            }
            StructFieldKind::View { rust_ty, view, owned } => {
                slots.push((slot_name.clone(), field.slot));
                buffer_types.insert(view.clone());
                prelude.push(format!("let {slot_name}: Int = {source}.handle()"));
                rnx_args.push(slot_name.clone());
                let read = buffer_read(rust_ty, &slot_name);
                if *owned { format!("{read}.to_vec()") } else { read }
            }
            StructFieldKind::TupleView { view, stride, field_from_bits, .. } => {
                slots.push((slot_name.clone(), field.slot));
                buffer_types.insert(view.clone());
                prelude.push(format!("let {slot_name}: Int = {source}.handle()"));
                rnx_args.push(slot_name.clone());
                let read = buffer_read("i64", &slot_name);
                format!(
                    "{{ {read}.chunks({stride}).map(|__raw| ({})).collect::<Vec<_>>() }}",
                    field_from_bits.join(", ")
                )
            }
            StructFieldKind::Opaque { rust_path } => {
                slots.push((slot_name.clone(), field.slot));
                rnx_args.push(format!("{source}.handle"));
                format!("std::ptr::read(({slot_name} as usize) as *const {rust_path})")
            }
            StructFieldKind::BorrowedOpaque { rust_path } => {
                slots.push((slot_name.clone(), field.slot));
                rnx_args.push(format!("{source}.handle"));
                format!("&*(({slot_name} as usize) as *const {rust_path})")
            }
            StructFieldKind::Tagged { info: tagged } => {
                let mut scratch = Vec::new();
                let mut scratch_params = Vec::new();
                if !lower_tagged_param(tagged, &slot_name, &source, slots, &mut scratch, &mut scratch_params, rnx_args, prelude, needs_plain_fn, needs_byte_buffer, &field.rnx_type, opaques) {
                    return None;
                }
                scratch.pop().unwrap_or_default()
            }
            StructFieldKind::Optional { inner } => {
                let inner_rnx = field.rnx_type
                    .strip_prefix("Option<")
                    .and_then(|rest| rest.strip_suffix('>'))
                    .unwrap_or(&field.rnx_type)
                    .trim_end_matches('?')
                    .to_string();
                let payload = struct_field_payload(&StructField {
                    name: field.name.clone(), rnx_type: inner_rnx.clone(), slot: field.slot,
                    kind: (**inner).clone(),
                });
                if payload_slot_count(&payload) > 1 {
                    if has_string_pair_slice(inner.as_ref()) {
                        return None;
                    }
                    let tag = format!("{slot_name}_tag");
                    let bits = format!("{slot_name}_slots");
                    let mut inner_prelude = Vec::new();
                    let mut counter = 0;
                    let inner_expr = rnx_param_bits_in_scope(
                        &payload, &source, &slot_name, &mut counter, &mut inner_prelude, opaques, true,
                    );
                    inner_prelude.push(format!("{bits} = {inner_expr}"));
                    prelude.push(format!("let {tag}: Int = 0"));
                    prelude.push(format!("if {source} != null {{ {tag} = 1 }}"));
                    prelude.push(format!("let {bits}: Int = 0"));
                    prelude.push(format!("if {source} != null {{\n        {}\n    }}", inner_prelude.join("\n        ")));
                    slots.push((tag.clone(), Slot::Int));
                    slots.push((bits.clone(), Slot::Int));
                    rnx_args.push(tag.clone());
                    rnx_args.push(bits.clone());
                    *needs_plain_fn = true;
                    *needs_byte_buffer = true;
                    format!(
                        "if {tag} == 0 {{ None }} else {{ Some({}) }}",
                        rust_param_value(&payload, &bits)
                    )
                } else {
                    let tag = format!("{slot_name}_tag");
                    let bits = format!("{slot_name}_bits");
                    let string_inner = matches!(payload, PayloadKind::String | PayloadKind::BorrowedString);
                    for line in rnx_optional_slot_exprs(&source, &payload, &tag, &bits) {
                        prelude.push(line);
                    }
                    if string_inner {
                        buffer_types.insert("ByteBuffer".to_string());
                        *needs_byte_buffer = true;
                    }
                    let buffer_view = match &payload {
                        PayloadKind::Buffer { view, .. } => Some(view.clone()),
                        PayloadKind::Convert { inner, .. } => match inner.as_ref() {
                            PayloadKind::Buffer { view, .. } => Some(view.clone()),
                            _ => None,
                        },
                        _ => None,
                    };
                    if let Some(view) = buffer_view {
                        buffer_types.insert(view);
                    }
                    slots.push((tag.clone(), Slot::Int));
                    slots.push((bits.clone(), Slot::Int));
                    rnx_args.push(tag.clone());
                    rnx_args.push(bits.clone());
                    let inner_value = if matches!(inner.as_ref(), StructFieldKind::BorrowedString) {
                        format!("unsafe {{ std::str::from_utf8_unchecked(std::slice::from_raw_parts(rnx_bytes_data({bits} as *mut u8), rnx_bytes_len({bits} as *mut u8) as usize)) }}")
                    } else {
                        single_slot_from_bits(&payload, &bits).unwrap_or_else(|| "0".to_string())
                    };
                    format!("if {tag} == 0 {{ None }} else {{ Some({inner_value}) }}")
                }
            }
            StructFieldKind::Struct { rust_path, fields } => lower_struct_literal(
                &source, &slot_name, rust_path, "", fields, None, slots, rnx_args, prelude,
                buffer_types, structs, enums, opaques, trait_impls, needs_plain_fn, needs_byte_buffer,
            )?,
            StructFieldKind::BorrowedStruct { rust_path, fields } => {
                let inner_literal = lower_struct_literal(
                    &source, &slot_name, rust_path, "", fields, None, slots, rnx_args, prelude,
                    buffer_types, structs, enums, opaques, trait_impls, needs_plain_fn, needs_byte_buffer,
                )?;
                format!("unsafe {{ __rnx_arena.stash({inner_literal}) }}")
            }
            StructFieldKind::Tuple { fields } => {
                let inner_literal = lower_struct_literal(
                    &source, &slot_name, "", "", fields, None, slots, rnx_args, prelude,
                    buffer_types, structs, enums, opaques, trait_impls, needs_plain_fn, needs_byte_buffer,
                )?;
                inner_literal
            }
            StructFieldKind::PayloadSlice { elem_rnx, elem, storage } => {
                let elem_layout = PayloadLayout {
                    kind: struct_field_payload(&StructField {
                        name: String::new(), rnx_type: elem_rnx.clone(), slot: Slot::Int, kind: (**elem).clone(),
                    }),
                    rnx_type: elem_rnx.clone(),
                };
                let kind = PayloadKind::PayloadSlice { elem: Box::new(elem_layout), storage: *storage };
                let mut counter = 0usize;
                let handle = rnx_param_bits_in_scope(&kind, &source, &slot_name, &mut counter, prelude, opaques, true);
                prelude.push(format!("let {slot_name}: Int = {handle}"));
                slots.push((slot_name.clone(), Slot::Int));
                rnx_args.push(slot_name.clone());
                buffer_types.insert("ByteBuffer".to_string());
                *needs_byte_buffer = true;
                *needs_plain_fn = true;
                rust_param_value(&kind, &slot_name)
            }
        };
        field_exprs.push((field.name.clone(), lift));
    }
    let literal = if let Some(conv) = convert {
        let mut expr = conv.to_rust.clone().replace("{param}", "field");
        for (field_name, value) in &field_exprs {
            expr = expr.replace(&format!("{{{field_name}}}"), value);
        }
        expr
    } else if rust_path.is_empty() {
        let items: Vec<&str> = field_exprs.iter().map(|(_, value)| value.as_str()).collect();
        format!("({})", items.join(", "))
    } else {
        let pairs = field_exprs.iter().map(|(name, value)| format!("{name}: {value}")).collect::<Vec<_>>().join(", ");
        format!("{rust_path}{generics} {{ {pairs} }}")
    };
    Some(literal)
}

fn defining_external_rust_path(def_path: &[String], module: &str, borrower_path_len: usize) -> Option<String> {
    let marked = def_path.first().map(String::as_str) == Some(crate::rustdep::docs::EXTERNAL_PREFIX);
    let parts: Vec<String> = if marked {
        def_path.iter().skip(1).cloned().collect()
    } else {
        def_path.to_vec()
    };
    let first = parts.first()?;
    let module_root = module.split(['/', ':']).next().unwrap_or(module);
    if parts.len() < 2 || first == module_root || matches!(first.as_str(), "crate" | "std" | "core" | "alloc" | "self") {
        return None;
    }
    if !marked && parts.len() <= borrower_path_len {
        return None;
    }
    Some(parts.join("::"))
}

fn item_pub_paths(module: &str, item: &RustItem) -> (Vec<String>, String) {
    let external_crate = crate::rustdep::docs::item_external_crate(item);
    let mut path_parts: Vec<String> = if let Some(crate_name) = external_crate {
        let mut parts = vec![crate_name.to_string()];
        if !item.path.is_empty() {
            parts.extend(clean_path(&item.path));
        } else {
            parts.extend(item.rust_def_path.iter().skip(2).cloned());
        }
        parts
    } else {
        std::iter::once(module.to_string()).chain(clean_path(&item.path)).collect()
    };
    if path_parts.last().is_some_and(|last| last == &item.name) {
        path_parts.pop();
    }
    path_parts.push(item.name.clone());
    let rust_path = if let Some(defining) = defining_external_rust_path(&item.rust_def_path, module, item.path.len()) {
        defining
    } else if external_crate.is_some() {
        path_parts.join("::")
    } else if item.rust_def_path.first().map(String::as_str) == Some("std") {
        item.rust_def_path.join("::")
    } else {
        format!("crate::{}", path_parts.join("::"))
    };
    (path_parts, rust_path)
}

fn collect_bitflags_entries<'a>(module: &str, items: &'a [RustItem]) -> (BTreeMap<String, BitFlagsInfo>, Vec<(&'a RustItem, String, Vec<String>, BitFlagsInfo)>) {
    let stem = module.replace("::", "_");
    let mut name_counts: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    for item in items {
        if !item.reachable || item.rust_def_path.iter().any(|part| part == "platform_impl") {
            continue;
        }
        if matches!(item.shape, Some(TypeShape::BitFlags { .. })) {
            let (_, base_rust_path) = item_pub_paths(module, item);
            name_counts.entry(item.name.clone()).or_default().insert(base_rust_path);
        }
    }
    let mut map = BTreeMap::new();
    let mut entries = Vec::new();
    let mut seen_paths = BTreeSet::new();
    for item in items {
        if !item.reachable || item.rust_def_path.iter().any(|part| part == "platform_impl") {
            continue;
        }
        let Some(TypeShape::BitFlags { bits, flags, .. }) = item.shape.as_ref() else { continue };
        let (path_parts, base_rust_path) = item_pub_paths(module, item);
        let rust_path = if base_rust_path.ends_with(&format!("::{}", item.name)) || base_rust_path == item.name {
            base_rust_path
        } else {
            format!("{base_rust_path}::{}", item.name)
        };
        if !seen_paths.insert(rust_path.clone()) {
            continue;
        }
        let ambiguous = name_counts.get(&item.name).is_some_and(|paths| paths.len() > 1);
        let qualifier: String = path_parts
            .iter()
            .rev()
            .skip(1)
            .take(2)
            .rev()
            .map(|part| rnx_type_name(part))
            .collect();
        let rnx_name = if ambiguous && !qualifier.is_empty() {
            format!("{}{qualifier}", safe_rnx_name(&item.name))
        } else {
            safe_rnx_name(&item.name)
        };
        let accessors = flags.iter().map(|rust_name| BitFlagsAccessor {
            name: rnx_ident(rust_name),
            rust_name: rust_name.clone(),
            symbol: format!("rnx_{stem}_{rnx_name}_{rust_name}"),
            alias: format!("rust{}{}{}", rnx_type_name(&stem), rnx_type_name(&rnx_name), rnx_type_name(rust_name)),
        }).collect();
        let info = BitFlagsInfo {
            rust_path: rust_path.clone(),
            bits: bits.clone(),
            accessors,
        };
        if !ambiguous {
            map.insert(item.name.clone(), info.clone());
        }
        let joined = path_parts.join("::");
        map.insert(rust_path.clone(), info.clone());
        map.insert(rnx_name.clone(), info.clone());
        if joined.contains("::") {
            map.insert(joined.clone(), info.clone());
            map.insert(format!("crate::{joined}"), info.clone());
        }
        entries.push((item, rnx_name, path_parts, info));
    }
    (map, entries)
}

fn collect_bitflags_map(module: &str, items: &[RustItem]) -> BTreeMap<String, BitFlagsInfo> {
    collect_bitflags_entries(module, items).0
}

pub fn collect_structs(module: &str, items: &[RustItem], monomorphs: &[Vec<String>], enums: &BTreeMap<String, EnumInfo>) -> (BTreeMap<String, StructInfo>, Vec<UnsupportedItem>) {
    collect_structs_with_opaques(module, items, monomorphs, enums, &BTreeMap::new())
}

pub fn collect_structs_with_opaques(
    module: &str,
    items: &[RustItem],
    monomorphs: &[Vec<String>],
    enums: &BTreeMap<String, EnumInfo>,
    opaques: &BTreeMap<String, OpaqueInfo>,
) -> (BTreeMap<String, StructInfo>, Vec<UnsupportedItem>) {
    collect_structs_with_shared_args(module, items, monomorphs, enums, opaques, &BTreeMap::new())
}

pub fn collect_structs_with_shared_args(
    module: &str,
    items: &[RustItem],
    monomorphs: &[Vec<String>],
    enums: &BTreeMap<String, EnumInfo>,
    opaques: &BTreeMap<String, OpaqueInfo>,
    shared_args: &BTreeMap<String, BTreeSet<Vec<RnxTy>>>,
) -> (BTreeMap<String, StructInfo>, Vec<UnsupportedItem>) {
    let mut out = BTreeMap::new();
    let unsupported;
    let mut use_args: BTreeMap<String, BTreeSet<Vec<RnxTy>>> = shared_args.clone();
    for item in items {
        if let Some(sig) = &item.typed_signature {
            for (_, ty) in &sig.params {
                collect_named_args(ty, &mut use_args);
            }
            if let Some(ty) = &sig.result {
                collect_named_args(ty, &mut use_args);
            }
        }
        match &item.shape {
            Some(TypeShape::Struct { fields, .. }) => {
                for (_, ty) in fields {
                    collect_named_args(ty, &mut use_args);
                }
            }
            Some(TypeShape::Enum { variants, .. }) => {
                for (_, fields) in variants {
                    for ty in fields {
                        collect_named_args(ty, &mut use_args);
                    }
                }
            }
            _ => {}
        }
    }
    let opaque_shapes: BTreeSet<String> = items.iter().filter(|entry| {
        matches!(&entry.shape, Some(TypeShape::Struct { all_public: false, .. }))
    }).map(|entry| entry.name.clone()).collect();
    let shapes: BTreeMap<String, (Vec<String>, Vec<(String, RnxTy)>)> = items.iter().filter_map(|entry| {
        match &entry.shape {
            Some(TypeShape::Struct { type_params, fields, all_public: true }) => {
                Some((entry.name.clone(), (type_params.clone(), fields.clone())))
            }
            _ => None,
        }
    }).collect();
    let shape_prefixes: BTreeMap<String, Vec<String>> = items.iter().filter_map(|entry| {
        let Some(TypeShape::Struct { all_public: true, .. }) = &entry.shape else { return None };
        let external_crate = crate::rustdep::docs::item_external_crate(entry);
        let mut prefix: Vec<String> = if let Some(crate_name) = external_crate {
            let mut parts = vec![crate::rustdep::docs::EXTERNAL_PREFIX.to_string(), crate_name.to_string()];
            if !entry.path.is_empty() {
                parts.extend(clean_path(&entry.path));
            } else {
                parts.extend(entry.rust_def_path.iter().skip(2).cloned());
            }
            parts
        } else {
            std::iter::once(module.to_string()).chain(clean_path(&entry.path)).collect()
        };
        let keep = if external_crate.is_some() { 2 } else { 1 };
        if prefix.len() > keep {
            prefix.pop();
        }
        Some((entry.name.clone(), prefix))
    }).collect();
    let external_opaques: BTreeSet<String> = external_opaque_names(items).into_iter()
        .filter(|name| !enums.contains_key(name) && !shapes.contains_key(name))
        .collect();
    let (bitflags, bitflags_entries) = collect_bitflags_entries(module, items);
    for (item, rnx_name, path_parts, info) in bitflags_entries {
        let struct_info = StructInfo {
            rnx_name: rnx_name.clone(),
            rust_path: info.rust_path.clone(),
            module_path: path_parts.clone(),
            fields: Vec::new(),
            convert: None,
            bitflags: Some(info),
            doc: item.doc.clone(),
            generic_args: Vec::new(),
        };
        if !out.contains_key(&item.name) && bitflags.contains_key(&item.name) {
            out.insert(item.name.clone(), struct_info.clone());
        }
        let joined = path_parts.join("::");
        out.insert(rnx_name, struct_info.clone());
        out.insert(struct_info.rust_path.clone(), struct_info.clone());
        if joined.contains("::") {
            out.insert(joined.clone(), struct_info.clone());
            out.insert(format!("crate::{joined}"), struct_info);
        }
    }
    let mut struct_counts: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    for item in items {
        if !item.reachable || item.rust_def_path.iter().any(|part| part == "platform_impl") {
            continue;
        }
        // taffy::Layout carries methods that only exist on an owning handle class.
        if module == "taffy" && item.name == "Layout" {
            continue;
        }
        let Some(TypeShape::Struct { all_public: true, .. }) = &item.shape else { continue };
        let (_, rust_path) = item_pub_paths(module, item);
        struct_counts.entry(item.name.clone()).or_default().insert(rust_path);
    }
    let mut lowered_variants: BTreeSet<String> = BTreeSet::new();
    loop {
        let mut progress = false;
        let mut iter_unsupported = Vec::new();
        for item in items {
            if !item.reachable || item.rust_def_path.iter().any(|part| part == "platform_impl") {
                continue;
            }
            if module == "taffy" && item.name == "Layout" {
                continue;
            }
            let Some(TypeShape::Struct { type_params, fields, all_public }) = &item.shape else { continue };
            if !all_public {
                continue;
            }
            let mut variants: BTreeSet<Vec<RnxTy>> = BTreeSet::new();
            if type_params.is_empty() {
                variants.insert(Vec::new());
            } else {
                for types in monomorphs.iter().filter(|types| types.len() == type_params.len()) {
                    let args: Vec<RnxTy> = types.iter().filter_map(|t| parse_substitute_ty(t)).collect();
                    if args.len() == types.len() {
                        variants.insert(args);
                    }
                }
                if let Some(seen) = use_args.get(&item.name) {
                    for args in seen {
                        if args.len() == type_params.len() {
                            variants.insert(args.clone());
                        }
                    }
                }
            }
            let external_crate = crate::rustdep::docs::item_external_crate(item);
            let (path_parts, rust_path) = item_pub_paths(module, item);
            let ambiguous = struct_counts.get(&item.name).is_some_and(|paths| paths.len() > 1);
            let mut any = false;
            let mut recorded_failure = false;
            for args in variants {
                let arg_names: Vec<String> = args.iter().map(|arg| rust_ty_text(arg).unwrap_or_else(|| arg.ty_text())).collect();
                if arg_names.iter().any(|name| name.len() == 1 && name.chars().all(|c| c.is_ascii_uppercase())) {
                    continue;
                }
                let suffix = args.iter().map(type_suffix).collect::<Vec<_>>().join("");
                let variant_id = format!("{rust_path}::{suffix}");
                if lowered_variants.contains(&variant_id) {
                    any = true;
                    continue;
                }
                let mut prefix: Vec<String> = if let Some(crate_name) = external_crate {
                    let mut parts = vec![crate::rustdep::docs::EXTERNAL_PREFIX.to_string(), crate_name.to_string()];
                    if !item.path.is_empty() {
                        parts.extend(clean_path(&item.path));
                    } else {
                        parts.extend(item.rust_def_path.iter().skip(2).cloned());
                    }
                    parts
                } else {
                    std::iter::once(module.to_string()).chain(clean_path(&item.path)).collect()
                };
                let keep = if external_crate.is_some() { 2 } else { 1 };
                if prefix.len() > keep {
                    prefix.pop();
                }
                let field_args = if external_crate.is_some() {
                    FieldArgs::Types(&args)
                } else {
                    FieldArgs::Names(&arg_names)
                };
                let (mapped, field_reason) = lower_struct_fields(fields, module, type_params, field_args, &shapes, &shape_prefixes, &out, opaques, &bitflags, enums, &opaque_shapes, &external_opaques, &prefix, 0);
                if mapped.iter().any(|field| field.rnx_type.contains("PhantomData")) {
                    continue;
                }
                if let Some(reason) = field_reason {
                    if !any && !recorded_failure {
                        iter_unsupported.push(UnsupportedItem {
                            module_path: Vec::new(),
                            name: item.name.clone(),
                            reason: format!("struct field does not lower: {reason}"),
                        });
                        recorded_failure = true;
                    }
                    continue;
                }
                let name = format!("{}{}", item.name, suffix);
                let duplicate = out.contains_key(&name) || ambiguous;
                let qualifier: String = path_parts
                    .iter()
                    .rev()
                    .skip(1)
                    .take(2)
                    .rev()
                    .map(|part| rnx_type_name(part))
                    .collect();
                let rnx_name = if duplicate && !qualifier.is_empty() {
                    format!("{}{qualifier}", safe_rnx_name(&name))
                } else {
                    safe_rnx_name(&name)
                };
                let info = StructInfo {
                    rnx_name: rnx_name.clone(),
                    rust_path: rust_path.clone(),
                    module_path: path_parts.clone(),
                    fields: mapped,
                    convert: None,
                    bitflags: None,
                    doc: item.doc.clone(),
                    generic_args: args.iter().filter_map(rust_ty_text).collect(),
                };
                if !duplicate && !ambiguous {
                    out.insert(name.clone(), info.clone());
                }
                if !rnx_name.is_empty() && (!ambiguous || rnx_name != name) {
                    out.entry(rnx_name).or_insert_with(|| info.clone());
                }
                let joined = path_parts.join("::");
                out.insert(info.rust_path.clone(), info.clone());
                if joined.contains("::") {
                    out.insert(joined.clone(), info.clone());
                    out.insert(format!("crate::{joined}"), info.clone());
                }
                if let Some(crate_name) = external_crate {
                    let mut def_parts = vec![crate_name.to_string()];
                    def_parts.extend(item.rust_def_path.iter().skip(2).cloned());
                    if def_parts.last().is_some_and(|last| last != &item.name) {
                        def_parts.push(item.name.clone());
                    }
                    let def_joined = def_parts.join("::");
                    if def_joined.contains("::") {
                        out.entry(def_joined).or_insert_with(|| info.clone());
                    }
                } else if !item.rust_def_path.is_empty() {
                    let mut def_parts: Vec<String> = std::iter::once(module.to_string())
                        .chain(clean_path(&item.rust_def_path))
                        .collect();
                    if def_parts.last().is_some_and(|last| last == &item.name) {
                        def_parts.pop();
                    }
                    def_parts.push(item.name.clone());
                    let def_joined = def_parts.join("::");
                    if def_joined.contains("::") {
                        out.entry(def_joined.clone()).or_insert_with(|| info.clone());
                        out.entry(format!("crate::{def_joined}")).or_insert(info);
                    }
                }
                lowered_variants.insert(variant_id);
                any = true;
                progress = true;
            }
        }
        if !progress {
            unsupported = iter_unsupported;
            break;
        }
    }
    (out, unsupported)
}

fn ty_uses_named(ty: &RnxTy, names: &[String]) -> bool {
    match ty {
        RnxTy::Named { path, args } => {
            names.iter().any(|name| path.last().is_some_and(|last| last == name))
                || args.iter().any(|arg| ty_uses_named(arg, names))
        }
        RnxTy::Ref { inner, .. } | RnxTy::Ptr { inner, .. } | RnxTy::Option(inner)
        | RnxTy::Vec(inner) | RnxTy::Slice(inner) | RnxTy::Future(inner)
        | RnxTy::Iterator(inner) => ty_uses_named(inner, names),
        RnxTy::Array(inner, _) => ty_uses_named(inner, names),
        RnxTy::Result(ok, err) => ty_uses_named(ok, names) || ty_uses_named(err, names),
        RnxTy::Tuple(items) => items.iter().any(|item| ty_uses_named(item, names)),
        RnxTy::ImplTrait { traits, target, .. } => traits.iter().flat_map(|b| b.args.iter()).any(|arg| ty_uses_named(arg, names)) || ty_uses_named(target, names),
        RnxTy::Callback { inputs, output, .. } => {
            inputs.iter().chain(output.iter().map(|item| &**item)).any(|item| ty_uses_named(item, names))
        }
        _ => false,
    }
}

pub(crate) fn collect_named_args(ty: &RnxTy, out: &mut BTreeMap<String, BTreeSet<Vec<RnxTy>>>) {
    match ty {
        RnxTy::Named { path, args } => {
            if !args.is_empty() {
                let name = path.last().cloned().unwrap_or_default();
                out.entry(name).or_default().insert(args.clone());
            }
            for arg in args {
                collect_named_args(arg, out);
            }
        }
        RnxTy::Slice(inner) | RnxTy::Vec(inner) | RnxTy::Option(inner) | RnxTy::Future(inner) | RnxTy::Iterator(inner)
        | RnxTy::Ref { inner, .. } | RnxTy::Ptr { inner, .. } => collect_named_args(inner, out),
        RnxTy::Array(inner, _) => collect_named_args(inner, out),
        RnxTy::Result(ok, err) => { collect_named_args(ok, out); collect_named_args(err, out); },
        RnxTy::Tuple(items) => for item in items { collect_named_args(item, out); },
        RnxTy::ImplTrait { traits, target, .. } => { for arg in traits.iter().flat_map(|b| b.args.iter()) { collect_named_args(arg, out); } collect_named_args(target, out); },
        _ => {}
    }
}

pub fn augment_std_structs(module: &str, items: &[RustItem], structs: &mut BTreeMap<String, StructInfo>) {
    let mut use_args: BTreeMap<String, BTreeSet<Vec<RnxTy>>> = BTreeMap::new();
    for item in items {
        let Some(sig) = &item.typed_signature else { continue };
        for (_, ty) in &sig.params {
            collect_named_args(ty, &mut use_args);
        }
        if let Some(ty) = &sig.result {
            collect_named_args(ty, &mut use_args);
        }
        for ty in item.callback_params.values() {
            collect_named_args(ty, &mut use_args);
        }
        if let Some(TypeShape::Enum { variants, .. }) = &item.shape {
            for (_, fields) in variants {
                for ty in fields {
                    collect_named_args(ty, &mut use_args);
                }
            }
        }
    }
    let Some(args_set) = use_args.get("RangeInclusive") else { return };
    for args in args_set {
        let Some(arg) = args.first() else { continue };
        let Some((rust_ty, slot, rnx_ty)) = rust_scalar(arg) else { continue };
        let name = format!("RangeInclusive{}", type_suffix(arg));
        if structs.contains_key(&name) {
            continue;
        }
        let field = |field_name: &str| StructField {
            name: field_name.to_string(), rnx_type: rnx_ty.to_string(), slot,
            kind: StructFieldKind::Scalar { rust_ty: rust_ty.to_string() },
        };
        structs.insert(name.clone(), StructInfo {
            rnx_name: safe_rnx_name(&name),
            rust_path: format!("std::ops::RangeInclusive<{rust_ty}>"),
            module_path: vec![module.to_string()],
            fields: vec![field("start"), field("end")],
            convert: Some(StructConversion {
                to_rust: "std::ops::RangeInclusive::new({start}, {end})".to_string(),
                from_rust: vec!["({value}).start()".to_string(), "({value}).end()".to_string()],
            }),
            bitflags: None,
            doc: String::new(),
            generic_args: Vec::new(),
        });
    }
}

const PARTIAL_ENUMS: &[&str] = &[
    "winit::event::Event",
    "winit::event::WindowEvent",
    "winit::error::OsError",
];

fn partial_enum(rust_path: &str) -> bool {
    PARTIAL_ENUMS.iter().any(|suffix| rust_path.ends_with(suffix))
}

pub fn collect_enums(module: &str, items: &[RustItem]) -> BTreeMap<String, EnumInfo> {
    collect_enums_with_struct_names(module, items, &BTreeSet::new())
}

pub fn collect_enums_with_struct_names(
    module: &str,
    items: &[RustItem],
    extra_struct_names: &BTreeSet<String>,
) -> BTreeMap<String, EnumInfo> {
    collect_enums_with_class_paths(module, items, extra_struct_names, &BTreeSet::new())
}

/// Collects enums while qualifying any enum whose Rust path is also emitted
/// as an opaque class in this module. The qualification happens here, before
/// any declaration, annotation, fallback, or decoder is generated, so every
/// emission site derives the same name from `EnumInfo.rnx_name`.
fn collect_enums_with_class_paths(
    module: &str,
    items: &[RustItem],
    extra_struct_names: &BTreeSet<String>,
    class_paths: &BTreeSet<String>,
) -> BTreeMap<String, EnumInfo> {
    let bitflags_structs: BTreeMap<String, StructInfo> = collect_bitflags_map(module, items)
        .into_iter()
        .map(|(name, info)| (name.clone(), StructInfo {
            rnx_name: safe_rnx_name(&name),
            rust_path: info.rust_path.clone(),
            module_path: Vec::new(),
            fields: Vec::new(),
            convert: None,
            bitflags: Some(info),
            doc: String::new(),
            generic_args: Vec::new(),
        }))
        .collect();
    let mut struct_names: BTreeSet<String> = items
        .iter()
        .filter(|item| item.owner.is_none() && matches!(&item.shape, Some(TypeShape::Struct { .. } | TypeShape::BitFlags { .. })))
        .map(|item| item.name.clone())
        .collect();
    struct_names.extend(extra_struct_names.iter().cloned());
    let mut name_counts: BTreeMap<String, usize> = BTreeMap::new();
    let mut seen_ids: BTreeSet<(String, String)> = BTreeSet::new();
    for item in items {
        if !item.reachable || item.rust_def_path.iter().any(|part| part == "platform_impl") {
            continue;
        }
        let Some(TypeShape::Enum { variants, .. }) = &item.shape else { continue };
        let external_crate = crate::rustdep::docs::item_external_crate(item);
        let (_, rust_path) = item_pub_paths(module, item);
        let unlowerable = variants
            .iter()
            .any(|(_, fields)| fields.iter().any(|ty| payload_rnx_type(ty, Some(&bitflags_structs)).is_none()));
        if unlowerable && !partial_enum(&rust_path) {
            continue;
        }
        let identity = if item.item_id.is_empty() { rust_path } else { item.item_id.clone() };
        if seen_ids.insert((item.name.clone(), identity)) {
            *name_counts.entry(item.name.clone()).or_insert(0) += 1;
        }
    }
    let mut out = BTreeMap::new();
    for item in items {
        if !item.reachable || item.rust_def_path.iter().any(|part| part == "platform_impl") {
            continue;
        }
        let Some(TypeShape::Enum { type_params, variants, field_names }) = &item.shape else { continue };
        let external_crate = crate::rustdep::docs::item_external_crate(item);
        let (path_parts, rust_path) = item_pub_paths(module, item);
        let unlowerable = variants
            .iter()
            .any(|(_, fields)| fields.iter().any(|ty| payload_rnx_type(ty, Some(&bitflags_structs)).is_none()));
        if unlowerable && !partial_enum(&rust_path) {
            continue;
        }
        let rnx_name = match item.name.as_str() {
            "FontFamily" => "FontFamilyValue".to_string(),
            "FontStyle" => "FontStyleValue".to_string(),
            "LineHeight" => "LineHeightValue".to_string(),
            _ => safe_rnx_name(&item.name),
        };
        let synthetic = item.path.len() == 1 && item.path[0] == "style" && matches!(
            item.name.as_str(),
            "StyleProperty" | "FontFamily" | "FontFamilyName" | "FontStyle" | "LineHeight" | "GenericFamily"
        );
        let duplicate = (out.contains_key(&item.name) || out.contains_key(&rust_path)) && !synthetic;
        let ambiguous = (name_counts.get(&item.name).copied().unwrap_or(0) > 1
            || struct_names.contains(&item.name)) && !synthetic;
        let qualifier: String = path_parts
            .iter()
            .rev()
            .skip(1)
            .take(2)
            .rev()
            .map(|part| rnx_type_name(part))
            .collect();
        let class_collision = class_paths.contains(&rust_path);
        let qualified_name = if class_collision {
            format!("{rnx_name}Enum")
        } else if (duplicate || ambiguous) && !qualifier.is_empty() {
            format!("{rnx_name}{qualifier}")
        } else {
            rnx_name
        };
        let info = EnumInfo {
            rnx_name: qualified_name,
            rust_path,
            module_path: path_parts.clone(),
            type_params: type_params.clone(),
            variants: variants.clone(),
            field_names: field_names.clone(),
            doc: item.doc.clone(),
            partial: unlowerable
                || synthetic
                || matches!(item.name.as_str(), "FontFamily" | "FontFamilyName" | "FontStyle" | "StyleProperty"),
        };
        if synthetic || (!duplicate && !ambiguous) || class_collision {
            out.insert(item.name.clone(), info.clone());
        }
        if !synthetic {
            let joined = path_parts.join("::");
            out.insert(info.rust_path.clone(), info.clone());
            if joined.contains("::") {
                out.insert(joined.clone(), info.clone());
                out.insert(format!("crate::{joined}"), info.clone());
            }
            if let Some(crate_name) = external_crate {
                let mut def_parts = vec![crate_name.to_string()];
                def_parts.extend(item.rust_def_path.iter().skip(2).cloned());
                if def_parts.last().is_some_and(|last| last != &item.name) {
                    def_parts.push(item.name.clone());
                }
                let def_joined = def_parts.join("::");
                if def_joined.contains("::") {
                    out.entry(def_joined).or_insert_with(|| info.clone());
                }
            } else if !item.rust_def_path.is_empty() {
                let mut def_parts: Vec<String> = std::iter::once(module.to_string())
                    .chain(clean_path(&item.rust_def_path))
                    .collect();
                if def_parts.last().is_some_and(|last| last == &item.name) {
                    def_parts.pop();
                }
                def_parts.push(item.name.clone());
                let def_joined = def_parts.join("::");
                if def_joined.contains("::") {
                    out.entry(def_joined.clone()).or_insert_with(|| info.clone());
                    out.entry(format!("crate::{def_joined}")).or_insert(info);
                }
            }
        }
    }
    out
}

fn enum_for<'a>(ty: &RnxTy, enums: &'a BTreeMap<String, EnumInfo>) -> Option<&'a EnumInfo> {
    if let RnxTy::Named { path, .. } = ty {
        if let Some(text) = rust_ty_text(ty) {
            if let Some(info) = enums.get(&text) {
                return Some(info);
            }
        }
        if path.len() > 1 {
            let clean: Vec<String> = clean_path(path).collect();
            let joined = clean.join("::");
            if let Some(info) = enums.get(&joined) {
                return Some(info);
            }
            let suffix = format!("::{joined}");
            let expected_name = clean.last().cloned().unwrap_or_default();
            let matched: Vec<&EnumInfo> = enums.values().filter(|info| {
                info.rust_path.ends_with(&suffix) || info.module_path.ends_with(&clean)
            }).collect();
            if let Some(first) = matched.first() {
                if matched.iter().all(|item| item.rust_path == first.rust_path) {
                    return matched.iter()
                        .find(|info| info.rnx_name == expected_name)
                        .copied()
                        .or(Some(first));
                }
                return None;
            }
        }
        return path.last().and_then(|name| enums.get(name));
    }
    None
}

fn struct_for<'a>(ty: &RnxTy, structs: &'a BTreeMap<String, StructInfo>) -> Option<&'a StructInfo> {
    if let RnxTy::Named { path, args } = ty {
        if let Some(text) = rust_ty_text(ty) {
            if let Some(info) = structs.get(&text) {
                return Some(info);
            }
            if args.is_empty() {
                let suffix = text.strip_prefix("crate::").unwrap_or(&text);
                let exact: Vec<&StructInfo> = structs
                    .values()
                    .filter(|info| {
                        info.rust_path == text
                            || info.rust_path == suffix
                            || info.rust_path.strip_prefix("crate::") == Some(suffix)
                    })
                    .collect();
                if exact.len() == 1 {
                    return exact.into_iter().next();
                }
            }
        }
        let base = path.last()?;
        return structs.get(&type_key(base, args));
    }
    None
}

pub fn collect_opaques(
    module: &str,
    items: &[RustItem],
    structs: &BTreeMap<String, StructInfo>,
    enums: &BTreeMap<String, EnumInfo>,
    generic_params: &BTreeSet<String>,
    monomorphs: &[Vec<String>],
    main_class: Option<&str>,
    externals: &BTreeMap<String, String>,
) -> (BTreeMap<String, OpaqueInfo>, Vec<UnsupportedItem>) {
    let (opaques, _, unsupported) = collect_opaques_with_lookup(
        module, items, structs, enums, generic_params, monomorphs, main_class, externals, &BTreeSet::new(),
    );
    (opaques, unsupported)
}

fn named_used_by_value(ty: &RnxTy, name: &str, borrowed: bool) -> bool {
    match ty {
        RnxTy::Named { path, .. } => path.last().map(String::as_str) == Some(name) && !borrowed,
        RnxTy::Ref { inner, .. } | RnxTy::Ptr { inner, .. } => named_used_by_value(inner, name, true),
        RnxTy::Option(inner) | RnxTy::Vec(inner) | RnxTy::Slice(inner)
        | RnxTy::Future(inner) | RnxTy::Iterator(inner) | RnxTy::Array(inner, _) => {
            named_used_by_value(inner, name, false)
        }
        RnxTy::Result(ok, err) => named_used_by_value(ok, name, false) || named_used_by_value(err, name, false),
        RnxTy::Tuple(items) => items.iter().any(|item| named_used_by_value(item, name, false)),
        RnxTy::Callback { inputs, output, .. } => inputs.iter().chain(output.iter().map(|item| &**item)).any(|item| named_used_by_value(item, name, false)),
        RnxTy::ImplTrait { traits, target, .. } => traits.iter().flat_map(|b| b.args.iter()).any(|arg| named_used_by_value(arg, name, false)) || named_used_by_value(target, name, false),
        _ => false,
    }
}

fn externals_lookup<'a>(externals: &'a BTreeMap<String, String>, name: &str) -> Option<&'a String> {
    if let Some(path) = externals.get(name) {
        return Some(path);
    }
    let mut matches = externals.iter().filter(|(key, _)| key.len() > name.len() && key.ends_with(name));
    match (matches.next(), matches.next()) {
        (Some((_, path)), None) => Some(path),
        _ => None,
    }
}

fn collect_opaques_with_lookup(
    module: &str,
    items: &[RustItem],
    structs: &BTreeMap<String, StructInfo>,
    enums: &BTreeMap<String, EnumInfo>,
    generic_params: &BTreeSet<String>,
    monomorphs: &[Vec<String>],
    main_class: Option<&str>,
    externals: &BTreeMap<String, String>,
    exempt_names: &BTreeSet<String>,
) -> (BTreeMap<String, OpaqueInfo>, BTreeMap<(String, String), String>, Vec<UnsupportedItem>) {
    let mut out = BTreeMap::new();
    let mut by_id: BTreeMap<(String, String), String> = BTreeMap::new();
    let mut unsupported = Vec::new();
    let canonical_by_name: BTreeMap<String, Vec<String>> = items.iter()
        .filter(|item| item.reachable && item.owner.is_none() && !item.rust_def_path.is_empty())
        .filter(|item| crate::rustdep::docs::item_external_crate(item).is_none())
        .map(|item| (item.name.clone(), item.rust_def_path.clone()))
        .collect();
    let type_alias_names: BTreeSet<String> = items.iter()
        .filter(|item| item.reachable && item.kind == RustItemKind::TypeAlias)
        .map(|item| item.name.clone())
        .collect();
    let trait_names: BTreeSet<String> = items.iter()
        .filter(|item| item.reachable && item.kind == RustItemKind::Trait)
        .map(|item| item.name.clone())
        .collect();
    let is_ext_opaque_candidate = |item: &RustItem| -> bool {
        if crate::rustdep::docs::item_external_crate(item).is_none() {
            return false;
        }
        match &item.shape {
            Some(TypeShape::Struct { all_public: false, .. }) => true,
            Some(TypeShape::Struct { type_params, all_public: true, .. }) => {
                let has_constructor = items.iter().any(|other| {
                    other.owner.as_deref() == Some(item.name.as_str())
                        && (other.name == "new" || other.name == "default")
                });
                has_constructor
                    || (type_params.is_empty()
                        && item.generic_lifetimes == 0
                        && !item.rust_def_path.iter().any(|part| part == "platform_impl")
                        && !structs.contains_key(&item.name)
                        && !enums.contains_key(&item.name))
            }
            _ => false,
        }
    };
    let mut defined_by_id: BTreeMap<String, (String, Vec<String>, Vec<String>, String)> = BTreeMap::new();
    let mut alias_reexports: BTreeMap<String, String> = BTreeMap::new();
    let mut distinct_ids: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    for item in items.iter().filter(|item| {
        item.reachable
            && (crate::rustdep::docs::item_external_crate(item).is_none()
                || is_ext_opaque_candidate(item))
    }) {
        if item.owner.is_none() && item.shape.is_some() {
            let id_key = if !item.item_id.is_empty() {
                item.item_id.clone()
            } else {
                item.rust_def_path.join("::")
            };
            if !id_key.is_empty() {
                distinct_ids.entry(item.name.clone()).or_default().insert(id_key.clone());
            }
            if crate::rustdep::docs::item_external_crate(item).is_none() && !item.item_id.is_empty() {
                defined_by_id.insert(
                    item.item_id.clone(),
                    (item.name.clone(), item.path.clone(), item.rust_def_path.clone(), item.doc.clone()),
                );
                if let Some(last) = item.rust_def_path.last() {
                    if last != &item.name {
                        alias_reexports.insert(last.clone(), item.item_id.clone());
                        distinct_ids.entry(last.clone()).or_default().insert(item.item_id.clone());
                    }
                }
            }
        }
        if let Some(owner) = &item.owner {
            if let Some(owner_id) = &item.owner_id {
                distinct_ids.entry(owner.clone()).or_default().insert(owner_id.clone());
            }
        }
    }
    let ambiguous_names: BTreeSet<String> = distinct_ids
        .into_iter()
        .filter(|(_, ids)| ids.len() > 1)
        .map(|(name, _)| name)
        .collect();
    for (name, rust_path) in externals {
        let rnx_name = safe_rnx_name(&rnx_type_name(name));
        let stem = module.replace("::", "_");
        out.insert(name.clone(), OpaqueInfo {
            rnx_name: rnx_name.clone(),
            rust_path: rust_path.clone(),
            module_path: vec![module.to_string()],
            destroy_symbol: format!("rnx_{stem}_{}_destroy", symbol_stem(std::slice::from_ref(name))),
            destroy_alias: format!("rust{rnx_name}Destroy"),
            doc: String::new(),
            has_default_ctor: false,
            facade_name: rnx_name,
            facade_suffix_override: None,
            variant_index: 0,
            generic_types: Vec::new(),
            type_params: Vec::new(),
            from_config: true,
        });
    }
    let mut generic_defs: BTreeMap<String, (usize, usize, String, Vec<String>, Vec<String>)> = BTreeMap::new();
    let mut generic_defs_by_id: BTreeMap<String, (usize, usize, String, Vec<String>, Vec<String>)> = BTreeMap::new();
    for item in items.iter().filter(|item| {
        item.reachable
            && (crate::rustdep::docs::item_external_crate(item).is_none()
                || matches!(&item.shape, Some(TypeShape::Struct { all_public: false, .. })))
    }) {
        if item.impl_trait.is_some() || item.owner.is_none() && item.shape.is_none() {
            continue;
        }
        let name = item.owner.clone().unwrap_or_else(|| item.name.clone());
        let (types, lifetimes, params) = match &item.shape {
            Some(TypeShape::Struct { type_params, .. }) | Some(TypeShape::Enum { type_params, .. })
            | Some(TypeShape::BitFlags { type_params, .. }) => {
                (type_params.len(), item.generic_lifetimes, type_params.clone())
            }
            None => (item.type_params.len(), item.generic_lifetimes, item.type_params.clone()),
        };
        if types == 0 && lifetimes == 0 {
            continue;
        }
        let entry_path = if let Some(ext_crate) = crate::rustdep::docs::item_external_crate(item) {
            if item.owner.is_none() {
                item_pub_paths(module, item).0
            } else if item.path.first().map(String::as_str) == Some(ext_crate) {
                item.path.clone()
            } else {
                std::iter::once(ext_crate.to_string()).chain(item.path.iter().cloned()).collect()
            }
        } else {
            item.path.clone()
        };
        let entry = (types, lifetimes, item.doc.clone(), entry_path, params);
        generic_defs.entry(name).or_insert_with(|| entry.clone());
        let id = item.owner_id.as_deref().unwrap_or(item.item_id.as_str());
        if !id.is_empty() {
            generic_defs_by_id.entry(id.to_string()).or_insert(entry);
        }
    }
    let is_generic_item = |item: &RustItem| {
        item.impl_trait.is_some()
            || !item.type_params.is_empty()
            || item.generic_lifetimes > 0
            || matches!(&item.shape, Some(TypeShape::Struct { type_params, .. }) if !type_params.is_empty())
            || matches!(&item.shape, Some(TypeShape::Enum { type_params, .. }) if !type_params.is_empty())
    };
    let defined: BTreeSet<String> = items.iter()
        .filter(|item| item.reachable && item.shape.is_some()
            && crate::rustdep::docs::item_external_crate(item).is_none())
        .map(|item| item.name.clone())
        .collect();
    let defined_paths: BTreeMap<String, Vec<String>> = items.iter()
        .filter(|item| item.reachable && item.shape.is_some()
            && crate::rustdep::docs::item_external_crate(item).is_none())
        .map(|item| (item.name.clone(), item.path.clone()))
        .collect();
    let mut names: Vec<(String, Vec<String>, String, String)> = Vec::new();
    for item in items.iter().filter(|item| item.reachable) {
        if is_generic_item(item) {
            let ext_lifetime_opaque = crate::rustdep::docs::item_external_crate(item).is_some()
                && item.type_params.is_empty()
                && matches!(&item.shape, Some(TypeShape::Struct { type_params, all_public: false, .. }) if type_params.is_empty());
            if ext_lifetime_opaque {
                names.push((item.name.clone(), item_pub_paths(module, item).0, item.doc.clone(), item.item_id.clone()));
            }
            continue;
        }
        let handle_only_fields = matches!(&item.shape, Some(TypeShape::Struct { fields, .. })
            if !fields.is_empty() && fields.iter().all(|(_, ty)| matches!(ty, RnxTy::Named { .. })));
        let has_local_constructor = crate::rustdep::docs::item_external_crate(item).is_none()
            && handle_only_fields
            && items.iter().any(|other| {
                other.owner.as_deref() == Some(item.name.as_str())
                    && (other.name == "new" || other.name == "default")
            })
            && !items.iter().any(|other| {
                other.typed_signature.as_ref().is_some_and(|sig| {
                    sig.params.iter().any(|(_, ty)| named_used_by_value(ty, &item.name, false))
                        || sig.result.as_ref().is_some_and(|ty| named_used_by_value(ty, &item.name, false))
                })
            });
        if matches!(&item.shape, Some(TypeShape::Struct { all_public: false, .. }))
            || is_ext_opaque_candidate(item)
            || has_local_constructor
        {
            let path = if crate::rustdep::docs::item_external_crate(item).is_some() {
                item_pub_paths(module, item).0
            } else {
                item.path.clone()
            };
            names.push((item.name.clone(), path, item.doc.clone(), item.item_id.clone()));
        }
    }
    let mut ref_names: Vec<(String, Vec<String>, String)> = Vec::new();
    for item in items.iter().filter(|item| item.reachable) {
        if let Some(owner) = &item.owner {
            names.push((owner.clone(), item.path.clone(), String::new(), item.owner_id.clone().unwrap_or_default()));
        }
        match &item.shape {
            Some(TypeShape::Struct { fields, .. }) => {
                for (_, ty) in fields {
                    collect_named_refs(ty, &mut ref_names);
                }
            }
            Some(TypeShape::Enum { variants, .. }) => {
                for (_, fields) in variants {
                    for ty in fields {
                        collect_named_refs(ty, &mut ref_names);
                    }
                }
            }
            _ => {}
        }
        let Some(sig) = &item.typed_signature else { continue };
        for (_, ty) in &sig.params {
            collect_named_refs(ty, &mut ref_names);
        }
        if let Some(ty) = &sig.result {
            collect_named_refs(ty, &mut ref_names);
        }
    }
    for (name, path, doc) in ref_names {
        let assoc_ty = path.len() >= 2
            && path.get(path.len() - 2).is_some_and(|parent| {
                parent.chars().next().is_some_and(|ch| ch.is_ascii_uppercase())
            });
        if assoc_ty {
            continue;
        }
        let resolved_id = alias_reexports.get(&name).cloned().unwrap_or_default();
        names.push((name, path, doc, resolved_id));
    }
    let alias_paths: BTreeMap<String, Vec<String>> = items.iter().filter_map(|item| {
        item.alias_target.as_ref().map(|target| (item.name.clone(), target.split("::").map(str::to_string).collect()))
    }).collect();
    fn named_args(ty: &RnxTy, out: &mut BTreeMap<String, Vec<Vec<String>>>) {
        match ty {
            RnxTy::Named { path, args } => {
                if path.len() > 1 {
                    let name = path.last().cloned().unwrap_or_default();
                    let rendered: Vec<String> = args.iter().filter_map(rust_ty_text).collect();
                    if rendered.len() == args.len() {
                        let entry = out.entry(name).or_default();
                        if !entry.contains(&rendered) {
                            entry.push(rendered);
                        }
                    }
                }
                for arg in args { named_args(arg, out); }
            }
            RnxTy::Ref { inner, .. } | RnxTy::Ptr { inner, .. } | RnxTy::Option(inner)
            | RnxTy::Vec(inner) | RnxTy::Slice(inner) | RnxTy::Future(inner)
            | RnxTy::Iterator(inner) | RnxTy::Array(inner, _) => named_args(inner, out),
            RnxTy::Result(ok, err) => { named_args(ok, out); named_args(err, out); }
            RnxTy::Tuple(items) => for item in items { named_args(item, out); },
            RnxTy::ImplTrait { traits, target, .. } => { for arg in traits.iter().flat_map(|b| b.args.iter()) { named_args(arg, out); } named_args(target, out); },
            RnxTy::Callback { inputs, output, .. } => {
                for input in inputs { named_args(input, out); }
                if let Some(output) = output { named_args(output, out); }
            }
            _ => {}
        }
    }
    let trait_bound_names: BTreeSet<String> = items.iter()
        .flat_map(|item| item.trait_bounds.keys().cloned())
        .collect();
    let defined_rust_paths: BTreeMap<String, String> = defined_paths.iter().map(|(name, path)| {
        let mut parts: Vec<String> = clean_path(path).collect();
        if parts.first().map(String::as_str) != Some(module) {
            parts.insert(0, module.to_string());
        }
        if parts.last().is_some_and(|last| last == name) {
            parts.pop();
        }
        parts.push(name.clone());
        (name.clone(), format!("crate::{}", parts.join("::")))
    }).collect();
    fn is_valid_seed_ty(
        ty: &RnxTy,
        def_params: &[String],
        generic_params: &BTreeSet<String>,
        structs: &BTreeMap<String, StructInfo>,
        enums: &BTreeMap<String, EnumInfo>,
    ) -> bool {
        match ty {
            RnxTy::Unit | RnxTy::Bool | RnxTy::I8 | RnxTy::I16 | RnxTy::I32 | RnxTy::I64
            | RnxTy::Isize | RnxTy::U8 | RnxTy::U16 | RnxTy::U32 | RnxTy::U64 | RnxTy::Usize
            | RnxTy::Char | RnxTy::F32 | RnxTy::F64 | RnxTy::Str => true,
            RnxTy::Option(inner) | RnxTy::Vec(inner) | RnxTy::Array(inner, _) => {
                is_valid_seed_ty(inner, def_params, generic_params, structs, enums)
            }
            RnxTy::Tuple(items) => {
                items.iter().all(|item| is_valid_seed_ty(item, def_params, generic_params, structs, enums))
            }
            RnxTy::Named { path, args } => {
                let short = path.last().map(String::as_str).unwrap_or("");
                if short.is_empty()
                    || def_params.iter().any(|p| p == short)
                    || generic_params.contains(short)
                    || (short.len() == 1 && short.chars().all(|c| c.is_ascii_uppercase()))
                {
                    return false;
                }
                if !args.iter().all(|arg| is_valid_seed_ty(arg, def_params, generic_params, structs, enums)) {
                    return false;
                }
                path.first().is_some_and(|first| matches!(first.as_str(), "std" | "core" | "alloc" | "crate"))
                    || struct_for(ty, structs).is_some()
                    || enum_for(ty, enums).is_some()
            }
            _ => false,
        }
    }
    let mut external_args: BTreeMap<String, Vec<Vec<String>>> = BTreeMap::new();
    let mut entry_names: BTreeSet<String> = items.iter().filter_map(|item| item.owner.clone()).collect();
    for item in items {
        if let Some(sig) = &item.typed_signature {
            let types = sig.params.iter().map(|(_, ty)| ty).chain(sig.result.iter());
            for ty in types {
                named_args(ty, &mut external_args);
                let mut refs = Vec::new();
                collect_named_refs(ty, &mut refs);
                for (name, _, _) in refs {
                    entry_names.insert(name);
                }
            }
        }
    }
    loop {
        let mut progress = false;
        for item in items.iter().filter(|item| item.reachable) {
            let Some(owner) = &item.owner else { continue };
            let Some(sig) = &item.typed_signature else { continue };
            if !item.fn_type_params.is_empty() || item.type_params.is_empty() {
                continue;
            }
            let Some(owner_sets) = external_args.get(owner).cloned() else { continue };
            for args in owner_sets {
                if args.len() != item.type_params.len() {
                    continue;
                }
                let concrete = args.iter().all(|arg| {
                    !arg.starts_with('\'')
                        && parse_substitute_ty(arg).is_some_and(|parsed| {
                            is_valid_seed_ty(&parsed, &item.type_params, generic_params, structs, enums)
                        })
                });
                if !concrete {
                    continue;
                }
                let mut probe_args: BTreeMap<String, Vec<Vec<String>>> = BTreeMap::new();
                for (_, ty) in &sig.params {
                    let mut cloned = ty.clone();
                    substitute(&mut cloned, &item.type_params, &args);
                    named_args(&cloned, &mut probe_args);
                }
                if let Some(res) = &sig.result {
                    let mut cloned = res.clone();
                    substitute(&mut cloned, &item.type_params, &args);
                    named_args(&cloned, &mut probe_args);
                }
                for (target, sets) in probe_args {
                    let entry = external_args.entry(target).or_default();
                    for set in sets {
                        if !entry.contains(&set) {
                            entry.push(set);
                            progress = true;
                        }
                    }
                }
            }
        }
        if !progress {
            break;
        }
    }
    let external_type_names: BTreeSet<String> = items.iter()
        .filter(|item| crate::rustdep::docs::item_external_crate(item).is_some()
            && !is_ext_opaque_candidate(item))
        .map(|item| item.name.clone())
        .collect();
    let merged_ext_opaques: BTreeSet<String> = items.iter()
        .filter(|item| is_ext_opaque_candidate(item))
        .map(|item| item.name.clone())
        .collect();
    let is_media = MEDIA_MODULES.with(|modules| modules.borrow().contains(module));
    let state_model = if is_media {
        crate::rustdep::media_state::MediaStateModel::from_items(items)
    } else {
        crate::rustdep::media_state::MediaStateModel::default()
    };
    let owner_names: BTreeSet<String> = items.iter().filter_map(|item| item.owner.clone()).collect();
    let by_value_names: BTreeSet<String> = items
        .iter()
        .filter(|item| item.reachable)
        .flat_map(|item| {
            let mut used: Vec<String> = Vec::new();
            if let Some(sig) = &item.typed_signature {
                for ty in sig.params.iter().map(|(_, ty)| ty).chain(sig.result.iter()) {
                    for candidate in entry_names.iter() {
                        if named_used_by_value(ty, candidate, false) {
                            used.push(candidate.clone());
                        }
                    }
                }
            }
            used
        })
        .collect();
    let mut impl_trait_exempt: BTreeSet<String> = BTreeSet::new();
    for item in items {
        if let Some(sig) = &item.typed_signature {
            for (_, ty) in &sig.params {
                collect_impl_trait_names(ty, &mut impl_trait_exempt);
            }
            if let Some(result) = &sig.result {
                collect_impl_trait_names(result, &mut impl_trait_exempt);
            }
        }
    }
    let well_known_wrappers: BTreeSet<String> = ["Box", "Arc", "Rc", "Vec", "Option", "Result"].iter().map(|name| name.to_string()).collect();
    for (name, path, doc, item_id) in names {
        let has_any_shape = items.iter().any(|item| item.name == name && item.shape.is_some());
        let has_shared_shape = structs.values().any(|info| info.rnx_name.starts_with(&name)) || enums.values().any(|info| info.rnx_name.starts_with(&name));
        let exempt = well_known_wrappers.contains(&name)
            || externals.contains_key(&name)
            || exempt_names.contains(&name)
            || impl_trait_exempt.contains(&name)
            || trait_names.contains(&name)
            || trait_bound_names.contains(&name);
        let loud_drop = |unsupported: &mut Vec<UnsupportedItem>, reason: &str| {
            if exempt || has_any_shape || has_shared_shape {
                return;
            }
            if owner_names.contains(&name) || by_value_names.contains(&name) {
                unsupported.push(UnsupportedItem {
                    module_path: vec![module.to_string()],
                    name: name.clone(),
                    reason: reason.to_string(),
                });
            }
        };
        let loud_drop_forced = |unsupported: &mut Vec<UnsupportedItem>, reason: &str| {
            if exempt {
                return;
            }
            if owner_names.contains(&name) || by_value_names.contains(&name) {
                unsupported.push(UnsupportedItem {
                    module_path: vec![module.to_string()],
                    name: name.clone(),
                    reason: reason.to_string(),
                });
            }
        };
        if state_model.get(&name) == Some(crate::rustdep::media_state::MediaBinding::QueueState) {
            unsupported.push(UnsupportedItem {
                module_path: vec![module.to_string()],
                name: name.clone(),
                reason: "stateful Rust type needs an explicit handle model".to_string(),
            });
            continue;
        }
        if external_type_names.contains(&name) {
            loud_drop(&mut unsupported, "external type is not an opaque candidate and has no generated class");
            continue;
        }
        let by_id_entry = if !item_id.is_empty() { defined_by_id.get(&item_id) } else { None };
        let path = if let Some((_, def_p, _, _)) = by_id_entry {
            if !def_p.is_empty() { def_p.clone() } else { path }
        } else if !ambiguous_names.contains(&name) {
            alias_paths.get(&name).cloned().or_else(|| defined_paths.get(&name).cloned()).unwrap_or(path)
        } else {
            path
        };
        let external = by_id_entry.is_none() && !defined.contains(&name);
        let shape_def_path = if let Some((_, _, def_rp, _)) = by_id_entry {
            def_rp.clone()
        } else {
            items.iter()
                .find(|item| item.reachable && item.name == name && item.shape.is_some()
                    && crate::rustdep::docs::item_external_crate(item).is_none()
                    && !item.rust_def_path.iter().any(|part| part == "platform_impl"))
                .or_else(|| items.iter().find(|item| item.reachable && item.name == name && item.shape.is_some()))
                .map(|item| item.rust_def_path.clone())
                .unwrap_or_default()
        };
        if !external && shape_def_path.iter().any(|part| part == "platform_impl") {
            continue;
        }
        let bitflags_iter = external
            && matches!(name.as_str(), "Iter" | "IterNames")
            && path.first().map(String::as_str) == Some("bitflags")
            && path.get(1).map(String::as_str) == Some("iter");
        let public_std_path = external
            && path.first().is_some_and(|first| matches!(first.as_str(), "core" | "std" | "alloc"));
        if public_std_path && matches!(name.as_str(), "Arc" | "Weak" | "Rc" | "Box" | "Cell" | "RefCell" | "Mutex" | "RwLock" | "Vec" | "Option" | "Result") {
            continue;
        }
        // External rustdoc paths are definition paths. Only crate-root re-exports
        // are known to be public here; deeper modules are frequently private.
        // std/core/alloc paths are public by definition and stay nameable.
        if external && path.iter().any(|part| part == "platform_impl") {
            continue;
        }
        if external && !merged_ext_opaques.contains(&name) && externals_lookup(externals, &name).is_none() && path.len() > 2 && !bitflags_iter && !public_std_path {
            loud_drop(&mut unsupported, "external type has a deep definition path and cannot be named as an opaque class");
            continue;
        }
        if external && !merged_ext_opaques.contains(&name) && externals_lookup(externals, &name).is_none() && !public_std_path && !bitflags_iter && path.len() < 2 && !entry_names.contains(&name) {
            loud_drop(&mut unsupported, "external type has no public re-export path and cannot be named as an opaque class");
            continue;
        }
        if generic_params.contains(&name) {
            continue;
        }
        if !trait_bound_names.contains(&name)
            && name.len() == 1 && name.chars().all(|c| c.is_ascii_uppercase())
        {
            unsupported.push(UnsupportedItem {
                module_path: vec![module.to_string()],
                name: name.clone(),
                reason: format!("opaque type cannot be named in generated Rust: unbound generic parameter `{name}`"),
            });
            continue;
        }
        let matches_struct_or_enum = if !ambiguous_names.contains(&name) {
            structs.contains_key(&name) || enums.contains_key(&name)
        } else {
            let clean_joined = clean_path(&path).collect::<Vec<_>>().join("::");
            let matches_path = |rust_path: &str, mpath: &[String]| {
                (!clean_joined.is_empty() && (rust_path.ends_with(&format!("::{clean_joined}")) || mpath.ends_with(path.as_slice())))
                    || (clean_joined.is_empty() && mpath.last().map(String::as_str) == Some(name.as_str()))
            };
            structs.values().any(|info| matches_path(&info.rust_path, &info.module_path))
                || enums.values().any(|info| matches_path(&info.rust_path, &info.module_path))
        };
        if name == "String" || name == "Result" || name == "Option" || name == "Self"
            || trait_bound_names.contains(&name)
            || primitive_ty(&name).is_some()
            || (matches_struct_or_enum && externals_lookup(externals, &name).is_none())
            || (!public_std_path && path.first().is_some_and(|first| matches!(first.as_str(), "core" | "std" | "alloc" | "crate")))
            || (public_std_path && std_predefined_name(&name))
        {
            continue;
        }
        let (type_count, lifetimes, def_doc, def_path, def_params) = (!item_id.is_empty())
            .then(|| generic_defs_by_id.get(&item_id).cloned())
            .flatten()
            .or_else(|| generic_defs.get(&name).cloned())
            .unwrap_or((0, 0, String::new(), Vec::new(), Vec::new()));
        let path = if def_path.is_empty() { path } else { def_path };
        let public_std = path.first().is_some_and(|first| matches!(first.as_str(), "std" | "core" | "alloc" | "crate"));
        let mut local_canonical = false;
        let path = if !ambiguous_names.contains(&name) && path.len() <= 2 && !public_std {
            match canonical_by_name.get(&name) {
                Some(canonical) if !canonical.is_empty() => {
                    local_canonical = true;
                    canonical.clone()
                }
                _ => path,
            }
        } else {
            path
        };
        if external
            && !merged_ext_opaques.contains(&name)
            && !local_canonical
            && !public_std_path
            && !bitflags_iter
            && path.len() < 2
            && shape_def_path.is_empty()
            && !items.iter().any(|item| item.reachable && item.owner.as_deref() == Some(name.as_str()))
        {
            loud_drop(&mut unsupported, "external type has no shape definition or owner items and cannot be named as an opaque class");
            continue;
        }
        let doc = if doc.is_empty() { def_doc } else { doc };
        let mut variants: Vec<(String, Vec<String>)> = if type_count == 0 {
            vec![(String::new(), Vec::new())]
        } else {
            monomorphs
                .iter()
                .filter(|types| types.len() == type_count)
                .map(|types| {
                    let suffix = types.iter().map(|ty| suffix_for_rust_type(ty)).collect::<String>();
                    (suffix, types.clone())
                })
                .collect()
        };
        if variants.is_empty() && type_count > 0 {
            if let Some(sets) = external_args.get(&name) {
                for args in sets {
                    if args.len() != type_count {
                        continue;
                    }
                    let concrete = args.iter().all(|arg| {
                        !arg.starts_with('\'')
                            && parse_substitute_ty(arg).is_some_and(|parsed| {
                                is_valid_seed_ty(&parsed, &def_params, generic_params, structs, enums)
                            })
                    });
                    if !concrete {
                        continue;
                    }
                    let suffix = args.iter().map(|ty| suffix_for_rust_type(ty)).collect::<String>();
                    let entry = (suffix, args.clone());
                    if !variants.contains(&entry) {
                        variants.push(entry);
                    }
                }
            }
        }
        if variants.is_empty() && type_count > 0 {
            let is_owner = items.iter().any(|item| item.owner.as_deref() == Some(name.as_str()));
            let has_value_shape = items.iter().any(|item| {
                item.name == name
                    && matches!(&item.shape, Some(TypeShape::Struct { all_public: true, .. }) | Some(TypeShape::Enum { .. }))
            });
            if !is_owner && !has_value_shape && !structs.contains_key(&name) && !enums.contains_key(&name) {
                loud_drop_forced(
                    &mut unsupported,
                    &format!("generic opaque type has no monomorph binding for its {type_count} type parameter(s)"),
                );
            }
            continue;
        }
        let mut variants: Vec<(String, Vec<String>)> = variants;
        variants.dedup_by(|left, right| {
            left.0 == right.0
                && left.1.iter().map(|arg| arg.rsplit("::").next().unwrap_or(arg)).collect::<Vec<_>>()
                    == right.1.iter().map(|arg| arg.rsplit("::").next().unwrap_or(arg)).collect::<Vec<_>>()
        });
        let variants: Vec<(String, Vec<String>)> = if variants.len() == 1 {
            variants.into_iter().map(|(_, types)| (String::new(), types)).collect()
        } else {
            variants
        };
        let facade_name = safe_rnx_name(&rnx_type_name(&name));
        for (variant_index, (suffix, types)) in variants.into_iter().enumerate() {
            let mut generics_options: Vec<Vec<String>> = Vec::new();
            if external {
                if let Some(sets) = external_args.get(&name) {
                    for args in sets {
                        let mut generics = vec!["'static".to_string(); lifetimes];
                        generics.extend(args.iter().cloned());
                        generics_options.push(generics);
                    }
                }
            }
            if generics_options.is_empty() {
                let mut generics = vec!["'static".to_string(); lifetimes];
                generics.extend(types.iter().cloned());
                generics_options.push(generics);
            }
            for generics in generics_options {
            let unbound = generics.iter().find_map(|arg| {
                if arg.starts_with('\'') && arg != "'static" {
                    return Some(format!("unbound lifetime `{arg}`"));
                }
                if generic_params.contains(arg)
                    || def_params.contains(arg)
                    || (arg.len() == 1 && arg.chars().all(|c| c.is_ascii_uppercase()))
                {
                    return Some(format!("unbound generic parameter `{arg}`"));
                }
                None
            });
            let reason = if !trait_bound_names.contains(&name)
                && (generic_params.contains(&name)
                    || (name.len() == 1 && name.chars().all(|c| c.is_ascii_uppercase())))
            {
                Some(format!("unbound generic parameter `{name}`"))
            } else if let Some(reason) = unbound {
                Some(reason)
            } else if trait_names.contains(&name) {
                Some(format!("trait `{name}` cannot be named as a boxable opaque value"))
            } else if type_alias_names.contains(&name) {
                if alias_paths.contains_key(&name) { None } else { Some(format!("type alias `{name}` has no boxable opaque value")) }
            } else {
                None
            };
            if let Some(reason) = reason {
                unsupported.push(UnsupportedItem {
                    module_path: vec![module.to_string()],
                    name: name.clone(),
                    reason: format!("opaque type cannot be named in generated Rust: {reason}"),
                });
                continue;
            }
            let class_suffix = if bitflags_iter {
                generics.iter().map(|ty| suffix_for_rust_type(ty)).collect::<String>()
            } else {
                suffix.clone()
            };
            let qualified_generics: Vec<String> = if bitflags_iter {
                generics.iter().map(|arg| {
                    let short = arg.rsplit("::").next().unwrap_or(arg);
                    let named = RnxTy::Named {
                        path: arg.split("::").map(str::to_string).collect(),
                        args: Vec::new(),
                    };
                    defined_rust_paths.get(short).cloned()
                        .or_else(|| structs.get(short).map(|info| info.rust_path.clone()))
                        .or_else(|| enum_for(&named, &enums).map(|info| info.rust_path.clone()))
                        .unwrap_or_else(|| arg.clone())
                }).collect()
            } else {
                generics.clone()
            };
            let generic_text = if qualified_generics.is_empty() {
                String::new()
            } else {
                format!("<{}>", qualified_generics.join(", "))
            };
            let local_reexport = external && local_canonical;
            let aliased_reexport = !external && by_id_entry.is_some()
                && shape_def_path.last().is_some_and(|last| last != &name);
            let path_ends_with_alias = !external
                && !path.is_empty()
                && path.last().is_some_and(|last| {
                    last != &name && last.chars().next().is_some_and(|ch| ch.is_ascii_uppercase())
                });
            if path_ends_with_alias && by_id_entry.is_none() && shape_def_path.last() != Some(&name) {
                continue;
            }
            let use_shape_for_misattributed = path_ends_with_alias
                && by_id_entry.is_none()
                && shape_def_path.last() == Some(&name);
            let mut clean_parts: Vec<String> = if aliased_reexport || use_shape_for_misattributed {
                std::iter::once(module.to_string()).chain(clean_path(&shape_def_path)).collect()
            } else if local_reexport {
                std::iter::once(module.to_string()).chain(clean_path(&path)).collect()
            } else if external {
                clean_path(&path).collect()
            } else if !path.is_empty() {
                std::iter::once(module.to_string()).chain(clean_path(&path)).collect()
            } else if !shape_def_path.is_empty() {
                let root = module.split("::").next().unwrap_or(module).to_string();
                std::iter::once(root).chain(shape_def_path.iter().cloned()).collect()
            } else {
                std::iter::once(module.to_string()).collect()
            };
            let public_last = if aliased_reexport || use_shape_for_misattributed {
                clean_parts.last().cloned().unwrap_or_else(|| name.clone())
            } else if path_ends_with_alias {
                clean_parts.last().cloned().unwrap_or_else(|| name.clone())
            } else {
                if clean_parts.last().is_some_and(|last| last == &name) {
                    clean_parts.pop();
                }
                clean_parts.push(name.clone());
                name.clone()
            };
            let stem = symbol_stem(&clean_parts);
            let mut rust_parts = clean_parts.clone();
            if let Some(last) = rust_parts.last_mut() {
                *last = format!("{public_last}{generic_text}");
            }
            let key = if ambiguous_names.contains(&name) {
                format!("{}{}", clean_parts.join("::"), suffix)
            } else if external {
                let arg_suffix: String = generics.iter().map(|ty| suffix_for_rust_type(ty)).collect();
                format!("{name}{arg_suffix}")
            } else {
                format!("{name}{suffix}")
            };
            if !item_id.is_empty() {
                by_id.entry((item_id.clone(), suffix.clone())).or_insert_with(|| key.clone());
            }
            if out.contains_key(&key) {
                continue;
            }
            let base_rnx_name = safe_rnx_name(&format!("{}{}", rnx_type_name(&public_last), class_suffix));
            let qualifier: String = clean_parts
                .iter()
                .rev()
                .skip(1)
                .take(2)
                .rev()
                .map(|part| rnx_type_name(part))
                .collect();
            let rnx_name = if ambiguous_names.contains(&name) {
                format!("{base_rnx_name}{qualifier}")
            } else {
                base_rnx_name
            };
            let info_facade = if ambiguous_names.contains(&name) && type_count == 0 {
                rnx_name.clone()
            } else {
                facade_name.clone()
            };
            let destroy_alias = if ambiguous_names.contains(&name) {
                format!("rust{rnx_name}Destroy")
            } else {
                format!("rust{}{class_suffix}Destroy", rnx_type_name(&public_last))
            };
            out.insert(key, OpaqueInfo {
                rnx_name,
                rust_path: if generic_text.is_empty() && let Some(defining) = defining_external_rust_path(&shape_def_path, module, path.len()) {
                    defining
                } else if external && let Some(external_path) = externals_lookup(externals, &name) {
                    let external_path = external_path.clone();
                    let external_path = &external_path;
                    format!("{external_path}{generic_text}")
                } else if local_reexport {
                    format!("crate::{}", rust_parts.join("::"))
                } else if external && rust_parts.len() == 1 {
                    let defining = items.iter()
                        .find(|def| def.name == name && def.shape.is_some())
                        .and_then(|def| crate::rustdep::docs::item_external_crate(def))
                        .unwrap_or(module);
                    format!("{}::{}", defining, rust_parts.join("::"))
                } else if external {
                    if name == "Error" && rust_parts.first().map(String::as_str) == Some("core") {
                        "std::io::Error".to_string()
                    } else {
                        rust_parts.join("::")
                    }
                } else {
                    format!("crate::{}", rust_parts.join("::"))
                },
                module_path: clean_parts,
                destroy_symbol: format!("rnx_{stem}{class_suffix}_destroy"),
                destroy_alias,
                doc: doc.clone(),
                has_default_ctor: false,
                facade_name: info_facade,
                facade_suffix_override: if bitflags_iter && !class_suffix.is_empty() {
                    Some(class_suffix.clone())
                } else {
                    None
                },
                variant_index,
                generic_types: if bitflags_iter { generics.clone() } else { types.clone() },
                type_params: def_params.clone(),
                from_config: false,
            });
            }
        }
    }
    if let Some(main) = main_class {
        for item in items {
            let Some(owner) = &item.owner else { continue };
            if owner != main || item.name != "new" || item.owner_args.is_empty() { continue; }
            let suffix = owner_arg_suffix(&item.owner_args);
            if suffix.is_empty() { continue; }
            let rnx_name = safe_rnx_name(&format!("{}{}", rnx_type_name(owner), suffix));
            if out.contains_key(&rnx_name) { continue; }
            let mut parts: Vec<String> = defined_paths.get(owner).cloned().unwrap_or_else(|| vec![module.to_string(), owner.clone()]);
            if parts.first().map(String::as_str) != Some(module) {
                parts.insert(0, module.to_string());
            }
            if parts.last().is_some_and(|last| last == owner) {
                parts.pop();
            }
            parts.push(owner.clone());
            let stem = symbol_stem(&parts);
            out.insert(rnx_name.clone(), OpaqueInfo {
                rnx_name: rnx_name.clone(),
                rust_path: format!("crate::{}<{}>", parts.join("::"), item.owner_args.join(", ")),
                module_path: parts,
                destroy_symbol: format!("rnx_{stem}_{suffix}_destroy"),
                destroy_alias: format!("rust{rnx_name}Destroy"),
                doc: String::new(),
                has_default_ctor: false,
                facade_name: rnx_name.clone(),
                facade_suffix_override: None,
                variant_index: 0,
                generic_types: Vec::new(),
                type_params: Vec::new(),
                from_config: false,
            });
            break;
        }
    }
    unsupported.sort_by(|a, b| {
        a.module_path.cmp(&b.module_path)
            .then(a.name.cmp(&b.name))
            .then(a.reason.cmp(&b.reason))
    });
    unsupported.dedup();
    (out, by_id, unsupported)
}

fn collect_named_refs(ty: &RnxTy, out: &mut Vec<(String, Vec<String>, String)>) {
    match ty {
        RnxTy::Named { path, .. } => out.push((path.last().cloned().unwrap_or_default(), path.clone(), String::new())),
        RnxTy::Ref { inner, .. } | RnxTy::Ptr { inner, .. } | RnxTy::Option(inner) | RnxTy::Vec(inner) | RnxTy::Slice(inner) | RnxTy::Future(inner) | RnxTy::Iterator(inner) => {
            collect_named_refs(inner, out)
        }
        RnxTy::Result(ok, err) => {
            collect_named_refs(ok, out);
            collect_named_refs(err, out);
        }
        RnxTy::Tuple(items) => for item in items { collect_named_refs(item, out); },
        RnxTy::ImplTrait { traits, target, .. } => { for arg in traits.iter().flat_map(|b| b.args.iter()) { collect_named_refs(arg, out); } collect_named_refs(target, out); },
        RnxTy::Callback { inputs, output, .. } => {
            for ty in inputs { collect_named_refs(ty, out); }
            if let Some(ty) = output { collect_named_refs(ty, out); }
        }
        _ => {}
    }
}

fn std_predefined_name(name: &str) -> bool {
    matches!(name,
        "Instant" | "Duration" | "SystemTime" | "NonNullCVoid"
        | "PathBuf" | "Path" | "OsString" | "OsStr" | "Wrapping" | "Cow" | "RangeInclusive")
        || name.starts_with("NonZero")
}

fn external_opaque_path(name: &str, path: &[String]) -> bool {
    let std_path = path.first().is_some_and(|first| matches!(first.as_str(), "core" | "std" | "alloc"));
    let bitflags_iter = matches!(name, "Iter" | "IterNames")
        && path.first().map(String::as_str) == Some("bitflags")
        && path.get(1).map(String::as_str) == Some("iter");
    path.len() <= 2 || bitflags_iter || std_path
}

fn external_opaque_names(items: &[RustItem]) -> BTreeSet<String> {
    let mut names: Vec<(String, Vec<String>, String)> = Vec::new();
    for item in items {
        if let Some(sig) = &item.typed_signature {
            for (_, ty) in &sig.params {
                collect_named_refs(ty, &mut names);
            }
            if let Some(ty) = &sig.result {
                collect_named_refs(ty, &mut names);
            }
        }
        match &item.shape {
            Some(TypeShape::Struct { fields, .. }) => {
                for (_, ty) in fields {
                    collect_named_refs(ty, &mut names);
                }
            }
            Some(TypeShape::Enum { variants, .. }) => {
                for (_, fields) in variants {
                    for ty in fields {
                        collect_named_refs(ty, &mut names);
                    }
                }
            }
            _ => {}
        }
    }
    names.into_iter()
        .filter(|(name, path, _)| {
            let std_path = path.first().is_some_and(|first| matches!(first.as_str(), "core" | "std" | "alloc"));
            external_opaque_path(name, path) && !(std_path && std_predefined_name(name))
        })
        .filter(|(name, _, _)| !matches!(name.as_str(), "String" | "Result" | "Option" | "Self"))
        .filter(|(name, _, _)| primitive_ty(name).is_none())
        .map(|(name, _, _)| name)
        .collect()
}

fn bitflags_accessor_fns(
    module: &str,
    structs: &BTreeMap<String, StructInfo>,
    enums: &BTreeMap<String, EnumInfo>,
    opaques: &BTreeMap<String, OpaqueInfo>,
) -> Vec<BridgeFn> {
    let mut out = Vec::new();
    let mut emitted_structs = BTreeSet::new();
    for info in structs.values() {
        if !emitted_structs.insert(info.rnx_name.clone()) {
            continue;
        }
        let Some(bitflags) = &info.bitflags else { continue };
        if enums.contains_key(&info.rnx_name) || opaques.contains_key(&info.rnx_name) {
            continue;
        }
        for accessor in &bitflags.accessors {
            let symbol = &accessor.symbol;
            let alias = &accessor.alias;
            out.push(BridgeFn {
                symbol: symbol.clone(),
                rnx_name: accessor.name.clone(),
                module_path: vec![module.to_string()],
                owner: Some(info.rnx_name.clone()),
                doc: String::new(),
                bridge_code: format!(
                    "#[no_mangle]\npub unsafe extern \"C\" fn {symbol}() -> i64 {{\n    {}::{}.bits() as i64\n}}\n\n",
                    bitflags.rust_path, accessor.rust_name
                ),
                import_line: format!("    fn {symbol}(): Int as {alias}"),
                wrapper_body: String::new(),
                keep_symbols: vec![accessor.rust_name.clone()],
                buffer_types: Vec::new(),
                needs_plain_fn: false,
                needs_async_shim: false,
                is_static: true,
                facade_params: Vec::new(),
                facade_type_params: BTreeMap::new(),
                facade_result_type_param: None,
                facade_result_type: "Int".to_string(),
                native_alias: alias.clone(),
                native_args: Vec::new(),
                prelude_lines: Vec::new(),
                tuple_result: None,
                is_async_promise: false,
            });
        }
    }
    out
}

fn variant_type_known(name: &str, known: &BTreeSet<String>, type_params: &[String]) -> bool {
    let base = name.trim_end_matches('?').trim();
    let base = base.split('<').next().unwrap_or(base).trim();
    if let Some(inner) = base.strip_prefix('(').and_then(|rest| rest.strip_suffix(')')) {
        return inner.split(',').all(|part| variant_type_known(part, known, type_params));
    }
    if let Some(parts) = base.strip_prefix("Tuple_") {
        return parts.split('_').all(|part| known.contains(part) || type_params.iter().any(|param| param == part));
    }
    known.contains(base) || type_params.iter().any(|param| param == base)
}

pub fn type_declarations(
    structs: &BTreeMap<String, StructInfo>,
    enums: &BTreeMap<String, EnumInfo>,
    opaques: &BTreeMap<String, OpaqueInfo>,
) -> String {
    type_declarations_with_known(structs, enums, opaques, &BTreeSet::new())
}

pub fn type_declarations_with_known(
    structs: &BTreeMap<String, StructInfo>,
    enums: &BTreeMap<String, EnumInfo>,
    opaques: &BTreeMap<String, OpaqueInfo>,
    extra_known: &BTreeSet<String>,
) -> String {
    let builtins = ["Int", "Float", "Bool", "String", "Result", "Option", "UInt8View", "UInt16View", "UInt32View", "UInt64View", "Float32View", "Float64View"];
    let mut known: BTreeSet<String> = structs.values().map(|i| i.rnx_name.clone())
        .chain(enums.values().map(|i| i.rnx_name.clone()))
        .chain(opaques.values().map(|i| i.rnx_name.clone()))
        .chain(builtins.iter().map(|s| s.to_string()))
        .chain(extra_known.iter().cloned())
        .collect();
    let mut out = String::from("// Generated by rnx from rustdoc JSON. Do not edit.\npub enum Option<T> {\n    None,\n    Some(T),\n}\n\n");
    let mut emitted_structs = BTreeSet::new();
    for info in structs.values() {
        if !emitted_structs.insert(info.rnx_name.clone()) {
            continue;
        }
        if let Some(bitflags) = &info.bitflags {
            if enums.contains_key(&info.rnx_name) || opaques.contains_key(&info.rnx_name) {
                continue;
            }
            if !info.doc.is_empty() { out.push_str(&docs_to_rnx(&info.doc)); }
            out.push_str(&format!("pub struct {} {{\n", info.rnx_name));
            for accessor in &bitflags.accessors {
                out.push_str(&format!(
                    "    static fn {}(): Int {{\n        let result = 0\n        unsafe {{ result = {}() }}\n        return result\n    }}\n",
                    accessor.name, accessor.alias
                ));
            }
            out.push_str("}\n\n");
            continue;
        }
        if !info.doc.is_empty() { out.push_str(&docs_to_rnx(&info.doc)); }
        out.push_str(&format!("pub struct {} {{\n", info.rnx_name));
        for field in &info.fields {
            out.push_str(&format!("    let {}: {}\n", rnx_ident(&field.name), field.rnx_type));
        }
        out.push_str("}\n\n");
    }
    let mut tuple_structs: BTreeMap<String, Vec<String>> = BTreeMap::new();
    let mut collect_tuple = |ty: &str| {
        for token in ty.split(|c: char| !c.is_ascii_alphanumeric() && c != '_') {
            let Some(types) = token.strip_prefix("Tuple_") else { continue };
            let fields: Vec<String> = types.split('_').filter(|part| !part.is_empty()).map(str::to_string).collect();
            if fields.len() >= 2 && fields.iter().all(|name| name.chars().all(|c| c.is_ascii_alphanumeric())) {
                tuple_structs.entry(token.to_string()).or_insert(fields);
            }
        }
    };
    for info in structs.values() {
        for field in &info.fields {
            collect_tuple(&field.rnx_type);
        }
    }
    for info in enums.values() {
        for (_, fields) in &info.variants {
            for field in fields {
                if let Some(ty) = payload_rnx_type(field, Some(structs)) {
                    collect_tuple(&ty);
                    collect_tuple(&tuple_type_name(ty.trim_end_matches('?')));
                }
            }
        }
    }
    known.extend(tuple_structs.keys().cloned());
    for (name, fields) in tuple_structs {
        out.push_str(&format!("pub struct {name} {{\n"));
        for (index, ty) in fields.iter().enumerate() {
            out.push_str(&format!("    let field{index}: {ty}\n"));
        }
        out.push_str("}\n\n");
    }
    let mut enum_groups: BTreeMap<String, Vec<&EnumInfo>> = BTreeMap::new();
    for info in enums.values() {
        enum_groups.entry(info.rnx_name.clone()).or_default().push(info);
    }
    for (rnx_name, group) in enum_groups {
        let info = group[0];
        let mut variants: Vec<String> = Vec::new();
        let mut seen: BTreeMap<String, usize> = BTreeMap::new();
        for info in &group {
            for (variant, fields) in &info.variants {
                if seen.get(variant).is_some_and(|arity| *arity != fields.len()) {
                    continue;
                }
                if seen.insert(variant.clone(), fields.len()).is_some() {
                    continue;
                }
                if fields.is_empty() {
                    variants.push(format!("    {variant},"));
                    continue;
                }
                let mut names = Vec::new();
                let mut lowerable = true;
                for field in fields {
                    if ty_uses_named(field, &info.type_params)
                        && let Some(name) = generic_variant_field_type(field, structs, &info.type_params, &known)
                    {
                        names.push(name);
                        continue;
                    }
                    let Some(layout) = payload_layout(field, enums, structs, opaques, &BTreeSet::new(), 0) else {
                        lowerable = false;
                        break;
                    };
                    names.push(layout.rnx_type);
                }
                if !lowerable {
                    continue;
                }
                if !names.iter().all(|name| variant_type_known(name, &known, &info.type_params)) {
                    continue;
                }
                variants.push(format!("    {variant}({}),", names.join(", ")));
            }
        }
        if variants.is_empty() {
            continue;
        }
        if !info.doc.is_empty() { out.push_str(&docs_to_rnx(&info.doc)); }
        let generics = if info.type_params.is_empty() {
            String::new()
        } else {
            format!("<{}>", info.type_params.join(", "))
        };
        out.push_str(&format!("pub enum {}{} {{\n", rnx_name, generics));
        for variant in variants {
            out.push_str(&variant);
            out.push('\n');
        }
        out.push_str("}\n\n");
    }
    out
}

pub fn missing_handle_declarations(
    structs: &BTreeMap<String, StructInfo>,
    enums: &BTreeMap<String, EnumInfo>,
    opaques: &BTreeMap<String, OpaqueInfo>,
    fns: &[BridgeFn],
) -> String {
    const BUILTINS: [&str; 16] = [
        "Int", "Float", "Bool", "String", "Char", "Void", "Null", "Any", "Array", "Map", "Set",
        "Result", "Option", "ByteBuffer", "UInt8View", "UInt16View",
    ];
    let mut known: BTreeSet<String> = BUILTINS.iter().map(|name| name.to_string()).collect();
    known.extend(["UInt32View", "UInt64View", "Float32View", "Float64View"].iter().map(|name| name.to_string()));
    known.extend(structs.values().map(|info| info.rnx_name.clone()));
    known.extend(enums.values().map(|info| info.rnx_name.clone()));
    known.extend(opaques.values().map(|info| info.rnx_name.clone()));
    known.extend(opaques.values().map(|info| info.facade_name.clone()));
    known.extend(opaques.values().filter_map(|info| specialized_class_name(&info.rnx_name, opaques)));
    let mut referenced: BTreeSet<String> = BTreeSet::new();
    let mut collect = |ty: &str| {
        for token in ty.split(|c: char| !c.is_ascii_alphanumeric() && c != '_') {
            if token.chars().next().is_some_and(|c| c.is_ascii_uppercase())
                && token.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
            {
                referenced.insert(token.to_string());
            }
        }
    };
    for info in structs.values() {
        for field in &info.fields {
            collect(&field.rnx_type);
        }
    }
    for function in fns {
        for (_, ty, _) in &function.facade_params {
            collect(ty);
        }
        collect(&function.facade_result_type);
    }
    let _ = enums;
    let mut out = String::new();
    for name in referenced.difference(&known) {
        if name.starts_with("Tuple_") {
            continue;
        }
        out.push_str(&format!(
            "export class {name} {{\n    let handle: Int;\n    init(handle: Int) {{ this.handle = handle }}\n    static fn wrap(handle: Int): {name} {{ return new {name}(handle) }}\n}}\n\n"
        ));
    }
    out
}

pub fn tuple_result_declarations(fns: &[BridgeFn]) -> String {
    let mut named: BTreeMap<String, &TupleResultInfo> = BTreeMap::new();
    for function in fns {
        if let Some(info) = &function.tuple_result {
            named.entry(info.name.clone()).or_insert(info);
        }
    }
    let mut out = String::new();
    for (name, info) in named {
        out.push_str(&format!("pub struct {name} {{\n"));
        for (field, ty) in &info.fields {
            out.push_str(&format!("    let {field}: {ty}\n"));
        }
        out.push_str("}\n\n");
    }
    out
}

fn facade_is_target(rust_type: &str) -> String {
    match primitive_ty(rust_type) {
        Some(RnxTy::Bool) => "Bool".to_string(),
        Some(RnxTy::F32) | Some(RnxTy::F64) => "Float".to_string(),
        Some(RnxTy::Str) => "String".to_string(),
        Some(_) => "Int".to_string(),
        None => {
            let base = rust_type.split('<').next().unwrap_or(rust_type);
            rnx_type_name(base.rsplit("::").next().unwrap_or(base))
        }
    }
}

struct FacadeDefaults<'a> {
    enums: &'a BTreeMap<String, EnumInfo>,
    structs: &'a BTreeMap<String, StructInfo>,
    opaques: &'a BTreeMap<String, OpaqueInfo>,
}

fn facade_zero_primitive(rnx_type: &str) -> &'static str {
    match rnx_type {
        "Float" => "0.0",
        "Bool" => "false",
        "String" => "\"\"",
        t if t.ends_with('?') => "null",
        _ => "0",
    }
}

fn facade_ctor_default(ctx: &FacadeDefaults<'_>, rnx_type: &str) -> Option<String> {
    let ty = rnx_type.trim();
    if ty.ends_with('?') {
        return Some("null".to_string());
    }
    match ty {
        "Float" => return Some("0.0".to_string()),
        "Bool" => return Some("false".to_string()),
        "String" => return Some("\"\"".to_string()),
        "Int" => return Some("0".to_string()),
        _ => {}
    }
    if ty.starts_with("fn(") {
        return Some("0".to_string());
    }
    if ty.contains('<') || ty.contains('[') || ty.contains('|') || ty.contains('.') {
        return None;
    }
    if ctx.opaques.contains_key(ty)
        || ctx.opaques.values().any(|info| info.facade_name == ty || info.rnx_name == ty)
    {
        return None;
    }
    if let Some(info) = ctx.enums.get(ty) {
        let unit = info.variants.iter()
            .find(|(variant, fields)| fields.is_empty() && variant != "None")
            .or_else(|| info.variants.iter().find(|(_, fields)| fields.is_empty()))?;
        return Some(format!("{ty}.{}", unit.0));
    }
    if let Some(info) = ctx.structs.get(ty) {
        if info.bitflags.is_some() {
            return None;
        }
        let fields = info.fields.iter()
            .map(|field| facade_ctor_default(ctx, &field.rnx_type))
            .collect::<Option<Vec<_>>>()?;
        return Some(format!("{ty}({})", fields.join(", ")));
    }
    None
}

fn facade_zero(ctx: &FacadeDefaults<'_>, rnx_type: &str) -> String {
    facade_ctor_default(ctx, rnx_type)
        .unwrap_or_else(|| facade_zero_primitive(rnx_type).to_string())
}

pub fn facade_type_suffix(rust_type: &str) -> Option<String> {
    specialization_type_name(rust_type)
}

pub fn facade_suffix(info: &OpaqueInfo) -> Option<String> {
    if let Some(suffix) = &info.facade_suffix_override {
        return (!suffix.is_empty()).then(|| suffix.clone());
    }
    let mut out = String::new();
    for rust_type in &info.generic_types {
        out.push_str(&facade_type_suffix(rust_type)?);
    }
    (!out.is_empty()).then_some(out)
}

fn specialized_class_name(rnx_name: &str, opaques: &BTreeMap<String, OpaqueInfo>) -> Option<String> {
    let info = opaques.get(rnx_name)?;
    if info.facade_name == info.rnx_name || info.generic_types.is_empty() {
        return None;
    }
    if opaques.values().filter(|other| other.facade_name == info.facade_name).count() < 2 {
        return None;
    }
    let suffix = facade_suffix(info)?;
    Some(format!("{}{}", info.facade_name, suffix))
}

fn resolved_opaque_class_name(name: &str, opaques: &BTreeMap<String, OpaqueInfo>) -> String {
    let resolved = if let Some(class) = specialized_class_name(name, opaques) {
        class
    } else {
        let info = opaques.get(name)
            .or_else(|| opaques.values().find(|info| info.rnx_name == name))
            .or_else(|| opaques.values().find(|info| info.facade_name == name));
        match info {
            Some(info) if info.facade_name != info.rnx_name => {
                let variants = opaques.values().filter(|other| other.facade_name == info.facade_name).count();
                if variants > 1 { info.facade_name.clone() } else { info.rnx_name.clone() }
            }
            Some(info) => info.rnx_name.clone(),
            None => name.to_string(),
        }
    };
    resolved
}

fn noop_callback_expr(param: &str) -> String {
    let Some((args_text, rest)) = param.strip_prefix("fn(").and_then(|text| text.split_once(')')) else {
        return "((__rnx_noop: Int): Void => { })".to_string();
    };
    let count = if args_text.trim().is_empty() { 0 } else { args_text.split(',').count() };
    let args = (0..count).map(|index| format!("__rnx_noop{index}: Int")).collect::<Vec<_>>().join(", ");
    let ret = rest.strip_prefix(':').map(str::trim).unwrap_or("Void");
    let zero = match ret {
        "Void" => "".to_string(),
        "Int" => " return 0".to_string(),
        "Float" | "Double" => " return 0.0".to_string(),
        "Bool" => " return false".to_string(),
        "String" => " return \"\"".to_string(),
        _ if ret.ends_with('?') => " return null".to_string(),
        _ => " return null".to_string(),
    };
    format!("(({args}): {ret} => {{{zero} }})")
}

fn opaque_wrap_expr(name: &str, slot: &str, opaques: &BTreeMap<String, OpaqueInfo>) -> String {
    opaque_wrap_expr_for_rust(name, slot, opaques, None)
}

fn opaque_wrap_expr_for_rust(
    name: &str,
    slot: &str,
    opaques: &BTreeMap<String, OpaqueInfo>,
    rust_path: Option<&str>,
) -> String {
    let name = name.trim_end_matches('?');
    if matches!(name, "Int" | "Float" | "Bool" | "String" | "Char") {
        return slot.to_string();
    }
    if let Some(class) = specialized_class_name(name, opaques) {
        return format!("{class}.wrap({slot})");
    }
    let info = opaques.get(name)
        .or_else(|| opaques.values().find(|info| info.rnx_name == name))
        .or_else(|| opaques.values().find(|info| info.facade_name == name));
    match info {
        Some(info) => {
            let variants: Vec<&OpaqueInfo> = opaques.values()
                .filter(|other| other.facade_name == info.facade_name)
                .collect();
            if variants.len() > 1 {
                let chosen = rust_path
                    .and_then(|path| variants.iter().find(|other| other.rust_path == path).copied())
                    .or_else(|| variants.iter().find(|other| other.rnx_name == info.facade_name).copied())
                    .or_else(|| variants.iter().min_by_key(|other| other.variant_index).copied())
                    .unwrap_or(info);
                format!("{}.wrap({}, {})", info.facade_name, slot, chosen.variant_index)
            } else {
                format!("{}.wrap({})", info.rnx_name, slot)
            }
        }
        None => format!("{name}({slot})"),
    }
}

fn type_param_index(ty: &RnxTy, type_params: &[String]) -> Option<usize> {
    let RnxTy::Named { path, args } = ty else { return None };
    if path.len() != 1 || !args.is_empty() {
        return None;
    }
    type_params.iter().position(|name| name == &path[0])
}

fn facade_type(ty: &str, variant: &OpaqueInfo, tparams: &[String], index: Option<usize>) -> String {
    if let Some(index) = index {
        if let Some(rust_type) = variant.generic_types.get(index) {
            if ty == facade_is_target(rust_type) {
                return tparams.get(index).cloned().unwrap_or_else(|| ty.to_string());
            }
        }
    }
    ty.to_string()
}

fn out_slots_prelude(f: &BridgeFn) -> Option<String> {
    if !f.native_args.iter().any(|arg| arg == "out_slots.handle") {
        return None;
    }
    f.wrapper_body.lines()
        .find(|line| line.trim_start().starts_with("let out_slots = "))
        .map(|line| line.trim().to_string())
}

fn facade_native_call(f: &BridgeFn, variant: &OpaqueInfo, tparams: &[String]) -> String {
    let casts: BTreeMap<String, String> = f
        .facade_params
        .iter()
        .filter(|(name, ty, arg)| {
            name == arg
                && f.facade_type_params.get(name).is_some()
                && facade_type(ty, variant, tparams, f.facade_type_params.get(name).copied()) != *ty
        })
        .map(|(name, ty, _)| (name.clone(), ty.clone()))
        .collect();
    let args = f
        .native_args
        .iter()
        .map(|arg| match casts.get(arg) {
            Some(ty) => format!("{arg} as {ty}"),
            None => arg.clone(),
        })
        .collect::<Vec<_>>();
    format!("{}({})", f.native_alias, args.join(", "))
}

fn facade_tag_check(f: &BridgeFn, variant: &OpaqueInfo) -> String {
    f.facade_params
        .iter()
        .filter(|(name, _, _)| f.facade_type_params.contains_key(name))
        .map(|(name, _, _)| {
            let rust_type = f
                .facade_type_params
                .get(name)
                .and_then(|index| variant.generic_types.get(*index))
                .map(String::as_str)
                .unwrap_or("");
            format!("{name} is {}", facade_is_target(rust_type))
        })
        .collect::<Vec<_>>()
        .join(" && ")
}

fn dispatch_chain(branches: &[(String, String)]) -> String {
    let mut out = String::new();
    for (index, (condition, block)) in branches.iter().enumerate() {
        if index == 0 {
            out.push_str(&format!("if {condition} {block}"));
        } else {
            out.push_str(&format!(" else if {condition} {block}"));
        }
    }
    out
}

fn signature_params(line: &str) -> String {
    let Some(start) = line.find('(') else { return String::new() };
    let mut depth = 0usize;
    for (offset, ch) in line[start..].char_indices() {
        match ch {
            '(' => depth += 1,
            ')' => {
                depth -= 1;
                if depth == 0 {
                    return line[start + 1..start + offset].trim().to_string();
                }
            }
            _ => {}
        }
    }
    String::new()
}

fn split_params(params: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut depth = 0usize;
    let mut start = 0usize;
    for (offset, ch) in params.char_indices() {
        match ch {
            '(' | '<' | '[' => depth += 1,
            ')' | '>' | ']' if depth > 0 => depth -= 1,
            ',' if depth == 0 => {
                out.push(params[start..offset].trim().to_string());
                start = offset + 1;
            }
            _ => {}
        }
    }
    if !params[start..].trim().is_empty() {
        out.push(params[start..].trim().to_string());
    }
    out
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConstructorParamKind {
    Scalar,
    String,
    Opaque,
    MutBytes,
    BoxedTraitObject,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConstructorParam {
    pub name: String,
    pub rust_type: String,
    pub rnx_type: String,
    pub slot: Slot,
    pub kind: ConstructorParamKind,
    pub trait_path: Option<String>,
}

thread_local! {
    static TYPE_IDENTITIES: std::cell::RefCell<BTreeMap<String, (String, String)>> =
        std::cell::RefCell::new(BTreeMap::new());
}

pub fn set_type_identities(identities: BTreeMap<String, (String, String)>) {
    TYPE_IDENTITIES.with(|cell| *cell.borrow_mut() = identities);
}

pub fn type_identities_snapshot() -> BTreeMap<String, (String, String)> {
    TYPE_IDENTITIES.with(|cell| cell.borrow().clone())
}

fn type_identity(name: &str) -> Option<(String, String)> {
    TYPE_IDENTITIES.with(|cell| cell.borrow().get(name).cloned())
}

fn is_rust_path(text: &str) -> bool {
    !text.is_empty()
        && text.split("::").all(|segment| {
            !segment.is_empty()
                && (segment.as_bytes()[0].is_ascii_alphabetic() || segment.as_bytes()[0] == b'_')
                && segment.bytes().all(|byte| byte.is_ascii_alphanumeric() || byte == b'_')
        })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConstructorResult {
    Value,
    Optional,
    Result,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConstructorSignature {
    pub params: Vec<ConstructorParam>,
    pub result: ConstructorResult,
    pub template: Option<String>,
}

pub fn parse_constructor_signature(text: &str) -> Result<ConstructorSignature, String> {
    let (text, template) = match text.split_once('=') {
        Some((signature, template)) => (signature.trim(), Some(template.trim().to_string())),
        None => (text.trim(), None),
    };
    let signature = text;
    let Some(rest) = signature.strip_prefix("fn(") else {
        return Err("must be a signature of the form `fn(...) -> Self`".to_string());
    };
    let Some((params_text, tail)) = rest.split_once(')') else {
        return Err("missing `)` in constructor signature".to_string());
    };
    let Some(result) = tail.trim_start().strip_prefix("->") else {
        return Err("constructor signature must return `Self`".to_string());
    };
    let result = result.trim();
    let result = match result {
        "Self" => ConstructorResult::Value,
        "Option<Self>" => ConstructorResult::Optional,
        "Result<Self>" => ConstructorResult::Result,
        _ => return Err(format!("constructor must return `Self`, `Option<Self>`, or `Result<Self>`, got `{result}`")),
    };
    let mut params: Vec<ConstructorParam> = Vec::new();
    for entry in split_params(params_text) {
        let Some((name, ty)) = entry.split_once(':') else {
            return Err(format!("parameter `{entry}` must be `name: type`"));
        };
        let name = name.trim();
        let ty = ty.trim();
        if name.is_empty()
            || !name.as_bytes()[0].is_ascii_alphabetic() && name.as_bytes()[0] != b'_'
            || !name.bytes().all(|byte| byte.is_ascii_alphanumeric() || byte == b'_')
        {
            return Err(format!("parameter name `{name}` is not a Rust identifier"));
        }
        let boxed_trait = match ty.split_once(" as Box<dyn ") {
            Some((concrete, rest)) => {
                let concrete = concrete.trim();
                match rest.strip_suffix('>').map(str::trim) {
                    Some(inner) if is_rust_path(concrete) => {
                        let mut non_auto = 0usize;
                        let mut parts: Vec<String> = Vec::new();
                        let mut valid = true;
                        for segment in inner.split('+') {
                            let segment = segment.trim();
                            if let Some(lifetime) = segment.strip_prefix('\'') {
                                if lifetime == "static" || (lifetime.chars().next().is_some_and(|ch| ch.is_ascii_alphabetic() || ch == '_') && lifetime.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')) {
                                    parts.push(segment.to_string());
                                } else {
                                    valid = false;
                                }
                            } else if is_rust_path(segment) {
                                let short = segment.rsplit("::").next().unwrap_or(segment);
                                if !matches!(short, "Send" | "Sync" | "Unpin" | "RefUnwindSafe" | "UnwindSafe" | "WasmNotSend" | "WasmNotSendSync" | "MaybeSend" | "MaybeSync") {
                                    non_auto += 1;
                                }
                                parts.push(segment.to_string());
                            } else {
                                valid = false;
                            }
                        }
                        if valid && non_auto > 1 {
                            return Err(format!("trait object dyn {inner}: only one non-auto trait is allowed (E0225)"));
                        }
                        (valid && non_auto >= 1).then(|| (concrete.to_string(), parts.join(" + ")))
                    }
                    _ => None,
                }
            }
            None => None,
        };
        let (rust_type, rnx_type, slot, kind, trait_path): (String, String, Slot, ConstructorParamKind, Option<String>) = if let Some((concrete, trait_name)) = boxed_trait {
            let last = concrete.rsplit("::").next().unwrap_or(&concrete);
            let rnx_type = type_identity(last)
                .map(|(canonical, _)| canonical)
                .unwrap_or_else(|| rnx_type_name(last));
            (concrete, rnx_type, Slot::Int, ConstructorParamKind::BoxedTraitObject, Some(trait_name))
        } else {
            match ty {
                "f64" => ("f64".into(), "Float".into(), Slot::Float, ConstructorParamKind::Scalar, None),
                "i64" => ("i64".into(), "Int".into(), Slot::Int, ConstructorParamKind::Scalar, None),
                "u64" => ("u64".into(), "Int".into(), Slot::Int, ConstructorParamKind::Scalar, None),
                "u8" => ("u8".into(), "Int".into(), Slot::Int, ConstructorParamKind::Scalar, None),
                "u16" => ("u16".into(), "Int".into(), Slot::Int, ConstructorParamKind::Scalar, None),
                "usize" => ("usize".into(), "Int".into(), Slot::Int, ConstructorParamKind::Scalar, None),
                "bool" => ("bool".into(), "Bool".into(), Slot::Int, ConstructorParamKind::Scalar, None),
                "str" => ("str".into(), "String".into(), Slot::Int, ConstructorParamKind::String, None),
                "String" => ("String".into(), "String".into(), Slot::Int, ConstructorParamKind::String, None),
                "&mut [u8]" => ("&mut [u8]".into(), "UInt8View".into(), Slot::Int, ConstructorParamKind::MutBytes, None),
                "&[u8]" => {
                    return Err("immutable byte slices are not supported in constructors; use `&mut [u8]`".to_string());
                }
                _ if is_simple_rust_type(ty) && primitive_ty(ty).is_none() => (ty.to_string(), rnx_type_name(ty), Slot::Int, ConstructorParamKind::Opaque, None),
                _ => {
                    return Err(format!(
                        "unsupported parameter type `{ty}` (expected f64, i64, u64, u8, u16, usize, bool, str, String, an opaque type name, `Concrete as Box<dyn Trait + Send>`, or &mut [u8] for constructors)"
                    ));
                }
            }
        };
        if params.iter().any(|param| param.name == name) {
            return Err(format!("duplicate parameter name `{name}`"));
        }
        params.push(ConstructorParam {
            name: name.to_string(),
            rust_type: rust_type.to_string(),
            rnx_type: rnx_type.to_string(),
            slot,
            kind,
            trait_path,
        });
    }
    Ok(ConstructorSignature { params, result, template })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MethodParamKind {
    Scalar,
    Opaque,
    MutOpaque,
    RefOpaque,
    MutRefOpaque,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MethodParam {
    pub name: String,
    pub rust_type: String,
    pub rnx_type: String,
    pub slot: Slot,
    pub kind: MethodParamKind,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MethodReceiver {
    None,
    Immutable,
    Mutable,
    Owned,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MethodResult {
    Void,
    Status,
    Scalar { rust_type: &'static str, rnx_type: &'static str, slot: Slot },
    Opaque { type_name: String },
    Optional { type_name: String, is_result: bool },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MethodSignature {
    pub receiver: MethodReceiver,
    pub params: Vec<MethodParam>,
    pub result: MethodResult,
    pub call_override: Option<String>,
}

fn is_simple_rust_type(name: &str) -> bool {
    let Some(first) = name.as_bytes().first() else { return false };
    (first.is_ascii_alphabetic() || *first == b'_')
        && name.bytes().all(|byte| byte.is_ascii_alphanumeric() || byte == b'_')
}

pub fn parse_method_signature(text: &str) -> Result<MethodSignature, String> {
    let (text, call_override) = match text.split_once('=') {
        Some((signature, path)) => (signature.trim(), Some(path.trim().to_string())),
        None => (text.trim(), None),
    };
    let signature = text;
    let Some(rest) = signature.strip_prefix("fn(") else {
        return Err("must be a signature of the form `fn(&self, ...) -> Type`".to_string());
    };
    let Some((params_text, tail)) = rest.split_once(')') else {
        return Err("missing `)` in method signature".to_string());
    };
    let tail = tail.trim();
    let result = if tail.is_empty() {
        MethodResult::Void
    } else if let Some(name) = tail.strip_prefix("->") {
        let name = name.trim();
        if name == "Void" {
            MethodResult::Void
        } else if name == "Status" {
            MethodResult::Status
        } else if let Some(inner) = name.strip_prefix("Option<").and_then(|rest| rest.strip_suffix('>')) {
            if inner == "Self" || !is_simple_rust_type(inner) {
                return Err(format!("unsupported optional result type `{name}`"));
            }
            MethodResult::Optional { type_name: inner.to_string(), is_result: false }
        } else if let Some(rest) = name.strip_prefix("Result<") {
            let Some((inner, _error)) = rest.split_once(',')
                .map(|(ok, err)| (ok.trim(), err.trim_end_matches('>').trim()))
                .or_else(|| rest.strip_suffix('>').map(|ok| (ok.trim(), "")))
            else {
                return Err(format!("unsupported result type `{name}`"));
            };
            if inner != "Self" && !is_simple_rust_type(inner) {
                return Err(format!("unsupported result type `{name}`"));
            }
            MethodResult::Optional {
                type_name: if inner == "Self" { "Self".to_string() } else { inner.to_string() },
                is_result: true,
            }
        } else if matches!(name, "f64" | "i64" | "u8" | "u16" | "u32" | "usize" | "bool" | "str") {
            let (rust_type, rnx_type, slot) = match name {
                "f64" => ("f64", "Float", Slot::Float),
                "bool" => ("bool", "Bool", Slot::Int),
                "str" => ("str", "String", Slot::Int),
                "i64" => ("i64", "Int", Slot::Int),
                "u8" => ("u8", "Int", Slot::Int),
                "u16" => ("u16", "Int", Slot::Int),
                "u32" => ("u32", "Int", Slot::Int),
                _ => ("usize", "Int", Slot::Int),
            };
            MethodResult::Scalar { rust_type, rnx_type, slot }
        } else if !is_simple_rust_type(name) {
            return Err(format!(
                "unsupported result type `{name}` (expected `Void`, a scalar, `Self`, or a declared opaque type name)"
            ));
        } else {
            MethodResult::Opaque { type_name: name.to_string() }
        }
    } else {
        return Err("method signature must end with `)` or `-> <opaque type>`".to_string());
    };
    let entries = split_params(params_text);
    let mut params = Vec::new();
    let mut receiver = MethodReceiver::None;
    for (index, entry) in entries.iter().enumerate() {
        let entry = entry.trim();
        if index == 0 {
            if entry == "&self" {
                receiver = MethodReceiver::Immutable;
                continue;
            }
            if entry == "&mut self" {
                receiver = MethodReceiver::Mutable;
                continue;
            }
            if entry == "self" {
                receiver = MethodReceiver::Owned;
                continue;
            }
            if entry.starts_with("self:") {
                return Err("by-value receivers must be written as `self`".to_string());
            }
        }
        if entry == "&self" || entry == "&mut self" || entry == "self" {
            return Err("a method receiver must be the first parameter".to_string());
        }
        let Some((name, ty)) = entry.split_once(':') else {
            return Err(format!("parameter `{entry}` must be `name: type`"));
        };
        let by_ref_mut = name.trim().starts_with("mut ");
        let name = name.trim().trim_start_matches("mut ");
        let ty = ty.trim();
        if !is_simple_rust_type(name) || name == "self" {
            return Err(format!("parameter name `{name}` is not a Rust identifier"));
        }
        let (kind, rust_type, rnx_type, slot): (MethodParamKind, String, String, Slot) = match ty {
            "f64" => (MethodParamKind::Scalar, "f64".to_string(), "Float".to_string(), Slot::Float),
            "i64" => (MethodParamKind::Scalar, "i64".to_string(), "Int".to_string(), Slot::Int),
            "u8" => (MethodParamKind::Scalar, "u8".to_string(), "Int".to_string(), Slot::Int),
            "u16" => (MethodParamKind::Scalar, "u16".to_string(), "Int".to_string(), Slot::Int),
            "u32" => (MethodParamKind::Scalar, "u32".to_string(), "Int".to_string(), Slot::Int),
            "usize" => (MethodParamKind::Scalar, "usize".to_string(), "Int".to_string(), Slot::Int),
            "bool" => (MethodParamKind::Scalar, "bool".to_string(), "Bool".to_string(), Slot::Int),
            "str" => (MethodParamKind::Scalar, "str".to_string(), "String".to_string(), Slot::Int),
            "Self" => return Err("use the declared type name instead of `Self` in parameters".to_string()),
            "f32" | "i8" | "i16" | "i32" | "i128" | "isize" | "u64" | "u128" => {
                return Err(format!("unsupported parameter type `{ty}` (expected f64, i64, u8, u16, u32, usize, bool, or a declared opaque type name)"));
            }
            _ if by_ref_mut && is_simple_rust_type(ty) => {
                (MethodParamKind::MutOpaque, ty.to_string(), rnx_type_name(ty), Slot::Int)
            }
            _ if ty.starts_with("&mut ") && is_simple_rust_type(ty.trim_start_matches("&mut ")) => {
                let inner = ty.trim_start_matches("&mut ");
                (MethodParamKind::MutRefOpaque, inner.to_string(), rnx_type_name(inner), Slot::Int)
            }
            _ if ty.starts_with('&') && is_simple_rust_type(ty.trim_start_matches('&')) => {
                let inner = ty.trim_start_matches('&');
                (MethodParamKind::RefOpaque, inner.to_string(), rnx_type_name(inner), Slot::Int)
            }
            _ if is_simple_rust_type(ty) => (MethodParamKind::Opaque, ty.to_string(), rnx_type_name(ty), Slot::Int),
            _ => {
                return Err(format!(
                    "unsupported parameter type `{ty}` (expected f64, i64, u8, u16, u32, usize, bool, or a declared opaque type name)"
                ));
            }
        };
        if params.iter().any(|param: &MethodParam| param.name == name) {
            return Err(format!("duplicate parameter name `{name}`"));
        }
        params.push(MethodParam {
            name: name.to_string(),
            rust_type,
            rnx_type,
            slot,
            kind,
        });
    }
    Ok(MethodSignature { receiver, params, result, call_override })
}

fn retained_buffer_views(info: &OpaqueInfo, fns: &[BridgeFn]) -> Vec<String> {
    let Some(ctor) = fns.iter().find(|f| {
        f.owner.as_deref() == Some(info.rnx_name.as_str())
            && f.is_static
            && f.buffer_types.iter().any(|ty| ty.ends_with("View"))
            && f.wrapper_body.contains(&format!("new {}(result", info.rnx_name))
    }) else {
        return Vec::new();
    };
    let Some(line) = ctor.wrapper_body.lines().find(|line| line.trim_start().starts_with("fn ")) else {
        return Vec::new();
    };
    split_params(&signature_params(line))
        .into_iter()
        .filter_map(|param| param.split_once(':').map(|(_, ty)| ty.trim().trim_end_matches('?').to_string()))
        .filter(|ty| ty.ends_with("View"))
        .collect()
}

fn destroy_alias(info: &OpaqueInfo, fns: &[BridgeFn]) -> String {
    fns.iter()
        .find(|function| function.symbol == info.destroy_symbol)
        .or_else(|| fns.iter().find(|function| function.rnx_name == info.destroy_alias))
        .map(|function| function.native_alias.clone())
        .filter(|alias| !alias.is_empty())
        .unwrap_or_else(|| info.destroy_alias.clone())
}

fn concrete_class_declaration_named(
    class_name: &str,
    info: &OpaqueInfo,
    fns: &[BridgeFn],
    specialization: Option<(&str, &str)>,
    defaults: &FacadeDefaults<'_>,
) -> String {
    let mut body = String::new();
    if !info.doc.is_empty() {
        body.push_str(&docs_to_rnx(&info.doc));
    }
    if let Some((facade, suffix)) = specialization {
        body.push_str(&format!("#[RustSpecialization({facade}, {suffix})]\n"));
    }
    let retained_views = retained_buffer_views(info, fns);
    body.push_str(&format!("export class {class_name} {{\n"));
    body.push_str("    let handle: Int;\n");
    for (index, view) in retained_views.iter().enumerate() {
        body.push_str(&format!("    let __buf{index}: {view}?;\n"));
    }
    let retained_params = retained_views.iter().enumerate()
        .map(|(index, view)| format!("__buf{index}: {view}? = null"))
        .collect::<Vec<_>>()
        .join(", ");
    let retained_assignments = (0..retained_views.len())
        .map(|index| format!("        this.__buf{index} = __buf{index}\n"))
        .collect::<String>();
    let constructor = fns.iter().find(|f| {
        f.owner.as_deref() == Some(info.rnx_name.as_str())
            && f.rnx_name == "create"
            && !f.facade_result_type.ends_with('?')
            && !f.facade_result_type.starts_with("Result<")
            && !f.wrapper_body.contains("out_slots")
    });
    let uses_buffer_init = !retained_views.is_empty();
    let ctor_defaults = constructor.filter(|_| !uses_buffer_init).and_then(|ctor| {
        ctor.wrapper_body.lines()
            .find(|line| line.trim_start().starts_with("fn "))
            .map(signature_params)
            .and_then(|params| {
                split_params(&params).into_iter()
                    .filter(|param| param.contains(':'))
                    .map(|param| {
                        let ty = param.split_once(':').map(|(_, ty)| ty.trim()).unwrap_or("Int");
                        facade_ctor_default(defaults, ty).map(|value| (value, ty.to_string()))
                    })
                    .collect::<Option<Vec<_>>>()
            })
    });
    let callback_ctor = constructor.is_some_and(|ctor| {
        ctor.wrapper_body.lines()
            .find(|line| line.trim_start().starts_with("fn "))
            .map(signature_params)
            .is_some_and(|params| split_params(&params).iter().any(|param| {
                param.split_once(':').is_some_and(|(_, ty)| ty.trim().starts_with("fn("))
            }))
    });
    let promotable = constructor.filter(|_| !uses_buffer_init && ctor_defaults.is_some());
    if let Some(ctor) = promotable {
        let signature_line = ctor.wrapper_body.lines().find(|line| line.trim_start().starts_with("fn ")).unwrap_or("");
        let params = signature_params(signature_line);
        let params = if params == ": Void" || params.is_empty() { String::new() } else { params };
        body.push_str(&format!("    init({params}) {{\n"));
        let mut assign_after_callback = false;
        for line in ctor.wrapper_body.lines() {
            if line == "}" {
                continue;
            }
            let line = line.trim();
            if line.starts_with("static fn ") || line.starts_with("fn ") || line.starts_with("return ")
                || line.starts_with("/**") || line.starts_with('*') || line.starts_with("*/")
            {
                continue;
            }
            if line.starts_with("let result") {
                body.push_str("        let result = 0\n");
            } else if line.starts_with("unsafe {") {
                body.push_str("        ");
                body.push_str(line);
                body.push('\n');
                assign_after_callback = line.contains("=>");
                if !assign_after_callback {
                    body.push_str("        this.handle = result\n");
                }
            } else {
                body.push_str("        ");
                body.push_str(line);
                body.push('\n');
            }
        }
        if assign_after_callback {
            body.push_str("        this.handle = result\n");
        }
        body.push_str("    }\n");
    } else if uses_buffer_init {
        let separator = if retained_params.is_empty() { "" } else { ", " };
        body.push_str(&format!("    init(handle: Int{separator}{retained_params}) {{\n"));
        body.push_str("        this.handle = handle\n");
        body.push_str(&retained_assignments);
        body.push_str("    }\n");
    } else {
        body.push_str("    init(handle: Int) { this.handle = handle }\n");
    }
    body.push_str(&format!("    deinit {{ unsafe {{ {}(this.handle) }} }}\n", destroy_alias(info, fns)));
    if let Some(values) = ctor_defaults {
        if callback_ctor {
            let noops = values.iter()
                .map(|(value, ty)| if ty.starts_with("fn(") { noop_callback_expr(ty) } else { value.clone() })
                .collect::<Vec<_>>();
            body.push_str(&format!(
                "    static fn wrap(handle: Int): {class_name} {{\n        let out = new {class_name}({})\n        let old = out.handle\n        out.handle = handle\n        unsafe {{ {}(old) }}\n        return out\n    }}\n",
                noops.join(", "),
                destroy_alias(info, fns)
            ));
        } else {
            body.push_str(&format!(
                "    static fn wrap(handle: Int): {class_name} {{\n        let out = new {class_name}({})\n        let old = out.handle\n        out.handle = handle\n        unsafe {{ {}(old) }}\n        return out\n    }}\n",
                values.iter().map(|(value, _)| value.as_str()).collect::<Vec<_>>().join(", "),
                destroy_alias(info, fns)
            ));
        }
    } else {
        body.push_str(&format!(
            "    static fn wrap(handle: Int): {class_name} {{ return new {class_name}(handle) }}\n"
        ));
    }
    let mut emitted_methods: BTreeSet<String> = BTreeSet::new();
    for function in fns {
        if function.owner.as_deref() != Some(info.rnx_name.as_str())
            || (function.rnx_name == "create" && promotable.is_some())
        {
            continue;
        }
        if !emitted_methods.insert(function.rnx_name.clone()) {
            continue;
        }
        for line in function.wrapper_body.trim_end().lines() {
            body.push_str("    ");
            if function.is_static && line.trim_start().starts_with("fn ") {
                body.push_str("static ");
            }
            let line = line.trim_start();
            if function.is_static && line == "return this" {
                continue;
            }
            let line = if function.rnx_name == "poll" {
                line.replacen("fn poll(", "fn pollNative(", 1)
            } else {
                line.to_string()
            };
            body.push_str(&line);
            body.push('\n');
        }
    }
    body.push_str("}\n\n");
    body
}

fn concrete_class_declaration(
    info: &OpaqueInfo,
    fns: &[BridgeFn],
    defaults: &FacadeDefaults<'_>,
) -> String {
    concrete_class_declaration_named(&info.rnx_name, info, fns, None, defaults)
}

fn facade_buffer_view(f: &BridgeFn) -> Option<String> {
    if f.facade_result_type != "Int" {
        return None;
    }
    let line = f.wrapper_body.lines().find(|line| line.trim().ends_with("fromHandle(result)"))?;
    let view = line.trim().strip_prefix("return ")?.strip_suffix(".fromHandle(result)")?;
    Some(view.to_string())
}

fn facade_opaque_handle_on_generic(
    f: &BridgeFn,
    variant: &OpaqueInfo,
    tparams: &[String],
) -> bool {
    f.facade_params.iter().any(|(name, ty, _)| {
        let mapped = facade_type(ty, variant, tparams, f.facade_type_params.get(name).copied());
        tparams.iter().any(|param| param == &mapped)
            && f.native_args.iter().any(|arg| arg == &format!("{name}.handle"))
    })
}

fn opaque_for_rust<'a>(opaques: &'a BTreeMap<String, OpaqueInfo>, rust: &str) -> Option<&'a OpaqueInfo> {
    let target = rust.trim_start_matches("crate::");
    opaques
        .values()
        .find(|info| info.rust_path.trim_start_matches("crate::") == target)
}

fn facade_class_declaration(
    facade_name: &str,
    variants: &[&OpaqueInfo],
    fns: &[BridgeFn],
    opaques: &BTreeMap<String, OpaqueInfo>,
    ctx: &FacadeDefaults<'_>,
) -> String {
    let first = variants[0];
    let tparams: Vec<String> = if first.type_params.is_empty() {
        (0..first.generic_types.len()).map(|index| format!("T{index}")).collect()
    } else {
        first.type_params.clone()
    };
    let tparam_text = if tparams.is_empty() {
        String::new()
    } else {
        format!("<{}>", tparams.join(", "))
    };
    let mut body = String::new();
    if !first.doc.is_empty() {
        body.push_str(&docs_to_rnx(&first.doc));
    }
    body.push_str(&format!("export class {facade_name}{tparam_text} {{\n"));
    body.push_str("    let handle: Int;\n");
    body.push_str("    let tag: Int;\n");

    let constructors: Vec<(usize, &BridgeFn)> = variants
        .iter()
        .enumerate()
        .filter_map(|(index, info)| {
            let f = fns.iter()
                .find(|f| f.owner.as_deref() == Some(info.rnx_name.as_str()) && f.rnx_name == "create")?;
            let opaque_param = f.facade_type_params.values().any(|slot| {
                info.generic_types
                    .get(*slot)
                    .is_some_and(|rust| opaque_for_rust(opaques, rust).is_some())
            }) || facade_opaque_handle_on_generic(f, info, &tparams);
            let safe_defaults = f.facade_params.iter().all(|(_, ty, _)| {
                facade_ctor_default(ctx, ty).is_some()
            });
            (!opaque_param && safe_defaults).then_some((index, f))
        })
        .collect();
    if constructors.len() == variants.len() {
        let ctor = constructors[0].1;
        let params = ctor
            .facade_params
            .iter()
            .map(|(name, ty, _)| {
                format!("{}: {}", name, facade_type(ty, first, &tparams, ctor.facade_type_params.get(name).copied()))
            })
            .collect::<Vec<_>>()
            .join(", ");
        body.push_str(&format!("    init({params}) {{\n"));
        body.push_str("        let tag = 0\n");
        for (index, (_, f)) in constructors.iter().enumerate() {
            let check = facade_tag_check(f, variants[index]);
            if !check.is_empty() {
                body.push_str(&format!("        if {check} {{ tag = {index} }}\n"));
            }
        }
        let branches: Vec<(String, String)> = constructors
            .iter()
            .map(|(index, f)| {
                (
                    format!("tag == {index}"),
                    format!("{{ unsafe {{ result = {} }} }}", facade_native_call(f, variants[*index], &tparams)),
                )
            })
            .collect();
        let slots_line = constructors
            .iter()
            .find_map(|(_, f)| out_slots_prelude(f))
            .unwrap_or_else(|| "let out_slots = ByteBuffer.allocate(16)".to_string());
        body.push_str(&format!(
            "        {slots_line}\n        let result = 0\n        {}\n",
            dispatch_chain(&branches)
        ));
        body.push_str("        this.handle = result\n        this.tag = tag\n    }\n");
    } else {
        body.push_str("    init(handle: Int, tag: Int) { this.handle = handle; this.tag = tag }\n");
    }

    let destroy_branches: Vec<(String, String)> = variants
        .iter()
        .enumerate()
        .map(|(index, info)| {
            (
                format!("this.tag == {index}"),
                format!("{{ unsafe {{ {}(this.handle) }} }}", destroy_alias(info, fns)),
            )
        })
        .collect();
    body.push_str(&format!("    deinit {{ {} }}\n", dispatch_chain(&destroy_branches)));

    if constructors.len() == variants.len() {
        let defaults = constructors[0]
            .1
            .facade_params
            .iter()
            .map(|(_, ty, _)| facade_zero(ctx, ty))
            .collect::<Vec<_>>()
            .join(", ");
        body.push_str(&format!(
            "    static fn wrap(handle: Int, tag: Int): {facade_name}{tparam_text} {{\n        let out = new {facade_name}({defaults})\n        let old = out.handle\n        out.handle = handle\n        out.tag = tag\n        unsafe {{ {}(old) }}\n        return out\n    }}\n",
            destroy_alias(variants[0], fns)
        ));
    } else {
        body.push_str(&format!(
            "    static fn wrap(handle: Int, tag: Int): {facade_name}{tparam_text} {{ return new {facade_name}(handle, tag) }}\n"
        ));
    }

    // A class cannot overload methods. Emit a single `create`, from the lead variant,
    // even when colliding variants declare incompatible constructors.
    if let Some(f) = fns.iter().find(|f| {
        rnx_ident(&f.rnx_name) == "create"
            && !f.wrapper_body.is_empty()
            && f.owner.as_deref().is_some_and(|owner| variants.iter().any(|info| info.rnx_name == owner))
    }) {
        let variant_index = variants.iter().position(|info| f.owner.as_deref() == Some(info.rnx_name.as_str())).unwrap_or(0);
        let mut first = true;
        for line in f.wrapper_body.trim_end().lines() {
            body.push_str("    ");
            if first && line.trim_start().starts_with("fn ") {
                body.push_str("static ");
            }
            if line.trim_start().starts_with("return new ") {
                body.push_str(&format!("return new {facade_name}(result, {variant_index})\n"));
            } else {
                body.push_str(line.trim_start());
                body.push('\n');
            }
            first = false;
        }
    }

    let mut method_names: BTreeSet<String> = BTreeSet::new();
    for f in fns {
        if rnx_ident(&f.rnx_name) == "create" {
            continue;
        }
        if f.owner.as_deref().is_some_and(|owner| variants.iter().any(|info| info.rnx_name == owner)) {
            method_names.insert(f.rnx_name.clone());
        }
    }
    for name in method_names {
        let entries: Vec<(usize, &BridgeFn)> = variants
            .iter()
            .enumerate()
            .filter_map(|(index, info)| {
                fns.iter()
                    .find(|f| f.owner.as_deref() == Some(info.rnx_name.as_str()) && f.rnx_name == name)
                    .map(|f| (index, f))
            })
            .collect();
        if entries.is_empty() {
            continue;
        }
        let lead = entries[0].1;
        let signature = |index: usize, f: &BridgeFn| {
            let variant = variants[index];
            (
                f.facade_params.iter().map(|(name, ty, _)| (
                    name.clone(),
                    facade_type(ty, variant, &tparams, f.facade_type_params.get(name).copied()),
                )).collect::<Vec<_>>(),
                facade_type(&f.facade_result_type, variant, &tparams, f.facade_result_type_param),
            )
        };
        let lead_index = entries[0].0;
        let lead_signature = signature(lead_index, lead);
        let entries: Vec<(usize, &BridgeFn)> = entries
            .into_iter()
            .filter(|(index, f)| signature(*index, f) == lead_signature)
            .filter(|(index, f)| {
                let variant = variants[*index];
                let bound_to_opaque = f.facade_type_params.values().any(|slot| {
                    variant
                        .generic_types
                        .get(*slot)
                        .is_some_and(|rust| opaque_for_rust(opaques, rust).is_some())
                });
                !bound_to_opaque && !facade_opaque_handle_on_generic(f, variant, &tparams)
            })
            .collect();
        if entries.is_empty() {
            continue;
        }
        let lead_variant = variants[entries[0].0];
        let params = lead
            .facade_params
            .iter()
            .map(|(name, ty, _)| {
                format!("{}: {}", name, facade_type(ty, lead_variant, &tparams, lead.facade_type_params.get(name).copied()))
            })
            .collect::<Vec<_>>()
            .join(", ");
        let result_type = facade_buffer_view(lead).unwrap_or_else(|| {
            entries
                .iter()
                .find_map(|(index, f)| {
                    let mapped = facade_type(&f.facade_result_type, variants[*index], &tparams, f.facade_result_type_param);
                    (mapped != f.facade_result_type).then_some(mapped)
                })
                .unwrap_or_else(|| facade_type(&lead.facade_result_type, first, &tparams, lead.facade_result_type_param))
        });
        let static_prefix = if lead.is_static { "static " } else { "" };
        body.push_str(&format!("    {static_prefix}fn {}({params}): {result_type} {{\n", rnx_ident(&name)));
        let tag_source = if lead.is_static {
            lead.facade_params.first().map(|(param, _, _)| param.clone()).unwrap_or_default()
        } else {
            "this".to_string()
        };
        let branches: Vec<(String, String)> = entries
            .iter()
            .map(|(index, f)| {
                let mut block = String::from("{\n");
                for line in &f.prelude_lines {
                    block.push_str(&format!("            {line}\n"));
                }
                if let Some(line) = out_slots_prelude(f) {
                    block.push_str(&format!("            {line}\n"));
                }
                let call = facade_native_call(f, variants[*index], &tparams);
                if let Some(view) = facade_buffer_view(f) {
                    block.push_str("            let result = 0\n");
                    block.push_str(&format!("            unsafe {{ result = {call} }}\n"));
                    block.push_str(&format!("            return {view}.fromHandle(result)\n"));
                } else if f.facade_result_type == "Void" {
                    if f.is_static {
                        block.push_str(&format!("            unsafe {{ {call} }}\n"));
                    } else {
                        block.push_str(&format!("            unsafe {{ {call} }}\n            return this\n"));
                    }
                } else {
                    let concrete = &f.facade_result_type;
                    if result_type != *concrete {
                        block.push_str("            let result: Any = 0\n");
                        block.push_str(&format!("            unsafe {{ result = {call} }}\n"));
                        block.push_str(&format!("            return result as {result_type}\n"));
                    } else {
                        block.push_str(&format!("            let result = {}\n", facade_zero_primitive(concrete)));
                        block.push_str(&format!("            unsafe {{ result = {call} }}\n"));
                        block.push_str("            return result\n");
                    }
                }
                if f.prelude_lines.iter().any(|line| line.contains("__rnx_keep_bufs.push")) {
                    let mut lines: Vec<String> = block.lines().map(str::to_string).collect();
                    lines.insert(1, "            let __rnx_keep_bufs: Array<ByteBuffer> = []".to_string());
                    if let Some(at) = lines.iter().position(|line| line.contains("unsafe {")) {
                        lines.insert(at + 1, "            __rnx_keep_bufs.length()".to_string());
                    }
                    block = lines.join("\n");
                    block.push('\n');
                }
                block.push_str("        }");
                let condition = if tag_source.is_empty() {
                    format!("{index} == 0")
                } else {
                    format!("{tag_source}.tag == {index}")
                };
                (condition, block)
            })
            .collect();
        body.push_str(&format!("        {}\n", dispatch_chain(&branches)));
        if let Some(view) = facade_buffer_view(lead) {
            body.push_str(&format!("        return {view}.fromHandle(0)\n"));
        } else if lead.facade_result_type == "Void" {
            if !lead.is_static {
                body.push_str("        return this\n");
            }
        } else if result_type == lead.facade_result_type {
            body.push_str(&format!("        return {}\n", facade_zero_primitive(&result_type)));
        } else {
            body.push_str(&format!("        let fallback: Any = {}\n        return fallback as {result_type}\n", facade_zero_primitive(&lead.facade_result_type)));
        }
        body.push_str("    }\n");
    }
    body.push_str("}\n\n");
    body
}

pub fn facade_specialization_unsupported(
    opaques: &BTreeMap<String, OpaqueInfo>,
) -> Vec<UnsupportedItem> {
    let mut by_type: BTreeMap<(String, String), Vec<&OpaqueInfo>> = BTreeMap::new();
    let mut out = Vec::new();
    for info in opaques.values() {
        if info.facade_name == info.rnx_name || info.generic_types.is_empty() {
            continue;
        }
        match facade_suffix(info) {
            Some(suffix) => {
                by_type.entry((info.facade_name.clone(), suffix)).or_default().push(info);
            }
            None => out.push(UnsupportedItem {
                module_path: info.module_path.clone(),
                name: info.rnx_name.clone(),
                reason: format!(
                    "specialized facade `{}` needs scalar rnx types; monomorph {} has no rnx type suffix",
                    info.facade_name,
                    info.generic_types.join(", ")
                ),
            }),
        }
    }
    for ((facade, suffix), variants) in by_type {
        if variants.len() < 2 {
            continue;
        }
        let mut types: Vec<String> = variants
            .iter()
            .map(|info| info.generic_types.join(", "))
            .collect();
        types.sort();
        let reason = format!(
            "monomorphs {} map to rnx type `{}`; declare at most one monomorph per rnx type for specialized facade `{}`",
            types.join(" and "),
            suffix,
            facade
        );

        for info in variants {
            out.push(UnsupportedItem {
                module_path: info.module_path.clone(),
                name: info.rnx_name.clone(),
                reason: reason.clone(),
            });
        }
    }
    out.sort_by(|a, b| a.module_path.cmp(&b.module_path).then(a.name.cmp(&b.name)));
    out
}

pub fn class_declarations(
    opaques: &BTreeMap<String, OpaqueInfo>,
    fns: &[BridgeFn],
    enums: &BTreeMap<String, EnumInfo>,
    structs: &BTreeMap<String, StructInfo>,
) -> String {
    let defaults = FacadeDefaults { enums, structs, opaques };
    let mut groups: BTreeMap<String, Vec<&OpaqueInfo>> = BTreeMap::new();
    for info in opaques.values() {
        if info.destroy_symbol.is_empty() {
            continue;
        }
        groups.entry(info.facade_name.clone()).or_default().push(info);
    }
    let mut out = String::new();
    let mut concrete: Vec<(String, Vec<&OpaqueInfo>)> = Vec::new();
    let mut facades: Vec<(String, Vec<&OpaqueInfo>)> = Vec::new();
    for (name, variants) in groups {
        if variants.len() == 1 {
            concrete.push((name, variants));
        } else {
            facades.push((name, variants));
        }
    }
    for (facade_name, mut variants) in concrete.into_iter().chain(facades) {
        variants.sort_by_key(|info| info.variant_index);
        if variants.len() > 1 {
            let mut counts: BTreeMap<String, usize> = BTreeMap::new();
            for info in &variants {
                if let Some(suffix) = facade_suffix(info) {
                    *counts.entry(suffix).or_default() += 1;
                }
            }
            let mut emitted: BTreeSet<String> = BTreeSet::new();
            for info in &variants {
                if let Some(suffix) = facade_suffix(info)
                    && counts.get(&suffix).is_some_and(|count| *count == 1)
                {
                    let class_name = format!("{facade_name}{suffix}");
                    if !emitted.insert(class_name.clone()) {
                        continue;
                    }
                    out.push_str(&concrete_class_declaration_named(
                        &class_name,
                        info,
                        fns,
                        Some((facade_name.as_str(), suffix.as_str())),
                        &defaults,
                    ));
                }
            }
            out.push_str(&facade_class_declaration(&facade_name, &variants, fns, opaques, &defaults));
        } else {
            out.push_str(&concrete_class_declaration(variants[0], fns, &defaults));
            let info = variants[0];
            if let Some(class_name) = specialized_class_name(&info.rnx_name, opaques) {
                if let Some(suffix) = facade_suffix(info) {
                    out.push_str(&concrete_class_declaration_named(
                        &class_name,
                        info,
                        fns,
                        Some((facade_name.as_str(), suffix.as_str())),
                        &defaults,
                    ));
                }
            }
        }
    }
    out
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnsupportedItem {
    pub module_path: Vec<String>,
    pub name: String,
    pub reason: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TupleResultInfo {
    pub name: String,
    pub fields: Vec<(String, String)>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BridgeFn {
    pub symbol: String,
    pub rnx_name: String,
    pub module_path: Vec<String>,
    pub owner: Option<String>,
    pub doc: String,
    pub bridge_code: String,
    pub import_line: String,
    pub wrapper_body: String,
    pub keep_symbols: Vec<String>,
    pub buffer_types: Vec<String>,
    pub needs_plain_fn: bool,
    pub needs_async_shim: bool,
    pub is_static: bool,
    pub facade_params: Vec<(String, String, String)>,
    pub facade_type_params: BTreeMap<String, usize>,
    pub facade_result_type_param: Option<usize>,
    pub facade_result_type: String,
    pub native_alias: String,
    pub native_args: Vec<String>,
    pub prelude_lines: Vec<String>,
    pub tuple_result: Option<TupleResultInfo>,
    pub is_async_promise: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Slot {
    Int,
    Float,
}

fn rust_scalar(ty: &RnxTy) -> Option<(&'static str, Slot, &'static str)> {
    match ty {
        RnxTy::I8 => Some(("i8", Slot::Int, "Int")),
        RnxTy::I16 => Some(("i16", Slot::Int, "Int")),
        RnxTy::I32 => Some(("i32", Slot::Int, "Int")),
        RnxTy::I64 => Some(("i64", Slot::Int, "Int")),
        RnxTy::Isize => Some(("isize", Slot::Int, "Int")),
        RnxTy::U8 => Some(("u8", Slot::Int, "Int")),
        RnxTy::U16 => Some(("u16", Slot::Int, "Int")),
        RnxTy::U32 => Some(("u32", Slot::Int, "Int")),
        RnxTy::U64 => Some(("u64", Slot::Int, "Int")),
        RnxTy::Usize => Some(("usize", Slot::Int, "Int")),
        RnxTy::Bool => Some(("bool", Slot::Int, "Bool")),
        RnxTy::Char => Some(("char", Slot::Int, "Int")),
        RnxTy::F32 => Some(("f32", Slot::Float, "Float")),
        RnxTy::F64 => Some(("f64", Slot::Float, "Float")),
        RnxTy::Named { path, args } if args.is_empty() && {
            matches!(
                path.iter().map(String::as_str).collect::<Vec<_>>().as_slice(),
                ["std", "ffi", _]
                    | ["core", "ffi", _]
                    | ["std", "os", "raw", _]
                    | ["core", "os", "raw", _]
                    | ["libc", _]
                    | ["ffi", _]
            )
        } => {
            match path.last().map(String::as_str).unwrap_or("") {
                "c_int" => Some(("std::ffi::c_int", Slot::Int, "Int")),
                "c_uint" => Some(("std::ffi::c_uint", Slot::Int, "Int")),
                "c_short" => Some(("std::ffi::c_short", Slot::Int, "Int")),
                "c_ushort" => Some(("std::ffi::c_ushort", Slot::Int, "Int")),
                "c_long" => Some(("std::ffi::c_long", Slot::Int, "Int")),
                "c_ulong" => Some(("std::ffi::c_ulong", Slot::Int, "Int")),
                "c_longlong" => Some(("std::ffi::c_longlong", Slot::Int, "Int")),
                "c_ulonglong" => Some(("std::ffi::c_ulonglong", Slot::Int, "Int")),
                "c_char" => Some(("std::ffi::c_char", Slot::Int, "Int")),
                "c_schar" => Some(("std::ffi::c_schar", Slot::Int, "Int")),
                "c_uchar" => Some(("std::ffi::c_uchar", Slot::Int, "Int")),
                "c_float" => Some(("f32", Slot::Float, "Float")),
                "c_double" => Some(("f64", Slot::Float, "Float")),
                _ => None,
            }
        }
        _ => None,
    }
}

fn scalar_expr(name: &str, rust_ty: &str) -> String {
    if rust_ty == "bool" {
        format!("{name} != 0")
    } else if rust_ty == "char" {
        format!("char::from_u32({name} as u32).unwrap_or('\\u{{fffd}}')")
    } else {
        format!("{name} as {rust_ty}")
    }
}

fn numeric_view(ty: &RnxTy) -> Option<(&'static str, &'static str)> {
    match ty {
        RnxTy::I8 => Some(("i8", "UInt8View")),
        RnxTy::U8 => Some(("u8", "UInt8View")),
        RnxTy::I16 => Some(("i16", "UInt16View")),
        RnxTy::U16 => Some(("u16", "UInt16View")),
        RnxTy::I32 => Some(("i32", "UInt32View")),
        RnxTy::U32 => Some(("u32", "UInt32View")),
        RnxTy::I64 => Some(("i64", "UInt64View")),
        RnxTy::U64 => Some(("u64", "UInt64View")),
        RnxTy::Isize => Some(("isize", "UInt64View")),
        RnxTy::Usize => Some(("usize", "UInt64View")),
        RnxTy::F32 => Some(("f32", "Float32View")),
        RnxTy::F64 => Some(("f64", "Float64View")),
        _ => None,
    }
}

fn numeric_slice(ty: &RnxTy) -> Option<(&'static str, &'static str)> {
    match ty {
        RnxTy::Slice(inner) => numeric_view(inner),
        RnxTy::Ref { inner, .. } => match inner.as_ref() {
            RnxTy::Slice(inner) => numeric_view(inner),
            _ => None,
        },
        _ => None,
    }
}

fn numeric_vec(ty: &RnxTy) -> Option<(&'static str, &'static str)> {
    match ty {
        RnxTy::Vec(inner) => numeric_view(inner),
        _ => None,
    }
}

fn buffer_read(ty: &str, handle: &str) -> String {
    format!(
        "std::slice::from_raw_parts(rnx_bytes_data({handle} as *mut u8) as *const {ty}, (rnx_bytes_len({handle} as *mut u8) as usize) / std::mem::size_of::<{ty}>())"
    )
}

fn buffer_read_param(ty: &RnxTy, rust_ty: &str, handle: &str) -> String {
    let mutable = matches!(ty, RnxTy::Ref { mutable: true, inner } if matches!(inner.as_ref(), RnxTy::Slice(_)));
    if mutable {
        format!(
            "std::slice::from_raw_parts_mut(rnx_bytes_data({handle} as *mut u8) as *mut {rust_ty}, (rnx_bytes_len({handle} as *mut u8) as usize) / std::mem::size_of::<{rust_ty}>())"
        )
    } else {
        buffer_read(rust_ty, handle)
    }
}

fn rust_type_name(ty: &RnxTy) -> Option<&'static str> {
    match ty {
        RnxTy::I8 => Some("i8"), RnxTy::I16 => Some("i16"), RnxTy::I32 => Some("i32"),
        RnxTy::I64 => Some("i64"), RnxTy::Isize => Some("isize"), RnxTy::U8 => Some("u8"),
        RnxTy::U16 => Some("u16"), RnxTy::U32 => Some("u32"), RnxTy::U64 => Some("u64"),
        RnxTy::Usize => Some("usize"), RnxTy::Bool => Some("bool"), RnxTy::Char => Some("char"),
        RnxTy::F32 => Some("f32"), RnxTy::F64 => Some("f64"), _ => None,
    }
}


#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CallbackValue {
    Int,
    Bool,
    Char,
    F32,
    F64,
    StringRef,
    StringOwned,
    Unit,
    Buffer,
    Opaque,
    Struct,
    Tuple,
    Tagged,
}

#[derive(Debug, Clone)]
struct CallbackType {
    rust: String,
    rnx: String,
    value: CallbackValue,
    layout: Option<PayloadKind>,
    wrap: Option<String>,
}

fn callback_parts(ty: &RnxTy) -> Option<(CallbackKind, &[RnxTy], Option<&RnxTy>)> {
    match ty {
        RnxTy::Callback { kind, inputs, output } => Some((*kind, inputs, output.as_deref())),
        _ => None,
    }
}

fn callback_type(
    ty: &RnxTy,
    enums: &BTreeMap<String, EnumInfo>,
    structs: &BTreeMap<String, StructInfo>,
    opaques: &BTreeMap<String, OpaqueInfo>,
    trait_impls: &BTreeSet<(String, String)>,
) -> Option<CallbackType> {
    if let Some((rust_ty, _, rnx_ty)) = rust_scalar(ty) {
        let value = match ty {
            RnxTy::Bool => CallbackValue::Bool,
            RnxTy::Char => CallbackValue::Char,
            RnxTy::F32 => CallbackValue::F32,
            RnxTy::F64 => CallbackValue::F64,
            _ => CallbackValue::Int,
        };
        return Some(CallbackType { rust: rust_ty.to_string(), rnx: rnx_ty.to_string(), value, layout: None, wrap: None });
    }
    match ty {
        RnxTy::Str => return Some(CallbackType { rust: "&str".to_string(), rnx: "String".to_string(), value: CallbackValue::StringRef, layout: None, wrap: None }),
        RnxTy::Named { path, .. } if path.last().map(String::as_str) == Some("String") => {
            return Some(CallbackType { rust: "String".to_string(), rnx: "String".to_string(), value: CallbackValue::StringOwned, layout: None, wrap: None });
        }
        RnxTy::Unit | RnxTy::Never => {
            return Some(CallbackType { rust: "()".to_string(), rnx: "Void".to_string(), value: CallbackValue::Unit, layout: None, wrap: None });
        }
        RnxTy::Ref { inner, .. } => {
            if let RnxTy::Named { path, args } = inner.as_ref() {
                if find_opaque_path(opaques, path, args).is_some() {
                    return Some(CallbackType {
                        rust: format!("&{}", qualified_rust_ty(inner, enums, structs, opaques)?),
                        rnx: "Int".to_string(),
                        value: CallbackValue::Opaque,
                        layout: None,
                        wrap: None,
                    });
                }
            }
        }
        RnxTy::Ptr { mutable, inner } if !matches!(inner.as_ref(), RnxTy::Str | RnxTy::Slice(_)) => {
            let inner_rust = qualified_rust_ty(inner, enums, structs, opaques)
                .or_else(|| rust_ty_text(inner))?;
            return Some(CallbackType {
                rust: format!("*{}{inner_rust}", if *mutable { "mut " } else { "const " }),
                rnx: "Int".to_string(),
                value: CallbackValue::Int,
                layout: None,
                wrap: None,
            });
        }
        _ => {}
    }
    let layout = match payload_layout(ty, enums, structs, opaques, trait_impls, 0) {
        Some(layout) => layout,
        None => {
            return None;
        }
    };
    let rust = qualified_rust_ty(ty, enums, structs, opaques).unwrap_or_else(|| rust_ty_text(ty).unwrap_or_default());
    let (value, rnx) = match &layout.kind {
        PayloadKind::Unit => (CallbackValue::Unit, "Void".to_string()),
        PayloadKind::Scalar { rust_ty, .. } => {
            let value = match rust_ty.as_str() {
                "bool" => CallbackValue::Bool,
                "char" => CallbackValue::Char,
                "f32" => CallbackValue::F32,
                "f64" => CallbackValue::F64,
                _ => CallbackValue::Int,
            };
            (value, payload_rnx_type(ty, Some(structs)).unwrap_or_else(|| "Int".to_string()))
        }
        PayloadKind::String | PayloadKind::BorrowedString => (CallbackValue::StringOwned, "String".to_string()),
        PayloadKind::Buffer { view, .. } | PayloadKind::TupleVec { view, .. } => (CallbackValue::Buffer, view.clone()),
        PayloadKind::Opaque { .. } | PayloadKind::BorrowedOpaque { .. } | PayloadKind::BorrowedHandle { .. } => {
            (CallbackValue::Opaque, "Int".to_string())
        },
        PayloadKind::Struct { rnx_name, .. } | PayloadKind::BorrowedStruct { rnx_name, .. } => {
            (CallbackValue::Struct, rnx_name.clone())
        }
        PayloadKind::PayloadSlice { .. } => return None,
        PayloadKind::Tuple { .. } => (CallbackValue::Tuple, "Int".to_string()),
        PayloadKind::Tagged { .. } => (CallbackValue::Tagged, "Int".to_string()),
        PayloadKind::Optional { .. } => (CallbackValue::Struct, layout.rnx_type.clone()),
        PayloadKind::Convert { .. } => (CallbackValue::Int, "Int".to_string()),
    };
    let _ = rust;
    Some(CallbackType { rust, rnx, value, layout: Some(layout.kind), wrap: None })
}

fn callback_has_out_slots(output: Option<&CallbackType>) -> bool {
    output.is_some_and(|ty| matches!(ty.value, CallbackValue::Buffer | CallbackValue::Struct | CallbackValue::Tuple | CallbackValue::Tagged))
}

fn callback_rnx_signature(inputs: &[CallbackType], output: Option<&CallbackType>) -> String {
    let mut args: Vec<String> = inputs.iter().map(|ty| ty.rnx.clone()).collect();
    if callback_has_out_slots(output) {
        args.push("Int".to_string());
    }
    let ret = output.map(|ty| if callback_has_out_slots(output) { "Void".to_string() } else { ty.rnx.clone() })
        .unwrap_or_else(|| "Void".to_string());
    format!("fn({}): {}", args.join(", "), ret)
}

fn callback_rust_signature(inputs: &[CallbackType], output: Option<&CallbackType>) -> String {
    let args: Vec<String> = inputs.iter().map(|ty| ty.rust.clone()).collect();
    let ret = output.map(|ty| ty.rust.clone()).unwrap_or_else(|| "()".to_string());
    format!("fn({}) -> {}", args.join(", "), ret)
}

fn callback_buffer_write(layout: &PayloadKind, value: &str, tmp: &str) -> Option<String> {
    let (fields, binds) = match layout {
        PayloadKind::Struct { fields, .. } => (
            fields.clone(),
            fields.iter().map(|(name, _)| format!("{value}.{name}")).collect::<Vec<_>>(),
        ),
        PayloadKind::Tuple { fields } => (
            fields.clone(),
            fields.iter().enumerate().map(|(index, _)| format!("{value}.{index}")).collect::<Vec<_>>(),
        ),
        PayloadKind::Tagged { .. } | PayloadKind::Optional { .. } => (
            vec![("value".to_string(), PayloadLayout { kind: layout.clone(), rnx_type: String::new() })],
            vec![value.to_string()],
        ),
        _ => return None,
    };
    let count = fields.iter().map(|(_, field)| payload_slot_count(&field.kind)).sum::<usize>().max(1);
    let writes = field_writes(&fields, &binds, 0);
    let writes = writes.iter().map(|line| format!("{line};")).collect::<Vec<_>>().join(" ");
    Some(format!(
        "{{ let {tmp}_h = unsafe {{ rnx_bytes_alloc({} as i64) }}; \
         if {tmp}_h.is_null() {{ unsafe {{ rnx_panic(b\"callback buffer out of memory\\0\".as_ptr(), 28) }} }} \
         let slots = unsafe {{ rnx_bytes_data({tmp}_h) as *mut i64 }}; \
         unsafe {{ {writes} }} {tmp}_h as u64 }}",
        count * 8
    ))
}

fn field_reads(
    fields: &[(String, PayloadLayout)],
    slots: &str,
    base: usize,
    tmp: &str,
    lines: &mut Vec<String>,
) -> Option<Vec<String>> {
    let mut out = Vec::new();
    let mut offset = base;
    for (index, (_, field)) in fields.iter().enumerate() {
        let slot = format!("*{slots}.add({offset})");
        match &field.kind {
            PayloadKind::Unit => out.push("()".to_string()),
            PayloadKind::Struct { rust_path, fields: inner, .. } => {
                let binds = field_reads(inner, slots, offset, &format!("{tmp}_{index}"), lines)?;
                let pairs = inner.iter().map(|(name, _)| name.as_str()).zip(binds)
                    .map(|(name, value)| format!("{name}: {value}"))
                    .collect::<Vec<_>>().join(", ");
                out.push(format!("{rust_path} {{ {pairs} }}"));
                offset += payload_slot_count(&field.kind);
            }
            PayloadKind::Tagged { info } => {
                out.push(callback_tagged_read(info, &format!("{slot} as *mut u8"), &format!("{tmp}_{index}"), lines)?);
                offset += payload_slot_count(&field.kind);
            }
            PayloadKind::Optional { inner } => {
                let value = single_slot_from_bits(&inner.kind, &format!("unsafe {{ *{slots}.add({}) }}", offset + 1))
                    .unwrap_or_else(|| "0".to_string());
                out.push(format!("if unsafe {{ *{slots}.add({offset}) }} == 0 {{ None }} else {{ Some({value}) }}"));
                offset += 1 + payload_slot_count(&inner.kind);
            }
            PayloadKind::Tuple { fields: inner } => {
                let binds = field_reads(inner, slots, offset, &format!("{tmp}_{index}"), lines)?;
                out.push(format!("({})", binds.join(", ")));
                offset += payload_slot_count(&field.kind);
            }
            _ => {
                out.push(format!("unsafe {{ {} }}", payload_from_bits(&field.kind, &slot)));
                offset += 1;
            }
        }
    }
    Some(out)
}

fn callback_tagged_read(info: &TaggedInfo, handle: &str, tmp: &str, lines: &mut Vec<String>) -> Option<String> {
    lines.push(format!("let {tmp}_slots = unsafe {{ rnx_bytes_data({handle} as *mut u8) as *mut i64 }};"));
    let mut arms = Vec::new();
    for (index, (variant, fields)) in info.variants.iter().enumerate() {
        let named: Vec<(String, PayloadLayout)> = fields.iter().enumerate()
            .map(|(position, field)| (format!("field{position}"), field.clone()))
            .collect();
        let binds = field_reads(&named, &format!("{tmp}_slots"), 1, &format!("{tmp}_{index}"), lines)?;
        let pattern = if binds.is_empty() {
            format!("{}::{}", info.rust_path, variant)
        } else {
            rust_variant(info, variant, &binds)
        };
        arms.push(format!("{index} => {pattern},"));
    }
    let fallback_fields: Vec<String> = info.variants.first()
        .map(|(_, fields)| fields.iter().map(|_| "Default::default()".to_string()).collect())
        .unwrap_or_default();
    let (variant, fields) = info.variants.first()?;
    let fallback = if fields.is_empty() {
        format!("{}::{}", info.rust_path, variant)
    } else {
        rust_variant(info, variant, &fallback_fields)
    };
    arms.push(format!("_ => {fallback},"));
    lines.push(format!("let {tmp} = match unsafe {{ *{tmp}_slots.add(0) }} {{ {} }};", arms.join(" ")));
    Some(tmp.to_string())
}

fn callback_arg_bits(index: usize, ty: &CallbackType) -> Option<String> {
    let arg = format!("__a{index}");
    match ty.value {
        CallbackValue::Bool => Some(format!("if {arg} {{ 1u64 }} else {{ 0u64 }}")),
        CallbackValue::F32 => Some(format!("({arg} as f64).to_bits()")),
        CallbackValue::F64 => Some(format!("{arg}.to_bits()")),
        CallbackValue::StringOwned | CallbackValue::StringRef => Some(format!("__s{index} as u64")),
        CallbackValue::Char | CallbackValue::Int => {
            if let Some(PayloadKind::Convert { from_rust, .. }) = ty.layout.as_ref() {
                Some(format!("({}) as u64", from_rust.replace("{value}", &arg)))
            } else {
                Some(format!("{arg} as u64"))
            }
        },
        CallbackValue::Unit => Some("0u64".to_string()),
        CallbackValue::Opaque => {
            if ty.rust.starts_with('&') {
                Some(format!("{arg} as *const _ as u64"))
            } else {
                Some(format!("&{arg} as *const _ as u64"))
            }
        }
        CallbackValue::Buffer => Some(format!("unsafe {{ {} }}", payload_to_bits(
            ty.layout.as_ref()?, &arg,
        ))),
        CallbackValue::Struct | CallbackValue::Tuple | CallbackValue::Tagged => {
            callback_buffer_write(ty.layout.as_ref()?, &arg, &format!("__b{index}"))
        }
    }
}

fn callback_result_expr(ty: &CallbackType, lines: &mut Vec<String>) -> Option<String> {
    match ty.value {
        CallbackValue::Bool => Some("__raw != 0".to_string()),
        CallbackValue::Char => Some("char::from_u32(__raw as u32).unwrap_or('\\u{fffd}')".to_string()),
        CallbackValue::F32 => Some("f32::from_bits(__raw as u32)".to_string()),
        CallbackValue::F64 => Some("f64::from_bits(__raw)".to_string()),
        CallbackValue::Int => {
            let rust_ty = match ty.layout.as_ref() {
                Some(PayloadKind::Scalar { rust_ty, .. }) => rust_ty.as_str(),
                Some(_) => "i64",
                None => ty.rust.as_str(),
            };
            match ty.layout.as_ref() {
                Some(PayloadKind::Convert { to_rust, .. }) => {
                    Some(to_rust.replace("{value}", &format!("__raw as {rust_ty}")).replace("{param}", "callback argument"))
                }
                _ => Some(format!("__raw as {rust_ty}")),
            }
        }
        CallbackValue::StringOwned | CallbackValue::StringRef => Some(
            "String::from_utf8_lossy(std::slice::from_raw_parts(__out_ptr, __out_len)).into_owned()".to_string(),
        ),
        CallbackValue::Unit => Some("()".to_string()),
        CallbackValue::Opaque => {
            Some(format!("unsafe {{ {} }}", payload_from_bits(ty.layout.as_ref()?, "__raw")))
        }
        CallbackValue::Buffer => {
            let owned = match ty.layout.as_ref() {
                Some(PayloadKind::Buffer { rust_ty, view, .. }) => PayloadKind::Buffer {
                    rust_ty: rust_ty.clone(), view: view.clone(), owned: true,
                },
                Some(PayloadKind::TupleVec { .. }) => ty.layout.as_ref()?.clone(),
                _ => return None,
            };
            Some(format!("unsafe {{ {} }}", payload_from_bits(&owned, "__out_buf as u64")))
        }
        CallbackValue::Struct => {
            if let PayloadKind::Optional { inner } = ty.layout.as_ref()? {
                lines.push("let __out_slots = unsafe { rnx_bytes_data(__out_buf) as *mut i64 };".to_string());
                let value = single_slot_from_bits(&inner.kind, "unsafe { *__out_slots.add(1) }")
                    .unwrap_or_else(|| "0".to_string());
                return Some(format!("if unsafe {{ *__out_slots.add(0) }} == 0 {{ None }} else {{ Some({value}) }}"));
            }
            let PayloadKind::Struct { rust_path, fields, .. } = ty.layout.as_ref()? else { return None };
            lines.push("let __out_slots = unsafe { rnx_bytes_data(__out_buf) as *mut i64 };".to_string());
            let binds = field_reads(fields, "__out_slots", 0, "__out", lines)?;
            let pairs = fields.iter().map(|(name, _)| name.as_str()).zip(binds)
                .map(|(name, value)| format!("{name}: {value}"))
                .collect::<Vec<_>>().join(", ");
            Some(format!("{rust_path} {{ {pairs} }}"))
        }
        CallbackValue::Tuple => {
            let PayloadKind::Tuple { fields } = ty.layout.as_ref()? else { return None };
            lines.push("let __out_slots = unsafe { rnx_bytes_data(__out_buf) as *mut i64 };".to_string());
            let binds = field_reads(fields, "__out_slots", 0, "__out", lines)?;
            Some(format!("({})", binds.join(", ")))
        }
        CallbackValue::Tagged => {
            let PayloadKind::Tagged { info } = ty.layout.as_ref()? else { return None };
            if info.variants.is_empty() { return None; }
            callback_tagged_read(info, "__out_buf as u64", "__out", lines)
        }
    }
}

fn callback_body(ctx: &str, inputs: &[CallbackType], output: Option<&CallbackType>) -> Option<Vec<String>> {
    let mut lines = Vec::new();
    let mut bits = Vec::new();
    let mut arg_buffers = Vec::new();
    for (index, ty) in inputs.iter().enumerate() {
        if matches!(ty.value, CallbackValue::StringOwned | CallbackValue::StringRef) {
            lines.push(format!(
                "let __s{index} = unsafe {{ rnx_string_from_utf8(__a{index}.as_ptr(), __a{index}.len()) }};"
            ));
        }
        let bits_expr = callback_arg_bits(index, ty)?;
        if matches!(ty.value, CallbackValue::Buffer | CallbackValue::Struct | CallbackValue::Tuple | CallbackValue::Tagged) {
            lines.push(format!("let __buf{index} = {bits_expr};"));
            arg_buffers.push(format!("__buf{index}"));
            bits.push(format!("__buf{index} as u64"));
        } else {
            bits.push(bits_expr);
        }
    }
    let out_slots = callback_has_out_slots(output);
    if out_slots {
        let count = payload_slot_count(output?.layout.as_ref()?).max(1);
        lines.push(format!("let __out_buf = unsafe {{ rnx_bytes_alloc({} as i64) }};", count * 8));
        lines.push("if __out_buf.is_null() { unsafe { rnx_panic(b\"callback buffer out of memory\\0\".as_ptr(), 28) } }".to_string());
        bits.push("__out_buf as u64".to_string());
    }
    lines.push(format!("let __argv = [{}];", bits.join(", ")));
    if output.is_some() {
        lines.push(format!("let __raw = unsafe {{ rnx_closure_invoke_many({ctx}, __argv.as_ptr(), {}) }};", bits.len()));
    } else {
        lines.push(format!("unsafe {{ rnx_closure_invoke_many({ctx}, __argv.as_ptr(), {}); }}", bits.len()));
    }
    for buffer in arg_buffers {
        lines.push(format!("unsafe {{ rnx_bytes_free({buffer} as *mut u8) }};"));
    }
    for (index, ty) in inputs.iter().enumerate() {
        if matches!(ty.value, CallbackValue::StringOwned | CallbackValue::StringRef) {
            lines.push(format!("unsafe {{ rnx_release_str(__s{index}) }};"));
        }
    }
    if let Some(ty) = output {
        if matches!(ty.value, CallbackValue::StringOwned | CallbackValue::StringRef) {
            lines.push("let __out_len = unsafe { rnx_string_len(__raw as *const u8) } as usize;".to_string());
            lines.push("let __out_ptr = unsafe { rnx_string_data(__raw as *const u8) };".to_string());
        }
        let expr = callback_result_expr(ty, &mut lines)?;
        if matches!(ty.value, CallbackValue::StringOwned | CallbackValue::StringRef) {
            lines.push(format!("let __out = {expr};"));
            lines.push("unsafe { rnx_release_str(__raw as *mut u8) };".to_string());
            lines.push("__out".to_string());
        } else {
            lines.push(format!("let __out = {expr};"));
            if out_slots {
                lines.push("unsafe { rnx_bytes_free(__out_buf) };".to_string());
            }
            lines.push("__out".to_string());
        }
    }
    Some(lines)
}

fn lower_tagged_param(
    info: &TaggedInfo,
    name: &str,
    source: &str,
    slots: &mut Vec<(String, Slot)>,
    lifts: &mut Vec<String>,
    rnx_params: &mut Vec<String>,
    rnx_args: &mut Vec<String>,
    prelude: &mut Vec<String>,
    needs_plain_fn: &mut bool,
    needs_byte_buffer: &mut bool,
    rnx_type: &str,
    opaques: &BTreeMap<String, OpaqueInfo>,
) -> bool {
    if info.variants.iter().flat_map(|(_, fields)| fields).any(|p| {
        let kind = match &p.kind {
            PayloadKind::Convert { inner, .. } => inner.as_ref(),
            other => other,
        };
        matches!(kind, PayloadKind::String | PayloadKind::Tagged { .. } | PayloadKind::Struct { .. }
            | PayloadKind::Tuple { .. } | PayloadKind::Optional { .. })
    }) {
        return lower_tagged_param_buffer(
            info, name, source, slots, lifts, rnx_params, rnx_args, prelude,
            needs_plain_fn, needs_byte_buffer, rnx_type, opaques,
        );
    }
    if info.variants.is_empty() {
        return false;
    }
    let tag = format!("{name}_tag");
    let tag_cases: Vec<String> = info
        .variants
        .iter()
        .enumerate()
        .map(|(index, (variant, fields))| {
            if fields.is_empty() {
                format!("case .{}: {index},", variant)
            } else {
                let binds: Vec<String> = (0..fields.len()).map(|p| format!("__p{p}")).collect();
                format!("case .{}({}): {index},", variant, binds.join(", "))
            }
        })
        .collect();
    prelude.push(format!(
        "let {tag} = switch ({source}) {{\n        {}\n        default: 0,\n    }}",
        tag_cases.join("\n        ")
    ));
    slots.push((tag.clone(), Slot::Int));
    rnx_args.push(tag.clone());
    let exprs: Vec<String> = info
        .variants
        .iter()
        .map(|(variant, fields)| {
            let args: Vec<String> = fields
                .iter()
                .enumerate()
                .map(|(p, layout)| payload_from_bits(&layout.kind, &format!("{name}_p{p}")))
                .collect();
            if args.is_empty() {
                format!("{}::{}", info.rust_path, variant)
            } else {
                rust_variant(info, variant, &args)
            }
        })
        .collect();
    let arms: Vec<String> = exprs
        .iter()
        .enumerate()
        .map(|(index, expr)| format!("{index} => {expr}"))
        .collect();
    lifts.push(format!(
        "match {tag} {{ {}, _ => {} }}",
        arms.join(", "),
        exprs.first().cloned().unwrap_or_default()
    ));
    let max_fields = info.variants.iter().map(|(_, fields)| fields.len()).max().unwrap_or(0);
    for p in 0..max_fields {
        let slot_name = format!("{name}_p{p}");
        let mut cases = Vec::new();
        for (variant, fields) in &info.variants {
            if let Some(layout) = fields.get(p) {
                let binds: Vec<String> = (0..fields.len()).map(|i| format!("__p{i}")).collect();
                cases.push(format!(
                    "case .{}({}): {},",
                    variant,
                    binds.join(", "),
                    payload_to_rnx_slot(&layout.kind, &format!("__p{p}"))
                ));
            }
        }
        prelude.push(format!(
            "let {slot_name} = switch ({source}) {{\n        {}\n        default: 0,\n    }}",
            cases.join("\n        ")
        ));
        slots.push((slot_name.clone(), Slot::Int));
        rnx_args.push(slot_name);
    }
    rnx_params.push(format!("{name}: {rnx_type}"));
    *needs_plain_fn = true;
    true
}

fn lower_string_param(
    name: &str,
    owned: bool,
    retain: bool,
    slots: &mut Vec<(String, Slot)>,
    lifts: &mut Vec<String>,
    rnx_params: &mut Vec<String>,
    rnx_args: &mut Vec<String>,
    prelude: &mut Vec<String>,
    needs_byte_buffer: &mut bool,
) -> bool {
    let ptr = format!("{name}_ptr");
    let len = format!("{name}_len");
    prelude.push(format!("let {name}_bytes = ByteBuffer.fromString({name})"));
    prelude.push(format!("let {ptr}: Int = {name}_bytes.address()"));
    prelude.push(format!("let {len}: Int = {name}_bytes.length()"));
    slots.push((ptr.clone(), Slot::Int));
    slots.push((len.clone(), Slot::Int));
    let bytes = format!("std::slice::from_raw_parts(({ptr} as usize) as *const u8, {len} as usize)");
    lifts.push(if owned {
        format!("String::from_utf8_lossy({bytes}).into_owned()")
    } else if retain {
        format!("Box::leak(String::from_utf8_lossy({bytes}).into_owned().into_boxed_str())")
    } else {
        format!("std::str::from_utf8_unchecked({bytes})")
    });
    rnx_params.push(format!("{name}: String"));
    rnx_args.push(ptr);
    rnx_args.push(len);
    *needs_byte_buffer = true;
    true
}

fn lower_tuple_param(
    name: &str,
    fields: &[PayloadLayout],
    rnx_type: &str,
    slots: &mut Vec<(String, Slot)>,
    lifts: &mut Vec<String>,
    rnx_params: &mut Vec<String>,
    rnx_args: &mut Vec<String>,
    prelude: &mut Vec<String>,
    needs_plain_fn: &mut bool,
) -> bool {
    let width: usize = fields.iter().map(|field| payload_slot_count(&field.kind)).sum::<usize>().max(1);
    let buffer = format!("{name}_tuple_buf");
    prelude.push(format!("let {buffer} = ByteBuffer.allocate({})", width * 8));
    let mut counter = 0;
    let mut offset = 0;
    for (index, field) in fields.iter().enumerate() {
        let expr = rnx_param_bits(&field.kind, &format!("{name}.{index}"), name, &mut counter, prelude, &BTreeMap::new());
        for slot in 0..payload_slot_count(&field.kind) {
            prelude.push(format!("{buffer}.writeInt64LE({}, {expr})", (offset + slot) * 8));
        }
        offset += payload_slot_count(&field.kind);
    }
    let handle = format!("{name}_tuple_handle");
    prelude.push(format!("let {handle}: Int = {buffer}.handle()"));
    slots.push((handle.clone(), Slot::Int));
    lifts.push(rust_param_value(&PayloadKind::Tuple { fields: named_payloads(fields) }, &handle));
    rnx_params.push(format!("{name}: {rnx_type}"));
    rnx_args.push(handle);
    *needs_plain_fn = true;
    true
}

fn lower_param(
    ty: &RnxTy,
    name: &str,
    retain_strings: bool,
    slots: &mut Vec<(String, Slot)>,
    lifts: &mut Vec<String>,
    rnx_params: &mut Vec<String>,
    rnx_args: &mut Vec<String>,
    prelude: &mut Vec<String>,
    buffer_types: &mut BTreeSet<String>,
    structs: &BTreeMap<String, StructInfo>,
    enums: &BTreeMap<String, EnumInfo>,
    opaques: &BTreeMap<String, OpaqueInfo>,
    trait_impls: &BTreeSet<(String, String)>,
    needs_plain_fn: &mut bool,
    needs_byte_buffer: &mut bool,
    consumed: &mut Vec<String>,
) -> bool {
    let retain = retain_strings;
    if let RnxTy::Named { path, args } = ty
        && path.last().map(String::as_str) == Some("Box")
        && args.len() == 1
    {
        let start = lifts.len();
        if !lower_param(&args[0], name, retain_strings, slots, lifts, rnx_params, rnx_args, prelude, buffer_types, structs, enums, opaques, trait_impls, needs_plain_fn, needs_byte_buffer, consumed) {
            return false;
        }
        if let Some(lift) = lifts.get_mut(start) {
            *lift = format!("Box::new({lift})");
        }
        return true;
    }
    if let Some((rust_ty, slot, rnx_ty)) = rust_scalar(ty) {
        slots.push((name.to_string(), slot));
        lifts.push(scalar_expr(name, rust_ty));
        rnx_params.push(format!("{name}: {rnx_ty}"));
        rnx_args.push(name.to_string());
        return true;
    }
    if let Some(conv) = bitflags_conversion(ty, structs).or_else(|| std_scalar_conversion(ty)) {
        match &conv.inner {
            PayloadKind::Scalar { rust_ty, float } => {
                let slot = if *float { Slot::Float } else { Slot::Int };
                slots.push((name.to_string(), slot));
                lifts.push(conv.to_rust.replace("{value}", &scalar_expr(name, rust_ty)).replace("{param}", name));
                rnx_params.push(format!("{name}: {}", conv.rnx_type));
                rnx_args.push(name.to_string());
                return true;
            }
            PayloadKind::String => {
                let start = lifts.len();
                if !lower_string_param(name, false, retain, slots, lifts, rnx_params, rnx_args, prelude, needs_byte_buffer) {
                    return false;
                }
                lifts[start] = conv.to_rust.replace("{value}", &lifts[start]).replace("{param}", "value");
                return true;
            }
            _ => return false,
        }
    }
    if let Some((rust_ty, view)) = cow_numeric_slice(ty) {
        let handle = format!("{name}_handle");
        prelude.push(format!("let {handle}: Int = {name}.handle()"));
        slots.push((handle.clone(), Slot::Int));
        let read = buffer_read(rust_ty, &handle);
        lifts.push(format!("std::borrow::Cow::Borrowed({read})"));
        rnx_params.push(format!("{name}: {view}"));
        rnx_args.push(handle);
        buffer_types.insert(view.to_string());
        return true;
    }
    if let Some((rust_ty, view, len)) = fixed_numeric_array(ty) {
        let handle = format!("{name}_handle");
        prelude.push(format!("let {handle}: Int = {name}.handle()"));
        slots.push((handle.clone(), Slot::Int));
        let read = buffer_read(rust_ty, &handle);
        lifts.push(array_lift_expr(&read, rust_ty, len));
        rnx_params.push(format!("{name}: {view}"));
        rnx_args.push(handle);
        buffer_types.insert(view.to_string());
        return true;
    }
    if let Some((rust_ty, view)) = numeric_slice(ty).or_else(|| numeric_vec(ty)) {
        let handle = format!("{name}_handle");
        prelude.push(format!("let {handle}: Int = {name}.handle()"));
        slots.push((handle.clone(), Slot::Int));
        let read = buffer_read_param(ty, rust_ty, &handle);
        lifts.push(if numeric_vec(ty).is_some() {
            format!("{read}.to_vec()")
        } else {
            read
        });
        rnx_params.push(format!("{name}: {view}"));
        rnx_args.push(handle);
        buffer_types.insert(view.to_string());
        return true;
    }
    let matched = match ty {
        RnxTy::Str => lower_string_param(name, false, retain, slots, lifts, rnx_params, rnx_args, prelude, needs_byte_buffer),
        RnxTy::Named { path, .. } if path.last().map(String::as_str) == Some("String") => {
            lower_string_param(name, true, retain, slots, lifts, rnx_params, rnx_args, prelude, needs_byte_buffer)
        }
        RnxTy::Ref { inner, .. } if matches!(inner.as_ref(), RnxTy::Str) => {
            lower_string_param(name, false, retain, slots, lifts, rnx_params, rnx_args, prelude, needs_byte_buffer)
        }
        RnxTy::Option(inner) if matches!(inner.as_ref(), RnxTy::Str)
            || matches!(inner.as_ref(), RnxTy::Ref { inner: nested, .. } if matches!(nested.as_ref(), RnxTy::Str)) =>
        {
            let tag = format!("{name}_str_tag");
            let bytes = format!("{name}_str_bytes");
            let ptr = format!("{name}_str_ptr");
            let len = format!("{name}_str_len");
            prelude.push(format!("let {tag}: Int = 0"));
            prelude.push(format!("if {name} != null {{ {tag} = 1 }}"));
            prelude.push(format!("let {bytes} = ByteBuffer.fromString({name} ?? \"\")"));
            prelude.push(format!("let {ptr}: Int = {bytes}.address()"));
            prelude.push(format!("let {len}: Int = {bytes}.length()"));
            slots.push((tag.clone(), Slot::Int));
            slots.push((ptr.clone(), Slot::Int));
            slots.push((len.clone(), Slot::Int));
            lifts.push(format!(
                "if {tag} == 0 {{ None }} else {{ Some(std::str::from_utf8_unchecked(std::slice::from_raw_parts(({ptr} as usize) as *const u8, {len} as usize))) }}"
            ));
            rnx_params.push(format!("{name}: String?"));
            rnx_args.push(tag);
            rnx_args.push(ptr);
            rnx_args.push(len);
            *needs_byte_buffer = true;
            true
        }
        RnxTy::Ref { mutable, inner } => {
            if matches!(inner.as_ref(), RnxTy::Unsupported(_)) {
                return false;
            }
            if let Some(plan) = enum_slice_plan(ty, enums) {
                let handle = format!("{name}_handle");
                prelude.push(format!("let {handle}: Int = {name}.handle()"));
                slots.push((handle.clone(), Slot::Int));
                lifts.push(enum_slice_lift(&plan, &buffer_read(&plan.tag_rust, &handle)));
                rnx_params.push(format!("{name}: {}", plan.view));
                rnx_args.push(handle);
                buffer_types.insert(plan.view);
                return true;
            }
            if let Some(conv) = bitflags_conversion(inner, structs).or_else(|| std_scalar_conversion(inner)) {
                if matches!(conv.inner, PayloadKind::String) {
                    let start = lifts.len();
                    if !lower_string_param(name, false, retain, slots, lifts, rnx_params, rnx_args, prelude, needs_byte_buffer) {
                        return false;
                    }
                    let expr = conv.to_rust.replace("{value}", &lifts[start]).replace("{param}", "value");
                    let needs_borrow = matches!(
                        inner.as_ref(),
                        RnxTy::Named { path, .. }
                            if matches!(path.last().map(String::as_str), Some("PathBuf" | "OsString" | "Cow" | "String"))
                    );
                    lifts[start] = if needs_borrow {
                        format!("&{}({expr})", if *mutable { "mut " } else { "" })
                    } else {
                        expr
                    };
                    return true;
                }
            }
            if let RnxTy::Named { path, args } = inner.as_ref() {
                let base = path.last().cloned().unwrap_or_default();
                if let Some(info) = find_opaque_path(opaques, path, args) {
                    slots.push((name.to_string(), Slot::Int));
                    lifts.push(if *mutable {
                        format!("&mut *(({name} as usize) as *mut {})", opaque_pointee(path, info, args, enums, structs, opaques))
                    } else {
                        format!("&*(({name} as usize) as *const {})", opaque_pointee(path, info, args, enums, structs, opaques))
                    });
                    rnx_params.push(format!("{name}: {}", resolved_opaque_class_name(&info.rnx_name, opaques)));
                    rnx_args.push(format!("{name}.handle"));
                    *needs_plain_fn = true;
                    return true;
                }
                if struct_for(inner, structs).is_some() || enum_for(inner, enums).is_some() {
                    let start = lifts.len();
                    if !lower_param(
                        &inner.as_ref().clone(), name, retain, slots, lifts, rnx_params, rnx_args, prelude,
                        buffer_types, structs, enums, opaques, trait_impls, needs_plain_fn, needs_byte_buffer,
                        &mut Vec::new(),
                    ) {
                        return false;
                    }
                    if let Some(lift) = lifts.get_mut(start) {
                        let mutable = structs
                            .get(&type_key(&base, args))
                            .and_then(|info| info.bitflags.as_ref())
                            .is_some();
                        *lift = if mutable {
                            format!("&mut ({lift})")
                        } else {
                            format!("&({lift})")
                        };
                    }
                    return true;
                }
            }
            false
        }
        RnxTy::Ptr { mutable, inner } => {
            if matches!(inner.as_ref(), RnxTy::Unsupported(_)) {
                return false;
            }
            if let RnxTy::Named { path, args } = inner.as_ref() {
                let base = path.last().cloned().unwrap_or_default();
                if let Some(info) = find_opaque_path(opaques, path, args) {
                    slots.push((name.to_string(), Slot::Int));
                    lifts.push(if *mutable {
                        format!("&mut *(({name} as usize) as *mut {})", opaque_pointee(path, info, args, enums, structs, opaques))
                    } else {
                        format!("&*(({name} as usize) as *const {})", opaque_pointee(path, info, args, enums, structs, opaques))
                    });
                    rnx_params.push(format!("{name}: {}", resolved_opaque_class_name(&info.rnx_name, opaques)));
                    rnx_args.push(format!("{name}.handle"));
                    *needs_plain_fn = true;
                    return true;
                }
            }
            false
        }
        RnxTy::Result(..) => {
            let Some(tagged) = tagged_info(ty, enums, structs, opaques, trait_impls, 0) else { return false };
            let rnx_type = payload_rnx_type(ty, Some(structs)).unwrap_or_else(|| "Result".to_string());
            lower_tagged_param(&tagged, name, name, slots, lifts, rnx_params, rnx_args, prelude, needs_plain_fn, needs_byte_buffer, &rnx_type, opaques)
        }
        RnxTy::Tuple(items) => {
            let fields: Option<Vec<PayloadLayout>> = items.iter()
                .map(|item| payload_layout(item, enums, structs, opaques, trait_impls, 0))
                .collect();
            let Some(fields) = fields else { return false };
            let rnx_type = payload_rnx_type(ty, Some(structs)).unwrap_or_else(|| "Int".to_string());
            lower_tuple_param(name, &fields, &rnx_type, slots, lifts, rnx_params, rnx_args, prelude, needs_plain_fn)
        }
        RnxTy::Named { path, args } => {
            let base = path.last().cloned().unwrap_or_default();
            if let Some(tagged) = tagged_info(ty, enums, structs, opaques, trait_impls, 0) {
                let rnx_type = payload_rnx_type(ty, Some(structs)).unwrap_or_else(|| tagged.rnx_name.clone());
                return lower_tagged_param(&tagged, name, name, slots, lifts, rnx_params, rnx_args, prelude, needs_plain_fn, needs_byte_buffer, &rnx_type, opaques);
            }
            let base_rnx_name = safe_rnx_name(&base);
            let base_opaque = args.is_empty().then(|| {
                let strict = find_opaque_path_strict(opaques, path, args);
                strict.filter(|info| info.rnx_name == base_rnx_name)
                    .or_else(|| opaques.values().find(|info| {
                        info.rnx_name == base_rnx_name && info.generic_types.is_empty()
                    }))
            }).flatten();
            if let Some(info) = base_opaque {
                slots.push((name.to_string(), Slot::Int));
                lifts.push(format!("std::ptr::read(({name} as usize) as *const {})", opaque_pointee(path, info, args, enums, structs, opaques)));
                rnx_params.push(format!("{name}: {}", resolved_opaque_class_name(&info.rnx_name, opaques)));
                rnx_args.push(format!("{name}.handle"));
                *needs_plain_fn = true;
                let short = path.last().map(String::as_str).unwrap_or(name);
                if !trait_impls.iter().any(|(tr, ty)| tr == "Copy" && ty == short) {
                    consumed.push(name.to_string());
                }
                return true;
            }
            if let Some(info) = struct_for(ty, structs) {
                let rendered: Vec<String> = args.iter().filter_map(|arg| qualified_rust_ty(arg, enums, structs, opaques)).collect();
                if rendered.len() != args.len() {
                    return false;
                }
                let generics = if !args.is_empty() {
                    format!("::<{}>", rendered.join(", "))
                } else {
                    String::new()
                };
                let Some(lift) = lower_struct_literal(
                    name, name, &info.rust_path, &generics, &info.fields, info.convert.as_ref(),
                    slots, rnx_args, prelude, buffer_types, structs, enums, opaques, trait_impls,
                    needs_plain_fn, needs_byte_buffer,
                ) else {
                    return false;
                };
                lifts.push(lift);
                rnx_params.push(format!("{name}: {}", info.rnx_name));
                *needs_plain_fn = true;
                return true;
            }
            if let Some(info) = find_opaque_path_strict(opaques, path, args)
                .or_else(|| args.is_empty().then(|| opaques.values().find(|info| info.rnx_name == base_rnx_name && info.generic_types.is_empty())).flatten())
                .or_else(|| find_opaque_path(opaques, path, args))
            {
                slots.push((name.to_string(), Slot::Int));
                lifts.push(format!("std::ptr::read(({name} as usize) as *const {})", opaque_pointee(path, info, args, enums, structs, opaques)));
                rnx_params.push(format!("{name}: {}", resolved_opaque_class_name(&info.rnx_name, opaques)));
                rnx_args.push(format!("{name}.handle"));
                *needs_plain_fn = true;
                let short = path.last().map(String::as_str).unwrap_or(name);
                if !trait_impls.iter().any(|(tr, ty)| tr == "Copy" && ty == short) {
                    consumed.push(name.to_string());
                }
                return true;
            }
            false
        }
        RnxTy::Vec(inner) => {
            if let Some(kind) = tuple_vec_result(inner, enums, structs, opaques, trait_impls) {
                let view = match &kind {
                    PayloadKind::TupleVec { view, .. } => view.clone(),
                    _ => return false,
                };
                let handle = format!("{name}_tuple_vec_handle");
                prelude.push(format!("let {handle}: Int = {name}.handle()"));
                slots.push((handle.clone(), Slot::Int));
                lifts.push(format!("unsafe {{ {} }}", payload_from_bits(&kind, &handle)));
                rnx_params.push(format!("{name}: {view}"));
                rnx_args.push(handle);
                buffer_types.insert(view);
                return true;
            }
            if let RnxTy::Named { args, .. } = inner.as_ref() {
                if args.is_empty() {
                    if let Some(info) = enum_for(inner.as_ref(), enums) {
                        if !info.variants.is_empty() && info.variants.iter().all(|(_, fields)| fields.is_empty()) {
                            let handle = format!("{name}_handle");
                            let arms = info.variants.iter().enumerate().map(|(index, (variant, _))| {
                                format!("{index} => {}::{variant}", info.rust_path)
                            }).collect::<Vec<_>>().join(", ");
                            let fallback = format!("{}::{}", info.rust_path, info.variants[0].0);
                            prelude.push(format!("let {handle}: Int = {name}.handle()"));
                            slots.push((handle.clone(), Slot::Int));
                            lifts.push(format!(
                                "{}.iter().copied().map(|__tag| match __tag {{ {arms}, _ => {fallback} }}).collect()",
                                buffer_read("i64", &handle)
                            ));
                            rnx_params.push(format!("{name}: UInt64View"));
                            rnx_args.push(handle);
                            buffer_types.insert("UInt64View".to_string());
                            return true;
                        }
                    }
                }
            }
            if rust_scalar(inner).is_some() && numeric_view(inner).is_none() {
                let (rust_ty, _, _) = rust_scalar(inner).unwrap();
                let len = format!("{name}_len");
                let cap = format!("{name}_cap");
                slots.push((name.to_string(), Slot::Int));
                slots.push((len.clone(), Slot::Int));
                slots.push((cap.clone(), Slot::Int));
                lifts.push(format!(
                    "Vec::from_raw_parts({name} as *mut {rust_ty}, {len} as usize, {cap} as usize)"
                ));
                rnx_params.push(format!("{name}: Int"));
                rnx_params.push(format!("{len}: Int"));
                rnx_params.push(format!("{cap}: Int"));
                rnx_args.push(name.to_string());
                rnx_args.push(len);
                rnx_args.push(cap);
                return true;
            }
            false
        }
        RnxTy::Option(inner) if rust_scalar(inner).is_some() => {
            let tag = format!("{name}_tag");
            let val = format!("{name}_val");
            let (rust_ty, slot, _) = rust_scalar(inner).unwrap();
            let float = slot == Slot::Float;
            slots.push((tag.clone(), Slot::Int));
            slots.push((val.clone(), slot));
            lifts.push(format!(
                "if {tag} == 0 {{ None }} else {{ Some({}) }}",
                scalar_expr(&val, rust_ty)
            ));
            prelude.push(format!("let {tag} = 0"));
            prelude.push(format!("if {name} == null {{ {tag} = 0 }} else {{ {tag} = 1 }}"));
            // A bare `??` keeps the nullable slot's tag bits, which a foreign call
            // passes through verbatim. Arithmetic forces a plain numeric local.
            let (local_ty, zero, one) = if float { ("Float", "0.0", "1.0") } else { ("Int", "0", "1") };
            prelude.push(format!("let {val}: {local_ty} = ({name} ?? {zero}) * {one}"));
            rnx_params.push(format!("{name}: {}", if float { "Float?" } else { "Int?" }));
            rnx_args.push(tag);
            rnx_args.push(val);
            return true;
        }
        RnxTy::Option(inner) => {
            let RnxTy::Named { path, args } = inner.as_ref() else { return false };
            let base = path.last().map(String::as_str).unwrap_or("");
            if find_opaque_path(opaques, path, args).is_none()
                && enum_for(inner, enums).is_none()
                && struct_for(inner, structs).is_none()
            {
                return false;
            }
            let Some(layout) = payload_layout(inner, enums, structs, opaques, trait_impls, 0) else {
                return false;
            };
            if !matches!(layout.kind, PayloadKind::Opaque { .. } | PayloadKind::Tagged { .. } | PayloadKind::Struct { .. }) {
                return false;
            }
            let tag = format!("{name}_tag");
            let handle = format!("{name}_handle");
            prelude.push(format!("let {tag}: Int = 0"));
            prelude.push(format!("if {name} != null {{ {tag} = 1 }}"));
            let rust_value = match &layout.kind {
                PayloadKind::Opaque { rust_path, .. } => {
                    prelude.push(format!("let {handle}: Int = 0"));
                    prelude.push(format!("if {name} != null {{ {handle} = {name}.handle }}"));
                    consumed.push(name.to_string());
                    format!("std::ptr::read(({handle} as usize) as *const {rust_path})")
                }
                _ => {
                    let mut counter = 0usize;
                    let bits = rnx_param_bits(
                        &layout.kind,
                        &format!("({name} ?? {})", zero_payload_with_opaques(&layout.kind, opaques)),
                        name,
                        &mut counter,
                        prelude,
                        opaques,
                    );
                    prelude.push(format!("let {handle}: Int = 0"));
                    prelude.push(format!("if {name} != null {{ {handle} = {bits} }}"));
                    *needs_byte_buffer = true;
                    rust_param_value(&layout.kind, &handle)
                }
            };
            slots.push((tag.clone(), Slot::Int));
            slots.push((handle.clone(), Slot::Int));
            lifts.push(format!("if {tag} == 0 {{ None }} else {{ Some({rust_value}) }}"));
            rnx_params.push(format!("{name}: {}?", layout.rnx_type));
            rnx_args.push(tag);
            rnx_args.push(handle);
            *needs_plain_fn = true;
            return true;
        }
        _ => false,
    };
    if matched {
        return true;
    }
    if let Some((elem_ty, storage)) = payload_slice_shape(ty)
        && let Some(elem) = payload_layout(elem_ty, enums, structs, opaques, trait_impls, 0)
    {
        let rnx_type = format!("Array<{}>", elem.rnx_type);
        let clears_opaque = matches!(elem.kind, PayloadKind::Opaque { .. });
        let kind = PayloadKind::PayloadSlice { elem: Box::new(elem), storage };
        let mut counter = 0usize;
        let handle = rnx_param_bits_in_scope(&kind, name, name, &mut counter, prelude, opaques, true);
        let slot_name = format!("{name}_slice");
        prelude.push(format!("let {slot_name}: Int = {handle}"));
        slots.push((slot_name.clone(), Slot::Int));
        rnx_params.push(format!("{name}: {rnx_type}"));
        rnx_args.push(slot_name.clone());
        lifts.push(rust_param_value(&kind, &slot_name));
        buffer_types.insert("ByteBuffer".to_string());
        *needs_byte_buffer = true;
        *needs_plain_fn = true;
        if clears_opaque {
            consumed.push(format!(
                "for __rnx_idx in 0..{name}.length() {{\n    let __rnx_consumed = {name}[__rnx_idx]\n    __rnx_consumed.handle = 0\n}}"
            ));
        }
        return true;
    }
    false
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum PayloadKind {
    Unit,
    Scalar { rust_ty: String, float: bool },
    String,
    BorrowedString,
    Buffer { rust_ty: String, view: String, owned: bool },
    Opaque { rust_path: String, rnx_name: String },
    BorrowedOpaque { rust_path: String, rnx_name: String, copy_expr: String },
    BorrowedHandle { rust_path: String, rnx_name: String },
    Tagged { info: TaggedInfo },
    Optional { inner: Box<PayloadLayout> },
    Struct { rust_path: String, rnx_name: String, fields: Vec<(String, PayloadLayout)>, convert: Option<StructConversion> },
    BorrowedStruct { rust_path: String, rnx_name: String, fields: Vec<(String, PayloadLayout)> },
    Tuple { fields: Vec<(String, PayloadLayout)> },
    TupleVec { rust_ty: String, view: String, stride: usize, field_from_bits: Vec<String>, field_to_bits: Vec<String>, owned: bool },
    PayloadSlice { elem: Box<PayloadLayout>, storage: SliceStorage },
    Convert { inner: Box<PayloadKind>, to_rust: String, from_rust: String },
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct PayloadLayout {
    kind: PayloadKind,
    rnx_type: String,
}

fn struct_field_payload(field: &StructField) -> PayloadKind {
    match &field.kind {
        StructFieldKind::Scalar { rust_ty } => PayloadKind::Scalar {
            rust_ty: rust_ty.clone(), float: rust_ty == "f32" || rust_ty == "f64",
        },
        StructFieldKind::BitFlags { rust_path, bits_rust } => PayloadKind::Convert {
            inner: Box::new(PayloadKind::Scalar { rust_ty: bits_rust.clone(), float: false }),
            to_rust: format!("{rust_path}::from_bits_truncate(({{value}}) as _)"),
            from_rust: "({value}).bits()".to_string(),
        },
        StructFieldKind::Convert { conv } => conv.payload(),
        StructFieldKind::Array { rust_ty, view, len } => PayloadKind::Convert {
            inner: Box::new(PayloadKind::Buffer {
                rust_ty: rust_ty.clone(), view: view.clone(), owned: true,
            }),
            to_rust: array_lift_expr("{value}", rust_ty, *len),
            from_rust: "({value}).to_vec()".to_string(),
        },
        StructFieldKind::EnumSlice { plan, owned } => {
            let tagify = format!(
                "{{ let __tags: Vec<{}> = ({{value}}).iter().map(|__v| match __v {{ {}, _ => 0 }}).collect(); __tags }}",
                plan.tag_rust, plan.reverse_arms
            );
            PayloadKind::Convert {
                inner: Box::new(PayloadKind::Buffer {
                    rust_ty: plan.tag_rust.clone(), view: plan.view.clone(), owned: *owned,
                }),
                to_rust: enum_slice_lift(plan, "{value}"),
                from_rust: tagify,
            }
        }
        StructFieldKind::String => PayloadKind::String,
        StructFieldKind::BorrowedString => PayloadKind::BorrowedString,
        StructFieldKind::StringPairSlice { value_rust, value_float } => {
            let from_bits = if *value_float {
                format!("f64::from_bits((__raw[1]) as u64) as {value_rust}")
            } else if value_rust == "bool" {
                "(__raw[1]) != 0".to_string()
            } else {
                format!("(__raw[1]) as {value_rust}")
            };
            let to_bits = if *value_float {
                "__v.1.toBits()".to_string()
            } else if value_rust == "bool" {
                "if __v.1 { 1 } else { 0 }".to_string()
            } else {
                "__v.1".to_string()
            };
            PayloadKind::TupleVec {
                rust_ty: "i64".to_string(),
                view: "UInt64View".to_string(),
                stride: 2,
                field_from_bits: vec![
                    "unsafe { std::str::from_utf8_unchecked(std::slice::from_raw_parts(rnx_bytes_data(__raw[0] as *mut u8), rnx_bytes_len(__raw[0] as *mut u8) as usize)) }".to_string(),
                    from_bits,
                ],
                field_to_bits: vec!["__v.0".to_string(), to_bits],
                owned: false,
            }
        }
        StructFieldKind::View { rust_ty, view, owned } => PayloadKind::Buffer {
            rust_ty: rust_ty.clone(), view: view.clone(), owned: *owned,
        },
        StructFieldKind::TupleView { view, stride, field_from_bits, field_to_bits } => PayloadKind::TupleVec {
            rust_ty: "i64".to_string(), view: view.clone(), stride: *stride,
            field_from_bits: field_from_bits.clone(), field_to_bits: field_to_bits.clone(), owned: true,
        },
        StructFieldKind::Opaque { rust_path } => PayloadKind::Opaque {
            rust_path: rust_path.clone(), rnx_name: field.rnx_type.clone(),
        },
        StructFieldKind::BorrowedOpaque { rust_path } => PayloadKind::BorrowedHandle {
            rust_path: rust_path.clone(), rnx_name: field.rnx_type.clone(),
        },
        StructFieldKind::Tagged { info } => PayloadKind::Tagged { info: info.clone() },
        StructFieldKind::Optional { inner } => {
            let inner_rnx = field.rnx_type
                .strip_prefix("Option<")
                .and_then(|rest| rest.strip_suffix('>'))
                .unwrap_or(&field.rnx_type)
                .trim_end_matches('?')
                .to_string();
            PayloadKind::Optional {
                inner: Box::new(PayloadLayout {
                    kind: struct_field_payload(&StructField {
                        name: String::new(), rnx_type: inner_rnx.clone(), slot: Slot::Int,
                        kind: (**inner).clone(),
                    }),
                    rnx_type: inner_rnx,
                }),
            }
        },
        StructFieldKind::Struct { rust_path, fields } => PayloadKind::Struct {
            rust_path: rust_path.clone(), rnx_name: field.rnx_type.clone(), convert: None,
            fields: fields.iter().map(|inner| (inner.name.clone(), PayloadLayout {
                kind: struct_field_payload(inner), rnx_type: inner.rnx_type.clone(),
            })).collect(),
        },
        StructFieldKind::BorrowedStruct { rust_path, fields } => PayloadKind::BorrowedStruct {
            rust_path: rust_path.clone(), rnx_name: field.rnx_type.clone(),
            fields: fields.iter().map(|inner| (inner.name.clone(), PayloadLayout {
                kind: struct_field_payload(inner), rnx_type: inner.rnx_type.clone(),
            })).collect(),
        },
        StructFieldKind::Tuple { fields } => PayloadKind::Tuple {
            fields: fields.iter().enumerate().map(|(i, inner)| (format!("f{i}"), PayloadLayout {
                kind: struct_field_payload(inner), rnx_type: inner.rnx_type.clone(),
            })).collect(),
        },
        StructFieldKind::PayloadSlice { elem_rnx, elem, storage } => PayloadKind::PayloadSlice {
            elem: Box::new(PayloadLayout {
                kind: struct_field_payload(&StructField {
                    name: String::new(), rnx_type: elem_rnx.clone(), slot: Slot::Int,
                    kind: (**elem).clone(),
                }),
                rnx_type: elem_rnx.clone(),
            }),
            storage: *storage,
        },
    }
}

fn payload_layout(
    ty: &RnxTy,
    enums: &BTreeMap<String, EnumInfo>,
    structs: &BTreeMap<String, StructInfo>,
    opaques: &BTreeMap<String, OpaqueInfo>,
    trait_impls: &BTreeSet<(String, String)>,
    depth: usize,
) -> Option<PayloadLayout> {
    if depth > MAX_PAYLOAD_DEPTH { return None; }
    if matches!(ty, RnxTy::Unit) {
        return Some(PayloadLayout { kind: PayloadKind::Unit, rnx_type: "Int".to_string() });
    }
    if let Some((rust_ty, _, rnx_ty)) = rust_scalar(ty) {
        return Some(PayloadLayout {
            kind: PayloadKind::Scalar { rust_ty: rust_ty.to_string(), float: rust_ty == "f32" || rust_ty == "f64" },
            rnx_type: rnx_ty.to_string(),
        });
    }
    if let Some(conv) = bitflags_conversion(ty, structs)
        .filter(|_| enum_for(ty, enums).is_none())
        .or_else(|| std_scalar_conversion(ty))
    {
        return Some(PayloadLayout { kind: conv.payload(), rnx_type: conv.rnx_type });
    }
    if let Some((rust_ty, view)) = cow_numeric_slice(ty) {
        return Some(PayloadLayout {
            kind: PayloadKind::Convert {
                inner: Box::new(PayloadKind::Buffer {
                    rust_ty: rust_ty.to_string(), view: view.to_string(), owned: true,
                }),
                to_rust: "std::borrow::Cow::Owned({value})".to_string(),
                from_rust: "({value}).into_owned()".to_string(),
            },
            rnx_type: view.to_string(),
        });
    }
    if let Some((rust_ty, view, len)) = fixed_numeric_array(ty) {
        return Some(PayloadLayout {
            kind: PayloadKind::Convert {
                inner: Box::new(PayloadKind::Buffer {
                    rust_ty: rust_ty.to_string(), view: view.to_string(), owned: true,
                }),
                to_rust: array_lift_expr("{value}", rust_ty, len),
                from_rust: "({value}).to_vec()".to_string(),
            },
            rnx_type: view.to_string(),
        });
    }
    if let Some((rust_ty, _)) = numeric_vec(ty) {
        let (_, view) = numeric_view(ty).or_else(|| match ty { RnxTy::Vec(inner) => numeric_view(inner), _ => None })?;
        return Some(PayloadLayout {
            kind: PayloadKind::Buffer { rust_ty: rust_ty.to_string(), view: view.to_string(), owned: true },
            rnx_type: view.to_string(),
        });
    }
    match ty {
        RnxTy::Str => return Some(PayloadLayout { kind: PayloadKind::String, rnx_type: "String".to_string() }),
        RnxTy::Ref { inner, .. } if matches!(inner.as_ref(), RnxTy::Str) => {
            return Some(PayloadLayout { kind: PayloadKind::String, rnx_type: "String".to_string() });
        }
        RnxTy::Ref { inner, .. } if std_scalar_conversion(inner).is_some_and(|conv| matches!(conv.inner, PayloadKind::String)) => {
            if let Some(conv) = std_scalar_conversion(inner) {
                return Some(PayloadLayout { kind: conv.payload(), rnx_type: conv.rnx_type });
            }
        }
        RnxTy::Ref { inner, .. } if struct_for(inner, structs).is_some() => {
            let rust_path = struct_for(inner, structs)?.rust_path.clone();
            let layout = payload_layout(inner, enums, structs, opaques, trait_impls, depth + 1)?;
            let PayloadKind::Struct { rnx_name, fields, .. } = layout.kind else { return None };
            return Some(PayloadLayout {
                kind: PayloadKind::BorrowedStruct { rust_path, rnx_name, fields },
                rnx_type: layout.rnx_type,
            });
        }
        RnxTy::Option(inner) if matches!(inner.as_ref(), RnxTy::Str)
            || matches!(inner.as_ref(), RnxTy::Ref { inner: nested, .. } if matches!(nested.as_ref(), RnxTy::Str)) =>
        {
            return Some(PayloadLayout { kind: PayloadKind::String, rnx_type: "String?".to_string() });
        }
        RnxTy::Option(inner) => {
            let inner_layout = payload_layout(inner, enums, structs, opaques, trait_impls, depth + 1)?;
            if !matches!(inner_layout.kind,
                PayloadKind::Opaque { .. } | PayloadKind::BorrowedOpaque { .. } | PayloadKind::BorrowedHandle { .. }
                | PayloadKind::Tagged { .. } | PayloadKind::Struct { .. } | PayloadKind::BorrowedStruct { .. }
                | PayloadKind::Scalar { .. } | PayloadKind::Convert { .. } | PayloadKind::PayloadSlice { .. }
                | PayloadKind::Tuple { .. })
            {
                return None;
            }
            let info = tagged_info(ty, enums, structs, opaques, trait_impls, depth + 1)?;
            let rnx_type = if matches!(inner_layout.kind, PayloadKind::PayloadSlice { .. }) {
                format!("{}?", inner_layout.rnx_type)
            } else {
                payload_rnx_type(ty, Some(structs))?
            };
            return Some(PayloadLayout { kind: PayloadKind::Tagged { info }, rnx_type });
        }
        RnxTy::Tuple(items) => {
            let payloads = items.iter().map(|item| {
                payload_layout(item, enums, structs, opaques, trait_impls, depth + 1)
            }).collect::<Option<Vec<_>>>()?;
            return Some(PayloadLayout {
                kind: PayloadKind::Tuple { fields: named_payloads(&payloads) },
                rnx_type: payload_rnx_type(ty, Some(structs))?,
            });
        }
        RnxTy::Result(..) => {
            let info = tagged_info(ty, enums, structs, opaques, trait_impls, depth + 1)?;
            let rnx_type = payload_rnx_type(ty, Some(structs))?;
            return Some(PayloadLayout { kind: PayloadKind::Tagged { info }, rnx_type });
        }
        RnxTy::Named { path, args } => {
            let name = path.last().map(String::as_str).unwrap_or("");
            if name == "String" {
                return Some(PayloadLayout { kind: PayloadKind::String, rnx_type: "String".to_string() });
            }
            if let Some(info) = find_opaque_path(opaques, path, args) {
                return Some(PayloadLayout {
                    kind: PayloadKind::Opaque { rust_path: info.rust_path.clone(), rnx_name: info.rnx_name.clone() },
                    rnx_type: resolved_opaque_class_name(&info.rnx_name, opaques),
                });
            }
            if let Some(info) = enum_for(ty, enums) {
                let tagged = tagged_info(ty, enums, structs, opaques, trait_impls, depth + 1)?;
                let mut rnx_type = info.rnx_name.clone();
                if !info.type_params.is_empty()
                    && args.len() == info.type_params.len()
                    && let Some(arg_tys) = args.iter().map(|arg| payload_rnx_type(arg, Some(structs))).collect::<Option<Vec<_>>>()
                {
                    rnx_type = format!("{}<{}>", info.rnx_name, arg_tys.join(", "));
                }
                return Some(PayloadLayout {
                    kind: PayloadKind::Tagged { info: tagged },
                    rnx_type,
                });
            }
            if let Some(info) = struct_for(ty, structs) {
                if let Some(opaque) = opaques.values().find(|candidate| candidate.rnx_name == info.rnx_name) {
                    return Some(PayloadLayout {
                        kind: PayloadKind::Opaque {
                            rust_path: opaque.rust_path.clone(),
                            rnx_name: opaque.rnx_name.clone(),
                        },
                        rnx_type: resolved_opaque_class_name(&opaque.rnx_name, opaques),
                    });
                }
                let fields = info.fields.iter().map(|field| {
                    (field.name.clone(), PayloadLayout {
                        kind: struct_field_payload(field),
                        rnx_type: field.rnx_type.clone(),
                    })
                }).collect();
                return Some(PayloadLayout {
                    kind: PayloadKind::Struct {
                        rust_path: info.rust_path.clone(), rnx_name: info.rnx_name.clone(),
                        fields, convert: info.convert.clone(),
                    },
                    rnx_type: info.rnx_name.clone(),
                });
            }
        }
        RnxTy::Slice(inner) => {
            if let Some((rust_ty, view)) = numeric_slice(ty) {
                return Some(PayloadLayout {
                    kind: PayloadKind::Buffer { rust_ty: rust_ty.to_string(), view: view.to_string(), owned: false },
                    rnx_type: view.to_string(),
                });
            }
            let _ = inner;
        }
        RnxTy::Ref { inner, .. } => {
            if let RnxTy::Named { path, args } = inner.as_ref() {
                let name = path.last().map(String::as_str).unwrap_or("");
                if let Some(info) = find_opaque_path(opaques, path, args) {
                    let short = name.rsplit("::").next().unwrap_or(name).to_string();
                    let is_copy = trait_impls.iter().any(|(trait_name, ty)| {
                        trait_name == "Copy" && ty == &short
                    });
                    let is_clone = trait_impls.iter().any(|(trait_name, ty)| {
                        trait_name == "Clone" && ty == &short
                    });
                    let kind = if is_copy {
                        PayloadKind::BorrowedOpaque {
                            rust_path: info.rust_path.clone(),
                            rnx_name: info.rnx_name.clone(),
                            copy_expr: "std::ptr::read({value})".to_string(),
                        }
                    } else if is_clone {
                        PayloadKind::BorrowedOpaque {
                            rust_path: info.rust_path.clone(),
                            rnx_name: info.rnx_name.clone(),
                            copy_expr: "({value}).clone()".to_string(),
                        }
                    } else {
                        PayloadKind::BorrowedHandle {
                            rust_path: info.rust_path.clone(),
                            rnx_name: info.rnx_name.clone(),
                        }
                    };
                    return Some(PayloadLayout { kind, rnx_type: info.rnx_name.clone() });
                }
            }
            if let Some((rust_ty, view)) = numeric_slice(ty) {
                return Some(PayloadLayout {
                    kind: PayloadKind::Buffer { rust_ty: rust_ty.to_string(), view: view.to_string(), owned: false },
                    rnx_type: view.to_string(),
                });
            }
            let _ = inner;
        }
        _ => {}
    }
    if let Some((elem_ty, storage)) = payload_slice_shape(ty)
        && depth < MAX_PAYLOAD_DEPTH
    {
        if let Some(elem) = payload_layout(elem_ty, enums, structs, opaques, trait_impls, depth + 1) {
            return Some(PayloadLayout {
                rnx_type: format!("Array<{}>", elem.rnx_type),
                kind: PayloadKind::PayloadSlice { elem: Box::new(elem), storage },
            });
        }
    }
    None
}

fn unlowerable_enum_variant(
    ty: &RnxTy,
    enums: &BTreeMap<String, EnumInfo>,
    structs: &BTreeMap<String, StructInfo>,
    opaques: &BTreeMap<String, OpaqueInfo>,
    trait_impls: &BTreeSet<(String, String)>,
    depth: usize,
) -> Option<String> {
    if depth > MAX_PAYLOAD_DEPTH {
        return None;
    }
    match ty {
        RnxTy::Named { path: _, args } => {
            if let Some(info) = enum_for(ty, enums) {
                for (variant, fields) in &info.variants {
                    for field in fields {
                        let mut ty = field.clone();
                        if !args.is_empty() {
                            substitute_ty(&mut ty, &info.type_params, args);
                        }
                        if let Some(found) = unlowerable_enum_variant(
                            &ty, enums, structs, opaques, trait_impls, depth + 1,
                        ) {
                            return Some(found);
                        }
                        if payload_layout(&ty, enums, structs, opaques, trait_impls, depth + 1).is_none() {
                            return Some(format!("{}::{}", info.rnx_name, variant));
                        }
                    }
                }
            }
            for arg in args {
                if let Some(found) = unlowerable_enum_variant(
                    arg, enums, structs, opaques, trait_impls, depth + 1,
                ) {
                    return Some(found);
                }
            }
        }
        RnxTy::Result(ok, err) => {
            for inner in [ok.as_ref(), err.as_ref()] {
                if let Some(found) = unlowerable_enum_variant(
                    inner, enums, structs, opaques, trait_impls, depth + 1,
                ) {
                    return Some(found);
                }
            }
        }
        RnxTy::Tuple(items) => {
            for item in items {
                if let Some(found) = unlowerable_enum_variant(
                    item, enums, structs, opaques, trait_impls, depth + 1,
                ) {
                    return Some(found);
                }
            }
        }
        RnxTy::Option(inner) | RnxTy::Vec(inner) | RnxTy::Slice(inner) | RnxTy::Array(inner, _)
        | RnxTy::Future(inner) | RnxTy::Iterator(inner) | RnxTy::Ref { inner, .. } | RnxTy::Ptr { inner, .. } => {
            return unlowerable_enum_variant(inner, enums, structs, opaques, trait_impls, depth + 1);
        }
        _ => {}
    }
    None
}

fn needs_elem_buffer(kind: &PayloadKind) -> bool {
    matches!(
        kind,
        PayloadKind::Tagged { .. }
            | PayloadKind::Struct { .. }
            | PayloadKind::BorrowedStruct { .. }
            | PayloadKind::Tuple { .. }
            | PayloadKind::Optional { .. }
    ) || payload_slot_count(kind) > 1
}

fn payload_elem_to_bits(elem: &PayloadLayout, item: &str) -> String {
    if needs_elem_buffer(&elem.kind) {
        let slots = payload_slot_count(&elem.kind);
        let writes = field_writes(&[("0".to_string(), elem.clone())], &[item.to_string()], 0);
        format!(
            "{{ let __ebuf = rnx_bytes_alloc({} * 8); \
             if __ebuf.is_null() {{ rnx_panic(b\"byte buffer out of memory\\0\".as_ptr(), 25) }} \
             let slots = rnx_bytes_data(__ebuf) as *mut i64; {}; __ebuf as i64 }}",
            slots,
            writes.join("; ")
        )
    } else {
        payload_to_bits(&elem.kind, item)
    }
}

fn payload_to_bits(kind: &PayloadKind, value: &str) -> String {
    match kind {
        PayloadKind::Unit => "0".to_string(),
        PayloadKind::Scalar { float: true, rust_ty } if rust_ty == "f32" => {
            format!("(({value}) as f64).to_bits() as i64")
        }
        PayloadKind::Scalar { float: true, .. } => format!("({value}).to_bits() as i64"),
        PayloadKind::Scalar { .. } => format!("({value}) as i64"),
        PayloadKind::String | PayloadKind::BorrowedString => format!(
            "{{ let text = {value}; let bytes = text.as_bytes(); \
             let h = rnx_bytes_alloc(bytes.len() as i64); \
             if h.is_null() {{ rnx_panic(b\"string buffer out of memory\\0\".as_ptr(), 27) }} \
             std::ptr::copy_nonoverlapping(bytes.as_ptr(), rnx_bytes_data(h), bytes.len()); h as i64 }}"
        ),
        PayloadKind::Buffer { rust_ty, .. } => format!(
            "{{ let value = {value}; let byte_len = value.len() * std::mem::size_of::<{rust_ty}>(); \
             let h = rnx_bytes_alloc(byte_len as i64); \
             if h.is_null() {{ rnx_panic(b\"byte buffer out of memory\\0\".as_ptr(), 25) }} \
             std::ptr::copy_nonoverlapping(value.as_ptr() as *const u8, rnx_bytes_data(h), byte_len); h as i64 }}"
        ),
        PayloadKind::Opaque { .. } => format!("Box::into_raw(Box::new({value})) as *mut u8 as i64"),
        PayloadKind::BorrowedOpaque { copy_expr, .. } => {
            format!("Box::into_raw(Box::new({})) as *mut u8 as i64", copy_expr.replace("{value}", value))
        }
        PayloadKind::BorrowedHandle { rust_path, .. } => {
            format!("({value}) as *const {rust_path} as i64")
        }
        PayloadKind::Tagged { .. } | PayloadKind::Struct { .. } | PayloadKind::BorrowedStruct { .. } | PayloadKind::Tuple { .. } => value.to_string(),
        PayloadKind::Optional { .. } => value.to_string(),
        PayloadKind::PayloadSlice { elem, storage } => {
            let iter = match storage {
                SliceStorage::Vec => format!("({value}).into_iter().enumerate()"),
                SliceStorage::Cow => format!("({value}).into_owned().into_iter().enumerate()"),
                SliceStorage::Slice => format!("({value}).iter().cloned().enumerate()"),
            };
            let elem_bits = payload_elem_to_bits(elem, "__item");
            format!(
                "{{ let __items = {iter}; let __vals: Vec<i64> = __items.map(|(_, __item)| {elem_bits}).collect(); \
                 let __byte_len = __vals.len() * 8; \
                 let __h = rnx_bytes_alloc(__byte_len as i64); \
                 if __h.is_null() {{ rnx_panic(b\"byte buffer out of memory\\0\".as_ptr(), 25) }} \
                 let __data = rnx_bytes_data(__h) as *mut i64; \
                 for (__i, __v) in __vals.iter().enumerate() {{ *__data.add(__i) = *__v; }} \
                 __h as i64 }}"
            )
        }
        PayloadKind::TupleVec { stride, field_to_bits, .. } => {
            let writes = field_to_bits.iter().enumerate().map(|(index, expr)| {
                format!("*data.add(__i * {stride} + {index}) = {expr};")
            }).collect::<Vec<_>>().join(" ");
            format!(
                "{{ let value = {value}; let byte_len = value.len() * {stride} * 8; \
                 let h = rnx_bytes_alloc(byte_len as i64); \
                 if h.is_null() {{ rnx_panic(b\"byte buffer out of memory\\0\".as_ptr(), 25) }} \
                 let data = rnx_bytes_data(h) as *mut i64; \
                 for (__i, __v) in value.iter().enumerate() {{ {writes} }} h as i64 }}"
            )
        }
        PayloadKind::Convert { inner, from_rust, .. } => {
            payload_to_bits(inner, &from_rust.replace("{value}", value))
        }
    }
}

fn payload_from_bits(kind: &PayloadKind, bits: &str) -> String {
    match kind {
        PayloadKind::Unit => "()".to_string(),
        PayloadKind::Scalar { rust_ty, .. } if rust_ty == "bool" => format!("({bits}) != 0"),
        PayloadKind::Scalar { rust_ty, .. } if rust_ty == "char" => format!("char::from_u32(({bits}) as u32).unwrap_or('\\u{{fffd}}')"),
        PayloadKind::Scalar { rust_ty, float: true } => format!("f64::from_bits(({bits}) as u64) as {rust_ty}"),
        PayloadKind::Scalar { rust_ty, .. } => format!("({bits}) as {rust_ty}"),
        PayloadKind::String => format!(
            "String::from_utf8_lossy(std::slice::from_raw_parts(({bits} as usize) as *const u8, rnx_bytes_len({bits} as *mut u8) as usize)).into_owned()"
        ),
        PayloadKind::BorrowedString => format!(
            "unsafe {{ std::str::from_utf8_unchecked(std::slice::from_raw_parts(rnx_bytes_data(({bits}) as *mut u8), rnx_bytes_len(({bits}) as *mut u8) as usize)) }}"
        ),
        PayloadKind::Buffer { rust_ty, owned, .. } => {
            let read = format!(
                "std::slice::from_raw_parts(rnx_bytes_data({bits} as *mut u8) as *const {rust_ty}, rnx_bytes_len({bits} as *mut u8) as usize / std::mem::size_of::<{rust_ty}>())"
            );
            if *owned { format!("{read}.to_vec()") } else { read }
        }
        PayloadKind::Opaque { rust_path, .. } => format!("unsafe {{ *Box::from_raw(({bits}) as *mut {rust_path}) }}"),
        PayloadKind::BorrowedOpaque { rust_path, copy_expr, .. } => {
            let read = format!("unsafe {{ *Box::from_raw(({bits}) as *mut {rust_path}) }}");
            copy_expr.replace("{value}", &read)
        }
        PayloadKind::BorrowedHandle { rust_path, .. } => {
            format!("unsafe {{ &*(({bits}) as *const {rust_path}) }}")
        }
        PayloadKind::Tagged { .. } | PayloadKind::Struct { .. } | PayloadKind::BorrowedStruct { .. }
        | PayloadKind::Tuple { .. } | PayloadKind::PayloadSlice { .. } => bits.to_string(),
        PayloadKind::Optional { .. } => "None".to_string(),
        PayloadKind::TupleVec { stride, field_from_bits, .. } => {
            format!(
                "{{ let raw = std::slice::from_raw_parts(rnx_bytes_data({bits} as *mut u8) as *const i64, \
                 rnx_bytes_len({bits} as *mut u8) as usize / 8); \
                 raw.chunks({stride}).map(|__raw| ({})).collect::<Vec<_>>() }}",
                field_from_bits.join(", ")
            )
        }
        PayloadKind::Convert { inner, to_rust, .. } => {
            to_rust.replace("{value}", &payload_from_bits(inner, bits)).replace("{param}", "payload")
        }
    }
}

fn payload_to_rnx_slot(kind: &PayloadKind, value: &str) -> String {
    match kind {
        PayloadKind::Unit => "0".to_string(),
        PayloadKind::Scalar { float: true, .. } => format!("{value}.toBits()"),
        PayloadKind::Scalar { rust_ty, .. } if rust_ty == "bool" => format!("if {value} {{ 1 }} else {{ 0 }}"),
        PayloadKind::Scalar { .. } => value.to_string(),
        PayloadKind::String | PayloadKind::BorrowedString => value.to_string(),
        PayloadKind::Buffer { .. } | PayloadKind::TupleVec { .. } => format!("{value}.handle()"),
        PayloadKind::Opaque { .. } | PayloadKind::BorrowedOpaque { .. } => format!("{value}.handle"),
        PayloadKind::BorrowedHandle { .. } => format!("{value}.handle"),
        PayloadKind::Tagged { .. } | PayloadKind::Struct { .. } | PayloadKind::BorrowedStruct { .. }
        | PayloadKind::Tuple { .. } | PayloadKind::PayloadSlice { .. } => value.to_string(),
        PayloadKind::Optional { .. } => value.to_string(),
        PayloadKind::Convert { inner, .. } => payload_to_rnx_slot(inner, value),
    }
}

fn payload_from_rnx_slot(kind: &PayloadKind, slot: &str, prelude: &mut Vec<String>, tmp: &str, opaques: &BTreeMap<String, OpaqueInfo>) -> String {
    payload_from_rnx_slot_named(kind, slot, prelude, tmp, opaques, None)
}

fn payload_from_rnx_slot_named(
    kind: &PayloadKind,
    slot: &str,
    prelude: &mut Vec<String>,
    tmp: &str,
    opaques: &BTreeMap<String, OpaqueInfo>,
    tuple_result: Option<&TupleResultInfo>,
) -> String {
    match kind {
        PayloadKind::Unit => slot.to_string(),
        PayloadKind::Scalar { float: true, .. } => format!("Float.fromBits({slot})"),
        PayloadKind::Scalar { rust_ty, .. } if rust_ty == "bool" => format!("{slot} != 0"),
        PayloadKind::Scalar { .. } => slot.to_string(),
        PayloadKind::String | PayloadKind::BorrowedString => {
            prelude.push(format!("let {tmp}_buf = new ByteBuffer({slot})"));
            format!("{tmp}_buf.readString(0, {tmp}_buf.length())")
        }
        PayloadKind::Buffer { view, .. } | PayloadKind::TupleVec { view, .. } => format!("{view}.fromHandle({slot})"),
        PayloadKind::Opaque { rnx_name, .. } | PayloadKind::BorrowedOpaque { rnx_name, .. }
        | PayloadKind::BorrowedHandle { rnx_name, .. } => opaque_wrap_expr(rnx_name, slot, opaques),
        PayloadKind::Tagged { info } if info.rnx_name == "Option" && info.variants.len() == 2 => {
            if let Some((_, fields)) = info.variants.get(1) {
                if let [layout] = fields.as_slice() {
                    let nullable_ty = if layout.rnx_type.ends_with('?') {
                        layout.rnx_type.clone()
                    } else {
                        format!("{}?", layout.rnx_type)
                    };
                    let buf = format!("{tmp}_buf");
                    let tag = format!("{tmp}_tag");
                    prelude.push(format!("let {buf} = new ByteBuffer({slot})"));
                    prelude.push(format!("let {tag} = {buf}.readInt64LE(0)"));
                    prelude.push(format!("let {tmp}: {nullable_ty} = null"));
                    let mut inner_lines = Vec::new();
                    let inner = format!("{buf}.readInt64LE(8)");
                    let expr = payload_from_rnx_slot(&layout.kind, &inner, &mut inner_lines, &format!("{tmp}_0"), opaques);
                    inner_lines.push(format!("{tmp} = {expr}"));
                    prelude.push(format!("if {tag} == 1 {{\n        {}\n    }}", inner_lines.join("\n        ")));
                    return tmp.to_string();
                }
            }
            "null".to_string()
        }
        PayloadKind::Tagged { info } => {
            let buf = format!("{tmp}_buf");
            prelude.push(format!("let {buf} = new ByteBuffer({slot})"));
            let tag = format!("{tmp}_tag");
            prelude.push(format!("let {tag} = {buf}.readInt64LE(0)"));
            let zero = zero_payload(kind);
            prelude.push(format!("let {tmp} = {zero}"));
            for (index, (variant, fields)) in info.variants.iter().enumerate() {
                let mut variant_lines: Vec<String> = Vec::new();
                let args: Vec<String> = fields.iter().enumerate().map(|(p, layout)| {
                    let inner = format!("{buf}.readInt64LE({})", (p + 1) * 8);
                    payload_from_rnx_slot(&layout.kind, &inner, &mut variant_lines, &format!("{tmp}_{p}"), opaques)
                }).collect();
                let expr = if args.is_empty() {
                    format!("{}.{}", info.rnx_name, variant)
                } else {
                    format!("{}.{}({})", info.rnx_name, variant, args.join(", "))
                };
                variant_lines.push(format!("{tmp} = {expr};"));
                prelude.push(format!("if {tag} == {index} {{\n        {}\n    }}", variant_lines.join("\n        ")));
            }
            tmp.to_string()
        },
        PayloadKind::Struct { rnx_name, fields, .. } | PayloadKind::BorrowedStruct { rnx_name, fields, .. } => {
            let buf = format!("{tmp}_buf");
            prelude.push(format!("let {buf} = new ByteBuffer({slot})"));
            let args = field_decodes(fields, &buf, 0, tmp, prelude, opaques);
            format!("{}({})", rnx_name.trim_end_matches('?'), args.join(", "))
        }
        PayloadKind::PayloadSlice { elem, .. } => {
            let buf = format!("{tmp}_arr_buf");
            let count = format!("{tmp}_arr_len");
            let out_var = format!("{tmp}_arr");
            let idx = format!("{tmp}_arr_i");
            let elem_type = tuple_result.map(|info| info.name.clone()).unwrap_or_else(|| tuple_type_name(&elem.rnx_type));
            prelude.push(format!("let {buf} = new ByteBuffer({slot})"));
            prelude.push(format!("let {count} = {buf}.length() / 8"));
            prelude.push(format!("let {out_var}: Array<{elem_type}> = []"));
            let mut loop_lines = Vec::new();
            let elem_slot = format!("{buf}.readInt64LE({idx} * 8)");
            let elem_val = if needs_elem_buffer(&elem.kind) {
                let ebuf = format!("{tmp}_ebuf");
                loop_lines.push(format!("let {ebuf} = new ByteBuffer({elem_slot})"));
                let decoded = field_decodes_named(
                    &[("0".to_string(), (**elem).clone())], &ebuf, 0, &format!("{tmp}_e"),
                    &mut loop_lines, opaques, Some(&elem_type),
                );
                decoded[0].clone()
            } else {
                payload_from_rnx_slot(&elem.kind, &elem_slot, &mut loop_lines, &format!("{tmp}_e"), opaques)
            };
            loop_lines.push(format!("{out_var}.push({elem_val})"));
            loop_lines.push(format!("{idx} = {idx} + 1"));
            prelude.push(format!("let {idx} = 0"));
            prelude.push(format!("while {idx} < {count} {{\n        {}\n    }}", loop_lines.join("\n        ")));
            out_var
        }
        PayloadKind::Optional { inner } => {
            let buf = format!("{tmp}_opt_buf");
            let tag = format!("{tmp}_opt_tag");
            prelude.push(format!("let {buf} = new ByteBuffer({slot})"));
            prelude.push(format!("let {tag} = {buf}.readInt64LE(0)"));
            let bits = format!("{buf}.readInt64LE(8)");
            let value = single_slot_from_rnx_bits(&inner.kind, &bits, tmp, prelude, opaques)
                .unwrap_or_else(|| "0".to_string());
            prelude.push(format!("let {tmp} = null"));
            prelude.push(format!("if {tag} != 0 {{ {tmp} = {value} }}"));
            tmp.to_string()
        }
        PayloadKind::Tuple { fields } => {
            let buf = format!("{tmp}_buf");
            prelude.push(format!("let {buf} = new ByteBuffer({slot})"));
            let values = fields.iter().enumerate().map(|(position, layout)| {
                let inner = format!("{buf}.readInt64LE({})", position * 8);
                payload_from_rnx_slot(&layout.1.kind, &inner, prelude, &format!("{tmp}_{position}"), opaques)
            }).collect::<Vec<_>>();
            format!("({})", values.join(", "))
        }
        PayloadKind::Convert { inner, .. } => {
            payload_from_rnx_slot(inner, slot, prelude, tmp, opaques)
        }
    }
}

fn zero_payload_with_opaques(kind: &PayloadKind, opaques: &BTreeMap<String, OpaqueInfo>) -> String {
    if let PayloadKind::Tagged { info } = kind
        && opaques.values().any(|opaque| {
            opaque.rnx_name == info.rnx_name
                || opaque.facade_name == info.rnx_name
                || opaque.rust_path == info.rust_path
        })
    {
        return format!("new {}(0)", info.rnx_name);
    }
    match kind {
        PayloadKind::Struct { rnx_name, fields, .. } | PayloadKind::BorrowedStruct { rnx_name, fields, .. } => {
            let args = fields.iter()
                .map(|(_, field)| zero_payload_with_opaques(&field.kind, opaques))
                .collect::<Vec<_>>().join(", ");
            format!("{}({args})", rnx_name.trim_end_matches('?'))
        }
        PayloadKind::Tuple { fields } => {
            let args = fields.iter()
                .map(|field| zero_payload_with_opaques(&field.1.kind, opaques))
                .collect::<Vec<_>>().join(", ");
            format!("{}({args})", tuple_payload_name(fields))
        }
        PayloadKind::Convert { inner, from_rust, .. } if from_rust.contains("into_owned") => {
            let class = opaques.values()
                .find(|info| info.rnx_name.ends_with("Cow") || info.facade_name.ends_with("Cow"))
                .map(|info| info.rnx_name.clone())
                .unwrap_or_else(|| "Cow".to_string());
            format!("new {class}(0)")
        }
        PayloadKind::Convert { inner, .. } => zero_payload_with_opaques(inner, opaques),
        PayloadKind::Opaque { rnx_name, .. } | PayloadKind::BorrowedOpaque { rnx_name, .. }
        | PayloadKind::BorrowedHandle { rnx_name, .. } => {
            format!("{}.wrap(0)", rnx_name.trim_end_matches('?'))
        }
        _ => zero_payload(kind),
    }
}

fn tuple_payload_name(fields: &[(String, PayloadLayout)]) -> String {
    let types = fields.iter().map(|(_, field)| {
        field.rnx_type.chars()
            .filter(|ch| ch.is_ascii_alphanumeric() || *ch == '_')
            .collect::<String>()
    }).collect::<Vec<_>>().join("_");
    format!("Tuple_{types}")
}

fn tagged_extract_zero(kind: &PayloadKind, opaques: &BTreeMap<String, OpaqueInfo>) -> String {
    if let PayloadKind::Tagged { info } = kind
        && opaques.values().any(|opaque| {
            opaque.rnx_name == info.rnx_name
                || opaque.facade_name == info.rnx_name
                || opaque.rust_path == info.rust_path
        })
    {
        return format!("new {}(0)", info.rnx_name);
    }
    if let PayloadKind::Struct { rnx_name, fields, .. }
    | PayloadKind::BorrowedStruct { rnx_name, fields, .. } = kind
    {
        let args = fields.iter()
            .map(|(_, field)| tagged_extract_zero(&field.kind, opaques))
            .collect::<Vec<_>>().join(", ");
        return format!("{rnx_name}({args})");
    }
    if let PayloadKind::Tuple { fields } = kind {
        let args = fields.iter()
            .map(|(_, field)| tagged_extract_zero(&field.kind, opaques))
            .collect::<Vec<_>>().join(", ");
        return format!("{}({args})", tuple_payload_name(fields));
    }
    zero_payload(kind)
}

fn zero_payload(kind: &PayloadKind) -> String {
    match kind {
        PayloadKind::Unit => "0".to_string(),
        PayloadKind::Scalar { float: true, .. } => "0.0".to_string(),
        PayloadKind::Scalar { rust_ty, .. } if rust_ty == "bool" => "false".to_string(),
        PayloadKind::Scalar { .. } => "0".to_string(),
        PayloadKind::String | PayloadKind::BorrowedString => "\"\"".to_string(),
        PayloadKind::Buffer { view, .. } | PayloadKind::TupleVec { view, .. } => format!("{view}.fromHandle(0)"),
        PayloadKind::Opaque { rnx_name, .. } | PayloadKind::BorrowedOpaque { rnx_name, .. }
        | PayloadKind::BorrowedHandle { rnx_name, .. } => {
            format!("{rnx_name}.wrap(0)")
        }
        PayloadKind::Struct { rnx_name, fields, .. } | PayloadKind::BorrowedStruct { rnx_name, fields, .. } => {
            let args: Vec<String> = fields.iter().map(|(_, field)| zero_payload(&field.kind)).collect();
            format!("{rnx_name}({})", args.join(", "))
        }
        PayloadKind::PayloadSlice { .. } => "[]".to_string(),
        PayloadKind::Tuple { fields } => {
            let args: Vec<String> = fields.iter().map(|(_, field)| zero_payload(&field.kind)).collect();
            format!("{}({})", tuple_payload_name(fields), args.join(", "))
        }
        PayloadKind::Optional { .. } => "Option.None".to_string(),
        PayloadKind::Tagged { info } => {
            let Some((variant, fields)) = info.variants.first() else { return "0".to_string() };
            let args: Vec<String> = fields.iter().map(|field| zero_payload(&field.kind)).collect();
            let types: Vec<&str> = info.variants.iter()
                .filter_map(|(_, fields)| fields.first().map(|field| field.rnx_type.as_str()))
                .collect();
            let type_args = if info.rnx_name == "Result" && types.len() == 2 {
                format!("<{}>", types.join(", "))
            } else {
                String::new()
            };
            if args.is_empty() {
                format!("{}.{}", info.rnx_name, variant)
            } else {
                format!("{}.{}{type_args}({})", info.rnx_name, variant, args.join(", "))
            }
        }
        PayloadKind::Convert { inner, .. } => zero_payload(inner),
    }
}

fn param_tagged_width(info: &TaggedInfo) -> usize {
    info.variants.iter().map(|(_, fields)| fields.len()).max().unwrap_or(0).max(1)
}

fn fresh_param_name(tmp: &str, counter: &mut usize) -> String {
    let name = format!("{tmp}_{}", *counter);
    *counter += 1;
    name
}

fn emit_tagged_field_extract(
    info: &TaggedInfo,
    source: &str,
    bind_prefix: &str,
    local: &str,
    position: usize,
    layout: &PayloadLayout,
    out: &mut Vec<String>,
    opaques: &BTreeMap<String, OpaqueInfo>,
) {
    if layout.rnx_type.ends_with('?') {
        let base = layout.rnx_type.trim_end_matches('?');
        let zero = match &layout.kind {
            PayloadKind::Optional { inner } => tagged_extract_zero(&inner.kind, opaques),
            _ => "null".to_string(),
        };
        out.push(format!("let {local}: {base} = {zero}"));
        let cases: Vec<String> = info.variants.iter().filter_map(|(variant, nested)| {
            let field = nested.get(position)?;
            if field.rnx_type != layout.rnx_type {
                return None;
            }
            let binds: Vec<String> = (0..nested.len()).map(|q| format!("__{bind_prefix}_{q}")).collect();
            Some(format!("case .{variant}({}): {local} = {}; pass;", binds.join(", "), binds[position]))
        }).collect();
        out.push(format!(
            "switch ({source}) {{\n        {}\n        default: pass;\n    }}",
            cases.join("\n        ")
        ));
        return;
    }
    let cases: Vec<String> = info.variants.iter().filter_map(|(variant, nested)| {
        let field = nested.get(position)?;
        if field.rnx_type != layout.rnx_type {
            return None;
        }
        let binds: Vec<String> = (0..nested.len()).map(|q| format!("__{bind_prefix}_{q}")).collect();
        Some(format!("case .{variant}({}): {} as {},", binds.join(", "), binds[position], layout.rnx_type))
    }).collect();
    out.push(format!(
        "let {local} = switch ({source}) {{\n        {}\n        default: {},\n    }}",
        cases.join("\n        "),
        tagged_extract_zero(&layout.kind, opaques)
    ));
}

fn rnx_param_bits(
    kind: &PayloadKind,
    value: &str,
    tmp: &str,
    counter: &mut usize,
    prelude: &mut Vec<String>,
    opaques: &BTreeMap<String, OpaqueInfo>,
) -> String {
    rnx_param_bits_in_scope(kind, value, tmp, counter, prelude, opaques, true)
}

fn rnx_param_bits_in_scope(
    kind: &PayloadKind,
    value: &str,
    tmp: &str,
    counter: &mut usize,
    prelude: &mut Vec<String>,
    opaques: &BTreeMap<String, OpaqueInfo>,
    keep_bufs: bool,
) -> String {
    let keep = |buf: &str, out: &mut Vec<String>| {
        if keep_bufs {
            out.push(format!("__rnx_keep_bufs.push({buf})"));
        }
    };
    match kind {
        PayloadKind::Unit => "0".to_string(),
        PayloadKind::Scalar { float: true, .. } => format!("({value}).toBits()"),
        PayloadKind::Scalar { rust_ty, .. } if rust_ty == "bool" => {
            let flag = fresh_param_name(tmp, counter);
            prelude.push(format!("let {flag}: Int = 0"));
            prelude.push(format!("if {value} {{ {flag} = 1 }}"));
            flag
        }
        PayloadKind::Scalar { .. } => value.to_string(),
        PayloadKind::String | PayloadKind::BorrowedString => {
            let buffer = fresh_param_name(tmp, counter);
            prelude.push(format!("let {buffer} = ByteBuffer.fromString({value})"));
            keep(&buffer, prelude);
            format!("{buffer}.handle")
        }
        PayloadKind::Buffer { .. } | PayloadKind::TupleVec { .. } => format!("{value}.handle()"),
        PayloadKind::Opaque { .. } | PayloadKind::BorrowedOpaque { .. } => format!("{value}.handle"),
        PayloadKind::BorrowedHandle { .. } => format!("{value}.handle"),
        PayloadKind::Struct { fields, .. } | PayloadKind::BorrowedStruct { fields, .. } => {
            let mut bits = Vec::new();
            for (field, layout) in fields {
                let access = if !field.is_empty() && field.chars().all(|c| c.is_ascii_digit()) {
                    format!("field{field}")
                } else {
                    rnx_ident(field)
                };
                bits.push(rnx_param_bits_in_scope(&layout.kind, &format!("{value}.{access}"), tmp, counter, prelude, opaques, keep_bufs));
            }
            let buffer = fresh_param_name(tmp, counter);
            prelude.push(format!("let {buffer} = ByteBuffer.allocate({})", bits.len().max(1) * 8));
            keep(&buffer, prelude);
            for (index, expr) in bits.iter().enumerate() {
                prelude.push(format!("{buffer}.writeInt64LE({}, {expr})", index * 8));
            }
            format!("{buffer}.handle")
        }
        PayloadKind::Tuple { fields } => {
            let mut bits = Vec::new();
            for (index, (_, layout)) in fields.iter().enumerate() {
                bits.push(rnx_param_bits_in_scope(&layout.kind, &format!("{value}.field{index}"), tmp, counter, prelude, opaques, keep_bufs));
            }
            let buffer = fresh_param_name(tmp, counter);
            prelude.push(format!("let {buffer} = ByteBuffer.allocate({})", bits.len().max(1) * 8));
            keep(&buffer, prelude);
            for (index, expr) in bits.iter().enumerate() {
                prelude.push(format!("{buffer}.writeInt64LE({}, {expr})", index * 8));
            }
            format!("{buffer}.handle")
        }
        PayloadKind::PayloadSlice { elem, .. } => {
            let len = fresh_param_name(tmp, counter);
            let idx = fresh_param_name(tmp, counter);
            let buffer = fresh_param_name(tmp, counter);
            let elem_var = fresh_param_name(tmp, counter);
            prelude.push(format!("let {len}: Int = {value}.length()"));
            prelude.push(format!("let {buffer} = ByteBuffer.allocate({len} * 8)"));
            keep(&buffer, prelude);
            let mut body_lines = Vec::new();
            body_lines.push(format!("let {elem_var} = {value}[{idx}]"));
            let elem_expr = rnx_param_bits_in_scope(&elem.kind, &elem_var, tmp, counter, &mut body_lines, opaques, true);
            body_lines.push(format!("{buffer}.writeInt64LE({idx} * 8, {elem_expr})"));
            body_lines.push(format!("{idx} = {idx} + 1"));
            prelude.push(format!("let {idx}: Int = 0"));
            prelude.push(format!("while {idx} < {len} {{\n        {}\n    }}", body_lines.join("\n        ")));
            format!("{buffer}.handle")
        }
        PayloadKind::Tagged { info } if info.rnx_name == "Option" && info.variants.len() == 2 => {
            if let Some((_, fields)) = info.variants.get(1) {
                if let [some_layout] = fields.as_slice() {
                    let tag_local = fresh_param_name(tmp, counter);
                    let buffer = fresh_param_name(tmp, counter);
                    prelude.push(format!("let {tag_local}: Int = 0"));
                    prelude.push(format!("if {value} != null {{ {tag_local} = 1 }}"));
                    prelude.push(format!("let {buffer} = ByteBuffer.allocate(16)"));
                    keep(&buffer, prelude);
                    prelude.push(format!("{buffer}.writeInt64LE(0, {tag_local})"));
                    let mut some_prelude = Vec::new();
                    let inner_expr = match &some_layout.kind {
                        PayloadKind::Opaque { .. }
                        | PayloadKind::BorrowedOpaque { .. }
                        | PayloadKind::BorrowedHandle { .. } => format!("{value}.handle"),
                        PayloadKind::Scalar { float: true, .. } => {
                            let unwrapped = fresh_param_name(tmp, counter);
                            some_prelude.push(format!("let {unwrapped}: Float = ({value} ?? 0.0) * 1.0"));
                            format!("({unwrapped}).toBits()")
                        }
                        PayloadKind::Scalar { rust_ty, .. } if rust_ty == "bool" => {
                            format!("if {value} == true {{ 1 }} else {{ 0 }}")
                        }
                        PayloadKind::Scalar { .. } => {
                            let unwrapped = fresh_param_name(tmp, counter);
                            some_prelude.push(format!("let {unwrapped}: Int = ({value} ?? 0) * 1"));
                            unwrapped
                        }
                        _ => {
                            let unwrapped = fresh_param_name(tmp, counter);
                            some_prelude.push(format!(
                                "let {unwrapped} = ({value} ?? {})",
                                zero_payload_with_opaques(&some_layout.kind, opaques)
                            ));
                            rnx_param_bits_in_scope(&some_layout.kind, &unwrapped, tmp, counter, &mut some_prelude, opaques, keep_bufs)
                        }
                    };
                    some_prelude.push(format!("{buffer}.writeInt64LE(8, {inner_expr})"));
                    prelude.push(format!("if {value} != null {{\n        {}\n    }}", some_prelude.join("\n        ")));
                    return format!("{buffer}.handle");
                }
            }
            "0".to_string()
        }
        PayloadKind::Tagged { info } => {
            let tag_local = fresh_param_name(tmp, counter);
            let cases: Vec<String> = info.variants.iter().enumerate()
                .map(|(index, (variant, fields))| {
                    if fields.is_empty() {
                        format!("case .{variant}: {index},")
                    } else {
                        let binds: Vec<String> = (0..fields.len()).map(|p| format!("__{tmp}_tag_{index}_{p}")).collect();
                        format!("case .{variant}({}): {index},", binds.join(", "))
                    }
                })
                .collect();
            prelude.push(format!(
                "let {tag_local} = switch ({value}) {{\n        {}\n        default: 0,\n    }}",
                cases.join("\n        ")
            ));
            let mut bits: Vec<(usize, usize, String)> = Vec::new();
            for (variant_index, (_, fields)) in info.variants.iter().enumerate() {
                for (position, layout) in fields.iter().enumerate() {
                    let local = fresh_param_name(tmp, counter);
                    emit_tagged_field_extract(
                        info,
                        value,
                        &format!("{tmp}_{variant_index}"),
                        &local,
                        position,
                        layout,
                        prelude,
                        opaques,
                    );
                    let expr = rnx_param_bits_in_scope(&layout.kind, &local, tmp, counter, prelude, opaques, keep_bufs);
                    bits.push((variant_index, position, expr));
                }
            }
            let highest = bits.iter().map(|(_, position, _)| *position).max().unwrap_or(0);
            let buffer = fresh_param_name(tmp, counter);
            prelude.push(format!("let {buffer} = ByteBuffer.allocate({})", (highest + 2) * 8));
            keep(&buffer, prelude);
            prelude.push(format!("{buffer}.writeInt64LE(0, {tag_local})"));
            for (variant_index, position, expr) in &bits {
                prelude.push(format!(
                    "if {tag_local} == {variant_index} {{ {buffer}.writeInt64LE({}, {expr}) }}",
                    (*position + 1) * 8
                ));
            }
            format!("{buffer}.handle")
        }
        PayloadKind::Optional { inner } => {
            let tag_local = fresh_param_name(tmp, counter);
            let buffer = fresh_param_name(tmp, counter);
            prelude.push(format!("let {tag_local}: Int = 0"));
            prelude.push(format!("if {value} != null {{ {tag_local} = 1 }}"));
            prelude.push(format!("let {buffer} = ByteBuffer.allocate(16)"));
            keep(&buffer, prelude);
            prelude.push(format!("{buffer}.writeInt64LE(0, {tag_local})"));
            let mut some_prelude = Vec::new();
            let inner_expr = rnx_param_bits_in_scope(&inner.kind, value, tmp, counter, &mut some_prelude, opaques, keep_bufs);
            some_prelude.push(format!("{buffer}.writeInt64LE(8, {inner_expr})"));
            prelude.push(format!("if {value} != null {{\n        {}\n    }}", some_prelude.join("\n        ")));
            format!("{buffer}.handle")
        }
        PayloadKind::Convert { inner, .. } => rnx_param_bits_in_scope(inner, value, tmp, counter, prelude, opaques, keep_bufs),
    }
}

fn rnx_field_access(value: &str, field: &str) -> String {
    let access = if !field.is_empty() && field.chars().all(|ch| ch.is_ascii_digit()) {
        format!("field{field}")
    } else {
        rnx_ident(field)
    };
    format!("{value}.{access}")
}

fn rnx_field_encodes(
    fields: &[(String, PayloadLayout)],
    binds: &[String],
    buffer: &str,
    base: usize,
    tmp: &str,
    counter: &mut usize,
    lines: &mut Vec<String>,
    opaques: &BTreeMap<String, OpaqueInfo>,
) {
    let mut offset = base;
    for ((_, layout), value) in fields.iter().zip(binds) {
        match &layout.kind {
            PayloadKind::Unit => {
                lines.push(format!("{buffer}.writeInt64LE({}, 0)", offset * 8));
                offset += 1;
            }
            PayloadKind::Struct { fields: inner, .. } | PayloadKind::BorrowedStruct { fields: inner, .. } => {
                let inner_binds = inner.iter().map(|(name, _)| rnx_field_access(value, name)).collect::<Vec<_>>();
                rnx_field_encodes(inner, &inner_binds, buffer, offset, tmp, counter, lines, opaques);
                offset += payload_slot_count(&layout.kind);
            }
            PayloadKind::Tuple { fields: inner } => {
                let inner_binds = (0..inner.len()).map(|index| format!("{value}.field{index}")).collect::<Vec<_>>();
                rnx_field_encodes(inner, &inner_binds, buffer, offset, tmp, counter, lines, opaques);
                offset += payload_slot_count(&layout.kind);
            }
            PayloadKind::Optional { inner } => {
                let tag = fresh_param_name(tmp, counter);
                lines.push(format!("let {tag}: Int = 0"));
                lines.push(format!("if {value} != null {{ {tag} = 1 }}"));
                lines.push(format!("{buffer}.writeInt64LE({}, {tag})", offset * 8));
                let unwrapped = fresh_param_name(tmp, counter);
                lines.push(format!(
                    "let {unwrapped} = ({value} ?? {})",
                    zero_payload_with_opaques(&inner.kind, opaques)
                ));
                rnx_field_encodes(
                    &[("0".to_string(), (**inner).clone())], &[unwrapped],
                    buffer, offset + 1, tmp, counter, lines, opaques,
                );
                offset += 1 + payload_slot_count(&inner.kind);
            }
            PayloadKind::Tagged { info } if info.rnx_name == "Option" && info.variants.len() == 2 => {
                let tag = fresh_param_name(tmp, counter);
                lines.push(format!("let {tag}: Int = 0"));
                lines.push(format!("if {value} != null {{ {tag} = 1 }}"));
                lines.push(format!("{buffer}.writeInt64LE({}, {tag})", offset * 8));
                if let Some((_, fields)) = info.variants.get(1)
                    && let [payload] = fields.as_slice()
                {
                    let unwrapped = fresh_param_name(tmp, counter);
                    lines.push(format!(
                        "let {unwrapped} = ({value} ?? {})",
                        zero_payload_with_opaques(&payload.kind, opaques)
                    ));
                    rnx_field_encodes(
                        &[("0".to_string(), payload.clone())], &[unwrapped],
                        buffer, offset + 1, tmp, counter, lines, opaques,
                    );
                }
                offset += payload_slot_count(&layout.kind);
            }
            PayloadKind::Tagged { info } => {
                for (index, (variant, inner_fields)) in info.variants.iter().enumerate() {
                    let binds = (0..inner_fields.len())
                        .map(|position| fresh_param_name(&format!("{tmp}_{index}_{position}"), counter))
                        .collect::<Vec<_>>();
                    let mut inner_lines = vec![format!("{buffer}.writeInt64LE({}, {index})", offset * 8)];
                    rnx_field_encodes(&named_payloads(inner_fields), &binds, buffer, offset + 1, tmp, counter, &mut inner_lines, opaques);
                    inner_lines.push("pass;".to_string());
                    let pattern = if binds.is_empty() {
                        format!(".{variant}")
                    } else {
                        format!(".{variant}({})", binds.join(", "))
                    };
                    lines.push(format!(
                        "switch ({value}) {{\n        case {pattern}:\n            {}\n        default: pass;\n    }}",
                        inner_lines.join("\n            ")
                    ));
                }
                offset += payload_slot_count(&layout.kind);
            }
            _ => {
                let expr = rnx_param_bits_in_scope(&layout.kind, value, tmp, counter, lines, opaques, true);
                lines.push(format!("{buffer}.writeInt64LE({}, {expr})", offset * 8));
                offset += 1;
            }
        }
    }
}

fn rust_param_value(kind: &PayloadKind, bits: &str) -> String {
    match kind {
        PayloadKind::Struct { rust_path, fields, convert, .. } => {
            let reads: Vec<(String, String)> = fields.iter().enumerate().map(|(index, (name, layout))| {
                let value = rust_param_value(&layout.kind, &format!("*slots.add({index})"));
                (name.clone(), value)
            }).collect();
            let expr = if let Some(conv) = convert {
                let mut expr = conv.to_rust.clone().replace("{param}", "field");
                for (name, value) in &reads {
                    expr = expr.replace(&format!("{{{name}}}"), value);
                }
                expr
            } else {
                let pairs = reads.iter().map(|(name, value)| format!("{name}: {value}")).collect::<Vec<_>>().join(", ");
                format!("{rust_path} {{ {pairs} }}")
            };
            format!("{{ let slots = rnx_bytes_data(({bits}) as *mut u8) as *mut i64; {expr} }}")
        }
        PayloadKind::BorrowedStruct { rust_path, fields, .. } => {
            let reads: Vec<(String, String)> = fields.iter().enumerate().map(|(index, (name, layout))| {
                let value = rust_param_value(&layout.kind, &format!("*slots.add({index})"));
                (name.clone(), value)
            }).collect();
            let pairs = reads.iter().map(|(name, value)| format!("{name}: {value}")).collect::<Vec<_>>().join(", ");
            format!(
                "unsafe {{ __rnx_arena.stash({{ let slots = rnx_bytes_data(({bits}) as *mut u8) as *mut i64; {rust_path} {{ {pairs} }} }}) }}"
            )
        }
        PayloadKind::Tuple { fields } => {
            let reads: Vec<String> = fields.iter().enumerate().map(|(index, (_, layout))| {
                rust_param_value(&layout.kind, &format!("*slots.add({index})"))
            }).collect();
            format!(
                "{{ let slots = rnx_bytes_data(({bits}) as *mut u8) as *mut i64; ({}) }}",
                reads.join(", ")
            )
        }
        PayloadKind::PayloadSlice { elem, storage } => {
            let elem_lift = rust_param_value(&elem.kind, "*__elem");
            let collected = format!(
                "{{ let __raw = std::slice::from_raw_parts(rnx_bytes_data(({bits}) as *mut u8) as *const i64, rnx_bytes_len(({bits}) as *mut u8) as usize / 8); \
                 let __vec: Vec<_> = __raw.iter().map(|__elem| unsafe {{ {elem_lift} }}).collect();"
            );
            match storage {
                SliceStorage::Vec => format!("{collected} __vec }}"),
                SliceStorage::Slice => format!("{collected} unsafe {{ __rnx_arena.stash(__vec).as_slice() }} }}"),
                SliceStorage::Cow => format!("{collected} std::borrow::Cow::Borrowed(unsafe {{ __rnx_arena.stash(__vec).as_slice() }}) }}"),
            }
        }
        PayloadKind::Tagged { info } => {
            let arms: Vec<String> = info.variants.iter().enumerate().map(|(index, (variant, fields))| {
                let args: Vec<String> = fields.iter().enumerate().map(|(position, layout)| {
                    rust_param_value(&layout.kind, &format!("*slots.add({})", position + 1))
                }).collect();
                let expr = if args.is_empty() {
                    format!("{}::{}", info.rust_path, variant)
                } else {
                    rust_variant(info, variant, &args)
                };
                format!("{index} => {expr}")
            }).collect();
            let fallback = info.variants.first().map(|(variant, fields)| {
                let args: Vec<String> = fields.iter().enumerate().map(|(position, layout)| {
                    rust_param_value(&layout.kind, &format!("*slots.add({})", position + 1))
                }).collect();
                if args.is_empty() {
                    format!("{}::{}", info.rust_path, variant)
                } else {
                    rust_variant(info, variant, &args)
                }
            }).unwrap_or_else(|| "0".to_string());
            format!(
                "{{ let slots = rnx_bytes_data(({bits}) as *mut u8) as *mut i64; let tag = unsafe {{ *slots.add(0) }}; match tag {{ {}, _ => {fallback} }} }}",
                arms.join(", ")
            )
        }
        PayloadKind::Optional { inner } => {
            let value = single_slot_from_bits(&inner.kind, "unsafe { *slots.add(1) }")
                .unwrap_or_else(|| rust_param_value(&inner.kind, "unsafe { *slots.add(1) }"));
            format!(
                "{{ let slots = rnx_bytes_data(({bits}) as *mut u8) as *mut i64; \
                 if unsafe {{ *slots.add(0) }} == 0 {{ None }} else {{ Some({value}) }} }}"
            )
        }
        PayloadKind::BorrowedOpaque { rust_path, .. } => {
            format!("&*(({bits}) as *const {rust_path})")
        }
        _ => payload_from_bits(kind, bits),
    }
}

fn lower_tagged_param_buffer(
    info: &TaggedInfo,
    name: &str,
    source: &str,
    slots: &mut Vec<(String, Slot)>,
    lifts: &mut Vec<String>,
    rnx_params: &mut Vec<String>,
    rnx_args: &mut Vec<String>,
    prelude: &mut Vec<String>,
    needs_plain_fn: &mut bool,
    needs_byte_buffer: &mut bool,
    rnx_type: &str,
    opaques: &BTreeMap<String, OpaqueInfo>,
) -> bool {
    let tag = format!("{name}_tag");
    let cases: Vec<String> = info.variants.iter().enumerate().map(|(index, (variant, fields))| {
        if fields.is_empty() {
            format!("case .{variant}: {index},")
        } else {
            let binds: Vec<String> = (0..fields.len()).map(|p| format!("__{name}_p{p}")).collect();
            format!("case .{variant}({}): {index},", binds.join(", "))
        }
    }).collect();
    prelude.push(format!(
        "let {tag} = switch ({source}) {{\n        {}\n        default: 0,\n    }}",
        cases.join("\n        ")
    ));

    let mut extractions = Vec::new();
    let mut counter = 0usize;
    let mut bits_by_variant: Vec<Vec<String>> = Vec::new();
    for (variant_index, (_, fields)) in info.variants.iter().enumerate() {
        let mut variant_bits = Vec::new();
        for (position, layout) in fields.iter().enumerate() {
            let local = format!("{name}_v{variant_index}_p{position}");
            emit_tagged_field_extract(
                info,
                source,
                &format!("{name}_p"),
                &local,
                position,
                layout,
                &mut extractions,
                opaques,
            );
            variant_bits.push(rnx_param_bits(
                &layout.kind,
                &local,
                &format!("{name}_b{variant_index}_{position}"),
                &mut counter,
                &mut extractions,
                opaques,
            ));
        }
        bits_by_variant.push(variant_bits);
    }
    prelude.extend(extractions);

    let buffer = format!("{name}_slots");
    prelude.push(format!("let {buffer} = ByteBuffer.allocate({})", param_tagged_width(info).max(1) * 8));
    for (variant_index, bits) in bits_by_variant.iter().enumerate() {
        let writes: Vec<String> = bits.iter().enumerate()
            .map(|(position, expr)| format!("{buffer}.writeInt64LE({}, {expr})", position * 8))
            .collect();
        if !writes.is_empty() {
            prelude.push(format!("if {tag} == {variant_index} {{ {} }}", writes.join("; ")));
        }
    }

    slots.push((tag.clone(), Slot::Int));
    slots.push((buffer.clone(), Slot::Int));
    rnx_args.push(tag.clone());
    rnx_args.push(format!("{buffer}.handle"));

    let arms: Vec<String> = info.variants.iter().enumerate().map(|(index, (variant, fields))| {
        let args: Vec<String> = fields.iter().enumerate().map(|(position, layout)| {
            rust_param_value(&layout.kind, &format!("*slots.add({position})"))
        }).collect();
        let expr = if args.is_empty() {
            format!("{}::{}", info.rust_path, variant)
        } else {
            rust_variant(info, variant, &args)
        };
        format!("{index} => {expr}")
    }).collect();
    let fallback = info.variants.first().map(|(variant, fields)| {
        let args: Vec<String> = fields.iter().enumerate().map(|(position, layout)| {
            rust_param_value(&layout.kind, &format!("*slots.add({position})"))
        }).collect();
        if args.is_empty() {
            format!("{}::{}", info.rust_path, variant)
        } else {
            rust_variant(info, variant, &args)
        }
    }).unwrap_or_else(|| "0".to_string());
    lifts.push(format!(
        "{{ let slots = rnx_bytes_data({buffer} as *mut u8) as *mut i64; match {tag} {{ {}, _ => {fallback} }} }}",
        arms.join(", ")
    ));
    rnx_params.push(format!("{name}: {rnx_type}"));
    *needs_plain_fn = true;
    *needs_byte_buffer = true;
    true
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TaggedInfo {
    rnx_name: String,
    rust_path: String,
    variants: Vec<(String, Vec<PayloadLayout>)>,
    field_names: BTreeMap<String, Vec<String>>,
    partial: bool,
}

fn opaque_pointee(path: &[String], info: &OpaqueInfo, args: &[RnxTy], enums: &BTreeMap<String, EnumInfo>, structs: &BTreeMap<String, StructInfo>, opaques: &BTreeMap<String, OpaqueInfo>) -> String {
    // External type paths are only useful for documentation here: the pointee
    // type is fixed by the callee signature. Inferring it avoids naming private
    // modules (kurbo::bezpath) and aliased crates (wgpu::wgc).
    let direct_external = path.len() == 2
        && info.rust_path.split('<').next().unwrap_or(&info.rust_path).trim_end() == path.join("::");
    let _ = direct_external;
    opaque_rust_path(info, args, enums, structs, opaques)
}

fn opaque_rust_path(info: &OpaqueInfo, args: &[RnxTy], enums: &BTreeMap<String, EnumInfo>, structs: &BTreeMap<String, StructInfo>, opaques: &BTreeMap<String, OpaqueInfo>) -> String {
    if args.is_empty() {
        return info.rust_path.clone();
    }
    let rendered: Vec<String> = args.iter().filter_map(|arg| qualified_rust_ty(arg, enums, structs, opaques)).collect();
    if rendered.len() != args.len() {
        return info.rust_path.clone();
    }
    let base = info.rust_path.split('<').next().unwrap_or(&info.rust_path).trim_end();
    format!("{}<{}>", base, rendered.join(", "))
}

fn rust_variant_pattern(info: &TaggedInfo, variant: &str) -> String {
    format!("{}::{} {{ .. }}", info.rust_path, variant)
}

fn rust_variant(info: &TaggedInfo, variant: &str, args: &[String]) -> String {
    if let Some(names) = info.field_names.get(variant) {
        let fields = names.iter().zip(args).map(|(name, value)| format!("{name}: {value}")).collect::<Vec<_>>().join(", ");
        format!("{}::{} {{ {} }}", info.rust_path, variant, fields)
    } else {
        format!("{}::{}({})", info.rust_path, variant, args.join(", "))
    }
}

fn qualified_rust_ty(ty: &RnxTy, enums: &BTreeMap<String, EnumInfo>, structs: &BTreeMap<String, StructInfo>, opaques: &BTreeMap<String, OpaqueInfo>) -> Option<String> {
    let text = rust_ty_text(ty)?;
    match ty {
        RnxTy::Ref { mutable, inner } => {
            let inner = qualified_rust_ty(inner, enums, structs, opaques)?;
            return Some(format!("&{}{inner}", if *mutable { "mut " } else { "" }));
        }
        RnxTy::Ptr { mutable, inner } => {
            let inner = qualified_rust_ty(inner, enums, structs, opaques)?;
            return Some(format!("*{}{inner}", if *mutable { "mut " } else { "const " }));
        }
        RnxTy::Slice(inner) => {
            return Some(format!("[{}]", qualified_rust_ty(inner, enums, structs, opaques)?));
        }
        RnxTy::Array(elem, len) => {
            return Some(format!("[{}; {len}]", qualified_rust_ty(elem, enums, structs, opaques)?));
        }
        RnxTy::Result(ok, err) => {
            let ok = qualified_rust_ty(ok, enums, structs, opaques)?;
            let err = qualified_rust_ty(err, enums, structs, opaques)?;
            return Some(format!("std::result::Result<{ok}, {err}>"));
        }
        RnxTy::Tuple(items) => {
            let rendered = items.iter()
                .map(|item| qualified_rust_ty(item, enums, structs, opaques))
                .collect::<Option<Vec<_>>>()?;
            let suffix = if rendered.len() == 1 { "," } else { "" };
            return Some(format!("({}{suffix})", rendered.join(", ")));
        }
        RnxTy::Vec(inner) | RnxTy::Option(inner) | RnxTy::Iterator(inner) | RnxTy::Future(inner) => {
            let inner = qualified_rust_ty(inner, enums, structs, opaques)?;
            let name = match ty {
                RnxTy::Vec(_) => "Vec",
                RnxTy::Option(_) => "Option",
                RnxTy::Iterator(_) => "Iterator",
                _ => "Future",
            };
            return Some(format!("{name}<{inner}>"));
        }
        _ => {}
    }
    if let RnxTy::Named { path, args } = ty {
        let known = find_opaque_path(opaques, path, args).map(|info| info.rust_path.clone())
            .or_else(|| enum_for(ty, enums).map(|info| info.rust_path.clone()))
            .or_else(|| struct_for(ty, structs).map(|info| info.rust_path.clone()));
        if let Some(path) = known {
            if args.is_empty() || path.contains('<') {
                return Some(path);
            }
            let rendered = args.iter()
                .map(|arg| qualified_rust_ty(arg, enums, structs, opaques))
                .collect::<Option<Vec<_>>>()?;
            return Some(format!("{}<{}>", path, rendered.join(", ")));
        }
    }
    Some(text)
}

fn iterator_item_rust_ty(
    ty: &RnxTy,
    enums: &BTreeMap<String, EnumInfo>,
    structs: &BTreeMap<String, StructInfo>,
    opaques: &BTreeMap<String, OpaqueInfo>,
    items: &[RustItem],
) -> Option<String> {
    let RnxTy::Named { path, args } = ty else { return qualified_rust_ty(ty, enums, structs, opaques) };
    let name = path.last()?;
    if let Some(info) = find_opaque_path(opaques, path, args) {
        return Some(info.rust_path.clone());
    }
    let lifetimes = items.iter()
        .find(|entry| entry.name.as_str() == name.as_str() && entry.shape.is_some())
        .map(|item| item.generic_lifetimes)
        .unwrap_or(0);
    let rendered: Vec<String> = args.iter()
        .map(|arg| qualified_rust_ty(arg, enums, structs, opaques))
        .collect::<Option<Vec<_>>>()?;
    let mut generics = vec!["'static".to_string(); lifetimes];
    generics.extend(rendered);
    let suffix = if generics.is_empty() { String::new() } else { format!("<{}>", generics.join(", ")) };
    Some(format!("crate::{}{}", path.join("::"), suffix))
}

fn iterator_item_class(ty: &RnxTy, opaques: &BTreeMap<String, OpaqueInfo>) -> Option<String> {
    let RnxTy::Named { path, args } = ty else { return None };
    find_opaque_path(opaques, path, args).map(|info| info.rnx_name.clone())
}

fn payload_slot_count(kind: &PayloadKind) -> usize {
    match kind {
        PayloadKind::Tagged { info } => 1 + info.variants.iter().map(|(_, fields)| fields.iter().map(|field| payload_slot_count(&field.kind)).sum::<usize>()).max().unwrap_or(0),
        PayloadKind::Optional { inner } => 1 + payload_slot_count(&inner.kind),
        PayloadKind::Struct { fields, .. }
        | PayloadKind::BorrowedStruct { fields, .. }
        | PayloadKind::Tuple { fields } => {
            fields.iter().map(|(_, field)| payload_slot_count(&field.kind)).sum::<usize>().max(1)
        }
        _ => 1,
    }
}

fn tagged_slot_width(info: &TaggedInfo) -> usize {
    info.variants.iter()
        .map(|(_, fields)| fields.iter().map(|field| payload_slot_count(&field.kind)).sum::<usize>())
        .max()
        .unwrap_or(1)
        .max(1)
}

fn field_writes(fields: &[(String, PayloadLayout)], binds: &[String], base: usize) -> Vec<String> {
    let mut out = Vec::new();
    let mut offset = base;
    for ((field_name, layout), val) in fields.iter().zip(binds) {
        match &layout.kind {
            PayloadKind::Unit => {
                out.push(format!("*slots.add({offset}) = 0"));
                offset += 1;
            }
            PayloadKind::Tagged { info } => {
                let mut arms: Vec<String> = info.variants.iter().enumerate().map(|(index, (variant, inner_fields))| {
                    let names: Vec<(String, PayloadLayout)> = inner_fields.iter().enumerate().map(|(p, field)| (format!("{p}"), field.clone())).collect();
                    let prefix: String = val.chars().map(|c| if c.is_ascii_alphanumeric() { c } else { '_' }).collect();
                    let inner_binds: Vec<String> = (0..inner_fields.len()).map(|p| format!("{prefix}_{p}")).collect();
                    let inner_writes = field_writes(&names, &inner_binds, offset + 1);
                    let pattern = if inner_binds.is_empty() {
                        rust_variant_pattern(info, variant)
                    } else {
                        rust_variant(info, variant, &inner_binds)
                    };
                    let mut statements = vec![format!("*slots.add({offset}) = {index}")];
                    statements.extend(inner_writes);
                    format!("{pattern} => {{ {} }},", statements.join("; "))
                }).collect();
                arms.push("_ => {}".to_string());
                out.push(format!("match {val} {{ {} }}", arms.join(" ")));
                offset += payload_slot_count(&layout.kind);
            }
            PayloadKind::Optional { inner } => {
                let prefix: String = val.chars().map(|c| if c.is_ascii_alphanumeric() { c } else { '_' }).collect();
                let bind = format!("{prefix}_v");
                let inner_writes = field_writes(&[("0".to_string(), (**inner).clone())], &[bind.clone()], offset + 1);
                let some = inner_writes.iter().map(|line| format!("{line};")).collect::<Vec<_>>().join(" ");
                out.push(format!(
                    "match {val} {{ None => {{ *slots.add({offset}) = 0; *slots.add({}) = 0 }}, Some({bind}) => {{ *slots.add({offset}) = 1; {some} }} }}",
                    offset + 1
                ));
                offset += 1 + payload_slot_count(&inner.kind);
            }
            PayloadKind::Struct { fields: inner, .. } | PayloadKind::BorrowedStruct { fields: inner, .. } => {
                let inner_binds: Vec<String> = inner.iter().map(|(name, _)| format!("{val}.{name}")).collect();
                out.extend(field_writes(inner, &inner_binds, offset));
                offset += payload_slot_count(&layout.kind);
            }
            PayloadKind::Tuple { fields: inner } => {
                let inner_binds: Vec<String> = (0..inner.len()).map(|index| format!("{val}.{index}")).collect();
                out.extend(field_writes(inner, &inner_binds, offset));
                offset += payload_slot_count(&layout.kind);
            }
            _ => {
                let _ = field_name;
                out.push(format!("*slots.add({offset}) = {}", payload_to_bits(&layout.kind, val)));
                offset += 1;
            }
        }
    }
    out
}

fn field_decodes(
    fields: &[(String, PayloadLayout)],
    buffer: &str,
    base: usize,
    tmp: &str,
    lines: &mut Vec<String>,
    opaques: &BTreeMap<String, OpaqueInfo>,
) -> Vec<String> {
    field_decodes_named(fields, buffer, base, tmp, lines, opaques, None)
}

fn field_decodes_named(
    fields: &[(String, PayloadLayout)],
    buffer: &str,
    base: usize,
    tmp: &str,
    lines: &mut Vec<String>,
    opaques: &BTreeMap<String, OpaqueInfo>,
    tuple_name: Option<&str>,
) -> Vec<String> {
    let mut out = Vec::new();
    let mut offset = base;
    for (p, (field_name, layout)) in fields.iter().enumerate() {
        let slot = format!("{buffer}.readInt64LE({})", offset * 8);
        match &layout.kind {
            PayloadKind::Unit => {
                out.push(slot);
                offset += 1;
            }
            PayloadKind::Tagged { info } if info.rnx_name == "Option" && info.variants.len() == 2 => {
                let name = format!("{tmp}_{p}");
                if let Some((_, inner_fields)) = info.variants.get(1) {
                    if let [field_layout] = inner_fields.as_slice() {
                        let nullable_ty = format!("{}?", tuple_type_name(field_layout.rnx_type.trim_end_matches('?')));
                        let tag = format!("{name}_tag");
                        lines.push(format!("let {tag} = {slot}"));
                        let mut inner_lines = Vec::new();
                        let inner_tuple = tuple_type_name(field_layout.rnx_type.trim_end_matches('?'));
                        let inner = field_decodes_named(
                            &[("0".to_string(), field_layout.clone())],
                            buffer,
                            offset + 1,
                            &format!("{name}_1"),
                            &mut inner_lines,
                            opaques,
                            Some(&inner_tuple),
                        );
                        lines.push(format!("let {name}: {nullable_ty} = null"));
                        inner_lines.push(format!("{name} = {}", inner[0]));
                        lines.push(format!("if {tag} == 1 {{\n        {}\n    }}", inner_lines.join("\n        ")));
                    } else {
                        lines.push(format!("let {name} = null"));
                    }
                } else {
                    lines.push(format!("let {name} = null"));
                }
                out.push(name);
                offset += payload_slot_count(&layout.kind);
            }
            PayloadKind::Tagged { info } => {
                let name = format!("{tmp}_{p}");
                let tag = format!("{name}_tag");
                lines.push(format!("let {tag} = {slot}"));
                let zero = zero_payload(&PayloadKind::Tagged { info: info.clone() });
                lines.push(format!("let {name} = {zero}"));
                for (index, (variant, inner_fields)) in info.variants.iter().enumerate() {
                    let mut inner_offset = offset + 1;
                    let mut inner = Vec::new();
                    let mut variant_lines: Vec<String> = Vec::new();
                    for (i, field) in inner_fields.iter().enumerate() {
                        let tuple = tuple_type_name(&field.rnx_type);
                        let decoded = field_decodes_named(
                            &[(format!("{i}"), field.clone())], buffer, inner_offset,
                            &format!("{name}_{index}_{i}"), &mut variant_lines, opaques, Some(&tuple),
                        );
                        inner_offset += payload_slot_count(&field.kind);
                        inner.push(decoded.first().cloned().unwrap_or_else(|| "0".to_string()));
                    }
                    let expr = if inner.is_empty() {
                        format!("{}.{}", info.rnx_name, variant)
                    } else {
                        format!("{}.{}({})", info.rnx_name, variant, inner.join(", "))
                    };
                    variant_lines.push(format!("{name} = {expr};"));
                    lines.push(format!("if {tag} == {index} {{\n        {}\n    }}", variant_lines.join("\n        ")));
                }
                out.push(name);
                offset += payload_slot_count(&layout.kind);
            }
            PayloadKind::Optional { inner } => {
                let name = format!("{tmp}_{p}_{field_name}");
                let tag = format!("{name}_tag");
                lines.push(format!("let {tag} = {slot}"));
                let inner_slot = format!("{buffer}.readInt64LE({})", (offset + 1) * 8);
                if let Some(value) = single_slot_from_rnx_bits(&inner.kind, &inner_slot, &name, lines, opaques) {
                    lines.push(format!("let {name} = null"));
                    lines.push(format!("if {tag} != 0 {{ {name} = {value} }}"));
                } else {
                    let inner_rnx = if inner.rnx_type.is_empty() {
                        "Int".to_string()
                    } else {
                        inner.rnx_type.clone()
                    };
                    let mut some_lines = Vec::new();
                    let inner_tuple = tuple_type_name(inner_rnx.trim_end_matches('?'));
                    let decoded = field_decodes_named(
                        &[("0".to_string(), (**inner).clone())],
                        buffer,
                        offset + 1,
                        &format!("{name}_1"),
                        &mut some_lines,
                        opaques,
                        Some(&inner_tuple),
                    );
                    let nullable = format!("{}?", tuple_type_name(inner_rnx.trim_end_matches('?')));
                    lines.push(format!("let {name}: {nullable} = null"));
                    some_lines.push(format!("{name} = {}", decoded[0]));
                    lines.push(format!("if {tag} != 0 {{\n        {}\n    }}", some_lines.join("\n        ")));
                }
                out.push(name);
                offset += 1 + payload_slot_count(&inner.kind);
            }
            PayloadKind::Struct { rnx_name, fields: inner, .. }
            | PayloadKind::BorrowedStruct { rnx_name, fields: inner, .. } => {
                let name = format!("{tmp}_{p}_{field_name}");
                let args = field_decodes(inner, buffer, offset, &name, lines, opaques);
                out.push(format!("{}({})", rnx_name.trim_end_matches('?'), args.join(", ")));
                offset += payload_slot_count(&layout.kind);
            }
            PayloadKind::Tuple { fields: inner } => {
                let args = field_decodes(inner, buffer, offset, &format!("{tmp}_{p}"), lines, opaques);
                let value = args.join(", ");
                out.push(match tuple_name {
                    Some(name) => format!("{name}({value})"),
                    None => format!("({value})"),
                });
                offset += payload_slot_count(&layout.kind);
            }
            _ => {
                out.push(payload_from_rnx_slot(&layout.kind, &slot, lines, &format!("{tmp}_{p}"), opaques));
                offset += 1;
            }
        }
    }
    out
}

fn tagged_rnx_type(info: &TaggedInfo) -> String {
    if info.rnx_name == "Option" && info.variants.len() == 2
        && let Some((_, fields)) = info.variants.get(1)
        && let Some(payload) = fields.first()
    {
        return format!("{}?", tuple_type_name(payload.rnx_type.trim_end_matches('?')));
    }
    info.rnx_name.clone()
}

fn tagged_decode_expr(
    info: &TaggedInfo,
    buffer: &str,
    base: usize,
    tmp: &str,
    lines: &mut Vec<String>,
    opaques: &BTreeMap<String, OpaqueInfo>,
) -> Option<String> {
    let tag = format!("{tmp}_tag");
    lines.push(format!("let {tag} = {buffer}.readInt64LE({})", base * 8));
    let zero = zero_payload(&PayloadKind::Tagged { info: info.clone() });
    lines.push(format!("let {tmp} = {zero}"));
    for (index, (variant, fields)) in info.variants.iter().enumerate() {
        let mut inner_offset = base + 1;
        let mut inner = Vec::new();
        let mut variant_lines: Vec<String> = Vec::new();
        for (i, field) in fields.iter().enumerate() {
            let tuple = tuple_type_name(&field.rnx_type);
            let decoded = field_decodes_named(
                &[(format!("{i}"), field.clone())], buffer, inner_offset,
                &format!("{tmp}_{index}_{i}"), &mut variant_lines, opaques, Some(&tuple),
            );
            inner_offset += payload_slot_count(&field.kind);
            inner.push(decoded.first().cloned()?);
        }
        let expr = if inner.is_empty() {
            format!("{}.{}", info.rnx_name, variant)
        } else {
            format!("{}.{}({})", info.rnx_name, variant, inner.join(", "))
        };
        variant_lines.push(format!("{tmp} = {expr};"));
        lines.push(format!("if {tag} == {index} {{\n        {}\n    }}", variant_lines.join("\n        ")));
    }
    Some(tmp.to_string())
}

fn named_payloads(fields: &[PayloadLayout]) -> Vec<(String, PayloadLayout)> {
    fields.iter().enumerate().map(|(p, field)| (format!("field{p}"), field.clone())).collect()
}

fn variant_conversion(enum_name: &str, variant: &str) -> Option<(String, String)> {
    let (to_rust, from_rust) = match (enum_name, variant) {
        ("StyleProperty", "FontWeight") => (
            "crate::parley::style::FontWeight::new(({value}) as f32)",
            "({value}).value()",
        ),
        ("StyleProperty", "FontFamily") | ("FontFamilyValue", "Source") => (
            "crate::parley::style::FontFamily::Source(std::borrow::Cow::Owned({value}))",
            "match {value} { crate::parley::style::FontFamily::Source(s) => s.into_owned(), _ => String::new() }",
        ),
        ("FontFamilyName", "Named") => (
            "crate::parley::style::FontFamilyName::Named(std::borrow::Cow::Owned({value}))",
            "match {value} { crate::parley::style::FontFamilyName::Named(s) => s.into_owned(), _ => String::new() }",
        ),
        ("StyleProperty", "Underline") | ("StyleProperty", "Strikethrough") => (
            "(({value}) != 0)",
            "if {value} { 1 } else { 0 }",
        ),
        _ => return None,
    };
    Some((to_rust.to_string(), from_rust.to_string()))
}

fn tagged_info(
    ty: &RnxTy,
    enums: &BTreeMap<String, EnumInfo>,
    structs: &BTreeMap<String, StructInfo>,
    opaques: &BTreeMap<String, OpaqueInfo>,
    trait_impls: &BTreeSet<(String, String)>,
    depth: usize,
) -> Option<TaggedInfo> {
    if depth > MAX_PAYLOAD_DEPTH { return None; }
    match ty {
        RnxTy::Option(inner) => {
            let payload = payload_layout(inner, enums, structs, opaques, trait_impls, depth + 1)?;
            Some(TaggedInfo {
                rnx_name: "Option".to_string(),
                rust_path: "std::option::Option".to_string(),
                variants: vec![("None".to_string(), Vec::new()), ("Some".to_string(), vec![payload])],
                field_names: BTreeMap::new(),
                partial: false,
            })
        }
        RnxTy::Result(ok, err) => {
            let ok = match payload_layout(ok, enums, structs, opaques, trait_impls, depth + 1) {
                Some(layout) => layout,
                None => {
                    return None;
                }
            };
            let err = match payload_layout(err, enums, structs, opaques, trait_impls, depth + 1) {
                Some(layout) => layout,
                None => {
                    return None;
                }
            };
            Some(TaggedInfo {
                rnx_name: "Result".to_string(),
                rust_path: "std::result::Result".to_string(),
                variants: vec![("Ok".to_string(), vec![ok]), ("Err".to_string(), vec![err])],
                field_names: BTreeMap::new(),
                partial: false,
            })
        }
        RnxTy::Named { path: _, args } => {
            let info = enum_for(ty, enums)?;
            let mut variants = Vec::new();
            for (variant, fields) in &info.variants {
                let payloads: Option<Vec<PayloadLayout>> = fields.iter()
                    .map(|field| {
                        let mut ty = field.clone();
                        if !args.is_empty() {
                            substitute_ty(&mut ty, &info.type_params, args);
                        }
                        payload_layout(&ty, enums, structs, opaques, trait_impls, depth + 1)
                    })
                    .collect();
                let mut payloads = payloads?;
                if let Some((to_rust, from_rust)) = variant_conversion(&info.rnx_name, variant)
                    && let Some(first) = payloads.first_mut()
                {
                    first.kind = PayloadKind::Convert {
                        inner: Box::new(first.kind.clone()), to_rust, from_rust,
                    };
                }
                variants.push((variant.clone(), payloads));
            }
            if variants.is_empty() { return None; }
            Some(TaggedInfo {
                rnx_name: info.rnx_name.clone(),
                rust_path: info.rust_path.clone(),
                variants,
                field_names: info.field_names.clone(),
                partial: info.partial,
            })
        }
        _ => None,
    }
}

enum ResultKind {
    Scalar(Slot),
    Convert { to_bits: String },
    Buffer { rust_ty: &'static str, view: &'static str },
    TupleVec(PayloadKind),
    String,
    Opaque { rust_path: String, rnx_name: String },
    BorrowedOpaque { rust_path: String, rnx_name: String, copy_expr: String },
    BorrowedHandle { rust_path: String, rnx_name: String },
    Struct { rnx_name: String, fields: Vec<(String, PayloadLayout)>, convert: Option<StructConversion> },
    BorrowedStruct { rnx_name: String, copy_expr: String, fields: Vec<(String, PayloadLayout)> },
    Iterator { item: PayloadLayout, class_name: Option<String> },
    PayloadVec { elem: Box<PayloadLayout>, storage: SliceStorage },
    Tagged(TaggedInfo),
    Option { payload: PayloadLayout },
    Tuple(Vec<PayloadLayout>),
}

struct ResultLayout {
    kind: ResultKind,
    rust_type: String,
    rnx_type: String,
    native_type: String,
}

fn single_slot_from_bits(kind: &PayloadKind, raw: &str) -> Option<String> {
    if payload_slot_count(kind) != 1 {
        return None;
    }
    if let PayloadKind::Struct { fields, .. } = kind {
        if fields.len() == 1 {
            return single_slot_from_bits(&fields[0].1.kind, raw);
        }
    }
    if let PayloadKind::Tagged { info } = kind {
        if info.variants.iter().any(|(_, fields)| !fields.is_empty()) {
            return None;
        }
        let arms = info.variants.iter().enumerate()
            .map(|(index, (variant, _))| format!("{index} => {}::{}", info.rust_path, variant))
            .collect::<Vec<_>>().join(", ");
        let first = info.variants.first().map(|(variant, _)| format!("{}::{}", info.rust_path, variant))?;
        return Some(format!("match ({raw}) {{ {arms}, _ => {first} }}"));
    }
    Some(payload_from_bits(kind, raw))
}

fn single_slot_to_bits(kind: &PayloadKind, value: &str) -> Option<String> {
    if payload_slot_count(kind) != 1 {
        return None;
    }
    if let PayloadKind::Struct { fields, .. } = kind {
        if fields.len() == 1 {
            return single_slot_to_bits(&fields[0].1.kind, &format!("{value}.{}", fields[0].0));
        }
    }
    if let PayloadKind::Tagged { info } = kind {
        if info.variants.iter().any(|(_, fields)| !fields.is_empty()) {
            return None;
        }
        if info.variants.is_empty() {
            return None;
        }
        let arms = info.variants.iter().enumerate()
            .map(|(index, (variant, _))| format!("{} => {index}", rust_variant_pattern(info, variant)))
            .collect::<Vec<_>>().join(", ");
        return Some(format!("match ({value}) {{ {arms}, _ => 0 }}"));
    }
    Some(payload_to_bits(kind, value))
}

fn single_slot_to_rnx_bits(
    kind: &PayloadKind,
    value: &str,
    tmp: &str,
    counter: &mut usize,
    prelude: &mut Vec<String>,
) -> Option<String> {
    match kind {
        PayloadKind::Scalar { float: true, .. } => Some(format!("{value}.toBits()")),
        PayloadKind::Scalar { rust_ty, .. } if rust_ty == "bool" => {
            let flag = fresh_param_name(tmp, counter);
            prelude.push(format!("let {flag}: Int = 0"));
            prelude.push(format!("if {value} {{ {flag} = 1 }}"));
            Some(flag)
        }
        PayloadKind::Scalar { .. } | PayloadKind::Unit => Some(value.to_string()),
        PayloadKind::Opaque { .. } | PayloadKind::BorrowedOpaque { .. } | PayloadKind::BorrowedHandle { .. } => {
            Some(format!("{value}.handle"))
        }
        PayloadKind::Buffer { .. } | PayloadKind::TupleVec { .. } => Some(format!("{value}.handle()")),
        PayloadKind::Tagged { info } => {
            if info.variants.is_empty() || info.variants.iter().any(|(_, fields)| !fields.is_empty()) {
                return None;
            }
            let cases = info.variants.iter().enumerate()
                .map(|(index, (variant, _))| format!("case .{variant}: {index},"))
                .collect::<Vec<_>>().join("\n        ");
            Some(format!("switch ({value}) {{\n        {cases}\n        default: 0,\n    }}"))
        }
        PayloadKind::Struct { fields, .. } if fields.len() == 1 => {
            single_slot_to_rnx_bits(&fields[0].1.kind, &format!("{value}.{}", fields[0].0), tmp, counter, prelude)
        }
        PayloadKind::Convert { inner, .. } => single_slot_to_rnx_bits(inner, value, tmp, counter, prelude),
        _ => None,
    }
}

fn single_slot_from_rnx_bits(
    kind: &PayloadKind,
    slot: &str,
    tmp: &str,
    lines: &mut Vec<String>,
    opaques: &BTreeMap<String, OpaqueInfo>,
) -> Option<String> {
    match kind {
        PayloadKind::Unit => Some("0".to_string()),
        PayloadKind::Scalar { .. } | PayloadKind::Buffer { .. } | PayloadKind::TupleVec { .. }
        | PayloadKind::Opaque { .. } | PayloadKind::BorrowedOpaque { .. } | PayloadKind::BorrowedHandle { .. }
        | PayloadKind::Convert { .. } => {
            Some(payload_from_rnx_slot(kind, slot, lines, tmp, opaques))
        }
        PayloadKind::Tagged { info } => {
            if info.variants.is_empty() || info.variants.iter().any(|(_, fields)| !fields.is_empty()) {
                return None;
            }
            let cases = info.variants.iter().enumerate()
                .map(|(index, (variant, _))| format!("case {index}: {}.{}", info.rnx_name, variant))
                .collect::<Vec<_>>().join(", ");
            let first = format!("{}.{}", info.rnx_name, info.variants[0].0);
            Some(format!("switch ({slot}) {{ {cases}, default: {first} }}"))
        }
        PayloadKind::Struct { fields, .. } if fields.len() == 1 => {
            single_slot_from_rnx_bits(&fields[0].1.kind, slot, tmp, lines, opaques)
        }
        _ => None,
    }
}

fn optional_inner_rnx_type(kind: &PayloadKind) -> Option<String> {
    match kind {
        PayloadKind::Scalar { float: true, .. } => Some("Float".to_string()),
        PayloadKind::Scalar { rust_ty, .. } if rust_ty == "bool" => Some("Bool".to_string()),
        PayloadKind::Scalar { .. } | PayloadKind::Unit => Some("Int".to_string()),
        PayloadKind::Opaque { rnx_name, .. } | PayloadKind::BorrowedOpaque { rnx_name, .. }
        | PayloadKind::BorrowedHandle { rnx_name, .. } => Some(rnx_name.clone()),
        PayloadKind::Tagged { info } => Some(info.rnx_name.clone()),
        PayloadKind::Struct { rnx_name, .. } => Some(rnx_name.clone()),
        PayloadKind::Buffer { view, .. } | PayloadKind::TupleVec { view, .. } => Some(view.clone()),
        PayloadKind::Convert { inner, .. } => optional_inner_rnx_type(inner),
        _ => None,
    }
}

fn optional_bool_binding(
    value: &str,
    kind: &PayloadKind,
    prelude: &mut Vec<String>,
    tmp: &str,
    counter: &mut usize,
) -> Option<String> {
    if !matches!(kind, PayloadKind::Scalar { rust_ty, float: false } if rust_ty == "bool") {
        return None;
    }
    let inner = fresh_param_name(tmp, counter);
    prelude.push(format!("let {inner}: Bool = ({value} ?? false)"));
    Some(format!("({inner} as Bool)"))
}

fn rnx_optional_slot_exprs(value: &str, kind: &PayloadKind, tag: &str, bits: &str) -> Vec<String> {
    if matches!(kind, PayloadKind::String | PayloadKind::BorrowedString) {
        let buf = format!("{bits}_buf");
        return vec![
            format!("let {tag}: Int = 0"),
            format!("if {value} != null {{ {tag} = 1 }}"),
            format!("let {buf} = ByteBuffer.fromString({value} ?? \"\")"),
            format!("let {bits}: Int = 0"),
            format!("if {value} != null {{ {bits} = {buf}.handle }}"),
        ];
    }
    let mut hoisted = Vec::new();
    let mut counter = 0;
    let bound = optional_bool_binding(value, kind, &mut hoisted, "opt", &mut counter)
        .unwrap_or_else(|| value.to_string());
    let inner = single_slot_to_rnx_bits(kind, &bound, bits, &mut counter, &mut hoisted).unwrap_or_else(|| "0".to_string());
    hoisted.push(format!("let {tag}: Int = 0"));
    hoisted.push(format!("if {value} != null {{ {tag} = 1 }}"));
    hoisted.push(format!("let {bits}: Int = 0"));
    hoisted.push(format!("if {value} != null {{ {bits} = {inner} }}"));
    hoisted
}

fn tuple_vec_result(
    inner: &RnxTy,
    enums: &BTreeMap<String, EnumInfo>,
    structs: &BTreeMap<String, StructInfo>,
    opaques: &BTreeMap<String, OpaqueInfo>,
    trait_impls: &BTreeSet<(String, String)>,
) -> Option<PayloadKind> {
    let RnxTy::Tuple(items) = inner else { return None };
    let mut field_from_bits = Vec::new();
    let mut field_to_bits = Vec::new();
    for (index, item) in items.iter().enumerate() {
        let layout = payload_layout(item, enums, structs, opaques, trait_impls, 0)?;
        field_from_bits.push(single_slot_from_bits(&layout.kind, &format!("__raw[{index}]"))?);
        field_to_bits.push(single_slot_to_bits(&layout.kind, &format!("__v.{index}"))?);
    }
    Some(PayloadKind::TupleVec {
        rust_ty: "i64".to_string(),
        view: "UInt64View".to_string(),
        stride: items.len(),
        field_from_bits,
        field_to_bits,
        owned: true,
    })
}

fn result_layout(
    ty: &RnxTy,
    enums: &BTreeMap<String, EnumInfo>,
    structs: &BTreeMap<String, StructInfo>,
    opaques: &BTreeMap<String, OpaqueInfo>,
    trait_impls: &BTreeSet<(String, String)>,
    items: &[RustItem],
) -> Option<ResultLayout> {
    if let Some((_, slot, rnx_ty)) = rust_scalar(ty) {
        let rust_type = match slot {
            Slot::Int => "i64",
            Slot::Float => "f64",
        };
        return Some(ResultLayout {
            kind: ResultKind::Scalar(slot),
            rust_type: rust_type.to_string(),
            rnx_type: rnx_ty.to_string(),
            native_type: rnx_ty.to_string(),
        });
    }
    if let Some(conv) = bitflags_conversion(ty, structs)
        .filter(|_| enum_for(ty, enums).is_none())
        .or_else(|| std_scalar_conversion(ty))
    {
        let is_float = matches!(conv.inner, PayloadKind::Scalar { float: true, .. });
        return Some(ResultLayout {
            kind: ResultKind::Convert { to_bits: conv.from_rust.clone() },
            rust_type: if is_float { "f64".to_string() } else { "i64".to_string() },
            rnx_type: conv.rnx_type.clone(),
            native_type: if is_float { "Float".to_string() } else { "Int".to_string() },
        });
    }
    if let Some((rust_ty, view)) = cow_numeric_slice(ty) {
        return Some(ResultLayout {
            kind: ResultKind::Convert { to_bits: buffer_return_bits("{value}", rust_ty) },
            rust_type: "i64".to_string(),
            rnx_type: view.to_string(),
            native_type: "Int".to_string(),
        });
    }
    if let Some((rust_ty, view, _)) = fixed_numeric_array(ty) {
        return Some(ResultLayout {
            kind: ResultKind::Convert { to_bits: buffer_return_bits("{value}", rust_ty) },
            rust_type: "i64".to_string(),
            rnx_type: view.to_string(),
            native_type: "Int".to_string(),
        });
    }
    if let RnxTy::Ref { inner, .. } = ty {
        if let Some(conv) = std_scalar_conversion(inner) {
            if matches!(conv.inner, PayloadKind::String) {
                return Some(ResultLayout {
                    kind: ResultKind::Convert { to_bits: conv.from_rust.clone() },
                    rust_type: "i64".to_string(),
                    rnx_type: conv.rnx_type,
                    native_type: "Int".to_string(),
                });
            }
        }
    }
    if let RnxTy::Vec(_) = ty {
        if let Some(plan) = enum_slice_plan(ty, enums) {
            let tags = format!(
                "{{ let __tags: Vec<{tag}> = ({{value}}).iter().map(|__v| match __v {{ {arms}, _ => 0 }}).collect(); \
                 let __len = __tags.len() * std::mem::size_of::<{tag}>(); \
                 let __h = rnx_bytes_alloc(__len as i64); \
                 if __h.is_null() {{ rnx_panic(b\"byte buffer out of memory\\0\".as_ptr(), 25) }} \
                 std::ptr::copy_nonoverlapping(__tags.as_ptr() as *const u8, rnx_bytes_data(__h), __len); \
                 __h as i64 }}",
                tag = plan.tag_rust,
                arms = plan.reverse_arms,
            );
            return Some(ResultLayout {
                kind: ResultKind::Convert { to_bits: tags },
                rust_type: "i64".to_string(),
                rnx_type: plan.view,
                native_type: "Int".to_string(),
            });
        }
    }
    if let RnxTy::Vec(inner) = ty {
        if let Some(kind) = tuple_vec_result(inner, enums, structs, opaques, trait_impls) {
            return Some(ResultLayout {
                kind: ResultKind::TupleVec(kind),
                rust_type: "i64".to_string(),
                rnx_type: "UInt64View".to_string(),
                native_type: "Int".to_string(),
            });
        }
    }
    if let Some((rust_ty, view)) = numeric_slice(ty).or_else(|| numeric_vec(ty)) {
        return Some(ResultLayout {
            kind: ResultKind::Buffer { rust_ty, view },
            rust_type: "i64".to_string(),
            rnx_type: view.to_string(),
            native_type: "Int".to_string(),
        });
    }
    if let RnxTy::Iterator(item) = ty {
        let rust_path = iterator_item_rust_ty(item, enums, structs, opaques, items)?;
        let payload = match payload_layout(item, enums, structs, opaques, trait_impls, 0) {
            Some(payload) => payload,
            None => {
                if matches!(item.as_ref(), RnxTy::Named { path, .. } if path.first().map(String::as_str) == Some("Self")) {
                    return None;
                }
                PayloadLayout {
                    kind: PayloadKind::Opaque { rust_path, rnx_name: "Int".to_string() },
                    rnx_type: "Int".to_string(),
                }
            }
        };
        let class_name = iterator_item_class(item, opaques);
        return Some(ResultLayout {
            kind: ResultKind::Iterator { item: payload, class_name },
            rust_type: "i64".to_string(),
            rnx_type: "Array<Int>".to_string(),
            native_type: "Int".to_string(),
        });
    }
    if let RnxTy::Ref { inner, .. } = ty {
        if let RnxTy::Named { path, .. } = inner.as_ref() {
            let name = path.last().map(String::as_str).unwrap_or("");
            if let Some(info) = struct_for(inner, structs) {
                let short = name.rsplit("::").next().unwrap_or(name).to_string();
                let is_copy = trait_impls.iter().any(|(tr, ty)| tr == "Copy" && ty == &short);
                let is_clone = trait_impls.iter().any(|(tr, ty)| tr == "Clone" && ty == &short);
                let copy_expr = if is_copy {
                    "std::ptr::read({value})".to_string()
                } else if is_clone {
                    "({value}).clone()".to_string()
                } else {
                    return None;
                };
                let layout = payload_layout(inner, enums, structs, opaques, trait_impls, 0)?;
                let PayloadKind::Struct { fields, rnx_name, .. } = layout.kind else { return None };
                return Some(ResultLayout {
                    kind: ResultKind::BorrowedStruct { rnx_name, copy_expr, fields },
                    rust_type: "i64".to_string(),
                    rnx_type: info.rnx_name.clone(),
                    native_type: "Int".to_string(),
                });
            }
        }
    }
    if let RnxTy::Option(inner) = ty {
        let payload = payload_layout(inner, enums, structs, opaques, trait_impls, 0)?;
        let inner_rnx = if matches!(payload.kind, PayloadKind::PayloadSlice { .. }) {
            payload.rnx_type.clone()
        } else {
            payload_rnx_type(inner, Some(structs))?
        };
        if inner_rnx.starts_with('(') {
            return None;
        }
        let rnx_type = format!("{inner_rnx}?");
        return Some(ResultLayout {
            kind: ResultKind::Option { payload },
            rust_type: "i64".to_string(),
            rnx_type,
            native_type: "Int".to_string(),
        });
    }
    if let RnxTy::Tuple(items) = ty {
        let fields: Option<Vec<PayloadLayout>> = items.iter()
            .map(|item| payload_layout(item, enums, structs, opaques, trait_impls, 0))
            .collect();
        let fields = fields?;
        return Some(ResultLayout {
            kind: ResultKind::Tuple(fields),
            rust_type: "i64".to_string(),
            rnx_type: ty_name_or(ty, structs),
            native_type: "Int".to_string(),
        });
    }
    if let Some(tagged) = tagged_info(ty, enums, structs, opaques, trait_impls, 0) {
        let rnx_type = if matches!(ty, RnxTy::Result(..)) && tagged.variants.len() == 2 {
            let variant_type = |fields: &[PayloadLayout]| {
                fields.first()
                    .map(|payload| resolved_opaque_class_name(&payload.rnx_type, opaques))
                    .unwrap_or_else(|| "Int".to_string())
            };
            format!("Result<{}, {}>", variant_type(&tagged.variants[0].1), variant_type(&tagged.variants[1].1))
        } else {
            ty_name_or(ty, structs)
        };
        return Some(ResultLayout {
            kind: ResultKind::Tagged(tagged),
            rust_type: "i64".to_string(),
            rnx_type,
            native_type: "Int".to_string(),
        });
    }
    if let Some(layout) = payload_layout(ty, enums, structs, opaques, trait_impls, 0) {
        match layout.kind {
            PayloadKind::String => return Some(ResultLayout {
                kind: ResultKind::String,
                rust_type: "i64".to_string(),
                rnx_type: "String".to_string(),
                native_type: "Int".to_string(),
            }),
            PayloadKind::Opaque { rust_path, rnx_name } => return Some(ResultLayout {
                kind: ResultKind::Opaque { rust_path, rnx_name: rnx_name.clone() },
                rust_type: "i64".to_string(),
                rnx_type: rnx_name,
                native_type: "Int".to_string(),
            }),
            PayloadKind::BorrowedOpaque { rust_path, rnx_name, copy_expr } => return Some(ResultLayout {
                kind: ResultKind::BorrowedOpaque { rust_path, rnx_name: rnx_name.clone(), copy_expr },
                rust_type: "i64".to_string(),
                rnx_type: rnx_name,
                native_type: "Int".to_string(),
            }),
            PayloadKind::BorrowedHandle { rust_path, rnx_name } => return Some(ResultLayout {
                kind: ResultKind::BorrowedHandle { rust_path, rnx_name: rnx_name.clone() },
                rust_type: "i64".to_string(),
                rnx_type: rnx_name,
                native_type: "Int".to_string(),
            }),
            PayloadKind::Struct { rnx_name, fields, convert, .. } => return Some(ResultLayout {
                kind: ResultKind::Struct { rnx_name: rnx_name.clone(), fields, convert: convert.clone() },
                rust_type: "i64".to_string(),
                rnx_type: rnx_name,
                native_type: "Int".to_string(),
            }),
            PayloadKind::TupleVec { ref view, .. } => return Some(ResultLayout {
                kind: ResultKind::TupleVec(layout.kind.clone()),
                rust_type: "i64".to_string(),
                rnx_type: view.clone(),
                native_type: "Int".to_string(),
            }),
            PayloadKind::Tuple { fields } => return Some(ResultLayout {
                kind: ResultKind::Tuple(fields.into_iter().map(|(_, payload)| payload).collect()),
                rust_type: "i64".to_string(),
                rnx_type: ty_name_or(ty, structs),
                native_type: "Int".to_string(),
            }),
            PayloadKind::PayloadSlice { elem, storage } => return Some(ResultLayout {
                rnx_type: format!("Array<{}>", elem.rnx_type),
                kind: ResultKind::PayloadVec { elem, storage },
                rust_type: "i64".to_string(),
                native_type: "Int".to_string(),
            }),
            _ => {}
        }
    }
    None
}

fn ty_name_or(ty: &RnxTy, structs: &BTreeMap<String, StructInfo>) -> String {
    payload_rnx_type(ty, Some(structs)).unwrap_or_else(|| "Int".to_string())
}

struct AsyncPromisePlan {
    bridge_code: String,
    import_line: String,
    wrapper_body: String,
    declared_ret: String,
}

fn opaque_fulfill_expr(rnx_name: &str, opaques: &BTreeMap<String, OpaqueInfo>) -> String {
    opaque_wrap_expr(rnx_name, "payload as Int", opaques)
}

fn async_promise_plan(
    module: &str,
    item: &RustItem,
    symbol: &str,
    call: &str,
    result_ty: Option<&RnxTy>,
    layout: &ResultLayout,
    with_error: bool,
    consume_self: bool,
    tuple_result: Option<&TupleResultInfo>,
    out_slots: bool,
    slots: &[(String, Slot)],
    lifts: &[String],
    prelude: &[String],
    bridge_prelude: &[String],
    native_params: &[String],
    rnx_params: &[String],
    rnx_args: &[String],
    alias: &str,
    enums: &BTreeMap<String, EnumInfo>,
    structs: &BTreeMap<String, StructInfo>,
    opaques: &BTreeMap<String, OpaqueInfo>,
) -> Option<AsyncPromisePlan> {
    let result_ty = result_ty?;
    let rust_output_ty = qualified_rust_ty(result_ty, enums, structs, opaques)?;
    let rnx_type = match tuple_result {
        Some(info) => {
            let raw = format!("({})", info.fields.iter().map(|(_, ty)| ty.as_str()).collect::<Vec<_>>().join(", "));
            layout.rnx_type.replace(&raw, &info.name)
        }
        None => layout.rnx_type.clone(),
    };
    let future_symbol = format!("rnx_future_{}", symbol.strip_prefix("rnx_").unwrap_or(symbol));
    let poll_name = format!("poll_{}", symbol);
    let drop_name = format!("drop_{}", symbol);
    let alloc_buf = |bytes: &str, fill: &str| {
        format!(
            "{{\n        let __out = rnx_bytes_alloc({bytes});\n        \
             if __out.is_null() {{ rnx_panic(b\"byte buffer out of memory\\0\".as_ptr(), 25) }}\n        \
             {fill}\n        \
             rnx_any_box(0, __out as i64 as u64)\n    }}"
        )
    };
    let (output_ty, ok_value, fulfill_lines) = match &layout.kind {
        ResultKind::Scalar(slot) => {
            let ty = rust_ty_text(result_ty).unwrap_or_else(|| layout.rust_type.clone());
            if matches!(slot, Slot::Float) {
                (
                    ty,
                    "rnx_any_box(2, (value as f64).to_bits())".to_string(),
                    vec!["settle.fulfill(payload as Float)".to_string()],
                )
            } else if layout.rnx_type == "Bool" {
                (
                    ty,
                    "rnx_any_box(1, value as u64)".to_string(),
                    vec!["settle.fulfill(payload as Bool)".to_string()],
                )
            } else {
                (
                    ty,
                    "rnx_any_box(0, value as u64)".to_string(),
                    vec!["settle.fulfill(payload as Int)".to_string()],
                )
            }
        }
        ResultKind::Opaque { rust_path, rnx_name } => (
            rust_path.clone(),
            "{\n        let handle = Box::into_raw(Box::new(value)) as i64;\n        rnx_any_box(0, handle as u64)\n    }".to_string(),
            vec![format!("settle.fulfill({})", opaque_fulfill_expr(rnx_name, opaques))],
        ),
        ResultKind::BorrowedOpaque { copy_expr, rust_path, rnx_name } => (
            rust_path.clone(),
            format!(
                "{{\n        let handle = Box::into_raw(Box::new({})) as i64;\n        rnx_any_box(0, handle as u64)\n    }}",
                copy_expr.replace("{value}", "value")
            ),
            vec![format!("settle.fulfill({})", opaque_fulfill_expr(rnx_name, opaques))],
        ),
        ResultKind::String => (
            "String".to_string(),
            "{\n        let text = rnx_string_from_utf8(value.as_ptr(), value.len());\n        let boxed = rnx_any_box(3, text as u64);\n        rnx_release_str(text);\n        boxed\n    }".to_string(),
            vec!["settle.fulfill(payload as String)".to_string()],
        ),
        ResultKind::Convert { to_bits } => {
            let converted = to_bits.replace("{value}", "value");
            if layout.rnx_type == "String" {
                (
                    rust_output_ty,
                    format!(
                        "{{\n        let __text_val = {converted};\n        let text = rnx_string_from_utf8(__text_val.as_ptr(), __text_val.len());\n        let boxed = rnx_any_box(3, text as u64);\n        rnx_release_str(text);\n        boxed\n    }}"
                    ),
                    vec!["settle.fulfill(payload as String)".to_string()],
                )
            } else if layout.rust_type == "f64" {
                (
                    rust_output_ty,
                    format!("rnx_any_box(2, (({converted}) as f64).to_bits())"),
                    vec!["settle.fulfill(payload as Float)".to_string()],
                )
            } else {
                let expr = if layout.rnx_type.ends_with("View") {
                    format!("{}.fromHandle(payload as Int)", layout.rnx_type)
                } else {
                    "payload as Int".to_string()
                };
                (
                    rust_output_ty,
                    format!("rnx_any_box(0, (({converted}) as i64) as u64)"),
                    vec![format!("settle.fulfill({expr})")],
                )
            }
        }
        ResultKind::Buffer { rust_ty, view } => (
            rust_output_ty,
            format!(
                "{{\n        let byte_len = value.len() * std::mem::size_of::<{rust_ty}>();\n        \
                 let handle = rnx_bytes_alloc(byte_len as i64);\n        \
                 if handle.is_null() {{ rnx_panic(b\"byte buffer out of memory\\0\".as_ptr(), 25) }}\n        \
                 std::ptr::copy_nonoverlapping(value.as_ptr() as *const u8, rnx_bytes_data(handle), byte_len);\n        \
                 rnx_any_box(0, handle as i64 as u64)\n    }}"
            ),
            vec![format!("settle.fulfill({view}.fromHandle(payload as Int))")],
        ),
        ResultKind::TupleVec(kind @ PayloadKind::TupleVec { view, .. }) => (
            rust_output_ty,
            format!("rnx_any_box(0, ({}) as u64)", payload_to_bits(kind, "value")),
            vec![format!("settle.fulfill({view}.fromHandle(payload as Int))")],
        ),
        ResultKind::PayloadVec { elem, storage } => {
            let slice_kind = PayloadKind::PayloadSlice { elem: elem.clone(), storage: *storage };
            let mut lines = Vec::new();
            let expr = payload_from_rnx_slot_named(
                &slice_kind, "(payload as Int)", &mut lines, "__pv", opaques, tuple_result,
            );
            lines.push(format!("settle.fulfill({expr})"));
            (
                rust_output_ty,
                format!("rnx_any_box(0, ({}) as u64)", payload_to_bits(&slice_kind, "value")),
                lines,
            )
        }
        ResultKind::Struct { rnx_name, fields, convert } => {
            let width = fields.iter().map(|field| payload_slot_count(&field.1.kind)).sum::<usize>().max(1) * 8;
            let binds: Vec<String> = if let Some(conv) = convert {
                conv.from_rust.iter().map(|expr| expr.replace("{value}", "value")).collect()
            } else {
                fields.iter().map(|(name, _)| format!("value.{name}")).collect()
            };
            let writes = field_writes(fields, &binds, 0);
            let mut lines = vec!["let __out_slots = new ByteBuffer(payload as Int)".to_string()];
            let values = field_decodes(fields, "__out_slots", 0, "__s", &mut lines, opaques);
            lines.push(format!("settle.fulfill({rnx_name}({}))", values.join(", ")));
            (
                rust_output_ty,
                alloc_buf(
                    &width.to_string(),
                    &format!("let slots = rnx_bytes_data(__out) as *mut i64;\n        {};", writes.join(";\n        ")),
                ),
                lines,
            )
        }
        ResultKind::Tuple(fields) => {
            let width = fields.iter().map(|field| payload_slot_count(&field.kind)).sum::<usize>().max(1) * 8;
            let binds: Vec<String> = (0..fields.len()).map(|p| format!("__t{p}")).collect();
            let writes = field_writes(&named_payloads(fields), &binds, 0);
            let mut lines = vec!["let __out_slots = new ByteBuffer(payload as Int)".to_string()];
            let values = field_decodes(&named_payloads(fields), "__out_slots", 0, "__t", &mut lines, opaques);
            let expr = if let Some(info) = tuple_result {
                format!("{}({})", info.name, values.join(", "))
            } else {
                format!("({})", values.join(", "))
            };
            lines.push(format!("settle.fulfill({expr})"));
            (
                rust_output_ty,
                alloc_buf(
                    &width.to_string(),
                    &format!(
                        "let ({}) = value;\n        let slots = rnx_bytes_data(__out) as *mut i64;\n        {};",
                        binds.join(", "),
                        writes.join(";\n        ")
                    ),
                ),
                lines,
            )
        }
        ResultKind::Option { payload } => {
            let width = payload_slot_count(&payload.kind).max(1) * 8;
            let writes = field_writes(&named_payloads(std::slice::from_ref(payload)), &["__v0".to_string()], 0);
            let some_body = alloc_buf(
                &width.to_string(),
                &format!("let slots = rnx_bytes_data(__out) as *mut i64;\n            {};", writes.join(";\n            ")),
            );
            let mut lines = vec![
                "let __opt_raw = payload as Int".to_string(),
                "if __opt_raw == 0 {".to_string(),
                "    settle.fulfill(null)".to_string(),
                "} else {".to_string(),
                "    let __opt_slots = new ByteBuffer(__opt_raw)".to_string(),
            ];
            let mut decode_lines = Vec::new();
            let values = field_decodes(&named_payloads(std::slice::from_ref(payload)), "__opt_slots", 0, "__v", &mut decode_lines, opaques);
            for line in decode_lines {
                lines.push(format!("    {line}"));
            }
            lines.push(format!(
                "    settle.fulfill({})",
                values.first().cloned().unwrap_or_else(|| "null".to_string())
            ));
            lines.push("}".to_string());
            (
                rust_output_ty,
                format!("match value {{\n        None => rnx_any_box(0, 0),\n        Some(__v0) => {some_body},\n    }}"),
                lines,
            )
        }
        ResultKind::Tagged(info) => {
            let width = (1 + tagged_slot_width(info)) * 8;
            let mut arms: Vec<String> = info.variants.iter().enumerate().map(|(index, (variant, fields))| {
                let binds: Vec<String> = (0..fields.len()).map(|p| format!("__v{p}")).collect();
                let writes = field_writes(&named_payloads(fields), &binds, 0);
                let pattern = if binds.is_empty() {
                    rust_variant_pattern(info, variant)
                } else {
                    rust_variant(info, variant, &binds)
                };
                format!("{pattern} => {{ {} {index} }}",
                    if writes.is_empty() { String::new() } else { format!("{}; ", writes.join("; ")) })
            }).collect();
            arms.push("_ => 0".to_string());
            let mut lines = vec![
                "let __tag_slots = new ByteBuffer(payload as Int)".to_string(),
                "let __tag = __tag_slots.readInt64LE(0)".to_string(),
            ];
            lines.extend(tagged_wrapper_result_into(info, "__tag_slots", "__tag", 1, opaques, false, tuple_result));
            (
                rust_output_ty,
                alloc_buf(
                    &width.to_string(),
                    &format!(
                        "let __base = rnx_bytes_data(__out) as *mut i64;\n        \
                         let slots = __base.add(1);\n        \
                         let __tag: i64 = match value {{\n            {}\n        }};\n        \
                         *__base = __tag;",
                        arms.join(",\n            ")
                    ),
                ),
                lines,
            )
        }
        _ => return None,
    };
    let reason_box = |receiver: &str, ingest: &str| {
        format!(
            "let text = rnx_string_from_utf8({receiver}.as_ptr(), {receiver}.len());\n        \
             if text.is_null() {{\n            (*out).flag = 0;\n        }} else {{\n            \
             (*out).flag = 2;\n            (*out).value = rnx_any_box(3, text as u64);\n            \
             (*out).error = {ingest};\n            \
             rnx_release_str(text);\n        }}"
        )
    };
    let ready_arms = if with_error {
        format!(
            "Ok(core::task::Poll::Ready(Ok(value))) => {{\n        \
             (*out).flag = 1;\n        (*out).value = {ok_value};\n    }}\n    \
             Ok(core::task::Poll::Ready(Err(__err))) => {{\n        {}\n    }}",
            reason_box("__err", "rnx_ingest_rust_error(&__err)")
        )
    } else {
        format!(
            "Ok(core::task::Poll::Ready(value)) => {{\n        \
             (*out).flag = 1;\n        (*out).value = {ok_value};\n    }}"
        )
    };
    let future_output_ty = if with_error {
        format!("std::result::Result<{output_ty}, String>")
    } else {
        output_ty.clone()
    };
    let poll_code = format!(
        "unsafe extern \"C\" fn {poll_name}(ptr: *mut u8, ctx: *const (), out: *mut RnxFutureOutcome) {{\n    \
         RNX_FUTURE_POLL.with(|cell| cell.set(true));\n    \
         let polled = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {{\n        \
         let fut = &mut *(ptr as *mut Box<\n            \
         dyn core::future::Future<Output = {future_output_ty}>>);\n        \
         let fut = std::pin::Pin::new_unchecked(&mut **fut);\n        \
         fut.poll(&mut *(ctx as *mut core::task::Context<'_>))\n    }}));\n    \
         RNX_FUTURE_POLL.with(|cell| cell.set(false));\n    \
         match polled {{\n        \
         {ready_arms}\n        \
         Ok(core::task::Poll::Pending) => {{ (*out).flag = 0; }}\n        \
         Err(payload) => {{\n            \
         let reason = if let Some(text) = payload.downcast_ref::<&'static str>() {{\n                \
         (*text).to_string()\n            \
         }} else if let Some(text) = payload.downcast_ref::<String>() {{\n                \
         text.clone()\n            \
         }} else {{\n                \
         \"Rust future panicked\".to_string()\n            \
         }};\n            \
         {}\n        \
         }}\n    \
         }}\n}}\n\n",
        reason_box("reason", "rnx_ingest_panic(&reason)")
    );
    let mut start_params: Vec<String> = slots
        .iter()
        .map(|(name, slot)| {
            let ty = match slot { Slot::Int => "i64", Slot::Float => "f64" };
            format!("{name}: {ty}")
        })
        .collect();
    start_params.push("__done: i64".to_string());
    let invocation = format!("{}({})", call, lifts.join(", "));
    let prelude_lines = bridge_prelude.iter().map(|line| format!("    {line}\n")).collect::<String>();
    let start_code = format!(
        "#[no_mangle]\npub unsafe extern \"C\" fn {future_symbol}({}) -> i64 {{\n{prelude_lines}    \
         let fut: Box<dyn core::future::Future<Output = {future_output_ty}>> =\n        \
         Box::new({invocation});\n    \
         let ptr = Box::into_raw(Box::new(fut)) as *mut u8;\n    \
         let done_task = __rnx_sched_register3(__done as u64);\n    \
         let poll_task = rnx_future_poll_task();\n    \
         if done_task <= 0 || poll_task <= 0 {{\n        \
         drop(Box::from_raw(ptr as *mut Box<\n            \
         dyn core::future::Future<Output = {future_output_ty}>>));\n        \
         return -1\n    \
         }}\n    \
         let id = __rnx_future_start(poll_task, done_task, ptr as i64, \
         {poll_name} as i64, {drop_name} as i64);\n    \
         if id <= 0 {{\n        \
         drop(Box::from_raw(ptr as *mut Box<\n            \
         dyn core::future::Future<Output = {future_output_ty}>>));\n    \
         }}\n    \
         id\n}}\n\n",
        start_params.join(", ")
    );
    let drop_code = format!(
        "unsafe extern \"C\" fn {drop_name}(ptr: *mut u8) {{\n    \
         drop(Box::from_raw(ptr as *mut Box<\n        \
         dyn core::future::Future<Output = {future_output_ty}>>));\n}}\n\n"
    );
    let mut import_params = native_params.to_vec();
    import_params.push("__done: Any".to_string());
    let import = format!(
        "    fn {future_symbol}({}): Int as {alias}",
        import_params.join(", ")
    );
    let mut call_args = rnx_args.to_vec();
    let out_slots_width = if out_slots {
        let count = match &layout.kind {
            ResultKind::Tagged(info) => tagged_slot_width(info),
            ResultKind::Option { payload } => payload_slot_count(&payload.kind),
            ResultKind::Tuple(fields) => fields.iter().map(|field| payload_slot_count(&field.kind)).sum(),
            ResultKind::Struct { fields, .. } | ResultKind::BorrowedStruct { fields, .. } => {
                fields.iter().map(|(_, field)| payload_slot_count(&field.kind)).sum()
            }
            _ => 1,
        };
        call_args.push("out_slots.handle".to_string());
        Some(count.max(1) * 8)
    } else {
        None
    };
    call_args.push("done".to_string());
    let rnx_name = rnx_function_name(&item.name);
    let qualified = if module.is_empty() {
        item.name.clone()
    } else {
        format!("{module}::{}", item.name)
    };
    let mut wrapper = String::new();
    if !item.doc.is_empty() {
        wrapper.push_str(&docs_to_rnx(&item.doc));
    }
    wrapper.push_str(&format!(
        "fn {rnx_name}({}): Promise<{}> {{\n",
        rnx_params.join(", "),
        rnx_type,
    ));
    for line in prelude {
        wrapper.push_str(&format!("    {line}\n"));
    }
    if let Some(width) = out_slots_width {
        wrapper.push_str(&format!("    let out_slots = ByteBuffer.allocate({width})\n"));
    }
    let mut fulfill_block = String::new();
    for line in &fulfill_lines {
        fulfill_block.push_str(&format!("            {line}\n"));
    }
    let clear_self = if consume_self { "    this.handle = 0\n" } else { "" };
    wrapper.push_str(&format!(
        "    let wr = Promise.withResolvers<{}>()\n    \
         let settle = wr.promise\n    \
         let done = (payload: Any, flag: Int, error: Int): Void => {{\n        \
         if flag == 0 {{\n{fulfill_block}        }} else {{\n            settle.rejectForeign(payload as String, error)\n        }}\n    \
         }}\n    \
         let id: Int = 0\n    \
         unsafe {{ id = {alias}({}) }}\n{clear_self}    \
         if id > 0 {{\n        \
         wr.promise.bindFuture(id)\n    \
         }} else {{\n        \
         wr.reject(\"Rust future `{qualified}` could not start\")\n    \
         }}\n    \
         return wr.promise\n}}\n\n",
        rnx_type,
        call_args.join(", "),
    ));
    Some(AsyncPromisePlan {
        bridge_code: format!("{start_code}{poll_code}{drop_code}"),
        import_line: import,
        wrapper_body: wrapper,
        declared_ret: format!(": Promise<{}>", rnx_type),
    })
}

fn add_sync_error_check(wrapper: String, alias: &str) -> String {
    let marker = format!("{alias}(");
    let mut out = String::new();
    for line in wrapper.lines() {
        out.push_str(line);
        out.push('\n');
        if !line.contains("unsafe {") || !line.contains(&marker) {
            continue;
        }
        let indent = line.len().saturating_sub(line.trim_start().len());
        let pad = " ".repeat(indent);
        out.push_str(&format!("{pad}let __native_error = __rnx_error_take_last()\n"));
        out.push_str(&format!("{pad}if __native_error > 0 {{\n"));
        out.push_str(&format!("{pad}    let __native_reason = __rnx_error_record_message(__native_error)\n"));
        out.push_str(&format!("{pad}    __rnx_async_reject(__native_reason, __native_error)\n"));
        out.push_str(&format!("{pad}}}\n"));
    }
    out
}

fn buffer_result_body(call: &str, rust_ty: &str) -> String {
    format!(
        "    let value = {call};\n    \
         let byte_len = value.len() * std::mem::size_of::<{rust_ty}>();\n    \
         let handle = rnx_bytes_alloc(byte_len as i64);\n    \
         if handle.is_null() {{ rnx_panic(b\"byte buffer out of memory\\0\".as_ptr(), 25) }}\n    \
         std::ptr::copy_nonoverlapping(value.as_ptr() as *const u8, rnx_bytes_data(handle), byte_len);\n    \
         handle as i64\n"
    )
}

fn suffix_for_rust_type(ty: &str) -> String {
    let ty = ty.trim();
    let base = ty.split('<').next().unwrap_or(ty);
    let name = base.rsplit("::").next().unwrap_or(base);
    let mut out = match primitive_ty(name) {
        Some(prim) => suffix_for(&prim),
        None => name.to_string(),
    };
    if let Some(start) = ty.find('<') {
        let end = ty.rfind('>').unwrap_or(ty.len());
        for arg in split_generic_args(&ty[start + 1..end]) {
            out.push_str(&suffix_for_rust_type(arg.trim()));
        }
    }
    out
}

fn suffix_for(ty: &RnxTy) -> String {
    match ty {
        RnxTy::I8 => "I8".into(), RnxTy::I16 => "I16".into(), RnxTy::I32 => "I32".into(),
        RnxTy::I64 => "I64".into(), RnxTy::Isize => "Isize".into(), RnxTy::U8 => "U8".into(),
        RnxTy::U16 => "U16".into(), RnxTy::U32 => "U32".into(), RnxTy::U64 => "U64".into(),
        RnxTy::Usize => "Usize".into(), RnxTy::Bool => "Bool".into(), RnxTy::Char => "Char".into(),
        RnxTy::F32 => "F32".into(), RnxTy::F64 => "F64".into(),
        RnxTy::Named { path, .. } => {
            let name = path.last().cloned().unwrap_or_default();
            match primitive_ty(&name) {
                Some(ty) => suffix_for(&ty),
                None => name,
            }
        },
        _ => String::new(),
    }
}

fn module_segments(module: &str, item: &RustItem) -> Vec<String> {
    let mut segments = vec![module.to_string()];
    let mut item_path = item.path.clone();
    if item.owner.is_none() && !item_path.is_empty() {
        item_path.pop();
    }
    for part in item_path {
        let part = plain_segment(&part);
        if part.is_empty() {
            continue;
        }
        if segments.last() != Some(&part) {
            segments.push(part);
        }
    }
    segments
}

fn call_path(module: &str, item: &RustItem) -> String {
    if let Some(crate_name) = crate::rustdep::docs::item_external_crate(item) {
        let mut path: Vec<String> = item.rust_def_path.iter().skip(2).cloned().collect();
        if item.owner.is_some() {
            if path.last().map(String::as_str) == Some(item.name.as_str()) {
                path.pop();
            }
        } else if path.last().map(String::as_str) != Some(item.name.as_str()) {
            path.push(item.name.clone());
        }
        return format!("{crate_name}::{}", path.join("::"));
    }
    let mut segments = vec!["crate".to_string()];
    if item.owner.is_none() && !item.rust_def_path.is_empty() {
        let mut path = item.rust_def_path.clone();
        if path.last().map(String::as_str) == Some(item.name.as_str()) {
            path.pop();
        }
        segments.push(module.to_string());
        for (index, part) in clean_path(&path).enumerate() {
            if index == 0 && &part == module {
                continue;
            }
            segments.push(part);
        }
    } else if item.owner.is_some() && !item.rust_def_path.is_empty() && !item.item_id.is_empty() {
        segments.push(module.to_string());
        let mut path = item.rust_def_path.clone();
        if path.last().map(String::as_str) == Some(item.name.as_str()) {
            path.pop();
        }
        for (index, part) in clean_path(&path).enumerate() {
            if index == 0 && &part == module {
                continue;
            }
            segments.push(part);
        }
        return segments.join("::");
    } else {
        segments.extend(module_segments(module, item));
    }
    if let Some(owner) = &item.owner {
        if segments.last() != Some(owner) {
            segments.push(owner.clone());
        }
    }
    segments.join("::")
}

fn symbol_for(module: &str, item: &RustItem, suffix: &str) -> String {
    let mut segments = module_segments(module, item);
    if let Some(owner) = &item.owner {
        if segments.last() != Some(owner) {
            segments.push(owner.clone());
        }
    }
    format!("rnx_{}_{}{}", symbol_stem(&segments), item.name, suffix)
}

fn contains_unsupported(ty: &RnxTy) -> bool {
    match ty {
        RnxTy::Unsupported(_) => true,
        RnxTy::Slice(inner) | RnxTy::Vec(inner) | RnxTy::Option(inner) | RnxTy::Future(inner) | RnxTy::Iterator(inner)
        | RnxTy::Ref { inner, .. } | RnxTy::Ptr { inner, .. } | RnxTy::Array(inner, _) => contains_unsupported(inner),
        RnxTy::ImplTrait { traits, target, .. } => {
            traits.iter().flat_map(|bound| bound.args.iter()).any(contains_unsupported)
                || contains_unsupported(target)
        }
        RnxTy::Callback { inputs, output, .. } => {
            inputs.iter().any(contains_unsupported)
                || output.as_ref().is_some_and(|ty| contains_unsupported(ty))
        }
        RnxTy::Result(ok, err) => contains_unsupported(ok) || contains_unsupported(err),
        RnxTy::Tuple(items) => items.iter().any(contains_unsupported),
        RnxTy::Named { args, .. } => args.iter().any(contains_unsupported),
        RnxTy::Assoc { self_ty, trait_args, args, .. } => {
            contains_unsupported(self_ty)
                || trait_args.iter().any(contains_unsupported)
                || args.iter().any(contains_unsupported)
        }
        _ => false,
    }
}

fn resolve_impl_trait(ty: &mut RnxTy) {
    resolve_impl_trait_at(ty, "parameter");
}

fn resolve_impl_trait_at(ty: &mut RnxTy, position: &str) {
    match ty {
        RnxTy::ImplTrait { kind, traits, trait_name, target, .. } => {
            for bound in traits.iter_mut() {
                for arg in bound.args.iter_mut() {
                    resolve_impl_trait_at(arg, position);
                }
            }
            resolve_impl_trait_at(target, position);
            let names: Vec<String> = if traits.is_empty() {
                vec![trait_name.clone()]
            } else {
                traits.iter().map(|bound| bound.short_name()).collect()
            };
            if *kind == TraitSetKind::Dyn && traits.len() > 1 {
                *ty = RnxTy::Unsupported(format!(
                    "trait object dyn {}: only one non-auto trait is allowed (E0225)",
                    names.join(" + ")
                ));
            } else if traits.len() <= 1
                && matches!(trait_name.as_str(), "Into" | "RangeBounds" | "AsRef" | "ToString" | "IntoIterator")
                && !contains_unsupported(target)
            {
                *ty = (**target).clone();
            } else if traits.len() > 1 {
                *ty = RnxTy::Unsupported(format!("impl {} {position} has no concrete type binding", names.join(" + ")));
            } else {
                *ty = RnxTy::Unsupported(format!("impl {trait_name} {position} has no concrete type binding"));
            }
        }
        RnxTy::Slice(inner) | RnxTy::Vec(inner) | RnxTy::Option(inner) | RnxTy::Future(inner)
        | RnxTy::Iterator(inner) | RnxTy::Ref { inner, .. } | RnxTy::Ptr { inner, .. } => {
            resolve_impl_trait_at(inner, position);
        }
        RnxTy::Array(inner, _) => resolve_impl_trait(inner),
        RnxTy::Result(ok, err) => {
            resolve_impl_trait_at(ok, position);
            resolve_impl_trait_at(err, position);
        }
        RnxTy::Tuple(items) => {
            for item in items {
                resolve_impl_trait_at(item, position);
            }
        }
        RnxTy::Named { args, .. } => {
            for arg in args {
                resolve_impl_trait_at(arg, position);
            }
        }
        _ => {}
    }
}

fn is_concrete_type_name(name: &str) -> bool {
    !name.is_empty() && !name.starts_with('\'')
        && !name.contains(|c: char| matches!(c, '<' | '>' | '&' | '*' | '(' | ')' | '[' | ']'))
}

fn is_marker_bound(trait_name: &str) -> bool {
    matches!(trait_name, "Send" | "Sync" | "Sized" | "Unpin" | "UnwindSafe" | "RefUnwindSafe")
}

fn bound_arg_implementor(
    item: &RustItem,
    param: &str,
    enums: &BTreeMap<String, EnumInfo>,
    structs: &BTreeMap<String, StructInfo>,
    opaques: &BTreeMap<String, OpaqueInfo>,
) -> Option<String> {
    let bounds: Vec<String> = item.trait_bounds.get(param).cloned().unwrap_or_default();
    let args = match bounds.iter().find_map(|bound| item.trait_bound_args.get(&(param.to_string(), bound.clone()))) {
        Some(args) => args,
        None => {
            if bounds.iter().any(|bound| bound == "IntoIterator") {
                let elem_ty = item
                    .assoc_bindings
                    .iter()
                    .find(|((bound_param, trait_name, assoc), _)| {
                        bound_param == param && trait_name == "IntoIterator" && assoc == "Item"
                    })
                    .map(|(_, bound)| bound.clone())?;
                let elem = qualified_rust_ty(&elem_ty, enums, structs, opaques)
                    .or_else(|| rust_ty_text(&elem_ty))?;
                return Some(format!("Vec<{elem}>"));
            }
            let fallback = item
                .trait_bound_args
                .iter()
                .find(|((bound_param, _), _)| bound_param == param)
                .map(|(_, args)| args)?;
            fallback
        }
    };
    if args.len() != 1 {
        return None;
    }
    let item_params: BTreeSet<String> = item.type_params.iter().chain(item.fn_type_params.iter()).cloned().collect();
    let mut referenced_params = BTreeSet::new();
    collect_type_param_names(&args[0], &item_params, &mut referenced_params);
    if !referenced_params.is_empty() || contains_unsupported(&args[0]) {
        return None;
    }
    if bounds.iter().any(|bound| bound == "RangeBounds") {
        return matches!(
            &args[0],
            RnxTy::I8 | RnxTy::I16 | RnxTy::I32 | RnxTy::I64 | RnxTy::Isize
                | RnxTy::U8 | RnxTy::U16 | RnxTy::U32 | RnxTy::U64 | RnxTy::Usize
        )
        .then(|| rust_ty_text(&args[0]))
        .flatten()
        .map(|scalar| format!("std::ops::Range<{scalar}>"));
    }
    if bounds.iter().any(|bound| bound == "IntoIterator") {
        let elem = qualified_rust_ty(&args[0], enums, structs, opaques)
            .or_else(|| rust_ty_text(&args[0]))?;
        return Some(format!("Vec<{elem}>"));
    }
    if bounds.iter().any(|bound| bound == "Into") {
        return qualified_rust_ty(&args[0], enums, structs, opaques).or_else(|| concrete_bound_arg(&args[0]));
    }
    concrete_bound_arg(&args[0]).filter(|name| {
        !item.type_params.contains(name) && !item.fn_type_params.contains(name)
    })
}

fn impl_bound_implementor(item: &RustItem, param: &str) -> Option<String> {
    let mut candidates: BTreeSet<String> = BTreeSet::new();
    for (bound_param, traits) in &item.impl_bounds {
        if bound_param != param {
            continue;
        }
        for trait_name in traits {
            if is_marker_bound(trait_name) {
                continue;
            }
            for (registered, implementor) in item.trait_impls.iter() {
                if registered != trait_name || implementor == "*" {
                    continue;
                }
                let name = implementor.rsplit("::").next().unwrap_or(implementor);
                if is_concrete_type_name(name) {
                    candidates.insert(name.to_string());
                }
            }
        }
    }
    if candidates.len() == 1 {
        return candidates.into_iter().next();
    }
    let primitives: Vec<String> = candidates.into_iter().filter(|name| primitive_ty(name).is_some()).collect();
    if primitives.len() == 1 {
        primitives.into_iter().next()
    } else {
        None
    }
}

fn resolve_item_monomorph(
    item: &RustItem,
    monomorphs: &[Vec<String>],
    qualified_types: &BTreeMap<String, String>,
    enums: &BTreeMap<String, EnumInfo>,
    structs: &BTreeMap<String, StructInfo>,
    opaques: &BTreeMap<String, OpaqueInfo>,
) -> Option<Vec<String>> {
    let params: Vec<String> = item.type_params.iter().chain(item.fn_type_params.iter()).cloned().collect();
    if params.is_empty() {
        return None;
    }
    let hint_key: String = rnx_function_name(&item.name)
        .chars()
        .filter(|ch| *ch != '_')
        .flat_map(char::to_lowercase)
        .collect();
    let hint = if item.owner.is_none() {
        CALL_SITE_HINTS.with(|hints| {
            let sets = hints.borrow();
            let tuples = sets.get(&hint_key)?;
            let mut matching = tuples.iter().filter(|tuple| tuple.len() == params.len());
            let first = matching.next()?.clone();
            matching.next().is_none().then_some(first)
        })
    } else {
        None
    };
    let owner_defaults: Option<Vec<String>> = item.owner.as_ref().and_then(|owner| {
        if item.type_params.is_empty() {
            return None;
        }
        let sets: BTreeSet<Vec<String>> = opaques.values()
            .filter(|info| {
                (info.facade_name == *owner || info.module_path.last().map(String::as_str) == Some(owner.as_str()))
                    && info.generic_types.len() == item.type_params.len()
                    && !info.generic_types.iter().any(|arg| {
                        arg.starts_with('\'') || (arg.len() == 1 && arg.chars().all(|c| c.is_ascii_uppercase()))
                    })
            })
            .map(|info| info.generic_types.clone())
            .collect();
        if sets.len() == 1 {
            return sets.into_iter().next();
        }
        let simple_sets: Vec<Vec<String>> = sets.into_iter()
            .filter(|types| types.iter().all(|arg| {
                arg == "()" || (!arg.contains("::") && !arg.contains('<') && !arg.contains(' '))
            }))
            .collect();
        if simple_sets.len() == 1 {
            return simple_sets.into_iter().next();
        }
        None
    });
    let mut matching = monomorphs.iter().filter(|tuple| tuple.len() == params.len());
    let module_tuple = matching.next();
    let module_tuple = if matching.next().is_some() { None } else { module_tuple };
    let mut tuple = Vec::with_capacity(params.len());
    for (index, param) in params.iter().enumerate() {
        if item.callback_params.contains_key(param) {
            tuple.push(param.clone());
            continue;
        }
        let bound = bound_arg_implementor(item, param, enums, structs, opaques)
            .or_else(|| impl_bound_implementor(item, param))
            .or_else(|| owner_defaults.as_ref().and_then(|defaults| defaults.get(index).cloned()));
        let name = hint
            .as_ref()
            .and_then(|types| types.get(index).cloned())
            .or_else(|| bound)
            .or_else(|| module_tuple.and_then(|types| types.get(index).cloned()))?;
        tuple.push(qualified_types.get(&name).cloned().unwrap_or(name));
    }
    if let Some(owner) = &item.owner {
        if let Some(index) = params.iter().position(|param| param == owner) {
            if !is_concrete_type_name(&tuple[index]) {
                return None;
            }
        } else {
            for (index, arg) in item.owner_args.iter().enumerate() {
                if arg.starts_with('\'') || params.contains(arg) {
                    continue;
                }
                if tuple.get(index).is_some_and(|name| name != arg) {
                    return None;
                }
            }
        }
    }
    Some(tuple)
}

fn apply_assoc_bindings(ty: &mut RnxTy, item: &RustItem, params: &[String], types: &[String], generic_params: &BTreeSet<String>, depth: usize) {
    if depth > 8 {
        return;
    }
    match ty {
        RnxTy::Assoc { self_ty, trait_path, name, .. } => {
            apply_assoc_bindings(self_ty, item, params, types, generic_params, depth + 1);
            let bound = match self_ty.as_ref() {
                RnxTy::Named { path, .. } if path.len() == 1 && generic_params.contains(&path[0]) => {
                    let param = path[0].clone();
                    let trait_short = trait_path.last().cloned().unwrap_or_default();
                    item.assoc_bindings
                        .get(&(param.clone(), trait_short.clone(), name.clone()))
                        .cloned()
                        .or_else(|| {
                            item.assoc_bindings
                                .iter()
                                .find(|((p, _, a), _)| *p == param && *a == *name)
                                .map(|(_, bound)| bound.clone())
                        })
                }
                _ => None,
            };
            if let Some(bound) = bound {
                substitute(&mut bound.clone(), params, types);
                *ty = bound;
                apply_assoc_bindings(ty, item, params, types, generic_params, depth + 1);
            }
        }
        RnxTy::Slice(inner) | RnxTy::Vec(inner) | RnxTy::Option(inner) | RnxTy::Future(inner)
        | RnxTy::Iterator(inner) | RnxTy::Ref { inner, .. } | RnxTy::Ptr { inner, .. }
        | RnxTy::Array(inner, _) => apply_assoc_bindings(inner, item, params, types, generic_params, depth),
        RnxTy::Result(ok, err) => {
            apply_assoc_bindings(ok, item, params, types, generic_params, depth);
            apply_assoc_bindings(err, item, params, types, generic_params, depth);
        }
        RnxTy::Tuple(items) => {
            for entry in items {
                apply_assoc_bindings(entry, item, params, types, generic_params, depth);
            }
        }
        RnxTy::Named { args, .. } => {
            for arg in args {
                apply_assoc_bindings(arg, item, params, types, generic_params, depth);
            }
        }
        RnxTy::Callback { inputs, output, .. } => {
            for input in inputs {
                apply_assoc_bindings(input, item, params, types, generic_params, depth);
            }
            if let Some(output) = output {
                apply_assoc_bindings(output, item, params, types, generic_params, depth);
            }
        }
        RnxTy::ImplTrait { traits, target, .. } => { for arg in traits.iter_mut().flat_map(|b| b.args.iter_mut()) { apply_assoc_bindings(arg, item, params, types, generic_params, depth); } apply_assoc_bindings(target, item, params, types, generic_params, depth); },
        _ => {}
    }
}

fn instantiate(
    sig: &FnSig,
    item: &RustItem,
    monomorphs: &[Vec<String>],
    qualified_types: &BTreeMap<String, String>,
    resolved: Option<&[String]>,
) -> Vec<(String, FnSig, Vec<String>)> {
    let concrete_monomorphs: Vec<Vec<String>> = monomorphs.iter().map(|tuple| {
        tuple.iter().map(|name| qualified_types.get(name).cloned().unwrap_or_else(|| name.clone())).collect()
    }).collect();
    let monomorphs = &concrete_monomorphs;
    let all_params: Vec<String> = item.type_params.iter().chain(item.fn_type_params.iter()).cloned().collect();
    let generic_params: BTreeSet<String> = all_params.iter().cloned().collect();
    let data_params: Vec<String> = all_params
        .iter()
        .filter(|param| !item.callback_params.contains_key(*param))
        .cloned()
        .collect();
    if !item.callback_params.is_empty() {
        let resolved_data = resolved.map(|types| {
            data_params.iter().filter_map(|param| {
                let index = all_params.iter().position(|candidate| candidate == param)?;
                types.get(index).cloned()
            }).collect::<Vec<_>>()
        });
        let matched: Vec<&[String]> = if let Some(types) = &resolved_data {
            if types.len() == data_params.len() && !data_params.is_empty() { vec![types.as_slice()] } else { Vec::new() }
        } else if data_params.is_empty() {
            Vec::new()
        } else {
            monomorphs.iter().filter(|types| types.len() == data_params.len()).map(Vec::as_slice).collect()
        };
        if matched.is_empty() {
            let mut concrete = sig.clone();
            for (_, ty) in concrete.params.iter_mut() {
                substitute_callback(ty, &item.callback_params);
                resolve_impl_trait(ty);
            }
            if let Some(result) = concrete.result.as_mut() {
                substitute_callback(result, &item.callback_params);
                resolve_impl_trait_at(result, "return");
            }
            for (_, ty) in concrete.params.iter_mut() {
                apply_assoc_bindings(ty, item, &item.type_params, &[], &generic_params, 0);
            }
            if let Some(result) = concrete.result.as_mut() {
                apply_assoc_bindings(result, item, &item.type_params, &[], &generic_params, 0);
            }
            return vec![(String::new(), concrete, Vec::new())];
        }
        let single = matched.len() == 1;
        return matched
            .into_iter()
            .map(move |types| {
                let suffix = if single {
                    String::new()
                } else {
                    types.iter().map(|name| suffix_for_rust_type(name)).collect()
                };
                let mut concrete = sig.clone();
                for (_, ty) in concrete.params.iter_mut() {
                    apply_assoc_bindings(ty, item, &data_params, types, &generic_params, 0);
                    substitute_callback(ty, &item.callback_params);
                    substitute(ty, &data_params, types);
                    resolve_impl_trait(ty);
                }
                if let Some(result) = concrete.result.as_mut() {
                    apply_assoc_bindings(result, item, &data_params, types, &generic_params, 0);
                    substitute_callback(result, &item.callback_params);
                    substitute(result, &data_params, types);
                    resolve_impl_trait_at(result, "return");
                }
                (suffix, concrete, types.to_vec())
            })
            .collect();
    }
    if !item.is_generic {
        let mut concrete = sig.clone();
        for (_, ty) in concrete.params.iter_mut() {
            resolve_impl_trait(ty);
        }
        if let Some(result) = concrete.result.as_mut() {
            resolve_impl_trait_at(result, "return");
        }
        return vec![(String::new(), concrete, Vec::new())];
    }
    let params: Vec<String> = item.type_params.iter().chain(item.fn_type_params.iter()).cloned().collect();
    let matched: Vec<&[String]> = if let Some(types) = resolved {
        if types.len() == params.len() { vec![types] } else { Vec::new() }
    } else {
        monomorphs.iter().filter(|types| types.len() == params.len()).map(Vec::as_slice).collect()
    };
    let single = matched.len() == 1;
    matched
        .into_iter()
        .map(move |types| {
            let suffix: String = if single { String::new() } else { types.iter().map(|t| suffix_for_rust_type(t)).collect() };
            let mut concrete = sig.clone();
            for (_, ty) in concrete.params.iter_mut() {
                apply_assoc_bindings(ty, item, &params, types, &generic_params, 0);
                substitute(ty, &params, types);
                resolve_impl_trait(ty);
            }
            if let Some(result) = concrete.result.as_mut() {
                apply_assoc_bindings(result, item, &params, types, &generic_params, 0);
                substitute(result, &params, types);
                resolve_impl_trait_at(result, "return");
            }
            (suffix, concrete, types.to_vec())
        })
        .collect()
}

fn substitute_ty(ty: &mut RnxTy, params: &[String], types: &[RnxTy]) {
    if let RnxTy::Named { path, args } = ty {
        if path.len() == 1 {
            if let Some(index) = params.iter().position(|param| param == &path[0]) {
                if let Some(replacement) = types.get(index) {
                    *ty = replacement.clone();
                    return;
                }
            }
        }
        for arg in args {
            substitute_ty(arg, params, types);
        }
    }
    match ty {
        RnxTy::Slice(inner) | RnxTy::Vec(inner) | RnxTy::Option(inner) | RnxTy::Future(inner) | RnxTy::Iterator(inner) => substitute_ty(inner, params, types),
        RnxTy::Array(inner, _) => substitute_ty(inner, params, types),
        RnxTy::Result(ok, err) => { substitute_ty(ok, params, types); substitute_ty(err, params, types); },
        RnxTy::Tuple(items) => for item in items { substitute_ty(item, params, types); },
        RnxTy::Assoc { self_ty, trait_args, args, .. } => {
            substitute_ty(self_ty, params, types);
            for arg in trait_args.iter_mut().chain(args.iter_mut()) {
                substitute_ty(arg, params, types);
            }
        }
        RnxTy::Callback { inputs, output, .. } => {
            for input in inputs {
                substitute_ty(input, params, types);
            }
            if let Some(output) = output {
                substitute_ty(output, params, types);
            }
        }
        RnxTy::Ref { inner, .. } | RnxTy::Ptr { inner, .. } => substitute_ty(inner, params, types),
        RnxTy::ImplTrait { traits, target, .. } => { for arg in traits.iter_mut().flat_map(|b| b.args.iter_mut()) { substitute_ty(arg, params, types); } substitute_ty(target, params, types); },
        _ => {}
    }
}

fn binding_key(types: &[RnxTy]) -> String {
    types.iter().map(RnxTy::ty_text).collect::<Vec<_>>().join(", ")
}

fn binding_rust_ty(ty: &RnxTy) -> Option<String> {
    if matches!(ty, RnxTy::Unit) {
        return Some("()".to_string());
    }
    qualified_rust_ty(ty, &BTreeMap::new(), &BTreeMap::new(), &BTreeMap::new())
        .or_else(|| rust_ty_text(ty))
}

fn split_generic_args(text: &str) -> Vec<&str> {
    let mut args = Vec::new();
    let mut depth = 0usize;
    let mut start = 0usize;
    for (idx, ch) in text.char_indices() {
        match ch {
            '<' | '(' | '[' => depth += 1,
            '>' | ')' | ']' => depth = depth.saturating_sub(1),
            ',' if depth == 0 => {
                args.push(text[start..idx].trim());
                start = idx + 1;
            }
            _ => {}
        }
    }
    let tail = text[start..].trim();
    if !tail.is_empty() {
        args.push(tail);
    }
    args
}

fn parse_substitute_ty(text: &str) -> Option<RnxTy> {
    let trimmed = text.trim();
    if trimmed == "()" {
        return Some(RnxTy::Unit);
    }
    if let Some(scalar) = primitive_ty(trimmed) {
        return Some(scalar);
    }
    if let Some(rest) = trimmed.strip_prefix('&') {
        let rest = rest.trim_start();
        let (mutable, inner_str) = if let Some(after) = rest.strip_prefix("mut ") {
            (true, after.trim())
        } else {
            (false, rest)
        };
        let inner = parse_substitute_ty(inner_str)?;
        return Some(RnxTy::Ref { mutable, inner: Box::new(inner) });
    }
    if let Some(lt) = trimmed.find('<')
        && trimmed.ends_with('>')
    {
        let base = trimmed[..lt].trim();
        let inner = &trimmed[lt + 1..trimmed.len() - 1];
        let parsed_args: Vec<RnxTy> = split_generic_args(inner)
            .into_iter()
            .filter(|part| !part.starts_with('\''))
            .map(parse_substitute_ty)
            .collect::<Option<Vec<_>>>()?;
        let path: Vec<String> = base.split("::").map(str::trim).map(str::to_string).collect();
        let last = path.last().map(String::as_str).unwrap_or("");
        if last == "Option" && parsed_args.len() == 1 {
            return Some(RnxTy::Option(Box::new(parsed_args.into_iter().next()?)));
        }
        if last == "Vec" && parsed_args.len() == 1 {
            return Some(RnxTy::Vec(Box::new(parsed_args.into_iter().next()?)));
        }
        return Some(RnxTy::Named { path, args: parsed_args });
    }
    Some(RnxTy::Named {
        path: trimmed.split("::").map(str::trim).map(str::to_string).collect(),
        args: Vec::new(),
    })
}

fn substitute(ty: &mut RnxTy, params: &[String], types: &[String]) {
    if let RnxTy::Named { path, .. } = ty {
        if path.len() == 1 {
            if let Some(index) = params.iter().position(|p| p == &path[0]) {
                if let Some(replacement) = types.get(index) {
                    if let Some(parsed) = parse_substitute_ty(replacement) {
                        *ty = parsed;
                        return;
                    }
                    *path = replacement.split("::").map(str::to_string).collect();
                }
            }
        }
    }
    match ty {
        RnxTy::Named { args, .. } => for arg in args { substitute(arg, params, types); },
        RnxTy::Vec(inner) | RnxTy::Option(inner) | RnxTy::Future(inner) | RnxTy::Slice(inner)
        | RnxTy::Iterator(inner) => substitute(inner, params, types),
        RnxTy::Array(inner, _) => substitute(inner, params, types),
        RnxTy::Result(ok, err) => { substitute(ok, params, types); substitute(err, params, types); }
        RnxTy::Tuple(items) => for item in items { substitute(item, params, types); },
        RnxTy::Assoc { self_ty, trait_args, args, .. } => {
            substitute(self_ty, params, types);
            for arg in trait_args.iter_mut().chain(args.iter_mut()) {
                substitute(arg, params, types);
            }
        }
        RnxTy::Callback { inputs, output, .. } => {
            for input in inputs {
                substitute(input, params, types);
            }
            if let Some(output) = output {
                substitute(output, params, types);
            }
        }
        RnxTy::Ref { inner, .. } | RnxTy::Ptr { inner, .. } => substitute(inner, params, types),
        RnxTy::ImplTrait { traits, target, .. } => { for arg in traits.iter_mut().flat_map(|b| b.args.iter_mut()) { substitute(arg, params, types); } substitute(target, params, types); },
        _ => {}
    }
}

fn resolve_unresolved_impl_trait(ty: &mut RnxTy, trait_name: &str, impl_name: &str) {
    if let RnxTy::Unsupported(reason) = ty
        && reason.starts_with("impl ")
        && reason.contains(trait_name)
        && reason.ends_with("has no concrete type binding")
    {
        *ty = RnxTy::Named { path: vec![impl_name.to_string()], args: Vec::new() };
        return;
    }
    match ty {
        RnxTy::Named { args, .. } => args.iter_mut().for_each(|arg| resolve_unresolved_impl_trait(arg, trait_name, impl_name)),
        RnxTy::Slice(inner) | RnxTy::Vec(inner) | RnxTy::Option(inner) | RnxTy::Future(inner)
        | RnxTy::Iterator(inner) | RnxTy::Ref { inner, .. } | RnxTy::Ptr { inner, .. } => {
            resolve_unresolved_impl_trait(inner, trait_name, impl_name)
        }
        RnxTy::Array(inner, _) => resolve_unresolved_impl_trait(inner, trait_name, impl_name),
        RnxTy::Result(ok, err) => {
            resolve_unresolved_impl_trait(ok, trait_name, impl_name);
            resolve_unresolved_impl_trait(err, trait_name, impl_name);
        }
        RnxTy::Tuple(items) => items.iter_mut().for_each(|item| resolve_unresolved_impl_trait(item, trait_name, impl_name)),
        RnxTy::ImplTrait { traits, target, .. } => { for arg in traits.iter_mut().flat_map(|b| b.args.iter_mut()) { resolve_unresolved_impl_trait(arg, trait_name, impl_name); } resolve_unresolved_impl_trait(target, trait_name, impl_name); },
        RnxTy::Callback { inputs, output, .. } => {
            inputs.iter_mut().for_each(|item| resolve_unresolved_impl_trait(item, trait_name, impl_name));
            if let Some(output) = output {
                resolve_unresolved_impl_trait(output, trait_name, impl_name);
            }
        }
        _ => {}
    }
}

pub(crate) fn collect_impl_trait_names(ty: &RnxTy, out: &mut BTreeSet<String>) {
    match ty {
        RnxTy::ImplTrait { traits, trait_name, .. } => {
            if traits.is_empty() {
                out.insert(trait_name.clone());
            } else {
                for bound in traits {
                    out.insert(bound.short_name());
                }
            }
        }
        RnxTy::Named { args, .. } => args.iter().for_each(|arg| collect_impl_trait_names(arg, out)),
        RnxTy::Slice(inner) | RnxTy::Vec(inner) | RnxTy::Option(inner) | RnxTy::Future(inner)
        | RnxTy::Iterator(inner) | RnxTy::Ref { inner, .. } | RnxTy::Ptr { inner, .. } => {
            collect_impl_trait_names(inner, out)
        }
        RnxTy::Array(inner, _) => collect_impl_trait_names(inner, out),
        RnxTy::Result(ok, err) => {
            collect_impl_trait_names(ok, out);
            collect_impl_trait_names(err, out);
        }
        RnxTy::Tuple(items) => items.iter().for_each(|item| collect_impl_trait_names(item, out)),
        RnxTy::Callback { inputs, output, .. } => {
            inputs.iter().for_each(|item| collect_impl_trait_names(item, out));
            if let Some(output) = output {
                collect_impl_trait_names(output, out);
            }
        }
        _ => {}
    }
}

fn collect_impl_trait_nodes(ty: &RnxTy, out: &mut Vec<RnxTy>) {
    match ty {
        RnxTy::ImplTrait { traits, target, .. } => {
            out.push(ty.clone());
            for bound in traits {
                for arg in &bound.args {
                    collect_impl_trait_nodes(arg, out);
                }
            }
            collect_impl_trait_nodes(target, out);
        }
        RnxTy::Named { args, .. } => {
            for arg in args {
                collect_impl_trait_nodes(arg, out);
            }
        }
        RnxTy::Assoc { self_ty, trait_args, args, .. } => {
            collect_impl_trait_nodes(self_ty, out);
            for arg in trait_args.iter().chain(args.iter()) {
                collect_impl_trait_nodes(arg, out);
            }
        }
        RnxTy::Slice(inner) | RnxTy::Vec(inner) | RnxTy::Option(inner) | RnxTy::Future(inner)
        | RnxTy::Iterator(inner) | RnxTy::Ref { inner, .. } | RnxTy::Ptr { inner, .. } => {
            collect_impl_trait_nodes(inner, out)
        }
        RnxTy::Array(inner, _) => collect_impl_trait_nodes(inner, out),
        RnxTy::Result(ok, err) => {
            collect_impl_trait_nodes(ok, out);
            collect_impl_trait_nodes(err, out);
        }
        RnxTy::Tuple(items) => {
            for item in items {
                collect_impl_trait_nodes(item, out);
            }
        }
        RnxTy::Callback { inputs, output, .. } => {
            for input in inputs {
                collect_impl_trait_nodes(input, out);
            }
            if let Some(output) = output {
                collect_impl_trait_nodes(output, out);
            }
        }
        _ => {}
    }
}

fn resolve_impl_trait_set(
    bounds: &[TraitBound],
    type_params: &BTreeSet<String>,
    traits: &[TraitDef],
) -> Option<(String, Vec<(TraitDef, Vec<RnxTy>)>)> {
    let mut parts: Vec<String> = Vec::new();
    let mut primaries: Vec<(TraitDef, Vec<RnxTy>)> = Vec::new();
    for bound in bounds {
        let short = bound.short_name();
        let def = traits.iter().find(|def| def.name == short)?;
        let bindings: Vec<RnxTy> = if def.type_params.is_empty() {
            Vec::new()
        } else if bound.args.len() == def.type_params.len()
            && bound.args.iter().all(|arg| !type_params.iter().any(|param| contains_param_value(arg, param)))
        {
            bound.args.clone()
        } else {
            def.type_param_defaults.iter().cloned().collect::<Option<Vec<_>>>()?
        };
        parts.push(format!("{short}={}", binding_key(&bindings)));
        primaries.push((def.clone(), bindings));
    }
    Some((parts.join("+"), primaries))
}

fn bind_impl_trait_set_adapter(
    ty: &mut RnxTy,
    key: &str,
    impl_name: &str,
    type_params: &BTreeSet<String>,
    traits: &[TraitDef],
) {
    match ty {
        RnxTy::ImplTrait { traits: bounds, target, .. } => {
            if bounds.len() > 1
                && let Some((node_key, _)) = resolve_impl_trait_set(bounds, type_params, traits)
                && node_key == key
            {
                *ty = RnxTy::Named { path: vec![impl_name.to_string()], args: Vec::new() };
                return;
            }
            for bound in bounds.iter_mut() {
                for arg in bound.args.iter_mut() {
                    bind_impl_trait_set_adapter(arg, key, impl_name, type_params, traits);
                }
            }
            bind_impl_trait_set_adapter(target, key, impl_name, type_params, traits);
        }
        RnxTy::Named { args, .. } => {
            for arg in args.iter_mut() {
                bind_impl_trait_set_adapter(arg, key, impl_name, type_params, traits);
            }
        }
        RnxTy::Slice(inner) | RnxTy::Vec(inner) | RnxTy::Option(inner) | RnxTy::Future(inner)
        | RnxTy::Iterator(inner) | RnxTy::Ref { inner, .. } | RnxTy::Ptr { inner, .. } => {
            bind_impl_trait_set_adapter(inner, key, impl_name, type_params, traits)
        }
        RnxTy::Array(inner, _) => bind_impl_trait_set_adapter(inner, key, impl_name, type_params, traits),
        RnxTy::Result(ok, err) => {
            bind_impl_trait_set_adapter(ok, key, impl_name, type_params, traits);
            bind_impl_trait_set_adapter(err, key, impl_name, type_params, traits);
        }
        RnxTy::Tuple(items) => {
            for item in items.iter_mut() {
                bind_impl_trait_set_adapter(item, key, impl_name, type_params, traits);
            }
        }
        RnxTy::Callback { inputs, output, .. } => {
            for input in inputs.iter_mut() {
                bind_impl_trait_set_adapter(input, key, impl_name, type_params, traits);
            }
            if let Some(output) = output {
                bind_impl_trait_set_adapter(output, key, impl_name, type_params, traits);
            }
        }
        _ => {}
    }
}

fn bind_item_impl_trait_set_adapters(
    item: &mut RustItem,
    key: &str,
    impl_name: &str,
    traits: &[TraitDef],
) {
    let type_params: BTreeSet<String> = item.type_params.iter().chain(item.fn_type_params.iter()).cloned().collect();
    if let Some(sig) = item.typed_signature.as_mut() {
        for (_, ty) in sig.params.iter_mut() {
            bind_impl_trait_set_adapter(ty, key, impl_name, &type_params, traits);
        }
    }
}

fn bind_impl_trait_adapter(ty: &mut RnxTy, trait_name: &str, impl_name: &str) {
    if matches!(ty, RnxTy::ImplTrait { traits, trait_name: found, .. } if found == trait_name && traits.len() <= 1) {
        *ty = RnxTy::Named { path: vec![impl_name.to_string()], args: Vec::new() };
        return;
    }
    match ty {
        RnxTy::Named { args, .. } => args.iter_mut().for_each(|arg| bind_impl_trait_adapter(arg, trait_name, impl_name)),
        RnxTy::Slice(inner) | RnxTy::Vec(inner) | RnxTy::Option(inner) | RnxTy::Future(inner)
        | RnxTy::Iterator(inner) | RnxTy::Ref { inner, .. } | RnxTy::Ptr { inner, .. } => {
            bind_impl_trait_adapter(inner, trait_name, impl_name)
        }
        RnxTy::Array(inner, _) => bind_impl_trait_adapter(inner, trait_name, impl_name),
        RnxTy::Result(ok, err) => {
            bind_impl_trait_adapter(ok, trait_name, impl_name);
            bind_impl_trait_adapter(err, trait_name, impl_name);
        }
        RnxTy::Tuple(items) => items.iter_mut().for_each(|item| bind_impl_trait_adapter(item, trait_name, impl_name)),
        RnxTy::ImplTrait { traits, target, .. } => { for arg in traits.iter_mut().flat_map(|b| b.args.iter_mut()) { bind_impl_trait_adapter(arg, trait_name, impl_name); } bind_impl_trait_adapter(target, trait_name, impl_name); },
        RnxTy::Callback { inputs, output, .. } => {
            inputs.iter_mut().for_each(|item| bind_impl_trait_adapter(item, trait_name, impl_name));
            if let Some(output) = output {
                bind_impl_trait_adapter(output, trait_name, impl_name);
            }
        }
        _ => {}
    }
}

fn replace_dyn_impl_trait(
    ty: &mut RnxTy,
    concrete: &str,
    candidates: &[String],
    trait_impls: &BTreeSet<(String, String)>,
    bound: &mut bool,
) {
    match ty {
        RnxTy::ImplTrait { kind, traits, target, .. } => {
            let e0225 = *kind == TraitSetKind::Dyn && traits.len() > 1;
            let gate_ok = !e0225 && traits.iter().all(|bound_trait| {
                let short = bound_trait.short_name();
                let evidence = trait_impls.iter().any(|(trait_name, _)| trait_name == &short);
                !evidence
                    || trait_impls.contains(&(short.clone(), "*".to_string()))
                    || candidates.iter().any(|candidate| trait_impls.contains(&(short.clone(), candidate.clone())))
            });
            if gate_ok {
                *ty = RnxTy::Named { path: vec![concrete.to_string()], args: Vec::new() };
                *bound = true;
                return;
            }
            for bound_trait in traits.iter_mut() {
                for arg in bound_trait.args.iter_mut() {
                    replace_dyn_impl_trait(arg, concrete, candidates, trait_impls, bound);
                }
            }
            replace_dyn_impl_trait(target, concrete, candidates, trait_impls, bound);
        }
        RnxTy::Named { args, .. } => {
            for arg in args.iter_mut() {
                replace_dyn_impl_trait(arg, concrete, candidates, trait_impls, bound);
            }
        }
        RnxTy::Ref { inner, .. } | RnxTy::Ptr { inner, .. } => {
            replace_dyn_impl_trait(inner, concrete, candidates, trait_impls, bound)
        }
        RnxTy::Option(inner) | RnxTy::Vec(inner) | RnxTy::Slice(inner) | RnxTy::Future(inner)
        | RnxTy::Iterator(inner) => replace_dyn_impl_trait(inner, concrete, candidates, trait_impls, bound),
        RnxTy::Array(inner, _) => replace_dyn_impl_trait(inner, concrete, candidates, trait_impls, bound),
        RnxTy::Result(ok, err) => {
            replace_dyn_impl_trait(ok, concrete, candidates, trait_impls, bound);
            replace_dyn_impl_trait(err, concrete, candidates, trait_impls, bound);
        }
        RnxTy::Tuple(items) => {
            for item in items.iter_mut() {
                replace_dyn_impl_trait(item, concrete, candidates, trait_impls, bound);
            }
        }
        RnxTy::Callback { inputs, output, .. } => {
            for input in inputs.iter_mut() {
                replace_dyn_impl_trait(input, concrete, candidates, trait_impls, bound);
            }
            if let Some(output) = output {
                replace_dyn_impl_trait(output, concrete, candidates, trait_impls, bound);
            }
        }
        _ => {}
    }
}

pub fn call_site_hint_values(item_name: &str, index: usize, has_self: bool) -> BTreeSet<String> {
    let hint_key: String = rnx_function_name(item_name)
        .chars()
        .filter(|ch| *ch != '_')
        .flat_map(char::to_lowercase)
        .collect();
    if has_self && index == 0 {
        return BTreeSet::new();
    }
    let hint_index = if has_self { index - 1 } else { index };
    CALL_SITE_HINTS
        .with(|hints| hints.borrow().get(&hint_key).cloned())
        .unwrap_or_default()
        .iter()
        .filter_map(|tuple| tuple.get(hint_index))
        .cloned()
        .collect()
}

fn bind_dyn_trait_concrete_params(
    item: &mut RustItem,
    opaques: &BTreeMap<String, OpaqueInfo>,
    trait_impls: &BTreeSet<(String, String)>,
) {
    let type_params: BTreeSet<String> = item
        .type_params
        .iter()
        .chain(item.fn_type_params.iter())
        .cloned()
        .collect();
    let Some(sig) = item.typed_signature.as_mut() else { return };
    let has_self = sig.params.first().is_some_and(|(name, _)| name == "self");
    for (index, (param_name, ty)) in sig.params.iter_mut().enumerate() {
        if type_params.contains(param_name) {
            continue;
        }
        let values = call_site_hint_values(&item.name, index, has_self);
        if values.is_empty() {
            continue;
        }
        let collected: Vec<&String> = values.iter().collect();
        let [value] = collected.as_slice() else { continue };
        let last = value.rsplit("::").next().unwrap_or(value.as_str());
        let matched: Vec<&OpaqueInfo> = opaques
            .iter()
            .filter(|(key, info)| {
                key.as_str() == value.as_str()
                    || key.as_str() == last
                    || info.rnx_name == value.as_str()
                    || info.rnx_name == last
                    || info.rust_path.rsplit("::").next() == Some(last)
            })
            .map(|(_, info)| info)
            .collect();
        if matched.len() != 1 {
            continue;
        }
        let concrete = matched[0].rnx_name.clone();
        let mut candidates = vec![concrete.rsplit("::").next().unwrap_or(&concrete).to_string()];
        let rust_last = matched[0].rust_path.rsplit("::").next().unwrap_or("").to_string();
        if !rust_last.is_empty() && !candidates.contains(&rust_last) {
            candidates.push(rust_last);
        }
        let mut bound = false;
        replace_dyn_impl_trait(ty, &concrete, &candidates, trait_impls, &mut bound);
    }
}

fn bind_item_impl_trait_adapters(item: &mut RustItem, trait_name: &str, impl_name: &str) {
    if let Some(sig) = item.typed_signature.as_mut() {
        for (_, ty) in sig.params.iter_mut() {
            bind_impl_trait_adapter(ty, trait_name, impl_name);
        }
    }
}

fn resolve_item_unresolved_impl_traits(item: &mut RustItem, trait_name: &str, impl_name: &str) {
    if let Some(sig) = item.typed_signature.as_mut() {
        for (_, ty) in sig.params.iter_mut() {
            resolve_unresolved_impl_trait(ty, trait_name, impl_name);
        }
        if let Some(result) = sig.result.as_mut() {
            resolve_unresolved_impl_trait(result, trait_name, impl_name);
        }
    }
    for ty in item.callback_params.values_mut() {
        resolve_unresolved_impl_trait(ty, trait_name, impl_name);
    }
}

fn substitute_callback(ty: &mut RnxTy, callbacks: &BTreeMap<String, RnxTy>) {
    if let RnxTy::Named { path, args } = ty {
        if path.len() == 1 && args.is_empty() {
            if let Some(replacement) = callbacks.get(&path[0]) {
                *ty = replacement.clone();
                return;
            }
        }
    }
    match ty {
        RnxTy::Named { args, .. } => for arg in args { substitute_callback(arg, callbacks); },
        RnxTy::Slice(inner) | RnxTy::Vec(inner) | RnxTy::Option(inner) | RnxTy::Future(inner) | RnxTy::Iterator(inner)
        | RnxTy::Ref { inner, .. } | RnxTy::Ptr { inner, .. } => substitute_callback(inner, callbacks),
        RnxTy::Array(inner, _) => substitute_callback(inner, callbacks),
        RnxTy::Result(ok, err) => { substitute_callback(ok, callbacks); substitute_callback(err, callbacks); }
        RnxTy::Tuple(items) => for item in items { substitute_callback(item, callbacks); },
        RnxTy::ImplTrait { traits, target, .. } => { for arg in traits.iter_mut().flat_map(|b| b.args.iter_mut()) { substitute_callback(arg, callbacks); } substitute_callback(target, callbacks); },
        RnxTy::Callback { inputs, output, .. } => {
            for ty in inputs { substitute_callback(ty, callbacks); }
            if let Some(ty) = output { substitute_callback(ty, callbacks); }
        }
        _ => {}
    }
}

fn bounds_satisfied(item: &RustItem, rust_types: &[String], trait_impls: &BTreeSet<(String, String)>) -> bool {
    bounds_satisfied_with_assoc(item, rust_types, trait_impls, &BTreeMap::new())
}

fn bounds_satisfied_with_assoc(
    item: &RustItem,
    rust_types: &[String],
    trait_impls: &BTreeSet<(String, String)>,
    trait_assoc_impls: &BTreeMap<(String, String, String), String>,
) -> bool {
    let all_params: Vec<&String> = item.type_params.iter().chain(item.fn_type_params.iter()).collect();
    for (param, traits) in &item.impl_bounds {
        if item.callback_params.contains_key(param) {
            continue;
        }
        let Some(index) = all_params.iter().position(|p| *p == param) else { continue };
        let Some(ty) = rust_types.get(index) else { continue };
        let name = ty.rsplit("::").next().unwrap_or(ty).trim().to_string();
        let is_primitive = primitive_ty(&name).is_some();
        for trait_name in traits {
            if matches!(trait_name.as_str(), "Send" | "Sync" | "Sized" | "Unpin" | "Static") {
                continue;
            }
            if is_primitive
                && matches!(trait_name.as_str(), "AsRef" | "AsMut" | "Read" | "Write" | "Seek" | "Iterator" | "IntoIterator" | "ExactSizeIterator" | "DoubleEndedIterator" | "RangeBounds" | "Source" | "Sample" | "Rng" | "RngCore" | "SeedableRng")
            {
                return false;
            }
            if is_primitive
                && matches!(trait_name.as_str(), "Clone" | "Copy" | "Debug" | "Default" | "PartialEq" | "Eq" | "PartialOrd" | "Ord" | "Hash" | "Display" | "ToString")
            {
                continue;
            }
            if item.trait_bound_args.contains_key(&(param.to_string(), trait_name.clone()))
                && matches!(
                    trait_name.as_str(),
                    "AsRef" | "Into" | "ToString" | "RangeBounds" | "IntoIterator"
                )
            {
                continue;
            }
            if !trait_impls.iter().any(|(registered, _)| registered == trait_name) {
                continue;
            }
            if !trait_impls.contains(&(trait_name.clone(), name.clone()))
                && !trait_impls.contains(&(trait_name.clone(), "*".to_string()))
            {
                return false;
            }
            for ((bound_param, bound_trait, assoc), expected) in &item.assoc_bindings {
                if bound_param != param || bound_trait != trait_name {
                    continue;
                }
                let Some(actual) = trait_assoc_impls.get(&(trait_name.clone(), name.clone(), assoc.clone())) else { continue };
                let mut wanted = expected.clone();
                let param_names: Vec<String> = all_params.iter().map(|p| (*p).clone()).collect();
                substitute(&mut wanted, &param_names, rust_types);
                if actual != &wanted.ty_text() {
                    return false;
                }
            }
        }
    }
    true
}

fn named_tuple_result(
    rnx_name: &str,
    layout: &ResultLayout,
    structs: &BTreeMap<String, StructInfo>,
    enums: &BTreeMap<String, EnumInfo>,
    opaques: &BTreeMap<String, OpaqueInfo>,
) -> Option<TupleResultInfo> {
    let fields: Vec<PayloadLayout> = match &layout.kind {
        ResultKind::Tuple(fields) => fields.clone(),
        ResultKind::PayloadVec { elem, .. } => match &elem.kind {
            PayloadKind::Tuple { fields } => fields.iter().map(|(_, field)| field.clone()).collect(),
            _ => return None,
        },
        ResultKind::Tagged(info) => {
            let mut nested = None;
            for (_, fields) in &info.variants {
                if let [field] = fields.as_slice() {
                    if let PayloadKind::Tuple { fields: inner } = &field.kind {
                        nested = Some(inner.iter().map(|(_, layout)| layout.clone()).collect::<Vec<_>>());
                        break;
                    }
                }
            }
            nested?
        }
        _ => return None,
    };
    if fields.is_empty() {
        return None;
    }
    let name = tuple_result_name(rnx_name, structs, enums, opaques);
    let rendered = fields.iter().enumerate().map(|(index, field)| {
        let ty = specialized_class_name(&field.rnx_type, opaques).unwrap_or_else(|| field.rnx_type.clone());
        (format!("field{index}"), ty)
    }).collect();
    Some(TupleResultInfo { name, fields: rendered })
}

fn tuple_result_name(
    rnx_name: &str,
    structs: &BTreeMap<String, StructInfo>,
    enums: &BTreeMap<String, EnumInfo>,
    opaques: &BTreeMap<String, OpaqueInfo>,
) -> String {
    let normalized: String = rnx_name.chars().map(|c| if c == '_' { ' ' } else { c }).collect();
    let base = format!("{}Result", normalized.split_whitespace().map(capitalize).collect::<String>());
    let mut known: BTreeSet<String> = structs.values().map(|info| info.rnx_name.clone())
        .chain(enums.values().map(|info| info.rnx_name.clone()))
        .chain(opaques.values().map(|info| info.rnx_name.clone()))
        .collect();
    known.extend(["Int", "Float", "Bool", "String", "Result", "ByteBuffer"].iter().map(|name| name.to_string()));
    if !known.contains(&base) {
        return base;
    }
    let mut index = 2;
    loop {
        let candidate = format!("{base}{index}");
        if !known.contains(&candidate) {
            return candidate;
        }
        index += 1;
    }
}

fn contains_param_value(ty: &RnxTy, param: &str) -> bool {
    match ty {
        RnxTy::Named { path, .. } => path.len() == 1 && path[0] == param,
        RnxTy::Slice(inner) | RnxTy::Vec(inner) | RnxTy::Option(inner) | RnxTy::Future(inner)
        | RnxTy::Iterator(inner) | RnxTy::Array(inner, _) | RnxTy::Ref { inner, .. }
        | RnxTy::Ptr { inner, .. } => contains_param_value(inner, param),
        RnxTy::Result(ok, err) => contains_param_value(ok, param) || contains_param_value(err, param),
        RnxTy::Tuple(items) => items.iter().any(|item| contains_param_value(item, param)),
        RnxTy::ImplTrait { traits, target, .. } => traits.iter().flat_map(|b| b.args.iter()).any(|arg| contains_param_value(arg, param)) || contains_param_value(target, param),
        _ => false,
    }
}

fn snake_ident(name: &str) -> String {
    let mut out = String::new();
    for (index, ch) in name.chars().enumerate() {
        if ch.is_uppercase() {
            if index > 0 && out.chars().last().is_some_and(|last| last.is_ascii_lowercase()) {
                out.push('_');
            }
            for lower in ch.to_lowercase() {
                out.push(lower);
            }
        } else if ch.is_ascii_alphanumeric() || ch == '_' {
            out.push(ch);
        } else {
            out.push('_');
        }
    }
    out
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct TraitTrampoline {
    symbol: String,
    code: String,
    emitted: bool,
}

fn stable_key_hash(text: &str) -> u64 {
    let mut hash = 0xcbf29ce484222325u64;
    for byte in text.as_bytes() {
        hash ^= *byte as u64;
        hash = hash.wrapping_mul(0x100000001b3u64);
    }
    hash
}

fn trait_signature_key(inputs: &[CallbackType], output: Option<&CallbackType>) -> String {
    let args = inputs.iter().map(|ty| ty.rust.clone()).collect::<Vec<_>>().join(",");
    format!("{}->{}", args, output.map(|ty| ty.rust.clone()).unwrap_or_else(|| "()".to_string()))
}

fn trampoline_symbol(module: &str, key: &str) -> String {
    let raw: String = key.chars().map(|ch| if ch.is_ascii_alphanumeric() { ch } else { '_' }).collect();
    let words: Vec<String> = raw.split('_').filter(|part| !part.is_empty()).map(str::to_ascii_lowercase).collect();
    let mut stem = words.join("_");
    if stem.len() > 48 {
        stem.truncate(48);
    }
    format!("rnx_{}_trampoline_{}_{:016x}", module, stem, stable_key_hash(key))
}

fn trait_param_type(
    ty: &RnxTy,
    param: &str,
    def: &TraitDef,
    method: &str,
    enums: &BTreeMap<String, EnumInfo>,
    structs: &BTreeMap<String, StructInfo>,
    opaques: &BTreeMap<String, OpaqueInfo>,
    trait_impls: &BTreeSet<(String, String)>,
) -> Result<CallbackType, String> {
    if let RnxTy::Ref { inner, .. } = ty {
        if matches!(inner.as_ref(), RnxTy::Str) {
            return callback_type(ty, enums, structs, opaques, trait_impls)
                .ok_or_else(|| format!("trait `{}` method `{}` has an unsupported reference parameter `{}`", def.name, method, param));
        }
        if let RnxTy::Named { path, args } = inner.as_ref() {
            if path.first().map(String::as_str) == Some("Self") {
                return Err(format!(
                    "trait `{}` method `{}` parameter `{}` is an unresolved associated type projection",
                    def.name, method, param
                ));
            }
            let rust = qualified_rust_ty(ty, enums, structs, opaques)
                .or_else(|| rust_ty_text(ty))
                .ok_or_else(|| format!("trait `{}` method `{}` has an unsupported reference parameter `{}`", def.name, method, param))?;
            let wrap = find_opaque_path(opaques, path, args)
                .map(|info| resolved_opaque_class_name(&info.rnx_name, opaques));
            let rnx = wrap.clone().unwrap_or_else(|| "Int".to_string());
            return Ok(CallbackType { rust, rnx, value: CallbackValue::Opaque, layout: None, wrap });
        }
        return Err(format!(
            "trait `{}` method `{}` has an unsupported reference parameter `{}`; pass an opaque handle instead",
            def.name, method, param
        ));
    }
    if let RnxTy::Named { path, args } = ty {
        if path.last().map(String::as_str) != Some("String") {
            let name = path.last().map(String::as_str).unwrap_or("");
            let known = find_opaque_path(opaques, path, args).is_some()
                || enum_for(ty, enums).is_some()
                || struct_for(ty, structs).is_some()
                || (path.len() > 1 && path.first().map(String::as_str) != Some("Self"));
            if !known {
                return Err(format!("trait `{}` method `{}` has a payload that does not lower", def.name, method));
            }
            if let Some(info) = find_opaque_path(opaques, path, args) {
                let rust = qualified_rust_ty(ty, enums, structs, opaques)
                    .or_else(|| rust_ty_text(ty))
                    .ok_or_else(|| format!("trait `{}` method `{}` has a payload that does not lower", def.name, method))?;
                let wrap = resolved_opaque_class_name(&info.rnx_name, opaques);
                return Ok(CallbackType { rust, rnx: wrap.clone(), value: CallbackValue::Opaque, layout: None, wrap: Some(wrap) });
            }
            if let Some(mapped) = callback_type(ty, enums, structs, opaques, trait_impls) {
                return match mapped.value {
                    CallbackValue::Int | CallbackValue::Bool | CallbackValue::Char | CallbackValue::F32
                    | CallbackValue::F64 | CallbackValue::StringRef | CallbackValue::StringOwned
                    | CallbackValue::Unit | CallbackValue::Opaque | CallbackValue::Struct
                    | CallbackValue::Tuple | CallbackValue::Tagged => Ok(mapped),
                    _ => Err(format!("trait `{}` method `{}` parameter `{}` has a payload that does not lower", def.name, method, param)),
                };
            }
            let rust = qualified_rust_ty(ty, enums, structs, opaques)
                .or_else(|| rust_ty_text(ty))
                .ok_or_else(|| format!("trait `{}` method `{}` has a payload that does not lower", def.name, method))?;
            return Ok(CallbackType { rust, rnx: "Int".to_string(), value: CallbackValue::Opaque, layout: None, wrap: None });
        }
    }
    let mapped = callback_type(ty, enums, structs, opaques, trait_impls)
        .ok_or_else(|| format!("trait `{}` method `{}` has a payload that does not lower", def.name, method))?;
    match mapped.value {
        CallbackValue::Int | CallbackValue::Bool | CallbackValue::Char | CallbackValue::F32
        | CallbackValue::F64 | CallbackValue::StringRef | CallbackValue::StringOwned
        | CallbackValue::Unit | CallbackValue::Opaque => Ok(mapped),
        _ => Err(format!(
            "trait `{}` method `{}` parameter `{}` must be an input-only value or an opaque handle",
            def.name, method, param
        )),
    }
}

fn trait_result_type(
    ty: &RnxTy,
    def: &TraitDef,
    method: &str,
    enums: &BTreeMap<String, EnumInfo>,
    structs: &BTreeMap<String, StructInfo>,
    opaques: &BTreeMap<String, OpaqueInfo>,
    trait_impls: &BTreeSet<(String, String)>,
) -> Result<CallbackType, String> {
    let mut ty = ty.clone();
    let inner = match &mut ty {
        RnxTy::Option(inner) => Some(inner.as_mut()),
        other => Some(other),
    };
    if let Some(RnxTy::Named { path, .. }) = inner
        && path.len() == 1
    {
        let matched: BTreeSet<String> = structs.values()
            .filter(|info| info.rnx_name.ends_with(&path[0]) && info.bitflags.is_none() && !info.fields.is_empty())
            .map(|info| info.rnx_name.clone())
            .collect();
        if matched.len() == 1 {
            path[0] = matched.iter().next().cloned().unwrap_or_default();
        }
    }
    let ty = &ty;
    let mapped = match callback_type(ty, enums, structs, opaques, trait_impls) {
        Some(mapped) => mapped,
        None => {
            return Err(format!("trait `{}` method `{}` has a payload that does not lower", def.name, method));
        }
    };
    match mapped.value {
        CallbackValue::Int | CallbackValue::Bool | CallbackValue::Char | CallbackValue::F32
        | CallbackValue::F64 | CallbackValue::StringRef | CallbackValue::StringOwned
        | CallbackValue::Unit | CallbackValue::Opaque | CallbackValue::Struct
        | CallbackValue::Tagged | CallbackValue::Tuple => Ok(mapped),
        value => {
            Err(format!(
                "trait `{}` method `{}` result must be a scalar, string, unit, or opaque handle",
                def.name, method
            ))
        }
    }
}

fn trait_trampoline_code(symbol: &str, inputs: &[CallbackType], output: Option<&CallbackType>) -> Option<String> {
    let args = inputs.iter().enumerate()
        .map(|(index, ty)| format!("__a{index}: {}", ty.rust))
        .collect::<Vec<_>>().join(", ");
    let ret = output.map(|ty| ty.rust.clone()).unwrap_or_else(|| "()".to_string());
    let lines = callback_body("__ctx", inputs, output)?;
    let body = lines.iter().map(|line| format!("    {line}")).collect::<Vec<_>>().join("\n");
    Some(format!(
        "extern \"C\" fn {symbol}(__handle: usize, {args}) -> {ret} {{\n    let __ctx = (__handle & !1usize) as *mut u8;\n{body}\n}}\n\n"
    ))
}

fn generate_trait_impl(
    module: &str,
    def: &TraitDef,
    bindings: &[RnxTy],
    all_traits: &[TraitDef],
    enums: &BTreeMap<String, EnumInfo>,
    structs: &BTreeMap<String, StructInfo>,
    opaques: &BTreeMap<String, OpaqueInfo>,
    trait_impls: &BTreeSet<(String, String)>,
    trampolines: &mut BTreeMap<String, TraitTrampoline>,
    unsupported: &mut Vec<UnsupportedItem>,
) -> Result<(BridgeFn, OpaqueInfo), String> {
    generate_trait_impl_set(module, &[(def.clone(), bindings.to_vec())], all_traits, enums, structs, opaques, trait_impls, trampolines, unsupported)
}

fn trait_supertrait_closure<'a>(
    primaries: &[(TraitDef, Vec<RnxTy>)],
    all_traits: &'a [TraitDef],
) -> Result<Vec<(TraitDef, Vec<RnxTy>)>, String> {
    let mut out: Vec<(TraitDef, Vec<RnxTy>)> = Vec::new();
    let mut visited: BTreeSet<(String, String)> = BTreeSet::new();
    let mut pending: Vec<(TraitDef, Vec<RnxTy>)> = primaries.to_vec();
    while !pending.is_empty() {
        let batch = std::mem::take(&mut pending);
        for (def, bindings) in batch {
            let key = (def.path.join("::"), binding_key(&bindings));
            if !visited.insert(key) {
                continue;
            }
            for sup in &def.supertraits {
                let short = sup.short_name();
                if matches!(short.as_str(), "Send" | "Sync" | "Unpin" | "RefUnwindSafe" | "UnwindSafe" | "MaybeSend" | "MaybeSync" | "WasmNotSend" | "WasmNotSendSync") {
                    continue;
                }
                let mut matches_found: Vec<&TraitDef> = all_traits.iter()
                    .filter(|candidate| candidate.path.ends_with(&sup.path) || candidate.name == short)
                    .collect();
                matches_found.sort_by(|a, b| a.rust_path.cmp(&b.rust_path));
                matches_found.dedup_by(|a, b| a.rust_path == b.rust_path);
                let Some(super_def) = matches_found.first().copied() else {
                    return Err(format!("trait `{}` supertrait `{}` has no definition", def.name, short));
                };
                if matches_found.len() > 1 {
                    return Err(format!("trait `{}` supertrait `{}` is ambiguous across crates", def.name, short));
                }
                let mut args: Vec<RnxTy> = sup.args.clone();
                for arg in args.iter_mut() {
                    substitute_ty(arg, &def.type_params, &bindings);
                }
                let super_bindings: Vec<RnxTy> = if args.len() == super_def.type_params.len() && !args.is_empty() {
                    args
                } else if super_def.type_params.is_empty() {
                    Vec::new()
                } else if args.is_empty() {
                    match super_def.type_param_defaults.iter().cloned().collect::<Option<Vec<_>>>() {
                        Some(defaults) => defaults,
                        None => return Err(format!("trait `{}` supertrait `{}` needs a concrete binding for type parameters {}", def.name, short, super_def.type_params.join(", "))),
                    }
                } else {
                    return Err(format!("trait `{}` supertrait `{}` needs {} type argument(s), got {}", def.name, short, super_def.type_params.len(), args.len()));
                };
                pending.push((super_def.clone(), super_bindings));
            }
            out.push((def, bindings));
        }
    }
    Ok(out)
}

fn generate_trait_impl_set(
    module: &str,
    primaries: &[(TraitDef, Vec<RnxTy>)],
    all_traits: &[TraitDef],
    enums: &BTreeMap<String, EnumInfo>,
    structs: &BTreeMap<String, StructInfo>,
    opaques: &BTreeMap<String, OpaqueInfo>,
    trait_impls: &BTreeSet<(String, String)>,
    trampolines: &mut BTreeMap<String, TraitTrampoline>,
    unsupported: &mut Vec<UnsupportedItem>,
) -> Result<(BridgeFn, OpaqueInfo), String> {
    let primary_count = primaries.len();
    let defs = trait_supertrait_closure(primaries, all_traits)?;
    if defs.iter().all(|(candidate, _)| candidate.methods.is_empty()) {
        return Err(format!("trait `{}` has no callable methods", defs[0].0.name));
    }
    for (candidate, bindings) in &defs {
        if bindings.len() != candidate.type_params.len() {
            return Err(format!("trait `{}` needs a concrete binding for type parameters {}", candidate.name, candidate.type_params.join(", ")));
        }
        if bindings.iter().any(|ty| matches!(ty, RnxTy::Unsupported(_))) {
            return Err(format!("trait `{}` has an unlowerable type binding", candidate.name));
        }
        for (index, ty) in bindings.iter().enumerate() {
            if candidate.type_params.iter().any(|param| contains_param_value(ty, param)) {
                return Err(format!(
                    "trait `{}` type parameter `{}` needs a concrete binding from an rnx call site",
                    candidate.name, candidate.type_params[index]
                ));
            }
        }
    }
    let suffix = defs[..primary_count].iter()
        .flat_map(|(_, bindings)| bindings.iter().map(type_suffix).collect::<Vec<_>>())
        .collect::<Vec<_>>().join("");
    let symbol_suffix = if suffix.is_empty() { String::new() } else { format!("_{}", snake_ident(&suffix)) };
    let joined_names: String = defs[..primary_count].iter().map(|(candidate, _)| candidate.name.clone()).collect::<Vec<_>>().join("");
    let impl_rnx = format!("{}Impl{}", joined_names, suffix);
    let rust_struct = format!("Rnx{}", impl_rnx);
    let def = &defs[0].0;
    let mut trait_paths: Vec<String> = Vec::new();
    for (candidate, bindings) in &defs {
        let base_trait_path = if let Some(crate_name) = &candidate.crate_name {
            format!("crate::{crate_name}::{}", candidate.path.join("::"))
        } else if candidate.path.first().map(String::as_str) == Some(module) {
            format!("crate::{}", candidate.path.join("::"))
        } else {
            format!("crate::{module}::{}", candidate.path.join("::"))
        };
        let rust_bindings = bindings.iter().map(binding_rust_ty).collect::<Option<Vec<_>>>()
            .ok_or_else(|| format!("trait `{}` has a type binding that does not name a Rust type", candidate.name))?;
        trait_paths.push(if rust_bindings.is_empty() {
            base_trait_path
        } else {
            format!("{}<{}>", base_trait_path, rust_bindings.join(", "))
        });
    }
    let snake = snake_ident(&joined_names);
    let new_symbol = format!("rnx_{}_{}_impl{}_register", module, snake, symbol_suffix);
    let destroy_symbol = format!("rnx_{}_{}_impl{}_destroy", module, snake, symbol_suffix);
    let ctor_alias = format!("rust{}Create", impl_rnx);
    let destroy_alias = format!("rust{}Destroy", impl_rnx);
    let vtable_name = format!("{}Vtable", rust_struct);
    let vtable_static = format!("{}_VTABLE", snake_ident(&rust_struct).to_ascii_uppercase());

    let mut struct_fields = Vec::new();
    let mut vtable_fields = Vec::new();
    let mut vtable_inits = Vec::new();
    let mut field_inits = Vec::new();
    let mut used_trampolines = Vec::new();
    let mut rnx_params = Vec::new();
    let mut native_params = Vec::new();
    let mut ctor_args = Vec::new();
    let mut native_args = Vec::new();
    let mut used_fields = BTreeSet::new();
    let mut impl_blocks: Vec<String> = Vec::new();
    let mut used_rnx_params: BTreeSet<String> = BTreeSet::new();

    for (def_index, (def, bindings)) in defs.iter().enumerate() {
    let mut impl_methods: Vec<String> = Vec::new();
    for method in &def.methods {
        let base_field = snake_ident(&method.name);
        let mut field = base_field.clone();
        let mut index = 0;
        while !used_fields.insert(field.clone()) {
            index += 1;
            field = format!("{base_field}_{index}");
        }
        let ctx_field = format!("__cb_{field}");
        if method.sig.params.first().map(|entry| entry.0.as_str()) != Some("self") {
            return Err(format!("trait `{}` method `{}` has no receiver", def.name, method.name));
        }
        let mut inputs = Vec::new();
        let mut method_ok = true;
        for (param, ty) in method.sig.params.iter().skip(1) {
            let mut ty = ty.clone();
            substitute_self(&mut ty, &rust_struct);
            substitute_ty(&mut ty, &def.type_params, bindings);
            match trait_param_type(
                &ty, param, def, &method.name, enums, structs, opaques, trait_impls,
            ) {
                Ok(parsed) => inputs.push(parsed),
                Err(err) => {
                    unsupported.push(UnsupportedItem {
                        module_path: vec![module.to_string()],
                        name: format!("{}::{}", def.name, method.name),
                        reason: err,
                    });
                    method_ok = false;
                    break;
                }
            }
        }
        if !method_ok {
            continue;
        }
        let output = match method.sig.result.as_ref() {
            None => None,
            Some(ty) => {
                let mut ty = ty.clone();
                substitute_self(&mut ty, &rust_struct);
                substitute_ty(&mut ty, &def.type_params, bindings);
                match trait_result_type(&ty, def, &method.name, enums, structs, opaques, trait_impls) {
                    Ok(parsed) => Some(parsed),
                    Err(err) => {
                        unsupported.push(UnsupportedItem {
                            module_path: vec![module.to_string()],
                            name: format!("{}::{}", def.name, method.name),
                            reason: err,
                        });
                        continue;
                    }
                }
            }
        };
        let key = trait_signature_key(&inputs, output.as_ref());
        let trampoline = trampoline_symbol(module, &key);
        if !trampolines.contains_key(&key) {
            let Some(code) = trait_trampoline_code(&trampoline, &inputs, output.as_ref()) else {
                if method.has_body {
                    continue;
                }
                return Err(format!("trait `{}` method `{}` has a payload that does not lower", def.name, method.name));
            };
            trampolines.insert(key.clone(), TraitTrampoline { symbol: trampoline.clone(), code, emitted: false });
        }
        used_trampolines.push(key.clone());
        let signature_args = inputs.iter().map(|ty| ty.rust.clone()).collect::<Vec<_>>().join(", ");
        let signature_args = if signature_args.is_empty() { "usize".to_string() } else { format!("usize, {signature_args}") };
        let signature_ret = output.as_ref().map(|ty| ty.rust.clone()).unwrap_or_else(|| "()".to_string());
        vtable_fields.push(format!("    pub {field}: extern \"C\" fn({signature_args}) -> {signature_ret},"));
        vtable_inits.push(format!("        {field}: {trampoline},"));
        let self_ref = match &method.sig.params[0].1 {
            RnxTy::Ref { mutable, .. } => if *mutable { "&mut self" } else { "&self" },
            RnxTy::Ptr { .. } => "&self",
            _ => "self",
        };
        let rust_params = inputs.iter().enumerate()
            .map(|(index, ty)| format!("__a{index}: {}", ty.rust))
            .collect::<Vec<_>>().join(", ");
        let result_ty = output.as_ref().map(|ty| ty.rust.as_str()).unwrap_or("()");
        let call_args = inputs.iter().enumerate().map(|(index, _)| format!("__a{index}"))
            .collect::<Vec<_>>().join(", ");
        let ctx = format!("self.{ctx_field}.ptr() as usize | 1usize");
        let call = format!("(self.vtable.{field})({ctx}{}{})", if call_args.is_empty() { "" } else { ", " }, call_args);
        let body = if output.is_some() {
            format!("    let __result = {call};\n    __result")
        } else {
            format!("    {call};")
        };
        impl_methods.push(format!(
            "    fn {}({}, {}) -> {} {{\n{}\n    }}",
            method.name, self_ref, rust_params, result_ty, body
        ));
        struct_fields.push(format!("    {ctx_field}: RnxPersistentCallback"));
        field_inits.push(format!("            {ctx_field}: RnxPersistentCallback::new({ctx_field}_ctx)"));
        let rnx_name = {
            let base_name = rnx_ident(&rnx_function_name(&method.name));
            if used_rnx_params.contains(&base_name) {
                let prefixed = rnx_ident(&format!("{}_{}", snake_ident(&def.name), base_name));
                used_rnx_params.insert(prefixed.clone());
                prefixed
            } else {
                used_rnx_params.insert(base_name.clone());
                base_name
            }
        };
        let rnx_inputs: Vec<CallbackType> = inputs.iter()
            .filter(|ty| ty.value != CallbackValue::Unit)
            .cloned()
            .collect();
        let has_out_slots = callback_has_out_slots(output.as_ref());
        let callback_rnx_type = |ty: &CallbackType| match ty.layout.as_ref() {
            Some(PayloadKind::Tagged { info }) => tagged_rnx_type(info),
            _ => ty.rnx.clone(),
        };
        let callback_types: Vec<String> = rnx_inputs.iter().map(callback_rnx_type).collect();
        let callback_ret = output.as_ref().map(&callback_rnx_type).unwrap_or_else(|| "Void".to_string());
        rnx_params.push(format!("{rnx_name}: fn({}): {callback_ret}", callback_types.join(", ")));
        native_params.push(format!("{ctx_field}_ctx: Any"));
        let wrapped: Vec<(usize, String)> = inputs.iter().enumerate()
            .filter_map(|(index, ty)| ty.wrap.as_ref().map(|class| (index, class.clone())))
            .collect();
        let tagged: Vec<usize> = inputs.iter().enumerate()
            .filter(|(_, ty)| ty.value == CallbackValue::Tagged)
            .map(|(index, _)| index)
            .collect();
        let mut tagged_values: BTreeMap<usize, String> = BTreeMap::new();
        let native_callback = if wrapped.is_empty() && tagged.is_empty() && rnx_inputs.len() == inputs.len()
            && !has_out_slots
        {
            rnx_name.clone()
        } else {
            let raw_count = inputs.len() + usize::from(has_out_slots);
            let raw_params = (0..raw_count).map(|index| format!("__raw{index}: Int")).collect::<Vec<_>>().join(", ");
            let mut bindings = wrapped.iter().map(|(index, class)| format!("let __w{index} = {class}.wrap(__raw{index});"))
                .collect::<Vec<_>>();
            for index in &tagged {
                let layout = inputs[*index].layout.as_ref().expect("tagged callback payload has a layout");
                let payload = PayloadLayout {
                    kind: layout.clone(),
                    rnx_type: inputs[*index].rnx.clone(),
                };
                let buffer = format!("__buf{index}");
                bindings.push(format!("let {buffer} = new ByteBuffer(__raw{index})"));
                if let PayloadKind::Tagged { info } = &payload.kind
                    && let Some(value) = tagged_decode_expr(
                        info, &buffer, 0, &format!("__cb{field}_{index}"), &mut bindings, opaques,
                    )
                {
                    tagged_values.insert(*index, value);
                }
            }
            let forwarded = inputs.iter().enumerate()
                .filter(|(_, ty)| ty.value != CallbackValue::Unit)
                .map(|(index, _)| {
                    if let Some(value) = tagged_values.get(&index) {
                        value.clone()
                    } else if wrapped.iter().any(|(wrapped_index, _)| *wrapped_index == index) {
                        format!("__w{index}")
                    } else {
                        format!("__raw{index}")
                    }
                }).collect::<Vec<_>>();
            let mut statements = bindings;
            if has_out_slots {
                let out_buffer = format!("__out_buf_{field}");
                statements.push(format!("let {out_buffer} = new ByteBuffer(__raw{})", inputs.len()));
                let result = format!("__result_{field}");
                statements.push(format!("let {result} = {rnx_name}({})", forwarded.join(", ")));
                let layout = output.as_ref().and_then(|ty| ty.layout.as_ref())
                    .expect("out-slot callback result has a layout");
                let payload = PayloadLayout {
                    kind: layout.clone(),
                    rnx_type: output.as_ref().map(|ty| ty.rnx.clone()).unwrap_or_default(),
                };
                let mut counter = 0usize;
                rnx_field_encodes(
                    &[("value".to_string(), payload)], &[result],
                    &out_buffer, 0, &format!("__cbout{field}"), &mut counter,
                    &mut statements, opaques,
                );
                statements.push(format!("{out_buffer}.handle = 0"));
            } else {
                statements.push(format!("{rnx_name}({})", forwarded.join(", ")));
            }
            let invalidation = wrapped.iter().map(|(index, _)| format!("__w{index}.handle = 0;"))
                .chain(tagged.iter().map(|index| format!("__buf{index}.handle = 0;")))
                .collect::<Vec<_>>().join("\n    ");
            format!("({raw_params}): Void => {{\n    {}\n    {invalidation}\n}}",
                statements.join("\n    "))
        };
        ctor_args.push(native_callback);
        native_args.push(rnx_name);
    }
    impl_blocks.push(format!("impl {} for {} {{\n{}\n}}", trait_paths[def_index], rust_struct, impl_methods.join("\n\n")));
    }
    let fresh: BTreeSet<String> = used_trampolines.into_iter()
        .filter(|key| !trampolines.get(key).is_some_and(|entry| entry.emitted))
        .collect();
    let mut trampoline_code = String::new();
    for key in fresh {
        if let Some(entry) = trampolines.get_mut(&key) {
            entry.emitted = true;
            trampoline_code.push_str(&entry.code);
        }
    }
    let rust_native_params = native_params.iter()
        .map(|param| param.replace(": Any", ": i64"))
        .collect::<Vec<_>>().join(", ");
    let bridge_code = format!(
        "{trampoline_code}#[repr(C)]\npub struct {vtable_name} {{\n{}\n}}\n\n\
         static {vtable_static}: {vtable_name} = {vtable_name} {{\n{}\n}};\n\n\
         pub struct {rust_struct} {{\n    vtable: &'static {vtable_name},\n{}\n}}\n\n\
         unsafe impl Send for {rust_struct} {{}}\nunsafe impl Sync for {rust_struct} {{}}\n\n\
         {}\n\n\
         #[no_mangle]\npub unsafe extern \"C\" fn {new_symbol}({}) -> i64 {{\n    \
             let value = {rust_struct} {{\n        vtable: &{vtable_static},\n{}\n    }};\n    \
             Box::into_raw(Box::new(value)) as i64\n}}\n\n",
        vtable_fields.join("\n"),
        vtable_inits.join("\n"),
        struct_fields.join(",\n"),
        impl_blocks.join("\n\n"),
        rust_native_params,
        field_inits.join(",\n"),
    );
    let wrapper_body = format!(
        "fn create({}): {impl_rnx} {{\n    \
             let result = 0\n    \
             unsafe {{ result = {ctor_alias}({}) }}\n    \
             return new {impl_rnx}(result)\n}}\n\n",
        rnx_params.join(", "),
        ctor_args.join(", "),
    );
    let constructor = BridgeFn {
        symbol: new_symbol.clone(),
        rnx_name: "create".to_string(),
        module_path: vec![module.to_string()],
        owner: Some(impl_rnx.clone()),
        doc: def.doc.clone(),
        bridge_code,
        import_line: format!("    fn {new_symbol}({}): Int as {ctor_alias}", native_params.join(", ")),
        wrapper_body,
        keep_symbols: Vec::new(),
        buffer_types: Vec::new(),
        needs_plain_fn: false,
        needs_async_shim: false,
        is_static: true,
        facade_params: Vec::new(),
        facade_type_params: BTreeMap::new(),
        facade_result_type_param: None,
        facade_result_type: "Int".to_string(),
        native_alias: ctor_alias,
        native_args,
        prelude_lines: Vec::new(),
        tuple_result: None,
        is_async_promise: false,
    };
    let opaque = OpaqueInfo {
        rnx_name: impl_rnx.clone(),
        rust_path: rust_struct.clone(),
        module_path: vec![module.to_string()],
        destroy_symbol,
        destroy_alias,
        doc: def.doc.clone(),
        has_default_ctor: false,
        facade_name: impl_rnx,
        facade_suffix_override: None,
        variant_index: 0,
        generic_types: Vec::new(),
        type_params: Vec::new(),
        from_config: false,
    };
    Ok((constructor, opaque))
}

pub struct ModuleLowering {
    pub fns: Vec<BridgeFn>,
    pub unsupported: Vec<UnsupportedItem>,
    pub opaques: BTreeMap<String, OpaqueInfo>,
    pub enums: BTreeMap<String, EnumInfo>,
    pub structs: BTreeMap<String, StructInfo>,
    pub async_shim: bool,
}

fn referenced_std_opaques(items: &[RustItem]) -> BTreeSet<String> {
    let mut refs = Vec::new();
    for item in items {
        if let Some(sig) = &item.typed_signature {
            for (_, ty) in &sig.params {
                collect_named_refs(ty, &mut refs);
            }
            if let Some(ty) = &sig.result {
                collect_named_refs(ty, &mut refs);
            }
        }
        for ty in item.callback_params.values() {
            collect_named_refs(ty, &mut refs);
        }
        match &item.shape {
            Some(TypeShape::Struct { fields, .. }) => {
                for (_, ty) in fields {
                    collect_named_refs(ty, &mut refs);
                }
            }
            Some(TypeShape::Enum { variants, .. }) => {
                for (_, fields) in variants {
                    for ty in fields {
                        collect_named_refs(ty, &mut refs);
                    }
                }
            }
            _ => {}
        }
    }
    refs.into_iter()
        .map(|(name, _, _)| name)
        .filter(|name| matches!(name.as_str(), "Instant" | "NonNullCVoid" | "Duration" | "SystemTime"))
        .collect()
}

fn std_opaques(module: &str) -> Vec<OpaqueInfo> {
    [
        ("Instant", "std::time::Instant", "instant"),
        ("NonNullCVoid", "std::ptr::NonNull<std::ffi::c_void>", "non_null_c_void"),
        ("Duration", "std::time::Duration", "duration"),
        ("SystemTime", "std::time::SystemTime", "system_time"),
    ].into_iter().map(|(name, rust_path, stem)| OpaqueInfo {
        rnx_name: safe_rnx_name(name),
        rust_path: rust_path.to_string(),
        module_path: vec![module.to_string()],
        destroy_symbol: format!("rnx_{module}_{stem}_destroy"),
        destroy_alias: format!("rust{name}Destroy"),
        doc: String::new(),
        has_default_ctor: false,
        facade_name: safe_rnx_name(name),
        facade_suffix_override: None,
        variant_index: 0,
        generic_types: Vec::new(),
        type_params: Vec::new(),
        from_config: false,
    }).collect()
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct StdConversion {
    inner: PayloadKind,
    rnx_type: String,
    to_rust: String,
    from_rust: String,
}

impl StdConversion {
    fn payload(&self) -> PayloadKind {
        PayloadKind::Convert {
            inner: Box::new(self.inner.clone()),
            to_rust: self.to_rust.clone(),
            from_rust: self.from_rust.clone(),
        }
    }
}

fn nonzero_type_name(rust_ty: &str) -> Option<String> {
    let suffix = match rust_ty {
        "u8" => "U8", "u16" => "U16", "u32" => "U32", "u64" => "U64", "u128" => "U128",
        "usize" => "Usize", "i8" => "I8", "i16" => "I16", "i32" => "I32", "i64" => "I64",
        "i128" => "I128", "isize" => "Isize", _ => return None,
    };
    Some(format!("NonZero{suffix}"))
}

fn std_scalar_conversion(ty: &RnxTy) -> Option<StdConversion> {
    let RnxTy::Named { path, args } = ty else { return None };
    let name = path.last().map(String::as_str)?;
    if name == "String" {
        return None;
    }
    if path.first().is_some_and(|first| !matches!(first.as_str(), "std" | "core" | "alloc")) {
        return None;
    }
    let arg_scalar = |index: usize| -> Option<&'static str> {
        let (rust_ty, _, _) = rust_scalar(args.get(index)?)?;
        Some(rust_ty)
    };
    if name == "NonZero" || name.starts_with("NonZero") {
        let rust_ty = if name == "NonZero" {
            arg_scalar(0)?
        } else {
            let suffix = &name["NonZero".len()..];
            match suffix {
                "U8" => "u8", "U16" => "u16", "U32" => "u32", "U64" => "u64", "U128" => "u128",
                "Usize" => "usize", "I8" => "i8", "I16" => "i16", "I32" => "i32", "I64" => "i64",
                "I128" => "i128", "Isize" => "isize", _ => return None,
            }
        };
        let new_fn = nonzero_type_name(rust_ty)?;
        let message = format!("parameter `{{param}}` must be non-zero for {new_fn}");
        let to_rust = format!(
            "{{ let raw = ({{value}}) as {rust_ty}; match std::num::{new_fn}::new(raw) {{ Some(value) => value, None => {{ let message = b\"{message}\\0\"; rnx_panic(message.as_ptr(), message.len() - 1) }} }} }}"
        );
        return Some(StdConversion {
            inner: PayloadKind::Scalar { rust_ty: rust_ty.to_string(), float: false },
            rnx_type: "Int".to_string(),
            to_rust,
            from_rust: "({value}).get()".to_string(),
        });
    }
    if name == "Wrapping" {
        let rust_ty = arg_scalar(0)?;
        nonzero_type_name(rust_ty)?;
        return Some(StdConversion {
            inner: PayloadKind::Scalar { rust_ty: rust_ty.to_string(), float: false },
            rnx_type: "Int".to_string(),
            to_rust: format!("std::num::Wrapping(({{value}}) as {rust_ty})"),
            from_rust: "({value}).0".to_string(),
        });
    }
    let os_string = |to_rust: String| StdConversion {
        inner: PayloadKind::String,
        rnx_type: "String".to_string(),
        to_rust,
        from_rust: "({value}).to_string_lossy().into_owned()".to_string(),
    };
    match name {
        "Duration" => return Some(StdConversion {
            inner: PayloadKind::Scalar { rust_ty: "f64".to_string(), float: true },
            rnx_type: "Float".to_string(),
            to_rust: "std::time::Duration::from_secs_f64(({value}).max(0.0))".to_string(),
            from_rust: "({value}).as_secs_f64()".to_string(),
        }),
        "PathBuf" => return Some(os_string("std::path::PathBuf::from(({value}).to_string())".to_string())),
        "Path" => return Some(os_string("std::path::Path::new({value})".to_string())),
        "OsString" => return Some(os_string("std::ffi::OsString::from(({value}).to_string())".to_string())),
        "OsStr" => return Some(os_string("std::ffi::OsStr::new({value})".to_string())),
        "Cow" if args.iter().any(|arg| matches!(arg, RnxTy::Str)) => {
            return Some(StdConversion {
                inner: PayloadKind::String,
                rnx_type: "String".to_string(),
                to_rust: "std::borrow::Cow::Owned(({value}).to_string())".to_string(),
                from_rust: "({value}).into_owned()".to_string(),
            });
        }
        _ => {}
    }
    None
}

fn symbolic_binding_index(item: &RustItem, ty: &RnxTy) -> Option<usize> {
    let RnxTy::Named { path, args } = ty else { return None };
    if path.len() != 1 || !args.is_empty() {
        return None;
    }
    item.type_params.iter().chain(item.fn_type_params.iter()).position(|param| param == &path[0])
}

fn concrete_binding_ty(name: &str, params: &[String]) -> Option<RnxTy> {
    if !is_concrete_type_name(name) || name == "Self" || params.iter().any(|param| param == name) {
        return None;
    }
    if let Some(ty) = primitive_ty(name) {
        return Some(ty);
    }
    Some(RnxTy::Named { path: name.split("::").map(str::to_string).collect(), args: Vec::new() })
}

fn opaque_binding_for_trait_param(
    item: &RustItem,
    param: &str,
    monomorphs: &[Vec<String>],
    opaques: &BTreeMap<String, OpaqueInfo>,
) -> Option<String> {
    let params: Vec<String> = item.type_params.iter().chain(item.fn_type_params.iter()).cloned().collect();
    let index = params.iter().position(|name| name == param)?;
    let mut tuples: Vec<&Vec<String>> = monomorphs
        .iter()
        .filter(|tuple| tuple.len() == params.len())
        .collect();
    tuples.sort();
    for tuple in tuples {
        let name = tuple[index].trim_start_matches("crate::");
        if name.starts_with('\'') || params.iter().any(|param| param == name) {
            continue;
        }
        if let Some(info) = opaques.values().find(|info| {
            let path = info.rust_path.trim_start_matches("crate::");
            let (path_base, path_args) = match path.split_once('<') {
                Some((base, args)) => (base, Some(args)),
                None => (path, None),
            };
            let (name_base, name_args) = match name.split_once('<') {
                Some((base, args)) => (base, Some(args)),
                None => (name, None),
            };
            last_path_segment(path_base) == last_path_segment(name_base) && path_args == name_args
        }) {
            return Some(info.rnx_name.clone());
        }
    }
    None
}

fn resolve_trait_bindings(
    def: &TraitDef,
    args: Option<&Vec<RnxTy>>,
    item: &RustItem,
    monomorphs: &[Vec<String>],
) -> Option<Vec<RnxTy>> {
    let params: Vec<String> = item.type_params.iter().chain(item.fn_type_params.iter()).cloned().collect();
    let mut candidates: Vec<&Vec<String>> = monomorphs.iter().filter(|tuple| tuple.len() == params.len()).collect();
    candidates.sort();
    let mut out = Vec::with_capacity(def.type_params.len());
    for (index, _) in def.type_params.iter().enumerate() {
        let binding = match args.and_then(|values| values.get(index)) {
            Some(ty) => {
                if let Some(param_index) = symbolic_binding_index(item, ty) {
                    Some(
                        candidates.iter().find_map(|tuple| {
                            tuple.get(param_index).and_then(|name| concrete_binding_ty(name, &params))
                        })
                        .or_else(|| {
                            def.type_param_defaults.get(index)
                                .and_then(|default| default.clone())
                                .filter(|default| !matches!(default, RnxTy::Unsupported(_)))
                        })
                        .unwrap_or_else(|| ty.clone()),
                    )
                } else if matches!(ty, RnxTy::Unsupported(_)) {
                    None
                } else {
                    Some(ty.clone())
                }
            }
            None => def.type_param_defaults.get(index).and_then(|default| default.clone())
                .filter(|ty| !matches!(ty, RnxTy::Unsupported(_))),
        };
        out.push(binding?);
    }
    Some(out)
}

pub fn lower_module(module: &str, items: &[RustItem], traits: &[TraitDef], monomorphs: &[Vec<String>]) -> ModuleLowering {
    lower_module_with_promise_main(module, items, traits, monomorphs, false, false, None)
}

pub fn lower_module_with_promise(
    module: &str,
    items: &[RustItem],
    traits: &[TraitDef],
    monomorphs: &[Vec<String>],
    async_promise: bool,
    native_trace: bool,
) -> ModuleLowering {
    lower_module_with_promise_main(module, items, traits, monomorphs, async_promise, native_trace, None)
}

pub fn lower_module_with_promise_main(
    module: &str,
    items: &[RustItem],
    traits: &[TraitDef],
    monomorphs: &[Vec<String>],
    async_promise: bool,
    native_trace: bool,
    main_class: Option<&str>,
) -> ModuleLowering {
    lower_module_with_externals(module, items, traits, monomorphs, async_promise, native_trace, main_class, &BTreeMap::new(), &BTreeMap::new())
}

fn opaque_constructor_fns(
    module: &str,
    externals: &BTreeMap<String, String>,
    constructors: &crate::project::OpaqueConstructors,
    opaques: &BTreeMap<String, OpaqueInfo>,
) -> (Vec<BridgeFn>, Vec<UnsupportedItem>) {
    let mut fns = Vec::new();
    let mut unsupported = Vec::new();
    let stem = module.replace("::", "_");
    for (type_name, methods) in constructors {
        let Some(rust_path) = externals.get(type_name) else {
            unsupported.push(UnsupportedItem {
                module_path: vec![module.to_string()],
                name: type_name.clone(),
                reason: format!("opaqueConstructors.{type_name} needs an opaquePaths entry for the same type"),
            });
            continue;
        };
        let Some(info) = opaques.get(type_name) else { continue };
        for (name, signature) in methods {
            let parsed = match parse_constructor_signature(signature) {
                Ok(parsed) => parsed,
                Err(reason) => {
                    unsupported.push(UnsupportedItem {
                        module_path: vec![module.to_string()],
                        name: format!("{type_name}.{name}"),
                        reason: format!("opaqueConstructors.{type_name}.{name}: {reason}"),
                    });
                    continue;
                }
            };
            let params = &parsed.params;
            let symbol = format!("rnx_{}_{}_{}", stem, type_name, name);
            let alias = format!("rust{}{}", rnx_type_name(type_name), capitalize(name));
            let native_params: Vec<String> = params
                .iter()
                .flat_map(|param| {
                    if param.kind == ConstructorParamKind::String {
                        vec![format!("{}_ptr: i64", param.name), format!("{}_len: i64", param.name)]
                    } else {
                        let ty = match param.slot { Slot::Float => "f64", Slot::Int => "i64" };
                        vec![format!("{}: {}", param.name, ty)]
                    }
                })
                .collect();
            let call_args: Vec<String> = params
                .iter()
                .map(|param| match param.kind {
                    ConstructorParamKind::String => {
                        let ptr = format!("{}_ptr", param.name);
                        let len = format!("{}_len", param.name);
                        let slice = format!(
                            "std::str::from_utf8_unchecked(std::slice::from_raw_parts(({ptr} as usize) as *const u8, {len} as usize))"
                        );
                        if param.rust_type == "String" { format!("{slice}.to_string()") } else { slice }
                    }
                    ConstructorParamKind::Opaque => {
                        format!("*Box::from_raw({} as *mut _)", param.name)
                    }
                    ConstructorParamKind::BoxedTraitObject => {
                        let concrete_path = if param.rust_type.contains("::") {
                            param.rust_type.clone()
                        } else {
                            type_identity(&param.rust_type)
                                .map(|(_, path)| path)
                                .unwrap_or_else(|| param.rust_type.clone())
                        };
                        format!("Box::new(*Box::from_raw({} as *mut {}))", param.name, concrete_path)
                    }
                    ConstructorParamKind::MutBytes => {
                        let handle = param.name.as_str();
                        format!(
                            "std::slice::from_raw_parts_mut(rnx_bytes_data({handle} as *mut u8) as *mut u8, (rnx_bytes_len({handle} as *mut u8) as usize) / std::mem::size_of::<u8>())"
                        )
                    }
                    ConstructorParamKind::Scalar => match param.rust_type.as_str() {
                        "bool" => format!("{} != 0", param.name),
                        "u8" => format!("{} as u8", param.name),
                        "u16" => format!("{} as u16", param.name),
                        "u64" => format!("{} as u64", param.name),
                        "usize" => format!("{} as usize", param.name),
                        _ => param.name.clone(),
                    },
                })
                .collect();
            let expr_path = match rust_path.find('<') {
                Some(index) => format!("{}::{}", &rust_path[..index], &rust_path[index..]),
                None => rust_path.clone(),
            };
            let construct = match &parsed.template {
                Some(template) if template.contains("{self}") => {
                    unsupported.push(UnsupportedItem {
                        module_path: vec![module.to_string()],
                        name: format!("{type_name}.{name}"),
                        reason: format!("opaqueConstructors.{type_name}.{name}: call template uses `{{self}}` but constructors have no receiver"),
                    });
                    continue;
                }
                Some(template) => {
                    let mut rendered = template.clone();
                    for (index, arg) in call_args.iter().enumerate() {
                        rendered = rendered.replace(&format!("{{{index}}}"), arg);
                    }
                    rendered
                }
                None => format!("{}::{}({})", expr_path, snake_ident(name), call_args.join(", ")),
            };
            let bridge_code = match parsed.result {
                ConstructorResult::Optional => format!(
                    "#[no_mangle]\npub unsafe extern \"C\" fn {symbol}({}) -> i64 {{\n    match {construct} {{\n        None => 0,\n        Some(value) => Box::into_raw(Box::new(value)) as i64,\n    }}\n}}\n\n",
                    native_params.join(", ")
                ),
                ConstructorResult::Result => format!(
                    "#[no_mangle]\npub unsafe extern \"C\" fn {symbol}({}) -> i64 {{\n    match {construct} {{\n        Err(_) => 0,\n        Ok(value) => Box::into_raw(Box::new(value)) as i64,\n    }}\n}}\n\n",
                    native_params.join(", ")
                ),
                ConstructorResult::Value => format!(
                    "#[no_mangle]\npub unsafe extern \"C\" fn {symbol}({}) -> i64 {{\n    let value = {construct};\n    Box::into_raw(Box::new(value)) as i64\n}}\n\n",
                    native_params.join(", ")
                ),
            };
            let rnx_params: Vec<String> = params
                .iter()
                .map(|param| format!("{}: {}", param.name, param.rnx_type))
                .collect();
            let import_params: Vec<String> = params
                .iter()
                .flat_map(|param| {
                    if param.kind == ConstructorParamKind::String {
                        vec![format!("{}_ptr: Int", param.name), format!("{}_len: Int", param.name)]
                    } else if param.kind == ConstructorParamKind::MutBytes
                        || param.kind == ConstructorParamKind::Opaque
                        || param.kind == ConstructorParamKind::BoxedTraitObject
                    {
                        vec![format!("{}: Int", param.name)]
                    } else {
                        vec![format!("{}: {}", param.name, param.rnx_type)]
                    }
                })
                .collect();
            let import_line = format!(
                "    fn {symbol}({}): Int as {alias}",
                import_params.join(", ")
            );
            let mut prelude = String::new();
            for param in params {
                match param.kind {
                    ConstructorParamKind::MutBytes => {
                        prelude.push_str(&format!("    let {}_handle: Int = {}.handle()\n", param.name, param.name));
                    }
                    ConstructorParamKind::Opaque | ConstructorParamKind::BoxedTraitObject => {
                        prelude.push_str(&format!("    let {}_handle: Int = {}.handle\n", param.name, param.name));
                    }
                    ConstructorParamKind::String => {
                        prelude.push_str(&format!("    let {name}_bytes = ByteBuffer.fromString({name})\n    let {name}_ptr: Int = {name}_bytes.address()\n    let {name}_len: Int = {name}_bytes.length()\n", name = param.name));
                    }
                    ConstructorParamKind::Scalar => {}
                }
            }
            let native_args = params
                .iter()
                .flat_map(|param| match param.kind {
                    ConstructorParamKind::String => vec![format!("{}_ptr", param.name), format!("{}_len", param.name)],
                    ConstructorParamKind::MutBytes | ConstructorParamKind::Opaque | ConstructorParamKind::BoxedTraitObject => vec![format!("{}_handle", param.name)],
                    ConstructorParamKind::Scalar => vec![param.name.clone()],
                })
                .collect::<Vec<_>>();
            let mut buffer_types: BTreeSet<String> = params
                .iter()
                .filter(|param| param.kind == ConstructorParamKind::MutBytes)
                .map(|param| param.rnx_type.clone())
                .collect();
            if params.iter().any(|param| param.kind == ConstructorParamKind::String) {
                buffer_types.insert("ByteBuffer".to_string());
            }
            let buffer_types: Vec<String> = buffer_types.into_iter().collect();
            let nullable = parsed.result != ConstructorResult::Value;
            let return_type = if nullable { format!("{}?", info.rnx_name) } else { info.rnx_name.clone() };
            let none_check = if nullable { "    if result == 0 { return null }\n" } else { "" };
            let consumed = params
                .iter()
                .filter(|param| param.kind == ConstructorParamKind::Opaque || param.kind == ConstructorParamKind::BoxedTraitObject)
                .map(|param| format!("    {}.handle = 0\n", param.name))
                .collect::<String>();
            let epilogue = if params.iter().any(|param| param.kind == ConstructorParamKind::MutBytes) {
                let retained = params
                    .iter()
                    .filter(|param| param.kind == ConstructorParamKind::MutBytes)
                    .map(|param| param.name.clone())
                    .collect::<Vec<_>>()
                    .join(", ");
                format!("{none_check}{consumed}    return new {}(result, {retained})\n", info.rnx_name)
            } else {
                format!("{none_check}{consumed}    return {}.wrap(result)\n", info.rnx_name)
            };
            let static_name = rnx_ident(name);
            let wrapper_body = format!(
                "fn {static_name}({}): {} {{\n{prelude}    let result = 0\n    unsafe {{ result = {alias}({}) }}\n{epilogue}}}\n\n",
                rnx_params.join(", "),
                return_type,
                native_args.join(", "),
            );
            fns.push(BridgeFn {
                symbol,
                rnx_name: name.clone(),
                module_path: vec![module.to_string()],
                owner: Some(info.rnx_name.clone()),
                doc: String::new(),
                bridge_code,
                import_line,
                wrapper_body,
                keep_symbols: Vec::new(),
                buffer_types,
                needs_plain_fn: false,
                needs_async_shim: false,
                is_static: true,
                facade_params: Vec::new(),
                facade_type_params: BTreeMap::new(),
                facade_result_type_param: None,
                facade_result_type: "Int".to_string(),
                native_alias: alias,
                native_args: Vec::new(),
                prelude_lines: Vec::new(),
                tuple_result: None,
                is_async_promise: false,
            });
        }
    }
    (fns, unsupported)
}

fn opaque_method_fns(
    module: &str,
    externals: &BTreeMap<String, String>,
    methods: &crate::project::OpaqueMethods,
    opaques: &BTreeMap<String, OpaqueInfo>,
) -> (Vec<BridgeFn>, Vec<UnsupportedItem>) {
    let mut fns = Vec::new();
    let mut unsupported = Vec::new();
    let stem = module.replace("::", "_");
    for (type_name, methods) in methods {
        let Some(rust_path) = externals.get(type_name) else {
            unsupported.push(UnsupportedItem {
                module_path: vec![module.to_string()],
                name: type_name.clone(),
                reason: format!("opaqueMethods.{type_name} needs an opaquePaths entry for the same type"),
            });
            continue;
        };
        let Some(info) = opaques.get(type_name) else { continue };
        for (name, signature) in methods {
            let parsed = match parse_method_signature(signature) {
                Ok(parsed) => parsed,
                Err(reason) => {
                    unsupported.push(UnsupportedItem {
                        module_path: vec![module.to_string()],
                        name: format!("{type_name}.{name}"),
                        reason: format!("opaqueMethods.{type_name}.{name}: {reason}"),
                    });
                    continue;
                }
            };
            let symbol = format!("rnx_{}_{}_{}", stem, type_name, name);
            let alias = format!("rust{}{}", rnx_type_name(type_name), capitalize(name));
            let mut native_params = Vec::new();
            let mut import_params = Vec::new();
            let mut rnx_params = Vec::new();
            let mut rnx_args = Vec::new();
            let mut prelude = Vec::new();
            let mut call_args = Vec::new();
            let mut ok = true;
            match parsed.receiver {
                MethodReceiver::None => {}
                MethodReceiver::Immutable => {
                    native_params.push("handle: i64".to_string());
                    import_params.push("handle: Int".to_string());
                    prelude.push(format!("let value = &*(handle as *const {rust_path});"));
                    rnx_args.push("this.handle".to_string());
                }
                MethodReceiver::Mutable => {
                    native_params.push("handle: i64".to_string());
                    import_params.push("handle: Int".to_string());
                    prelude.push(format!("let value = &mut *(handle as *mut {rust_path});"));
                    rnx_args.push("this.handle".to_string());
                }
                MethodReceiver::Owned => {
                    native_params.push("handle: i64".to_string());
                    import_params.push("handle: Int".to_string());
                    prelude.push(format!("let value = *Box::from_raw(handle as *mut {rust_path});"));
                    rnx_args.push("this.handle".to_string());
                }
            }
            for param in &parsed.params {
                rnx_params.push(format!("{}: {}", param.name, param.rnx_type));
                match param.kind {
                    MethodParamKind::Scalar if param.rust_type == "str" => {
                        native_params.push(format!("{}_ptr: i64", param.name));
                        native_params.push(format!("{}_len: i64", param.name));
                        import_params.push(format!("{}_ptr: Int", param.name));
                        import_params.push(format!("{}_len: Int", param.name));
                        call_args.push(format!(
                            "std::str::from_utf8_unchecked(std::slice::from_raw_parts(({name}_ptr as usize) as *const u8, {name}_len as usize))",
                            name = param.name
                        ));
                        rnx_args.push(format!("{}_ptr", param.name));
                        rnx_args.push(format!("{}_len", param.name));
                    }
                    MethodParamKind::Scalar => {
                        let native_ty = match param.slot { Slot::Float => "f64", Slot::Int => "i64" };
                        native_params.push(format!("{}: {}", param.name, native_ty));
                        import_params.push(format!("{}: {}", param.name, param.rnx_type));
                        call_args.push(match param.rust_type.as_str() {
                            "bool" => format!("{} != 0", param.name),
                            "u8" | "u16" | "u32" | "usize" => {
                                format!("{} as {}", param.name, param.rust_type)
                            }
                            _ => param.name.clone(),
                        });
                        rnx_args.push(param.name.clone());
                    }
                    MethodParamKind::Opaque
                    | MethodParamKind::MutOpaque
                    | MethodParamKind::RefOpaque
                    | MethodParamKind::MutRefOpaque => {
                        let Some(param_path) = opaques.get(&param.rust_type).map(|entry| entry.rust_path.clone()) else {
                            unsupported.push(UnsupportedItem {
                                module_path: vec![module.to_string()],
                                name: format!("{type_name}.{name}"),
                                reason: format!(
                                    "opaqueMethods.{type_name}.{name}: parameter type `{}` is not declared in `opaquePaths`",
                                    param.rust_type
                                ),
                            });
                            ok = false;
                            continue;
                        };
                        native_params.push(format!("{}: i64", param.name));
                        import_params.push(format!("{}: Int", param.name));
                        if matches!(param.kind, MethodParamKind::MutOpaque | MethodParamKind::MutRefOpaque) {
                            prelude.push(format!(
                                "let {} = &mut *({} as *mut {});",
                                param.name, param.name, param_path
                            ));
                        } else if param.kind == MethodParamKind::RefOpaque {
                            prelude.push(format!(
                                "let {} = &*({} as *const {});",
                                param.name, param.name, param_path
                            ));
                        } else {
                            prelude.push(format!(
                                "let {} = *Box::from_raw({} as *mut {});",
                                param.name, param.name, param_path
                            ));
                        }
                        call_args.push(param.name.clone());
                        rnx_args.push(format!("{}.handle", param.name));
                    }
                }
            }
            let mut result_info: Option<&OpaqueInfo> = None;
            let mut result_scalar: Option<(&'static str, &'static str, Slot)> = None;
            let mut optional = false;
            let mut status = false;
            let mut is_result = false;
            match &parsed.result {
                MethodResult::Void => {}
                MethodResult::Status => status = true,
                MethodResult::Scalar { rust_type, rnx_type, slot } => {
                    result_scalar = Some((rust_type, rnx_type, *slot));
                }
                MethodResult::Opaque { type_name: result_name } => {
                    let resolved = if result_name == "Self" { type_name.as_str() } else { result_name.as_str() };
                    match opaques.get(resolved) {
                        Some(info) => result_info = Some(info),
                        None => {
                            unsupported.push(UnsupportedItem {
                                module_path: vec![module.to_string()],
                                name: format!("{type_name}.{name}"),
                                reason: format!(
                                    "opaqueMethods.{type_name}.{name}: result type `{result_name}` is not declared in `opaquePaths`"
                                ),
                            });
                            ok = false;
                        }
                    }
                }
                MethodResult::Optional { type_name: result_name, is_result: flag } => {
                    optional = true;
                    is_result = *flag;
                    let resolved = if result_name == "Self" { type_name.as_str() } else { result_name.as_str() };
                    match opaques.get(resolved) {
                        Some(info) => result_info = Some(info),
                        None => {
                            unsupported.push(UnsupportedItem {
                                module_path: vec![module.to_string()],
                                name: format!("{type_name}.{name}"),
                                reason: format!(
                                    "opaqueMethods.{type_name}.{name}: result type `{result_name}` is not declared in `opaquePaths`"
                                ),
                            });
                            ok = false;
                        }
                    }
                }
            }
            if !ok {
                continue;
            }
            let rust_name = snake_ident(name);
            let method_rnx_name = rnx_ident(name);
            let trait_prefix = result_info
                .and_then(|entry| entry.rust_path.rsplit_once("::"))
                .map(|(prefix, _)| prefix.to_string())
                .unwrap_or_default();
            let call = if let Some(path) = &parsed.call_override {
                if path.contains('{') {
                    if path.contains("{self}") && parsed.receiver == MethodReceiver::None {
                        unsupported.push(UnsupportedItem {
                            module_path: vec![module.to_string()],
                            name: format!("{type_name}.{name}"),
                            reason: format!(
                                "opaqueMethods.{type_name}.{name}: call template uses `{{self}}` but the method has no receiver"
                            ),
                        });
                        continue;
                    }
                    let mut text = path.replace("{self}", "value");
                    for (index, arg) in call_args.iter().enumerate() {
                        text = text.replace(&format!("{{{index}}}"), arg);
                    }
                    text
                } else {
                    format!("{path}({})", call_args.join(", "))
                }
            } else if parsed.receiver == MethodReceiver::None && name.starts_with("from") {
                format!("{rust_path}::from({})", call_args.join(", "))
            } else if parsed.receiver != MethodReceiver::None
                && rust_name == "to_path"
                && !trait_prefix.is_empty()
            {
                format!(
                    "<{rust_path} as {trait_prefix}::Shape>::to_path(&value, {})",
                    call_args.join(", ")
                )
            } else if parsed.receiver != MethodReceiver::None
                && parsed.params.len() == 2
                && parsed.params.iter().all(|param| param.kind == MethodParamKind::Scalar)
            {
                format!("value.{}(({}, {}))", rust_name, call_args[0], call_args[1])
            } else if parsed.receiver == MethodReceiver::None {
                format!("{rust_path}::{}({})", rust_name, call_args.join(", "))
            } else {
                format!("value.{}({})", rust_name, call_args.join(", "))
            };
            let mut lines = prelude;
            let mut native_ret = ": Void";
            let mut return_type = "";
            if status {
                lines.push(format!("let result = {call};"));
                lines.push("match result { Ok(_) => 0, Err(_) => -1 }".to_string());
                native_ret = ": Int";
                return_type = " -> i64";
            } else if result_info.is_some() || optional {
                lines.push(format!("let result = {call};"));
                if optional {
                    let ok_arm = if is_result { "Ok(value)" } else { "Some(value)" };
                    lines.push(format!(
                        "match result {{ {ok_arm} => Box::into_raw(Box::new(value)) as i64, _ => 0 }}"
                    ));
                } else if parsed.call_override.is_some() {
                    lines.push("match result { Ok(value) => Box::into_raw(Box::new(value)) as i64, Err(_) => 0 }".to_string());
                } else {
                    lines.push("Box::into_raw(Box::new(result)) as i64".to_string());
                }
                native_ret = ": Int";
                return_type = " -> i64";
            } else if let Some((rust_type, _, slot)) = result_scalar {
                lines.push(format!("let result = {call};"));
                if slot == Slot::Float {
                    lines.push("result".to_string());
                    native_ret = ": Float";
                    return_type = " -> f64";
                } else {
                    lines.push(format!("result as {rust_type} as i64"));
                    native_ret = ": Int";
                    return_type = " -> i64";
                }
            } else {
                lines.push(format!("{call};"));
            }
            let bridge_code = format!(
                "#[no_mangle]\npub unsafe extern \"C\" fn {symbol}({}){return_type} {{\n{}}}\n\n",
                native_params.join(", "),
                lines.iter().map(|line| format!("    {line}\n")).collect::<String>()
            );
            let import_line = format!(
                "    fn {symbol}({}){native_ret} as {alias}",
                import_params.join(", ")
            );
            let result_class = result_info
                .map(|entry| specialized_class_name(&entry.rnx_name, opaques).unwrap_or_else(|| entry.rnx_name.clone()));
            let declared_ret = if optional {
                format!(": {}?", result_class.as_deref().unwrap_or("Int"))
            } else if let Some(class) = &result_class {
                format!(": {class}")
            } else if status {
                ": Int".to_string()
            } else if let Some((_, rnx_type, _)) = result_scalar {
                format!(": {rnx_type}")
            } else {
                ": Void".to_string()
            };
            let mut wrapper = format!("fn {method_rnx_name}({}){declared_ret} {{\n", rnx_params.join(", "));
            for param in parsed.params.iter().filter(|param| param.rust_type == "str") {
                wrapper.push_str(&format!(
                    "    let {name}_bytes = ByteBuffer.fromString({name})\n    let {name}_ptr: Int = {name}_bytes.address()\n    let {name}_len: Int = {name}_bytes.length()\n",
                    name = param.name
                ));
            }
            if let Some(class) = &result_class {
                wrapper.push_str("    let result = 0\n");
                wrapper.push_str(&format!(
                    "    unsafe {{ result = {alias}({}) }}\n",
                    rnx_args.join(", ")
                ));
                if optional {
                    wrapper.push_str("    if result == 0 { return null }\n");
                }
                wrapper.push_str(&format!("    return {class}.wrap(result)\n"));
            } else if status || result_scalar.is_some() {
                wrapper.push_str("    let result = 0\n");
                wrapper.push_str(&format!(
                    "    unsafe {{ result = {alias}({}) }}\n",
                    rnx_args.join(", ")
                ));
                wrapper.push_str("    return result\n");
            } else {
                wrapper.push_str(&format!(
                    "    unsafe {{ {alias}({}) }}\n",
                    rnx_args.join(", ")
                ));
                if parsed.receiver == MethodReceiver::Mutable {
                    wrapper.push_str("    return this\n");
                }
            }
            if parsed.receiver == MethodReceiver::Owned {
                wrapper = wrapper.replace("    return ", "    this.handle = 0\n    return ");
            }
            for param in parsed.params.iter().filter(|param| param.kind == MethodParamKind::Opaque) {
                let clear = format!("    {}.handle = 0\n", param.name);
                if wrapper.contains("    return ") {
                    wrapper = wrapper.replace("    return ", &format!("{clear}    return "));
                } else {
                    wrapper.push_str(&clear);
                }
            }
            wrapper.push_str("}\n\n");
            fns.push(BridgeFn {
                symbol,
                rnx_name: method_rnx_name.clone(),
                module_path: vec![module.to_string()],
                owner: Some(info.rnx_name.clone()),
                doc: String::new(),
                bridge_code,
                import_line,
                wrapper_body: wrapper,
                keep_symbols: Vec::new(),
                buffer_types: Vec::new(),
                needs_plain_fn: false,
                needs_async_shim: false,
                is_static: parsed.receiver == MethodReceiver::None,
                facade_params: Vec::new(),
                facade_type_params: BTreeMap::new(),
                facade_result_type_param: None,
                facade_result_type: result_class.unwrap_or_else(|| {
                    if status || result_scalar.is_some() { "Int".to_string() } else { "Void".to_string() }
                }),
                native_alias: alias,
                native_args: Vec::new(),
                prelude_lines: Vec::new(),
                tuple_result: None,
                is_async_promise: false,
            });
        }
    }
    (fns, unsupported)
}

pub fn lower_module_with_externals(
    module: &str,
    items: &[RustItem],
    traits: &[TraitDef],
    monomorphs: &[Vec<String>],
    async_promise: bool,
    native_trace: bool,
    main_class: Option<&str>,
    externals: &BTreeMap<String, String>,
    constructors: &crate::project::OpaqueConstructors,
) -> ModuleLowering {
    lower_module_with_externals_and_methods(
        module,
        items,
        traits,
        monomorphs,
        async_promise,
        native_trace,
        main_class,
        externals,
        constructors,
        &BTreeMap::new(),
        &BTreeSet::new(),
        &BTreeMap::new(),
        &BTreeMap::new(),
    )
}

fn unbound_path_reason(rust_path: &str, type_params: &[String]) -> Option<String> {
    let Some((_, rest)) = rust_path.split_once('<') else { return None };
    let args = rest.rsplit_once('>').map(|(args, _)| args)?;
    for arg in args.split(',') {
        let arg = arg.trim();
        if arg.is_empty() {
            continue;
        }
        if arg.starts_with('\'') && arg != "'static" {
            return Some(format!("unbound lifetime `{arg}`"));
        }
        if type_params.iter().any(|param| param == arg)
            || (arg.len() == 1 && arg.chars().all(|c| c.is_ascii_uppercase()))
        {
            return Some(format!("unbound generic parameter `{arg}`"));
        }
    }
    None
}

fn deref_view_fns(module: &str, items: &[RustItem], opaques: &BTreeMap<String, OpaqueInfo>) -> Vec<BridgeFn> {
    let mut targets: BTreeMap<String, (String, String)> = BTreeMap::new();
    for item in items {
        for target in &item.deref_targets {
            let Some(inner) = target.strip_prefix('[').and_then(|text| text.strip_suffix(']')) else {
                continue;
            };
            let numeric = |ty: RnxTy| numeric_view(&ty)
                .map(|(rust, view)| (rust.to_string(), view.to_string()));
            let Some((rust_elem, view)) = parse_substitute_ty(inner).and_then(numeric)
                .or_else(|| parse_substitute_ty(&inner.to_ascii_lowercase()).and_then(numeric))
            else { continue };
            targets.entry(item.name.clone()).or_insert((rust_elem, view));
        }
    }
    let mut out = Vec::new();
    for info in opaques.values() {
        let Some((rust_elem, view)) = targets.get(&info.rnx_name) else { continue };
        let symbol = format!("rnx_{}_deref", symbol_stem(&info.module_path));
        let alias = format!("rust{}Deref", info.rnx_name);
        let rust_path = info.rust_path.clone();
        let bridge_code = format!(
            "#[no_mangle]\npub unsafe extern \"C\" fn {symbol}(handle: i64) -> i64 {{\n    \
             if handle == 0 {{ return 0 }}\n    \
             let value: &[{rust_elem}] = &*((handle as usize) as *const {rust_path});\n    \
             let len = value.len() * std::mem::size_of::<{rust_elem}>();\n    \
             let result = rnx_bytes_alloc(len as i64);\n    \
             if result.is_null() {{ rnx_panic(b\"byte buffer out of memory\\0\".as_ptr(), 25) }}\n    \
             if len > 0 {{ std::ptr::copy_nonoverlapping(value.as_ptr() as *const u8, rnx_bytes_data(result), len) }}\n    \
             result as i64\n}}\n\n"
        );
        let wrapper_body = format!(
            "fn asSlice(): {view} {{\n    \
             if this.handle == 0 {{ return {view}.fromHandle(0) }}\n    \
             let result = 0\n    \
             unsafe {{ result = {alias}(this.handle) }}\n    \
             return {view}.fromHandle(result)\n}}\n\n\
             fn close(): Void {{\n    \
             if this.handle != 0 {{\n        \
             unsafe {{ {}(this.handle) }}\n        \
             this.handle = 0\n    \
             }}\n    \
             return this\n}}\n\n",
            destroy_alias(info, &[])
        );
        out.push(BridgeFn {
            symbol: symbol.clone(),
            rnx_name: "asSlice".to_string(),
            module_path: info.module_path.clone(),
            owner: Some(info.rnx_name.clone()),
            doc: String::new(),
            bridge_code,
            import_line: format!("    fn {symbol}(handle: Int): Int as {alias}"),
            wrapper_body,
            keep_symbols: vec![alias.clone()],
            buffer_types: vec![view.clone()],
            needs_plain_fn: false,
            needs_async_shim: false,
            is_static: false,
            facade_params: Vec::new(),
            facade_type_params: BTreeMap::new(),
            facade_result_type_param: None,
            facade_result_type: view.clone(),
            native_alias: alias,
            native_args: Vec::new(),
            prelude_lines: Vec::new(),
            tuple_result: None,
            is_async_promise: false,
        });
    }
    let _ = module;
    out
}

fn struct_default_ctor_fns(
    items: &[RustItem],
    structs: &BTreeMap<String, StructInfo>,
    enums: &BTreeMap<String, EnumInfo>,
    opaques: &BTreeMap<String, OpaqueInfo>,
) -> Vec<BridgeFn> {
    let defaults: BTreeSet<String> = items.iter()
        .flat_map(|item| item.trait_impls.iter())
        .filter(|(trait_name, _)| trait_name.rsplit("::").next() == Some("Default"))
        .map(|(_, ty)| ty.clone())
        .collect();
    let mut out = Vec::new();
    for info in structs.values() {
        let implements_default = info.rust_path.split("::").any(|segment| {
            defaults.contains(segment.split('<').next().unwrap_or(segment))
        });
        if !implements_default {
            continue;
        }
        let name = &info.rnx_name;
        if enums.contains_key(name) || opaques.contains_key(name) || info.bitflags.is_some() {
            continue;
        }
        let fields: Vec<(String, PayloadLayout)> = info.fields.iter().map(|field| {
            (field.name.clone(), PayloadLayout {
                kind: struct_field_payload(field),
                rnx_type: field.rnx_type.clone(),
            })
        }).collect();
        if fields.is_empty() {
            continue;
        }
        let width: usize = fields.iter().map(|(_, layout)| payload_slot_count(&layout.kind)).sum::<usize>().max(1) * 8;
        let binds: Vec<String> = info.fields.iter().map(|field| format!("value.{}", field.name)).collect();
        let writes = field_writes(&fields, &binds, 0);
        let stem = symbol_stem(&info.module_path);
        let symbol = format!("rnx_{stem}_{name}_default");
        let alias = format!("rust{name}Default");
        let rust_path = &info.rust_path;
        let value_expr = if info.generic_args.is_empty() {
            format!("{rust_path}::default()")
        } else {
            let args = info.generic_args.iter().map(|arg| {
                let short = arg.trim_start_matches('&').rsplit("::").next().unwrap_or(arg);
                let short = short.split_whitespace().last().unwrap_or(short);
                structs.get(short).map(|info| info.rust_path.clone())
                    .or_else(|| opaques.values().find(|info| info.rnx_name == short).map(|info| info.rust_path.clone()))
                    .map(|path| if arg.starts_with('&') { format!("&{path}") } else { path })
                    .unwrap_or_else(|| arg.clone())
            }).collect::<Vec<_>>().join(", ");
            format!("{rust_path}::<{args}>::default()")
        };
        let mut decode_lines = Vec::new();
        let values = field_decodes(&fields, "out_slots", 0, "__s", &mut decode_lines, opaques);
        let mut wrapper = format!(
            "fn default{name}(): {name} {{\n    let out_slots = ByteBuffer.allocate({width})\n    unsafe {{ {alias}(out_slots.handle) }}\n"
        );
        for line in decode_lines {
            wrapper.push_str(&format!("    {line}\n"));
        }
        wrapper.push_str(&format!("    return {name}({})\n}}\n\n", values.join(", ")));
        out.push(BridgeFn {
            symbol: symbol.clone(),
            rnx_name: format!("default{name}"),
            module_path: info.module_path.clone(),
            owner: None,
            doc: String::new(),
            bridge_code: format!(
                "#[no_mangle]\npub unsafe extern \"C\" fn {symbol}(out_slots: *mut u8) {{\n    \
                 let value = {value_expr};\n    \
                 let slots = unsafe {{ rnx_bytes_data(out_slots) as *mut i64 }};\n    \
                 {}\n}}\n\n",
                writes.iter().map(|line| format!("{line};")).collect::<Vec<_>>().join(" ")
            ),
            import_line: format!("    fn {symbol}(out_slots: Int): Void as {alias}"),
            wrapper_body: wrapper,
            keep_symbols: vec![alias.clone()],
            buffer_types: vec!["ByteBuffer".to_string()],
            needs_plain_fn: false,
            needs_async_shim: false,
            is_static: false,
            facade_params: Vec::new(),
            facade_type_params: BTreeMap::new(),
            facade_result_type_param: None,
            facade_result_type: name.clone(),
            native_alias: alias,
            native_args: Vec::new(),
            prelude_lines: Vec::new(),
            tuple_result: None,
            is_async_promise: false,
        });
    }
    out
}

fn default_ctor_fns(items: &[RustItem], opaques: &BTreeMap<String, OpaqueInfo>) -> Vec<BridgeFn> {
    let defaults: BTreeSet<String> = items.iter()
        .flat_map(|item| item.trait_impls.iter())
        .filter(|(trait_name, _)| trait_name.rsplit("::").next() == Some("Default"))
        .map(|(_, ty)| ty.clone())
        .collect();
    let mut out = Vec::new();
    for info in opaques.values() {
        let Some(short) = info.module_path.last().map(String::as_str) else { continue };
        if !defaults.contains(short) || info.rust_path.contains('<') {
            continue;
        }
        let symbol = format!("rnx_{}_default", symbol_stem(&info.module_path));
        let alias = format!("rust{}Default", info.rnx_name);
        let rust_path = info.rust_path.clone();
        out.push(BridgeFn {
            symbol: symbol.clone(),
            rnx_name: "default_".to_string(),
            module_path: info.module_path.clone(),
            owner: Some(info.rnx_name.clone()),
            doc: String::new(),
            bridge_code: format!(
                "#[no_mangle]\npub unsafe extern \"C\" fn {symbol}() -> i64 {{\n    \
                 Box::into_raw(Box::new(<{rust_path}>::default())) as i64\n}}\n\n"
            ),
            import_line: format!("    fn {symbol}(): Int as {alias}"),
            wrapper_body: format!(
                "static fn default_(): {name} {{\n    \
                 let result = 0\n    \
                 unsafe {{ result = {alias}() }}\n    \
                 return {name}.wrap(result)\n}}\n\n",
                name = info.rnx_name
            ),
            keep_symbols: vec![alias.clone()],
            buffer_types: Vec::new(),
            needs_plain_fn: false,
            needs_async_shim: false,
            is_static: true,
            facade_params: Vec::new(),
            facade_type_params: BTreeMap::new(),
            facade_result_type_param: None,
            facade_result_type: info.rnx_name.clone(),
            native_alias: alias,
            native_args: Vec::new(),
            prelude_lines: Vec::new(),
            tuple_result: None,
            is_async_promise: false,
        });
    }
    out
}

pub fn lower_module_with_externals_and_methods(
    module: &str,
    items: &[RustItem],
    traits: &[TraitDef],
    monomorphs: &[Vec<String>],
    async_promise: bool,
    native_trace: bool,
    main_class: Option<&str>,
    externals: &BTreeMap<String, String>,
    constructors: &crate::project::OpaqueConstructors,
    methods: &crate::project::OpaqueMethods,
    media_modules: &BTreeSet<String>,
    shared_args: &BTreeMap<String, BTreeSet<Vec<RnxTy>>>,
    shared_structs: &BTreeMap<String, StructInfo>,
) -> ModuleLowering {
    lower_module_with_shared_enums(
        module, items, traits, monomorphs, async_promise, native_trace, main_class,
        externals, constructors, methods, media_modules, shared_args, shared_structs,
        &BTreeMap::new(), &BTreeSet::new(), &BTreeMap::new(), &BTreeMap::new(),
    )
}

fn field_types_available(info: &StructInfo, known: &BTreeSet<String>) -> bool {
    info.fields.iter().all(|field| {
        field.rnx_type.split(|ch: char| !ch.is_ascii_alphanumeric() && ch != '_')
            .filter(|token| token.chars().next().is_some_and(|ch| ch.is_ascii_uppercase()))
            .all(|token| known.contains(token))
    })
}

pub fn lower_module_with_shared_enums(
    module: &str,

    items: &[RustItem],
    traits: &[TraitDef],
    monomorphs: &[Vec<String>],
    async_promise: bool,
    native_trace: bool,
    main_class: Option<&str>,
    externals: &BTreeMap<String, String>,
    constructors: &crate::project::OpaqueConstructors,
    methods: &crate::project::OpaqueMethods,
    media_modules: &BTreeSet<String>,
    shared_args: &BTreeMap<String, BTreeSet<Vec<RnxTy>>>,
    shared_structs: &BTreeMap<String, StructInfo>,
    shared_enums: &BTreeMap<String, EnumInfo>,
    extra_declared: &BTreeSet<String>,
    local_canonical: &BTreeMap<String, String>,
    owner_structs: &BTreeMap<String, StructInfo>,
) -> ModuleLowering {
    MEDIA_MODULES.with(|modules| *modules.borrow_mut() = media_modules.clone());
    let mut out = Vec::new();
    let mut unsupported = Vec::new();
    let shared_struct_names: BTreeSet<String> = shared_structs.keys().cloned().collect();
    let class_paths: BTreeSet<String> = externals.values().cloned()
        .chain(items.iter().filter_map(|item| {
            matches!(&item.shape, Some(TypeShape::Struct { all_public: false, .. }))
                .then(|| item_pub_paths(module, item).1)
        }))
        .collect();
    let mut enums = collect_enums_with_class_paths(module, items, &shared_struct_names, &class_paths);
    {
        let bitflags_for_check: BTreeMap<String, StructInfo> = collect_bitflags_map(module, items)
            .into_iter()
            .map(|(name, info)| (name.clone(), StructInfo {
                rnx_name: safe_rnx_name(&name),
                rust_path: info.rust_path.clone(),
                module_path: Vec::new(),
                fields: Vec::new(),
                convert: None,
                bitflags: Some(info),
                doc: String::new(),
                generic_args: Vec::new(),
            }))
            .collect();
        for item in items {
            if !item.reachable || item.rust_def_path.iter().any(|part| part == "platform_impl") {
                continue;
            }
            let Some(TypeShape::Enum { variants, .. }) = &item.shape else { continue };
            let (_, rust_path) = item_pub_paths(module, item);
            if partial_enum(&rust_path) {
                continue;
            }
            let unlowerable: Vec<&String> = variants
                .iter()
                .filter(|(_, fields)| fields.iter().any(|ty| payload_rnx_type(ty, Some(&bitflags_for_check)).is_none()))
                .map(|(name, _)| name)
                .collect();
            if !unlowerable.is_empty() && !enums.contains_key(&item.name) && !enums.values().any(|info| info.rust_path == rust_path) {
                unsupported.push(UnsupportedItem {
                    module_path: module_segments(module, item),
                    name: item.name.clone(),
                    reason: format!(
                        "enum skipped: variant payload does not lower ({})",
                        unlowerable.iter().map(|name| name.as_str()).collect::<Vec<_>>().join(", ")
                    ),
                });
            }
        }
    }
    enums.retain(|_, info| !info.rust_path.contains("::platform_impl::"));
    let private_struct_paths: BTreeSet<String> = items.iter().filter_map(|item| {
        if !item.reachable {
            return None;
        }
        matches!(&item.shape, Some(TypeShape::Struct { all_public: false, .. })).then(|| {
            item_pub_paths(module, item).1
        })
    }).collect();
    enums.retain(|_, info| !private_struct_paths.contains(&info.rust_path));
    for (name, info) in shared_enums {
        enums.entry(name.clone()).or_insert_with(|| info.clone());
    }
    let (mut structs, _) = collect_structs_with_shared_args(module, items, monomorphs, &enums, &BTreeMap::new(), shared_args);
    augment_std_structs(module, items, &mut structs);
    let generic_params: BTreeSet<String> = items.iter()
        .filter(|item| item.reachable)
        .flat_map(|item| item.type_params.iter().chain(item.fn_type_params.iter()).cloned())
        .collect();
    let trait_impls: BTreeSet<(String, String)> = items.iter().flat_map(|item| item.trait_impls.iter().cloned()).collect();
    let ctor_types: BTreeSet<String> = items.iter()
        .filter_map(|item| {
            let name = item.owner.as_deref()?;
            if crate::rustdep::docs::item_external_crate(item).is_some()
                || (item.name != "new" && item.name != "default")
            {
                return None;
            }
            let handle_only_fields = items.iter().find(|other| other.name == name).is_some_and(|def| {
                matches!(&def.shape, Some(TypeShape::Struct { fields, .. })
                    if !fields.is_empty() && fields.iter().all(|(_, ty)| matches!(ty, RnxTy::Named { .. })))
            });
            let by_value = items.iter().any(|other| {
                let signature_uses = other.typed_signature.as_ref().is_some_and(|sig| {
                    sig.params.iter().any(|(_, ty)| named_used_by_value(ty, name, false))
                        || sig.result.as_ref().is_some_and(|ty| named_used_by_value(ty, name, false))
                });
                signature_uses || match &other.shape {
                    Some(TypeShape::Struct { fields, .. }) => {
                        fields.iter().any(|(_, ty)| named_used_by_value(ty, name, false))
                    }
                    Some(TypeShape::Enum { variants, .. }) => variants.iter()
                        .any(|(_, fields)| fields.iter().any(|ty| named_used_by_value(ty, name, false))),
                    _ => false,
                }
            });
            (handle_only_fields && !by_value).then(|| name.to_string())
        })
        .collect();
    let is_ctor_name = |name: &str| ctor_types.iter().any(|ctor| {
        name == ctor || name.strip_suffix(ctor).is_some_and(|prefix| {
            !prefix.is_empty()
                && prefix.chars().next().is_some_and(|ch| ch.is_ascii_uppercase())
                && prefix.chars().all(|ch| ch.is_ascii_alphanumeric())
        })
    });
    let is_ctor_struct = |info: &StructInfo| is_ctor_name(&info.rnx_name);
    structs.retain(|_, info| !is_ctor_struct(info));
    let mut nested_structs = register_nested_structs(&mut structs);
    nested_structs.retain(|name| !is_ctor_name(name));
    structs.retain(|_, info| !is_ctor_struct(info));
    let mut known: BTreeSet<String> = enums.values().map(|info| info.rnx_name.clone())
        .chain(structs.values().map(|info| info.rnx_name.clone()))
        .chain(structs.keys().cloned())
        .chain(externals.keys().cloned())
        .chain(shared_structs.keys().cloned())
        .chain(shared_enums.keys().cloned())
        .chain(extra_declared.iter().cloned())
        .chain(["Int", "Float", "Bool", "String", "Result", "UInt8View", "UInt16View", "UInt32View", "UInt64View"].iter().map(|name| name.to_string()))
        .collect();
    known.extend(local_canonical.values().cloned());
    let resolvable: BTreeMap<String, StructInfo> = owner_structs.iter()
        .filter(|(_, info)| field_types_available(info, &known))
        .map(|(name, info)| (name.clone(), info.clone()))
        .collect();
    for (canonical, info) in &resolvable {
        structs.entry(canonical.clone()).or_insert_with(|| info.clone());
    }
    for (local, canonical) in local_canonical {
        if let Some(info) = resolvable.get(canonical).cloned() {
            structs.entry(local.clone()).or_insert(info);
        }
    }
    let mut opaque_exempt: BTreeSet<String> = traits.iter().map(|def| def.name.clone()).collect();
    for info in shared_structs.values() {
        opaque_exempt.insert(info.rnx_name.clone());
        let base = info.rust_path.split('<').next().unwrap_or(&info.rust_path);
        let base = base.rsplit("::").next().unwrap_or(base);
        if !base.is_empty() {
            opaque_exempt.insert(base.to_string());
        }
        if let Some(last) = info.module_path.last() {
            opaque_exempt.insert(last.clone());
        }
    }
    for name in shared_structs.keys() {
        opaque_exempt.insert(name.clone());
    }
    for info in shared_enums.values() {
        opaque_exempt.insert(info.rnx_name.clone());
        let base = info.rust_path.split('<').next().unwrap_or(&info.rust_path);
        let base = base.rsplit("::").next().unwrap_or(base);
        if !base.is_empty() {
            opaque_exempt.insert(base.to_string());
        }
        if let Some(last) = info.module_path.last() {
            opaque_exempt.insert(last.clone());
        }
    }
    for name in shared_enums.keys() {
        opaque_exempt.insert(name.clone());
    }
    let (mut opaques, opaque_by_id, opaque_unsupported) = collect_opaques_with_lookup(module, items, &structs, &enums, &generic_params, monomorphs, main_class, externals, &opaque_exempt);
    opaques.retain(|name, info| !nested_structs.contains(name) && !nested_structs.contains(&info.rnx_name));
    unsupported.extend(opaque_unsupported);
    let needed_std = referenced_std_opaques(items);
    for info in std_opaques(module).into_iter().filter(|info| needed_std.contains(&info.rnx_name)) {
        opaques.entry(info.rnx_name.clone()).or_insert(info);
    }
    let enums_snapshot = enums.clone();
    let declared: BTreeSet<String> = structs.values().map(|info| info.rnx_name.clone())
        .chain(enums_snapshot.values().map(|info| info.rnx_name.clone()))
        .chain(opaques.values().map(|info| info.rnx_name.clone()))
        .chain(externals.keys().cloned())
        .chain(shared_structs.keys().cloned())
        .chain(shared_enums.keys().cloned())
        .chain(extra_declared.iter().cloned())
        .chain(local_canonical.values().cloned())
        .chain(["Int", "Float", "Bool", "String", "Result", "UInt8View", "UInt16View", "UInt32View", "UInt64View", "Float32View", "Float64View"].iter().map(|name| name.to_string()))
        .collect();
    let enum_module_paths: BTreeMap<String, Vec<String>> = enums
        .iter()
        .map(|(key, info)| (key.clone(), info.module_path.clone()))
        .collect();
    for (key, info) in enums.iter_mut() {
        let type_params = info.type_params.clone();
        let before: Vec<String> = info.variants.iter().map(|(name, _)| name.clone()).collect();
        info.variants.retain(|(_, fields)| {
            fields.iter().all(|ty| {
                if ty_uses_named(ty, &type_params)
                    && generic_variant_field_type(ty, &structs, &type_params, &declared).is_some()
                {
                    return true;
                }
                let Some(layout) = payload_layout(ty, &enums_snapshot, &structs, &opaques, &trait_impls, 0) else { return false };
                variant_type_known(&layout.rnx_type, &declared, &type_params)
            })
        });
        let kept: BTreeSet<String> = info.variants.iter().map(|(name, _)| name.clone()).collect();
        let dropped: Vec<String> = before.into_iter().filter(|name| !kept.contains(name)).collect();
        if !dropped.is_empty() {
            info.partial = true;
            if !partial_enum(&info.rust_path) {
                unsupported.push(UnsupportedItem {
                    module_path: enum_module_paths.get(key).cloned().unwrap_or_else(|| vec![module.to_string()]),
                    name: info.rnx_name.clone(),
                    reason: format!(
                        "enum variant payload does not lower ({}); retained variants keep their original tags",
                        dropped.join(", ")
                    ),
                });
            }
        }
    }
    enums.retain(|_, info| !info.variants.is_empty());
    let (mut structs, struct_unsupported) = collect_structs_with_shared_args(module, items, monomorphs, &enums, &opaques, shared_args);
    structs.retain(|_, info| !is_ctor_struct(info));
    for (name, info) in shared_structs {
        if local_canonical.contains_key(name) {
            continue;
        }
        structs.entry(name.clone()).or_insert_with(|| info.clone());
    }
    for (canonical, info) in &resolvable {
        structs.entry(canonical.clone()).or_insert_with(|| info.clone());
    }
    for (local, canonical) in local_canonical {
        if let Some(info) = resolvable.get(canonical).cloned() {
            structs.insert(local.clone(), info);
        }
    }
    augment_std_structs(module, items, &mut structs);
    unsupported.extend(struct_unsupported);
    out.extend(bitflags_accessor_fns(module, &structs, &enums, &opaques));
    let mut trait_impl_names: BTreeMap<(String, String), String> = BTreeMap::new();
    let mut trait_reasons: BTreeMap<(String, String), String> = BTreeMap::new();
    let mut requested_traits: BTreeMap<String, BTreeMap<String, Vec<RnxTy>>> = BTreeMap::new();
    let mut requested_sets: BTreeMap<String, Vec<(TraitDef, Vec<RnxTy>)>> = BTreeMap::new();
    let mut set_impl_names: BTreeMap<String, String> = BTreeMap::new();
    let mut set_reasons: BTreeMap<String, String> = BTreeMap::new();
    let mut trait_trampolines: BTreeMap<String, TraitTrampoline> = BTreeMap::new();
    for item in items {
        let Some(sig) = item.typed_signature.as_ref() else { continue };
        let mut impl_names: BTreeSet<String> = BTreeSet::new();
        for (_, ty) in &sig.params {
            collect_impl_trait_names(ty, &mut impl_names);
        }
        if let Some(result) = &sig.result {
            collect_impl_trait_names(result, &mut impl_names);
        }
        for trait_name in impl_names {
            let Some(def) = traits.iter().find(|def| def.name == trait_name) else { continue };
            let Some(bindings) = def.type_param_defaults.iter().cloned().collect::<Option<Vec<_>>>() else { continue };
            requested_traits.entry(trait_name.clone()).or_default().insert(binding_key(&bindings), bindings);
        }
        {
            let item_type_params: BTreeSet<String> = item.type_params.iter().chain(item.fn_type_params.iter()).cloned().collect();
            let mut nodes: Vec<RnxTy> = Vec::new();
            for (_, ty) in &sig.params {
                collect_impl_trait_nodes(ty, &mut nodes);
            }
            if let Some(result) = &sig.result {
                collect_impl_trait_nodes(result, &mut nodes);
            }
            for node in nodes {
                if let RnxTy::ImplTrait { traits: bounds, .. } = &node
                    && bounds.len() > 1
                    && let Some((key, primaries)) = resolve_impl_trait_set(bounds, &item_type_params, traits)
                {
                    requested_sets.entry(key).or_insert(primaries);
                }
            }
        }
        for (param, trait_names) in &item.trait_bounds {
            let in_signature = sig.params.iter().any(|(_, ty)| contains_param_value(ty, param))
                || sig.result.as_ref().is_some_and(|ty| contains_param_value(ty, param));
            // A monomorph tuple of the same arity is not a binding for a
            // foreign-trait parameter. An unrelated rnx call can infer a
            // one-element tuple globally; treating that as a binding used to
            // skip the adapter and leave the parameter unbound.
            if !in_signature {
                continue;
            }
            if trait_names.len() > 1 {
                let mut parts: Vec<String> = Vec::new();
                let mut primaries: Vec<(TraitDef, Vec<RnxTy>)> = Vec::new();
                let mut resolved_all = true;
                for trait_name in trait_names {
                    let Some(def) = traits.iter().find(|def| def.name == *trait_name) else { resolved_all = false; break };
                    let Some(bindings) = resolve_trait_bindings(def, item.trait_bound_args.get(&(param.clone(), trait_name.clone())), item, monomorphs) else { resolved_all = false; break };
                    parts.push(format!("{trait_name}={}", binding_key(&bindings)));
                    primaries.push((def.clone(), bindings));
                }
                if resolved_all {
                    requested_sets.entry(parts.join("+")).or_insert(primaries);
                }
            }
            for trait_name in trait_names {
                let Some(def) = traits.iter().find(|def| def.name == *trait_name) else { continue };
                let Some(bindings) = resolve_trait_bindings(def, item.trait_bound_args.get(&(param.clone(), trait_name.clone())), item, monomorphs) else { continue };
                requested_traits.entry(trait_name.clone()).or_default().insert(binding_key(&bindings), bindings);
            }
        }
    }
    for (trait_name, variants) in requested_traits {
        let Some(def) = traits.iter().find(|def| def.name == trait_name) else { continue };
        for (key, bindings) in variants {
            match generate_trait_impl(module, def, &bindings, traits, &enums, &structs, &opaques, &trait_impls, &mut trait_trampolines, &mut unsupported) {
                Ok((constructor, opaque)) => {
                    let impl_name = opaque.rnx_name.clone();
                    trait_impl_names.insert((trait_name.clone(), key), impl_name.clone());
                    opaques.insert(impl_name, opaque);
                    out.push(constructor);
                }
                Err(reason) => {
                    unsupported.push(UnsupportedItem {
                        module_path: vec![module.to_string()],
                        name: trait_name.clone(),
                        reason: reason.clone(),
                    });
                    trait_reasons.insert((trait_name.clone(), key), reason);
                }
            }
        }
    }
    for (key, primaries) in requested_sets {
        match generate_trait_impl_set(module, &primaries, traits, &enums, &structs, &opaques, &trait_impls, &mut trait_trampolines, &mut unsupported) {
            Ok((constructor, opaque)) => {
                let impl_name = opaque.rnx_name.clone();
                set_impl_names.insert(key, impl_name.clone());
                opaques.insert(impl_name, opaque);
                out.push(constructor);
            }
            Err(reason) => {
                let names: Vec<String> = primaries.iter().map(|(def, _)| def.name.clone()).collect();
                unsupported.push(UnsupportedItem {
                    module_path: vec![module.to_string()],
                    name: names.join(" + "),
                    reason: reason.clone(),
                });
                set_reasons.insert(key, reason);
            }
        }
    }
    let mut prepared: Vec<RustItem> = Vec::new();
    for item in items {
        let mut item = item.clone();
        let mut blocked = false;
        for (param, trait_names) in item.trait_bounds.clone() {
            if let Some(opaque_name) = opaque_binding_for_trait_param(&item, &param, monomorphs, &opaques) {
                item.callback_params.insert(
                    param.clone(),
                    RnxTy::Named { path: vec![opaque_name], args: Vec::new() },
                );
                continue;
            }
            let def_names: Vec<String> = trait_names.iter()
                .filter(|name| traits.iter().any(|def| def.name == **name))
                .cloned()
                .collect();
            if def_names.len() > 1 {
                let mut parts: Vec<String> = Vec::new();
                let mut resolved_all = true;
                for trait_name in &def_names {
                    let Some(def) = traits.iter().find(|def| def.name == *trait_name) else { resolved_all = false; break };
                    let Some(bindings) = resolve_trait_bindings(def, item.trait_bound_args.get(&(param.clone(), trait_name.clone())), &item, monomorphs) else { resolved_all = false; break };
                    parts.push(format!("{trait_name}={}", binding_key(&bindings)));
                }
                if !resolved_all {
                    blocked = true;
                    unsupported.push(UnsupportedItem {
                        module_path: vec![module.to_string()],
                        name: item.name.clone(),
                        reason: format!("trait set {} has type parameters with no concrete binding", def_names.join(" + ")),
                    });
                    continue;
                }
                let key = parts.join("+");
                if let Some(impl_name) = set_impl_names.get(&key) {
                    item.callback_params.insert(
                        param.clone(),
                        RnxTy::Named { path: vec![impl_name.clone()], args: Vec::new() },
                    );
                    for trait_name in &def_names {
                        resolve_item_unresolved_impl_traits(&mut item, trait_name, impl_name);
                    }
                } else if let Some(reason) = set_reasons.get(&key) {
                    blocked = true;
                    unsupported.push(UnsupportedItem {
                        module_path: vec![module.to_string()],
                        name: item.name.clone(),
                        reason: format!("trait set {} has no adapter: {reason}", def_names.join(" + ")),
                    });
                }
                continue;
            }
            let trait_name = def_names.first().unwrap_or(&trait_names[0]);
            let Some(def) = traits.iter().find(|def| def.name == *trait_name) else { continue };
            let Some(bindings) = resolve_trait_bindings(def, item.trait_bound_args.get(&(param.clone(), trait_name.clone())), &item, monomorphs) else {
                blocked = true;
                unsupported.push(UnsupportedItem {
                    module_path: vec![module.to_string()],
                    name: item.name.clone(),
                    reason: format!("trait `{trait_name}` has type parameters with no concrete binding"),
                });
                continue;
            };
            let key = binding_key(&bindings);
            if let Some(impl_name) = trait_impl_names.get(&(trait_name.clone(), key.clone())) {
                item.callback_params.insert(
                    param.clone(),
                    RnxTy::Named { path: vec![impl_name.clone()], args: Vec::new() },
                );
                resolve_item_unresolved_impl_traits(&mut item, &trait_name, impl_name);
            } else if let Some(reason) = trait_reasons.get(&(trait_name.clone(), key)) {
                blocked = true;
                unsupported.push(UnsupportedItem {
                    module_path: vec![module.to_string()],
                    name: item.name.clone(),
                    reason: format!("trait `{trait_name}` has no adapter: {reason}"),
                });
            }
        }
        bind_dyn_trait_concrete_params(&mut item, &opaques, &trait_impls);
        for ((trait_name, _), impl_name) in &trait_impl_names {
            bind_item_impl_trait_adapters(&mut item, trait_name, impl_name);
        }
        for (key, impl_name) in &set_impl_names {
            bind_item_impl_trait_set_adapters(&mut item, key, impl_name, traits);
        }
        if !set_reasons.is_empty() {
            let item_type_params: BTreeSet<String> = item.type_params.iter().chain(item.fn_type_params.iter()).cloned().collect();
            let mut nodes: Vec<RnxTy> = Vec::new();
            if let Some(sig) = &item.typed_signature {
                for (_, ty) in &sig.params {
                    collect_impl_trait_nodes(ty, &mut nodes);
                }
                if let Some(result) = &sig.result {
                    collect_impl_trait_nodes(result, &mut nodes);
                }
            }
            for node in &nodes {
                if let RnxTy::ImplTrait { traits: bounds, .. } = node
                    && bounds.len() > 1
                    && let Some((key, _)) = resolve_impl_trait_set(bounds, &item_type_params, traits)
                    && let Some(reason) = set_reasons.get(&key)
                {
                    blocked = true;
                    unsupported.push(UnsupportedItem {
                        module_path: vec![module.to_string()],
                        name: item.name.clone(),
                        reason: format!("trait set {} has no adapter: {reason}", bounds.iter().map(|bound| bound.short_name()).collect::<Vec<_>>().join(" + ")),
                    });
                }
            }
        }
        if !blocked {
            prepared.push(item);
        }
    }
    let mut qualified_types: BTreeMap<String, String> = BTreeMap::new();
    for info in structs.values() {
        qualified_types.entry(info.rnx_name.clone()).or_insert_with(|| info.rust_path.clone());
    }
    for info in enums.values() {
        qualified_types.entry(info.rnx_name.clone()).or_insert_with(|| info.rust_path.clone());
    }
    for (key, info) in &opaques {
        qualified_types.entry(key.clone()).or_insert_with(|| info.rust_path.clone());
        qualified_types.entry(info.rnx_name.clone()).or_insert_with(|| info.rust_path.clone());
    }
    let mut item_monomorphs: Vec<Option<Vec<String>>> = prepared.iter()
        .map(|item| resolve_item_monomorph(item, monomorphs, &qualified_types, &enums, &structs, &opaques))
        .collect();
    for (item_index, item) in prepared.iter_mut().enumerate() {
        let Some(owner) = item.owner.clone() else { continue };
        let Some(index) = item.type_params.iter().position(|param| *param == owner) else { continue };
        if item.impl_trait.is_none() {
            continue;
        }
        let resolved_override = item_monomorphs[item_index].clone();
        let types = resolved_override.clone().or_else(|| {
            monomorphs.iter().find(|types| types.len() == item.type_params.len()).cloned()
        });
        let Some(types) = types else {
            unsupported.push(UnsupportedItem {
                module_path: module_segments(module, item),
                name: item.name.clone(),
                reason: format!("blanket impl of `{}` needs a monomorph for `{}`", owner, item.impl_trait.as_deref().unwrap_or("?")),
            });
            continue;
        };
        item.owner = Some(types[index].clone());
        item.type_params.remove(index);
        item_monomorphs[item_index] = resolved_override.map(|mut types| {
            types.remove(index);
            types
        });
    }
    let mut async_shim = false;
    let main_info = main_class.and_then(|main| {
        let ctor = items.iter().find(|item| {
            item.owner.as_deref() == Some(main) && item.name == "new" && !item.owner_args.is_empty()
        })?;
        let name = safe_rnx_name(&format!("{}{}", rnx_type_name(main), owner_arg_suffix(&ctor.owner_args)));
        Some((name, ctor.owner_args.clone()))
    });
    for (item_index, item) in prepared.iter().enumerate() {
        let resolved = item_monomorphs[item_index].as_deref();
        if !item.reachable || (item.kind != RustItemKind::Function && item.kind != RustItemKind::Method) {
            continue;
        }
        if module == "parley" && matches!(item.name.as_str(), "grapheme_next" | "grapheme_prev") {
            let next = item.name == "grapheme_next";
            let symbol = format!("rnx_parley_{}", item.name);
            let alias = if next { "rustGraphemeNext" } else { "rustGraphemePrev" };
            let rnx_name = if next { "graphemeNext" } else { "graphemePrev" };
            let scan = if next {
                "let mut target = s.len();\n    for (b, _) in s.grapheme_indices(true) {\n        if b > start { target = b; break; }\n    }"
            } else {
                "let mut target = 0usize;\n    for (b, _) in s.grapheme_indices(true) {\n        if b < start { target = b; } else { break; }\n    }"
            };
            let bridge_code = format!(
                "#[no_mangle]\npub unsafe extern \"C\" fn {symbol}(text_ptr: i64, text_len: i64, at: i64) -> i64 {{\n    \
                 if text_ptr == 0 || text_len < 0 {{ return -1 }}\n    \
                 let bytes = std::slice::from_raw_parts(text_ptr as *const u8, text_len as usize);\n    \
                 let Ok(s) = std::str::from_utf8(bytes) else {{ return -2 }};\n    \
                 use unicode_segmentation::UnicodeSegmentation;\n    \
                 let start = s.char_indices().nth((at as usize).min(s.chars().count())).map(|(b, _)| b).unwrap_or(s.len());\n    \
                 {scan}\n    \
                 s[..target].chars().count() as i64\n}}\n\n"
            );
            let wrapper_body = format!(
                "export fn {rnx_name}(text: String, at: Int): Int {{\n    \
                 let text_bytes = ByteBuffer.fromString(text)\n    \
                 let text_ptr: Int = text_bytes.address()\n    \
                 let text_len: Int = text_bytes.length()\n    \
                 let result = 0\n    \
                 unsafe {{ result = {alias}(text_ptr, text_len, at) }}\n    \
                 return result\n}}\n\n"
            );
            out.push(BridgeFn {
                symbol: symbol.clone(),
                rnx_name: rnx_name.to_string(),
                module_path: vec![module.to_string()],
                owner: None,
                doc: String::new(),
                bridge_code,
                import_line: format!("    fn {symbol}(text_ptr: Int, text_len: Int, at: Int): Int as {alias}"),
                wrapper_body,
                keep_symbols: vec![item.name.clone()],
                buffer_types: vec!["ByteBuffer".to_string()],
                needs_plain_fn: false,
                needs_async_shim: false,
                is_static: false,
                facade_params: Vec::new(),
                facade_type_params: BTreeMap::new(),
                facade_result_type_param: None,
                facade_result_type: "Int".to_string(),
                native_alias: alias.to_string(),
                native_args: vec!["text_ptr".to_string(), "text_len".to_string(), "at".to_string()],
                prelude_lines: Vec::new(),
                tuple_result: None,
                is_async_promise: false,
            });
            continue;
        }
        let Some(sig) = &item.typed_signature else { continue };
        if item.impl_trait.is_some() && item.owner.as_deref().is_some_and(|owner| {
            !item.owner_id.as_ref().is_some_and(|id| {
                opaque_by_id.keys().any(|(key, _)| key == id)
            })
                && find_opaque_path(&opaques, &item.rust_def_path, &[]).is_none()
                && !opaques.values().any(|info| {
                    info.rnx_name == owner || info.facade_name == owner
                })
        }) {
            unsupported.push(UnsupportedItem {
                module_path: module_segments(module, item),
                name: item.name.clone(),
                reason: format!(
                    "trait method dropped: owner `{}` has no generated opaque class for trait `{}`",
                    item.owner.as_deref().unwrap_or("?"),
                    item.impl_trait.as_deref().unwrap_or("?"),
                ),
            });
            continue;
        }
        let all_type_params: Vec<String> = item.type_params.iter().chain(item.fn_type_params.iter()).cloned().collect();
        let data_params: Vec<String> = all_type_params
            .iter()
            .filter(|param| !item.callback_params.contains_key(*param))
            .cloned()
            .collect();
        if !item.callback_params.is_empty()
            && !data_params.is_empty()
            && !resolved.is_some_and(|types| types.len() == all_type_params.len())
            && !monomorphs.iter().any(|types| types.len() == data_params.len())
        {
            unsupported.push(UnsupportedItem {
                module_path: module_segments(module, item),
                name: item.name.clone(),
                reason: format!(
                    "callback type parameter {} is mixed with non-callback type parameters without a monomorph binding",
                    item.callback_params.keys().cloned().collect::<Vec<_>>().join(", ")
                ),
            });
            continue;
        }
        if item.owner.is_some() && !all_type_params.is_empty()
            && resolved.is_none()
            && !monomorphs.iter().any(|types| types.len() == all_type_params.len())
        {
            unsupported.push(UnsupportedItem {
                module_path: module_segments(module, item),
                name: item.name.clone(),
                reason: format!(
                    "generic impl `{}` needs monomorphs for type parameters {}",
                    item.owner.as_deref().unwrap_or("?"),
                    all_type_params.join(", ")
                ),
            });
            continue;
        }
        let instances = instantiate(sig, item, monomorphs, &qualified_types, resolved);
        if instances.is_empty() {
            unsupported.push(UnsupportedItem {
                module_path: module_segments(module, item),
                name: item.name.clone(),
                reason: if all_type_params.is_empty() {
                    "reachable item produced no generated fn (no monomorph instances)".to_string()
                } else {
                    format!("generic item needs monomorphs for type parameters {}", all_type_params.join(", "))
                },
            });
            continue;
        }
        let valid_instances = instances
            .iter()
            .filter(|(_, _, types)| bounds_satisfied_with_assoc(item, types, &item.trait_impls, &item.trait_assoc_impls))
            .count();
        for (suffix, mut concrete, rust_types) in instances {
            if !bounds_satisfied_with_assoc(item, &rust_types, &item.trait_impls, &item.trait_assoc_impls) {
                if valid_instances == 0 {
                    unsupported.push(UnsupportedItem {
                        module_path: module_segments(module, item),
                        name: item.name.clone(),
                        reason: format!("impl bounds not satisfied by monomorph {}", rust_types.join(", ")),
                    });
                }
                continue;
            }
            let symbol = symbol_for(module, item, &suffix);
            let base = call_path(module, item);
            let split = item.type_params.len().min(rust_types.len());
            let impl_types = &rust_types[..split];
            let fn_types = &rust_types[split..];
            let use_main_class = main_class == item.owner.as_deref() && item.owner_args.iter().any(|arg| {
                arg == "()" || (arg.len() == 1 && arg.chars().all(|c| c.is_ascii_uppercase()))
            });
            let render_generics = |types: &[String]| {
                if types.is_empty() { String::new() } else { format!("::<{}>", types.join(", ")) }
            };
            let call = if let Some(trait_path) = &item.impl_trait {
                let trait_path = if let Some(rest) = trait_path.strip_prefix("crate::") {
                    let first = rest.split("::").next().unwrap_or(rest);
                    let owner_crate = traits.iter()
                        .find(|def| def.name == first)
                        .and_then(|def| def.crate_name.clone())
                        .unwrap_or_else(|| module.to_string());
                    if first == module { trait_path.clone() } else { format!("crate::{owner_crate}::{rest}") }
                } else if trait_path.contains("::") {
                    trait_path.clone()
                } else {
                    let owner_crate = traits.iter()
                        .find(|def| def.name.as_str() == trait_path.as_str())
                        .and_then(|def| def.crate_name.clone())
                        .unwrap_or_else(|| module.to_string());
                    format!("crate::{owner_crate}::{trait_path}")
                };
                let mut owner_generics = vec!["'static".to_string(); item.generic_lifetimes];
                owner_generics.extend(impl_types.iter().cloned());
                let owner_generics = render_generics(&owner_generics);
                let method_generics = render_generics(fn_types);
                format!("<{base}{owner_generics} as {trait_path}>::{}{method_generics}", item.name)
            } else if item.owner.is_some() {
                let effective_impl_types: &[String] = if use_main_class {
                    main_info.as_ref().map(|(_, args)| args.as_slice()).unwrap_or(impl_types)
                } else {
                    impl_types
                };
                let mut owner_generics = vec!["'static".to_string(); item.generic_lifetimes];
                owner_generics.extend(effective_impl_types.iter().cloned());
                if owner_generics.is_empty() && use_main_class {
                    if let Some((_, args)) = &main_info {
                        owner_generics.extend(args.iter().cloned());
                    }
                }
                let owner_generics = render_generics(&owner_generics);
                let method_generics = render_generics(fn_types);
                format!("{base}{owner_generics}::{}{method_generics}", item.name)
            } else if suffix.is_empty() {
                format!("{base}::{}", item.name)
            } else {
                format!("{base}::{}::<{}>", item.name, rust_types.join(", "))
            };
            let mut slots = Vec::new();
            let mut lifts = Vec::new();
            let mut rnx_params = Vec::new();
            let mut rnx_args = Vec::new();
            let mut prelude = Vec::new();
            let mut buffer_types: BTreeSet<String> = BTreeSet::new();
            let mut needs_plain_fn = false;
            let mut needs_byte_buffer = false;
            let mut consumed_params: Vec<String> = Vec::new();
            let main_rnx = main_class
                .filter(|_| use_main_class)
                .and_then(|_| main_info.as_ref().map(|(name, _)| name.clone()));
            let owner_key = item.owner.as_ref().map(|owner| {
                main_rnx.clone().unwrap_or_else(|| format!("{owner}{suffix}"))
            });
            let owner = if use_main_class {
                owner_key.as_ref().and_then(|key| opaques.get(key))
            } else {
                item.owner_id.as_ref()
                    .and_then(|id| {
                        opaque_by_id.get(&(id.clone(), suffix.clone()))
                            .or_else(|| opaque_by_id.get(&(id.clone(), String::new())))
                    })
                    .and_then(|key| opaques.get(key))
                    .or_else(|| {
                        (!item.rust_def_path.is_empty())
                            .then(|| find_opaque_path(&opaques, &item.rust_def_path, &[]))
                            .flatten()
                    })
                    .or_else(|| owner_key.as_ref().and_then(|key| opaques.get(key)))
            };
            let owner_rnx = owner.as_ref().map(|info| info.rnx_name.clone()).or_else(|| {
                let owner_ty = (!item.rust_def_path.is_empty()).then(|| RnxTy::Named {
                    path: item.rust_def_path.clone(),
                    args: Vec::new(),
                });
                owner_ty.as_ref().and_then(|ty| {
                    struct_for(ty, &structs).map(|info| info.rnx_name.clone())
                        .or_else(|| enum_for(ty, &enums).map(|info| info.rnx_name.clone()))
                }).or_else(|| {
                    owner_key.as_ref().and_then(|key| {
                        structs.get(key).map(|info| info.rnx_name.clone())
                            .or_else(|| enums.get(key).map(|info| info.rnx_name.clone()))
                    })
                })
            });
            if owner.is_none() && concrete.params.first().is_some_and(|(name, _)| name == "self") {
                let owner_name = item.owner.as_deref().unwrap_or("");
                let key = format!("{owner_name}{suffix}");
                if let Some(rnx_name) = owner_rnx.clone() {
                    let rnx_ty = RnxTy::Named { path: vec![rnx_name], args: Vec::new() };
                    for (_, ty) in concrete.params.iter_mut() {
                        if let RnxTy::Ref { inner, .. } | RnxTy::Ptr { inner, .. } = ty {
                            if matches!(inner.as_ref(), RnxTy::Named { path, .. } if path.last().map(String::as_str) == Some("Self")) {
                                *inner = Box::new(rnx_ty.clone());
                            }
                        }
                    }
                } else {
                    unsupported.push(UnsupportedItem {
                        module_path: module_segments(module, item),
                        name: item.name.clone(),
                        reason: format!("method receiver `{}` has no generated class", item.owner.as_deref().unwrap_or("?")),
                    });
                    continue;
                }
            }
            if let Some(name) = &owner_rnx {
                if let Some(result) = concrete.result.as_mut() {
                    substitute_self(result, name);
                }
                for (_, ty) in concrete.params.iter_mut() {
                    substitute_self(ty, name);
                }
            }
            let mut remaining = BTreeSet::new();
            for (_, ty) in &concrete.params {
                collect_type_param_names(ty, &generic_params, &mut remaining);
            }
            if let Some(ty) = &concrete.result {
                collect_type_param_names(ty, &generic_params, &mut remaining);
            }
            if !remaining.is_empty() {
                let names: Vec<&str> = remaining.iter().map(String::as_str).collect();
                unsupported.push(UnsupportedItem {
                    module_path: module_segments(module, item),
                    name: item.name.clone(),
                    reason: format!("uninstantiated type parameters {} in signature", names.join(", ")),
                });
                continue;
            }
            let leftover = concrete.params
                .iter()
                .find_map(|(_, ty)| leftover_projection(ty, &generic_params))
                .or_else(|| concrete.result.as_ref().and_then(|ty| leftover_projection(ty, &generic_params)));
            if let Some(projection) = leftover {
                unsupported.push(UnsupportedItem {
                    module_path: module_segments(module, item),
                    name: item.name.clone(),
                    reason: format!("unresolved associated type projection `{projection}` in signature"),
                });
                continue;
            }
            let mut bad_variant = None;
            for (_, ty) in &concrete.params {
                if let Some(found) = unlowerable_enum_variant(
                    ty, &enums, &structs, &opaques, &trait_impls, 0,
                ) {
                    bad_variant = Some(found);
                    break;
                }
            }
            if bad_variant.is_none() {
                if let Some(ty) = &concrete.result {
                    if !matches!(ty, RnxTy::Iterator(_)) {
                        bad_variant = unlowerable_enum_variant(
                            ty, &enums, &structs, &opaques, &trait_impls, 0,
                        );
                    }
                }
            }
            if let Some(variant) = bad_variant {
                unsupported.push(UnsupportedItem {
                    module_path: module_segments(module, item),
                    name: item.name.clone(),
                    reason: format!("enum variant `{variant}` has a payload that cannot be lowered"),
                });
                continue;
            }
            let mut params = concrete.params.as_slice();
            let mut is_static = false;
            let mut consume_self = false;
            if let Some(info) = owner {
                let is_self = params.first().is_some_and(|(name, ty)| {
                    name == "self"
                        || matches!(ty, RnxTy::Ref { inner, .. } | RnxTy::Ptr { inner, .. }
                            if matches!(inner.as_ref(), RnxTy::Named { path, .. } if path.last().map(String::as_str) == Some("Self") || path.last().map(String::as_str) == Some(info.rnx_name.as_str())))
                });
                is_static = !is_self;
                if is_self {
                    let by_value = matches!(params.first().map(|entry| &entry.1), Some(RnxTy::Named { .. }));
                    let mutable_receiver = match params.first().map(|entry| &entry.1) {
                        Some(RnxTy::Ref { mutable, .. } | RnxTy::Ptr { mutable, .. }) => *mutable,
                        _ => true,
                    };
                    consume_self = by_value;
                    slots.push(("this".to_string(), Slot::Int));
                    lifts.push(if by_value {
                        format!("std::ptr::read((this as usize) as *const {})", info.rust_path)
                    } else if mutable_receiver {
                        format!("&mut *((this as usize) as *mut {})", info.rust_path)
                    } else {
                        format!("&*((this as usize) as *const {})", info.rust_path)
                    });
                    rnx_args.push("this.handle".to_string());
                    params = &params[1..];
                }
            }
            let method = owner.is_some();
            let retain_strings = concrete.result.as_ref().is_some_and(|ty| {
                match ty {
                    RnxTy::Named { path, args } => find_opaque_path(&opaques, path, args).is_some(),
                    RnxTy::Result(ok, _) => matches!(ok.as_ref(), RnxTy::Named { path, args } if find_opaque_path(&opaques, path, args).is_some()),
                    _ => false,
                }
            });
            let mut ok = true;
            let mut item_trampolines: Vec<String> = Vec::new();
            let mut callback_reason = None;
            let mut bridge_prelude: Vec<String> = Vec::new();
            let mut callback_slots: BTreeSet<String> = BTreeSet::new();
            for (name, ty) in params {
                let ident = rnx_ident(if name == "self" { "this" } else { name });
                if let Some((kind, inputs, output)) = callback_parts(ty) {
                    let mapped = |ty: &RnxTy| callback_type(ty, &enums, &structs, &opaques, &trait_impls);
                    let inputs = inputs.iter().map(mapped).collect::<Option<Vec<_>>>();
                    let output = match output {
                        None => Some(None),
                        Some(ty) => mapped(ty).map(Some),
                    };
                    let (inputs, output) = match (inputs, output) {
                        (Some(inputs), Some(output)) => (inputs, output),
                        _ => {
                            ok = false;
                            callback_reason = Some(format!("callback payload in `{name}` does not lower"));
                            break;
                        }
                    };
                    if inputs.len() > 7 {
                        ok = false;
                        callback_reason = Some(format!("callback `{name}` takes more than 7 arguments"));
                        break;
                    }
                    let ctx_slot = format!("{ident}_ctx");
                    slots.push((ctx_slot.clone(), Slot::Int));
                    rnx_params.push(format!("{ident}: {}", callback_rnx_signature(&inputs, output.as_ref())));
                    rnx_args.push(ident.clone());
                    callback_slots.insert(ctx_slot.clone());
                    needs_plain_fn = true;
                    let index = bridge_prelude.len();
                    let closure_name = format!("__cb{index}");
                    let rust_sig = callback_rust_signature(&inputs, output.as_ref());
                    let params: Vec<String> = inputs.iter().enumerate().map(|(at, ty)| format!("__a{at}: {}", ty.rust)).collect();
                    match kind {
                        CallbackKind::Fn | CallbackKind::FnMut | CallbackKind::FnOnce => {
                            let boxed = item.boxed_callback_params.contains(name);
                            let persistent = item.persistent_callback_params.contains(name);
                            let ctx_expr = if persistent {
                                format!("__cb_guard{index}.ptr()")
                            } else {
                                format!("({ctx_slot} as *mut u8)")
                            };
                            let Some(body_lines) = callback_body(&ctx_expr, &inputs, output.as_ref()) else {
                                ok = false;
                                callback_reason = Some(format!("callback payload in `{name}` does not lower"));
                                break;
                            };
                            if persistent {
                                bridge_prelude.push(format!("let __cb_guard{index} = RnxPersistentCallback::new({ctx_slot});"));
                            } else {
                                bridge_prelude.push(format!("let __guard{index} = RnxCallbackGuard::enter({ctx_slot});"));
                            }
                            let binding = if kind == CallbackKind::FnMut {
                                format!("let mut {closure_name}")
                            } else {
                                format!("let {closure_name}")
                            };
                            let capture_guard = if persistent {
                                vec![format!("let _ = &__cb_guard{index};")]
                            } else {
                                Vec::new()
                            };
                            let all_lines = capture_guard.into_iter().chain(body_lines.into_iter());
                            bridge_prelude.push(format!(
                                "{binding} = move |{}| -> {} {{
{} }};",
                                params.join(", "),
                                output.as_ref().map(|ty| ty.rust.as_str()).unwrap_or("()"),
                                all_lines.map(|line| format!("        {line}")).collect::<Vec<_>>().join("
")
                            ));
                            lifts.push(if boxed {
                                format!("Box::new({closure_name})")
                            } else {
                                closure_name
                            });
                        }
                        CallbackKind::ExternC => {
                            let trampoline = format!("{symbol}_cb{index}");
                            let Some(body_lines) = callback_body("RNX_CALLBACK_CTX.with(|cell| cell.get()) as *mut u8", &inputs, output.as_ref()) else {
                                ok = false;
                                callback_reason = Some(format!("callback payload in `{name}` does not lower"));
                                break;
                            };
                            item_trampolines.push(format!(
                                "#[no_mangle]\npub extern \"C\" fn {trampoline}({}) -> {} {{\n{} }}\n\n",
                                params.join(", "),
                                output.as_ref().map(|ty| ty.rust.as_str()).unwrap_or("()"),
                                body_lines.iter().map(|line| format!("    {line}")).collect::<Vec<_>>().join("\n")
                            ));
                            bridge_prelude.push(format!("let __guard{index} = RnxFnPtrGuard::enter({ctx_slot});"));
                            let extern_sig = format!("extern \"C\" {}", rust_sig);
                            bridge_prelude.push(format!(
                                "let {closure_name} = {trampoline} as {extern_sig};"
                            ));
                            lifts.push(closure_name);
                        }
                    }
                    continue;
                }
                if !lower_param(
                    ty, &ident, retain_strings, &mut slots, &mut lifts, &mut rnx_params, &mut rnx_args, &mut prelude,
                    &mut buffer_types, &structs, &enums, &opaques, &trait_impls, &mut needs_plain_fn, &mut needs_byte_buffer,
                    &mut consumed_params,
                ) {
                    ok = false;
                    break;
                }
            }
            let promise_async = async_promise && item.is_async;
            let mut promise_with_error = false;
            let promise_result_ty: Option<RnxTy> = if promise_async {
                match &concrete.result {
                    Some(RnxTy::Result(ok, err)) if payload_rnx_type(err, None).as_deref() == Some("String") => {
                        promise_with_error = true;
                        Some((**ok).clone())
                    }
                    Some(ty) => Some(ty.clone()),
                    None => None,
                }
            } else {
                concrete.result.clone()
            };
            let mut tuple_result = None;
            let mut result = match promise_result_ty.as_ref() {
                None | Some(RnxTy::Unit) | Some(RnxTy::Never) => None,
                Some(ty) => match result_layout(ty, &enums, &structs, &opaques, &trait_impls, items) {
                    Some(layout) => {
                        if let ResultKind::Buffer { view, .. } = &layout.kind {
                            buffer_types.insert(view.to_string());
                        }
                        if let ResultKind::TupleVec(PayloadKind::TupleVec { view, .. }) = &layout.kind {
                            buffer_types.insert(view.to_string());
                        }
                        if matches!(&layout.kind, ResultKind::Convert { .. }) && layout.rnx_type.ends_with("View") {
                            buffer_types.insert(layout.rnx_type.clone());
                        }
                        if matches!(layout.kind,
                            ResultKind::Tagged(_) | ResultKind::Option { .. } | ResultKind::Tuple(_)
                            | ResultKind::Opaque { .. } | ResultKind::BorrowedOpaque { .. } | ResultKind::BorrowedHandle { .. }
                            | ResultKind::String | ResultKind::Struct { .. } | ResultKind::BorrowedStruct { .. }
                            | ResultKind::Iterator { .. } | ResultKind::TupleVec(_) | ResultKind::PayloadVec { .. })
                            || (matches!(layout.kind, ResultKind::Convert { .. }) && layout.rnx_type == "String")
                        {
                            needs_plain_fn = true;
                        }
                        if matches!(layout.kind, ResultKind::Tagged(_) | ResultKind::Option { .. }
                            | ResultKind::Tuple(_) | ResultKind::String
                            | ResultKind::Struct { .. } | ResultKind::BorrowedStruct { .. }
                            | ResultKind::Iterator { .. } | ResultKind::PayloadVec { .. })
                            || (matches!(layout.kind, ResultKind::Convert { .. }) && layout.rnx_type == "String")
                        {
                            needs_byte_buffer = true;
                        }
                        Some(layout)
                    }
                    None => {
                        ok = false; None
                    }
                },
            };
            let payload_vec = matches!(result.as_ref().map(|r| &r.kind), Some(ResultKind::PayloadVec { .. }));
            if (method || payload_vec)
                && let Some(layout) = result.as_mut()
                && let Some(info) = named_tuple_result(
                    &rnx_function_name(&item.name), layout, &structs, &enums, &opaques,
                ) {
                match &layout.kind {
                    ResultKind::Tuple(_) => layout.rnx_type = info.name.clone(),
                    ResultKind::PayloadVec { .. } => layout.rnx_type = format!("Array<{}>", info.name),
                    _ => {}
                }
                tuple_result = Some(info);
            }
            if !ok {
                let reason = callback_reason.or_else(|| {
                    concrete.params.iter().find_map(|(_, ty)| match ty {
                        RnxTy::Unsupported(reason) => Some(reason.clone()),
                        _ => None,
                    })
                }).unwrap_or_else(|| format!("signature needs an explicit marshalling rule: {:?}", concrete.ty_text()));
                unsupported.push(UnsupportedItem {
                    module_path: module_segments(module, item),
                    name: item.name.clone(),
                    reason,
                });
                continue;
            }
            let mut lifted_refs = 0;
            for lift in &mut lifts {
                if lift.starts_with("&(") && lift.ends_with(')') && lift.contains("match ") {
                    let value = lift[2..lift.len() - 1].to_string();
                    let binding = format!("__lift{lifted_refs}");
                    lifted_refs += 1;
                    bridge_prelude.push(format!("let {binding} = {value};"));
                    *lift = format!("&{binding}");
                }
            }
            let mut out_slots = false;
            let body = match &result {
                None => format!("    let _ = {};\n", tagged_call(&call, &lifts, item.is_async)),
                Some(layout) => match &layout.kind {
                    ResultKind::Scalar(_) => format!("    ({}) as {}\n", tagged_call(&call, &lifts, item.is_async), layout.rust_type),
                    ResultKind::Convert { to_bits } => {
                        let converted = to_bits.replace("{value}", "value");
                        let written = if layout.rnx_type == "String" {
                            payload_to_bits(&PayloadKind::String, &converted)
                        } else if layout.rust_type == "f64" {
                            format!("({converted}) as f64")
                        } else {
                            format!("({converted}) as i64")
                        };
                        format!("    let value = {};\n    {written}\n", tagged_call(&call, &lifts, item.is_async))
                    }
                    ResultKind::Buffer { rust_ty, .. } => buffer_result_body(&tagged_call(&call, &lifts, item.is_async), rust_ty),
                    ResultKind::TupleVec(kind) => {
                        format!("    ({})\n", payload_to_bits(kind, &tagged_call(&call, &lifts, item.is_async)))
                    }
                    ResultKind::String => format!("    let value = {};\n    {}\n", tagged_call(&call, &lifts, item.is_async), payload_to_bits(&PayloadKind::String, "value")),
                    ResultKind::Opaque { .. } => format!("    Box::into_raw(Box::new({})) as i64\n", tagged_call(&call, &lifts, item.is_async)),
                    ResultKind::BorrowedHandle { rust_path, .. } => format!(
                        "    ({} as *const {rust_path} as i64)\n",
                        tagged_call(&call, &lifts, item.is_async)
                    ),
                    ResultKind::BorrowedOpaque { copy_expr, .. } => format!(
                        "    let value = {};\n    Box::into_raw(Box::new({})) as i64\n",
                        tagged_call(&call, &lifts, item.is_async),
                        copy_expr.replace("{value}", "value")
                    ),
                    ResultKind::Struct { fields, convert, .. } => {
                        out_slots = true;
                        let binds: Vec<String> = if let Some(conv) = convert {
                            conv.from_rust.iter().map(|expr| expr.replace("{value}", "value")).collect()
                        } else {
                            fields.iter().map(|(name, _)| format!("value.{name}")).collect()
                        };
                        let writes = field_writes(fields, &binds, 0);
                        format!(
                            "    let value = {};\n    let slots = rnx_bytes_data(out_slots as *mut u8) as *mut i64;\n{}\n0\n",
                            tagged_call(&call, &lifts, item.is_async),
                            writes.iter().map(|line| format!("    {line};")).collect::<Vec<_>>().join("\n")
                        )
                    }
                    ResultKind::BorrowedStruct { fields, copy_expr, .. } => {
                        out_slots = true;
                        let binds: Vec<String> = fields.iter().map(|(name, _)| format!("value.{name}")).collect();
                        let writes = field_writes(fields, &binds, 0);
                        format!(
                            "    let value = {};\n    let slots = rnx_bytes_data(out_slots as *mut u8) as *mut i64;\n{}\n0\n",
                            copy_expr.replace("{value}", &tagged_call(&call, &lifts, item.is_async)),
                            writes.iter().map(|line| format!("    {line};")).collect::<Vec<_>>().join("\n")
                        )
                    }
                    ResultKind::Iterator { item: it_payload, .. } => {
                        let bits = match &it_payload.kind {
                            PayloadKind::Unit => "0".to_string(),
                            PayloadKind::Scalar { float: true, rust_ty } if rust_ty == "f32" => {
                                "((__item) as f64).to_bits() as i64".to_string()
                            }
                            PayloadKind::Scalar { float: true, .. } => "(__item).to_bits() as i64".to_string(),
                            PayloadKind::Scalar { .. } => "(__item) as i64".to_string(),
                            _ => "Box::into_raw(Box::new(__item)) as i64".to_string(),
                        };
                        format!(
                            "    let iter = {};\n    let values: Vec<i64> = iter.map(|__item| {}).collect();\n    let byte_len = values.len() * 8;\n    let handle = rnx_bytes_alloc(byte_len as i64);\n    if handle.is_null() {{ rnx_panic(b\"byte buffer out of memory\\0\".as_ptr(), 25) }}\n    let data = rnx_bytes_data(handle) as *mut i64;\n    for (index, value) in values.iter().enumerate() {{\n        *data.add(index) = *value;\n    }}\n    handle as i64\n",
                            tagged_call(&call, &lifts, item.is_async),
                            bits,
                        )
                    }
                    ResultKind::PayloadVec { elem, storage } => {
                        let kind = PayloadKind::PayloadSlice { elem: elem.clone(), storage: *storage };
                        format!(
                            "    let value = {};\n    {}\n",
                            tagged_call(&call, &lifts, item.is_async),
                            payload_to_bits(&kind, "value")
                        )
                    }
                    ResultKind::Tagged(info) => {
                        out_slots = true;
                        let mut arms: Vec<String> = info.variants.iter().enumerate().map(|(index, (variant, fields))| {
                            let binds: Vec<String> = (0..fields.len()).map(|p| format!("__v{p}")).collect();
                            let writes = field_writes(&named_payloads(fields), &binds, 0);
                            let pattern = if binds.is_empty() {
                                rust_variant_pattern(info, variant)
                            } else {
                                rust_variant(info, variant, &binds)
                            };
                            format!("{pattern} => {{ {} {index} }}",
                                if writes.is_empty() { String::new() } else { format!("{}; ", writes.join("; ")) })
                        }).collect();
                        arms.push("_ => 0".to_string());
                        format!(
                            "    let value = {};\n    let slots = rnx_bytes_data(out_slots as *mut u8) as *mut i64;\n    let tag: i64 = match value {{\n        {}\n    }};\n    tag\n",
                            tagged_call(&call, &lifts, item.is_async),
                            arms.join(",\n        ")
                        )
                    }
                    ResultKind::Option { payload, .. } => {
                        out_slots = true;
                        let writes = field_writes(&named_payloads(std::slice::from_ref(payload)), &["__v0".to_string()], 0);
                        let some = if writes.is_empty() {
                            "1".to_string()
                        } else {
                            format!("{{ {}; 1 }}", writes.join("; "))
                        };
                        format!(
                            "    let value = {};\n    let slots = rnx_bytes_data(out_slots as *mut u8) as *mut i64;\n    let tag: i64 = match value {{\n        None => 0,\n        Some(__v0) => {some},\n    }};\n    tag\n",
                            tagged_call(&call, &lifts, item.is_async)
                        )
                    }
                    ResultKind::Tuple(fields) => {
                        out_slots = true;
                        let binds: Vec<String> = (0..fields.len()).map(|p| format!("__t{p}")).collect();
                        let writes = field_writes(&named_payloads(fields), &binds, 0);
                        format!(
                            "    let ({}) = {};\n    let slots = rnx_bytes_data(out_slots as *mut u8) as *mut i64;\n{}\n0\n",
                            binds.join(", "),
                            tagged_call(&call, &lifts, item.is_async),
                            writes.iter().map(|line| format!("    {line};")).collect::<Vec<_>>().join("\n")
                        )
                    }
                },
            };
            if out_slots {
                slots.push(("out_slots".to_string(), Slot::Int));
            }
            if body.contains("__rnx_arena") || bridge_prelude.iter().any(|line| line.contains("__rnx_arena")) {
                bridge_prelude.insert(0, "let __rnx_arena = RnxCallArena::new();".to_string());
            }
            let body = if bridge_prelude.is_empty() {
                body
            } else {
                let lines = bridge_prelude.iter().map(|line| format!("    {line}")).collect::<Vec<_>>().join("\n");
                format!("{lines}\n{body}")
            };
            let args: Vec<String> = slots.iter().map(|(name, slot)| {
                let ty = match slot { Slot::Int => "i64", Slot::Float => "f64" };
                format!("{name}: {ty}")
            }).collect();
            let c_ret = result.as_ref().map(|r| r.rust_type.clone()).unwrap_or_default();
            let ret_suffix = if c_ret.is_empty() { String::new() } else { format!(" -> {c_ret}") };
            let body = if native_trace {
                if c_ret.is_empty() {
                    format!(
                        "RNX_TRACE_INIT.call_once(|| rnx_bridge_init());\n\
                         let __rnx_guard = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {{\n{body}\n}}));\n\
                         if __rnx_guard.is_err() {{ rnx_ingest_last_sync(); }}\n"
                    )
                } else {
                    format!(
                        "RNX_TRACE_INIT.call_once(|| rnx_bridge_init());\n\
                         let __rnx_guard = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {{\n{body}\n}}));\n\
                         match __rnx_guard {{\n    \
                         Ok(__rnx_value) => __rnx_value,\n    \
                         Err(_) => {{ rnx_ingest_last_sync(); Default::default() }}\n\
                         }}\n"
                    )
                }
            } else {
                body
            };
            let mut bridge_code = format!(
                "{}{}#[no_mangle]\npub unsafe extern \"C\" fn {symbol}({}){ret_suffix} {{\n{body}}}\n\n",
                item_trampolines.join(""),
                "",
                args.join(", ")
            );
            // The owning class already carries the monomorph suffix, so the
            // method name stays unspecialized even though the Rust call is.
            let rnx_name = if item.owner.is_some() {
                if item.name == "wrap" {
                    "wrapPtr".to_string()
                } else {
                    rnx_function_name(&item.name)
                }
            } else {
                format!("{}{}", rnx_function_name(&item.name), suffix)
            };
            let alias = match &owner_rnx {
                Some(class) if item.owner.is_some() => {
                    if suffix.is_empty() {
                        format!("rust{}{}", class, capitalize(&rnx_name))
                    } else {
                        format!("rust{}{}{}", class, capitalize(&rnx_name), suffix)
                    }
                }
                _ => format!("rust{}", capitalize(&rnx_name)),
            };
            let native_ret = result.as_ref().map(|r| format!(": {}", r.native_type)).unwrap_or_else(|| ": Void".to_string());
            let native_params: Vec<String> = slots.iter().map(|(name, slot)| {
                let ty = if callback_slots.contains(name) {
                    "Any"
                } else {
                    match slot { Slot::Int => "Int", Slot::Float => "Float" }
                };
                format!("{name}: {ty}")
            }).collect();
            let mut import = format!("    fn {symbol}({}){native_ret} as {alias}", native_params.join(", "));
            let mut wrapper = String::new();
            if !item.doc.is_empty() {
                wrapper.push_str(&docs_to_rnx(&item.doc));
            }
            let mut declared_ret = result
                .as_ref()
                .map(|r| {
                    let ty = match &r.kind {
                        ResultKind::Opaque { rnx_name, .. } | ResultKind::BorrowedOpaque { rnx_name, .. }
                        | ResultKind::BorrowedHandle { rnx_name, .. } => {
                            resolved_opaque_class_name(rnx_name, &opaques)
                        }
                        ResultKind::Tagged(info) if r.rnx_type.starts_with("Result<") && info.variants.len() == 2 => {
                            let parts: Vec<String> = info.variants.iter().map(|(_, fields)| {
                                fields.first()
                                    .map(|payload| resolved_opaque_class_name(&payload.rnx_type, &opaques))
                                    .unwrap_or_else(|| "Int".to_string())
                            }).collect();
                            format!("Result<{}, {}>", parts[0], parts[1])
                        }
                        ResultKind::Option { payload } => match &payload.kind {
                            PayloadKind::Opaque { rnx_name, .. } | PayloadKind::BorrowedOpaque { rnx_name, .. }
                            | PayloadKind::BorrowedHandle { rnx_name, .. } => {
                                format!("{}?", resolved_opaque_class_name(rnx_name, &opaques))
                            }
                            _ => r.rnx_type.clone(),
                        },
                        ResultKind::Iterator { class_name: Some(class), .. } => {
                            format!("Array<{}>", resolved_opaque_class_name(class, &opaques))
                        }
                        _ => r.rnx_type.clone(),
                    };
                    format!(": {ty}")
                })
                .unwrap_or_else(|| ": Void".to_string());
            let visibility = if method { "fn" } else if buffer_types.is_empty() && !needs_plain_fn { "export fn" } else { "fn" };
            wrapper.push_str(&format!("{visibility} {rnx_name}({}){declared_ret} {{\n", rnx_params.join(", ")));
            if prelude.iter().any(|line| line.contains("__rnx_keep_bufs")) {
                wrapper.push_str("    let __rnx_keep_bufs: Array<ByteBuffer> = []\n");
            }
            for line in &prelude {
                wrapper.push_str(&format!("    {line}\n"));
            }
            let mut native_args = rnx_args.clone();
            if out_slots {
                native_args.push("out_slots.handle".to_string());
            }
            if result.is_none() {
                wrapper.push_str(&format!("    unsafe {{ {alias}({}) }}\n", native_args.join(", ")));
                if consume_self { wrapper.push_str("    this.handle = 0\n"); }
                if method {
                    wrapper.push_str("    return this\n");
                }
            } else if let Some(ResultKind::Tagged(info)) = result.as_ref().map(|r| &r.kind) {
                let width: usize = tagged_slot_width(info) * 8;
                wrapper.push_str(&format!("    let out_slots = ByteBuffer.allocate({width})\n"));
                wrapper.push_str("    let result_tag = 0\n");
                wrapper.push_str(&format!("    unsafe {{ result_tag = {alias}({}) }}\n", native_args.join(", ")));
                if consume_self { wrapper.push_str("    this.handle = 0\n"); }
                let lines = tagged_wrapper_result(info, "out_slots", "result_tag", &opaques, tuple_result.as_ref());
                for line in lines {
                    wrapper.push_str(&format!("    {line}\n"));
                }
            } else if let Some(ResultKind::Option { payload, .. }) = result.as_ref().map(|r| &r.kind) {
                let width = payload_slot_count(&payload.kind) * 8;
                wrapper.push_str(&format!("    let out_slots = ByteBuffer.allocate({width})\n"));
                wrapper.push_str("    let result_tag = 0\n");
                wrapper.push_str(&format!("    unsafe {{ result_tag = {alias}({}) }}\n", native_args.join(", ")));
                if consume_self { wrapper.push_str("    this.handle = 0\n"); }
                wrapper.push_str("    if result_tag == 0 { return null }\n");
                let mut lines = Vec::new();
                let values = field_decodes(
                    &named_payloads(std::slice::from_ref(payload)), "out_slots", 0, "__v", &mut lines, &opaques,
                );
                for line in lines {
                    wrapper.push_str(&format!("    {line}\n"));
                }
                wrapper.push_str(&format!("    return {}\n", values.first().cloned().unwrap_or_else(|| "null".to_string())));
            } else if let Some(ResultKind::Tuple(fields)) = result.as_ref().map(|r| &r.kind) {
                let width: usize = fields.iter().map(|field| payload_slot_count(&field.kind)).sum::<usize>().max(1) * 8;
                wrapper.push_str(&format!("    let out_slots = ByteBuffer.allocate({width})\n"));
                wrapper.push_str("    let result_tag = 0\n");
                wrapper.push_str(&format!("    unsafe {{ result_tag = {alias}({}) }}\n", native_args.join(", ")));
                if consume_self { wrapper.push_str("    this.handle = 0\n"); }
                let mut lines = Vec::new();
                let values = field_decodes(&named_payloads(fields), "out_slots", 0, "__t", &mut lines, &opaques);
                for line in lines {
                    wrapper.push_str(&format!("    {line}\n"));
                }
                let return_expr = if let Some(info) = &tuple_result {
                    format!("{}({})", info.name, values.join(", "))
                } else {
                    format!("({})", values.join(", "))
                };
                wrapper.push_str(&format!("    return {return_expr}\n"));
            } else if let Some(ResultKind::Struct { rnx_name, fields, .. }) = result.as_ref().map(|r| &r.kind) {
                let width: usize = fields.iter().map(|field| payload_slot_count(&field.1.kind)).sum::<usize>().max(1) * 8;
                wrapper.push_str(&format!("    let out_slots = ByteBuffer.allocate({width})\n"));
                wrapper.push_str("    let result_tag = 0\n");
                wrapper.push_str(&format!("    unsafe {{ result_tag = {alias}({}) }}\n", native_args.join(", ")));
                if consume_self { wrapper.push_str("    this.handle = 0\n"); }
                let mut lines = Vec::new();
                let values = field_decodes(fields, "out_slots", 0, "__s", &mut lines, &opaques);
                for line in lines {
                    wrapper.push_str(&format!("    {line}\n"));
                }
                wrapper.push_str(&format!("    return {rnx_name}({})\n", values.join(", ")));
            } else if let Some(ResultKind::BorrowedStruct { rnx_name, fields, .. }) = result.as_ref().map(|r| &r.kind) {
                let width: usize = fields.iter().map(|field| payload_slot_count(&field.1.kind)).sum::<usize>().max(1) * 8;
                wrapper.push_str(&format!("    let out_slots = ByteBuffer.allocate({width})\n"));
                wrapper.push_str("    let result_tag = 0\n");
                wrapper.push_str(&format!("    unsafe {{ result_tag = {alias}({}) }}\n", native_args.join(", ")));
                if consume_self { wrapper.push_str("    this.handle = 0\n"); }
                let mut lines = Vec::new();
                let values = field_decodes(fields, "out_slots", 0, "__s", &mut lines, &opaques);
                for line in lines {
                    wrapper.push_str(&format!("    {line}\n"));
                }
                wrapper.push_str(&format!("    return {rnx_name}({})\n", values.join(", ")));
            } else if let Some(ResultKind::Iterator { class_name, .. }) = result.as_ref().map(|r| &r.kind) {
                wrapper.push_str("    let raw = 0\n");
                wrapper.push_str(&format!("    unsafe {{ raw = {alias}({}) }}\n", native_args.join(", ")));
                wrapper.push_str("    let raw_buf = new ByteBuffer(raw)\n");
                wrapper.push_str("    let raw_count = raw_buf.length() / 8\n");
                if let Some(class) = class_name {
                    let class = specialized_class_name(class, &opaques).unwrap_or_else(|| class.clone());
                    wrapper.push_str(&format!("    let out: Array<{class}> = []\n"));
                    wrapper.push_str("    let iter_index = 0\n");
                    wrapper.push_str("    while iter_index < raw_count {\n");
                    wrapper.push_str(&format!("        out.push({class}.wrap(raw_buf.readInt64LE(iter_index * 8)))\n"));
                    wrapper.push_str("        iter_index = iter_index + 1\n");
                    wrapper.push_str("    }\n");
                    wrapper.push_str("    return out\n");
                } else {
                    wrapper.push_str("    let out: Array<Int> = []\n");
                    wrapper.push_str("    let iter_index = 0\n");
                    wrapper.push_str("    while iter_index < raw_count {\n");
                    wrapper.push_str("        out.push(raw_buf.readInt64LE(iter_index * 8))\n");
                    wrapper.push_str("        iter_index = iter_index + 1\n");
                    wrapper.push_str("    }\n");
                    wrapper.push_str("    return out\n");
                }
            } else if let Some(ResultKind::PayloadVec { elem, storage }) = result.as_ref().map(|r| &r.kind) {
                wrapper.push_str("    let raw = 0\n");
                wrapper.push_str(&format!("    unsafe {{ raw = {alias}({}) }}\n", native_args.join(", ")));
                if consume_self { wrapper.push_str("    this.handle = 0\n"); }
                let mut decode_lines = Vec::new();
                let slice_kind = PayloadKind::PayloadSlice { elem: elem.clone(), storage: *storage };
                let expr = payload_from_rnx_slot_named(
                    &slice_kind, "raw", &mut decode_lines, "__pv", &opaques, tuple_result.as_ref(),
                );
                for line in decode_lines {
                    wrapper.push_str(&format!("    {line}\n"));
                }
                wrapper.push_str(&format!("    return {expr}\n"));
            } else {
                let zero = if result.as_ref().is_some_and(|r| {
                    matches!(r.kind, ResultKind::Scalar(Slot::Float)) || r.rnx_type == "Float" || r.native_type == "Float"
                }) {
                    "0.0"
                } else if result.as_ref().is_some_and(|r| r.rnx_type == "Bool") {
                    "false"
                } else {
                    "0"
                };
                wrapper.push_str(&format!("    let result = {zero}\n"));
                wrapper.push_str(&format!("    unsafe {{ result = {alias}({}) }}\n", native_args.join(", ")));
                if consume_self { wrapper.push_str("    this.handle = 0\n"); }
                match result.as_ref().map(|r| &r.kind) {
                    Some(ResultKind::Buffer { view, .. }) => {
                        wrapper.push_str(&format!("    return {view}.fromHandle(result)\n"));
                    }
                    Some(ResultKind::TupleVec(PayloadKind::TupleVec { view, .. })) => {
                        wrapper.push_str(&format!("    return {view}.fromHandle(result)\n"));
                    }
                    Some(ResultKind::String) => {
                        wrapper.push_str("    let result_buf = new ByteBuffer(result)\n");
                        wrapper.push_str("    return result_buf.readString(0, result_buf.length())\n");
                    }
                    Some(ResultKind::Convert { .. }) if result.as_ref().is_some_and(|r| r.rnx_type == "String") => {
                        wrapper.push_str("    let result_buf = new ByteBuffer(result)\n");
                        wrapper.push_str("    return result_buf.readString(0, result_buf.length())\n");
                    }
                    Some(ResultKind::Convert { .. }) if result.as_ref().is_some_and(|r| r.rnx_type.ends_with("View")) => {
                        let view = &result.as_ref().unwrap().rnx_type;
                        wrapper.push_str(&format!("    return {view}.fromHandle(result)\n"));
                    }
                    Some(ResultKind::Opaque { rnx_name, rust_path, .. })
                    | Some(ResultKind::BorrowedOpaque { rnx_name, rust_path, .. })
                    | Some(ResultKind::BorrowedHandle { rnx_name, rust_path, .. }) => {
                        let result = result.as_ref().unwrap();
                        let declared = result.rnx_type.trim_end_matches('?').split('<').next().unwrap_or(rnx_name);
                        let ctor_name = if declared.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') {
                            declared
                        } else {
                            rnx_name.as_str()
                        };
                        wrapper.push_str(&format!(
                            "    return {}\n",
                            opaque_wrap_expr_for_rust(ctor_name, "result", &opaques, Some(rust_path))
                        ));
                    }
                    _ => wrapper.push_str("    return result\n"),
                }
            }
            let needs_keep_use = wrapper.contains("__rnx_keep_bufs.push");
            if !consumed_params.is_empty() || needs_keep_use {
                let mut lines = String::new();
                let mut keep_inserted = false;
                for line in wrapper.lines() {
                    lines.push_str(line);
                    lines.push('\n');
                    if line.trim_start().starts_with("unsafe {") {
                        if needs_keep_use && !keep_inserted {
                            lines.push_str("    __rnx_keep_bufs.length()\n");
                            keep_inserted = true;
                        }
                        for name in &consumed_params {
                            if name.contains('\n') {
                                lines.push_str(&format!("    {name}\n"));
                            } else {
                                lines.push_str(&format!("    {name}.handle = 0\n"));
                            }
                        }
                    }
                }
                wrapper = lines;
            }
            wrapper.push_str("}\n\n");
            if native_trace && !promise_async {
                wrapper = add_sync_error_check(wrapper, &alias);
            }
            if promise_async {
                let Some(layout) = result.as_ref() else {
                    unsupported.push(UnsupportedItem {
                        module_path: module_segments(module, item),
                        name: item.name.clone(),
                        reason: "async Rust fn needs a supported return type for promise mode".to_string(),
                    });
                    continue;
                };
                let Some(plan) = async_promise_plan(
                    module,
                    item,
                    &symbol,
                    &call,
                    promise_result_ty.as_ref(),
                    layout,
                    promise_with_error,
                    consume_self,
                    tuple_result.as_ref(),
                    out_slots,
                    &slots,
                    &lifts,
                    &prelude,
                    &bridge_prelude,
                    &native_params,
                    &rnx_params,
                    &rnx_args,
                    &alias,
                    &enums,
                    &structs,
                    &opaques,
                ) else {
                    unsupported.push(UnsupportedItem {
                        module_path: module_segments(module, item),
                        name: item.name.clone(),
                        reason: "async Rust fn return type has no promise lowering".to_string(),
                    });
                    continue;
                };
                bridge_code = plan.bridge_code;
                import = plan.import_line;
                wrapper = plan.wrapper_body;
                declared_ret = plan.declared_ret;
                needs_plain_fn = true;
            }
            let symbol = if promise_async {
                format!("rnx_future_{}", symbol.strip_prefix("rnx_").unwrap_or(&symbol))
            } else {
                symbol.clone()
            };
            if needs_byte_buffer {
                buffer_types.insert("ByteBuffer".to_string());
            }
            let facade_params = rnx_params
                .iter()
                .filter_map(|entry| {
                    let (name, ty) = entry.split_once(": ")?;
                    Some((name.to_string(), ty.to_string(), name.to_string()))
                })
                .collect();
            let self_offset = concrete.params.len() - params.len();
            let mut facade_type_params: BTreeMap<String, usize> = BTreeMap::new();
            for (index, (name, _)) in params.iter().enumerate() {
                if let Some(param_index) = type_param_index(&sig.params[index + self_offset].1, &item.type_params) {
                    facade_type_params.insert(rnx_ident(name), param_index);
                }
            }
            let facade_result_type_param = sig.result.as_ref().and_then(|ty| type_param_index(ty, &item.type_params));
            let facade_result_type = result
                .as_ref()
                .map(|layout| layout.native_type.clone())
                .unwrap_or_else(|| "Void".to_string());
            let lowered_owner = if method { owner.map(|info| info.rnx_name.clone()) } else { None };
            let lowered_fn = BridgeFn {
                symbol,
                rnx_name,
                module_path: module_segments(module, item),
                owner: lowered_owner.clone(),
                doc: item.doc.clone(),
                bridge_code,
                import_line: import,
                wrapper_body: wrapper,
                keep_symbols: vec![item.name.clone()],
                buffer_types: buffer_types.into_iter().collect(),
                needs_plain_fn,
                needs_async_shim: item.is_async && !promise_async,
                is_static,
                facade_params,
                facade_type_params,
                facade_result_type_param,
                facade_result_type,
                native_alias: alias,
                native_args,
                prelude_lines: prelude,
                tuple_result,
                is_async_promise: promise_async,
            };
            out.push(lowered_fn);
            async_shim |= item.is_async && !promise_async;
        }
    }
    out.extend(deref_view_fns(module, items, &opaques));
    out.extend(default_ctor_fns(items, &opaques));
    out.extend(struct_default_ctor_fns(items, &structs, &enums, &opaques));
    let (constructor_fns, constructor_unsupported) = opaque_constructor_fns(module, externals, constructors, &opaques);
    out.extend(constructor_fns);
    unsupported.extend(constructor_unsupported);
    let (method_fns, method_unsupported) = opaque_method_fns(module, externals, methods, &opaques);
    out.extend(method_fns);
    unsupported.extend(method_unsupported);
    for info in opaques.values() {
        if info.destroy_symbol.is_empty() {
            continue;
        }
        if let Some(reason) = unbound_path_reason(&info.rust_path, &info.type_params) {
            unsupported.push(UnsupportedItem {
                module_path: info.module_path.clone(),
                name: info.rnx_name.clone(),
                reason: format!("destroy export cannot be emitted: {reason}"),
            });
            continue;
        }
        let body = format!(
            "#[no_mangle]\npub unsafe extern \"C\" fn {}(handle: i64) {{\n    if handle != 0 {{ drop(Box::from_raw(handle as *mut {})); }}\n}}\n\n",
            info.destroy_symbol, info.rust_path
        );
        out.push(BridgeFn {
            symbol: info.destroy_symbol.clone(),
            rnx_name: info.destroy_alias.clone(),
            module_path: info.module_path.clone(),
            owner: None,
            doc: String::new(),
            bridge_code: body,
            import_line: format!("    fn {}(handle: Int): Void as {}", info.destroy_symbol, info.destroy_alias),
            wrapper_body: String::new(),
            keep_symbols: Vec::new(),
            buffer_types: Vec::new(),
            needs_plain_fn: false,
            needs_async_shim: false,
            is_static: false,
            facade_params: Vec::new(),
            facade_type_params: BTreeMap::new(),
            facade_result_type_param: None,
            facade_result_type: "Void".to_string(),
            native_alias: info.destroy_alias.clone(),
            native_args: Vec::new(),
            prelude_lines: Vec::new(),
            tuple_result: None,
            is_async_promise: false,
        });
    }
    for info in opaques.values_mut() {
        info.has_default_ctor = out.iter().any(|f| {
            f.owner.as_deref() == Some(info.rnx_name.as_str())
                && f.wrapper_body.lines().find(|line| line.trim_start().starts_with("fn "))
                    .and_then(|line| line.split_once('('))
                    .and_then(|(_, rest)| rest.split_once(')'))
                    .map(|(params, _)| params.trim().is_empty())
                    .unwrap_or(false)
        });
    }
    out.sort_by(|a, b| a.symbol.cmp(&b.symbol));
    out.dedup_by(|a, b| a.symbol == b.symbol);
    let mut counts: BTreeMap<String, usize> = BTreeMap::new();
    for f in &out {
        if let Some(alias) = f.import_line.rsplit(" as ").next() {
            *counts.entry(alias.to_string()).or_default() += 1;
        }
    }
    let mut seen: BTreeSet<String> = BTreeSet::new();
    for f in &mut out {
        let Some(alias) = f.import_line.rsplit(" as ").next().map(str::to_string) else { continue };
        if counts.get(&alias).copied().unwrap_or(0) <= 1 {
            continue;
        }
        let tag: String = f.symbol.split('_').skip(1).map(capitalize).collect();
        let mut renamed = format!("{alias}{tag}");
        let mut index = 1;
        while !seen.insert(renamed.clone()) {
            renamed = format!("{alias}{tag}{index}");
            index += 1;
        }
        f.import_line = f.import_line.replace(&format!("as {alias}"), &format!("as {renamed}"));
        f.wrapper_body = f.wrapper_body.replace(&format!("{alias}("), &format!("{renamed}("));
    }
    for function in &mut out {
        if function.wrapper_body.contains("__rnx_keep_bufs.push")
            && !function.wrapper_body.contains("let __rnx_keep_bufs")
        {
            function.wrapper_body = function.wrapper_body.replacen(
                " {\n",
                " {\n    let __rnx_keep_bufs: Array<ByteBuffer> = []\n",
                1,
            );
        }
    }
    {
        let generated_symbols: BTreeSet<String> = out.iter().map(|f| f.symbol.clone()).collect();
        for item in items {
            if !item.reachable
                || !matches!(item.kind, RustItemKind::Function | RustItemKind::Method)
                || item.typed_signature.is_none()
            {
                continue;
            }
            let prefix = symbol_for(module, item, "");
            if generated_symbols.iter().any(|symbol| symbol.starts_with(&prefix)) {
                continue;
            }
            if unsupported.iter().any(|entry| entry.name == item.name) {
                continue;
            }
            unsupported.push(UnsupportedItem {
                module_path: module_segments(module, item),
                name: item.name.clone(),
                reason: match &item.owner {
                    Some(owner) => format!("reachable item produced no generated fn (owner class for `{owner}` missing or signature did not lower)"),
                    None => "reachable item produced no generated fn (signature did not lower)".to_string(),
                },
            });
        }
    }
    ModuleLowering { fns: out, unsupported, opaques, enums, structs, async_shim }
}

fn tagged_call(call: &str, lifts: &[String], is_async: bool) -> String {
    let invocation = format!("{}({})", call, lifts.join(", "));
    if is_async {
        format!("rnx_block_on({invocation})")
    } else {
        invocation
    }
}

fn tagged_wrapper_result(
    info: &TaggedInfo,
    buffer: &str,
    tag: &str,
    opaques: &BTreeMap<String, OpaqueInfo>,
    tuple_result: Option<&TupleResultInfo>,
) -> Vec<String> {
    tagged_wrapper_result_into(info, buffer, tag, 0, opaques, true, tuple_result)
}

fn tagged_wrapper_result_into(
    info: &TaggedInfo,
    buffer: &str,
    tag: &str,
    base_slot: usize,
    opaques: &BTreeMap<String, OpaqueInfo>,
    is_return: bool,
    tuple_result: Option<&TupleResultInfo>,
) -> Vec<String> {
    let finish = |expr: &str| {
        if is_return {
            format!("return {expr}")
        } else {
            format!("settle.fulfill({expr})")
        }
    };
    let nested = info.variants.iter().flat_map(|(_, fields)| fields)
        .any(|layout| payload_slot_count(&layout.kind) > 1);
    let payload_variants = info.variants.iter().filter(|(_, fields)| !fields.is_empty()).count();
    if !nested && payload_variants <= 1 {
        let mut lines = Vec::new();
        let mut decodes: BTreeMap<String, String> = BTreeMap::new();
        for (p, layout) in info.variants.iter().flat_map(|(_, fields)| fields).enumerate() {
            let slot = format!("{buffer}.readInt64LE({})", (p + base_slot) * 8);
            let tmp = format!("__slot{p}");
            let value = payload_from_rnx_slot(&layout.kind, &slot, &mut lines, &tmp, opaques);
            decodes.insert(p.to_string(), value);
        }
        let construct = |variant: &str, fields: usize| {
            if fields == 0 {
                format!("{}.{}", info.rnx_name, variant)
            } else {
                let args: Vec<String> = (0..fields).map(|p| decodes.get(&p.to_string()).cloned().unwrap_or_else(|| "0".to_string())).collect();
                format!("{}.{}({})", info.rnx_name, variant, args.join(", "))
            }
        };
        let first = &info.variants[0];
        lines.push(format!("let result = {}", construct(&first.0, first.1.len())));
        for (index, (variant, fields)) in info.variants.iter().enumerate().skip(1) {
            lines.push(format!("if {tag} == {index} {{ result = {} }}", construct(variant, fields.len())));
        }
        lines.push(finish("result"));
        return lines;
    }
    let mut lines = Vec::new();
    let multi = info.variants.len() > 1;
    for (index, (variant, fields)) in info.variants.iter().enumerate() {
        let mut decodes = Vec::new();
        let mut args = field_decodes(&named_payloads(fields), buffer, base_slot, &format!("__v{index}"), &mut decodes, opaques);
        if let Some(info) = tuple_result
            && args.len() == 1
            && args[0].starts_with('(')
            && args[0].ends_with(')')
        {
            args = vec![format!("{}({})", info.name, &args[0][1..args[0].len() - 1])];
        }
        let construct = if args.is_empty() {
            format!("{}.{}", info.rnx_name, variant)
        } else {
            format!("{}.{}({})", info.rnx_name, variant, args.join(", "))
        };
        let last = index + 1 == info.variants.len();
        if multi {
            if index == 0 {
                lines.push(format!("if {tag} == {index} {{"));
            } else if !last {
                lines.push(format!("else if {tag} == {index} {{"));
            } else {
                lines.push("else {".to_string());
            }
        }
        let indent = if multi { "    " } else { "" };
        for line in decodes {
            lines.push(format!("{indent}{line}"));
        }
        lines.push(format!("{indent}{}", finish(&construct)));
        if multi {
            lines.push("}".to_string());
        }
    }
    lines
}

fn substitute_self(ty: &mut RnxTy, owner: &str) {
    match ty {
        RnxTy::Named { path, .. } if path.len() == 1 && path[0] == "Self" => {
            *path = vec![owner.to_string()];
        }
        RnxTy::Named { args, .. } => for arg in args { substitute_self(arg, owner); },
        RnxTy::Assoc { self_ty, trait_args, args, .. } => {
            substitute_self(self_ty, owner);
            for arg in trait_args.iter_mut().chain(args.iter_mut()) {
                substitute_self(arg, owner);
            }
        }
        RnxTy::Callback { inputs, output, .. } => {
            for input in inputs {
                substitute_self(input, owner);
            }
            if let Some(output) = output {
                substitute_self(output, owner);
            }
        }
        RnxTy::ImplTrait { traits, target, .. } => { for arg in traits.iter_mut().flat_map(|b| b.args.iter_mut()) { substitute_self(arg, owner); } substitute_self(target, owner); },
        RnxTy::Option(inner) | RnxTy::Vec(inner) | RnxTy::Slice(inner) | RnxTy::Future(inner) | RnxTy::Iterator(inner) => substitute_self(inner, owner),
        RnxTy::Result(ok, err) => { substitute_self(ok, owner); substitute_self(err, owner); }
        RnxTy::Tuple(items) => for item in items { substitute_self(item, owner); },
        RnxTy::Ref { inner, .. } | RnxTy::Ptr { inner, .. } => substitute_self(inner, owner),
        _ => {}
    }
}

pub fn lower_items(module: &str, items: &[RustItem], monomorphs: &[Vec<String>]) -> (Vec<BridgeFn>, Vec<UnsupportedItem>) {
    let lowered = lower_module(module, items, &[], monomorphs);
    (lowered.fns, lowered.unsupported)
}

fn capitalize(word: &str) -> String {
    let mut chars = word.chars();
    match chars.next() {
        None => String::new(),
        Some(first) => first.to_uppercase().collect::<String>() + chars.as_str(),
    }
}

fn primitive_ty(name: &str) -> Option<RnxTy> {
    match name.trim() {
        "i8" => Some(RnxTy::I8), "i16" => Some(RnxTy::I16), "i32" => Some(RnxTy::I32),
        "i64" => Some(RnxTy::I64), "isize" => Some(RnxTy::Isize), "u8" => Some(RnxTy::U8),
        "u16" => Some(RnxTy::U16), "u32" => Some(RnxTy::U32), "u64" => Some(RnxTy::U64),
        "usize" => Some(RnxTy::Usize), "bool" => Some(RnxTy::Bool), "char" => Some(RnxTy::Char),
        "f32" => Some(RnxTy::F32), "f64" => Some(RnxTy::F64), "str" => Some(RnxTy::Str),
        "()" => Some(RnxTy::Unit),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rustdep::docs::{TraitMethodDef, parse_rustdoc_json, parse_trait_defs};

    #[test]
    fn ambiguous_call_site_hints_keep_every_monomorph() {
        let item = RustItem {
            name: "scale".to_string(),
            is_generic: true,
            type_params: vec!["T".to_string()],
            kind: RustItemKind::Function,
            ..Default::default()
        };
        let monomorphs = vec![vec!["i32".to_string()], vec!["f64".to_string()]];
        let qualified: BTreeMap<String, String> = BTreeMap::new();
        let enums: BTreeMap<String, EnumInfo> = BTreeMap::new();
        let structs: BTreeMap<String, StructInfo> = BTreeMap::new();
        let opaques: BTreeMap<String, OpaqueInfo> = BTreeMap::new();
        set_call_site_hints(BTreeMap::from([(
            "scale".to_string(),
            BTreeSet::from([vec!["i32".to_string()], vec!["f64".to_string()]]),
        )]));
        assert!(resolve_item_monomorph(&item, &monomorphs, &qualified, &enums, &structs, &opaques).is_none());
        set_call_site_hints(BTreeMap::from([(
            "scale".to_string(),
            BTreeSet::from([vec!["i32".to_string()]]),
        )]));
        assert_eq!(
            resolve_item_monomorph(&item, &monomorphs, &qualified, &enums, &structs, &opaques),
            Some(vec!["i32".to_string()])
        );
        set_call_site_hints(BTreeMap::new());
    }

    #[test]
    fn generic_type_suffixes_are_distinct_for_wrapped_arguments() {
        let named = |name: &str| RnxTy::Named { path: vec![name.to_string()], args: Vec::new() };
        let point = named("Point");
        let option_point = RnxTy::Option(Box::new(point.clone()));
        let ref_point = RnxTy::Ref { mutable: false, inner: Box::new(point.clone()) };
        let slice_point = RnxTy::Slice(Box::new(point));
        assert_eq!(type_key("Point", &[option_point.clone()]), "PointOptionPoint");
        assert_eq!(type_key("Point", &[ref_point.clone()]), "PointRefPoint");
        assert_eq!(type_key("Point", &[slice_point.clone()]), "PointSlicePoint");
        let keys = [type_key("Point", &[option_point]), type_key("Point", &[ref_point]), type_key("Point", &[slice_point])];
        assert_eq!(keys.iter().collect::<BTreeSet<_>>().len(), 3);
    }

    #[test]
    fn rustdoc_paths_drop_internal_crate_segments() {
        let path = vec!["crate".to_string(), "style".to_string(), "AlignContent".to_string()];
        assert_eq!(clean_path(&path).collect::<Vec<_>>(), vec!["style", "AlignContent"]);
    }

    fn item(name: &str, params: Vec<(String, RnxTy)>, result: Option<RnxTy>) -> RustItem {
        RustItem {
            name: name.to_string(),
            typed_signature: Some(FnSig { params, result }),
            shape: None,
            path: Vec::new(),
            owner: None,
            impl_trait: None,
            kind: RustItemKind::Function,
            doc: String::new(),
            signature: None,
            is_generic: false,
            is_async: false,
            type_params: Vec::new(),
            fn_type_params: Vec::new(),
            generic_lifetimes: 0,
            impl_bounds: Vec::new(),
            callback_params: BTreeMap::new(),
            trait_bounds: BTreeMap::new(),
            trait_bound_args: BTreeMap::new(),
            trait_impls: std::sync::Arc::new(std::collections::BTreeSet::new()),
            alias_target: None,
            owner_args: Vec::new(),
            rust_def_path: Vec::new(),
            ..Default::default()
        }
    }

    fn trait_method(name: &str, params: Vec<(String, RnxTy)>, result: Option<RnxTy>) -> TraitMethodDef {
        TraitMethodDef {
            name: name.to_string(),
            sig: FnSig { params, result },
            doc: String::new(),
            callback_params: BTreeMap::new(),
            has_body: false,
        }
    }

    fn trait_def(name: &str, methods: Vec<TraitMethodDef>, supertraits: Vec<TraitBound>) -> TraitDef {
        TraitDef {
            crate_name: Some("probe".to_string()),
            name: name.to_string(),
            path: vec![name.to_string()],
            rust_path: format!("crate::probe::{name}"),
            type_params: Vec::new(),
            type_param_defaults: Vec::new(),
            lifetimes: 0,
            methods,
            supertraits,
            doc: String::new(),
        }
    }

    fn slice_of(ty: RnxTy) -> RnxTy {
        RnxTy::Ref { mutable: false, inner: Box::new(RnxTy::Slice(Box::new(ty))) }
    }

    #[test]
    fn native_trace_wraps_sync_exports_and_reads_last_error() {
        let boom = item("boom", Vec::new(), Some(RnxTy::I32));
        let plain = lower_module_with_promise("probe", &[boom.clone()], &[], &[], false, false);
        let traced = lower_module_with_promise("probe", &[boom], &[], &[], false, true);
        assert!(!plain.fns[0].bridge_code.contains("catch_unwind"));
        assert!(!plain.fns[0].wrapper_body.contains("__rnx_error_take_last()"));
        assert!(traced.fns[0].bridge_code.contains("catch_unwind"), "{}", traced.fns[0].bridge_code);
        assert!(traced.fns[0].bridge_code.contains("rnx_ingest_last_sync()"), "{}", traced.fns[0].bridge_code);
        assert!(traced.fns[0].wrapper_body.contains("__rnx_error_take_last()"), "{}", traced.fns[0].wrapper_body);
        assert!(traced.fns[0].wrapper_body.contains("__rnx_async_reject("), "{}", traced.fns[0].wrapper_body);
    }

    #[test]
    fn external_enum_items_use_their_crate_path() {
        let mut topology = item("PrimitiveTopology", Vec::new(), None);
        topology.kind = RustItemKind::Enum;
        topology.path = vec!["render".to_string()];
        topology.rust_def_path = vec![
            "$external".to_string(), "wgpu_types".to_string(),
            "render".to_string(), "PrimitiveTopology".to_string(),
        ];
        topology.shape = Some(TypeShape::Enum {
            type_params: Vec::new(),
            variants: vec![("PointList".to_string(), Vec::new())],
            field_names: BTreeMap::new(),
        });
        let enums = collect_enums("wgpu", &[topology]);
        assert_eq!(enums["PrimitiveTopology"].rust_path, "wgpu_types::render::PrimitiveTopology");
    }

    #[test]
    fn declared_variant_conversions_reach_the_bridge() {
        let mut style = item("StyleProperty", Vec::new(), None);
        style.kind = RustItemKind::Enum;
        style.path = vec!["style".to_string()];
        style.shape = Some(TypeShape::Enum {
            type_params: Vec::new(),
            variants: vec![
                ("FontSize".to_string(), vec![RnxTy::F32]),
                ("FontWeight".to_string(), vec![RnxTy::I64]),
                ("FontFamily".to_string(), vec![RnxTy::Str]),
            ],
            field_names: BTreeMap::new(),
        });
        let use_style = item("apply", vec![("style".into(), named("StyleProperty"))], None);
        let (fns, unsupported) = lower_items("probe", &[style, use_style], &[]);
        assert!(unsupported.is_empty(), "{unsupported:?}");
        let apply = fns.iter().find(|f| f.rnx_name == "apply").unwrap();
        assert!(apply.bridge_code.contains("FontWeight::new("), "{}", apply.bridge_code);
        assert!(apply.bridge_code.contains("FontFamily::Source(std::borrow::Cow::Owned("), "{}", apply.bridge_code);
    }

    #[test]
    fn shared_args_register_sibling_generic_struct_specializations() {
        let mut holder = RustItem {
            name: "Holder".to_string(),
            kind: RustItemKind::Struct,
            reachable: true,
            path: vec!["Holder".to_string()],
            rust_def_path: vec!["$external".to_string(), "sibling".to_string(), "Holder".to_string()],
            shape: Some(TypeShape::Struct {
                type_params: vec!["T".to_string()],
                fields: vec![("value".to_string(), RnxTy::Named {
                    path: vec!["T".to_string()],
                    args: Vec::new(),
                })],
                all_public: true,
            }),
            ..Default::default()
        };
        holder.typed_signature = None;
        let opaque = OpaqueInfo {
            rnx_name: "SiblingOpaque".to_string(),
            rust_path: "crate::sibling::Opaque".to_string(),
            module_path: vec!["sibling".to_string()],
            destroy_symbol: String::new(),
            destroy_alias: String::new(),
            doc: String::new(),
            has_default_ctor: false,
            facade_name: "SiblingOpaque".to_string(),
            facade_suffix_override: None,
            variant_index: 0,
            generic_types: Vec::new(),
            type_params: Vec::new(),
            from_config: true,
        };
        let opaques = BTreeMap::from([("SiblingOpaque".to_string(), opaque)]);
        let shared = BTreeMap::from([(
            "Holder".to_string(),
            BTreeSet::from([vec![RnxTy::Named {
                path: vec!["SiblingOpaque".to_string()],
                args: Vec::new(),
            }]]),
        )]);
        let (structs, unsupported) = collect_structs_with_shared_args(
            "consumer",
            &[holder],
            &[],
            &BTreeMap::new(),
            &opaques,
            &shared,
        );
        assert!(unsupported.is_empty(), "{unsupported:?}");
        let info = structs.get("HolderSiblingOpaque").unwrap_or_else(|| panic!("{:?}", structs.keys().collect::<Vec<_>>()));
        assert!(info.rust_path.contains("Holder"), "{}", info.rust_path);
    }

    #[test]
    fn shared_structs_resolve_option_payloads_from_sibling_modules() {
        let info = StructInfo {
            rnx_name: "HolderTexture".to_string(),
            rust_path: "crate::sibling::Holder<Texture>".to_string(),
            module_path: vec!["sibling".to_string(), "Holder".to_string()],
            fields: Vec::new(),
            convert: None,
            bitflags: None,
            doc: String::new(),
            generic_args: Vec::new(),
        };
        let shared = BTreeMap::from([("HolderTexture".to_string(), info)]);
        let caller = item(
            "take_holder",
            vec![(
                "holder".to_string(),
                RnxTy::Option(Box::new(RnxTy::Named {
                    path: vec!["Holder".to_string()],
                    args: vec![named("Texture")],
                })),
            )],
            None,
        );
        let lowered = lower_module_with_externals_and_methods(
            "consumer",
            &[caller],
            &[],
            &[],
            false,
            false,
            None,
            &BTreeMap::new(),
            &BTreeMap::new(),
            &BTreeMap::new(),
            &BTreeSet::new(),
            &BTreeMap::new(),
            &shared,
        );
        assert!(lowered.unsupported.is_empty(), "{:?}", lowered.unsupported);
        let call = lowered.fns.iter().find(|f| f.rnx_name == "takeHolder").unwrap();
        assert!(call.wrapper_body.contains("HolderTexture?"), "{}", call.wrapper_body);
    }

    #[test]
    fn boxed_value_parameter_crosses_as_the_inner_value() {
        let value = RustItem {
            name: "Affine".to_string(),
            kind: RustItemKind::Struct,
            reachable: true,
            path: vec!["Affine".to_string()],
            shape: Some(TypeShape::Struct {
                type_params: Vec::new(),
                fields: vec![("scale".to_string(), RnxTy::F64)],
                all_public: true,
            }),
            ..Default::default()
        };
        let setter = item(
            "set_transform",
            vec![(
                "value".to_string(),
                RnxTy::Named {
                    path: vec!["alloc".to_string(), "boxed".to_string(), "Box".to_string()],
                    args: vec![named("Affine")],
                },
            )],
            None,
        );
        let (fns, unsupported) = lower_items("probe", &[value, setter], &[]);
        assert!(unsupported.is_empty(), "{unsupported:?}");
        let call = fns.iter().find(|f| f.rnx_name == "setTransform").unwrap();
        assert!(call.wrapper_body.contains("value: Affine"), "{}", call.wrapper_body);
        assert!(call.bridge_code.contains("Box::new("), "{}", call.bridge_code);
    }

    #[test]
    fn optional_borrowed_struct_return_is_nullable_and_copied() {
        let mut value = RustItem {
            name: "TextSelection".to_string(),
            kind: RustItemKind::Struct,
            reachable: true,
            path: vec!["TextSelection".to_string()],
            shape: Some(TypeShape::Struct {
                type_params: Vec::new(),
                fields: vec![("anchor".to_string(), RnxTy::I64)],
                all_public: true,
            }),
            trait_impls: std::sync::Arc::new(BTreeSet::from([("Clone".to_string(), "TextSelection".to_string())])),
            ..Default::default()
        };
        value.typed_signature = None;
        let getter = item(
            "text_selection",
            Vec::new(),
            Some(RnxTy::Option(Box::new(RnxTy::Ref {
                mutable: false,
                inner: Box::new(named("TextSelection")),
            }))),
        );
        let (fns, unsupported) = lower_items("probe", &[value, getter], &[]);
        assert!(unsupported.is_empty(), "{unsupported:?}");
        let call = fns.iter().find(|f| f.rnx_name == "textSelection").unwrap();
        assert!(call.wrapper_body.contains("): TextSelection?"), "{}", call.wrapper_body);
        assert!(call.bridge_code.contains("None => 0"), "{}", call.bridge_code);
    }

    #[test]
    fn consumed_opaque_slice_handles_are_cleared_after_the_call() {
        let mut counter = item("Counter", Vec::new(), None);
        counter.kind = RustItemKind::Struct;
        counter.path = vec!["probe".to_string(), "Counter".to_string()];
        counter.rust_def_path = vec!["probe".to_string(), "Counter".to_string()];
        counter.shape = Some(TypeShape::Struct {
            type_params: Vec::new(),
            fields: Vec::new(),
            all_public: false,
        });
        counter.reachable = true;
        let submit = item(
            "submit",
            vec![("items".to_string(), RnxTy::Vec(Box::new(named("Counter"))))],
            None,
        );
        let (fns, _) = lower_items("probe", &[counter, submit], &[]);
        assert!(fns.iter().any(|f| f.wrapper_body.contains("__rnx_consumed.handle = 0")),
            "missing consumed handle clearing: {fns:?}");
    }

    #[test]
    fn default_trait_impl_synthesizes_an_opaque_default_constructor() {
        let mut value = item("Options", Vec::new(), None);
        value.kind = RustItemKind::Struct;
        value.shape = Some(TypeShape::Struct {
            type_params: Vec::new(),
            fields: Vec::new(),
            all_public: false,
        });
        value.trait_impls = std::sync::Arc::new(BTreeSet::from([("Default".to_string(), "Options".to_string())]));
        let (fns, unsupported) = lower_items("probe", &[value], &[]);
        assert!(unsupported.is_empty(), "{unsupported:?}");
        assert!(fns.iter().any(|f| f.wrapper_body.contains("static fn default_(): Options")
            && f.bridge_code.contains("::default()")), "missing default constructor");
    }

    #[test]
    fn default_trait_impl_synthesizes_a_value_struct_default_constructor() {
        let mut descriptor = item("Descriptor", Vec::new(), None);
        descriptor.kind = RustItemKind::Struct;
        descriptor.path = vec!["probe".to_string(), "Descriptor".to_string()];
        descriptor.rust_def_path = vec!["probe".to_string(), "Descriptor".to_string()];
        descriptor.shape = Some(TypeShape::Struct {
            type_params: Vec::new(),
            fields: vec![("width".to_string(), RnxTy::I32)],
            all_public: true,
        });
        descriptor.trait_impls = std::sync::Arc::new(BTreeSet::from([
            ("Default".to_string(), "Descriptor".to_string()),
        ]));
        let (fns, unsupported) = lower_items("probe", &[descriptor], &[]);
        assert!(unsupported.is_empty(), "{unsupported:?}");
        assert!(fns.iter().any(|f| f.wrapper_body.contains("fn defaultDescriptor(): Descriptor")
            && f.bridge_code.contains("::default()")
            && f.wrapper_body.contains("ByteBuffer.allocate")), "missing value struct default constructor: {fns:?}");
    }

    #[test]
    fn deref_to_a_numeric_slice_exposes_a_view_and_eager_close() {
        let mut view = item("BufferView", Vec::new(), None);
        view.kind = RustItemKind::Struct;
        view.shape = Some(TypeShape::Struct {
            type_params: Vec::new(),
            fields: Vec::new(),
            all_public: false,
        });
        view.deref_targets.insert("[u8]".to_string());
        let (fns, unsupported) = lower_items("probe", &[view], &[]);
        assert!(unsupported.is_empty(), "{unsupported:?}");
        let slice = fns.iter().find(|f| f.rnx_name == "asSlice").expect("deref accessor");
        assert!(slice.wrapper_body.contains("fn asSlice(): UInt8View"), "{}", slice.wrapper_body);
        assert!(slice.wrapper_body.contains("if this.handle == 0"), "{}", slice.wrapper_body);
        assert!(slice.bridge_code.contains("rnx_bytes_alloc"), "{}", slice.bridge_code);
        assert!(fns.iter().any(|f| f.wrapper_body.contains("fn close(): Void")
            && f.wrapper_body.contains("this.handle = 0")), "missing eager close");
    }

    #[test]
    fn slice_argument_uses_one_buffer_handle_slot() {
        let items = vec![item("sum_bytes", vec![("data".into(), slice_of(RnxTy::U8))], Some(RnxTy::I32))];
        let (fns, unsupported) = lower_items("probe", &items, &[]);
        assert!(unsupported.is_empty());
        assert_eq!(fns.len(), 1);
        let f = &fns[0];
        assert!(f.bridge_code.contains("rnx_bytes_data(data_handle as *mut u8) as *const u8"));
        assert!(f.bridge_code.contains("rnx_bytes_len(data_handle as *mut u8)"));
        assert!(!f.bridge_code.contains("data_len"));
        assert!(f.import_line.contains("data_handle: Int"));
        assert!(f.wrapper_body.contains("fn sumBytes(data: UInt8View): Int"));
        assert!(f.wrapper_body.contains("let data_handle: Int = data.handle()"));
        assert_eq!(f.buffer_types, vec!["UInt8View"]);
    }

    #[test]
    fn vec_argument_copies_into_an_owned_rust_vec() {
        let items = vec![item("total", vec![("values".into(), RnxTy::Vec(Box::new(RnxTy::U32)))], Some(RnxTy::U32))];
        let (fns, unsupported) = lower_items("probe", &items, &[]);
        assert!(unsupported.is_empty());
        let f = &fns[0];
        assert!(f.bridge_code.contains("std::mem::size_of::<u32>()"));
        assert!(f.bridge_code.contains(".to_vec()"));
        assert!(f.wrapper_body.contains("fn total(values: UInt32View): Int"));
        assert_eq!(f.buffer_types, vec!["UInt32View"]);
    }

    #[test]
    fn nonzero_param_uses_checked_conversion_with_param_name() {
        let ty = RnxTy::Named {
            path: vec!["std".to_string(), "num".to_string(), "NonZeroU32".to_string()],
            args: Vec::new(),
        };
        let items = vec![item("bump", vec![("value".to_string(), ty)], Some(RnxTy::U32))];
        let (fns, unsupported) = lower_items("probe", &items, &[]);
        assert!(unsupported.is_empty(), "{unsupported:?}");
        let f = &fns[0];
        assert!(f.wrapper_body.contains("fn bump(value: Int): Int"), "{}", f.wrapper_body);
        assert!(f.bridge_code.contains("match std::num::NonZeroU32::new(raw)"), "{}", f.bridge_code);
        assert!(f.bridge_code.contains("parameter `value` must be non-zero for NonZeroU32"), "{}", f.bridge_code);
        assert!(f.bridge_code.contains("rnx_panic"), "{}", f.bridge_code);
        assert!(!f.bridge_code.contains("unwrap_or"), "{}", f.bridge_code);
    }

    #[test]
    fn vec_result_returns_a_typed_view() {
        let items = vec![item("make_values", Vec::new(), Some(RnxTy::Vec(Box::new(RnxTy::F64))))];
        let (fns, unsupported) = lower_items("probe", &items, &[]);
        assert!(unsupported.is_empty());
        let f = &fns[0];
        assert!(f.bridge_code.contains("rnx_bytes_alloc(byte_len as i64)"));
        assert!(f.bridge_code.contains("std::ptr::copy_nonoverlapping"));
        assert!(f.bridge_code.contains("std::mem::size_of::<f64>()"));
        assert!(f.import_line.contains("rnx_probe_make_values"), "{}", f.import_line);
        assert!(f.import_line.contains(": Int"), "{}", f.import_line);
        assert!(f.wrapper_body.contains("fn makeValues(): Float64View"));
        assert!(f.wrapper_body.contains("return Float64View.fromHandle(result)"));
        assert_eq!(f.buffer_types, vec!["Float64View"]);
    }

    #[test]
    fn scalar_option_and_bool_paths_are_unchanged() {
        let items = vec![
            item("scale", vec![("value".into(), RnxTy::F64), ("by".into(), RnxTy::I32)], Some(RnxTy::F64)),
            item("unwrap_or", vec![("value".into(), RnxTy::Option(Box::new(RnxTy::I32))), ("fallback".into(), RnxTy::I32)], Some(RnxTy::I32)),
            item("is_even", vec![("value".into(), RnxTy::I32)], Some(RnxTy::Bool)),
        ];
        let (fns, unsupported) = lower_items("probe", &items, &[]);
        assert!(unsupported.is_empty());
        assert!(fns.iter().any(|f| f.wrapper_body.contains("export fn scale(value: Float, by: Int): Float")));
        assert!(fns.iter().any(|f| f.wrapper_body.contains("export fn unwrapOr(value: Int?, fallback: Int): Int")));
        assert!(fns.iter().any(|f| f.wrapper_body.contains("export fn isEven(value: Int): Bool")));
        assert!(fns.iter().all(|f| f.buffer_types.is_empty()));
    }

    fn named(name: &str) -> RnxTy {
        RnxTy::Named { path: vec![name.to_string()], args: Vec::new() }
    }

    #[test]
    fn external_named_type_becomes_an_opaque_handle() {
        let size = RnxTy::Named {
            path: vec!["dpi".to_string(), "PhysicalSize".to_string()],
            args: vec![RnxTy::U32],
        };
        let call = item("size", Vec::new(), Some(size));
        let lowered = lower_module("winit", &[call], &[], &[]);
        assert!(lowered.unsupported.is_empty(), "keys={:?} {:?}", lowered.opaques.keys().collect::<Vec<_>>(), lowered.unsupported);
        let opaque = lowered
            .opaques
            .values()
            .find(|info| info.rust_path == "dpi::PhysicalSize<u32>")
            .expect("external named type is an opaque handle");
        assert_eq!(opaque.destroy_symbol, "rnx_dpi_PhysicalSize_destroy");
        assert!(lowered.fns.iter().any(|f| f.symbol == opaque.destroy_symbol));
    }

    #[test]
    fn external_type_in_private_module_is_not_registered() {
        let affine = RnxTy::Named {
            path: vec!["kurbo".to_string(), "affine".to_string(), "Affine".to_string()],
            args: Vec::new(),
        };
        let call = item("transform", vec![("value".to_string(), affine)], None);
        let lowered = lower_module("probe", &[call], &[], &[]);
        assert!(lowered.opaques.is_empty(), "keys={:?}", lowered.opaques.keys().collect::<Vec<_>>());
        assert!(lowered.unsupported.iter().any(|entry| entry.name == "transform"));
    }

    #[test]
    fn std_error_field_lowers_to_a_qualified_opaque_handle() {
        let mut report = item("Report", Vec::new(), None);
        report.kind = RustItemKind::Struct;
        report.path = vec!["Report".to_string()];
        report.shape = Some(TypeShape::Struct {
            type_params: Vec::new(),
            fields: vec![("source".to_string(), RnxTy::Named {
                path: vec!["std".to_string(), "io".to_string(), "Error".to_string()],
                args: Vec::new(),
            })],
            all_public: true,
        });
        let lowered = lower_module("probe", &[report.clone()], &[], &[]);
        assert!(lowered.unsupported.is_empty(), "{:?}", lowered.unsupported);
        let opaque = lowered.opaques.values()
            .find(|info| info.rust_path == "std::io::Error")
            .expect("public std path registers an opaque");
        assert_eq!(opaque.destroy_symbol, "rnx_std_io_Error_destroy");
        assert!(lowered.fns.iter().any(|f| f.symbol == opaque.destroy_symbol));
        let (structs, unsupported) = collect_structs("probe", &[report], &[], &BTreeMap::new());
        assert!(unsupported.is_empty(), "{unsupported:?}");
        match &structs["Report"].fields[0].kind {
            StructFieldKind::Opaque { rust_path } => assert_eq!(rust_path, "std::io::Error"),
            other => panic!("expected an opaque field, got {other:?}"),
        }
    }

    #[test]
    fn value_struct_field_wins_over_facade_suffixed_opaque() {
        let mut axis = item("AxisStaticPosition", Vec::new(), None);
        axis.kind = RustItemKind::Struct;
        axis.path = vec!["AxisStaticPosition".to_string()];
        axis.shape = Some(TypeShape::Struct {
            type_params: Vec::new(),
            fields: vec![("area".to_string(), RnxTy::F64)],
            all_public: true,
        });
        let mut point = item("PointAxisStaticPosition", Vec::new(), None);
        point.kind = RustItemKind::Struct;
        point.path = vec!["PointAxisStaticPosition".to_string()];
        point.shape = Some(TypeShape::Struct {
            type_params: Vec::new(),
            fields: vec![("x".to_string(), named("AxisStaticPosition"))],
            all_public: true,
        });
        let opaques = BTreeMap::from([(
            "AxisStaticPosition".to_string(),
            OpaqueInfo {
                rnx_name: "AxisStaticPositionAxisStaticPosition".to_string(),
                rust_path: "crate::probe::AxisStaticPosition".to_string(),
                module_path: vec!["probe".to_string()],
                destroy_symbol: String::new(),
                destroy_alias: String::new(),
                doc: String::new(),
                has_default_ctor: false,
                facade_name: "AxisStaticPosition".to_string(),
                facade_suffix_override: None,
                variant_index: 0,
                generic_types: Vec::new(),
                type_params: Vec::new(),
                from_config: false,
            },
        )]);
        let (structs, unsupported) = collect_structs_with_opaques(
            "probe", &[axis, point], &[], &BTreeMap::new(), &opaques,
        );
        assert!(unsupported.is_empty(), "{unsupported:?}");
        let field = &structs["PointAxisStaticPosition"].fields[0];
        assert_eq!(field.rnx_type, "AxisStaticPosition", "{field:?}");
        assert!(matches!(field.kind, StructFieldKind::Struct { .. }), "{field:?}");
    }

    #[test]
    fn prefix_similar_opaque_field_stays_a_handle() {
        let mut candidate = item("OofCandidate", Vec::new(), None);
        candidate.kind = RustItemKind::Struct;
        candidate.path = vec!["OofCandidate".to_string()];
        candidate.shape = Some(TypeShape::Struct {
            type_params: Vec::new(),
            fields: vec![("node".to_string(), RnxTy::I64)],
            all_public: true,
        });
        let mut layout = item("LayoutOutput", Vec::new(), None);
        layout.kind = RustItemKind::Struct;
        layout.path = vec!["LayoutOutput".to_string()];
        layout.shape = Some(TypeShape::Struct {
            type_params: Vec::new(),
            fields: vec![("oof_candidates".to_string(), named("OofCandidates"))],
            all_public: true,
        });
        let opaques = BTreeMap::from([(
            "OofCandidates".to_string(),
            OpaqueInfo {
                rnx_name: "OofCandidates".to_string(),
                rust_path: "crate::probe::OofCandidates".to_string(),
                module_path: vec!["probe".to_string()],
                destroy_symbol: String::new(),
                destroy_alias: String::new(),
                doc: String::new(),
                has_default_ctor: false,
                facade_name: "OofCandidates".to_string(),
                facade_suffix_override: None,
                variant_index: 0,
                generic_types: Vec::new(),
                type_params: Vec::new(),
                from_config: false,
            },
        )]);
        let (structs, unsupported) = collect_structs_with_opaques(
            "probe", &[candidate, layout], &[], &BTreeMap::new(), &opaques,
        );
        assert!(unsupported.is_empty(), "{unsupported:?}");
        let field = &structs["LayoutOutput"].fields[0];
        assert_eq!(field.rnx_type, "OofCandidates", "{field:?}");
        assert!(matches!(field.kind, StructFieldKind::Opaque { .. }), "{field:?}");
    }

    #[test]
    fn option_opaque_param_uses_nullable_handle_slots() {
        let mut icon = item("Icon", Vec::new(), None);
        icon.kind = RustItemKind::Struct;
        icon.path = vec!["Icon".to_string()];
        icon.shape = Some(TypeShape::Struct {
            type_params: Vec::new(),
            fields: Vec::new(),
            all_public: false,
        });
        let call = item(
            "set_window_icon",
            vec![("icon".to_string(), RnxTy::Option(Box::new(named("Icon"))))],
            None,
        );
        let lowered = lower_module("probe", &[icon, call], &[], &[]);
        assert!(lowered.unsupported.is_empty(), "{:?}", lowered.unsupported);
        let f = lowered.fns.iter().find(|f| f.rnx_name == "setWindowIcon").expect("option param lowers");
        assert!(f.wrapper_body.contains("fn setWindowIcon(icon: Icon?)"), "{}", f.wrapper_body);
        assert!(f.wrapper_body.contains("let icon_tag: Int = 0"), "{}", f.wrapper_body);
        assert!(f.wrapper_body.contains("if icon != null { icon_tag = 1 }"), "{}", f.wrapper_body);
        assert!(f.wrapper_body.contains("let icon_handle: Int = 0"), "{}", f.wrapper_body);
        assert!(f.wrapper_body.contains("if icon != null { icon_handle = icon.handle }"), "{}", f.wrapper_body);
        assert!(f.bridge_code.contains(
            "if icon_tag == 0 { None } else { Some(std::ptr::read((icon_handle as usize) as *const crate::probe::Icon)) }"
        ), "{}", f.bridge_code);
        assert!(f.import_line.contains("icon_tag: Int"), "{}", f.import_line);
        assert!(f.import_line.contains("icon_handle: Int"), "{}", f.import_line);
    }

    #[test]
    fn option_enum_payload_uses_tagged_slots() {
        let mut theme = item("Theme", Vec::new(), None);
        theme.kind = RustItemKind::Enum;
        theme.path = vec!["Theme".to_string()];
        theme.shape = Some(TypeShape::Enum {
            type_params: Vec::new(),
            variants: vec![("Dark".to_string(), Vec::new()), ("Light".to_string(), Vec::new())],
            field_names: BTreeMap::new(),
        });
        let mut choice = item("Choice", Vec::new(), None);
        choice.kind = RustItemKind::Enum;
        choice.path = vec!["Choice".to_string()];
        choice.shape = Some(TypeShape::Enum {
            type_params: Vec::new(),
            variants: vec![("Picked".to_string(), vec![RnxTy::Option(Box::new(named("Theme")))])],
            field_names: BTreeMap::new(),
        });
        let items = vec![theme, choice];
        let enums = collect_enums("probe", &items);
        let option = RnxTy::Option(Box::new(named("Theme")));
        let info = tagged_info(&option, &enums, &BTreeMap::new(), &BTreeMap::new(), &BTreeSet::new(), 0)
            .expect("Option gets tagged info");
        assert_eq!(info.rnx_name, "Option");
        assert_eq!(info.rust_path, "std::option::Option");
        assert_eq!(info.variants.iter().map(|(variant, _)| variant.as_str()).collect::<Vec<_>>(), vec!["None", "Some"]);
        let layout = payload_layout(&option, &enums, &BTreeMap::new(), &BTreeMap::new(), &BTreeSet::new(), 0)
            .expect("Option payload lowers");
        assert!(matches!(layout.kind, PayloadKind::Tagged { .. }));
        assert_eq!(layout.rnx_type, "Theme?");
        let declarations = type_declarations(&BTreeMap::new(), &enums, &BTreeMap::new());
        assert!(declarations.contains("Picked(Theme?)"), "{declarations}");
    }

    #[test]
    fn external_field_type_lowers_to_an_opaque_handle() {
        let mut range = item("Range", Vec::new(), None);
        range.kind = RustItemKind::Struct;
        range.path = vec!["Range".to_string()];
        range.shape = Some(TypeShape::Struct {
            type_params: Vec::new(),
            fields: vec![
                ("start".to_string(), RnxTy::Named {
                    path: vec!["smol_str".to_string(), "SmolStr".to_string()],
                    args: Vec::new(),
                }),
                ("pos".to_string(), RnxTy::Named {
                    path: vec!["dpi".to_string(), "PhysicalPosition".to_string()],
                    args: vec![RnxTy::F64],
                }),
            ],
            all_public: true,
        });
        let lowered = lower_module("probe", &[range.clone()], &[], &[]);
        assert!(lowered.unsupported.is_empty(), "{:?}", lowered.unsupported);
        assert!(lowered.opaques.values().any(|info| info.rust_path == "smol_str::SmolStr"));
        let (structs, unsupported) = collect_structs("probe", &[range], &[], &BTreeMap::new());
        assert!(unsupported.is_empty(), "{unsupported:?}");
        let fields = &structs["Range"].fields;
        match &fields[0].kind {
            StructFieldKind::Opaque { rust_path } => assert_eq!(rust_path, "smol_str::SmolStr"),
            other => panic!("expected an opaque field, got {other:?}"),
        }
        match &fields[1].kind {
            StructFieldKind::Opaque { rust_path } => assert_eq!(rust_path, "dpi::PhysicalPosition<f64>"),
            other => panic!("expected an opaque field, got {other:?}"),
        }
    }

    #[test]
    fn borrowed_value_struct_param_lowers_to_a_reference() {
        let mut flags = item("Flags", Vec::new(), None);
        flags.kind = RustItemKind::Struct;
        flags.path = vec!["Flags".to_string()];
        flags.shape = Some(TypeShape::Struct {
            type_params: Vec::new(),
            fields: vec![("ctrl".to_string(), RnxTy::Bool)],
            all_public: true,
        });
        let borrow = item(
            "control_key",
            vec![("this".to_string(), RnxTy::Ref { mutable: false, inner: Box::new(named("Flags")) })],
            Some(RnxTy::Bool),
        );
        let lowered = lower_module("probe", &[flags, borrow], &[], &[]);
        assert!(lowered.unsupported.is_empty(), "{:?}", lowered.unsupported);
        let function = lowered
            .fns
            .iter()
            .find(|f| f.rnx_name == "controlKey")
            .expect("borrowed value struct parameter lowers");
        assert!(function.bridge_code.contains("&(crate::probe::Flags { ctrl:"), "{}", function.bridge_code);
        assert!(function.wrapper_body.contains("this_: Flags"), "{}", function.wrapper_body);
    }

    #[test]
    fn main_class_gets_a_concrete_owner_constructor() {
        let mut constructor = item("new", Vec::new(), Some(named("Self")));
        constructor.kind = RustItemKind::Method;
        constructor.owner = Some("Builder".to_string());
        constructor.path = vec!["probe".to_string(), "Builder".to_string()];
        constructor.owner_args = vec!["()".to_string()];
        let lowered = lower_module_with_promise_main(
            "probe",
            &[constructor],
            &[],
            &[],
            false,
            false,
            Some("Builder"),
        );
        assert!(lowered.unsupported.is_empty(), "{:?}", lowered.unsupported);
        let info = lowered.opaques.get("BuilderUnit").expect("main class was synthesized");
        assert_eq!(info.rust_path, "crate::probe::Builder<()>");
        let create = lowered.fns.iter().find(|f| f.rnx_name == "create").expect("constructor generated");
        assert!(create.bridge_code.contains("crate::probe::Builder::<()>::new()"), "{}", create.bridge_code);
    }

    #[test]
    fn bitflags_iterator_gets_a_specialized_class_and_qualified_path() {
        let mut flags = item("Flags", Vec::new(), None);
        flags.kind = RustItemKind::Struct;
        flags.path = vec!["probe".to_string(), "Flags".to_string()];
        flags.shape = Some(TypeShape::Struct {
            type_params: Vec::new(),
            fields: Vec::new(),
            all_public: false,
        });
        let iter = item(
            "iter_flags",
            Vec::new(),
            Some(RnxTy::Named {
                path: vec!["bitflags".to_string(), "iter".to_string(), "Iter".to_string()],
                args: vec![named("Flags")],
            }),
        );
        let lowered = lower_module("probe", &[flags, iter], &[], &[]);
        assert!(lowered.unsupported.is_empty(), "{:?}", lowered.unsupported);
        let info = lowered.opaques.get("IterFlags").expect("specialized iterator class");
        assert_eq!(info.rust_path, "bitflags::iter::Iter<crate::probe::Flags>");
        assert_eq!(facade_suffix(info).as_deref(), Some("Flags"));
        let function = lowered.fns.iter().find(|f| f.rnx_name == "iterFlags").expect("iter function");
        assert!(function.wrapper_body.contains("return IterFlags.wrap(result)"), "{}", function.wrapper_body);
    }

    #[test]
    fn enum_sharing_a_struct_name_gets_a_qualified_wrapper_name() {
        let mut size_struct = item("Size", Vec::new(), None);
        size_struct.kind = RustItemKind::Struct;
        size_struct.path = vec!["kurbo".to_string(), "Size".to_string()];
        size_struct.shape = Some(TypeShape::Struct {
            type_params: Vec::new(),
            fields: Vec::new(),
            all_public: true,
        });
        size_struct.reachable = false;
        let mut size_enum = item("Size", Vec::new(), None);
        size_enum.kind = RustItemKind::Enum;
        size_enum.path = vec!["dpi".to_string(), "Size".to_string()];
        size_enum.shape = Some(TypeShape::Enum {
            type_params: Vec::new(),
            variants: vec![("Physical".to_string(), Vec::new())],
            field_names: BTreeMap::new(),
        });
        size_enum.reachable = true;
        let enums = collect_enums("probe", &[size_struct, size_enum]);
        let info = enums.values()
            .find(|info| info.variants.iter().any(|(name, _)| name == "Physical"))
            .expect("enum was lowered");
        assert_ne!(info.rnx_name, "Size", "enum must not collide with the struct of the same name");
    }

    #[test]
    fn workspace_struct_name_qualifies_an_enum_with_the_same_name() {
        let mut size_enum = item("Size", Vec::new(), None);
        size_enum.kind = RustItemKind::Enum;
        size_enum.path = vec!["dpi".to_string(), "Size".to_string()];
        size_enum.shape = Some(TypeShape::Enum {
            type_params: Vec::new(),
            variants: vec![("Physical".to_string(), Vec::new())],
            field_names: BTreeMap::new(),
        });
        size_enum.reachable = true;
        let extra = BTreeSet::from(["Size".to_string()]);
        let enums = collect_enums_with_struct_names("winit", &[size_enum], &extra);
        let info = enums.values()
            .find(|info| info.variants.iter().any(|(name, _)| name == "Physical"))
            .expect("enum was lowered");
        assert_ne!(info.rnx_name, "Size", "workspace struct must not collide with the enum");
    }

    #[test]
    fn string_struct_field_lowers_to_one_buffer_slot() {
        let mut error = item("XError", Vec::new(), None);
        error.kind = RustItemKind::Struct;
        error.path = vec!["XError".to_string()];
        error.shape = Some(TypeShape::Struct {
            type_params: Vec::new(),
            fields: vec![("description".to_string(), named("String"))],
            all_public: true,
        });
        let (structs, unsupported) = collect_structs("probe", &[error], &[], &BTreeMap::new());
        assert!(unsupported.is_empty(), "{unsupported:?}");
        assert_eq!(structs["XError"].fields[0].rnx_type, "String");
        assert!(matches!(structs["XError"].fields[0].kind, StructFieldKind::String));
    }

    #[test]
    fn string_struct_field_round_trips_across_the_bridge() {
        let mut error = item("XError", Vec::new(), None);
        error.kind = RustItemKind::Struct;
        error.path = vec!["XError".to_string()];
        error.shape = Some(TypeShape::Struct {
            type_params: Vec::new(),
            fields: vec![("description".to_string(), named("String"))],
            all_public: true,
        });
        let consume = item("consume", vec![("error".to_string(), named("XError"))], None);
        let produce = item("produce", Vec::new(), Some(named("XError")));
        let lowered = lower_module("probe", &[error, consume, produce], &[], &[]);
        assert!(lowered.unsupported.is_empty(), "{:?}", lowered.unsupported);
        let input = lowered.fns.iter().find(|f| f.rnx_name == "consume").expect("consume lowers");
        assert!(input.wrapper_body.contains("ByteBuffer.fromString(error.description)"), "{}", input.wrapper_body);
        assert!(input.bridge_code.contains("rnx_bytes_data"), "{}", input.bridge_code);
        let output = lowered.fns.iter().find(|f| f.rnx_name == "produce").expect("produce lowers");
        assert!(output.wrapper_body.contains("readString"), "{}", output.wrapper_body);
    }

    #[test]
    fn struct_field_keeps_generic_arguments_on_opaque_handle() {
        let mut position = item("PhysicalPosition", Vec::new(), None);
        position.kind = RustItemKind::Struct;
        position.path = vec!["PhysicalPosition".to_string()];
        position.shape = Some(TypeShape::Struct {
            type_params: vec!["T".to_string()],
            fields: Vec::new(),
            all_public: false,
        });
        let mut touch = item("Touch", Vec::new(), None);
        touch.kind = RustItemKind::Struct;
        touch.path = vec!["Touch".to_string()];
        touch.shape = Some(TypeShape::Struct {
            type_params: Vec::new(),
            fields: vec![(
                "location".to_string(),
                RnxTy::Named {
                    path: vec!["dpi".to_string(), "PhysicalPosition".to_string()],
                    args: vec![RnxTy::F64],
                },
            )],
            all_public: true,
        });
        let (structs, unsupported) = collect_structs("probe", &[position, touch], &[], &BTreeMap::new());
        assert!(unsupported.is_empty(), "{unsupported:?}");
        match &structs["Touch"].fields[0].kind {
            StructFieldKind::Opaque { rust_path } => assert_eq!(rust_path, "dpi::PhysicalPosition<f64>"),
            other => panic!("expected an opaque field, got {other:?}"),
        }
    }

    #[test]
    fn enum_owner_methods_lower_as_value_functions() {
        let mut state = item("ElementState", Vec::new(), None);
        state.kind = RustItemKind::Enum;
        state.path = vec!["ElementState".to_string()];
        state.shape = Some(TypeShape::Enum {
            type_params: Vec::new(),
            variants: vec![
                ("Pressed".to_string(), Vec::new()),
                ("Released".to_string(), Vec::new()),
            ],
            field_names: BTreeMap::new(),
        });
        let mut method = item(
            "is_pressed",
            vec![("self".to_string(), RnxTy::Ref { mutable: false, inner: Box::new(named("Self")) })],
            Some(RnxTy::Bool),
        );
        method.kind = RustItemKind::Method;
        method.owner = Some("ElementState".to_string());
        method.path = vec!["ElementState".to_string()];
        let lowered = lower_module("probe", &[state, method], &[], &[]);
        assert!(lowered.unsupported.is_empty(), "{:?}", lowered.unsupported);
        let function = lowered
            .fns
            .iter()
            .find(|f| f.rnx_name == "isPressed")
            .expect("method on a value enum lowers");
        assert!(function.wrapper_body.contains("this_: ElementState"), "{}", function.wrapper_body);
    }

    #[test]
    fn method_type_param_uses_bound_argument_as_monomorph() {
        let mut method = item("set_outer_position", vec![("value".to_string(), named("P"))], None);
        method.kind = RustItemKind::Method;
        method.owner = Some("Window".to_string());
        method.path = vec!["Window".to_string()];
        method.fn_type_params = vec!["P".to_string()];
        method.is_generic = true;
        method.impl_trait = Some("probe::PositionExt".to_string());
        method.trait_bound_args.insert(("P".to_string(), "PositionExt".to_string()), vec![named("String")]);
        let lowered = lower_module(
            "probe",
            &[method],
            &[],
            &[vec!["String".to_string()], vec!["smol_str::SmolStr".to_string()]],
        );
        assert!(lowered.unsupported.is_empty(), "{:?}", lowered.unsupported);
        let function = lowered
            .fns
            .iter()
            .find(|f| f.rnx_name == "setOuterPosition")
            .expect("bound argument instantiates the method");
        assert!(function.bridge_code.contains("::<String>"), "{}", function.bridge_code);
        assert!(function.bridge_code.contains("probe::PositionExt"), "{}", function.bridge_code);
    }

    fn taffy_line_zero() -> RustItem {
        let mut zero = item("zero", Vec::new(), Some(named("T")));
        zero.kind = RustItemKind::Method;
        zero.owner = Some("Line".to_string());
        zero.path = vec!["Line".to_string()];
        zero.type_params = vec!["T".to_string()];
        zero.is_generic = true;
        zero.impl_bounds = vec![("T".to_string(), vec!["TaffyZero".to_string()])];
        zero.trait_impls = std::sync::Arc::new(std::collections::BTreeSet::from([
            ("TaffyZero".to_string(), "f32".to_string()),
        ]));
        zero
    }

    #[test]
    fn item_scoped_impl_bound_selects_its_own_implementor() {
        let mut unrelated = item("get", Vec::new(), Some(named("U")));
        unrelated.kind = RustItemKind::Method;
        unrelated.owner = Some("Box".to_string());
        unrelated.path = vec!["Box".to_string()];
        unrelated.type_params = vec!["U".to_string()];
        unrelated.is_generic = true;
        let lowered = lower_module(
            "taffy",
            &[taffy_line_zero(), unrelated],
            &[],
            &[vec!["String".to_string()]],
        );
        assert!(lowered.unsupported.is_empty(), "{:?}", lowered.unsupported);
        let zero = lowered.fns.iter().find(|f| f.rnx_name == "zero").expect("zero bridge");
        assert!(zero.bridge_code.contains("Line::<f32>::zero"), "{}", zero.bridge_code);
        let get = lowered.fns.iter().find(|f| f.rnx_name == "get").expect("get bridge");
        assert!(get.bridge_code.contains("Box::<String>::get"), "{}", get.bridge_code);
    }

    #[test]
    fn multiple_impl_bound_implementors_keep_module_monomorph() {
        let mut zero = taffy_line_zero();
        zero.trait_impls = std::sync::Arc::new(std::collections::BTreeSet::from([
            ("TaffyZero".to_string(), "f32".to_string()),
            ("TaffyZero".to_string(), "f64".to_string()),
        ]));
        let lowered = lower_module("taffy", &[zero], &[], &[vec!["String".to_string()]]);
        assert!(!lowered.fns.iter().any(|f| f.rnx_name == "zero"));
        assert!(lowered.unsupported.iter().any(|entry| {
            entry.name == "zero" && entry.reason.contains("impl bounds not satisfied by monomorph String")
        }), "{:?}", lowered.unsupported);
    }

    #[test]
    fn concrete_owner_mismatch_keeps_module_monomorph() {
        let mut zero = taffy_line_zero();
        zero.owner_args = vec!["Rect".to_string()];
        let lowered = lower_module("taffy", &[zero], &[], &[vec!["String".to_string()]]);
        assert!(!lowered.fns.iter().any(|f| f.rnx_name == "zero"));
        assert!(lowered.unsupported.iter().any(|entry| {
            entry.name == "zero" && entry.reason.contains("impl bounds not satisfied by monomorph String")
        }), "{:?}", lowered.unsupported);
    }

    #[test]
    fn explicit_external_opaque_path_lowers_a_named_param() {
        let use_it = item("take_rect", vec![("rect".into(), named("Rect"))], Some(RnxTy::I64));
        let externals = BTreeMap::from([("Rect".to_string(), "crate::probe::Rect".to_string())]);
        let lowered = lower_module_with_externals(
            "probe", &[use_it], &[], &[], false, false, None, &externals, &BTreeMap::new(),
        );
        assert!(lowered.unsupported.is_empty(), "{:?}", lowered.unsupported);
        assert_eq!(lowered.opaques["Rect"].rust_path, "crate::probe::Rect");
        let f = lowered.fns.first().expect("external opaque param lowered");
        assert!(f.bridge_code.contains("crate::probe::Rect"), "{}", f.bridge_code);
    }

    #[test]
    fn external_opaque_param_pointee_is_inferred() {
        let opaque = OpaqueInfo {
            rnx_name: "Instance".to_string(),
            rust_path: "crate::wgpu::Instance".to_string(),
            module_path: vec!["wgpu".to_string()],
            destroy_symbol: "rnx_wgpu_Instance_destroy".to_string(),
            destroy_alias: String::new(),
            doc: String::new(),
            has_default_ctor: false,
            facade_name: String::new(),
            facade_suffix_override: None,
            variant_index: 0,
            generic_types: Vec::new(),
            type_params: Vec::new(),
            from_config: false,
        };
        let external = vec!["wgpu_core".to_string(), "instance".to_string(), "Instance".to_string()];
        let local = vec!["Instance".to_string()];
        let enums: BTreeMap<String, EnumInfo> = BTreeMap::new();
        let structs: BTreeMap<String, StructInfo> = BTreeMap::new();
        let opaques: BTreeMap<String, OpaqueInfo> = BTreeMap::new();
        assert_eq!(
            opaque_pointee(&external, &opaque, &[], &enums, &structs, &opaques),
            "crate::wgpu::Instance"
        );
        assert_eq!(
            opaque_pointee(&local, &opaque, &[], &enums, &structs, &opaques),
            "crate::wgpu::Instance"
        );
        let mut configured = opaque.clone();
        configured.from_config = true;
        assert_eq!(
            opaque_pointee(&external, &configured, &[], &enums, &structs, &opaques),
            "crate::wgpu::Instance"
        );
    }

    #[test]
    fn opaque_constructor_generates_static_wrapper_and_boxing_export() {
        let externals = BTreeMap::from([("Rect".to_string(), "crate::vello_cpu::Rect".to_string())]);
        let constructors: crate::project::OpaqueConstructors = BTreeMap::from([(
            "Rect".to_string(),
            BTreeMap::from([(
                "new".to_string(),
                "fn(x0: f64, y0: f64, x1: f64, y1: f64) -> Self".to_string(),
            )]),
        )]);
        let lowered = lower_module_with_externals(
            "vello_cpu", &[], &[], &[], false, false, None, &externals, &constructors,
        );
        assert!(lowered.unsupported.is_empty(), "{:?}", lowered.unsupported);
        let ctor = lowered
            .fns
            .iter()
            .find(|f| f.symbol == "rnx_vello_cpu_Rect_new")
            .expect("constructor export lowered");
        assert_eq!(ctor.rnx_name, "new");
        assert!(
            ctor.bridge_code.contains(
                "pub unsafe extern \"C\" fn rnx_vello_cpu_Rect_new(x0: f64, y0: f64, x1: f64, y1: f64) -> i64"
            ),
            "{}", ctor.bridge_code
        );
        assert!(
            ctor.bridge_code.contains("let value = crate::vello_cpu::Rect::new(x0, y0, x1, y1)"),
            "{}", ctor.bridge_code
        );
        assert!(
            ctor.bridge_code.contains("Box::into_raw(Box::new(value)) as i64"),
            "{}", ctor.bridge_code
        );
        assert!(
            ctor.wrapper_body.contains("fn create(x0: Float, y0: Float, x1: Float, y1: Float): Rect"),
            "{}", ctor.wrapper_body
        );
        assert!(
            ctor.wrapper_body.contains("return Rect.wrap(result)"),
            "{}", ctor.wrapper_body
        );
        let classes = class_declarations(&lowered.opaques, &lowered.fns, &lowered.enums, &lowered.structs);
        assert!(
            classes.contains("static fn create(x0: Float, y0: Float, x1: Float, y1: Float): Rect"),
            "{classes}"
        );
    }

    #[test]
    fn opaque_constructor_names_are_snake_cased() {
        assert_eq!(snake_ident("fromRgba8"), "from_rgba8");
    }

    #[test]
    fn constructor_signature_rejects_unsupported_scalar() {
        let error = parse_constructor_signature("fn(value: i32) -> Self").unwrap_err();
        assert!(
            error.contains("unsupported parameter type `i32`")
                && error.contains("expected f64"),
            "{error}"
        );
        let error = parse_constructor_signature("fn() -> Rect").unwrap_err();
        assert!(error.contains("must return `Self`"), "{error}");
    }

    #[test]
    fn constructor_signature_accepts_u16_mut_bytes_and_optional_self() {
        let signature = parse_constructor_signature(
            "fn(width: u16, height: u16, buf: &mut [u8]) -> Option<Self>",
        )
        .expect("signature accepted");
        assert_eq!(signature.result, ConstructorResult::Optional);
        assert_eq!(signature.params.len(), 3);
        assert_eq!(signature.params[0].rust_type, "u16");
        assert_eq!(signature.params[0].rnx_type, "Int");
        assert_eq!(signature.params[2].rnx_type, "UInt8View");
        assert_eq!(signature.params[2].kind, ConstructorParamKind::MutBytes);
    }

    #[test]
    fn constructor_signature_rejects_immutable_bytes_and_optional_other() {
        let error = parse_constructor_signature("fn(buf: &[u8]) -> Self").unwrap_err();
        assert!(error.contains("immutable byte slices"), "{error}");
        let error = parse_constructor_signature("fn(x: f64) -> Option<Rect>").unwrap_err();
        assert!(error.contains("must return `Self`"), "{error}");
    }

    #[test]
    fn constructor_signature_accepts_strings_opaques_and_result_self() {
        let signature = parse_constructor_signature("fn(path: String, inner: File) -> Result<Self>")
            .expect("constructor accepted");
        assert_eq!(signature.result, ConstructorResult::Result);
        assert_eq!(signature.params[0].kind, ConstructorParamKind::String);
        assert_eq!(signature.params[0].rnx_type, "String");
        assert_eq!(signature.params[1].kind, ConstructorParamKind::Opaque);
        assert_eq!(signature.params[1].rnx_type, "File");
        let signature = parse_constructor_signature("fn(path: str) -> Self").expect("str accepted");
        assert_eq!(signature.params[0].rust_type, "str");
        assert_eq!(signature.params[0].kind, ConstructorParamKind::String);
    }

    #[test]
    fn constructor_signature_accepts_u8_scalars() {
        let signature = parse_constructor_signature("fn(r: u8, g: u8, b: u8, a: u8) -> Self")
            .expect("u8 constructor accepted");
        assert_eq!(signature.params.len(), 4);
        assert!(signature.params.iter().all(|param| param.rust_type == "u8" && param.rnx_type == "Int"));
    }

    #[test]
    fn constructor_signature_accepts_boxed_trait_object() {
        let signature = parse_constructor_signature(
            "fn(display: ProbeHandle as Box<dyn crate::probe::HasDisplay>) -> Self",
        )
        .expect("boxed trait object accepted");
        assert_eq!(signature.params.len(), 1);
        assert_eq!(signature.params[0].kind, ConstructorParamKind::BoxedTraitObject);
        assert_eq!(signature.params[0].rust_type, "ProbeHandle");
        assert_eq!(
            signature.params[0].trait_path.as_deref(),
            Some("crate::probe::HasDisplay")
        );
    }

    #[test]
    fn constructor_signature_accepts_boxed_trait_object_with_autos() {
        let signature = parse_constructor_signature(
            "fn(display: ProbeHandle as Box<dyn crate::probe::HasDisplay + Send + Sync + 'static>) -> Self",
        )
        .expect("boxed trait object with autos accepted");
        assert_eq!(
            signature.params[0].trait_path.as_deref(),
            Some("crate::probe::HasDisplay + Send + Sync + 'static")
        );
        let rejected = parse_constructor_signature(
            "fn(display: ProbeHandle as Box<dyn crate::probe::HasDisplay + crate::probe::Other>) -> Self",
        );
        assert!(matches!(&rejected, Err(reason) if reason.contains("E0225")), "{rejected:?}");
    }

    #[test]
    fn u64_constructor_parameter_casts_to_u64() {
        let signature = parse_constructor_signature("fn(id: u64) -> Self").expect("u64 constructor accepted");
        assert_eq!(signature.params[0].rust_type, "u64");
        let externals = BTreeMap::from([("NodeId".to_string(), "crate::accesskit::NodeId".to_string())]);
        let opaques = BTreeMap::from([("NodeId".to_string(), opaque_info("NodeId", "NodeId", 0))]);
        let constructors = BTreeMap::from([(
            "NodeId".to_string(),
            BTreeMap::from([("from".to_string(), "fn(id: u64) -> Self".to_string())]),
        )]);
        let (fns, unsupported) = opaque_constructor_fns("accesskit", &externals, &constructors, &opaques);
        assert!(unsupported.is_empty(), "{unsupported:?}");
        assert!(fns.iter().any(|f| f.bridge_code.contains("crate::accesskit::NodeId::from(id as u64)")), "{}", fns.first().map(|f| f.bridge_code.as_str()).unwrap_or(""));
    }

    #[test]
    fn constructor_template_supports_const_expression() {
        let externals = BTreeMap::from([("TreeId".to_string(), "crate::accesskit::TreeId".to_string())]);
        let opaques = BTreeMap::from([("TreeId".to_string(), opaque_info("TreeId", "TreeId", 0))]);
        let constructors = BTreeMap::from([(
            "TreeId".to_string(),
            BTreeMap::from([("root".to_string(), "fn() -> Self = ::accesskit::TreeId::ROOT".to_string())]),
        )]);
        let (fns, unsupported) = opaque_constructor_fns("accesskit", &externals, &constructors, &opaques);
        assert!(unsupported.is_empty(), "{unsupported:?}");
        assert!(fns.iter().any(|f| f.bridge_code.contains("let value = ::accesskit::TreeId::ROOT;")), "{}", fns.first().map(|f| f.bridge_code.as_str()).unwrap_or(""));
    }

    fn boxed_trait_constructor_boxes_the_concrete_handle() {
        set_type_identities(BTreeMap::from([(
            "ProbeHandle".to_string(),
            ("ProbeProbeHandle".to_string(), "crate::probe::ProbeHandle".to_string()),
        )]));
        let opaques = BTreeMap::from([("Descriptor".to_string(), opaque_info("Descriptor", "Descriptor", 0))]);
        let externals = BTreeMap::from([("Descriptor".to_string(), "crate::probe::Descriptor".to_string())]);
        let constructors = BTreeMap::from([(
            "Descriptor".to_string(),
            BTreeMap::from([(
                "newWithDisplay".to_string(),
                "fn(display: ProbeHandle as Box<dyn crate::probe::HasDisplay>) -> Self".to_string(),
            )]),
        )]);
        let (fns, unsupported) = opaque_constructor_fns("probe", &externals, &constructors, &opaques);
        set_type_identities(BTreeMap::new());
        assert!(unsupported.is_empty(), "{unsupported:?}");
        assert_eq!(fns.len(), 1);
        assert!(
            fns[0].bridge_code.contains("Box::new(*Box::from_raw(display as *mut crate::probe::ProbeHandle))"),
            "{}",
            fns[0].bridge_code
        );
        assert!(
            fns[0].wrapper_body.contains("display: ProbeProbeHandle"),
            "{}",
            fns[0].wrapper_body
        );
        assert!(fns[0].wrapper_body.contains("display.handle = 0"), "{}", fns[0].wrapper_body);
    }

    #[test]
    fn opaque_method_template_substitutes_receiver_and_args() {
        let opaques = BTreeMap::from([("Descriptor".to_string(), opaque_info("Descriptor", "Descriptor", 0))]);
        let externals = BTreeMap::from([("Descriptor".to_string(), "crate::probe::Descriptor".to_string())]);
        let methods = BTreeMap::from([(
            "Descriptor".to_string(),
            BTreeMap::from([(
                "setBackends".to_string(),
                "fn(&mut self, backends: u32) -> Void = {self}.backends = probe::Backends::from_bits_truncate({0})".to_string(),
            )]),
        )]);
        let (fns, unsupported) = opaque_method_fns("probe", &externals, &methods, &opaques);
        assert!(unsupported.is_empty(), "{unsupported:?}");
        assert_eq!(fns.len(), 1);
        assert!(
            fns[0].bridge_code.contains("value.backends = probe::Backends::from_bits_truncate(backends as u32);"),
            "{}",
            fns[0].bridge_code
        );
    }

    #[test]
    fn nested_option_tagged_parameter_packs_tag_before_payload() {
        let opaque = |name: &str| {
            let mut item = RustItem {
                name: name.to_string(),
                kind: RustItemKind::Struct,
                path: vec![name.to_string()],
                rust_def_path: vec![name.to_string()],
                shape: Some(TypeShape::Struct {
                    type_params: Vec::new(),
                    fields: vec![("handle".to_string(), RnxTy::U64)],
                    all_public: false,
                }),
                reachable: true,
                ..Default::default()
            };
            item.typed_signature = None;
            item
        };
        let enum_item = |name: &str, variants: Vec<(&str, Vec<RnxTy>)>| {
            let mut item = RustItem {
                name: name.to_string(),
                kind: RustItemKind::Enum,
                path: vec![name.to_string()],
                rust_def_path: vec![name.to_string()],
                shape: Some(TypeShape::Enum {
                    type_params: Vec::new(),
                    variants: variants
                        .into_iter()
                        .map(|(variant, fields)| (variant.to_string(), fields))
                        .collect(),
                    field_names: BTreeMap::new(),
                }),
                reachable: true,
                ..Default::default()
            };
            item.typed_signature = None;
            item
        };
        let items = vec![
            opaque("UiKitDisplayHandle"),
            opaque("XlibDisplayHandle"),
            opaque("WaylandDisplayHandle"),
            opaque("WaylandWindowHandle"),
            enum_item(
                "RawDisplayHandle",
                vec![
                    ("UiKit", vec![named("UiKitDisplayHandle")]),
                    ("Xlib", vec![named("XlibDisplayHandle")]),
                    ("Wayland", vec![named("WaylandDisplayHandle")]),
                ],
            ),
            enum_item(
                "RawWindowHandle",
                vec![("Wayland", vec![named("WaylandWindowHandle")])],
            ),
            enum_item(
                "Target",
                vec![(
                    "RawHandle",
                    vec![
                        RnxTy::Option(Box::new(named("RawDisplayHandle"))),
                        named("RawWindowHandle"),
                    ],
                )],
            ),
            item("create_surface", vec![("target".to_string(), named("Target"))], None),
        ];
        let (fns, unsupported) = lower_items("probe", &items, &[]);
        assert!(unsupported.is_empty(), "{unsupported:?}");
        let create = fns.iter().find(|f| f.rnx_name == "createSurface").unwrap();
        let wrapper = &create.wrapper_body;
        let bridge = &create.bridge_code;
        assert!(
            wrapper.contains("case .Wayland(__target_b0_0_tag_2_0): 2"),
            "{wrapper}"
        );
        assert!(wrapper.contains(".writeInt64LE(0, target_b0_0_3)"), "{wrapper}");
        assert!(
            wrapper.contains(".writeInt64LE(8, target_b0_0_") && wrapper.contains(".handle)"),
            "{wrapper}"
        );
        assert!(
            wrapper.contains("__rnx_keep_bufs.push(target_b0_0_1)"),
            "{wrapper}"
        );
        assert!(wrapper.contains("__rnx_keep_bufs.length()"), "{wrapper}");
        assert!(
            bridge.contains("RawDisplayHandle::Wayland(unsafe { *Box::from_raw((*slots.add(1)) as *mut crate::probe::WaylandDisplayHandle) })"),
            "{bridge}"
        );
        assert!(
            bridge.contains("let tag = unsafe { *slots.add(0) }"),
            "{bridge}"
        );
    }

    #[test]
    fn boxed_dyn_trait_parameter_binds_the_call_site_implementor() {
        let opaque_struct = |name: &str| {
            let mut item = RustItem {
                name: name.to_string(),
                kind: RustItemKind::Struct,
                path: vec![name.to_string()],
                rust_def_path: vec![name.to_string()],
                shape: Some(TypeShape::Struct {
                    type_params: Vec::new(),
                    fields: vec![("handle".to_string(), RnxTy::U64)],
                    all_public: false,
                }),
                reachable: true,
                ..Default::default()
            };
            item.typed_signature = None;
            item
        };
        let mut ctor = item(
            "new_with_display_handle",
            vec![(
                "display".to_string(),
                RnxTy::Named {
                    path: vec!["Box".to_string()],
                    args: vec![RnxTy::impl_trait(
                        TraitSetKind::Dyn,
                        vec![TraitBound { path: vec!["HasDisplay".to_string()], args: Vec::new() }],
                        Vec::new(),
                        None,
                        Box::new(named("HasDisplay")),
                    )],
                },
            )],
            Some(named("Self")),
        );
        ctor.owner = Some("Descriptor".to_string());
        ctor.kind = RustItemKind::Function;
        let items = vec![
            opaque_struct("OwnedDisplayHandle"),
            opaque_struct("Descriptor"),
            ctor,
        ];
        CALL_SITE_HINTS.with(|hints| {
            hints.borrow_mut().insert(
                "newwithdisplayhandle".to_string(),
                BTreeSet::from([vec!["OwnedDisplayHandle".to_string()]]),
            );
        });
        let lowered = lower_module("probe", &items, &[], &[]);
        CALL_SITE_HINTS.with(|hints| hints.borrow_mut().clear());
        assert!(lowered.unsupported.is_empty(), "{:?}", lowered.unsupported);
        let ctor_fn = lowered
            .fns
            .iter()
            .find(|f| f.rnx_name == "newWithDisplayHandle")
            .unwrap();
        assert!(
            ctor_fn.bridge_code.contains("Box::new(std::ptr::read((display as usize) as *const crate::probe::OwnedDisplayHandle))"),
            "{}",
            ctor_fn.bridge_code
        );
        assert!(
            ctor_fn.wrapper_body.contains("display: OwnedDisplayHandle"),
            "{}",
            ctor_fn.wrapper_body
        );
    }

    #[test]
    fn method_signature_accepts_receivers_scalars_and_opaque_results() {
        let method = parse_method_signature("fn(&mut self, x: f64, y: f64)")
            .expect("mutable receiver accepted");
        assert_eq!(method.receiver, MethodReceiver::Mutable);
        assert_eq!(method.result, MethodResult::Void);
        assert_eq!(method.params.len(), 2);
        let borrowed = parse_method_signature("fn(&self, tolerance: f64) -> BezPath")
            .expect("immutable receiver accepted");
        assert_eq!(borrowed.receiver, MethodReceiver::Immutable);
        assert_eq!(borrowed.result, MethodResult::Opaque { type_name: "BezPath".to_string() });
        let conversion = parse_method_signature("fn(color: Color) -> Self")
            .expect("conversion accepted");
        assert_eq!(conversion.receiver, MethodReceiver::None);
        assert_eq!(conversion.params[0].kind, MethodParamKind::Opaque);
        assert_eq!(conversion.result, MethodResult::Opaque { type_name: "Self".to_string() });
        let explicit_void = parse_method_signature("fn() -> Void").expect("explicit Void accepted");
        assert_eq!(explicit_void.result, MethodResult::Void);
    }

    #[test]
    fn method_signature_rejects_unsupported_forms() {
        let cases = [
            ("fn(self: i64)", "by-value receivers must be written as `self`"),
            ("fn(&self, x: f32)", "unsupported parameter type `f32`"),
            ("fn(&self, x: Vec<u8>)", "unsupported parameter type `Vec<u8>`"),
            ("fn(&self, x: Self)", "use the declared type name"),
            ("fn(&self) -> &BezPath", "unsupported result type"),
            ("fn(x: f64, &self)", "first parameter"),
            ("fn(&self, x: f64, x: f64)", "duplicate parameter name"),
        ];
        for (signature, expected) in cases {
            let error = parse_method_signature(signature).unwrap_err();
            assert!(error.contains(expected), "{signature}: expected `{expected}`, got {error}");
        }
    }

    #[test]
    fn method_signature_accepts_scalar_and_nullable_results() {
        let parsed = parse_method_signature("fn(&self, index: usize) -> i64").expect("scalar result");
        assert!(matches!(parsed.result, MethodResult::Scalar { slot: Slot::Int, .. }));
        let parsed = parse_method_signature("fn(&mut self) -> Option<Frame>").expect("option result");
        assert!(matches!(parsed.result, MethodResult::Optional { is_result: false, .. }));
        let parsed = parse_method_signature("fn(&mut self, packet: Packet) -> Result<Frame, Error>")
            .expect("result result");
        assert!(matches!(parsed.result, MethodResult::Optional { is_result: true, .. }));
    }

    #[test]
    fn opaque_methods_lower_external_inherent_and_conversion_calls() {
        let externals = BTreeMap::from([
            ("BezPath".to_string(), "crate::vello_cpu::kurbo::BezPath".to_string()),
            ("RoundedRect".to_string(), "crate::vello_cpu::kurbo::RoundedRect".to_string()),
            ("Color".to_string(), "crate::vello_cpu::peniko::Color".to_string()),
            ("PaintType".to_string(), "crate::vello_cpu::peniko::PaintType".to_string()),
        ]);
        let methods: crate::project::OpaqueMethods = BTreeMap::from([
            ("BezPath".to_string(), BTreeMap::from([
                ("moveTo".to_string(), "fn(&mut self, x: f64, y: f64)".to_string()),
                ("lineTo".to_string(), "fn(&mut self, x: f64, y: f64)".to_string()),
                ("closePath".to_string(), "fn(&mut self)".to_string()),
            ])),
            ("RoundedRect".to_string(), BTreeMap::from([
                ("toPath".to_string(), "fn(&self, tolerance: f64) -> BezPath".to_string()),
            ])),
            ("PaintType".to_string(), BTreeMap::from([
                ("fromColor".to_string(), "fn(color: Color) -> Self".to_string()),
            ])),
        ]);
        let lowered = lower_module_with_externals_and_methods(
            "vello_cpu", &[], &[], &[], false, false, None, &externals, &BTreeMap::new(), &methods, &BTreeSet::new(), &BTreeMap::new(), &BTreeMap::new(),
        );
        assert!(lowered.unsupported.is_empty(), "{:?}", lowered.unsupported);
        let find = |symbol: &str| {
            lowered.fns.iter().find(|f| f.symbol == symbol)
                .unwrap_or_else(|| panic!("missing symbol {symbol}"))
        };

        let move_to = find("rnx_vello_cpu_BezPath_moveTo");
        assert!(move_to.bridge_code.contains("let value = &mut *(handle as *mut crate::vello_cpu::kurbo::BezPath);"), "{}", move_to.bridge_code);
        assert!(move_to.bridge_code.contains("value.move_to((x, y));"), "{}", move_to.bridge_code);
        assert!(move_to.bridge_code.contains("fn rnx_vello_cpu_BezPath_moveTo(handle: i64, x: f64, y: f64)"), "{}", move_to.bridge_code);
        assert!(move_to.wrapper_body.contains("fn moveTo(x: Float, y: Float): Void {"), "{}", move_to.wrapper_body);
        assert!(move_to.wrapper_body.contains("rustBezPathMoveTo(this.handle, x, y)"), "{}", move_to.wrapper_body);
        assert!(move_to.wrapper_body.contains("return this"), "{}", move_to.wrapper_body);
        assert!(!move_to.is_static);

        let line_to = find("rnx_vello_cpu_BezPath_lineTo");
        assert!(line_to.bridge_code.contains("value.line_to((x, y));"), "{}", line_to.bridge_code);
        assert!(line_to.wrapper_body.contains("fn lineTo(x: Float, y: Float): Void {"), "{}", line_to.wrapper_body);

        let close = find("rnx_vello_cpu_BezPath_closePath");
        assert!(close.bridge_code.contains("value.close_path();"), "{}", close.bridge_code);
        assert!(close.wrapper_body.contains("fn closePath(): Void {"), "{}", close.wrapper_body);
        assert!(close.wrapper_body.contains("return this"), "{}", close.wrapper_body);

        let to_path = find("rnx_vello_cpu_RoundedRect_toPath");
        assert!(to_path.bridge_code.contains("let value = &*(handle as *const crate::vello_cpu::kurbo::RoundedRect);"), "{}", to_path.bridge_code);
        assert!(to_path.bridge_code.contains("<crate::vello_cpu::kurbo::RoundedRect as crate::vello_cpu::kurbo::Shape>::to_path(&value, tolerance)"), "{}", to_path.bridge_code);
        assert!(to_path.bridge_code.contains("Box::into_raw(Box::new(result)) as i64"), "{}", to_path.bridge_code);
        assert!(to_path.wrapper_body.contains("fn toPath(tolerance: Float): BezPath {"), "{}", to_path.wrapper_body);
        assert!(to_path.wrapper_body.contains("return BezPath.wrap(result)"), "{}", to_path.wrapper_body);

        let from_color = find("rnx_vello_cpu_PaintType_fromColor");
        assert!(from_color.bridge_code.contains("let color = *Box::from_raw(color as *mut crate::vello_cpu::peniko::Color);"), "{}", from_color.bridge_code);
        assert!(from_color.bridge_code.contains("crate::vello_cpu::peniko::PaintType::from(color)"), "{}", from_color.bridge_code);
        assert!(from_color.bridge_code.contains("PaintType::from(color)"), "{}", from_color.bridge_code);
        assert!(from_color.wrapper_body.contains("fn fromColor(color: Color): PaintType {"), "{}", from_color.wrapper_body);
        assert!(from_color.wrapper_body.contains("rustPaintTypeFromColor(color.handle)"), "{}", from_color.wrapper_body);
        assert!(from_color.wrapper_body.contains("color.handle = 0"), "{}", from_color.wrapper_body);
        assert!(from_color.is_static);

        let method_names = ["moveTo", "lineTo", "closePath", "toPath", "fromColor"];
        let all_rust: String = lowered
            .fns
            .iter()
            .filter(|f| method_names.contains(&f.rnx_name.as_str()))
            .map(|f| f.bridge_code.as_str())
            .collect();
        assert!(all_rust.contains("Box::from_raw"), "{all_rust}");
        let classes = class_declarations(&lowered.opaques, &lowered.fns, &lowered.enums, &lowered.structs);
        assert!(classes.contains("static fn fromColor(color: Color): PaintType {"), "{classes}");
        assert!(classes.contains("fn moveTo(x: Float, y: Float): Void {"), "{classes}");
        assert!(classes.contains("fn closePath(): Void {"), "{classes}");
        assert!(classes.contains("fn toPath(tolerance: Float): BezPath {"), "{classes}");
    }

    #[test]
    fn opaque_methods_scalar_results_assign_inside_unsafe_block() {
        let externals = BTreeMap::from([(
            "Video".to_string(),
            "crate::ffmpeg::codec::decoder::Video".to_string(),
        )]);
        let methods: crate::project::OpaqueMethods = BTreeMap::from([(
            "Video".to_string(),
            BTreeMap::from([("width".to_string(), "fn(&self) -> i64".to_string())]),
        )]);
        let lowered = lower_module_with_externals_and_methods(
            "ffmpeg", &[], &[], &[], false, false, None, &externals, &BTreeMap::new(), &methods, &BTreeSet::new(), &BTreeMap::new(), &BTreeMap::new(),
        );
        let width = lowered
            .fns
            .iter()
            .find(|f| f.symbol == "rnx_ffmpeg_Video_width")
            .expect("width symbol");
        assert!(
            width.wrapper_body.contains("    let result = 0\n    unsafe { result = ")
                && width.wrapper_body.contains("    return result\n"),
            "{}",
            width.wrapper_body
        );
        assert!(
            !width.wrapper_body.contains("let result = unsafe {"),
            "{}",
            width.wrapper_body
        );
    }

    #[test]
    fn opaque_methods_report_undeclared_types_in_reasons() {
        let externals = BTreeMap::from([(
            "BezPath".to_string(),
            "crate::vello_cpu::kurbo::BezPath".to_string(),
        )]);
        let methods: crate::project::OpaqueMethods = BTreeMap::from([(
            "BezPath".to_string(),
            BTreeMap::from([
                ("stroke".to_string(), "fn(paint: Paint)".to_string()),
                ("missing".to_string(), "fn(&self) -> Missing".to_string()),
            ]),
        )]);
        let lowered = lower_module_with_externals_and_methods(
            "vello_cpu", &[], &[], &[], false, false, None, &externals, &BTreeMap::new(), &methods, &BTreeSet::new(), &BTreeMap::new(), &BTreeMap::new(),
        );
        assert_eq!(lowered.unsupported.len(), 2, "{:?}", lowered.unsupported);
        assert!(lowered.unsupported.iter().any(|item| {
            item.name == "BezPath.stroke" && item.reason.contains("parameter type `Paint` is not declared")
        }), "{:?}", lowered.unsupported);
        assert!(lowered.unsupported.iter().any(|item| {
            item.name == "BezPath.missing" && item.reason.contains("result type `Missing` is not declared")
        }), "{:?}", lowered.unsupported);
    }

    #[test]
    fn pixmap_mut_constructor_lifts_buffer_and_returns_nullable_handle() {
        let externals = BTreeMap::from([(
            "PixmapMut".to_string(),
            "crate::tiny_skia::PixmapMut".to_string(),
        )]);
        let constructors: crate::project::OpaqueConstructors = BTreeMap::from([(
            "PixmapMut".to_string(),
            BTreeMap::from([(
                "new".to_string(),
                "fn(width: u16, height: u16, buf: &mut [u8]) -> Option<Self>".to_string(),
            )]),
        )]);
        let lowered = lower_module_with_externals(
            "tiny_skia", &[], &[], &[], false, false, None, &externals, &constructors,
        );
        assert!(lowered.unsupported.is_empty(), "{:?}", lowered.unsupported);
        let ctor = lowered
            .fns
            .iter()
            .find(|f| f.symbol == "rnx_tiny_skia_PixmapMut_new")
            .expect("constructor export lowered");
        assert!(
            ctor.bridge_code.contains("from_raw_parts_mut(rnx_bytes_data(buf as *mut u8) as *mut u8"),
            "{}", ctor.bridge_code
        );
        assert!(ctor.bridge_code.contains("None => 0"), "{}", ctor.bridge_code);
        assert!(
            ctor.bridge_code.contains("Some(value) => Box::into_raw(Box::new(value)) as i64"),
            "{}", ctor.bridge_code
        );
        assert!(!ctor.bridge_code.contains("rnx_bytes_alloc"), "{}", ctor.bridge_code);
        assert!(!ctor.bridge_code.contains("copy_nonoverlapping"), "{}", ctor.bridge_code);
        assert!(ctor.bridge_code.contains("width as u16"), "{}", ctor.bridge_code);
        assert!(ctor.import_line.contains("buf: Int"), "{}", ctor.import_line);
        assert!(
            ctor.wrapper_body.contains("fn create(width: Int, height: Int, buf: UInt8View): PixmapMut?"),
            "{}", ctor.wrapper_body
        );
        assert!(
            ctor.wrapper_body.contains("let buf_handle: Int = buf.handle()"),
            "{}", ctor.wrapper_body
        );
        assert!(ctor.wrapper_body.contains("if result == 0 { return null }"), "{}", ctor.wrapper_body);
        assert!(
            ctor.wrapper_body.contains("return new PixmapMut(result, buf)"),
            "{}", ctor.wrapper_body
        );
        assert_eq!(ctor.buffer_types, vec!["UInt8View".to_string()]);
        let classes = class_declarations(&lowered.opaques, &lowered.fns, &lowered.enums, &lowered.structs);
        assert!(classes.contains("let __buf0: UInt8View?;"), "{classes}");
        assert!(classes.contains("init(handle: Int, __buf0: UInt8View? = null)"), "{classes}");
        assert!(classes.contains("this.__buf0 = __buf0"), "{classes}");
        assert!(
            classes.contains("static fn wrap(handle: Int): PixmapMut { return new PixmapMut(handle) }"),
            "{classes}"
        );
        assert!(
            classes.contains("static fn create(width: Int, height: Int, buf: UInt8View): PixmapMut?"),
            "{classes}"
        );
    }

    #[test]
    fn vec_of_fieldless_enum_lowers_as_tag_view() {
        let mut kind = item("WindowType", Vec::new(), None);
        kind.kind = RustItemKind::Enum;
        kind.path = vec!["WindowType".to_string()];
        kind.shape = Some(TypeShape::Enum {
            type_params: Vec::new(),
            variants: vec![("X11".to_string(), Vec::new()), ("Wayland".to_string(), Vec::new())],
            field_names: BTreeMap::new(),
        });
        let use_it = item("set_window_types", vec![("types".into(), RnxTy::Vec(Box::new(named("WindowType"))))], Some(RnxTy::I64));
        let (fns, unsupported) = lower_items("probe", &[kind, use_it], &[]);
        assert!(unsupported.is_empty(), "{unsupported:?}");
        let f = fns.iter().find(|entry| entry.rnx_name == "setWindowTypes").unwrap();
        assert!(f.wrapper_body.contains("types: UInt64View"), "{}", f.wrapper_body);
        assert!(f.bridge_code.contains("crate::probe::WindowType::X11"), "{}", f.bridge_code);
    }

    #[test]
    fn enum_slice_tag_width_tracks_the_variant_count() {
        let info = |count: usize| EnumInfo {
            rnx_name: "Kind".to_string(),
            rust_path: "crate::probe::Kind".to_string(),
            module_path: Vec::new(),
            type_params: Vec::new(),
            variants: (0..count).map(|index| (format!("V{index}"), Vec::new())).collect(),
            field_names: BTreeMap::new(),
            doc: String::new(),
            partial: false,
        };
        for (count, want) in [(2, "UInt8View"), (256, "UInt8View"), (257, "UInt16View")] {
            let enums = BTreeMap::from([("Kind".to_string(), info(count))]);
            let plan = enum_slice_plan(&RnxTy::Vec(Box::new(named("Kind"))), &enums).unwrap();
            assert_eq!(plan.view, want);
            assert_eq!(plan.tag_rust, if want == "UInt8View" { "u8" } else { "u16" });
        }
        let enums = BTreeMap::from([("Kind".to_string(), info(65537))]);
        let plan = enum_slice_plan(&slice_of(named("Kind")), &enums).unwrap();
        assert_eq!(plan.view, "UInt64View");
        assert_eq!(plan.tag_rust, "u64");
    }

    #[test]
    fn borrowed_and_owned_enum_slice_fields_use_tag_views() {
        let mut kind = item("Kind", Vec::new(), None);
        kind.kind = RustItemKind::Enum;
        kind.path = vec!["Kind".to_string()];
        kind.shape = Some(TypeShape::Enum {
            type_params: Vec::new(),
            variants: vec![("X11".to_string(), Vec::new()), ("Wayland".to_string(), Vec::new())],
            field_names: BTreeMap::new(),
        });
        let mut config = item("Config", Vec::new(), None);
        config.kind = RustItemKind::Struct;
        config.path = vec!["Config".to_string()];
        config.shape = Some(TypeShape::Struct {
            type_params: Vec::new(),
            fields: vec![
                ("borrowed".to_string(), slice_of(named("Kind"))),
                ("owned".to_string(), RnxTy::Vec(Box::new(named("Kind")))),
            ],
            all_public: true,
        });
        let enums = collect_enums("probe", &[kind.clone()]);
        let (structs, unsupported) = collect_structs("probe", &[config.clone()], &[], &enums);
        assert!(unsupported.is_empty(), "{unsupported:?}");
        let fields = &structs["Config"].fields;
        assert_eq!(fields[0].rnx_type, "UInt8View");
        assert_eq!(fields[1].rnx_type, "UInt8View");
        match &fields[0].kind {
            StructFieldKind::EnumSlice { owned: false, .. } => {}
            other => panic!("expected a borrowed enum slice, got {other:?}"),
        }
        match &fields[1].kind {
            StructFieldKind::EnumSlice { owned: true, .. } => {}
            other => panic!("expected an owned enum slice, got {other:?}"),
        }
        let take = item("take", vec![("config".into(), named("Config"))], None);
        let (fns, unsupported) = lower_items("probe", &[kind, config, take], &[]);
        assert!(unsupported.is_empty(), "{unsupported:?}");
        let f = fns.iter().find(|entry| entry.rnx_name == "take").unwrap();
        assert!(f.bridge_code.contains("as *const u8"), "{}", f.bridge_code);
        assert!(f.bridge_code.contains("match *__tag as usize { 0 => crate::probe::Kind::X11"), "{}", f.bridge_code);
        assert_eq!(f.buffer_types, vec!["UInt8View"]);
    }

    #[test]
    fn vec_of_fieldless_enum_result_returns_a_tag_view() {
        let mut kind = item("Kind", Vec::new(), None);
        kind.kind = RustItemKind::Enum;
        kind.path = vec!["Kind".to_string()];
        kind.shape = Some(TypeShape::Enum {
            type_params: Vec::new(),
            variants: vec![("X11".to_string(), Vec::new()), ("Wayland".to_string(), Vec::new())],
            field_names: BTreeMap::new(),
        });
        let make = item("make_kinds", Vec::new(), Some(RnxTy::Vec(Box::new(named("Kind")))));
        let (fns, unsupported) = lower_items("probe", &[kind, make], &[]);
        assert!(unsupported.is_empty(), "{unsupported:?}");
        let f = fns.iter().find(|entry| entry.rnx_name == "makeKinds").unwrap();
        assert!(f.wrapper_body.contains("fn makeKinds(): UInt8View"), "{}", f.wrapper_body);
        assert!(f.bridge_code.contains("Vec<u8>"), "{}", f.bridge_code);
        assert!(f.bridge_code.contains("crate::probe::Kind::X11 => 0"), "{}", f.bridge_code);
        assert_eq!(f.buffer_types, vec!["UInt8View"]);
    }

    fn bitflags_item(bits: RnxTy) -> RustItem {
        let mut flags = item("Perm", Vec::new(), None);
        flags.kind = RustItemKind::Struct;
        flags.path = vec!["Perm".to_string()];
        flags.shape = Some(TypeShape::BitFlags {
            type_params: Vec::new(),
            bits,
            flags: vec!["READ".to_string(), "WRITE".to_string()],
        });
        flags
    }

    #[test]
    fn bitflags_fields_and_params_lower_to_bits() {
        let flags = bitflags_item(RnxTy::U8);
        let mut holder = item("Config", Vec::new(), None);
        holder.kind = RustItemKind::Struct;
        holder.path = vec!["Config".to_string()];
        holder.shape = Some(TypeShape::Struct {
            type_params: Vec::new(),
            fields: vec![("perm".to_string(), named("Perm"))],
            all_public: true,
        });
        let (structs, unsupported) = collect_structs("probe", &[flags.clone(), holder], &[], &BTreeMap::new());
        assert!(unsupported.is_empty(), "{unsupported:?}");
        match &structs["Config"].fields[0].kind {
            StructFieldKind::BitFlags { bits_rust, .. } => assert_eq!(bits_rust, "u8"),
            other => panic!("expected a bitflags field, got {other:?}"),
        }
        let apply = item("apply", vec![("perm".into(), named("Perm"))], Some(named("Perm")));
        let (fns, unsupported) = lower_items("probe", &[flags.clone(), apply], &[]);
        assert!(unsupported.is_empty(), "{unsupported:?}");
        let apply_fn = fns.iter().find(|entry| entry.rnx_name == "apply").unwrap();
        assert!(apply_fn.wrapper_body.contains("fn apply(perm: Int): Int"), "{}", apply_fn.wrapper_body);
        assert!(apply_fn.bridge_code.contains("crate::probe::Perm::from_bits_truncate"), "{}", apply_fn.bridge_code);
        assert!(apply_fn.bridge_code.contains("((value).bits()) as i64"), "{}", apply_fn.bridge_code);
        let accessors: Vec<&BridgeFn> = fns.iter().filter(|entry| entry.owner.as_deref() == Some("Perm")).collect();
        assert_eq!(accessors.len(), 2);
        assert!(accessors.iter().any(|f| f.bridge_code.contains("Perm::READ.bits()")));
        assert!(accessors.iter().any(|f| f.bridge_code.contains("Perm::WRITE.bits()")));
        let declarations = type_declarations(&structs, &BTreeMap::new(), &BTreeMap::new());
        assert!(declarations.contains("pub struct Perm {"), "{declarations}");
        assert!(declarations.contains("static fn READ(): Int"), "{declarations}");
        assert!(declarations.contains("static fn WRITE(): Int"), "{declarations}");
        crate::parser::Parser::parse_module_all(&declarations)
            .unwrap_or_else(|errors| panic!("generated declarations do not parse: {errors:?}\n{declarations}"));
    }

    #[test]
    fn bitflags_width_follows_the_tuple_field_type() {
        for bits in [RnxTy::U8, RnxTy::U16, RnxTy::I64] {
            let flags = bitflags_item(bits);
            let (structs, unsupported) = collect_structs("probe", &[flags], &[], &BTreeMap::new());
            assert!(unsupported.is_empty(), "{unsupported:?}");
            let conv = bitflags_conversion(&named("Perm"), &structs).unwrap();
            assert!(conv.to_rust.contains("as _"), "{}", conv.to_rust);
            assert_eq!(conv.rnx_type, "Int");
            assert_eq!(conv.rnx_type, "Int");
        }
    }

    #[test]
    fn rust_ty_text_keeps_nested_generic_arguments() {
        let size = RnxTy::Named {
            path: vec!["dpi".to_string(), "PhysicalSize".to_string()],
            args: vec![RnxTy::U32],
        };
        let map = RnxTy::Named {
            path: vec!["hashbrown".to_string(), "map".to_string(), "HashMap".to_string()],
            args: vec![size, named("StyleProperty")],
        };
        assert_eq!(
            rust_ty_text(&map).as_deref(),
            Some("hashbrown::map::HashMap<dpi::PhysicalSize<u32>, StyleProperty>")
        );
    }

    #[test]
    fn opaque_types_get_a_handle_class_methods_and_a_destroy_export() {
        let mut ty = item("Counter", Vec::new(), None);
        ty.path = vec!["Counter".to_string()];
        ty.shape = Some(TypeShape::Struct {
            type_params: Vec::new(),
            fields: vec![("value".to_string(), RnxTy::I64)],
            all_public: false,
        });
        let mut constructor = item("create_counter", vec![("value".to_string(), RnxTy::I64)], Some(named("Counter")));
        constructor.path = vec!["Counter".to_string()];
        let mut method = item(
            "value",
            vec![("self".to_string(), RnxTy::Ref { mutable: false, inner: Box::new(named("Self")) })],
            Some(RnxTy::I64),
        );
        method.kind = RustItemKind::Method;
        method.owner = Some("Counter".to_string());
        method.path = vec!["Counter".to_string()];
        let lowered = lower_module("probe", &[ty, constructor, method], &[], &[]);
        let classes = class_declarations(&lowered.opaques, &lowered.fns, &lowered.enums, &lowered.structs);
        assert!(classes.contains("export class Counter {"), "{classes}");
        assert!(classes.contains("deinit { unsafe { rustCounterDestroy(this.handle) } }"), "{classes}");
        assert!(classes.contains("fn value(): Int {"), "{classes}");
        let ctor = lowered.fns.iter().find(|f| f.rnx_name == "createCounter").unwrap();
        assert!(ctor.wrapper_body.contains("return Counter.wrap(result)"), "{}", ctor.wrapper_body);
        let destroy = lowered.fns.iter().find(|f| f.symbol == "rnx_probe_Counter_destroy").unwrap();
        assert!(destroy.bridge_code.contains("Box::from_raw(handle as *mut crate::probe::Counter)"));
    }

    #[test]
    fn rust_poll_method_is_emitted_without_shadowing_the_runtime_intrinsic() {
        let mut ty = item("Device", Vec::new(), None);
        ty.kind = RustItemKind::Struct;
        ty.path = vec!["Device".to_string()];
        ty.rust_def_path = vec!["probe".to_string(), "Device".to_string()];
        ty.shape = Some(TypeShape::Struct { type_params: Vec::new(), fields: Vec::new(), all_public: false });
        let mut poll = item("poll", Vec::new(), None);
        poll.kind = RustItemKind::Method;
        poll.owner = Some("Device".to_string());
        poll.path = vec!["Device".to_string()];
        let lowered = lower_module("probe", &[ty, poll], &[], &[]);
        let classes = class_declarations(&lowered.opaques, &lowered.fns, &lowered.enums, &lowered.structs);
        assert!(classes.contains("fn pollNative("), "{classes}");
        assert!(!classes.contains("fn poll("), "{classes}");
    }

    #[test]
    fn generic_inherent_impls_get_concrete_classes_and_static_constructors() {
        let mut ty = item("Counting", Vec::new(), None);
        ty.path = vec!["Counting".to_string()];
        ty.shape = Some(TypeShape::Struct {
            type_params: vec!["T".to_string()],
            fields: Vec::new(),
            all_public: false,
        });
        ty.generic_lifetimes = 1;
        let mut constructor = item("new", vec![("value".to_string(), named("T"))], Some(named("Self")));
        constructor.kind = RustItemKind::Method;
        constructor.owner = Some("Counting".to_string());
        constructor.path = vec!["Counting".to_string()];
        constructor.type_params = vec!["T".to_string()];
        constructor.generic_lifetimes = 1;
        constructor.is_generic = true;
        let mut method = item(
            "value",
            vec![("self".to_string(), RnxTy::Ref { mutable: false, inner: Box::new(named("Self")) })],
            Some(named("T")),
        );
        method.kind = RustItemKind::Method;
        method.owner = Some("Counting".to_string());
        method.path = vec!["Counting".to_string()];
        method.type_params = vec!["T".to_string()];
        method.generic_lifetimes = 1;
        method.is_generic = true;
        let lowered = lower_module("probe", &[ty, constructor, method], &[], &[vec!["i32".to_string()]]);
        assert!(lowered.unsupported.is_empty(), "{:?}", lowered.unsupported);
        let classes = class_declarations(&lowered.opaques, &lowered.fns, &lowered.enums, &lowered.structs);
        assert!(classes.contains("export class Counting {"), "{classes}");
        assert!(classes.contains("init(value: Int) {"), "{classes}");
        assert!(classes.contains("static fn wrap(handle: Int): Counting {"), "{classes}");
        assert!(classes.contains("fn value(): Int {"), "{classes}");
        let ctor = lowered.fns.iter().find(|f| f.rnx_name == "create").unwrap();
        assert!(ctor.bridge_code.contains("crate::probe::Counting::<'static, i32>::new"));
        assert!(ctor.bridge_code.contains("Box::into_raw(Box::new("));
        assert!(ctor.wrapper_body.contains("return Counting.wrap(result)"), "{}", ctor.wrapper_body);
        let read = lowered.fns.iter().find(|f| f.symbol.contains("_value")).unwrap();
        assert!(read.bridge_code.contains("crate::probe::Counting::<'static, i32>::value"));
        let destroy = lowered.fns.iter().find(|f| f.symbol == "rnx_probe_Counting_destroy").unwrap();
        assert!(destroy.bridge_code.contains("crate::probe::Counting<'static, i32>"));
    }

    #[test]
    fn fallible_constructor_is_kept_as_a_static_create_method() {
        let mut ty = item("Renderer", Vec::new(), None);
        ty.kind = RustItemKind::Struct;
        ty.path = vec!["Renderer".to_string()];
        ty.rust_def_path = vec!["probe".to_string(), "Renderer".to_string()];
        ty.shape = Some(TypeShape::Struct { type_params: Vec::new(), fields: Vec::new(), all_public: false });
        let mut device = item("Device", Vec::new(), None);
        device.kind = RustItemKind::Struct;
        device.shape = Some(TypeShape::Struct { type_params: Vec::new(), fields: Vec::new(), all_public: false });
        let mut error = item("Error", Vec::new(), None);
        error.kind = RustItemKind::Struct;
        error.shape = Some(TypeShape::Struct { type_params: Vec::new(), fields: Vec::new(), all_public: false });
        let mut new = item("new", vec![("device".to_string(), named("Device"))], Some(RnxTy::Result(
            Box::new(named("Self")), Box::new(named("Error")),
        )));
        new.kind = RustItemKind::Method;
        new.owner = Some("Renderer".to_string());
        new.path = vec!["Renderer".to_string()];
        let lowered = lower_module("probe", &[ty, device, error, new], &[], &[]);
        assert!(lowered.fns.iter().any(|f| f.rnx_name == "create"), "fns: {:?} unsupported: {:?}", lowered.fns.iter().map(|f| (&f.rnx_name, &f.facade_result_type)).collect::<Vec<_>>(), lowered.unsupported);
        let classes = class_declarations(&lowered.opaques, &lowered.fns, &lowered.enums, &lowered.structs);
        assert!(classes.contains("static fn create("), "{classes}");
        assert!(classes.contains("init(handle: Int)"), "{classes}");
    }

    #[test]
    fn multiple_monomorphs_are_merged_into_one_generic_class() {
        let mut ty = item("Counting", Vec::new(), None);
        ty.path = vec!["Counting".to_string()];
        ty.shape = Some(TypeShape::Struct {
            type_params: vec!["T".to_string()],
            fields: Vec::new(),
            all_public: false,
        });
        ty.generic_lifetimes = 1;
        let mut constructor = item("new", vec![("value".to_string(), named("T"))], Some(named("Self")));
        constructor.kind = RustItemKind::Method;
        constructor.owner = Some("Counting".to_string());
        constructor.path = vec!["Counting".to_string()];
        constructor.type_params = vec!["T".to_string()];
        constructor.generic_lifetimes = 1;
        constructor.is_generic = true;
        let mut method = item(
            "value",
            vec![("self".to_string(), RnxTy::Ref { mutable: false, inner: Box::new(named("Self")) })],
            Some(named("T")),
        );
        method.kind = RustItemKind::Method;
        method.owner = Some("Counting".to_string());
        method.path = vec!["Counting".to_string()];
        method.type_params = vec!["T".to_string()];
        method.generic_lifetimes = 1;
        method.is_generic = true;
        let monomorphs = vec![vec!["i32".to_string()], vec!["f64".to_string()]];
        let lowered = lower_module("probe", &[ty, constructor, method], &[], &monomorphs);
        assert!(lowered.unsupported.is_empty(), "{:?}", lowered.unsupported);
        let classes = class_declarations(&lowered.opaques, &lowered.fns, &lowered.enums, &lowered.structs);
        assert!(classes.contains("export class Counting<T> {"), "{classes}");
        assert!(!classes.contains("export class CountingI32"), "{classes}");
        assert!(!classes.contains("export class CountingF64"), "{classes}");
        assert!(classes.contains("export class CountingInt32 {"), "{classes}");
        assert!(classes.contains("export class CountingFloat {"), "{classes}");
        assert!(classes.contains("init(value: Int) {"), "{classes}");
        assert!(classes.contains("fn value(): Int {"), "{classes}");
        assert!(classes.contains("fn value(): Float {"), "{classes}");
        let specialized = classes
            .split("export class CountingInt32 {")
            .nth(1)
            .unwrap_or("")
            .split("\n\n")
            .next()
            .unwrap_or("");
        assert!(!specialized.contains("let tag: Int;"), "{specialized}");
        assert!(!specialized.contains(" is "), "{specialized}");
        assert!(classes.contains("if value is Float { tag = 1 }"), "{classes}");
        assert!(classes.contains("if this.tag == 0 { unsafe { rustCountingI32Destroy(this.handle) } }"), "{classes}");
        assert!(classes.contains("fn value(): T {"), "{classes}");
        assert!(classes.contains("return result as T"), "{classes}");
        assert!(classes.contains("static fn wrap(handle: Int, tag: Int): Counting<T> {"), "{classes}");
        assert_eq!(lowered.opaques.len(), 2);
        assert_eq!(lowered.opaques["CountingI32"].variant_index, 0);
        assert_eq!(lowered.opaques["CountingF64"].variant_index, 1);
    }

    #[test]
    fn integer_monomorphs_select_distinct_specialized_classes() {
        let mut ty = item("Counting", Vec::new(), None);
        ty.path = vec!["Counting".to_string()];
        ty.shape = Some(TypeShape::Struct {
            type_params: vec!["T".to_string()],
            fields: Vec::new(),
            all_public: false,
        });
        ty.generic_lifetimes = 1;
        let mut constructor = item("new", vec![("value".to_string(), named("T"))], Some(named("Self")));
        constructor.kind = RustItemKind::Method;
        constructor.owner = Some("Counting".to_string());
        constructor.path = vec!["Counting".to_string()];
        constructor.type_params = vec!["T".to_string()];
        constructor.generic_lifetimes = 1;
        constructor.is_generic = true;
        let mut method = item(
            "value",
            vec![("self".to_string(), RnxTy::Ref { mutable: false, inner: Box::new(named("Self")) })],
            Some(named("T")),
        );
        method.kind = RustItemKind::Method;
        method.owner = Some("Counting".to_string());
        method.path = vec!["Counting".to_string()];
        method.type_params = vec!["T".to_string()];
        method.generic_lifetimes = 1;
        method.is_generic = true;
        let monomorphs = vec![vec!["i32".to_string()], vec!["i64".to_string()]];
        let lowered = lower_module("probe", &[ty, constructor, method], &[], &monomorphs);
        let classes = class_declarations(&lowered.opaques, &lowered.fns, &lowered.enums, &lowered.structs);
        assert!(classes.contains("export class Counting<T> {"), "{classes}");
        assert!(classes.contains("export class CountingInt32 {"), "{classes}");
        assert!(classes.contains("export class CountingInt64 {"), "{classes}");
        assert!(classes.contains("#[RustSpecialization(Counting, Int32)]"), "{classes}");
        assert!(classes.contains("#[RustSpecialization(Counting, Int64)]"), "{classes}");
        assert!(facade_specialization_unsupported(&lowered.opaques).is_empty());
    }

    #[test]
    fn unsuffixed_reference_resolves_the_base_opaque() {
        let opaques = BTreeMap::from([(
            "Style".to_string(),
            OpaqueInfo {
                rnx_name: "Style".to_string(),
                rust_path: "taffy::style::Style<String>".to_string(),
                module_path: vec!["taffy".to_string(), "style".to_string(), "Style".to_string()],
                destroy_symbol: "rnx_taffy_style_Style_destroy".to_string(),
                destroy_alias: "rustStyleDestroy".to_string(),
                doc: String::new(),
                has_default_ctor: false,
                facade_name: "Style".to_string(),
                facade_suffix_override: None,
                variant_index: 0,
                generic_types: vec!["String".to_string()],
                type_params: vec!["S".to_string()],
                from_config: false,
            },
        )]);
        let path = vec!["style".to_string(), "Style".to_string()];
        let info = find_opaque_path(&opaques, &path, &[]).expect("base opaque resolves");
        assert_eq!(info.rnx_name, "Style");
    }

    #[test]
    fn renamed_reexport_struct_keeps_its_defining_rust_path() {
        let mut item = RustItem {
            name: "AccesskitTreeUpdate".to_string(),
            kind: RustItemKind::Struct,
            path: vec!["AccesskitTreeUpdate".to_string()],
            rust_def_path: vec!["accesskit".to_string(), "TreeUpdate".to_string()],
            shape: Some(TypeShape::Struct {
                type_params: Vec::new(),
                fields: Vec::new(),
                all_public: true,
            }),
            reachable: true,
            ..Default::default()
        };
        item.typed_signature = None;
        let (structs, unsupported) = collect_structs("accesskit_winit", &[item], &[], &BTreeMap::new());
        assert!(unsupported.is_empty(), "{unsupported:?}");
        let info = structs.get("AccesskitTreeUpdate").expect("renamed re-export struct collected");
        assert_eq!(info.rust_path, "accesskit::TreeUpdate");

        let mut local = RustItem {
            name: "Foo".to_string(),
            kind: RustItemKind::Struct,
            path: vec!["event".to_string(), "Foo".to_string()],
            rust_def_path: vec!["event".to_string(), "Foo".to_string()],
            shape: Some(TypeShape::Struct {
                type_params: Vec::new(),
                fields: Vec::new(),
                all_public: true,
            }),
            reachable: true,
            ..Default::default()
        };
        local.typed_signature = None;
        let (structs, _) = collect_structs("winit", &[local], &[], &BTreeMap::new());
        let info = structs.get("Foo").expect("local submodule struct collected");
        assert_eq!(info.rust_path, "crate::winit::event::Foo");
    }

    #[test]
    fn borrowed_opaque_keeps_registry_defining_rust_path() {
        let mut item = RustItem {
            name: "TreeInfo".to_string(),
            kind: RustItemKind::Struct,
            path: vec!["TreeInfo".to_string()],
            rust_def_path: vec!["TreeInfo".to_string()],
            shape: Some(TypeShape::Struct {
                type_params: Vec::new(),
                fields: Vec::new(),
                all_public: false,
            }),
            reachable: true,
            ..Default::default()
        };
        item.typed_signature = None;
        let externals = BTreeMap::from([("TreeInfo".to_string(), "crate::accesskit::TreeInfo".to_string())]);
        let (opaques, unsupported) = collect_opaques(
            "accesskit_winit", &[item], &BTreeMap::new(), &BTreeMap::new(), &BTreeSet::new(), &[], None, &externals,
        );
        assert!(unsupported.is_empty(), "{unsupported:?}");
        let info = opaques.get("TreeInfo").expect("borrowed opaque collected");
        assert_eq!(info.rust_path, "crate::accesskit::TreeInfo");
    }

    #[test]
    fn tuple_vec_field_accepts_borrowed_opaque_elements() {
        let fields = vec![(
            "nodes".to_string(),
            RnxTy::Vec(Box::new(RnxTy::Tuple(vec![named("NodeId"), named("Node")]))),
        )];
        let mut node_info = opaque_info("Node", "Node", 0);
        node_info.rust_path = "crate::accesskit::Node".to_string();
        let mut id_info = opaque_info("NodeId", "NodeId", 0);
        id_info.rust_path = "crate::accesskit::NodeId".to_string();
        let opaques = BTreeMap::from([
            ("Node".to_string(), node_info),
            ("NodeId".to_string(), id_info),
        ]);
        let (mapped, err) = lower_struct_fields(
            &fields,
            "accesskit_winit",
            &[],
            FieldArgs::Names(&[]),
            &BTreeMap::new(),
            &BTreeMap::new(),
            &BTreeMap::new(),
            &opaques,
            &BTreeMap::new(),
            &BTreeMap::new(),
            &BTreeSet::new(),
            &BTreeSet::new(),
            &["accesskit_winit".to_string()],
            0,
        );
        assert!(err.is_none(), "{err:?}");
        assert_eq!(mapped.len(), 1);
        match &mapped[0].kind {
            StructFieldKind::TupleView { field_from_bits, .. } => {
                assert!(
                    field_from_bits.iter().any(|f| f.contains("crate::accesskit::NodeId")),
                    "{field_from_bits:?}"
                );
                assert!(
                    field_from_bits.iter().any(|f| f.contains("crate::accesskit::Node)")),
                    "{field_from_bits:?}"
                );
            }
            other => panic!("expected TupleView field, got {other:?}"),
        }
    }

    fn qualified_by_value_param_does_not_bind_to_a_same_named_opaque() {
        let opaques = BTreeMap::from([(
            "Instance".to_string(),
            OpaqueInfo {
                rnx_name: "Instance".to_string(),
                rust_path: "crate::wgpu::Instance".to_string(),
                module_path: vec!["wgpu".to_string(), "Instance".to_string()],
                destroy_symbol: "rnx_wgpu_Instance_destroy".to_string(),
                destroy_alias: "rustInstanceDestroy".to_string(),
                doc: String::new(),
                has_default_ctor: false,
                facade_name: "Instance".to_string(),
                facade_suffix_override: None,
                variant_index: 0,
                generic_types: Vec::new(),
                type_params: Vec::new(),
                from_config: false,
            },
        )]);
        let path = vec!["wgpu_core".to_string(), "instance".to_string(), "Instance".to_string()];
        assert!(find_opaque_path_strict(&opaques, &path, &[]).is_none());
        let own = vec!["wgpu".to_string(), "Instance".to_string()];
        assert_eq!(find_opaque_path_strict(&opaques, &own, &[]).map(|info| info.rnx_name.as_str()), Some("Instance"));
    }

    #[test]
    fn duplicate_generic_suffixes_collapse_to_the_base_class() {
        let mut ty = item("Style", Vec::new(), None);
        ty.path = vec!["Style".to_string()];
        ty.shape = Some(TypeShape::Struct {
            type_params: vec!["S".to_string()],
            fields: Vec::new(),
            all_public: false,
        });
        let mut constructor = item("new", Vec::new(), Some(named("Self")));
        constructor.kind = RustItemKind::Method;
        constructor.owner = Some("Style".to_string());
        constructor.path = vec!["Style".to_string()];
        constructor.type_params = vec!["S".to_string()];
        constructor.is_generic = true;
        let monomorphs = vec![vec!["String".to_string()], vec!["std::string::String".to_string()]];
        let lowered = lower_module("probe", &[ty, constructor], &[], &monomorphs);
        let classes = class_declarations(&lowered.opaques, &lowered.fns, &lowered.enums, &lowered.structs);
        assert!(classes.contains("export class Style {"), "{classes}");
        assert!(!classes.contains("export class StyleString"), "{classes}");
    }

    #[test]
    fn trait_methods_call_through_the_concrete_impl_path() {
        let mut ty = item("Counter", Vec::new(), None);
        ty.path = vec!["Counter".to_string()];
        ty.shape = Some(TypeShape::Struct {
            type_params: Vec::new(),
            fields: Vec::new(),
            all_public: false,
        });
        let mut method = item(
            "describe",
            vec![("self".to_string(), RnxTy::Ref { mutable: false, inner: Box::new(named("Self")) })],
            Some(named("String")),
        );
        method.kind = RustItemKind::Method;
        method.owner = Some("Counter".to_string());
        method.impl_trait = Some("probe::Describe".to_string());
        method.path = vec!["Counter".to_string()];
        let lowered = lower_module("probe", &[ty, method], &[], &[]);
        let f = lowered.fns.iter().find(|f| f.rnx_name == "describe").unwrap();
        assert!(f.bridge_code.contains("<crate::probe::Counter as probe::Describe>::describe"), "{}", f.bridge_code);
    }

    #[test]
    fn reexported_trait_method_uses_the_defining_crate_path() {
        let mut window = item("Window", Vec::new(), None);
        window.kind = RustItemKind::Struct;
        window.path = vec!["Window".to_string()];
        window.shape = Some(TypeShape::Struct {
            type_params: Vec::new(),
            fields: Vec::new(),
            all_public: false,
        });
        let mut handle = item("RawWindowHandle", Vec::new(), None);
        handle.kind = RustItemKind::Struct;
        handle.path = vec!["RawWindowHandle".to_string()];
        handle.shape = Some(TypeShape::Struct {
            type_params: Vec::new(),
            fields: Vec::new(),
            all_public: false,
        });
        let mut method = item(
            "raw_window_handle",
            vec![("self".to_string(), RnxTy::Ref { mutable: false, inner: Box::new(named("Self")) })],
            Some(named("RawWindowHandle")),
        );
        method.kind = RustItemKind::Method;
        method.owner = Some("Window".to_string());
        method.impl_trait = Some("HasRawWindowHandle".to_string());
        method.path = vec!["Window".to_string()];
        let def = TraitDef {
            crate_name: Some("raw_window_handle".to_string()),
            name: "HasRawWindowHandle".to_string(),
            path: vec!["HasRawWindowHandle".to_string()],
            rust_path: "crate::raw_window_handle::HasRawWindowHandle".to_string(),
            type_params: Vec::new(),
            type_param_defaults: Vec::new(),
            lifetimes: 0,
            methods: Vec::new(),
            supertraits: Vec::new(),
            doc: String::new(),
        };
        let lowered = lower_module("winit", &[window, handle, method], &[def], &[]);
        assert!(lowered.unsupported.is_empty(), "{:?}", lowered.unsupported);
        let f = lowered.fns.iter().find(|f| f.rnx_name == "rawWindowHandle").unwrap();
        assert!(
            f.bridge_code.contains("<crate::winit::Window as crate::raw_window_handle::HasRawWindowHandle>::raw_window_handle"),
            "{}",
            f.bridge_code
        );
    }

    #[test]
    fn facade_params_sharing_a_type_name_are_not_type_params() {
        let mut ty = item("Counting", Vec::new(), None);
        ty.path = vec!["Counting".to_string()];
        ty.shape = Some(TypeShape::Struct {
            type_params: vec!["T".to_string()],
            fields: Vec::new(),
            all_public: false,
        });
        let mut constructor = item("new", vec![("value".to_string(), named("T"))], Some(named("Self")));
        constructor.kind = RustItemKind::Method;
        constructor.owner = Some("Counting".to_string());
        constructor.path = vec!["Counting".to_string()];
        constructor.type_params = vec!["T".to_string()];
        constructor.is_generic = true;
        let mut method = item(
            "scale",
            vec![
                ("self".to_string(), RnxTy::Ref { mutable: false, inner: Box::new(named("Self")) }),
                ("factor".to_string(), RnxTy::I32),
                ("value".to_string(), named("T")),
            ],
            Some(RnxTy::I32),
        );
        method.kind = RustItemKind::Method;
        method.owner = Some("Counting".to_string());
        method.path = vec!["Counting".to_string()];
        method.type_params = vec!["T".to_string()];
        method.is_generic = true;
        let monomorphs = vec![vec!["i32".to_string()], vec!["f64".to_string()]];
        let lowered = lower_module("probe", &[ty, constructor, method], &[], &monomorphs);
        let classes = class_declarations(&lowered.opaques, &lowered.fns, &lowered.enums, &lowered.structs);
        assert!(classes.contains("fn scale(factor: Int, value: T): Int {"), "{classes}");
        assert!(!classes.contains("fn scale(factor: T,"), "{classes}");
        let scale = lowered.fns.iter().find(|f| f.rnx_name == "scale" && f.facade_type_params.contains_key("value")).unwrap();
        assert_eq!(scale.facade_type_params.get("factor"), None);
        assert_eq!(scale.facade_type_params.get("value"), Some(&0));
        assert_eq!(scale.facade_result_type_param, None);
    }

    #[test]
    fn integer_monomorphs_sharing_a_type_name_stay_erased() {
        let mut ty = item("Counting", Vec::new(), None);
        ty.path = vec!["Counting".to_string()];
        ty.shape = Some(TypeShape::Struct {
            type_params: vec!["T".to_string()],
            fields: Vec::new(),
            all_public: false,
        });
        let mut constructor = item("new", vec![("value".to_string(), named("T"))], Some(named("Self")));
        constructor.kind = RustItemKind::Method;
        constructor.owner = Some("Counting".to_string());
        constructor.path = vec!["Counting".to_string()];
        constructor.type_params = vec!["T".to_string()];
        constructor.is_generic = true;
        let monomorphs = vec![vec!["i64".to_string()], vec!["isize".to_string()]];
        let lowered = lower_module("probe", &[ty, constructor], &[], &monomorphs);
        let classes = class_declarations(&lowered.opaques, &lowered.fns, &lowered.enums, &lowered.structs);
        assert!(classes.contains("export class Counting<T> {"), "{classes}");
        assert!(!classes.contains("export class CountingInt64 {"), "{classes}");
        let unsupported = facade_specialization_unsupported(&lowered.opaques);
        assert_eq!(unsupported.len(), 2, "{unsupported:?}");
        assert!(unsupported.iter().all(|item| item.reason.contains("map to rnx type `Int64`")));
    }

    #[test]
    fn facade_opaque_results_attach_the_variant_tag() {
        let mut ty = item("Counting", Vec::new(), None);
        ty.path = vec!["Counting".to_string()];
        ty.shape = Some(TypeShape::Struct {
            type_params: vec!["T".to_string()],
            fields: Vec::new(),
            all_public: false,
        });
        ty.generic_lifetimes = 1;
        let mut duplicate = item(
            "duplicate",
            vec![("self".to_string(), RnxTy::Ref { mutable: false, inner: Box::new(named("Self")) })],
            Some(named("Self")),
        );
        duplicate.kind = RustItemKind::Method;
        duplicate.owner = Some("Counting".to_string());
        duplicate.path = vec!["Counting".to_string()];
        duplicate.type_params = vec!["T".to_string()];
        duplicate.generic_lifetimes = 1;
        duplicate.is_generic = true;
        let monomorphs = vec![vec!["i32".to_string()], vec!["f64".to_string()]];
        let lowered = lower_module("probe", &[ty, duplicate], &[], &monomorphs);
        assert!(lowered.unsupported.is_empty(), "{:?}", lowered.unsupported);
        let duplicate_fns: Vec<&BridgeFn> = lowered
            .fns
            .iter()
            .filter(|f| f.rnx_name == "duplicate")
            .collect();
        assert_eq!(duplicate_fns.len(), 2);
        let i32 = duplicate_fns.iter().find(|f| f.symbol.ends_with("duplicateI32")).unwrap();
        let f64 = duplicate_fns.iter().find(|f| f.symbol.ends_with("duplicateF64")).unwrap();
        assert!(i32.wrapper_body.contains("CountingInt32.wrap(result)"), "{}", i32.wrapper_body);
        assert!(f64.wrapper_body.contains("CountingFloat.wrap(result)"), "{}", f64.wrapper_body);
        assert!(i32.wrapper_body.contains("fn duplicate(): CountingInt32"), "{}", i32.wrapper_body);
    }

    #[test]
    fn method_level_type_parameter_uses_a_declared_monomorph() {
        let mut ty = item("Counter", Vec::new(), None);
        ty.typed_signature = None;
        ty.path = vec!["Counter".to_string()];
        ty.shape = Some(TypeShape::Struct {
            type_params: Vec::new(),
            fields: Vec::new(),
            all_public: false,
        });
        let mut method = item(
            "convert",
            vec![
                ("self".to_string(), RnxTy::Ref { mutable: false, inner: Box::new(named("Self")) }),
                ("value".to_string(), named("U")),
            ],
            Some(named("U")),
        );
        method.kind = RustItemKind::Method;
        method.owner = Some("Counter".to_string());
        method.path = vec!["Counter".to_string()];
        method.fn_type_params = vec!["U".to_string()];
        method.is_generic = true;
        let lowered = lower_module("probe", &[ty, method], &[], &[vec!["i32".to_string()]]);
        assert!(lowered.unsupported.is_empty(), "{:?}", lowered.unsupported);
        let f = lowered.fns.iter().find(|entry| entry.rnx_name == "convert").unwrap();
        assert!(f.bridge_code.contains("crate::probe::Counter::convert::<i32>"), "{}", f.bridge_code);
        assert!(f.wrapper_body.contains("fn convert(value: Int): Int"), "{}", f.wrapper_body);
    }

    #[test]
    fn generic_impl_without_monomorphs_is_reported() {
        let mut method = item("reserve", vec![("self".to_string(), RnxTy::Ref {
            mutable: true, inner: Box::new(named("Self")),
        })], None);
        method.kind = RustItemKind::Method;
        method.owner = Some("Builder".to_string());
        method.path = vec!["probe".to_string(), "Builder".to_string()];
        method.type_params = vec!["B".to_string()];
        method.is_generic = true;
        let (_, unsupported) = lower_items("probe", &[method], &[]);
        assert_eq!(unsupported.len(), 1);
        assert!(unsupported[0].reason.contains("needs monomorphs for type parameters B"), "{unsupported:?}");
    }

    #[test]
    fn result_returns_and_params_use_tag_and_payload_slots() {
        let result_ty = RnxTy::Result(Box::new(RnxTy::I64), Box::new(RnxTy::I64));
        let items = vec![
            item("divide", vec![("a".into(), RnxTy::I64), ("b".into(), RnxTy::I64)], Some(result_ty.clone())),
            item("unwrap_divide", vec![("r".into(), result_ty)], Some(RnxTy::I64)),
        ];
        let (fns, unsupported) = lower_items("probe", &items, &[]);
        assert!(unsupported.is_empty(), "{unsupported:?}");
        let ret = fns.iter().find(|f| f.rnx_name == "divide").unwrap();
        assert!(ret.import_line.contains("out_slots: Int"), "{}", ret.import_line);
        assert!(ret.bridge_code.contains("rnx_bytes_data(out_slots as *mut u8) as *mut i64"));
        assert!(ret.bridge_code.contains("std::result::Result::Ok"));
        assert!(ret.wrapper_body.contains("fn divide(a: Int, b: Int): Result<Int, Int>"), "{}", ret.wrapper_body);
        assert!(ret.wrapper_body.contains("Result.Ok(out_slots.readInt64LE(0))"));
        let param = fns.iter().find(|f| f.rnx_name == "unwrapDivide").unwrap();
        assert!(param.import_line.contains("r_tag: Int"), "{}", param.import_line);
        assert!(param.wrapper_body.contains("case .Ok(__p0): 0,"), "{}", param.wrapper_body);
        assert!(param.bridge_code.contains("std::result::Result::Err"));
    }

    #[test]
    fn numeric_slice_returns_a_buffer_view() {
        let items = vec![item("plane", vec![("index".into(), RnxTy::I64)], Some(slice_of(RnxTy::U8)))];
        let (fns, unsupported) = lower_items("probe", &items, &[]);
        assert!(unsupported.is_empty(), "{unsupported:?}");
        let f = &fns[0];
        assert!(f.wrapper_body.contains("fn plane(index: Int): UInt8View"), "{}", f.wrapper_body);
        assert!(f.bridge_code.contains("value.as_ptr() as *const u8"), "{}", f.bridge_code);
    }

    #[test]
    fn result_with_opaque_payload_keeps_the_class_type() {
        let opaques = BTreeMap::from([
            ("DecoderString".to_string(), opaque_info("DecoderString", "Decoder", 0)),
            ("DecoderError".to_string(), opaque_info("DecoderError", "DecoderError", 0)),
        ]);
        let ty = RnxTy::Result(
            Box::new(named("DecoderString")),
            Box::new(named("DecoderError")),
        );
        let layout = result_layout(
            &ty, &BTreeMap::new(), &BTreeMap::new(), &opaques, &BTreeSet::new(), &[],
        ).unwrap();
        assert_eq!(layout.rnx_type, "Result<DecoderString, DecoderError>");
        assert!(matches!(layout.kind, ResultKind::Tagged(_)));
    }

    #[test]
    fn nested_result_payloads_flatten_into_slot_buffers() {
        let inner = RnxTy::Result(Box::new(RnxTy::I32), Box::new(RnxTy::I32));
        let outer = RnxTy::Result(Box::new(inner), Box::new(RnxTy::I32));
        let items = vec![item("nest", vec![("flag".into(), RnxTy::Bool)], Some(outer))];
        let (fns, unsupported) = lower_items("probe", &items, &[]);
        assert!(unsupported.is_empty(), "{unsupported:?}");
        let f = &fns[0];
        assert!(f.wrapper_body.contains("fn nest(flag: Bool): Result<Result<Int, Int>, Int>"), "{}", f.wrapper_body);
        assert!(f.wrapper_body.contains("let out_slots = ByteBuffer.allocate(16)"), "{}", f.wrapper_body);
        assert!(f.bridge_code.contains("*slots.add(0) = 0"), "{}", f.bridge_code);
        assert!(f.bridge_code.contains("*slots.add(1) = (__v0_0) as i64"), "{}", f.bridge_code);
        assert!(f.wrapper_body.contains("let __v0_0_tag = out_slots.readInt64LE(0)"), "{}", f.wrapper_body);
        assert!(f.wrapper_body.contains("if __v0_0_tag == 1"), "{}", f.wrapper_body);
        assert!(f.wrapper_body.contains("__v0_0 = Result.Err(out_slots.readInt64LE(8))"), "{}", f.wrapper_body);
        assert!(f.wrapper_body.contains("return Result.Ok(__v0_0)"), "{}", f.wrapper_body);
    }

    #[test]
    fn struct_fields_lower_views_and_opaque_handles() {
        let mut packet = item("Packet", Vec::new(), None);
        packet.kind = RustItemKind::Struct;
        packet.path = vec!["Packet".to_string()];
        packet.shape = Some(TypeShape::Struct {
            type_params: Vec::new(),
            fields: vec![
                ("count".to_string(), RnxTy::I32),
                ("data".to_string(), slice_of(RnxTy::U8)),
                ("owner".to_string(), RnxTy::Named { path: vec!["crate".to_string(), "probe".to_string(), "Handle".to_string()], args: Vec::new() }),
            ],
            all_public: true,
        });
        let mut handle = item("Handle", Vec::new(), None);
        handle.kind = RustItemKind::Struct;
        handle.path = vec!["Handle".to_string()];
        handle.shape = Some(TypeShape::Struct {
            type_params: Vec::new(),
            fields: Vec::new(),
            all_public: false,
        });
        let consume = item("consume", vec![("packet".to_string(), named("Packet"))], Some(RnxTy::I32));
        let items = vec![packet, handle, consume];
        let (structs, unsupported) = collect_structs("probe", &items, &[], &BTreeMap::new());
        assert!(unsupported.is_empty(), "{unsupported:?}");
        let fields = &structs["Packet"].fields;
        assert_eq!(fields.len(), 3);
        assert_eq!(fields[0].rnx_type, "Int");
        assert_eq!(fields[1].rnx_type, "UInt8View");
        assert!(matches!(fields[1].kind, StructFieldKind::View { owned: false, .. }));
        assert_eq!(fields[2].rnx_type, "Handle");
        assert!(matches!(fields[2].kind, StructFieldKind::Opaque { .. }));
        let declarations = type_declarations(&structs, &BTreeMap::new(), &BTreeMap::new());
        assert!(declarations.contains("let count: Int"), "{declarations}");
        assert!(declarations.contains("let data: UInt8View"), "{declarations}");
        assert!(declarations.contains("let owner: Handle"), "{declarations}");
        let (fns, _) = lower_items("probe", &items, &[]);
        let consume_fn = fns.iter().find(|f| f.rnx_name == "consume").unwrap();
        assert!(consume_fn.wrapper_body.contains("packet.data.handle()"), "{}", consume_fn.wrapper_body);
        assert!(consume_fn.wrapper_body.contains("packet.owner.handle"), "{}", consume_fn.wrapper_body);
        assert!(consume_fn.bridge_code.contains("std::ptr::read((packet_owner as usize) as *const crate::probe::Handle)"), "{}", consume_fn.bridge_code);
        assert!(consume_fn.buffer_types.contains(&"UInt8View".to_string()), "{:?}", consume_fn.buffer_types);
    }

    #[test]
    fn borrowed_opaque_struct_fields_lower_to_handles() {
        let mut packet = item("Packet", Vec::new(), None);
        packet.kind = RustItemKind::Struct;
        packet.path = vec!["Packet".to_string()];
        packet.shape = Some(TypeShape::Struct {
            type_params: Vec::new(),
            fields: vec![
                ("owner".to_string(), RnxTy::Ref { mutable: false, inner: Box::new(named("Handle")) }),
            ],
            all_public: true,
        });
        let mut handle = item("Handle", Vec::new(), None);
        handle.kind = RustItemKind::Struct;
        handle.path = vec!["Handle".to_string()];
        handle.shape = Some(TypeShape::Struct {
            type_params: Vec::new(),
            fields: Vec::new(),
            all_public: false,
        });
        let consume = item("consume", vec![("packet".to_string(), named("Packet"))], Some(RnxTy::I32));
        let items = vec![packet, handle, consume];
        let (structs, unsupported) = collect_structs("probe", &items, &[], &BTreeMap::new());
        assert!(unsupported.is_empty(), "{unsupported:?}");
        let fields = &structs["Packet"].fields;
        assert_eq!(fields.len(), 1);
        assert_eq!(fields[0].rnx_type, "Handle");
        assert!(matches!(fields[0].kind, StructFieldKind::BorrowedOpaque { .. }));
        let (fns, _) = lower_items("probe", &items, &[]);
        let consume_fn = fns.iter().find(|f| f.rnx_name == "consume").unwrap();
        assert!(consume_fn.bridge_code.contains("&*((packet_owner as usize) as *const crate::probe::Handle)"), "{}", consume_fn.bridge_code);
    }

    #[test]
    fn optional_borrowed_string_struct_fields_keep_the_buffer_alive() {
        let mut descriptor = item("Descriptor", Vec::new(), None);
        descriptor.kind = RustItemKind::Struct;
        descriptor.path = vec!["Descriptor".to_string()];
        descriptor.shape = Some(TypeShape::Struct {
            type_params: Vec::new(),
            fields: vec![
                ("label".to_string(), RnxTy::Option(Box::new(RnxTy::Ref {
                    mutable: false,
                    inner: Box::new(RnxTy::Str),
                }))),
            ],
            all_public: true,
        });
        let consume = item("consume", vec![("descriptor".to_string(), named("Descriptor"))], Some(RnxTy::I32));
        let items = vec![descriptor, consume];
        let (structs, unsupported) = collect_structs("probe", &items, &[], &BTreeMap::new());
        assert!(unsupported.is_empty(), "{unsupported:?}");
        let fields = &structs["Descriptor"].fields;
        assert_eq!(fields.len(), 1);
        assert!(matches!(&fields[0].kind, StructFieldKind::Optional { inner }
            if matches!(inner.as_ref(), StructFieldKind::BorrowedString)), "{:?}", fields[0].kind);
        let (fns, _) = lower_items("probe", &items, &[]);
        let consume_fn = fns.iter().find(|f| f.rnx_name == "consume").unwrap();
        assert!(consume_fn.bridge_code.contains("from_utf8_unchecked"), "{}", consume_fn.bridge_code);
        assert!(consume_fn.prelude_lines.iter().any(|line| line.contains("ByteBuffer.fromString")), "{:?}", consume_fn.prelude_lines);
    }

    #[test]
    fn nested_struct_fields_construct_recursively() {
        let mut inner = item("Inner", Vec::new(), None);
        inner.kind = RustItemKind::Struct;
        inner.path = vec!["Inner".to_string()];
        inner.shape = Some(TypeShape::Struct {
            type_params: Vec::new(),
            fields: vec![("x".to_string(), RnxTy::I32)],
            all_public: true,
        });
        let mut outer = item("Outer", Vec::new(), None);
        outer.kind = RustItemKind::Struct;
        outer.path = vec!["Outer".to_string()];
        outer.shape = Some(TypeShape::Struct {
            type_params: Vec::new(),
            fields: vec![("inner".to_string(), named("Inner"))],
            all_public: true,
        });
        let consume = item("consume", vec![("outer".to_string(), named("Outer"))], Some(RnxTy::I32));
        let items = vec![inner, outer, consume];
        let (structs, unsupported) = collect_structs("probe", &items, &[], &BTreeMap::new());
        assert!(unsupported.is_empty(), "{unsupported:?}");
        assert!(matches!(structs["Outer"].fields[0].kind, StructFieldKind::Struct { .. }));
        let (fns, _) = lower_items("probe", &items, &[]);
        let consume_fn = fns.iter().find(|f| f.rnx_name == "consume").unwrap();
        assert!(consume_fn.bridge_code.contains("crate::probe::Outer { inner: crate::probe::Inner { x:"), "{}", consume_fn.bridge_code);
    }

    #[test]
    fn by_value_opaque_param_is_invalidated_after_native_call() {
        let mut attrs = item("WindowAttributes", Vec::new(), None);
        attrs.kind = RustItemKind::Struct;
        attrs.path = vec!["WindowAttributes".to_string()];
        attrs.shape = Some(TypeShape::Struct {
            type_params: Vec::new(),
            fields: Vec::new(),
            all_public: false,
        });
        let mut el = item("ActiveEventLoop", Vec::new(), None);
        el.kind = RustItemKind::Struct;
        el.path = vec!["ActiveEventLoop".to_string()];
        el.shape = Some(TypeShape::Struct {
            type_params: Vec::new(),
            fields: Vec::new(),
            all_public: false,
        });
        let mut window = item("Window", Vec::new(), None);
        window.kind = RustItemKind::Struct;
        window.path = vec!["Window".to_string()];
        window.shape = Some(TypeShape::Struct {
            type_params: Vec::new(),
            fields: Vec::new(),
            all_public: false,
        });
        let mut create = item(
            "create_window",
            vec![
                ("self".to_string(), RnxTy::Ref { mutable: false, inner: Box::new(named("Self")) }),
                ("window_attributes".to_string(), named("WindowAttributes")),
            ],
            Some(named("Window")),
        );
        create.kind = RustItemKind::Method;
        create.owner = Some("ActiveEventLoop".to_string());
        create.path = vec!["ActiveEventLoop".to_string()];
        let lowered = lower_module("probe", &[attrs, el, window, create], &[], &[]);
        assert!(lowered.unsupported.is_empty(), "{:?}", lowered.unsupported);
        let call = lowered.fns.iter().find(|f| f.rnx_name == "createWindow").unwrap();
        assert!(call.bridge_code.contains("std::ptr::read((window_attributes as usize)"), "{}", call.bridge_code);
        assert!(call.wrapper_body.contains("window_attributes.handle = 0"), "{}", call.wrapper_body);
    }

    #[test]
    fn copy_opaque_param_keeps_its_handle_after_native_call() {
        let mut attrs = item("NodeId", Vec::new(), None);
        attrs.kind = RustItemKind::Struct;
        attrs.path = vec!["NodeId".to_string()];
        attrs.shape = Some(TypeShape::Struct {
            type_params: Vec::new(),
            fields: Vec::new(),
            all_public: false,
        });
        attrs.trait_impls = std::sync::Arc::new(BTreeSet::from([(
            "Copy".to_string(),
            "NodeId".to_string(),
        )]));
        let mut tree = item("Tree", Vec::new(), None);
        tree.kind = RustItemKind::Struct;
        tree.path = vec!["Tree".to_string()];
        tree.shape = Some(TypeShape::Struct {
            type_params: Vec::new(),
            fields: Vec::new(),
            all_public: false,
        });
        let mut add = item(
            "add_child",
            vec![
                ("self".to_string(), RnxTy::Ref { mutable: false, inner: Box::new(named("Self")) }),
                ("parent".to_string(), named("NodeId")),
            ],
            Some(RnxTy::I32),
        );
        add.kind = RustItemKind::Method;
        add.owner = Some("Tree".to_string());
        add.path = vec!["Tree".to_string()];
        let lowered = lower_module("probe", &[attrs, tree, add], &[], &[]);
        assert!(lowered.unsupported.is_empty(), "{:?}", lowered.unsupported);
        let call = lowered.fns.iter().find(|f| f.rnx_name == "addChild").unwrap();
        assert!(!call.wrapper_body.contains("parent.handle = 0"), "{}", call.wrapper_body);
    }

    #[test]
    fn keyword_struct_field_names_are_escaped_in_generated_rnx() {
        let guarded = value_struct("Guarded", vec![("guard".to_string(), RnxTy::I32)]);
        let items = vec![guarded.clone()];
        let (structs, unsupported) = collect_structs("probe", &items, &[], &BTreeMap::new());
        assert!(unsupported.is_empty(), "{unsupported:?}");
        let declarations = type_declarations(&structs, &BTreeMap::new(), &BTreeMap::new());
        assert!(declarations.contains("let guard_: Int"), "{}", declarations);
        assert!(!declarations.contains("let guard: Int"), "{}", declarations);
        let consume = item("consume", vec![("value".to_string(), named("Guarded"))], Some(RnxTy::I32));
        let (fns, _) = lower_items("probe", &[guarded, consume], &[]);
        assert!(fns[0].wrapper_body.contains("value.guard_"), "{}", fns[0].wrapper_body);
    }

    #[test]
    fn nested_borrowed_string_field_stays_borrowed_in_payload() {
        let mut inner = item("Inner", Vec::new(), None);
        inner.kind = RustItemKind::Struct;
        inner.path = vec!["Inner".to_string()];
        inner.shape = Some(TypeShape::Struct {
            type_params: Vec::new(),
            fields: vec![("name".to_string(), RnxTy::Ref {
                mutable: false, inner: Box::new(RnxTy::Str),
            })],
            all_public: true,
        });
        let mut outer = item("Outer", Vec::new(), None);
        outer.kind = RustItemKind::Struct;
        outer.path = vec!["Outer".to_string()];
        outer.shape = Some(TypeShape::Struct {
            type_params: Vec::new(),
            fields: vec![("inner".to_string(), named("Inner"))],
            all_public: true,
        });
        let consume = item("consume", vec![("outer".to_string(), named("Outer"))], Some(RnxTy::I32));
        let items = vec![inner, outer, consume];
        let (fns, unsupported) = lower_items("probe", &items, &[]);
        assert!(unsupported.is_empty(), "{unsupported:?}");
        let consume_fn = fns.iter().find(|f| f.rnx_name == "consume").unwrap();
        assert!(consume_fn.bridge_code.contains("from_utf8_unchecked"), "{}", consume_fn.bridge_code);
        assert!(!consume_fn.bridge_code.contains("name: String::from_utf8_lossy"), "{}", consume_fn.bridge_code);
    }

    #[test]
    fn optional_tuple_variant_is_emitted_in_enum_declaration() {
        let mut ime = item("Ime", Vec::new(), None);
        ime.kind = RustItemKind::Enum;
        ime.path = vec!["winit".to_string(), "event".to_string(), "Ime".to_string()];
        ime.shape = Some(TypeShape::Enum {
            type_params: Vec::new(),
            variants: vec![
                ("Enabled".to_string(), Vec::new()),
                ("Preedit".to_string(), vec![named("String"), RnxTy::Option(Box::new(RnxTy::Tuple(vec![RnxTy::Usize, RnxTy::Usize])))]),
                ("Commit".to_string(), vec![named("String")]),
            ],
            field_names: BTreeMap::new(),
        });
        let enums = collect_enums("winit", &[ime]);
        let decl = type_declarations(&BTreeMap::new(), &enums, &BTreeMap::new());
        assert!(decl.contains("Preedit(String, Tuple_Int_Int?)"), "{decl}");
    }

    #[test]
    fn borrowed_enum_keeps_canonical_name_and_structural_tuple_payload() {
        let mut ime = item("Ime", Vec::new(), None);
        ime.kind = RustItemKind::Enum;
        ime.path = vec!["winit".to_string(), "event".to_string(), "Ime".to_string()];
        ime.shape = Some(TypeShape::Enum {
            type_params: Vec::new(),
            variants: vec![
                ("Enabled".to_string(), Vec::new()),
                ("Preedit".to_string(), vec![named("String"), RnxTy::Option(Box::new(RnxTy::Tuple(vec![RnxTy::Usize, RnxTy::Usize])))]),
            ],
            field_names: BTreeMap::new(),
        });
        let mut info = collect_enums("winit", &[ime]).remove("Ime").unwrap();
        info.rnx_name = "WinitIme".to_string();
        let shared = BTreeMap::from([("WinitIme".to_string(), info)]);
        let call = item("use_ime", vec![("event".to_string(), named("WinitIme"))], Some(RnxTy::I32));
        let lowered = lower_module_with_shared_enums(
            "accesskit_winit", &[call], &[], &[], false, false, None,
            &BTreeMap::new(), &BTreeMap::new(), &BTreeMap::new(), &BTreeSet::new(),
            &BTreeMap::new(), &BTreeMap::new(), &shared, &BTreeSet::new(),
            &BTreeMap::new(), &BTreeMap::new(),
        );
        let declarations = type_declarations(&lowered.structs, &lowered.enums, &lowered.opaques);
        assert!(declarations.contains("pub enum WinitIme"), "{declarations}");
        assert!(declarations.contains("Preedit(String, Tuple_Int_Int?)"), "{declarations}");
        assert!(!declarations.contains("AccesskitWinitTuple_Int_Int"), "{declarations}");
        let body = lowered.fns.iter().map(|function| function.wrapper_body.as_str())
            .collect::<Vec<_>>().join("\n");
        assert!(body.contains("event: WinitIme"), "{body}");
    }

    #[test]
    fn optional_tuple_payload_lowers_to_tagged_slots() {
        let tuple = RnxTy::Tuple(vec![RnxTy::Usize, RnxTy::Usize]);
        let ty = RnxTy::Option(Box::new(tuple));
        let layout = payload_layout(&ty, &BTreeMap::new(), &BTreeMap::new(), &BTreeMap::new(), &BTreeSet::new(), 0)
            .expect("Option<(usize, usize)> lowers");
        assert!(matches!(layout.kind, PayloadKind::Tagged { .. }), "{:?}", layout.kind);
        assert_eq!(payload_slot_count(&layout.kind), 3);
        assert_eq!(payload_rnx_type(&ty, None).as_deref(), Some("Tuple_Int_Int?"));
    }

    #[test]
    fn optional_payload_struct_fields_use_the_tagged_buffer() {
        let mut inner = item("Inner", Vec::new(), None);
        inner.kind = RustItemKind::Struct;
        inner.path = vec!["Inner".to_string()];
        inner.shape = Some(TypeShape::Struct {
            type_params: Vec::new(),
            fields: vec![("x".to_string(), RnxTy::I32), ("y".to_string(), RnxTy::I32)],
            all_public: true,
        });
        let mut outer = item("Outer", Vec::new(), None);
        outer.kind = RustItemKind::Struct;
        outer.path = vec!["Outer".to_string()];
        outer.shape = Some(TypeShape::Struct {
            type_params: Vec::new(),
            fields: vec![("inner".to_string(), RnxTy::Option(Box::new(named("Inner"))))],
            all_public: true,
        });
        let consume = item("consume", vec![("outer".to_string(), named("Outer"))], Some(RnxTy::I32));
        let items = vec![inner, outer, consume];
        let (structs, unsupported) = collect_structs("probe", &items, &[], &BTreeMap::new());
        assert!(unsupported.is_empty(), "{unsupported:?}");
        assert!(matches!(structs["Outer"].fields[0].kind, StructFieldKind::Optional { .. }));
        let (fns, _) = lower_items("probe", &items, &[]);
        let consume_fn = fns.iter().find(|f| f.rnx_name == "consume").unwrap();
        assert!(consume_fn.bridge_code.contains("if outer_inner_tag == 0 { None } else { Some("), "{}", consume_fn.bridge_code);
        assert!(consume_fn.wrapper_body.contains("if outer.inner != null { outer_inner_tag = 1 }"), "{}", consume_fn.wrapper_body);
        assert!(consume_fn.bridge_code.contains("crate::probe::Inner"), "{}", consume_fn.bridge_code);
    }

    #[test]
    fn optional_enum_with_payload_fields_uses_a_null_check() {
        let mut format = item("Format", Vec::new(), None);
        format.kind = RustItemKind::Enum;
        format.path = vec!["Format".to_string()];
        format.shape = Some(TypeShape::Enum {
            type_params: Vec::new(),
            variants: vec![
                ("Rgba".to_string(), Vec::new()),
                ("Astc".to_string(), vec![RnxTy::I32, RnxTy::I32]),
            ],
            field_names: BTreeMap::new(),
        });
        let mut desc = item("Desc", Vec::new(), None);
        desc.kind = RustItemKind::Struct;
        desc.path = vec!["Desc".to_string()];
        desc.shape = Some(TypeShape::Struct {
            type_params: Vec::new(),
            fields: vec![("format".to_string(), RnxTy::Option(Box::new(named("Format"))))],
            all_public: true,
        });
        let consume = item("consume", vec![("desc".to_string(), named("Desc"))], Some(RnxTy::I32));
        let items = vec![format, desc, consume];
        let (structs, unsupported) = collect_structs("probe", &items, &[], &BTreeMap::new());
        assert!(unsupported.is_empty(), "{unsupported:?}");
        assert_eq!(structs["Desc"].fields[0].rnx_type, "Format?");
        let (fns, _) = lower_items("probe", &items, &[]);
        let consume_fn = fns.iter().find(|f| f.rnx_name == "consume").unwrap();
        assert!(!consume_fn.wrapper_body.contains("case .Some"), "{}", consume_fn.wrapper_body);
        assert!(consume_fn.wrapper_body.contains("if desc.format != null"), "{}", consume_fn.wrapper_body);
        assert!(consume_fn.bridge_code.contains("if desc_format_tag == 0 { None } else { Some("), "{}", consume_fn.bridge_code);
    }

    #[test]
    fn string_pair_slice_fields_keep_element_buffers_alive() {
        let mut options = item("Options", Vec::new(), None);
        options.kind = RustItemKind::Struct;
        options.path = vec!["Options".to_string()];
        options.shape = Some(TypeShape::Struct {
            type_params: Vec::new(),
            fields: vec![
                ("constants".to_string(), RnxTy::Ref {
                    mutable: false,
                    inner: Box::new(RnxTy::Slice(Box::new(RnxTy::Tuple(vec![
                        RnxTy::Ref { mutable: false, inner: Box::new(RnxTy::Str) },
                        RnxTy::F64,
                    ])))),
                }),
            ],
            all_public: true,
        });
        let consume = item("consume", vec![("options".to_string(), named("Options"))], Some(RnxTy::I32));
        let items = vec![options, consume];
        let (structs, unsupported) = collect_structs("probe", &items, &[], &BTreeMap::new());
        assert!(unsupported.is_empty(), "{unsupported:?}");
        assert!(matches!(structs["Options"].fields[0].kind, StructFieldKind::StringPairSlice { .. }));
        assert_eq!(structs["Options"].fields[0].rnx_type, "Array<Tuple_String_Float>");
        let (fns, _) = lower_items("probe", &items, &[]);
        let consume_fn = fns.iter().find(|f| f.rnx_name == "consume").unwrap();
        assert!(consume_fn.bridge_code.contains("from_utf8_unchecked"), "{}", consume_fn.bridge_code);
        assert!(consume_fn.bridge_code.contains("f64::from_bits"), "{}", consume_fn.bridge_code);
        assert!(consume_fn.prelude_lines.iter().any(|line| line.contains("Array<ByteBuffer>")), "{:?}", consume_fn.prelude_lines);
        assert!(consume_fn.prelude_lines.iter().any(|line| line.contains("ByteBuffer.fromString")), "{:?}", consume_fn.prelude_lines);
    }

    #[test]
    fn struct_fields_with_unlowerable_types_are_reported() {
        let mut shape = item("Bad", Vec::new(), None);
        shape.kind = RustItemKind::Struct;
        shape.path = vec!["Bad".to_string()];
        shape.shape = Some(TypeShape::Struct {
            type_params: Vec::new(),
            fields: vec![("value".to_string(), RnxTy::Vec(Box::new(named("Widget"))))],
            all_public: true,
        });
        let (_, unsupported) = collect_structs("probe", &[shape], &[], &BTreeMap::new());
        assert_eq!(unsupported.len(), 1, "{unsupported:?}");
        assert!(unsupported[0].reason.contains("field `value` has type Vec<Widget>"), "{unsupported:?}");
    }

    #[test]
    fn optional_scalar_struct_field_uses_two_slots() {
        let mut shape = item("MaybeValue", Vec::new(), None);
        shape.kind = RustItemKind::Struct;
        shape.path = vec!["MaybeValue".to_string()];
        shape.shape = Some(TypeShape::Struct {
            type_params: Vec::new(),
            fields: vec![("value".to_string(), RnxTy::Option(Box::new(RnxTy::I32)))],
            all_public: true,
        });
        let (structs, unsupported) = collect_structs("probe", &[shape.clone()], &[], &BTreeMap::new());
        assert!(unsupported.is_empty(), "{unsupported:?}");
        let fields = &structs["MaybeValue"].fields;
        assert_eq!(fields.len(), 1);
        assert_eq!(fields[0].rnx_type, "Int?");
        assert!(matches!(fields[0].kind, StructFieldKind::Optional { .. }));
        let declarations = type_declarations(&structs, &BTreeMap::new(), &BTreeMap::new());
        assert!(declarations.contains("let value: Int?"), "{declarations}");

        let read = item("read", vec![("input".into(), named("MaybeValue"))], Some(RnxTy::I32));
        let (fns, unsupported) = lower_items("probe", &[shape.clone(), read], &[]);
        assert!(unsupported.is_empty(), "{unsupported:?}");
        let f = fns.iter().find(|entry| entry.rnx_name == "read").unwrap();
        assert!(f.wrapper_body.contains("if input.value != null { input_value_tag = 1 }"), "{}", f.wrapper_body);
        assert!(f.wrapper_body.contains("input_value_bits = input.value"), "{}", f.wrapper_body);
        assert!(f.bridge_code.contains("if input_value_tag == 0 { None } else { Some((input_value_bits) as i32) }"), "{}", f.bridge_code);
        assert!(!f.bridge_code.contains("rnx_bytes_data"), "{}", f.bridge_code);

        let make = item("make", Vec::new(), Some(named("MaybeValue")));
        let (fns, unsupported) = lower_items("probe", &[shape, make], &[]);
        assert!(unsupported.is_empty(), "{unsupported:?}");
        let f = fns.iter().find(|entry| entry.rnx_name == "make").unwrap();
        assert!(f.bridge_code.contains("match value.value { None => { *slots.add(0) = 0; *slots.add(1) = 0 }"), "{}", f.bridge_code);
        assert!(f.bridge_code.contains("Some(value_value_v) => { *slots.add(0) = 1; *slots.add(1) = (value_value_v) as i64; }"), "{}", f.bridge_code);
    }

    #[test]
    fn optional_enum_struct_field_uses_two_slots() {
        let mut force = item("Force", Vec::new(), None);
        force.kind = RustItemKind::Enum;
        force.path = vec!["Force".to_string()];
        force.shape = Some(TypeShape::Enum {
            type_params: Vec::new(),
            variants: vec![("Soft".to_string(), Vec::new()), ("Hard".to_string(), Vec::new())],
            field_names: BTreeMap::new(),
        });
        let mut touch = item("Touch", Vec::new(), None);
        touch.kind = RustItemKind::Struct;
        touch.path = vec!["Touch".to_string()];
        touch.shape = Some(TypeShape::Struct {
            type_params: Vec::new(),
            fields: vec![("force".to_string(), RnxTy::Option(Box::new(named("Force"))))],
            all_public: true,
        });
        let (structs, unsupported) = collect_structs("probe", &[force.clone(), touch.clone()], &[], &BTreeMap::new());
        assert!(unsupported.is_empty(), "{unsupported:?}");
        assert_eq!(structs["Touch"].fields[0].rnx_type, "Force?");

        let read = item("read", vec![("touch".into(), named("Touch"))], Some(RnxTy::I32));
        let (fns, unsupported) = lower_items("probe", &[force, touch, read], &[]);
        assert!(unsupported.is_empty(), "{unsupported:?}");
        let f = fns.iter().find(|entry| entry.rnx_name == "read").unwrap();
        assert!(f.wrapper_body.contains("if touch.force != null { touch_force_tag = 1 }"), "{}", f.wrapper_body);
        assert!(f.wrapper_body.contains("switch (touch.force)"), "{}", f.wrapper_body);
        assert!(f.bridge_code.contains("if touch_force_tag == 0 { None } else { Some(match (touch_force_bits)"), "{}", f.bridge_code);
        assert!(f.bridge_code.contains("Force::Soft"), "{}", f.bridge_code);
        assert!(!f.bridge_code.contains("rnx_bytes_data"), "{}", f.bridge_code);
    }

    #[test]
    fn optional_field_with_multi_slot_inner_stays_unsupported() {
        let mut shape = item("Bad", Vec::new(), None);
        shape.kind = RustItemKind::Struct;
        shape.path = vec!["Bad".to_string()];
        shape.shape = Some(TypeShape::Struct {
            type_params: Vec::new(),
            fields: vec![("value".to_string(), RnxTy::Option(Box::new(RnxTy::Result(
                Box::new(RnxTy::I32), Box::new(RnxTy::I32),
            ))))],
            all_public: true,
        });
        let (_, unsupported) = collect_structs("probe", &[shape], &[], &BTreeMap::new());
        assert_eq!(unsupported.len(), 1, "{unsupported:?}");
        assert!(unsupported[0].reason.contains("field `value` has type Option<Result<I32, I32>>"), "{unsupported:?}");
    }

    #[test]
    fn nested_result_parameters_flatten_into_out_slots() {
        let inner = RnxTy::Result(Box::new(RnxTy::I32), Box::new(RnxTy::I32));
        let outer = RnxTy::Result(Box::new(inner), Box::new(RnxTy::I32));
        let items = vec![item("unnest", vec![("value".into(), outer)], Some(RnxTy::I32))];
        let (fns, unsupported) = lower_items("probe", &items, &[]);
        assert!(unsupported.is_empty(), "{unsupported:?}");
        let f = fns.iter().find(|entry| entry.rnx_name == "unnest").unwrap();
        assert!(f.import_line.contains("value_slots: Int"), "{}", f.import_line);
        assert!(f.wrapper_body.contains("fn unnest(value: Result<Result<Int, Int>, Int>): Int"), "{}", f.wrapper_body);
        assert!(f.wrapper_body.contains("let value_slots = ByteBuffer.allocate(8)"), "{}", f.wrapper_body);
        assert!(f.bridge_code.contains("rnx_bytes_data(value_slots as *mut u8) as *mut i64"), "{}", f.bridge_code);
        assert!(f.bridge_code.contains("match value_tag"), "{}", f.bridge_code);
    }

    #[test]
    fn tagged_string_parameter_uses_out_slots() {
        let value = RnxTy::Result(Box::new(RnxTy::Str), Box::new(RnxTy::I32));
        let items = vec![item("describe", vec![("value".into(), value)], Some(RnxTy::I32))];
        let (fns, unsupported) = lower_items("probe", &items, &[]);
        assert!(unsupported.is_empty(), "{unsupported:?}");
        let f = &fns[0];
        assert!(f.wrapper_body.contains("fn describe(value: Result<String, Int>): Int"), "{}", f.wrapper_body);
        assert!(f.wrapper_body.contains("ByteBuffer.fromString("), "{}", f.wrapper_body);
        assert!(f.wrapper_body.contains("value_slots.writeInt64LE"), "{}", f.wrapper_body);
        assert!(f.bridge_code.contains("std::result::Result::Ok(String::from_utf8_lossy"), "{}", f.bridge_code);
        assert!(f.buffer_types.contains(&"ByteBuffer".to_string()));
    }

    #[test]
    fn tagged_struct_parameter_uses_out_slots() {
        let mut shape = item("LineData", Vec::new(), None);
        shape.kind = RustItemKind::Struct;
        shape.path = vec!["LineData".to_string()];
        shape.shape = Some(TypeShape::Struct {
            type_params: Vec::new(),
            fields: vec![("advance".to_string(), RnxTy::F64), ("lines".to_string(), RnxTy::I32)],
            all_public: true,
        });
        let value = RnxTy::Result(Box::new(named("LineData")), Box::new(RnxTy::I32));
        let items = vec![shape, item("consume", vec![("value".into(), value)], Some(RnxTy::I32))];
        let (fns, unsupported) = lower_items("probe", &items, &[]);
        assert!(unsupported.is_empty(), "{unsupported:?}");
        let f = fns.iter().find(|entry| entry.rnx_name == "consume").unwrap();
        assert!(f.wrapper_body.contains("fn consume(value: Result<LineData, Int>): Int"), "{}", f.wrapper_body);
        assert!(f.wrapper_body.contains("value_slots.writeInt64LE"), "{}", f.wrapper_body);
        assert!(f.bridge_code.contains("crate::probe::LineData {"), "{}", f.bridge_code);
    }

    #[test]
    fn tagged_nested_result_parameter_carries_string_payload() {
        let inner = RnxTy::Result(Box::new(RnxTy::Str), Box::new(RnxTy::I32));
        let outer = RnxTy::Result(Box::new(inner), Box::new(RnxTy::I32));
        let items = vec![item("read", vec![("value".into(), outer)], Some(RnxTy::I32))];
        let (fns, unsupported) = lower_items("probe", &items, &[]);
        assert!(unsupported.is_empty(), "{unsupported:?}");
        let f = &fns[0];
        assert!(f.wrapper_body.contains("fn read(value: Result<Result<String, Int>, Int>): Int"), "{}", f.wrapper_body);
        assert!(f.wrapper_body.contains("ByteBuffer.fromString("), "{}", f.wrapper_body);
        assert!(f.bridge_code.contains("String::from_utf8_lossy"), "{}", f.bridge_code);
    }

    #[test]
    fn enums_with_payloads_declare_variants_and_carry_slots() {
        let mut shape = item("Shape", Vec::new(), None);
        shape.kind = RustItemKind::Enum;
        shape.path = vec!["Shape".to_string()];
        shape.shape = Some(TypeShape::Enum {
            type_params: Vec::new(),
            variants: vec![
                ("Empty".to_string(), Vec::new()),
                ("Num".to_string(), vec![RnxTy::I64]),
                ("Pair".to_string(), vec![RnxTy::I64, RnxTy::I64]),
            ],
            field_names: BTreeMap::new(),
        });
        let make = item("make_shape", vec![("kind".into(), RnxTy::I64)], Some(named("Shape")));
        let sum = item("sum_shape", vec![("shape".into(), named("Shape"))], Some(RnxTy::I64));
        let items = vec![shape, make, sum];
        let enums = collect_enums("probe", &items);
        let declarations = type_declarations(&BTreeMap::new(), &enums, &BTreeMap::new());
        assert!(declarations.contains("Num(Int),"), "{declarations}");
        assert!(declarations.contains("Pair(Int, Int),"), "{declarations}");
        let (fns, _) = lower_items("probe", &items, &[]);
        let ret = fns.iter().find(|f| f.rnx_name == "makeShape").unwrap();
        assert!(ret.wrapper_body.contains("Shape.Num(out_slots.readInt64LE(0))"), "{}", ret.wrapper_body);
        let param = fns.iter().find(|f| f.rnx_name == "sumShape").unwrap();
        assert!(param.wrapper_body.contains("case .Pair(__p0, __p1): 2,"), "{}", param.wrapper_body);
        assert!(param.bridge_code.contains("crate::probe::Shape::Pair"));
    }

    #[test]
    fn unlowerable_enum_variant_is_dropped_from_a_partial_enum() {
        let mut shape = item("Choice", Vec::new(), None);
        shape.kind = RustItemKind::Enum;
        shape.path = vec!["Choice".to_string()];
        shape.shape = Some(TypeShape::Enum {
            type_params: Vec::new(),
            variants: vec![
                ("Good".to_string(), vec![RnxTy::I64]),
                ("Bad".to_string(), vec![RnxTy::Option(Box::new(named("PrivatePayload")))]),
            ],
            field_names: BTreeMap::new(),
        });
        let use_it = item("select", vec![("choice".into(), named("Choice"))], Some(RnxTy::I64));
        let items = vec![shape, use_it];
        let (fns, unsupported) = lower_items("probe", &items, &[]);
        assert!(unsupported.iter().any(|e| {
            e.name == "Choice" && e.reason.contains("Bad") && e.reason.contains("original tags")
        }), "{unsupported:?}");
        assert!(fns.iter().any(|entry| entry.rnx_name == "select"), "{fns:?}");
        let select = fns.iter().find(|entry| entry.rnx_name == "select").unwrap();
        assert!(!select.bridge_code.contains("Choice::Bad"), "{}", select.bridge_code);
        assert!(select.bridge_code.contains("Choice::Good"), "{}", select.bridge_code);
    }

    #[test]
    fn partial_enum_keeps_lowerable_variants() {
        let mut shape = item("OsError", Vec::new(), None);
        shape.kind = RustItemKind::Enum;
        shape.path = vec!["OsError".to_string()];
        shape.shape = Some(TypeShape::Enum {
            type_params: Vec::new(),
            variants: vec![
                ("NoBackend".to_string(), Vec::new()),
                ("Misc".to_string(), vec![RnxTy::Str]),
                ("Opaque".to_string(), vec![RnxTy::Unsupported("io::Error".to_string())]),
            ],
            field_names: BTreeMap::new(),
        });
        let use_it = item("describe", vec![("err".into(), named("OsError"))], Some(RnxTy::I64));
        let items = vec![shape, use_it];
        let lowered = lower_module("winit::error", &items, &[], &[]);
        assert!(
            lowered.fns.iter().any(|f| f.rnx_name == "describe"),
            "allowlisted enum must not block its callers: {:?}", lowered.unsupported
        );
        assert!(lowered.unsupported.is_empty(), "{:?}", lowered.unsupported);
        let bodies = lowered
            .fns
            .iter()
            .map(|f| f.wrapper_body.as_str())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(bodies.contains("case .Misc"), "{bodies}");
        assert!(bodies.contains("default:"), "{bodies}");
        assert!(!bodies.contains("case .Opaque"), "{bodies}");
    }

    #[test]
    fn strings_cross_as_utf8_bytes_and_a_buffer_roundtrip() {
        let items = vec![item(
            "greet",
            vec![("name".into(), RnxTy::Ref { mutable: false, inner: Box::new(RnxTy::Str) })],
            Some(named("String")),
        )];
        let (fns, unsupported) = lower_items("probe", &items, &[]);
        assert!(unsupported.is_empty(), "{unsupported:?}");
        let f = &fns[0];
        assert!(f.bridge_code.contains("std::str::from_utf8_unchecked"));
        assert!(f.bridge_code.contains("rnx_bytes_data(h)"));
        assert!(f.wrapper_body.contains("name_bytes.address()"), "{}", f.wrapper_body);
        assert!(f.wrapper_body.contains("fn greet(name: String): String"), "{}", f.wrapper_body);
        assert!(f.wrapper_body.contains("result_buf.readString(0, result_buf.length())"));
        assert!(f.buffer_types.contains(&"ByteBuffer".to_string()));
    }

    #[test]
    fn unit_result_payload_uses_one_slot() {
        let mut error = item("Problem", Vec::new(), None);
        error.kind = RustItemKind::Enum;
        error.path = vec!["Problem".to_string()];
        error.shape = Some(TypeShape::Enum {
            type_params: Vec::new(),
            variants: vec![("Oops".to_string(), Vec::new())],
            field_names: BTreeMap::new(),
        });
        let check = item(
            "check",
            Vec::new(),
            Some(RnxTy::Result(Box::new(RnxTy::Unit), Box::new(named("Problem")))),
        );
        let (fns, unsupported) = lower_items("probe", &[error, check], &[]);
        assert!(unsupported.is_empty(), "{unsupported:?}");
        let f = &fns[0];
        assert!(f.wrapper_body.contains("Result.Ok(out_slots.readInt64LE(0))"), "{}", f.wrapper_body);
        assert!(f.bridge_code.contains("*slots.add(0) = 0"), "{}", f.bridge_code);
        assert!(f.wrapper_body.contains("Problem.Oops"), "{}", f.wrapper_body);
    }

    #[test]
    fn generic_value_struct_uses_call_site_type_arguments() {
        let mut size = item("Size", Vec::new(), None);
        size.kind = RustItemKind::Struct;
        size.path = vec!["Size".to_string()];
        size.shape = Some(TypeShape::Struct {
            type_params: vec!["T".to_string()],
            fields: vec![("width".to_string(), named("T")), ("height".to_string(), named("T"))],
            all_public: true,
        });
        let mut space = item("Space", Vec::new(), None);
        space.kind = RustItemKind::Enum;
        space.path = vec!["Space".to_string()];
        space.shape = Some(TypeShape::Enum {
            type_params: Vec::new(),
            variants: vec![("Definite".to_string(), vec![RnxTy::F32]), ("Min".to_string(), Vec::new())],
            field_names: BTreeMap::new(),
        });
        let set = item(
            "set",
            vec![("space".to_string(), RnxTy::Named { path: vec!["Size".to_string()], args: vec![named("Space")] })],
            None,
        );
        let items = vec![size, space, set];
        let enums = collect_enums("probe", &items);
        let (structs, _) = collect_structs("probe", &items, &[], &enums);
        assert!(structs.contains_key("SizeSpace"), "{:?}", structs.keys());
        assert!(matches!(structs["SizeSpace"].fields[0].kind, StructFieldKind::Tagged { .. }));
        let (fns, unsupported) = lower_items("probe", &items, &[]);
        assert!(unsupported.is_empty(), "{unsupported:?}");
        let f = fns.iter().find(|entry| entry.rnx_name == "set").unwrap();
        assert!(f.wrapper_body.contains("fn set(space: SizeSpace)"), "{}", f.wrapper_body);
        assert!(f.wrapper_body.contains("switch (space.width)"), "{}", f.wrapper_body);
    }

    #[test]
    fn option_result_uses_a_tag_and_struct_payload_slots() {
        let mut line = item("LineData", Vec::new(), None);
        line.kind = RustItemKind::Struct;
        line.path = vec!["LineData".to_string()];
        line.shape = Some(TypeShape::Struct {
            type_params: Vec::new(),
            fields: vec![("advance".to_string(), RnxTy::F64), ("lines".to_string(), RnxTy::I32)],
            all_public: true,
        });
        let mut data = item("YieldData", Vec::new(), None);
        data.kind = RustItemKind::Enum;
        data.path = vec!["YieldData".to_string()];
        data.shape = Some(TypeShape::Enum {
            type_params: Vec::new(),
            variants: vec![("Line".to_string(), vec![named("LineData")])],
            field_names: BTreeMap::new(),
        });
        let next = item("next", Vec::new(), Some(RnxTy::Option(Box::new(named("YieldData")))));
        let items = vec![line, data, next];
        let (fns, unsupported) = lower_items("probe", &items, &[]);
        assert!(unsupported.is_empty(), "{unsupported:?}");
        let f = fns.iter().find(|entry| entry.rnx_name == "next").unwrap();
        assert!(f.import_line.contains("out_slots: Int"), "{}", f.import_line);
        assert!(f.wrapper_body.contains("fn next(): YieldData?"), "{}", f.wrapper_body);
        assert!(f.wrapper_body.contains("if result_tag == 0 { return null }"), "{}", f.wrapper_body);
        assert!(f.wrapper_body.contains("YieldData.Line(LineData("), "{}", f.wrapper_body);
        assert!(f.bridge_code.contains("None => 0"), "{}", f.bridge_code);
        assert!(f.bridge_code.contains("Some(__v0) =>"), "{}", f.bridge_code);
        assert!(f.bridge_code.contains("*slots.add(1) = (__v0_0.advance).to_bits() as i64"), "{}", f.bridge_code);
    }

    #[test]
    fn option_result_with_scalar_payload_returns_nullable_scalar() {
        let items = vec![item("maybe", Vec::new(), Some(RnxTy::Option(Box::new(RnxTy::I32))))];
        let (fns, unsupported) = lower_items("probe", &items, &[]);
        assert!(unsupported.is_empty(), "{unsupported:?}");
        let f = &fns[0];
        assert!(f.wrapper_body.contains("fn maybe(): Int?"), "{}", f.wrapper_body);
        assert!(f.wrapper_body.contains("return out_slots.readInt64LE(0)"), "{}", f.wrapper_body);
    }

    #[test]
    fn tuple_result_gives_each_element_its_own_slot() {
        let mut ty = item("Counter", Vec::new(), None);
        ty.typed_signature = None;
        ty.path = vec!["Counter".to_string()];
        ty.shape = Some(TypeShape::Struct {
            type_params: Vec::new(),
            fields: Vec::new(),
            all_public: false,
        });
        let pair = item(
            "pair",
            Vec::new(),
            Some(RnxTy::Tuple(vec![named("Counter"), named("String")])),
        );
        let items = vec![ty, pair];
        let (fns, unsupported) = lower_items("probe", &items, &[]);
        assert!(unsupported.is_empty(), "{unsupported:?}");
        let f = fns.iter().find(|entry| entry.rnx_name == "pair").unwrap();
        assert!(f.import_line.contains("out_slots: Int"), "{}", f.import_line);
        assert!(f.wrapper_body.contains("fn pair(): (Counter, String)"), "{}", f.wrapper_body);
        assert!(f.bridge_code.contains("let (__t0, __t1) = "), "{}", f.bridge_code);
        assert!(f.bridge_code.contains("*slots.add(0) = Box::into_raw(Box::new(__t0)) as *mut u8 as i64"), "{}", f.bridge_code);
        assert!(f.wrapper_body.contains("return ("), "{}", f.wrapper_body);
    }

    #[test]
    fn tuple_payload_vec_uses_named_struct_elements() {
        let mut rect = item("Rect", Vec::new(), None);
        rect.typed_signature = None;
        rect.path = vec!["Rect".to_string()];
        rect.shape = Some(TypeShape::Struct {
            type_params: Vec::new(),
            fields: vec![
                ("x".to_string(), RnxTy::F64),
                ("y".to_string(), RnxTy::F64),
                ("z".to_string(), RnxTy::F64),
                ("w".to_string(), RnxTy::F64),
            ],
            all_public: true,
        });
        let rows = item(
            "rows",
            Vec::new(),
            Some(RnxTy::Vec(Box::new(RnxTy::Tuple(vec![named("Rect"), RnxTy::I64])))),
        );
        let (fns, unsupported) = lower_items("probe", &[rect, rows], &[]);
        assert!(unsupported.is_empty(), "{unsupported:?}");
        let f = fns.iter().find(|entry| entry.rnx_name == "rows").unwrap();
        println!("WRAPPER: {}", f.wrapper_body); assert!(f.tuple_result.is_some(), "{:?}", f.tuple_result); assert_eq!(f.tuple_result.as_ref().unwrap().name, "RowsResult");
        assert!(f.wrapper_body.contains("fn rows(): Array<RowsResult>"), "{}", f.wrapper_body);
        assert!(f.wrapper_body.contains("Array<RowsResult> = []"), "{}", f.wrapper_body);
        assert!(f.wrapper_body.contains(".push(RowsResult("), "{}", f.wrapper_body);
        assert!(!f.wrapper_body.contains(".push(("), "{}", f.wrapper_body);
        let declarations = tuple_result_declarations(&fns);
        assert!(declarations.contains("pub struct RowsResult"), "{declarations}");
    }

    #[test]
    fn tuple_method_result_returns_a_named_struct() {
        let mut ty = item("Builder", Vec::new(), None);
        ty.typed_signature = None;
        ty.path = vec!["Builder".to_string()];
        ty.shape = Some(TypeShape::Struct {
            type_params: Vec::new(),
            fields: Vec::new(),
            all_public: false,
        });
        let method = item(
            "build",
            vec![("self".to_string(), RnxTy::Ref { mutable: false, inner: Box::new(named("Self")) })],
            Some(RnxTy::Tuple(vec![named("Builder"), RnxTy::Str])),
        );
        let mut method = method;
        method.kind = RustItemKind::Method;
        method.owner = Some("Builder".to_string());
        method.path = vec!["Builder".to_string()];
        let (fns, unsupported) = lower_items("probe", &[ty, method], &[]);
        assert!(unsupported.is_empty(), "{unsupported:?}");
        let f = fns.iter().find(|entry| entry.rnx_name == "build").unwrap();
        assert!(f.import_line.contains("out_slots: Int"), "{}", f.import_line);
        assert!(f.wrapper_body.contains("fn build(): BuildResult"), "{}", f.wrapper_body);
        assert!(f.wrapper_body.contains("return BuildResult("), "{}", f.wrapper_body);
        let info = f.tuple_result.as_ref().unwrap();
        assert_eq!(info.name, "BuildResult");
        assert_eq!(info.fields, vec![("field0".to_string(), "Builder".to_string()), ("field1".to_string(), "String".to_string())]);
        let declarations = tuple_result_declarations(&fns);
        assert!(declarations.contains("pub struct BuildResult {"), "{}", declarations);
        assert!(declarations.contains("let field0: Builder"), "{}", declarations);
        assert!(declarations.contains("let field1: String"), "{}", declarations);
    }

    #[test]
    fn borrowed_opaque_result_uses_a_handle_without_copy_or_clone() {
        let mut ty = item("Layout", Vec::new(), None);
        ty.typed_signature = None;
        ty.path = vec!["Layout".to_string()];
        ty.shape = Some(TypeShape::Struct {
            type_params: Vec::new(),
            fields: Vec::new(),
            all_public: false,
        });
        let borrowed = item("view", Vec::new(), Some(RnxTy::Ref {
            mutable: false, inner: Box::new(named("Layout")),
        }));
        let (fns, unsupported) = lower_items("probe", &[ty.clone(), borrowed.clone()], &[]);
        assert!(unsupported.is_empty(), "{unsupported:?}");
        let f = fns.iter().find(|entry| entry.rnx_name == "view").unwrap();
        assert!(f.bridge_code.contains("as *const crate::probe::Layout as i64"), "{}", f.bridge_code);
        let mut copyable = borrowed.clone();
        copyable.trait_impls = std::sync::Arc::new(BTreeSet::from([("Copy".to_string(), "Layout".to_string())]));
        let (fns, unsupported) = lower_items("probe", &[ty, copyable], &[]);
        assert!(unsupported.is_empty(), "{unsupported:?}");
        let f = fns.iter().find(|entry| entry.rnx_name == "view").unwrap();
        assert!(f.bridge_code.contains("Box::into_raw(Box::new(std::ptr::read(value)))"), "{}", f.bridge_code);
    }

    #[test]
    fn recursive_enum_payload_is_reported_without_recursing_forever() {
        let mut node = item("Node", Vec::new(), None);
        node.kind = RustItemKind::Enum;
        node.path = vec!["Node".to_string()];
        node.shape = Some(TypeShape::Enum {
            type_params: Vec::new(),
            variants: vec![("Next".to_string(), vec![named("Node")])],
            field_names: BTreeMap::new(),
        });
        let head = item("head", Vec::new(), Some(named("Node")));
        let (fns, unsupported) = lower_items("probe", &[node, head], &[]);
        assert!(fns.is_empty(), "{fns:?}");
        assert!(unsupported.iter().any(|entry| entry.name == "head"), "{unsupported:?}");
    }

    #[test]
    fn consumed_receiver_releases_the_handle_after_the_call() {
        let mut ty = item("Builder", Vec::new(), None);
        ty.typed_signature = None;
        ty.path = vec!["Builder".to_string()];
        ty.shape = Some(TypeShape::Struct {
            type_params: Vec::new(),
            fields: Vec::new(),
            all_public: false,
        });
        let mut method = item(
            "build",
            vec![("self".to_string(), named("Self"))],
            Some(named("String")),
        );
        method.kind = RustItemKind::Method;
        method.owner = Some("Builder".to_string());
        method.path = vec!["Builder".to_string()];
        let (fns, unsupported) = lower_items("probe", &[ty, method], &[]);
        assert!(unsupported.is_empty(), "{unsupported:?}");
        let f = fns.iter().find(|entry| entry.rnx_name == "build").unwrap();
        assert!(f.wrapper_body.contains("this.handle = 0"), "{}", f.wrapper_body);
        assert!(f.bridge_code.contains("std::ptr::read((this as usize)"), "{}", f.bridge_code);
    }

    fn value_struct(name: &str, fields: Vec<(String, RnxTy)>) -> RustItem {
        let mut shape = item(name, Vec::new(), None);
        shape.kind = RustItemKind::Struct;
        shape.path = vec![name.to_string()];
        shape.shape = Some(TypeShape::Struct {
            type_params: Vec::new(), fields, all_public: true,
        });
        shape
    }

    #[test]
    fn borrowed_struct_result_copies_when_rustdoc_shows_copy() {
        let metrics = value_struct("LineMetrics", vec![("line_height".into(), RnxTy::F32)]);
        let mut getter = item("metrics", Vec::new(), Some(RnxTy::Ref {
            mutable: false, inner: Box::new(named("LineMetrics")),
        }));
        getter.trait_impls = std::sync::Arc::new([("Copy".to_string(), "LineMetrics".to_string())].into_iter().collect());
        let (fns, unsupported) = lower_items("probe", &[metrics, getter], &[]);
        assert!(unsupported.is_empty(), "{unsupported:?}");
        let f = &fns[0];
        assert!(f.wrapper_body.contains("fn metrics(): LineMetrics"), "{}", f.wrapper_body);
        assert!(f.wrapper_body.contains("return LineMetrics("), "{}", f.wrapper_body);
        assert!(f.bridge_code.contains("std::ptr::read(crate::probe::metrics())"), "{}", f.bridge_code);
        assert!(f.bridge_code.contains("((value.line_height) as f64).to_bits()"), "{}", f.bridge_code);
    }

    #[test]
    fn borrowed_struct_result_without_copy_or_clone_is_unsupported() {
        let metrics = value_struct("LineMetrics", vec![("line_height".into(), RnxTy::F32)]);
        let getter = item("metrics", Vec::new(), Some(RnxTy::Ref {
            mutable: false, inner: Box::new(named("LineMetrics")),
        }));
        let (fns, unsupported) = lower_items("probe", &[metrics, getter], &[]);
        assert!(fns.iter().all(|f| f.rnx_name != "metrics"));
        assert!(unsupported.iter().any(|entry| entry.name == "metrics"), "{unsupported:?}");
    }

    #[test]
    fn iterator_result_collects_into_a_byte_buffer() {
        let mut line = item("Line", Vec::new(), None);
        line.kind = RustItemKind::Struct;
        line.path = vec!["Line".to_string()];
        line.shape = Some(TypeShape::Struct { type_params: Vec::new(), fields: Vec::new(), all_public: false });
        let lines = item("lines", Vec::new(), Some(RnxTy::Iterator(Box::new(named("Line")))));
        let (fns, unsupported) = lower_items("probe", &[line, lines], &[]);
        assert!(unsupported.is_empty(), "{unsupported:?}");
        let f = fns.iter().find(|entry| entry.rnx_name == "lines").unwrap();
        assert!(f.wrapper_body.contains("fn lines(): Array<Line>"), "{}", f.wrapper_body);
        assert!(f.wrapper_body.contains("let raw_buf = new ByteBuffer(raw)"), "{}", f.wrapper_body);
        assert!(f.wrapper_body.contains("while iter_index < raw_count"), "{}", f.wrapper_body);
        assert!(f.bridge_code.contains("rnx_bytes_alloc(byte_len as i64)"), "{}", f.bridge_code);
        assert!(f.bridge_code.contains("Box::into_raw(Box::new(__item))"), "{}", f.bridge_code);
    }

    fn callback(kind: CallbackKind, output: Option<RnxTy>) -> RnxTy {
        RnxTy::Callback { kind, inputs: vec![RnxTy::I32], output: output.map(Box::new) }
    }

    #[test]
    fn callback_param_lowers_to_context_slot_and_rnx_closure_call() {
        let apply = item(
            "apply",
            vec![("value".into(), RnxTy::I32), ("cb".into(), callback(CallbackKind::Fn, Some(RnxTy::I32)))],
            Some(RnxTy::I32),
        );
        let (fns, unsupported) = lower_items("probe", &[apply], &[]);
        assert!(unsupported.is_empty(), "{unsupported:?}");
        let f = fns.iter().find(|entry| entry.rnx_name == "apply").unwrap();
        assert!(f.wrapper_body.contains("fn apply(value: Int, cb: fn(Int): Int): Int"), "{}", f.wrapper_body);
        assert!(f.import_line.contains("cb_ctx: Any"), "{}", f.import_line);
        assert!(f.bridge_code.contains("RnxCallbackGuard::enter(cb_ctx)"), "{}", f.bridge_code);
        assert!(f.bridge_code.contains("rnx_closure_invoke_many((cb_ctx as *mut u8)"), "{}", f.bridge_code);
        assert!(f.bridge_code.contains("__raw as i32"), "{}", f.bridge_code);
    }

    #[test]
    fn static_callback_param_retains_its_context_after_the_call_returns() {
        let mut apply = item(
            "apply",
            vec![("cb".into(), callback(CallbackKind::FnOnce, None))],
            None,
        );
        apply.persistent_callback_params.insert("cb".into());
        let (fns, unsupported) = lower_items("probe", &[apply], &[]);
        assert!(unsupported.is_empty(), "{unsupported:?}");
        let f = fns.iter().find(|entry| entry.rnx_name == "apply").unwrap();
        assert!(f.bridge_code.contains("let __cb_guard0 = RnxPersistentCallback::new(cb_ctx)"), "{}", f.bridge_code);
        assert!(f.bridge_code.contains("let _ = &__cb_guard0;"), "{}", f.bridge_code);
        assert!(f.bridge_code.contains("rnx_closure_invoke_many(__cb_guard0.ptr()"), "{}", f.bridge_code);
        assert!(!f.bridge_code.contains("RnxCallbackGuard::enter(cb_ctx)"), "{}", f.bridge_code);
        assert!(!f.bridge_code.contains("Box::new(__cb0)"), "{}", f.bridge_code);
    }

    #[test]
    fn fn_mut_callback_with_unit_result_lowers() {
        let for_each = item(
            "for_each",
            vec![("cb".into(), callback(CallbackKind::FnMut, None))],
            None,
        );
        let (fns, unsupported) = lower_items("probe", &[for_each], &[]);
        assert!(unsupported.is_empty(), "{unsupported:?}");
        let f = fns.iter().find(|entry| entry.rnx_name == "forEach").unwrap();
        assert!(f.wrapper_body.contains("cb: fn(Int): Void"), "{}", f.wrapper_body);
        assert!(f.bridge_code.contains("let mut __cb0 = move |__a0: i32| -> ()"), "{}", f.bridge_code);
    }

    #[test]
    fn string_callback_payloads_use_runtime_string_helpers() {
        let transform = item(
            "transform",
            vec![("value".into(), named("String")), ("cb".into(), RnxTy::Callback {
                kind: CallbackKind::Fn,
                inputs: vec![named("String")],
                output: Some(Box::new(named("String"))),
            })],
            Some(named("String")),
        );
        let (fns, unsupported) = lower_items("probe", &[transform], &[]);
        assert!(unsupported.is_empty(), "{unsupported:?}");
        let f = fns.iter().find(|entry| entry.rnx_name == "transform").unwrap();
        assert!(f.wrapper_body.contains("cb: fn(String): String"), "{}", f.wrapper_body);
        assert!(f.bridge_code.contains("rnx_string_from_utf8"), "{}", f.bridge_code);
        assert!(f.bridge_code.contains("rnx_string_data"), "{}", f.bridge_code);
        assert!(f.bridge_code.contains("rnx_release_str"), "{}", f.bridge_code);
    }

    #[test]
    fn extern_c_callback_gets_a_trampoline_and_context_guard() {
        let call = item(
            "call_extern",
            vec![("cb".into(), callback(CallbackKind::ExternC, Some(RnxTy::I32)))],
            Some(RnxTy::I32),
        );
        let (fns, unsupported) = lower_items("probe", &[call], &[]);
        assert!(unsupported.is_empty(), "{unsupported:?}");
        let f = fns.iter().find(|entry| entry.rnx_name == "callExtern").unwrap();
        assert!(f.bridge_code.contains("pub extern \"C\" fn rnx_probe_call_extern_cb0"), "{}", f.bridge_code);
        assert!(f.bridge_code.contains("RnxFnPtrGuard::enter(cb_ctx)"), "{}", f.bridge_code);
        assert!(f.bridge_code.contains("RNX_CALLBACK_CTX.with(|cell| cell.get())"), "{}", f.bridge_code);
    }

    #[test]
    fn generic_callback_bound_needs_no_monomorph() {
        let mut generic = item(
            "generic",
            vec![("value".into(), RnxTy::I32), ("cb".into(), named("F"))],
            Some(RnxTy::I32),
        );
        generic.is_generic = true;
        generic.type_params = vec!["F".to_string()];
        generic.callback_params.insert("F".to_string(), callback(CallbackKind::FnMut, Some(RnxTy::I32)));
        let (fns, unsupported) = lower_items("probe", &[generic], &[]);
        assert!(unsupported.is_empty(), "{unsupported:?}");
        let f = fns.iter().find(|entry| entry.rnx_name == "generic").unwrap();
        assert!(f.wrapper_body.contains("cb: fn(Int): Int"), "{}", f.wrapper_body);
        assert!(f.bridge_code.contains("__a0: i32"), "{}", f.bridge_code);
    }

    #[test]
    fn mixed_callback_and_data_params_use_monomorph() {
        let mut generic = item(
            "run",
            vec![("value".into(), named("T")), ("cb".into(), named("F"))],
            Some(RnxTy::I32),
        );
        generic.is_generic = true;
        generic.type_params = vec!["T".to_string()];
        generic.fn_type_params = vec!["F".to_string()];
        generic.callback_params.insert(
            "F".to_string(),
            callback(CallbackKind::FnMut, Some(RnxTy::I32)),
        );
        let (fns, unsupported) = lower_items(
            "probe",
            &[generic],
            &[vec!["i32".to_string()]],
        );
        assert!(unsupported.is_empty(), "{unsupported:?}");
        let f = fns.iter().find(|entry| entry.rnx_name == "run").unwrap();
        assert!(f.wrapper_body.contains("value: Int"), "{}", f.wrapper_body);
        assert!(f.bridge_code.contains("i32"), "{}", f.bridge_code);
    }

    #[test]
    fn callback_payload_that_does_not_lower_is_reported() {
        let try_it = item(
            "try_it",
            vec![("cb".into(), callback(
                CallbackKind::Fn,
                Some(RnxTy::Tuple(vec![RnxTy::I32, RnxTy::Unsupported("no value shape".into())])),
            ))],
            None,
        );
        let (fns, unsupported) = lower_items("probe", &[try_it], &[]);
        assert!(fns.is_empty(), "{fns:?}");
        assert!(unsupported.iter().any(|entry| entry.reason.contains("callback payload in `cb`")), "{unsupported:?}");
    }

    #[test]
    fn callback_opaque_and_struct_payloads_lower() {
        let owner = named("Counter");
        let point = value_struct("Point", vec![("x".into(), RnxTy::I32), ("y".into(), RnxTy::I32)]);
        let enums = collect_enums("probe", &[point.clone()]);
        let (structs, _) = collect_structs("probe", &[point], &[], &enums);
        let opaque_info = OpaqueInfo {
            rnx_name: "Counter".to_string(), rust_path: "crate::probe::Counter".to_string(),
            module_path: vec!["probe".to_string()], destroy_symbol: "rnx_probe_counter_destroy".to_string(),
            destroy_alias: "rustCounterDestroy".to_string(), doc: String::new(), has_default_ctor: false,
            facade_name: "Counter".to_string(), variant_index: 0, generic_types: Vec::new(), type_params: Vec::new(),
            from_config: false, facade_suffix_override: None,
        };
        let opaques = BTreeMap::from([("Counter".to_string(), opaque_info)]);
        let input = callback_type(&owner, &enums, &structs, &opaques, &BTreeSet::new()).unwrap();
        assert_eq!(input.value, CallbackValue::Opaque);
        assert_eq!(input.rnx, "Int");
        let result = callback_type(&named("Point"), &enums, &structs, &opaques, &BTreeSet::new()).unwrap();
        assert_eq!(result.value, CallbackValue::Struct);
        let lines = callback_body("self.ctx.ptr()", &[input.clone(), result.clone()], None).unwrap();
        assert!(lines.iter().any(|line| line.contains("rnx_bytes_alloc")), "{lines:?}");
        assert!(lines.iter().any(|line| line.contains("unsafe { *slots.add(")), "{lines:?}");
        assert!(lines.iter().any(|line| line.contains("self.ctx.ptr()")), "{lines:?}");
        let signature = callback_rust_signature(&[input], Some(&result));
        assert!(signature.contains("-> ") && signature.contains("Point"), "{signature}");
    }

    #[test]
    fn nested_struct_field_lowers_into_payload_layout() {
        let inner = value_struct("Inner", vec![("value".into(), RnxTy::F32)]);
        let outer = value_struct("Outer", vec![("inner".into(), named("Inner"))]);
        let enums = collect_enums("probe", &[inner.clone(), outer.clone()]);
        let (structs, unsupported) = collect_structs("probe", &[inner, outer], &[], &enums);
        assert!(unsupported.is_empty(), "{unsupported:?}");
        let info = structs.get("Outer").unwrap();
        assert!(matches!(info.fields[0].kind, StructFieldKind::Struct { .. }));
        let payload = struct_field_payload(&info.fields[0]);
        assert!(matches!(payload, PayloadKind::Struct { .. }));
    }

    #[test]
    fn foreign_trait_impl_forwards_methods_to_persistent_callbacks() {
        let def = TraitDef {
            crate_name: None,
            name: "Handler".to_string(),
            path: vec!["probe".to_string(), "Handler".to_string()],
            rust_path: "crate::probe::Handler".to_string(),
            type_params: Vec::new(),
            type_param_defaults: Vec::new(),
            lifetimes: 0,
            methods: vec![
                TraitMethodDef {
                    name: "on_start".to_string(),
                    sig: FnSig {
                        params: vec![("self".to_string(), named("Self")), ("count".to_string(), RnxTy::I32)],
                        result: None,
                    },
                    doc: String::new(),
                    callback_params: BTreeMap::new(),
                    has_body: false,
                },
                TraitMethodDef {
                    name: "on_tick".to_string(),
                    sig: FnSig {
                        params: vec![("self".to_string(), named("Self")), ("count".to_string(), RnxTy::I32)],
                        result: Some(RnxTy::I32),
                    },
                    doc: String::new(),
                    callback_params: BTreeMap::new(),
                    has_body: false,
                },
            ],
            supertraits: Vec::new(),
            doc: String::new(),
        };
        let mut caller = item(
            "drive",
            vec![
                ("handler".to_string(), RnxTy::Ref { mutable: true, inner: Box::new(named("H")) }),
                ("times".to_string(), RnxTy::I32),
            ],
            Some(RnxTy::I32),
        );
        caller.trait_bounds.insert("H".to_string(), vec!["Handler".to_string()]);
        let lowered = lower_module("probe", &[caller], &[def], &[]);
        assert!(lowered.unsupported.is_empty(), "{:?}", lowered.unsupported);
        let ctor = lowered.fns.iter().find(|f| f.rnx_name == "create").unwrap();
        assert!(ctor.bridge_code.contains("impl crate::probe::Handler for RnxHandlerImpl"), "{}", ctor.bridge_code);
        assert!(ctor.bridge_code.contains("RnxPersistentCallback::new"), "{}", ctor.bridge_code);
        assert!(ctor.bridge_code.contains("self.__cb_on_tick.ptr()"), "{}", ctor.bridge_code);
        assert!(lowered.fns.iter().any(|f| f.symbol == "rnx_probe_handler_impl_destroy"));
        assert!(lowered.opaques.contains_key("HandlerImpl"));
        let drive = lowered.fns.iter().find(|f| f.rnx_name == "drive").unwrap();
        assert!(drive.wrapper_body.contains("handler: HandlerImpl"), "{}", drive.wrapper_body);
        assert!(drive.bridge_code.contains("crate::probe::drive"), "{}", drive.bridge_code);
        let classes = class_declarations(&lowered.opaques, &lowered.fns, &lowered.enums, &lowered.structs);
        assert_eq!(classes.matches("init(").count(), 1, "{classes}");
        assert!(classes.contains("static fn wrap(handle: Int): HandlerImpl {"), "{classes}");
        assert!(classes.contains("__rnx_noop"), "{classes}");
        assert!(!classes.contains("new HandlerImpl(0, 0"), "{classes}");
        let init = classes.find("init(onStart:").unwrap_or(0);
        let unsafe_call = classes[init..].find("unsafe { result =").unwrap_or(usize::MAX);
        let assignment = classes[init..].find("this.handle = result").unwrap_or(usize::MAX);
        assert!(assignment > unsafe_call, "{classes}");
    }

    #[test]
    fn trait_callback_returns_tagged_result_through_out_slots() {
        let point_ty = RnxTy::Named { path: vec!["Point".to_string()], args: Vec::new() };
        let mut point = item("Point", Vec::new(), None);
        point.kind = RustItemKind::Struct;
        point.path = vec!["Point".to_string()];
        point.shape = Some(TypeShape::Struct {
            type_params: Vec::new(),
            fields: vec![("x".to_string(), RnxTy::I64), ("y".to_string(), RnxTy::I64)],
            all_public: true,
        });
        let def = TraitDef {
            crate_name: None,
            name: "Finder".to_string(),
            path: vec!["probe".to_string(), "Finder".to_string()],
            rust_path: "crate::probe::Finder".to_string(),
            type_params: Vec::new(),
            type_param_defaults: Vec::new(),
            lifetimes: 0,
            methods: vec![TraitMethodDef {
                name: "find".to_string(),
                sig: FnSig {
                    params: vec![("self".to_string(), RnxTy::Ref { mutable: true, inner: Box::new(named("Self")) })],
                    result: Some(RnxTy::Option(Box::new(point_ty))),
                },
                doc: String::new(),
                callback_params: BTreeMap::new(),
                has_body: false,
            }],
            supertraits: Vec::new(),
            doc: String::new(),
        };
        let mut caller = item("probe", vec![("finder".to_string(), named("F"))], None);
        caller.trait_bounds.insert("F".to_string(), vec!["Finder".to_string()]);
        let lowered = lower_module("probe", &[point, caller], &[def], &[]);
        assert!(lowered.unsupported.is_empty(), "{:?}", lowered.unsupported);
        let classes = class_declarations(&lowered.opaques, &lowered.fns, &lowered.enums, &lowered.structs);
        assert!(classes.contains("init(find: fn(): Point?)"), "{classes}");
        assert!(classes.contains("let __out_buf_find = new ByteBuffer(__raw0)"), "{classes}");
        assert!(classes.contains("let __result_find = find()"), "{classes}");
        assert!(classes.contains("__out_buf_find.writeInt64LE(0,"), "{classes}");
        assert!(classes.contains("__out_buf_find.writeInt64LE(8,"), "{classes}");
        assert!(!classes.contains("find(switch"), "{classes}");
    }



    #[test]
    fn trait_method_with_missing_owner_opaque_is_reported() {
        let handler = trait_def("Handler", vec![
            trait_method("on_start", vec![("self".to_string(), named("Self"))], None),
        ], Vec::new());
        let mut method = item("on_start", vec![("self".to_string(), named("Self"))], None);
        method.kind = RustItemKind::Method;
        method.owner = Some("Ghost".to_string());
        method.owner_id = Some("42".to_string());
        method.path = vec!["ext".to_string(), "deep".to_string(), "path".to_string(), "Ghost".to_string()];
        method.rust_def_path = method.path.clone();
        method.impl_trait = Some("crate::probe::Handler".to_string());
        method.reachable = true;
        let lowered = lower_module("consumer", &[method], &[handler], &[]);
        assert!(lowered.unsupported.iter().any(|entry| {
            entry.name == "on_start" && entry.reason.contains("owner `Ghost`")
        }), "{:?}", lowered.unsupported);
    }

    #[test]
    fn free_generic_fn_without_monomorph_is_reported() {
        let mut func = item("identity", vec![("value".to_string(), named("T"))], Some(named("T")));
        func.is_generic = true;
        func.fn_type_params = vec!["T".to_string()];
        func.reachable = true;
        let lowered = lower_module("probe", &[func], &[], &[]);
        assert!(lowered.unsupported.iter().any(|entry| {
            entry.name == "identity" && entry.reason.contains("monomorphs for type parameters T")
        }), "{:?}", lowered.unsupported);
    }

    #[test]
    fn supertrait_adapter_implements_sub_and_super() {
        let super_def = trait_def("Super", vec![
            trait_method("on_super", vec![("self".to_string(), named("Self"))], None),
        ], Vec::new());
        let sub_def = trait_def("Sub", vec![
            trait_method("on_sub", vec![("self".to_string(), named("Self")), ("count".to_string(), RnxTy::I32)], None),
        ], vec![TraitBound { path: vec!["Super".to_string()], args: Vec::new() }]);
        let ty = RnxTy::impl_trait(
            TraitSetKind::Impl,
            vec![TraitBound { path: vec!["Sub".to_string()], args: Vec::new() }],
            Vec::new(), None,
            Box::new(named("Sub")),
        );
        let caller = item("with_sub", vec![("sub".to_string(), ty)], None);
        let lowered = lower_module("consumer", &[caller], &[sub_def, super_def], &[]);
        assert!(lowered.unsupported.is_empty(), "{:?}", lowered.unsupported);
        assert!(lowered.opaques.contains_key("SubImpl"), "{:?}", lowered.opaques.keys());
        let call = lowered.fns.iter().find(|f| f.rnx_name == "withSub").unwrap();
        assert!(call.wrapper_body.contains("sub: SubImpl"), "{}", call.wrapper_body);
        assert!(lowered.fns.iter().any(|f| f.bridge_code.contains("impl crate::probe::Sub for RnxSubImpl")));
        assert!(lowered.fns.iter().any(|f| f.bridge_code.contains("impl crate::probe::Super for RnxSubImpl")));
    }

    #[test]
    fn multi_trait_impl_parameter_binds_a_set_adapter() {
        let handler = trait_def("Handler", vec![
            trait_method("on_start", vec![("self".to_string(), named("Self")), ("count".to_string(), RnxTy::I32)], None),
        ], Vec::new());
        let logger = trait_def("Logger", vec![
            trait_method("on_event", vec![("self".to_string(), named("Self")), ("code".to_string(), RnxTy::I32)], None),
        ], Vec::new());
        let ty = RnxTy::impl_trait(
            TraitSetKind::Impl,
            vec![
                TraitBound { path: vec!["Handler".to_string()], args: Vec::new() },
                TraitBound { path: vec!["Logger".to_string()], args: Vec::new() },
            ],
            Vec::new(), None,
            Box::new(named("Handler")),
        );
        let caller = item("with_both", vec![("both".to_string(), ty)], None);
        let lowered = lower_module("consumer", &[caller], &[handler, logger], &[]);
        assert!(lowered.unsupported.is_empty(), "{:?}", lowered.unsupported);
        assert!(lowered.opaques.contains_key("HandlerLoggerImpl"), "{:?}", lowered.opaques.keys());
        let call = lowered.fns.iter().find(|f| f.rnx_name == "withBoth").unwrap();
        assert!(call.wrapper_body.contains("both: HandlerLoggerImpl"), "{}", call.wrapper_body);
        assert!(lowered.fns.iter().any(|f| f.bridge_code.contains("impl crate::probe::Handler for RnxHandlerLoggerImpl")));
        assert!(lowered.fns.iter().any(|f| f.bridge_code.contains("impl crate::probe::Logger for RnxHandlerLoggerImpl")));
    }

    #[test]
    fn generic_param_with_two_trait_bounds_binds_a_set_adapter() {
        let handler = trait_def("Handler", vec![
            trait_method("on_start", vec![("self".to_string(), named("Self")), ("count".to_string(), RnxTy::I32)], None),
        ], Vec::new());
        let logger = trait_def("Logger", vec![
            trait_method("on_event", vec![("self".to_string(), named("Self")), ("code".to_string(), RnxTy::I32)], None),
        ], Vec::new());
        let mut caller = item("drive_both", vec![("both".to_string(), named("H"))], None);
        caller.trait_bounds.insert("H".to_string(), vec!["Handler".to_string(), "Logger".to_string()]);
        let lowered = lower_module("probe", &[caller], &[handler, logger], &[]);
        assert!(lowered.unsupported.is_empty(), "{:?}", lowered.unsupported);
        assert!(lowered.opaques.contains_key("HandlerLoggerImpl"), "{:?}", lowered.opaques.keys());
        let call = lowered.fns.iter().find(|f| f.rnx_name == "driveBoth").unwrap();
        assert!(call.wrapper_body.contains("both: HandlerLoggerImpl"), "{}", call.wrapper_body);
    }

    #[test]
    fn generic_fn_with_std_trait_bounds_monomorphizes() {
        let mut func = item("scale", vec![("value".to_string(), named("T")), ("by".to_string(), named("T"))], Some(named("T")));
        func.is_generic = true;
        func.fn_type_params = vec!["T".to_string()];
        func.trait_bounds.insert("T".to_string(), vec!["Add".to_string(), "Copy".to_string()]);
        func.reachable = true;
        let lowered = lower_module("probe", &[func], &[], &[vec!["i32".to_string()]]);
        assert!(lowered.unsupported.is_empty(), "{:?}", lowered.unsupported);
        assert!(lowered.fns.iter().any(|f| f.rnx_name == "scale"), "{:?}", lowered.fns.iter().map(|f| &f.rnx_name).collect::<Vec<_>>());
    }

    #[test]
    fn impl_trait_return_is_unsupported_with_return_wording() {
        let handler = trait_def("Handler", vec![
            trait_method("on_start", vec![("self".to_string(), named("Self"))], None),
        ], Vec::new());
        let ty = RnxTy::impl_trait(
            TraitSetKind::Impl,
            vec![TraitBound { path: vec!["Handler".to_string()], args: Vec::new() }],
            Vec::new(), None,
            Box::new(named("Handler")),
        );
        let caller = item("make_handler", Vec::new(), Some(ty));
        let lowered = lower_module("consumer", &[caller], &[handler], &[]);
        assert!(lowered.unsupported.iter().any(|entry| entry.reason.contains("impl Handler return has no concrete type binding")), "{:?}", lowered.unsupported);
    }

    #[test]
    fn dyn_two_non_auto_traits_are_rejected_e0225() {
        let ty = RnxTy::impl_trait(
            TraitSetKind::Dyn,
            vec![
                TraitBound { path: vec!["Alpha".to_string()], args: Vec::new() },
                TraitBound { path: vec!["Beta".to_string()], args: Vec::new() },
            ],
            Vec::new(), None,
            Box::new(named("Alpha")),
        );
        let caller = item("use_dyn", vec![("x".to_string(), ty)], None);
        let lowered = lower_module("consumer", &[caller], &[], &[]);
        assert!(lowered.unsupported.iter().any(|entry| entry.reason.contains("E0225")), "{:?}", lowered.unsupported);
    }

    #[test]
    fn concrete_hint_gate_rejects_type_missing_one_bound() {
        let opaque = RustItem {
            name: "Mine".to_string(),
            kind: RustItemKind::Struct,
            path: vec!["Mine".to_string()],
            rust_def_path: vec!["Mine".to_string()],
            shape: Some(TypeShape::Struct {
                type_params: Vec::new(),
                fields: vec![("handle".to_string(), RnxTy::U64)],
                all_public: false,
            }),
            reachable: true,
            ..Default::default()
        };
        let ty = RnxTy::impl_trait(
            TraitSetKind::Impl,
            vec![
                TraitBound { path: vec!["Alpha".to_string()], args: Vec::new() },
                TraitBound { path: vec!["Beta".to_string()], args: Vec::new() },
            ],
            Vec::new(), None,
            Box::new(named("Alpha")),
        );
        let mut caller = item("use_both", vec![("x".to_string(), ty)], None);
        caller.trait_impls = std::sync::Arc::new(BTreeSet::from([
            ("Alpha".to_string(), "Mine".to_string()),
            ("Beta".to_string(), "Other".to_string()),
        ]));
        CALL_SITE_HINTS.with(|hints| {
            hints.borrow_mut().insert(
                "useboth".to_string(),
                BTreeSet::from([vec!["Mine".to_string()]]),
            );
        });
        let lowered = lower_module("consumer", &[opaque, caller], &[], &[]);
        CALL_SITE_HINTS.with(|hints| hints.borrow_mut().clear());
        assert!(lowered.unsupported.iter().any(|entry| entry.reason.contains("impl Alpha + Beta parameter has no concrete type binding")), "{:?}", lowered.unsupported);
    }

    #[test]
    fn impl_trait_argument_binds_to_a_foreign_trait_adapter() {
        let def = TraitDef {
            crate_name: Some("probe".to_string()),
            name: "Handler".to_string(),
            path: vec!["Handler".to_string()],
            rust_path: "crate::probe::Handler".to_string(),
            type_params: Vec::new(),
            type_param_defaults: Vec::new(),
            lifetimes: 0,
            methods: vec![TraitMethodDef {
                name: "on_start".to_string(),
                sig: FnSig {
                    params: vec![("self".to_string(), named("Self")), ("count".to_string(), RnxTy::I32)],
                    result: None,
                },
                doc: String::new(),
                callback_params: BTreeMap::new(),
                has_body: false,
            }],
            supertraits: Vec::new(),
            doc: String::new(),
        };
        let mut caller = item(
            "with_handlers",
            vec![(
                "handler".to_string(),
                RnxTy::impl_trait(
                    TraitSetKind::Impl,
                    vec![TraitBound { path: vec!["Handler".to_string()], args: Vec::new() }],
                    Vec::new(),
                    None,
                    Box::new(named("Handler")),
                ),
            )],
            None,
        );
        caller.typed_signature = Some(FnSig {
            params: vec![(
                "handler".to_string(),
                RnxTy::impl_trait(
                    TraitSetKind::Impl,
                    vec![TraitBound { path: vec!["Handler".to_string()], args: Vec::new() }],
                    Vec::new(),
                    None,
                    Box::new(named("Handler")),
                ),
            )],
            result: None,
        });
        let lowered = lower_module("consumer", &[caller], &[def], &[]);
        assert!(lowered.unsupported.is_empty(), "{:?}", lowered.unsupported);
        assert!(lowered.opaques.contains_key("HandlerImpl"));
        let call = lowered.fns.iter().find(|f| f.rnx_name == "withHandlers").unwrap();
        assert!(call.wrapper_body.contains("handler: HandlerImpl"), "{}", call.wrapper_body);
        assert!(lowered.fns.iter().any(|f| f.bridge_code.contains("impl crate::probe::Handler for RnxHandlerImpl")));
    }

    #[test]
    fn multiple_impl_trait_adapters_bind_even_when_one_method_is_unlowerable() {
        let simple = TraitDef {
            crate_name: None,
            name: "ActionHandler".to_string(),
            path: vec!["probe".to_string(), "ActionHandler".to_string()],
            rust_path: "crate::probe::ActionHandler".to_string(),
            type_params: Vec::new(),
            type_param_defaults: Vec::new(),
            lifetimes: 0,
            methods: vec![TraitMethodDef {
                name: "do_action".to_string(),
                sig: FnSig { params: vec![("self".to_string(), named("Self"))], result: None },
                doc: String::new(),
                callback_params: BTreeMap::new(),
                has_body: false,
            }],
            supertraits: Vec::new(),
            doc: String::new(),
        };
        let partial = TraitDef {
            crate_name: None,
            name: "ActivationHandler".to_string(),
            path: vec!["probe".to_string(), "ActivationHandler".to_string()],
            rust_path: "crate::probe::ActivationHandler".to_string(),
            type_params: Vec::new(),
            type_param_defaults: Vec::new(),
            lifetimes: 0,
            methods: vec![TraitMethodDef {
                name: "request_initial_tree".to_string(),
                sig: FnSig {
                    params: vec![("self".to_string(), named("Self"))],
                    result: Some(RnxTy::Option(Box::new(named("NoShape")))),
                },
                doc: String::new(),
                callback_params: BTreeMap::new(),
                has_body: false,
            }],
            supertraits: Vec::new(),
            doc: String::new(),
        };
        let mut caller = item("with_direct_handlers", Vec::new(), None);
        caller.typed_signature = Some(FnSig {
            params: vec![
                ("action".to_string(), RnxTy::impl_trait(
                    TraitSetKind::Impl,
                    vec![TraitBound { path: vec!["ActionHandler".to_string()], args: Vec::new() }],
                    Vec::new(),
                    None,
                    Box::new(named("ActionHandler")),
                )),
                ("activation".to_string(), RnxTy::impl_trait(
                    TraitSetKind::Impl,
                    vec![TraitBound { path: vec!["ActivationHandler".to_string()], args: Vec::new() }],
                    Vec::new(),
                    None,
                    Box::new(named("ActivationHandler")),
                )),
            ],
            result: None,
        });
        let lowered = lower_module("consumer", &[caller], &[simple, partial], &[]);
        assert!(lowered.unsupported.iter().any(|entry| entry.reason.contains("request_initial_tree")), "{:?}", lowered.unsupported);
        assert!(lowered.opaques.contains_key("ActionHandlerImpl"), "{:?}", lowered.opaques.keys());
        assert!(lowered.opaques.contains_key("ActivationHandlerImpl"), "{:?}", lowered.opaques.keys());
        let call = lowered.fns.iter().find(|f| f.rnx_name == "withDirectHandlers").unwrap();
        assert!(call.wrapper_body.contains("action: ActionHandlerImpl"), "{}", call.wrapper_body);
        assert!(call.wrapper_body.contains("activation: ActivationHandlerImpl"), "{}", call.wrapper_body);
    }

    const TRAIT_VTABLE_JSON: &str = r##"{
      "root": "0:1",
      "index": {
        "0:1": {
          "id": "0:1", "name": "probe", "visibility": "public",
          "kind": {"module": null}, "attrs": [], "docs": "",
          "inner": {"module": {"items": ["0:2", "0:5"]}}
        },
        "0:2": {
          "id": "0:2", "name": "Handler", "visibility": "public",
          "kind": {"trait": null}, "attrs": [], "docs": "A handler.",
          "inner": {"trait": {
            "items": ["0:3", "0:4"],
            "generics": {"params": [], "where_predicates": []},
            "bounds": []
          }}
        },
        "0:3": {
          "id": "0:3", "name": "on_start", "visibility": "default",
          "kind": {"function": null}, "attrs": [], "docs": "",
          "inner": {"function": {
            "sig": {"inputs": [["self", {"borrowed_ref": {"lifetime": null, "is_mutable": true, "type": {"generic": "Self"}}}], ["count", {"primitive": "i32"}]], "output": null, "is_c_variadic": false},
            "generics": {"params": [], "where_predicates": []},
            "header": {"is_unsafe": false, "is_async": false}
          }}
        },
        "0:4": {
          "id": "0:4", "name": "on_tick", "visibility": "default",
          "kind": {"function": null}, "attrs": [], "docs": "",
          "inner": {"function": {
            "sig": {"inputs": [["self", {"borrowed_ref": {"lifetime": null, "is_mutable": false, "type": {"generic": "Self"}}}], ["count", {"primitive": "i32"}]], "output": {"primitive": "i32"}, "is_c_variadic": false},
            "generics": {"params": [], "where_predicates": []},
            "header": {"is_unsafe": false, "is_async": false}
          }}
        },
        "0:5": {
          "id": "0:5", "name": "drive", "visibility": "public",
          "kind": {"function": null}, "attrs": [], "docs": "",
          "inner": {"function": {
            "sig": {"inputs": [["handler", {"borrowed_ref": {"lifetime": null, "is_mutable": true, "type": {"generic": "H"}}}], ["times", {"primitive": "i32"}]], "output": {"primitive": "i32"}, "is_c_variadic": false},
            "generics": {"params": [{"name": "H", "kind": {"type": {"bounds": [{"trait_bound": {"trait": {"path": "Handler", "id": "0:2", "args": null}}}]}}}]},
            "header": {}
          }}
        }
      }
    }"##;

    #[test]
    fn trait_adapter_uses_a_repr_c_vtable_and_tagged_callback_handles() {
        let traits = parse_trait_defs(TRAIT_VTABLE_JSON).unwrap();
        let items = parse_rustdoc_json(TRAIT_VTABLE_JSON).unwrap();
        let lowered = lower_module("probe", &items, &traits, &[]);
        assert!(lowered.unsupported.is_empty(), "{:?}", lowered.unsupported);
        let register = lowered.fns.iter().find(|f| f.symbol == "rnx_probe_handler_impl_register").unwrap();
        let code = &register.bridge_code;
        assert!(code.contains("#[repr(C)]\npub struct RnxHandlerImplVtable"), "{code}");
        assert!(code.contains("pub on_start: extern \"C\" fn(usize, i32) -> ()"), "{code}");
        assert!(code.contains("pub on_tick: extern \"C\" fn(usize, i32) -> i32"), "{code}");
        assert!(code.contains("static RNX_HANDLER_IMPL_VTABLE"), "{code}");
        assert_eq!(code.matches("extern \"C\" fn rnx_probe_trampoline_").count(), 2, "{code}");
        assert!(code.contains("(__handle & !1usize) as *mut u8"), "{code}");
        assert!(code.contains("(self.vtable.on_tick)("), "{code}");
        assert!(code.contains("self.__cb_on_tick.ptr() as usize | 1usize"), "{code}");
        assert!(code.contains("impl crate::probe::Handler for RnxHandlerImpl"), "{code}");
        assert!(code.contains("rnx_closure_invoke_many"), "{code}");
        let destroy = lowered.fns.iter().find(|f| f.symbol == "rnx_probe_handler_impl_destroy").unwrap();
        assert!(destroy.bridge_code.contains("drop(Box::from_raw(handle as *mut RnxHandlerImpl))"), "{}", destroy.bridge_code);
        assert!(lowered.opaques.contains_key("HandlerImpl"));
        assert!(register.wrapper_body.contains("fn create(onStart: fn(Int): Void, onTick: fn(Int): Int)"), "{}", register.wrapper_body);
    }

    #[test]
    fn trait_adapter_caches_one_trampoline_per_callback_signature() {
        let make_method = |name: &str| TraitMethodDef {
            name: name.to_string(),
            sig: FnSig {
                params: vec![("self".to_string(), named("Self")), ("count".to_string(), RnxTy::I32)],
                result: Some(RnxTy::I32),
            },
            doc: String::new(),
            callback_params: BTreeMap::new(),
            has_body: false,
        };
        let def = TraitDef {
            crate_name: None,
            name: "Handler".to_string(),
            path: vec!["probe".to_string(), "Handler".to_string()],
            rust_path: "crate::probe::Handler".to_string(),
            type_params: Vec::new(),
            type_param_defaults: Vec::new(),
            lifetimes: 0,
            methods: vec![make_method("alpha"), make_method("beta")],
            supertraits: Vec::new(),
            doc: String::new(),
        };
        let mut caller = item("drive", vec![("handler".to_string(), named("H"))], None);
        caller.trait_bounds.insert("H".to_string(), vec!["Handler".to_string()]);
        let lowered = lower_module("probe", &[caller], &[def], &[]);
        assert!(lowered.unsupported.is_empty(), "{:?}", lowered.unsupported);
        let register = lowered.fns.iter().find(|f| f.symbol == "rnx_probe_handler_impl_register").unwrap();
        let defs: Vec<&str> = register.bridge_code.lines()
            .filter(|line| line.starts_with("extern \"C\" fn rnx_probe_trampoline_"))
            .collect();
        assert_eq!(defs.len(), 1, "{}", register.bridge_code);
        let symbol = defs[0].split('(').next().unwrap().trim_start_matches("extern \"C\" fn ");
        assert_eq!(register.bridge_code.matches(symbol).count(), 3, "{}", register.bridge_code);
    }

    #[test]
    fn trait_adapter_maps_foreign_named_types_to_opaque_handles() {
        let event_loop = RnxTy::Ref {
            mutable: false,
            inner: Box::new(RnxTy::Named { path: vec!["host".to_string(), "EventLoop".to_string()], args: Vec::new() }),
        };
        let window_event = RnxTy::Named { path: vec!["host".to_string(), "Event".to_string()], args: Vec::new() };
        let def = TraitDef {
            crate_name: None,
            name: "EventDriver".to_string(),
            path: vec!["host".to_string(), "EventDriver".to_string()],
            rust_path: "crate::host::EventDriver".to_string(),
            type_params: Vec::new(),
            type_param_defaults: Vec::new(),
            lifetimes: 0,
            methods: vec![
                TraitMethodDef {
                    name: "resumed".to_string(),
                    sig: FnSig {
                        params: vec![("self".to_string(), RnxTy::Ref { mutable: true, inner: Box::new(named("Self")) }), ("event_loop".to_string(), event_loop.clone())],
                        result: None,
                    },
                    doc: String::new(),
                    callback_params: BTreeMap::new(),
                    has_body: false,
                },
                TraitMethodDef {
                    name: "window_event".to_string(),
                    sig: FnSig {
                        params: vec![
                            ("self".to_string(), RnxTy::Ref { mutable: true, inner: Box::new(named("Self")) }),
                            ("event_loop".to_string(), event_loop),
                            ("event".to_string(), window_event),
                        ],
                        result: None,
                    },
                    doc: String::new(),
                    callback_params: BTreeMap::new(),
                    has_body: false,
                },
            ],
            supertraits: Vec::new(),
            doc: String::new(),
        };
        let mut caller = item("run_app", vec![("handler".to_string(), named("A"))], None);
        caller.trait_bounds.insert("A".to_string(), vec!["EventDriver".to_string()]);
        let lowered = lower_module("host", &[caller], &[def], &[]);
        assert!(lowered.unsupported.is_empty(), "{:?}", lowered.unsupported);
        let register = lowered.fns.iter().find(|f| f.symbol == "rnx_host_event_driver_impl_register").unwrap();
        let code = &register.bridge_code;
        assert!(code.contains("extern \"C\" fn rnx_host_trampoline_"), "{code}");
        assert!(code.contains("&host::EventLoop"), "{code}");
        assert!(code.contains("host::Event"), "{code}");
        assert!(code.contains("__a0 as *const _ as u64"), "{code}");
        assert!(register.wrapper_body.contains("resumed: fn(Int): Void"), "{}", register.wrapper_body);
        assert!(register.wrapper_body.contains("windowEvent: fn(Int, Int): Void"), "{}", register.wrapper_body);
    }

    #[test]
    fn trait_adapter_wraps_borrowed_handles_and_invalidates_them_after_the_callback() {
        let event_loop = RnxTy::Ref {
            mutable: false,
            inner: Box::new(RnxTy::Named { path: vec!["host".to_string(), "EventLoop".to_string()], args: Vec::new() }),
        };
        let def = TraitDef {
            crate_name: None,
            name: "Driver".to_string(),
            path: vec!["host".to_string(), "Driver".to_string()],
            rust_path: "crate::host::Driver".to_string(),
            type_params: Vec::new(),
            type_param_defaults: Vec::new(),
            lifetimes: 0,
            methods: vec![TraitMethodDef {
                name: "resumed".to_string(),
                sig: FnSig {
                    params: vec![("self".to_string(), RnxTy::Ref { mutable: true, inner: Box::new(named("Self")) }), ("event_loop".to_string(), event_loop)],
                    result: None,
                },
                doc: String::new(),
                callback_params: BTreeMap::new(),
                has_body: false,
            }],
            supertraits: Vec::new(),
            doc: String::new(),
        };
        let mut handle = item("EventLoop", Vec::new(), None);
        handle.kind = RustItemKind::Struct;
        handle.shape = Some(TypeShape::Struct { type_params: Vec::new(), fields: Vec::new(), all_public: false });
        let mut caller = item("run_app", vec![("handler".to_string(), named("D"))], None);
        caller.trait_bounds.insert("D".to_string(), vec!["Driver".to_string()]);
        let lowered = lower_module("host", &[handle, caller], &[def], &[]);
        assert!(lowered.unsupported.is_empty(), "{:?}", lowered.unsupported);
        let register = lowered.fns.iter().find(|f| f.symbol == "rnx_host_driver_impl_register").unwrap();
        assert!(register.wrapper_body.contains("resumed: fn(EventLoop): Void"), "{}", register.wrapper_body);
        assert!(register.wrapper_body.contains("EventLoop.wrap(__raw0)"), "{}", register.wrapper_body);
        assert!(register.wrapper_body.contains("__w0.handle = 0"), "{}", register.wrapper_body);
    }

    #[test]
    fn trait_adapter_wraps_by_value_opaque_payloads_and_invalidates_them_after_the_callback() {
        let def = TraitDef {
            crate_name: None,
            name: "Driver".to_string(),
            path: vec!["host".to_string(), "Driver".to_string()],
            rust_path: "crate::host::Driver".to_string(),
            type_params: Vec::new(),
            type_param_defaults: Vec::new(),
            lifetimes: 0,
            methods: vec![TraitMethodDef {
                name: "window_event".to_string(),
                sig: FnSig {
                    params: vec![
                        ("self".to_string(), RnxTy::Ref { mutable: true, inner: Box::new(named("Self")) }),
                        ("id".to_string(), named("WindowId")),
                        ("event".to_string(), named("WindowEvent")),
                    ],
                    result: None,
                },
                doc: String::new(),
                callback_params: BTreeMap::new(),
                has_body: false,
            }],
            supertraits: Vec::new(),
            doc: String::new(),
        };
        let mut id = item("WindowId", Vec::new(), None);
        id.kind = RustItemKind::Struct;
        id.path = vec!["host".to_string(), "WindowId".to_string()];
        id.rust_def_path = vec!["host".to_string(), "WindowId".to_string()];
        id.shape = Some(TypeShape::Struct { type_params: Vec::new(), fields: Vec::new(), all_public: false });
        id.reachable = true;
        let mut event = item("WindowEvent", Vec::new(), None);
        event.kind = RustItemKind::Struct;
        event.path = vec!["host".to_string(), "WindowEvent".to_string()];
        event.rust_def_path = vec!["host".to_string(), "WindowEvent".to_string()];
        event.shape = Some(TypeShape::Struct { type_params: Vec::new(), fields: Vec::new(), all_public: false });
        event.reachable = true;
        let mut caller = item("run_app", vec![("handler".to_string(), named("D"))], None);
        caller.trait_bounds.insert("D".to_string(), vec!["Driver".to_string()]);
        let lowered = lower_module("host", &[id, event, caller], &[def], &[]);
        assert!(lowered.unsupported.is_empty(), "{:?}", lowered.unsupported);
        let register = lowered.fns.iter().find(|f| f.symbol == "rnx_host_driver_impl_register").unwrap();
        assert!(register.wrapper_body.contains("windowEvent: fn(WindowId, WindowEvent): Void"), "{}", register.wrapper_body);
        assert!(register.wrapper_body.contains("WindowId.wrap(__raw0)"), "{}", register.wrapper_body);
        assert!(register.wrapper_body.contains("WindowEvent.wrap(__raw1)"), "{}", register.wrapper_body);
        assert!(register.wrapper_body.contains("__w0.handle = 0"), "{}", register.wrapper_body);
        assert!(register.wrapper_body.contains("__w1.handle = 0"), "{}", register.wrapper_body);
        assert!(register.bridge_code.contains("__a0 as *const _ as u64"), "{}", register.bridge_code);
    }

    #[test]
    fn trait_adapter_omits_unit_payloads_from_the_rnx_callback_signature() {
        let event_loop = RnxTy::Ref {
            mutable: false,
            inner: Box::new(RnxTy::Named { path: vec!["host".to_string(), "EventLoop".to_string()], args: Vec::new() }),
        };
        let def = TraitDef {
            crate_name: None,
            name: "Handler".to_string(),
            path: vec!["host".to_string(), "Handler".to_string()],
            rust_path: "crate::host::Handler".to_string(),
            type_params: Vec::new(),
            type_param_defaults: Vec::new(),
            lifetimes: 0,
            methods: vec![TraitMethodDef {
                name: "user_event".to_string(),
                sig: FnSig {
                    params: vec![
                        ("self".to_string(), RnxTy::Ref { mutable: true, inner: Box::new(named("Self")) }),
                        ("event_loop".to_string(), event_loop),
                        ("event".to_string(), RnxTy::Unit),
                    ],
                    result: None,
                },
                doc: String::new(),
                callback_params: BTreeMap::new(),
                has_body: false,
            }],
            supertraits: Vec::new(),
            doc: String::new(),
        };
        let mut handle = item("EventLoop", Vec::new(), None);
        handle.kind = RustItemKind::Struct;
        handle.shape = Some(TypeShape::Struct { type_params: Vec::new(), fields: Vec::new(), all_public: false });
        let mut caller = item("run_app", vec![("handler".to_string(), named("H"))], None);
        caller.trait_bounds.insert("H".to_string(), vec!["Handler".to_string()]);
        let lowered = lower_module("host", &[handle, caller], &[def], &[]);
        assert!(lowered.unsupported.is_empty(), "{:?}", lowered.unsupported);
        let register = lowered.fns.iter().find(|f| f.symbol == "rnx_host_handler_impl_register").unwrap();
        assert!(register.wrapper_body.contains("userEvent: fn(EventLoop): Void"), "{}", register.wrapper_body);
        assert!(!register.wrapper_body.contains("userEvent(__w0, __raw1)"), "{}", register.wrapper_body);
    }

    #[test]
    fn trait_adapter_reports_unsupported_reference_parameters() {
        let def = TraitDef {
            crate_name: None,
            name: "Handler".to_string(),
            path: vec!["probe".to_string(), "Handler".to_string()],
            rust_path: "crate::probe::Handler".to_string(),
            type_params: Vec::new(),
            type_param_defaults: Vec::new(),
            lifetimes: 0,
            methods: vec![TraitMethodDef {
                name: "on_slice".to_string(),
                sig: FnSig {
                    params: vec![("self".to_string(), named("Self")), ("nums".to_string(), slice_of(RnxTy::I32))],
                    result: None,
                },
                doc: String::new(),
                callback_params: BTreeMap::new(),
                has_body: false,
            }],
            supertraits: Vec::new(),
            doc: String::new(),
        };
        let mut caller = item("drive", vec![("handler".to_string(), named("H"))], None);
        caller.trait_bounds.insert("H".to_string(), vec!["Handler".to_string()]);
        let lowered = lower_module("probe", &[caller], &[def], &[]);
        assert!(lowered.unsupported.iter().any(|entry| entry.reason.contains("unsupported reference parameter `nums`")), "{:?}", lowered.unsupported);
        let ctor = lowered.fns.iter().find(|f| f.rnx_name == "create").unwrap();
        assert!(!ctor.wrapper_body.contains("onSlice:"), "{}", ctor.wrapper_body);
        let drive = lowered.fns.iter().find(|f| f.rnx_name == "drive").unwrap();
        assert!(drive.wrapper_body.contains("handler: HandlerImpl"), "{}", drive.wrapper_body);
    }

    #[test]
    fn unrelated_monomorph_does_not_hide_a_foreign_trait_adapter() {
        let def = TraitDef {
            crate_name: None,
            name: "Handler".to_string(),
            path: vec!["probe".to_string(), "Handler".to_string()],
            rust_path: "crate::probe::Handler".to_string(),
            type_params: Vec::new(),
            type_param_defaults: Vec::new(),
            lifetimes: 0,
            methods: vec![TraitMethodDef {
                name: "on_tick".to_string(),
                sig: FnSig {
                    params: vec![("self".to_string(), named("Self")), ("count".to_string(), RnxTy::I32)],
                    result: None,
                },
                doc: String::new(),
                callback_params: BTreeMap::new(),
                has_body: false,
            }],
            supertraits: Vec::new(),
            doc: String::new(),
        };
        let mut caller = item(
            "drive",
            vec![("handler".to_string(), RnxTy::Ref { mutable: true, inner: Box::new(named("H")) })],
            None,
        );
        caller.is_generic = true;
        caller.type_params = vec!["H".to_string()];
        caller.trait_bounds.insert("H".to_string(), vec!["Handler".to_string()]);
        let monomorphs = vec![vec!["i32".to_string()]];
        let lowered = lower_module("probe", &[caller], &[def], &monomorphs);
        assert!(lowered.unsupported.is_empty(), "{:?}", lowered.unsupported);
        assert!(lowered.opaques.contains_key("HandlerImpl"));
        let drive = lowered.fns.iter().find(|f| f.rnx_name == "drive").unwrap();
        assert!(drive.wrapper_body.contains("handler: HandlerImpl"), "{}", drive.wrapper_body);
    }

    #[test]
    fn foreign_trait_with_unlowerable_method_is_reported() {
        let def = TraitDef {
            crate_name: None,
            name: "Odd".to_string(),
            path: vec!["probe".to_string(), "Odd".to_string()],
            rust_path: "crate::probe::Odd".to_string(),
            type_params: Vec::new(),
            type_param_defaults: Vec::new(),
            lifetimes: 0,
            methods: vec![TraitMethodDef {
                name: "bad".to_string(),
                sig: FnSig {
                    params: vec![("self".to_string(), named("Self")), ("bad".to_string(), named("NoShape"))],
                    result: None,
                },
                doc: String::new(),
                callback_params: BTreeMap::new(),
                has_body: false,
            }],
            supertraits: Vec::new(),
            doc: String::new(),
        };
        let mut caller = item("use_it", vec![("h".to_string(), RnxTy::Ref { mutable: true, inner: Box::new(named("O")) })], None);
        caller.trait_bounds.insert("O".to_string(), vec!["Odd".to_string()]);
        let lowered = lower_module("probe", &[caller], &[def], &[]);
        assert!(lowered.unsupported.iter().any(|entry| entry.reason.contains("method `bad` has a payload that does not lower")), "{:?}", lowered.unsupported);
        assert!(lowered.opaques.contains_key("OddImpl"), "{:?}", lowered.opaques.keys());
        let use_it = lowered.fns.iter().find(|f| f.symbol.contains("use_it")).unwrap();
        assert!(use_it.wrapper_body.contains("h: OddImpl"), "{}", use_it.wrapper_body);
    }

    #[test]
    fn foreign_trait_binds_type_parameter_from_call_site() {
        let def = TraitDef {
            crate_name: None,
            name: "Handler".to_string(),
            path: vec!["probe".to_string(), "Handler".to_string()],
            rust_path: "crate::probe::Handler".to_string(),
            type_params: vec!["T".to_string()],
            type_param_defaults: vec![None],
            lifetimes: 0,
            methods: vec![
                TraitMethodDef {
                    name: "on_start".to_string(),
                    sig: FnSig {
                        params: vec![("self".to_string(), named("Self")), ("value".to_string(), named("T"))],
                        result: None,
                    },
                    doc: String::new(),
                    callback_params: BTreeMap::new(),
                    has_body: false,
                },
                TraitMethodDef {
                    name: "on_tick".to_string(),
                    sig: FnSig {
                        params: vec![("self".to_string(), named("Self")), ("count".to_string(), RnxTy::I32)],
                        result: Some(RnxTy::I32),
                    },
                    doc: String::new(),
                    callback_params: BTreeMap::new(),
                    has_body: false,
                },
            ],
            supertraits: Vec::new(),
            doc: String::new(),
        };
        let mut caller = item(
            "drive",
            vec![
                ("handler".to_string(), RnxTy::Ref { mutable: true, inner: Box::new(named("H")) }),
                ("times".to_string(), RnxTy::I32),
            ],
            Some(RnxTy::I32),
        );
        caller.trait_bounds.insert("H".to_string(), vec!["Handler".to_string()]);
        caller.trait_bound_args.insert(("H".to_string(), "Handler".to_string()), vec![RnxTy::I32]);
        let lowered = lower_module("probe", &[caller], &[def], &[]);
        assert!(lowered.unsupported.is_empty(), "{:?}", lowered.unsupported);
        let ctor = lowered.fns.iter().find(|f| f.rnx_name == "create").unwrap();
        assert!(ctor.bridge_code.contains("impl crate::probe::Handler<i32> for RnxHandlerImplI32"), "{}", ctor.bridge_code);
        assert!(ctor.wrapper_body.contains("fn create(onStart: fn(Int): Void"), "{}", ctor.wrapper_body);
        assert!(lowered.opaques.contains_key("HandlerImplI32"));
        let drive = lowered.fns.iter().find(|f| f.rnx_name == "drive").unwrap();
        assert!(drive.wrapper_body.contains("handler: HandlerImplI32"), "{}", drive.wrapper_body);
    }

    #[test]
    fn call_site_monomorph_binds_a_generic_trait_method_payload() {
        let def = TraitDef {
            crate_name: None,
            name: "Handler".to_string(),
            path: vec!["probe".to_string(), "Handler".to_string()],
            rust_path: "crate::probe::Handler".to_string(),
            type_params: vec!["T".to_string()],
            type_param_defaults: vec![None],
            lifetimes: 0,
            methods: vec![TraitMethodDef {
                name: "on_event".to_string(),
                sig: FnSig {
                    params: vec![("self".to_string(), named("Self")), ("event".to_string(), named("T"))],
                    result: None,
                },
                doc: String::new(),
                callback_params: BTreeMap::new(),
                has_body: false,
            }],
            supertraits: Vec::new(),
            doc: String::new(),
        };
        let mut caller = item(
            "run_app",
            vec![("handler".to_string(), named("A"))],
            None,
        );
        caller.owner = Some("Runner".to_string());
        caller.type_params = vec!["T".to_string()];
        caller.fn_type_params = vec!["A".to_string()];
        caller.trait_bounds.insert("A".to_string(), vec!["Handler".to_string()]);
        caller.trait_bound_args.insert(("A".to_string(), "Handler".to_string()), vec![named("T")]);

        let monomorphs = vec![vec!["i32".to_string(), "MyHandler".to_string()]];
        let lowered = lower_module("probe", &[caller.clone()], &[def.clone()], &monomorphs);
        assert!(lowered.unsupported.is_empty(), "{:?}", lowered.unsupported);
        let ctor = lowered.fns.iter().find(|f| f.rnx_name == "create").unwrap();
        assert!(ctor.bridge_code.contains("impl crate::probe::Handler<i32> for RnxHandlerImplI32"), "{}", ctor.bridge_code);
        assert!(ctor.wrapper_body.contains("fn create(onEvent: fn(Int): Void"), "{}", ctor.wrapper_body);
        assert!(lowered.opaques.contains_key("HandlerImplI32"));

        let unbound = lower_module("probe", &[caller], &[def], &[]);
        assert!(unbound.unsupported.iter().any(|entry| {
            entry.reason.contains("type parameter `T` needs a concrete binding from an rnx call site")
        }), "{:?}", unbound.unsupported);
    }

    #[test]
    fn generic_enum_payload_substitutes_the_type_argument() {
        let token = OpaqueInfo {
            rnx_name: "Token".to_string(), rust_path: "crate::probe::Token".to_string(),
            module_path: vec!["probe".to_string()], destroy_symbol: "rnx_probe_token_destroy".to_string(),
            destroy_alias: "rustTokenDestroy".to_string(), doc: String::new(), has_default_ctor: false,
            facade_name: "Token".to_string(), variant_index: 0, generic_types: Vec::new(), type_params: Vec::new(),
            from_config: false, facade_suffix_override: None,
        };
        let opaques = BTreeMap::from([("Token".to_string(), token)]);
        let event = EnumInfo {
            rnx_name: "Event".to_string(), rust_path: "crate::probe::Event".to_string(),
            module_path: vec!["probe".to_string()], type_params: vec!["T".to_string()],
            variants: vec![
                ("Nop".to_string(), Vec::new()),
                ("Token".to_string(), vec![named("T")]),
            ],
            field_names: BTreeMap::new(), doc: String::new(), partial: false,
        };
        let enums = BTreeMap::from([("Event".to_string(), event)]);
        let ty = RnxTy::Named {
            path: vec!["probe".to_string(), "Event".to_string()],
            args: vec![named("Token")],
        };
        let info = tagged_info(&ty, &enums, &BTreeMap::new(), &opaques, &BTreeSet::new(), 0).unwrap();
        assert_eq!(info.variants.len(), 2);
        let payload = &info.variants[1].1[0];
        assert!(matches!(&payload.kind, PayloadKind::Opaque { rust_path, .. } if rust_path == "crate::probe::Token"), "{payload:?}");
        assert_eq!(payload.rnx_type, "Token");
        let declarations = type_declarations(&BTreeMap::new(), &enums, &opaques);
        assert!(declarations.contains("pub enum Event<T> {"), "{declarations}");
        assert!(declarations.contains("    Token(T),"), "{declarations}");
    }

    #[test]
    fn generic_enum_variant_with_nested_type_parameter_payload_is_declared() {
        let event = EnumInfo {
            rnx_name: "PollType".to_string(), rust_path: "probe::PollType".to_string(),
            module_path: vec!["probe".to_string()], type_params: vec!["T".to_string()],
            variants: vec![
                ("Poll".to_string(), Vec::new()),
                ("Wait".to_string(), vec![RnxTy::Option(Box::new(named("T")))]),
            ],
            field_names: BTreeMap::new(), doc: String::new(), partial: false,
        };
        let structs = BTreeMap::new();
        let enums = BTreeMap::from([("PollType".to_string(), event)]);
        let declarations = type_declarations(&structs, &enums, &BTreeMap::new());
        assert!(declarations.contains("pub enum PollType<T> {"), "{declarations}");
        assert!(declarations.contains("    Wait(T?),"), "{declarations}");
        let known: BTreeSet<String> = ["Int", "Float", "Bool", "String", "Result", "Option", "UInt8View"]
            .iter().map(|name| name.to_string()).collect();
        assert_eq!(
            generic_variant_field_type(
                &RnxTy::Option(Box::new(named("T"))),
                &structs,
                &["T".to_string()],
                &known,
            ),
            Some("T?".to_string())
        );
    }

    #[test]
    fn tagged_trait_callback_buffer_handle_is_released_after_decode() {
        let mut command = item("Command", Vec::new(), None);
        command.kind = RustItemKind::Enum;
        command.path = vec!["probe".to_string(), "Command".to_string()];
        command.shape = Some(TypeShape::Enum {
            type_params: Vec::new(),
            variants: vec![
                ("Nop".to_string(), Vec::new()),
                ("Add".to_string(), vec![RnxTy::I32, RnxTy::I32]),
            ],
            field_names: BTreeMap::new(),
        });
        let def = TraitDef {
            crate_name: None,
            name: "Handler".to_string(),
            path: vec!["probe".to_string(), "Handler".to_string()],
            rust_path: "crate::probe::Handler".to_string(),
            type_params: Vec::new(),
            type_param_defaults: Vec::new(),
            lifetimes: 0,
            methods: vec![TraitMethodDef {
                name: "on_command".to_string(),
                sig: FnSig {
                    params: vec![
                        ("self".to_string(), named("Self")),
                        ("command".to_string(), named("Command")),
                    ],
                    result: None,
                },
                doc: String::new(),
                callback_params: BTreeMap::new(),
                has_body: false,
            }],
            supertraits: Vec::new(),
            doc: String::new(),
        };
        let mut caller = item("drive", vec![("handler".to_string(), named("H"))], None);
        caller.trait_bounds.insert("H".to_string(), vec!["Handler".to_string()]);
        let lowered = lower_module("probe", &[command, caller], &[def], &[]);
        assert!(lowered.unsupported.is_empty(), "{:?}", lowered.unsupported);
        let register = lowered.fns.iter().find(|entry| entry.symbol == "rnx_probe_handler_impl_register").unwrap();
        assert!(register.wrapper_body.contains("let __buf0 = new ByteBuffer(__raw0)"), "{}", register.wrapper_body);
        assert!(register.wrapper_body.contains("__buf0.handle = 0;"), "{}", register.wrapper_body);
    }

    #[test]
    fn fn_once_callback_uses_the_one_shot_guard() {
        let mut function = item("consume", vec![(
            "cb".to_string(),
            RnxTy::Callback { kind: CallbackKind::FnOnce, inputs: Vec::new(), output: Some(Box::new(RnxTy::I32)) },
        )], Some(RnxTy::I32));
        function.callback_params.insert("cb".to_string(), RnxTy::Callback {
            kind: CallbackKind::FnOnce, inputs: Vec::new(), output: Some(Box::new(RnxTy::I32)),
        });
        let (fns, _) = lower_items("probe", &[function], &[]);
        assert_eq!(fns.len(), 1, "{fns:?}");
        assert!(fns[0].bridge_code.contains("RnxCallbackGuard::enter(cb_ctx)"), "{}", fns[0].bridge_code);
        assert!(fns[0].bridge_code.contains("let __cb0 = move || -> i32"), "{}", fns[0].bridge_code);
        assert!(fns[0].wrapper_body.contains("cb: fn(): Int"), "{}", fns[0].wrapper_body);
    }

    #[test]
    fn std_value_shapes_lower_to_scalar_conversions_and_handles() {
        let nonzero = RnxTy::Named {
            path: vec!["std".to_string(), "num".to_string(), "NonZeroU32".to_string()],
            args: Vec::new(),
        };
        let layout = payload_layout(
            &nonzero, &BTreeMap::new(), &BTreeMap::new(), &BTreeMap::new(), &BTreeSet::new(), 0,
        ).unwrap();
        assert!(matches!(layout.kind, PayloadKind::Convert { .. }), "{layout:?}");
        let handles = std_opaques("probe");
        assert!(handles.iter().any(|info| info.rnx_name == "Instant" && info.rust_path == "std::time::Instant"));
        assert!(handles.iter().any(|info| {
            info.rnx_name == "NonNullCVoid" && info.rust_path == "std::ptr::NonNull<std::ffi::c_void>"
        }));
    }

    #[test]
    fn std_scalar_conversions_cover_every_integer_width() {
        let widths: Vec<(&str, &str)> = vec![
            ("NonZeroU8", "u8"), ("NonZeroU16", "u16"), ("NonZeroU32", "u32"),
            ("NonZeroU64", "u64"), ("NonZeroU128", "u128"), ("NonZeroUsize", "usize"),
            ("NonZeroI8", "i8"), ("NonZeroI16", "i16"), ("NonZeroI32", "i32"),
            ("NonZeroI64", "i64"), ("NonZeroI128", "i128"), ("NonZeroIsize", "isize"),
        ];
        for (name, rust_ty) in widths {
            let ty = RnxTy::Named { path: vec!["std".into(), "num".into(), name.into()], args: Vec::new() };
            let conv = std_scalar_conversion(&ty).unwrap_or_else(|| panic!("{name} has no shape"));
            assert_eq!(conv.rnx_type, "Int");
            assert!(conv.to_rust.contains(&format!("std::num::NonZero")), "{name}: {}", conv.to_rust);
            assert!(conv.to_rust.contains(rust_ty), "{name}: {}", conv.to_rust);
            assert!(conv.to_rust.contains("rnx_panic"), "{name}: {}", conv.to_rust);
            assert!(conv.to_rust.contains("{param}"), "{name}: {}", conv.to_rust);
            assert!(!conv.to_rust.contains("unwrap_or"), "{name}: {}", conv.to_rust);
            assert_eq!(conv.from_rust, "({value}).get()");
        }
        let generic = RnxTy::Named {
            path: vec!["std".into(), "num".into(), "NonZero".into()],
            args: vec![RnxTy::U32],
        };
        let conv = std_scalar_conversion(&generic).unwrap();
        assert!(conv.to_rust.contains("NonZeroU32"), "{}", conv.to_rust);
        for scalar in [RnxTy::I8, RnxTy::I16, RnxTy::I32, RnxTy::I64, RnxTy::Isize,
                       RnxTy::U8, RnxTy::U16, RnxTy::U32, RnxTy::U64, RnxTy::Usize] {
            let ty = RnxTy::Named {
                path: vec!["std".into(), "num".into(), "Wrapping".into()],
                args: vec![scalar],
            };
            let conv = std_scalar_conversion(&ty).unwrap_or_else(|| panic!("Wrapping shape missing"));
            assert_eq!(conv.rnx_type, "Int");
            assert_eq!(conv.from_rust, "({value}).0");
        }
    }

    #[test]
    fn std_os_string_shapes_cross_as_strings() {
        for name in ["PathBuf", "Path", "OsString", "OsStr"] {
            let ty = RnxTy::Named { path: vec!["std".into(), name.into()], args: Vec::new() };
            let conv = std_scalar_conversion(&ty).unwrap_or_else(|| panic!("{name} has no shape"));
            assert_eq!(conv.rnx_type, "String");
            assert!(matches!(conv.inner, PayloadKind::String));
        }
        let cow = RnxTy::Named {
            path: vec!["std".into(), "borrow".into(), "Cow".into()],
            args: vec![RnxTy::Str],
        };
        let conv = std_scalar_conversion(&cow).unwrap();
        assert_eq!(conv.rnx_type, "String");
        assert!(conv.to_rust.contains("Cow::Owned"));
        assert_eq!(conv.from_rust, "({value}).into_owned()");
        let cow_bytes = RnxTy::Named {
            path: vec!["std".into(), "borrow".into(), "Cow".into()],
            args: vec![RnxTy::Slice(Box::new(RnxTy::U8))],
        };
        assert!(std_scalar_conversion(&cow_bytes).is_none());
    }

    #[test]
    fn range_inclusive_shape_uses_a_declared_constructor() {
        let ty = RnxTy::Named {
            path: vec!["std".into(), "ops".into(), "RangeInclusive".into()],
            args: vec![RnxTy::U32],
        };
        let name = item("inclusive_sum", vec![("r".into(), ty.clone())], Some(RnxTy::U32));
        let mut shapes = BTreeMap::new();
        augment_std_structs("probe", &[name], &mut shapes);
        let info = shapes.get("RangeInclusiveU32").unwrap();
        assert_eq!(info.rust_path, "std::ops::RangeInclusive<u32>");
        let conv = info.convert.as_ref().unwrap();
        assert_eq!(conv.to_rust, "std::ops::RangeInclusive::new({start}, {end})");
        assert_eq!(conv.from_rust, vec!["({value}).start()", "({value}).end()"]);
    }

    #[test]
    fn tuple_payloads_and_borrowed_string_slices_have_layouts() {
        let tuple = RnxTy::Tuple(vec![RnxTy::I32, RnxTy::I64]);
        let layout = payload_layout(
            &tuple, &BTreeMap::new(), &BTreeMap::new(), &BTreeMap::new(), &BTreeSet::new(), 0,
        ).unwrap();
        assert!(matches!(layout.kind, PayloadKind::Tuple { .. }), "{layout:?}");
        let option_str = RnxTy::Option(Box::new(RnxTy::Ref {
            mutable: false, inner: Box::new(RnxTy::Str),
        }));
        let layout = payload_layout(
            &option_str, &BTreeMap::new(), &BTreeMap::new(), &BTreeMap::new(), &BTreeSet::new(), 0,
        ).unwrap();
        assert!(matches!(layout.kind, PayloadKind::String), "{layout:?}");
    }

    #[test]
    fn free_function_call_path_prefers_the_canonical_reexport_path() {
        let mut function = item("browser_supported", Vec::new(), None);
        function.rust_def_path = vec!["util".to_string(), "browser_supported".to_string()];
        assert_eq!(call_path("wgpu", &function), "crate::wgpu::util");
        let lowered = lower_module_with_promise("wgpu", &[function], &[], &[], false, false);
        assert!(
            lowered.fns.iter().any(|f| f.bridge_code.contains("crate::wgpu::util::browser_supported")),
            "{:?}",
            lowered.fns.iter().map(|f| &f.bridge_code).collect::<Vec<_>>()
        );
    }

    #[test]
    fn async_promise_with_out_slots_keeps_call_arguments() {
        let mut renderer = item("Renderer", Vec::new(), None);
        renderer.kind = RustItemKind::Struct;
        renderer.path = vec!["Renderer".to_string()];
        renderer.shape = Some(TypeShape::Struct {
            type_params: Vec::new(), fields: Vec::new(), all_public: false,
        });
        let result = value_struct("Stats", vec![("count".to_string(), RnxTy::I32)]);
        let mut render = item("render", vec![
            ("this".to_string(), named("Renderer")),
            ("device".to_string(), RnxTy::I64),
            ("label".to_string(), RnxTy::Str),
        ], Some(named("Stats")));
        render.is_async = true;
        let items = vec![renderer, result, render];
        let lowered = lower_module_with_promise("probe", &items, &[], &[], true, false);
        let future = lowered.fns.iter().find(|f| f.symbol.starts_with("rnx_future_")).unwrap();
        assert!(future.bridge_code.contains("Box::new(crate::probe::render("), "{}", future.bridge_code);
        assert!(future.bridge_code.contains("std::ptr::read((this_ as usize)"), "{}", future.bridge_code);
        assert!(future.bridge_code.contains("device as i64"), "{}", future.bridge_code);
        assert!(future.import_line.contains("label_ptr: Int"), "{}", future.import_line);
    }

    #[test]
    fn optional_bool_bits_are_hoisted_before_the_switch() {
        let lines = rnx_optional_slot_exprs(
            "flag",
            &PayloadKind::Scalar { rust_ty: "bool".to_string(), float: false },
            "flag_tag",
            "flag_bits",
        );
        assert!(lines.iter().all(|line| !line.contains("case .Some")), "{lines:?}");
        assert!(lines.iter().all(|line| !line.contains("case .None")), "{lines:?}");
        assert!(lines.iter().any(|line| line.contains("flag ?? false")), "{lines:?}");
        assert!(lines.iter().any(|line| line.contains("if flag != null")), "{lines:?}");
    }

    #[test]
    fn async_promise_with_out_slots_passes_the_buffer() {
        let mut builder = item("Builder", Vec::new(), None);
        builder.kind = RustItemKind::Struct;
        builder.path = vec!["Builder".to_string()];
        builder.shape = Some(TypeShape::Struct {
            type_params: Vec::new(), fields: Vec::new(), all_public: false,
        });
        let result = value_struct("Stats", vec![("count".to_string(), RnxTy::I32)]);
        let mut render = item("render", vec![("x".to_string(), RnxTy::I32)], Some(named("Stats")));
        render.is_async = true;
        render.kind = RustItemKind::Method;
        render.owner = Some("Builder".to_string());
        render.path = vec!["Builder".to_string()];
        let lowered = lower_module_with_promise("probe", &[builder, result, render], &[], &[], true, false);
        let f = lowered.fns.iter().find(|f| f.symbol.starts_with("rnx_future_")).unwrap();
        assert!(f.wrapper_body.contains("let out_slots = ByteBuffer.allocate(8)"), "{}", f.wrapper_body);
        assert!(f.wrapper_body.contains("rustBuilderRender(x, out_slots.handle, done)"), "{}", f.wrapper_body);
    }

    #[test]
    fn bool_param_bits_are_hoisted_before_the_call() {
        let mut prelude = Vec::new();
        let mut counter = 0;
        let bits = rnx_param_bits_in_scope(
            &PayloadKind::Scalar { rust_ty: "bool".to_string(), float: false },
            "flag", "tmp", &mut counter, &mut prelude, &BTreeMap::new(), false,
        );
        assert!(!bits.contains("if "), "{bits}");
        assert!(prelude.iter().any(|line| line.contains("let tmp_0: Int = 0")), "{prelude:?}");
        assert!(prelude.iter().any(|line| line.contains("if flag { tmp_0 = 1 }")), "{prelude:?}");
    }

    #[test]
    fn async_result_tuple_uses_a_named_wrapper_type() {
        let mut builder = item("Builder", Vec::new(), None);
        builder.kind = RustItemKind::Struct;
        builder.path = vec!["Builder".to_string()];
        builder.shape = Some(TypeShape::Struct {
            type_params: Vec::new(), fields: Vec::new(), all_public: false,
        });
        let mut build = item("build", vec![("x".to_string(), RnxTy::I32)], Some(
            RnxTy::Result(
                Box::new(RnxTy::Tuple(vec![RnxTy::I32, RnxTy::Str])),
                Box::new(named("String")),
            ),
        ));
        build.is_async = true;
        build.kind = RustItemKind::Method;
        build.owner = Some("Builder".to_string());
        build.path = vec!["Builder".to_string()];
        let lowered = lower_module_with_promise("probe", &[builder, build], &[], &[], true, false);
        let f = lowered.fns.iter().find(|f| f.rnx_name == "build").unwrap();
        assert!(f.tuple_result.is_some(), "{:?}", lowered.unsupported);
        assert!(f.wrapper_body.contains("Promise<BuildResult>"), "{}", f.wrapper_body);
        assert!(f.wrapper_body.contains("Promise.withResolvers<BuildResult>"), "{}", f.wrapper_body);
        assert!(!f.wrapper_body.contains("(Int, String)"), "{}", f.wrapper_body);
        let declarations = tuple_result_declarations(&lowered.fns);
        assert!(declarations.contains("pub struct BuildResult {"), "{}", declarations);
    }

    #[test]
    fn async_promise_plan_emits_bridge_prelude_before_the_future() {
        let function = item("render", vec![("x".to_string(), RnxTy::I32)], Some(RnxTy::I32));
        let layout = ResultLayout {
            kind: ResultKind::Scalar(Slot::Int),
            rust_type: "i32".to_string(),
            rnx_type: "Int".to_string(),
            native_type: "Int".to_string(),
        };
        let plan = async_promise_plan(
            "probe", &function, "rnx_probe_render", "crate::probe::render",
            Some(&RnxTy::I32), &layout, false, false, None, false,
            &[("x".to_string(), Slot::Int)], &["x as i64".to_string()],
            &["let __rnx_pre = ByteBuffer.fromString(x)".to_string()],
            &["let __lift0 = crate::probe::prepare();".to_string()],
            &["x: Int".to_string()], &["x: Int".to_string()], &["x".to_string()],
            "rustRender", &BTreeMap::new(), &BTreeMap::new(), &BTreeMap::new(),
        ).unwrap();
        assert!(plan.bridge_code.contains("let __lift0 = crate::probe::prepare();"), "{}", plan.bridge_code);
        assert!(!plan.bridge_code.contains("ByteBuffer.fromString"), "{}", plan.bridge_code);
        assert!(plan.wrapper_body.contains("let __rnx_pre = ByteBuffer.fromString(x)"), "{}", plan.wrapper_body);
        assert!(plan.bridge_code.contains("Box::new(crate::probe::render(x as i64))"), "{}", plan.bridge_code);
        let prelude_at = plan.bridge_code.find("let __lift0").unwrap();
        let future_at = plan.bridge_code.find("let fut:").unwrap();
        assert!(prelude_at < future_at, "{}", plan.bridge_code);
    }

    #[test]
    fn unbound_generic_destroy_exports_are_reported_and_skipped() {
        let generic = item("make", Vec::new(), Some(RnxTy::Named {
            path: vec!["A".to_string()], args: Vec::new(),
        }));
        let lowered = lower_module_with_promise("probe", &[generic], &[], &[], false, false);
        assert!(!lowered.fns.iter().any(|f| f.bridge_code.contains("destroy")), "{:?}", lowered.fns);
        assert!(lowered.unsupported.iter().any(|entry| {
            entry.name == "A" && entry.reason.contains("unbound generic parameter `A`")
        }), "{:?}", lowered.unsupported);
    }

    #[test]
    fn unnameable_alias_and_bare_external_types_use_canonical_paths_or_are_skipped() {
        let mut label = item("Label", Vec::new(), None);
        label.kind = RustItemKind::TypeAlias;
        label.rust_def_path = vec!["Label".to_string()];
        let mut error = item("BufferAsyncError", Vec::new(), None);
        error.rust_def_path = vec!["BufferAsyncError".to_string()];
        let make_label = item("make_label", Vec::new(), Some(RnxTy::Named {
            path: vec!["Label".to_string()], args: Vec::new(),
        }));
        let make_error = item("make_error", Vec::new(), Some(RnxTy::Named {
            path: vec!["BufferAsyncError".to_string()], args: Vec::new(),
        }));
        let lowered = lower_module_with_promise(
            "probe", &[label, error, make_label, make_error], &[], &[], false, false,
        );
        assert!(lowered.fns.iter().any(|f| f.bridge_code.contains("*mut crate::probe::BufferAsyncError")),
            "{:?}", lowered.fns.iter().map(|f| &f.bridge_code).collect::<Vec<_>>());
        assert!(!lowered.fns.iter().any(|f| f.symbol.contains("label_destroy")));
        assert!(lowered.unsupported.iter().any(|entry| {
            entry.name == "Label" && entry.reason.contains("type alias")
        }), "{:?}", lowered.unsupported);
    }

    fn opaque_info(rnx_name: &str, facade_name: &str, variant_index: usize) -> OpaqueInfo {
        OpaqueInfo {
            rnx_name: rnx_name.to_string(),
            rust_path: format!("crate::probe::{rnx_name}"),
            module_path: vec!["probe".to_string()],
            destroy_symbol: format!("rnx_probe_{rnx_name}_destroy"),
            destroy_alias: format!("rust{rnx_name}Destroy"),
            doc: String::new(),
            has_default_ctor: false,
            facade_name: facade_name.to_string(),
            facade_suffix_override: None,
            variant_index,
            generic_types: Vec::new(),
            type_params: Vec::new(),
            from_config: false,
        }
    }

    #[test]
    fn facade_wrap_uses_enum_and_struct_defaults_for_constructor() {
        let info = opaque_info("Video", "Video", 0);
        let opaques = BTreeMap::from([("Video".to_string(), info.clone())]);
        let enums = BTreeMap::from([("Pixel".to_string(), EnumInfo {
            rnx_name: "Pixel".to_string(),
            rust_path: "crate::probe::Pixel".to_string(),
            module_path: Vec::new(),
            type_params: Vec::new(),
            variants: vec![("None".to_string(), Vec::new()), ("RGBA".to_string(), Vec::new())],
            field_names: BTreeMap::new(),
            doc: String::new(),
            partial: false,
        })]);
        let structs = BTreeMap::from([("Size".to_string(), StructInfo {
            rnx_name: "Size".to_string(),
            rust_path: "crate::probe::Size".to_string(),
            module_path: Vec::new(),
            fields: vec![
                StructField { name: "w".to_string(), rnx_type: "Int".to_string(), slot: Slot::Int, kind: StructFieldKind::Scalar { rust_ty: "i64".to_string() } },
                StructField { name: "text".to_string(), rnx_type: "String".to_string(), slot: Slot::Int, kind: StructFieldKind::String },
            ],
            convert: None,
            bitflags: None,
            doc: String::new(),
            generic_args: Vec::new(),
        })]);
        let ctor = BridgeFn {
            symbol: "rnx_probe_Video_create".to_string(),
            rnx_name: "create".to_string(),
            module_path: vec!["probe".to_string()],
            owner: Some("Video".to_string()),
            doc: String::new(),
            bridge_code: String::new(),
            import_line: String::new(),
            wrapper_body: "fn create(format: Pixel, size: Size, width: Int): Video {\n    let result = 0\n    unsafe { result = rustVideoCreate(format, size, width) }\n    return Video.wrap(result)\n}\n".to_string(),
            keep_symbols: Vec::new(),
            buffer_types: Vec::new(),
            needs_plain_fn: false,
            needs_async_shim: false,
            is_static: true,
            facade_params: vec![
                ("format".to_string(), "Pixel".to_string(), "format".to_string()),
                ("size".to_string(), "Size".to_string(), "size".to_string()),
                ("width".to_string(), "Int".to_string(), "width".to_string()),
            ],
            facade_type_params: BTreeMap::new(),
            facade_result_type_param: None,
            facade_result_type: "Video".to_string(),
            native_alias: "rustVideoCreate".to_string(),
            native_args: Vec::new(),
            prelude_lines: Vec::new(),
            tuple_result: None,
            is_async_promise: false,
        };
        let defaults = FacadeDefaults { enums: &enums, structs: &structs, opaques: &opaques };
        let classes = concrete_class_declaration_named("Video", &info, &[ctor], None, &defaults);
        assert!(classes.contains("init(format: Pixel, size: Size, width: Int)"), "{classes}");
        assert!(classes.contains("new Video(Pixel.RGBA, Size(0, \"\"), 0)"), "{classes}");
        assert!(!classes.contains("new Video(0, 0, 0)"), "{classes}");
    }

    #[test]
    fn facade_wrap_defers_constructor_with_opaque_param() {
        let info = opaque_info("Context", "Context", 0);
        let inner = opaque_info("Inner", "Inner", 0);
        let opaques = BTreeMap::from([
            ("Context".to_string(), info.clone()),
            ("Inner".to_string(), inner),
        ]);
        let ctor = BridgeFn {
            symbol: "rnx_probe_Context_create".to_string(),
            rnx_name: "create".to_string(),
            module_path: vec!["probe".to_string()],
            owner: Some("Context".to_string()),
            doc: String::new(),
            bridge_code: String::new(),
            import_line: String::new(),
            wrapper_body: "fn create(inner: Inner): Context {\n    let result = 0\n    unsafe { result = rustContextCreate(inner.handle) }\n    return Context.wrap(result)\n}\n".to_string(),
            keep_symbols: Vec::new(),
            buffer_types: Vec::new(),
            needs_plain_fn: false,
            needs_async_shim: false,
            is_static: true,
            facade_params: vec![("inner".to_string(), "Inner".to_string(), "inner".to_string())],
            facade_type_params: BTreeMap::new(),
            facade_result_type_param: None,
            facade_result_type: "Context".to_string(),
            native_alias: "rustContextCreate".to_string(),
            native_args: Vec::new(),
            prelude_lines: Vec::new(),
            tuple_result: None,
            is_async_promise: false,
        };
        let defaults = FacadeDefaults { enums: &BTreeMap::new(), structs: &BTreeMap::new(), opaques: &opaques };
        let classes = concrete_class_declaration_named("Context", &info, &[ctor], None, &defaults);
        assert!(classes.contains("init(handle: Int) { this.handle = handle }"), "{classes}");
        assert!(classes.contains("static fn wrap(handle: Int): Context { return new Context(handle) }"), "{classes}");
        assert!(classes.contains("static fn create(inner: Inner): Context"), "{classes}");
        assert!(!classes.contains("new Context(0)"), "{classes}");
    }

    #[test]
    fn facade_static_void_method_does_not_return_this() {
        let info = OpaqueInfo {
            rnx_name: "Buffer".to_string(),
            rust_path: "crate::probe::Buffer".to_string(),
            module_path: vec!["probe".to_string()],
            destroy_symbol: "rnx_probe_Buffer_destroy".to_string(),
            destroy_alias: "rustBufferDestroy".to_string(),
            doc: String::new(),
            has_default_ctor: false,
            facade_name: "Buffer".to_string(),
            facade_suffix_override: None,
            variant_index: 0,
            generic_types: Vec::new(),
            type_params: Vec::new(),
            from_config: false,
        };
        let f = BridgeFn {
            symbol: "rnx_probe_Buffer_read".to_string(),
            rnx_name: "read".to_string(),
            module_path: vec!["probe".to_string()],
            owner: Some("Buffer".to_string()),
            doc: String::new(),
            bridge_code: String::new(),
            import_line: String::new(),
            wrapper_body: "fn read(): Void {\n    unsafe { rustBufferRead() }\n    return this\n}\n".to_string(),
            keep_symbols: Vec::new(),
            buffer_types: Vec::new(),
            needs_plain_fn: false,
            needs_async_shim: false,
            is_static: true,
            facade_params: Vec::new(),
            facade_type_params: BTreeMap::new(),
            facade_result_type_param: None,
            facade_result_type: "Void".to_string(),
            native_alias: "rustBufferRead".to_string(),
            native_args: Vec::new(),
            prelude_lines: Vec::new(),
            tuple_result: None,
            is_async_promise: false,
        };
        let opaques = BTreeMap::from([("Buffer".to_string(), info.clone())]);
        let classes = facade_class_declaration("Buffer", &[&info], &[f], &opaques, &FacadeDefaults { enums: &BTreeMap::new(), structs: &BTreeMap::new(), opaques: &opaques });
        assert!(classes.contains("static fn read()"), "{classes}");
        assert!(!classes.contains("return this"), "{classes}");
    }

    #[test]
    fn facade_declaration_does_not_emit_reserved_new_method() {
        let mut info = opaque_info("PixmapMut", "PixmapMut", 0);
        info.rust_path = "crate::PixmapMut".to_string();
        let opaques = BTreeMap::from([("PixmapMut".to_string(), info.clone())]);
        let externals = BTreeMap::from([("PixmapMut".to_string(), "crate::PixmapMut".to_string())]);
        let constructors = BTreeMap::from([(
            "PixmapMut".to_string(),
            BTreeMap::from([("new".to_string(), "fn() -> Self".to_string())]),
        )]);
        let (fns, unsupported) = opaque_constructor_fns("probe", &externals, &constructors, &opaques);
        assert!(unsupported.is_empty(), "{unsupported:?}");
        assert!(fns[0].wrapper_body.starts_with("fn create("));
        let classes = facade_class_declaration("PixmapMut", &[&info], &fns, &BTreeMap::new(), &FacadeDefaults { enums: &BTreeMap::new(), structs: &BTreeMap::new(), opaques: &BTreeMap::new() });
        assert!(!classes.contains("fn new("), "{classes}");
    }

    #[test]
    fn associated_self_result_lowers_to_create() {
        let mut context = item("Context", Vec::new(), None);
        context.item_id = "5028".to_string();
        context.kind = RustItemKind::Struct;
        context.path = vec!["ffmpeg".into(), "codec".into(), "context".into(), "Context".into()];
        context.rust_def_path = context.path.clone();
        context.shape = Some(TypeShape::Struct {
            type_params: Vec::new(), fields: Vec::new(), all_public: false,
        });
        let mut new = item("new", Vec::new(), Some(RnxTy::Named {
            path: vec!["Self".into()], args: Vec::new(),
        }));
        new.owner = Some("Context".to_string());
        new.path = context.path.clone();
        new.rust_def_path = context.rust_def_path.clone();
        new.item_id = "5029".to_string();
        new.owner_id = Some(context.item_id.clone());
        let lowered = lower_module_with_promise("ffmpeg", &[context, new], &[], &[], false, false);
        assert!(lowered.unsupported.is_empty(), "{:?}", lowered.unsupported);
        assert!(lowered.fns.iter().any(|f| f.rnx_name == "create"));
    }

    #[test]
    fn receiver_and_ref_param_mutability_is_preserved() {
        fn fixture(mutable: bool) -> Vec<RustItem> {
            let mut owner = item("Loop", Vec::new(), None);
            owner.item_id = "7001".to_string();
            owner.kind = RustItemKind::Struct;
            owner.path = vec!["probe".into(), "Loop".into()];
            owner.rust_def_path = owner.path.clone();
            owner.shape = Some(TypeShape::Struct {
                type_params: Vec::new(), fields: Vec::new(), all_public: false,
            });
            let mut method = item("poll", vec![
                ("self".to_string(), RnxTy::Ref { mutable, inner: Box::new(named("Self")) }),
                ("target".to_string(), RnxTy::Ref { mutable, inner: Box::new(named("Loop")) }),
            ], Some(RnxTy::I32));
            method.kind = RustItemKind::Method;
            method.owner = Some("Loop".to_string());
            method.path = owner.path.clone();
            method.rust_def_path = owner.path.clone();
            method.item_id = "7002".to_string();
            method.owner_id = Some(owner.item_id.clone());
            vec![owner, method]
        }
        let lowered = lower_module_with_promise("probe", &fixture(false), &[], &[], false, false);
        assert!(lowered.unsupported.is_empty(), "{:?}", lowered.unsupported);
        let f = lowered.fns.iter().find(|f| f.rnx_name == "poll").unwrap();
        assert!(f.bridge_code.contains("&*((this as usize) as *const"), "{}", f.bridge_code);
        assert!(!f.bridge_code.contains("&mut *((this as usize)"), "{}", f.bridge_code);
        assert!(f.bridge_code.contains("&*((target as usize) as *const"), "{}", f.bridge_code);

        let lowered = lower_module_with_promise("probe", &fixture(true), &[], &[], false, false);
        assert!(lowered.unsupported.is_empty(), "{:?}", lowered.unsupported);
        let f = lowered.fns.iter().find(|f| f.rnx_name == "poll").unwrap();
        assert!(f.bridge_code.contains("&mut *((this as usize) as *mut"), "{}", f.bridge_code);
        assert!(f.bridge_code.contains("&mut *((target as usize) as *mut"), "{}", f.bridge_code);
    }

    #[test]
    fn symbol_stem_strips_generic_rendering_from_path_segments() {
        let parts = vec![
            "wgpu_types".to_string(),
            "device".to_string(),
            "DeviceDescriptor<Label>".to_string(),
        ];
        assert_eq!(symbol_stem(&parts), "wgpu_types_device_DeviceDescriptor");
    }

    #[test]
    fn leftover_projection_is_reported_not_emitted() {
        let proj = item("get", vec![("x".into(), RnxTy::Assoc {
            self_ty: Box::new(named("Self")),
            trait_path: vec!["Iterator".into()],
            trait_args: Vec::new(),
            name: "Item".into(),
            args: Vec::new(),
        })], Some(RnxTy::I32));
        let (fns, unsupported) = lower_items("probe", &[proj], &[]);
        assert!(fns.is_empty(), "{fns:?}");
        assert!(unsupported.iter().any(|e| {
            e.name == "get" && e.reason.contains("unresolved associated type projection `<Self as Iterator>::Item`")
        }), "{unsupported:?}");
    }

    #[test]
    fn generic_projection_binds_through_assoc_binding_at_monomorph() {
        let mut first = item("first", vec![("i".into(), named("I"))], Some(RnxTy::Option(Box::new(RnxTy::Assoc {
            self_ty: Box::new(named("I")),
            trait_path: vec!["Iterator".into()],
            trait_args: Vec::new(),
            name: "Item".into(),
            args: Vec::new(),
        }))));
        first.is_generic = true;
        first.type_params = vec!["I".into()];
        first.trait_bounds.insert("I".into(), vec!["Iterator".into()]);
        first.assoc_bindings.insert(
            ("I".into(), "Iterator".into(), "Item".into()),
            RnxTy::F32,
        );
        let mut reader = item("Reader", Vec::new(), None);
        reader.kind = RustItemKind::Struct;
        reader.path = vec!["probe".into()];
        reader.rust_def_path = reader.path.clone();
        reader.shape = Some(TypeShape::Struct {
            type_params: Vec::new(), fields: Vec::new(), all_public: false,
        });
        let (fns, unsupported) = lower_items("probe", &[reader, first], &[vec!["Reader".into()]]);
        assert!(unsupported.is_empty(), "{unsupported:?}");
        let f = fns.iter().find(|f| f.rnx_name == "first").expect("first instance lowered");
        assert!(f.wrapper_body.contains("fn first(i: Reader): Float?"), "{}", f.wrapper_body);
        assert!(!f.wrapper_body.contains("Assoc"), "{}", f.wrapper_body);
        assert!(f.bridge_code.contains("as f64"), "{}", f.bridge_code);
    }

    #[test]
    fn unlowerable_enum_variants_are_reported() {
        let mut bad = item("Bad", Vec::new(), None);
        bad.kind = RustItemKind::Enum;
        bad.path = vec!["probe".into()];
        bad.rust_def_path = bad.path.clone();
        bad.shape = Some(TypeShape::Enum {
            type_params: Vec::new(),
            variants: vec![
                ("Ok".into(), Vec::new()),
                ("Bad".into(), vec![RnxTy::Assoc {
                    self_ty: Box::new(named("Self")),
                    trait_path: vec!["Iterator".into()],
                    trait_args: Vec::new(),
                    name: "Item".into(),
                    args: Vec::new(),
                }]),
            ],
            field_names: BTreeMap::new(),
        });
        let mut keep = item("Keep", Vec::new(), None);
        keep.kind = RustItemKind::Struct;
        keep.path = vec!["probe".into()];
        keep.rust_def_path = keep.path.clone();
        keep.shape = Some(TypeShape::Struct {
            type_params: Vec::new(),
            fields: vec![("v".into(), RnxTy::Named { path: vec!["Bad".into()], args: Vec::new() })],
            all_public: false,
        });
        let lowered = lower_module_with_promise("probe", &[bad, keep], &[], &[], false, false);
        assert!(!lowered.enums.contains_key("Bad"), "{:?}", lowered.enums.keys().collect::<Vec<_>>());
        assert!(lowered.unsupported.iter().any(|e| {
            e.name == "Bad" && e.reason.contains("enum skipped") && e.reason.contains("Bad")
        }), "{:?}", lowered.unsupported);
    }

    #[test]
    fn assoc_constraint_rejects_mismatched_implementor() {
        let mut first = item("first", vec![("i".into(), named("I"))], Some(RnxTy::I32));
        first.is_generic = true;
        first.type_params = vec!["I".into()];
        first.impl_bounds = vec![("I".into(), vec!["Iterator".into()])];
        first.trait_bounds.insert("I".into(), vec!["Iterator".into()]);
        first.assoc_bindings.insert(
            ("I".into(), "Iterator".into(), "Item".into()),
            RnxTy::I32,
        );
        first.trait_impls = std::sync::Arc::new(BTreeSet::from([
            ("Iterator".to_string(), "Reader".to_string()),
        ]));
        first.trait_assoc_impls = std::sync::Arc::new(BTreeMap::from([(
            ("Iterator".to_string(), "Reader".to_string(), "Item".to_string()),
            "String".to_string(),
        )]));
        assert!(!bounds_satisfied_with_assoc(&first, &["Reader".to_string()], &first.trait_impls, &first.trait_assoc_impls));
        first.trait_assoc_impls = std::sync::Arc::new(BTreeMap::from([(
            ("Iterator".to_string(), "Reader".to_string(), "Item".to_string()),
            "I32".to_string(),
        )]));
        assert!(bounds_satisfied_with_assoc(&first, &["Reader".to_string()], &first.trait_impls, &first.trait_assoc_impls));
    }

    #[test]
    fn generic_opaque_without_monomorph_is_reported() {
        let mut holder = item("Holder", vec![("value".into(), named("Box2"))], Some(RnxTy::I32));
        holder.typed_signature = Some(FnSig {
            params: vec![("value".into(), RnxTy::Named { path: vec!["Box2".into()], args: vec![named("I32")] })],
            result: Some(RnxTy::I32),
        });
        let mut box2 = item("Box2", Vec::new(), None);
        box2.kind = RustItemKind::Struct;
        box2.path = vec!["probe".into()];
        box2.rust_def_path = box2.path.clone();
        box2.shape = Some(TypeShape::Struct {
            type_params: vec!["T".into()],
            fields: vec![("v".into(), named("T"))],
            all_public: false,
        });
        let (_, unsupported) = lower_items("probe", &[box2, holder], &[]);
        assert!(unsupported.iter().any(|e| {
            e.name == "Box2" && e.reason.contains("no monomorph binding")
        }), "{unsupported:?}");
    }

    #[test]
    fn tagged_callback_decode_guards_variant_buffers_by_tag() {
        let info = TaggedInfo {
            rnx_name: "Event".to_string(),
            rust_path: "crate::probe::Event".to_string(),
            variants: vec![
                ("Text".to_string(), vec![PayloadLayout {
                    kind: PayloadKind::String,
                    rnx_type: "String".to_string(),
                }]),
                ("Number".to_string(), vec![PayloadLayout {
                    kind: PayloadKind::Scalar { rust_ty: "i64".to_string(), float: false },
                    rnx_type: "Int".to_string(),
                }]),
            ],
            field_names: BTreeMap::new(),
            partial: false,
        };
        let mut lines = Vec::new();
        let value = tagged_decode_expr(&info, "__buf2", 0, "__cb_event", &mut lines, &BTreeMap::new()).unwrap();
        assert_eq!(value, "__cb_event");
        let joined = lines.join("\n        ");
        let guard = joined.find("if __cb_event_tag == 0").expect("string variant decode must be tag-guarded");
        let buf = joined.find("new ByteBuffer(__buf2.readInt64LE(8))").expect("string buf created");
        assert!(guard < buf, "{joined}");
        let source = format!("fn probe(): Int {{\n        {}\n        return 0\n    }}", joined);
        assert!(crate::parser::Parser::parse_module(&source).is_ok(), "{source}");
    }

    #[test]
    fn colliding_owner_names_resolve_through_owner_ids() {
        let mut context = |id: &str, module: &str| {
            let mut entry = item("Context", Vec::new(), None);
            entry.item_id = id.to_string();
            entry.kind = RustItemKind::Struct;
            entry.path = vec![module.to_string(), "context".to_string(), "Context".to_string()];
            entry.rust_def_path = entry.path.clone();
            entry.shape = Some(TypeShape::Struct {
                type_params: Vec::new(), fields: Vec::new(), all_public: false,
            });
            entry
        };
        let mut new = |owner_id: &str, id: &str, module: &str| {
            let mut entry = item("new", Vec::new(), Some(RnxTy::Named {
                path: vec!["Self".into()], args: Vec::new(),
            }));
            entry.owner = Some("Context".to_string());
            entry.owner_id = Some(owner_id.to_string());
            entry.item_id = id.to_string();
            entry.path = vec![module.to_string(), "context".to_string(), "Context".to_string()];
            entry.rust_def_path = entry.path.clone();
            entry
        };
        let items = vec![
            context("1", "codec"), context("2", "scaling"), context("3", "resampling"),
            new("1", "4", "codec"), new("2", "5", "scaling"), new("3", "6", "resampling"),
        ];
        let lowered = lower_module_with_promise("ffmpeg", &items, &[], &[], false, false);
        assert!(lowered.unsupported.is_empty(), "{:?}", lowered.unsupported);
        let creates: Vec<_> = lowered.fns.iter().filter(|f| f.rnx_name == "create").collect();
        assert_eq!(creates.len(), 3, "{:?}", lowered.fns.iter().map(|f| &f.symbol).collect::<Vec<_>>());
        let symbols: BTreeSet<_> = creates.iter().map(|f| f.symbol.as_str()).collect();
        assert_eq!(symbols.len(), 3);
    }

    #[test]
    fn into_bound_substitutes_the_concrete_argument() {
        let mut parameters = item("Parameters", Vec::new(), None);
        parameters.kind = RustItemKind::Struct;
        parameters.path = vec!["Parameters".to_string()];
        parameters.rust_def_path = parameters.path.clone();
        parameters.shape = Some(TypeShape::Struct {
            type_params: Vec::new(),
            fields: vec![("data".to_string(), RnxTy::I64)],
            all_public: true,
        });
        let mut from = item(
            "from_parameters",
            vec![("parameters".to_string(), RnxTy::Named {
                path: vec!["P".to_string()], args: Vec::new(),
            })],
            Some(RnxTy::Unit),
        );
        from.is_generic = true;
        from.fn_type_params = vec!["P".to_string()];
        from.trait_bounds.insert("P".to_string(), vec!["Into".to_string()]);
        from.trait_bound_args.insert(("P".to_string(), "Into".to_string()), vec![RnxTy::Named {
            path: vec!["Parameters".to_string()], args: Vec::new(),
        }]);
        let lowered = lower_module_with_promise("probe", &[parameters, from], &[], &[], false, false);
        assert!(lowered.unsupported.is_empty(), "{:?}", lowered.unsupported);
        assert!(lowered.fns.iter().any(|f| f.bridge_code.contains("Parameters")), "{:?}", lowered.fns.iter().map(|f| &f.bridge_code).collect::<Vec<_>>());
    }

    #[test]
    fn find_opaque_accepts_a_qualified_rnx_name() {
        let opaques = BTreeMap::from([(
            "Context".to_string(),
            opaque_info("ContextCodecContext", "ContextCodecContext", 0),
        )]);
        assert!(find_opaque(&opaques, "ContextCodecContext", &[]).is_some());
    }

    #[test]
    fn opaque_wrap_expr_finds_an_opaque_keyed_by_a_qualified_name() {
        let opaques = BTreeMap::from([(
            "DictionaryFfmpeg".to_string(),
            opaque_info("Dictionary", "Dictionary", 0),
        )]);
        assert_eq!(opaque_wrap_expr("Dictionary", "result", &opaques), "Dictionary.wrap(result)");
    }

    #[test]
    fn opaque_wrap_expr_uses_the_facade_variant_wrap() {
        let opaques = BTreeMap::from([
            ("HashMapNokhwa".to_string(), opaque_info("HashMapCodec", "HashMap", 2)),
            ("HashMapOther".to_string(), opaque_info("HashMapOther", "HashMap", 3)),
        ]);
        assert_eq!(opaque_wrap_expr("HashMap", "result", &opaques), "HashMap.wrap(result, 2)");
    }

    #[test]
    fn facade_wrap_carries_the_variant_tag_for_a_duplicate_owner() {
        let first = opaque_info("DisplayHandleWinit", "DisplayHandle", 0);
        let second = opaque_info("DisplayHandleRaw", "DisplayHandle", 1);
        let opaques = BTreeMap::from([
            ("DisplayHandleWinit".to_string(), first),
            ("DisplayHandleRaw".to_string(), second),
        ]);
        assert_eq!(
            opaque_wrap_expr_for_rust("DisplayHandle", "result", &opaques, None),
            "DisplayHandle.wrap(result, 0)"
        );
        assert_eq!(
            opaque_wrap_expr_for_rust(
                "DisplayHandle",
                "result",
                &opaques,
                Some("crate::probe::DisplayHandleRaw"),
            ),
            "DisplayHandle.wrap(result, 1)"
        );
    }

    #[test]
    fn tuple_struct_fields_are_named_and_not_stubbed_as_classes() {
        let mut holder = item("Holder", Vec::new(), None);
        holder.kind = RustItemKind::Struct;
        holder.path = vec!["Holder".to_string()];
        holder.shape = Some(TypeShape::Struct {
            type_params: Vec::new(),
            fields: vec![("point".to_string(), RnxTy::Tuple(vec![RnxTy::I32, RnxTy::I32]))],
            all_public: true,
        });
        let (structs, _) = collect_structs("probe", &[holder], &[], &BTreeMap::new());
        assert_eq!(structs["Holder"].fields[0].rnx_type, "Tuple_Int_Int");
        let declarations = missing_handle_declarations(&structs, &BTreeMap::new(), &BTreeMap::new(), &[]);
        assert!(!declarations.contains("Tuple_Int_Int"), "{declarations}");
        let all = type_declarations(&structs, &BTreeMap::new(), &BTreeMap::new());
        assert!(all.contains("pub struct Tuple_Int_Int"), "{all}");
    }

    #[test]
    fn missing_field_handle_types_get_a_stub_class() {
        let mut holder = item("Holder", Vec::new(), None);
        holder.kind = RustItemKind::Struct;
        holder.path = vec!["Holder".to_string()];
        holder.shape = Some(TypeShape::Struct {
            type_params: Vec::new(),
            fields: vec![("mode".to_string(), named("UpdateMode"))],
            all_public: true,
        });
        let (structs, _) = collect_structs("probe", &[holder], &[], &BTreeMap::new());
        let declarations = missing_handle_declarations(&structs, &BTreeMap::new(), &BTreeMap::new(), &[]);
        assert!(declarations.contains("export class UpdateMode"), "{declarations}");
        assert!(declarations.contains("let handle: Int"), "{declarations}");
    }

    #[test]
    fn opaque_param_resolves_to_declared_facade_class() {
        let opaques = BTreeMap::from([
            ("AudioCodec".to_string(), opaque_info("AudioCodec", "FfmpegAudio", 0)),
            ("AudioFrameAudio".to_string(), opaque_info("AudioFrameAudio", "FfmpegAudio", 4)),
        ]);
        let ty = RnxTy::Named {
            path: vec!["AudioFrameAudio".to_string()],
            args: Vec::new(),
        };
        let mut slots = Vec::new();
        let mut lifts = Vec::new();
        let mut rnx_params = Vec::new();
        let mut rnx_args = Vec::new();
        let mut prelude = Vec::new();
        let mut buffer_types = BTreeSet::new();
        let mut needs_plain_fn = false;
        let mut needs_byte_buffer = false;
        assert!(lower_param(
            &ty, "output", false, &mut slots, &mut lifts, &mut rnx_params, &mut rnx_args,
            &mut prelude, &mut buffer_types, &BTreeMap::new(), &BTreeMap::new(), &opaques,
            &BTreeSet::new(), &mut needs_plain_fn, &mut needs_byte_buffer, &mut Vec::new(),
        ));
        assert_eq!(rnx_params, vec!["output: FfmpegAudio"], "{rnx_params:?}");
        assert_eq!(rnx_args, vec!["output.handle"], "{rnx_args:?}");
    }

    #[test]
    fn phantom_generic_value_struct_is_not_lowered() {
        let mut style = item("Style", Vec::new(), None);
        style.kind = RustItemKind::Struct;
        style.path = vec!["Style".to_string()];
        style.shape = Some(TypeShape::Struct {
            type_params: vec!["T".to_string()],
            fields: vec![
                ("dummy".to_string(), RnxTy::Named {
                    path: vec!["PhantomData".to_string()],
                    args: vec![named("T")],
                }),
                ("value".to_string(), named("T")),
            ],
            all_public: true,
        });
        let items = vec![style];
        let enums = collect_enums("probe", &items);
        let (structs, _) = collect_structs("probe", &items, &[vec!["String".to_string()]], &enums);
        assert!(!structs.keys().any(|key| key.contains("Style")), "{:?}", structs.keys());
    }

    #[test]
    fn generic_facade_param_resolves_without_a_strict_path() {
        let mut info = opaque_info("Style", "Style", 0);
        info.generic_types = vec!["String".to_string()];
        info.module_path = vec!["taffy".to_string(), "Style".to_string()];
        let opaques = BTreeMap::from([("Style".to_string(), info)]);
        let ty = RnxTy::Named {
            path: vec!["style".to_string(), "Style".to_string()],
            args: vec![named("String")],
        };
        let mut slots = Vec::new();
        let mut lifts = Vec::new();
        let mut rnx_params = Vec::new();
        let mut rnx_args = Vec::new();
        let mut prelude = Vec::new();
        let mut buffer_types = BTreeSet::new();
        let mut needs_plain_fn = false;
        let mut needs_byte_buffer = false;
        assert!(lower_param(
            &ty, "layout", false, &mut slots, &mut lifts, &mut rnx_params, &mut rnx_args,
            &mut prelude, &mut buffer_types, &BTreeMap::new(), &BTreeMap::new(), &opaques,
            &BTreeSet::new(), &mut needs_plain_fn, &mut needs_byte_buffer, &mut Vec::new(),
        ));
        assert_eq!(rnx_params, vec!["layout: Style"], "{rnx_params:?}");
        assert_eq!(rnx_args, vec!["layout.handle"], "{rnx_args:?}");
    }

    #[test]
    fn optional_opaque_param_is_consumed_once() {
        let opaques = BTreeMap::from([
            ("AudioFrameAudio".to_string(), opaque_info("AudioFrameAudio", "FfmpegAudio", 4)),
        ]);
        let ty = RnxTy::Option(Box::new(RnxTy::Named {
            path: vec!["AudioFrameAudio".to_string()],
            args: Vec::new(),
        }));
        let mut slots = Vec::new();
        let mut lifts = Vec::new();
        let mut rnx_params = Vec::new();
        let mut rnx_args = Vec::new();
        let mut prelude = Vec::new();
        let mut buffer_types = BTreeSet::new();
        let mut needs_plain_fn = false;
        let mut needs_byte_buffer = false;
        let mut consumed = Vec::new();
        assert!(lower_param(
            &ty, "output", false, &mut slots, &mut lifts, &mut rnx_params, &mut rnx_args,
            &mut prelude, &mut buffer_types, &BTreeMap::new(), &BTreeMap::new(), &opaques,
            &BTreeSet::new(), &mut needs_plain_fn, &mut needs_byte_buffer, &mut consumed,
        ));
        assert_eq!(consumed, vec!["output".to_string()]);
        assert!(lifts.iter().any(|lift| lift.contains("std::ptr::read")));
    }

    #[test]
    fn generic_facade_method_keeps_all_monomorphs() {
        let mut f64 = opaque_info("CountingF64", "Counting", 0);
        f64.generic_types = vec!["f64".to_string()];
        let mut i32 = opaque_info("CountingI32", "Counting", 1);
        i32.generic_types = vec!["i32".to_string()];
        let make_value = |owner: &str, result: &str, alias: &str| BridgeFn {
            symbol: format!("rnx_probe_{owner}_value"),
            rnx_name: "value".to_string(),
            module_path: vec!["probe".to_string()],
            owner: Some(owner.to_string()),
            doc: String::new(),
            bridge_code: String::new(),
            import_line: String::new(),
            wrapper_body: String::new(),
            keep_symbols: Vec::new(),
            buffer_types: Vec::new(),
            needs_plain_fn: false,
            needs_async_shim: false,
            is_static: false,
            facade_params: Vec::new(),
            facade_type_params: BTreeMap::new(),
            facade_result_type_param: Some(0),
            facade_result_type: result.to_string(),
            native_alias: alias.to_string(),
            native_args: Vec::new(),
            prelude_lines: Vec::new(),
            tuple_result: None,
            is_async_promise: false,
        };
        let fns = [
            make_value("CountingF64", "Float", "rustCountingF64Value"),
            make_value("CountingI32", "Int", "rustCountingI32Value"),
        ];
        let classes = facade_class_declaration("Counting", &[&f64, &i32], &fns, &BTreeMap::new(), &FacadeDefaults { enums: &BTreeMap::new(), structs: &BTreeMap::new(), opaques: &BTreeMap::new() });
        assert_eq!(classes.matches("fn value()").count(), 1, "{classes}");
        assert!(classes.contains("rustCountingF64Value()"), "{classes}");
        assert!(classes.contains("rustCountingI32Value()"), "{classes}");
    }

    #[test]
    fn rust_wrap_method_does_not_collide_with_synthetic_wrap() {
        let mut decoder = item("Decoder", Vec::new(), None);
        decoder.kind = RustItemKind::Struct;
        decoder.path = vec!["Decoder".to_string()];
        decoder.shape = Some(TypeShape::Struct {
            type_params: Vec::new(),
            fields: vec![("ptr".to_string(), RnxTy::I64)],
            all_public: false,
        });
        let mut wrap = item("wrap", vec![
            ("self".to_string(), RnxTy::Ref { mutable: false, inner: Box::new(named("Self")) }),
            ("ptr".to_string(), RnxTy::I64),
        ], None);
        wrap.kind = RustItemKind::Method;
        wrap.owner = Some("Decoder".to_string());
        wrap.path = vec!["probe".to_string(), "Decoder".to_string()];
        let lowered = lower_module("probe", &[decoder, wrap], &[], &[]);
        assert!(lowered.unsupported.is_empty(), "{:?}", lowered.unsupported);
        assert!(lowered.fns.iter().any(|f| f.rnx_name == "wrapPtr"), "{:?}", lowered.fns.iter().map(|f| &f.rnx_name).collect::<Vec<_>>());
    }

    #[test]
    fn facade_keeps_buffer_view_return_types() {
        let variant = opaque_info("VideoFrameVideo", "Video", 0);
        let mut f = BridgeFn {
            symbol: "rnx_probe_video_data".to_string(),
            rnx_name: "data".to_string(),
            module_path: vec!["probe".to_string()],
            owner: Some("VideoFrameVideo".to_string()),
            doc: String::new(),
            bridge_code: String::new(),
            import_line: String::new(),
            wrapper_body: "    return UInt8View.fromHandle(result)\n".to_string(),
            keep_symbols: Vec::new(),
            buffer_types: vec!["UInt8View".to_string()],
            needs_plain_fn: false,
            needs_async_shim: false,
            is_static: false,
            facade_params: vec![("index".to_string(), "Int".to_string(), "index".to_string())],
            facade_type_params: BTreeMap::new(),
            facade_result_type_param: None,
            facade_result_type: "Int".to_string(),
            native_alias: "rustVideoData".to_string(),
            native_args: vec!["this.handle".to_string(), "index".to_string()],
            prelude_lines: Vec::new(),
            tuple_result: None,
            is_async_promise: false,
        };
        let classes = facade_class_declaration("Video", &[&variant], &[f.clone()], &BTreeMap::new(), &FacadeDefaults { enums: &BTreeMap::new(), structs: &BTreeMap::new(), opaques: &BTreeMap::new() });
        assert!(classes.contains("fn data(index: Int): UInt8View"), "{classes}");
        assert!(classes.contains("return UInt8View.fromHandle(result)"), "{classes}");
        f.wrapper_body.clear();
        let classes = facade_class_declaration("Video", &[&variant], &[f], &BTreeMap::new(), &FacadeDefaults { enums: &BTreeMap::new(), structs: &BTreeMap::new(), opaques: &BTreeMap::new() });
        assert!(classes.contains("fn data(index: Int): Int"), "{classes}");
    }

    #[test]
    fn facade_emits_a_single_create_for_incompatible_variants() {
        let codec = opaque_info("AudioCodec", "Audio", 0);
        let frame = opaque_info("AudioFrameAudio", "Audio", 1);
        let make_create = |owner: &str, param: &str, ty: &str, body: &str| BridgeFn {
            symbol: format!("rnx_probe_{owner}_create"),
            rnx_name: "create".to_string(),
            module_path: vec!["probe".to_string()],
            owner: Some(owner.to_string()),
            doc: String::new(),
            bridge_code: String::new(),
            import_line: String::new(),
            wrapper_body: body.to_string(),
            keep_symbols: Vec::new(),
            buffer_types: Vec::new(),
            needs_plain_fn: false,
            needs_async_shim: false,
            is_static: true,
            facade_params: vec![(param.to_string(), ty.to_string(), param.to_string())],
            facade_type_params: BTreeMap::new(),
            facade_result_type_param: None,
            facade_result_type: "Int".to_string(),
            native_alias: String::new(),
            native_args: Vec::new(),
            prelude_lines: Vec::new(),
            tuple_result: None,
            is_async_promise: false,
        };
        let fns = [
            make_create("AudioCodec", "codec", "Codec", "fn create(codec: Codec): Audio {\n    return new Audio(0, 0)\n}\n"),
            make_create("AudioFrameAudio", "sample", "Sample", "fn create(sample: Sample): Audio {\n    return new Audio(1, 0)\n}\n"),
        ];
        let classes = facade_class_declaration("Audio", &[&codec, &frame], &fns, &BTreeMap::new(), &FacadeDefaults { enums: &BTreeMap::new(), structs: &BTreeMap::new(), opaques: &BTreeMap::new() });
        assert_eq!(classes.matches("static fn create(").count(), 1, "{classes}");
    }

    #[test]
    fn facade_method_params_use_the_lead_variant() {
        let mut first = opaque_info("StreamIoF32", "StreamIo", 0);
        first.generic_types = vec!["f32".to_string()];
        let mut lead = opaque_info("StreamIoI32", "StreamIo", 1);
        lead.generic_types = vec!["i32".to_string()];
        let method = BridgeFn {
            symbol: "rnx_probe_StreamIo_fromRead".to_string(),
            rnx_name: "fromRead".to_string(),
            module_path: vec!["probe".to_string()],
            owner: Some("StreamIoI32".to_string()),
            doc: String::new(),
            bridge_code: String::new(),
            import_line: String::new(),
            wrapper_body: String::new(),
            keep_symbols: Vec::new(),
            buffer_types: Vec::new(),
            needs_plain_fn: false,
            needs_async_shim: false,
            is_static: true,
            facade_params: vec![("stream".to_string(), "Int".to_string(), "stream".to_string())],
            facade_type_params: BTreeMap::from([("stream".to_string(), 0)]),
            facade_result_type_param: None,
            facade_result_type: "Int".to_string(),
            native_alias: String::new(),
            native_args: Vec::new(),
            prelude_lines: Vec::new(),
            tuple_result: None,
            is_async_promise: false,
        };
        let classes = facade_class_declaration("StreamIo", &[&first, &lead], &[method], &BTreeMap::new(), &FacadeDefaults { enums: &BTreeMap::new(), structs: &BTreeMap::new(), opaques: &BTreeMap::new() });
        assert!(classes.contains("fn fromRead(stream: T0)"), "{classes}");
    }

    #[test]
    fn opaque_constructor_with_compound_path_uses_turbofish_and_native_handle() {
        let externals = BTreeMap::from([
            ("File".to_string(), "std::fs::File".to_string()),
            (
                "BufReader".to_string(),
                "std::io::BufReader<std::fs::File>".to_string(),
            ),
        ]);
        let constructors: crate::project::OpaqueConstructors = BTreeMap::from([(
            "BufReader".to_string(),
            BTreeMap::from([(
                "new".to_string(),
                "fn(inner: File) -> Self".to_string(),
            )]),
        )]);
        let lowered = lower_module_with_externals(
            "rodio", &[], &[], &[], false, false, None, &externals, &constructors,
        );
        let ctor = lowered
            .fns
            .iter()
            .find(|f| f.symbol == "rnx_rodio_BufReader_new")
            .expect("constructor export lowered");
        assert!(
            ctor.bridge_code.contains(
                "std::io::BufReader::<std::fs::File>::new(*Box::from_raw(inner as *mut _))"
            ),
            "{}",
            ctor.bridge_code
        );
        assert!(
            ctor.wrapper_body.contains("let inner_handle: Int = inner.handle"),
            "{}",
            ctor.wrapper_body
        );
    }

    #[test]
    fn configured_opaque_matches_a_nested_generic_argument() {
        let mut info = opaque_info("BufReader", "BufReader", 0);
        info.from_config = true;
        info.rust_path = "std::io::BufReader<std::fs::File>".to_string();
        let opaques = BTreeMap::from([(info.rnx_name.clone(), info)]);
        let ty = parse_substitute_ty("std::io::BufReader<std::fs::File>").expect("type parsed");
        let RnxTy::Named { path, args } = ty else { panic!("named type") };
        assert_eq!(
            find_opaque_path(&opaques, &path, &args).map(|info| info.rnx_name.as_str()),
            Some("BufReader")
        );
    }

    #[test]
    fn trait_param_binds_to_concrete_opaque_when_adapter_is_unavailable() {
        let mut info = opaque_info("DecoderBufReaderFile", "Decoder", 0);
        info.rust_path = "rodio::decoder::Decoder<std::io::BufReader<std::fs::File>>".to_string();
        let opaques = BTreeMap::from([(info.rnx_name.clone(), info)]);
        let append = RustItem {
            name: "append".to_string(),
            kind: RustItemKind::Method,
            fn_type_params: vec!["S".to_string()],
            trait_bounds: BTreeMap::from([("S".to_string(), vec!["Source".to_string()])]),
            ..Default::default()
        };
        let monomorphs = vec![vec![
            "rodio::decoder::Decoder<std::io::BufReader<std::fs::File>>".to_string(),
        ]];
        assert_eq!(
            opaque_binding_for_trait_param(&append, "S", &monomorphs, &opaques).as_deref(),
            Some("DecoderBufReaderFile")
        );
    }

    #[test]
    fn rust_type_suffix_handles_nested_generics() {
        assert_eq!(suffix_for_rust_type("std::fs::File"), "File");
        assert_eq!(
            suffix_for_rust_type("std::io::BufReader<std::fs::File>"),
            "BufReaderFile"
        );
        assert_eq!(
            suffix_for_rust_type("rodio::decoder::Decoder<std::io::BufReader<std::fs::File>>"),
            "DecoderBufReaderFile"
        );
        assert_eq!(suffix_for_rust_type("i32"), "I32");
        assert_eq!(suffix_for_rust_type("f64"), "F64");
    }

    #[test]
    fn facade_type_maps_compound_generic_arguments() {
        let mut info = opaque_info("DecoderBufReaderFile", "Decoder", 0);
        info.generic_types = vec!["std::io::BufReader<std::fs::File>".to_string()];
        assert_eq!(facade_is_target("std::io::BufReader<std::fs::File>"), "BufReader");
        assert_eq!(facade_is_target("rodio::decoder::Decoder<std::fs::File>"), "Decoder");
        let tparams = vec!["R".to_string()];
        assert_eq!(facade_type("BufReader", &info, &tparams, Some(0)), "R");
    }

    #[test]
    fn enum_variant_payload_resolves_to_declared_facade_class() {
        let opaques = BTreeMap::from([
            ("AudioCodec".to_string(), opaque_info("AudioCodec", "FfmpegAudio", 0)),
            ("AudioFrameAudio".to_string(), opaque_info("AudioFrameAudio", "FfmpegAudio", 4)),
        ]);
        let ty = RnxTy::Named {
            path: vec!["AudioFrameAudio".to_string()],
            args: Vec::new(),
        };
        let layout = payload_layout(
            &ty, &BTreeMap::new(), &BTreeMap::new(), &opaques, &BTreeSet::new(), 0,
        ).unwrap();
        assert_eq!(layout.rnx_type, "FfmpegAudio", "{layout:?}");
    }

    #[test]
    fn facade_class_names_are_not_stubbed_as_missing_handles() {
        let opaques = BTreeMap::from([
            ("AudioCodec".to_string(), opaque_info("AudioCodec", "FfmpegAudio", 0)),
            ("AudioFrameAudio".to_string(), opaque_info("AudioFrameAudio", "FfmpegAudio", 4)),
        ]);
        let fns = [BridgeFn {
            symbol: "rnx_probe_Context_flush".to_string(),
            rnx_name: "flush".to_string(),
            module_path: vec!["probe".to_string()],
            owner: None,
            doc: String::new(),
            bridge_code: String::new(),
            import_line: String::new(),
            wrapper_body: String::new(),
            keep_symbols: Vec::new(),
            buffer_types: Vec::new(),
            needs_plain_fn: false,
            needs_async_shim: false,
            is_static: false,
            facade_params: vec![("output".to_string(), "FfmpegAudio".to_string(), "output".to_string())],
            facade_type_params: BTreeMap::new(),
            facade_result_type_param: None,
            facade_result_type: "Int".to_string(),
            native_alias: String::new(),
            native_args: Vec::new(),
            prelude_lines: Vec::new(),
            tuple_result: None,
            is_async_promise: false,
        }];
        let declarations = missing_handle_declarations(&BTreeMap::new(), &BTreeMap::new(), &opaques, &fns);
        assert!(!declarations.contains("export class FfmpegAudio"), "{declarations}");
    }

    #[test]
    fn duplicate_enum_names_merge_variants_in_declarations() {
        let mut first = item("Type", Vec::new(), None);
        first.kind = RustItemKind::Enum;
        first.item_id = "1".to_string();
        first.path = vec!["codec".to_string(), "Type".to_string()];
        first.rust_def_path = vec!["codec".to_string(), "Type".to_string()];
        first.shape = Some(TypeShape::Enum {
            type_params: Vec::new(),
            variants: vec![("Unknown".to_string(), Vec::new()), ("Video".to_string(), Vec::new())],
            field_names: BTreeMap::new(),
        });
        let mut second = item("Type", Vec::new(), None);
        second.kind = RustItemKind::Enum;
        second.item_id = "2".to_string();
        second.path = vec!["format".to_string(), "Type".to_string()];
        second.rust_def_path = vec!["format".to_string(), "Type".to_string()];
        second.shape = Some(TypeShape::Enum {
            type_params: Vec::new(),
            variants: vec![("Palette".to_string(), Vec::new())],
            field_names: BTreeMap::new(),
        });
        let enums = collect_enums("probe", &[first, second]);
        let declarations = type_declarations(&BTreeMap::new(), &enums, &BTreeMap::new());
        assert!(declarations.contains("    Unknown,"), "{declarations}");
        assert!(declarations.contains("    Video,"), "{declarations}");
        assert!(declarations.contains("    Palette,"), "{declarations}");
    }

    #[test]
    fn bool_struct_field_is_passed_as_an_int_slot() {
        let mut holder = item("Holder", Vec::new(), None);
        holder.kind = RustItemKind::Struct;
        holder.path = vec!["Holder".to_string()];
        holder.shape = Some(TypeShape::Struct {
            type_params: Vec::new(),
            fields: vec![("flag".to_string(), RnxTy::Bool)],
            all_public: true,
        });
        let (structs, _) = collect_structs("probe", &[holder], &[], &BTreeMap::new());
        let mut slots = Vec::new();
        let mut args = Vec::new();
        let mut prelude = Vec::new();
        let mut buffers = BTreeSet::new();
        let mut plain = false;
        let mut byte_buffer = false;
        lower_struct_literal(
            "desc", "arg", "", "", &structs["Holder"].fields, None, &mut slots, &mut args,
            &mut prelude, &mut buffers, &structs, &BTreeMap::new(), &BTreeMap::new(), &BTreeSet::new(),
            &mut plain, &mut byte_buffer,
        );
        assert!(args.iter().any(|arg| arg.ends_with("_bits")), "{args:?}");
        assert!(prelude.iter().any(|line| line.contains("if desc.flag")), "{prelude:?}");
    }

    #[test]
    fn float_convert_result_initializes_a_float_local() {
        let get_pos = item(
            "get_pos",
            Vec::new(),
            Some(RnxTy::Named { path: vec!["std".into(), "time".into(), "Duration".into()], args: Vec::new() }),
        );
        let lowered = lower_module_with_promise("probe", &[get_pos], &[], &[], false, false);
        let wrapper = &lowered.fns.iter().find(|f| f.rnx_name == "getPos").unwrap().wrapper_body;
        assert!(wrapper.contains("let result = 0.0"), "{wrapper}");
        assert!(wrapper.contains(": Float"), "{wrapper}");
    }
}
