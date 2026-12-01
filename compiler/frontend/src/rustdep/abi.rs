use crate::rustdep::docs::{CallbackKind, FnSig, RnxTy, RustItem, RustItemKind, TraitDef, TypeShape, docs_to_rnx, rnx_function_name, rnx_ident, rnx_type_name, specialization_type_name};
use std::collections::{BTreeMap, BTreeSet};

const MAX_PAYLOAD_DEPTH: usize = 8;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StructFieldKind {
    Scalar { rust_ty: String },
    View { rust_ty: String, view: String, owned: bool },
    TupleView { view: String, stride: usize, field_from_bits: Vec<String>, field_to_bits: Vec<String> },
    Opaque { rust_path: String },
    Tagged { info: TaggedInfo },
    Struct { fields: Vec<StructField> },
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
    pub doc: String,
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
    pub variant_index: usize,
    pub generic_types: Vec<String>,
    pub type_params: Vec<String>,
}

fn clean_path(path: &[String]) -> impl Iterator<Item = String> + '_ {
    path.iter()
        .filter(|part| !matches!(part.as_str(), "crate" | "self" | "super"))
        .cloned()
}

fn safe_rnx_name(name: &str) -> String {
    const BUILTINS: [&str; 26] = [
        "Int", "Int8", "Int16", "Int32", "Int64", "UInt", "UInt8", "UInt16", "UInt32", "UInt64",
        "Byte", "Short", "Float", "Float32", "FastFloat", "Bool", "String", "Char", "Array", "Map",
        "Set", "Error", "Any", "Void", "Null", "Result",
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

fn find_opaque<'a>(opaques: &'a BTreeMap<String, OpaqueInfo>, name: &str, args: &[RnxTy]) -> Option<&'a OpaqueInfo> {
    let key = type_key(name, args);
    opaques.get(&key).or_else(|| {
        if args.is_empty() { None } else {
            opaques.get(name).filter(|info| info.generic_types.len() == args.len())
        }
    })
}

fn type_suffix(ty: &RnxTy) -> String {
    match ty {
        RnxTy::I8 => "I8".into(), RnxTy::I16 => "I16".into(), RnxTy::I32 => "I32".into(),
        RnxTy::I64 => "I64".into(), RnxTy::Isize => "Isize".into(), RnxTy::U8 => "U8".into(),
        RnxTy::U16 => "U16".into(), RnxTy::U32 => "U32".into(), RnxTy::U64 => "U64".into(),
        RnxTy::Usize => "Usize".into(), RnxTy::Bool => "Bool".into(), RnxTy::Char => "Char".into(),
        RnxTy::F32 => "F32".into(), RnxTy::F64 => "F64".into(),
        RnxTy::Named { path, .. } => path.last().cloned().unwrap_or_default(),
        _ => String::new(),
    }
}

fn rust_ty_text(ty: &RnxTy) -> Option<String> {
    match ty {
        RnxTy::I8 => Some("i8".into()), RnxTy::I16 => Some("i16".into()), RnxTy::I32 => Some("i32".into()),
        RnxTy::I64 => Some("i64".into()), RnxTy::Isize => Some("isize".into()), RnxTy::U8 => Some("u8".into()),
        RnxTy::U16 => Some("u16".into()), RnxTy::U32 => Some("u32".into()), RnxTy::U64 => Some("u64".into()),
        RnxTy::Usize => Some("usize".into()), RnxTy::Bool => Some("bool".into()), RnxTy::Char => Some("char".into()),
        RnxTy::F32 => Some("f32".into()), RnxTy::F64 => Some("f64".into()), RnxTy::Str => Some("str".into()),
        RnxTy::Named { path, .. } => Some(path.join("::")),
        RnxTy::Ref { inner, .. } => rust_ty_text(inner).map(|name| format!("&{name}")),
        RnxTy::Ptr { inner, .. } => rust_ty_text(inner).map(|name| format!("*{name}")),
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
        RnxTy::ImplTrait { target, .. } => collect_type_param_names(target, params, out),
        _ => {}
    }
}

fn payload_rnx_type(ty: &RnxTy) -> Option<String> {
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
        RnxTy::Vec(inner) | RnxTy::Slice(inner) => numeric_view(inner).map(|(_, view)| view.to_string()),
        RnxTy::Option(inner) => payload_rnx_type(inner).map(|name| format!("{name}?")),
        RnxTy::Result(ok, err) => {
            let ok = payload_rnx_type(ok)?;
            let err = payload_rnx_type(err)?;
            Some(format!("Result<{ok}, {err}>"))
        }
        RnxTy::Ref { inner, .. } | RnxTy::Ptr { inner, .. } | RnxTy::Future(inner) | RnxTy::Iterator(inner) => payload_rnx_type(inner),
        RnxTy::Tuple(items) => {
            let names = items.iter().map(payload_rnx_type).collect::<Option<Vec<_>>>()?;
            Some(format!("({})", names.join(", ")))
        }
        _ => None,
    }
}

fn tuple_vec_view_shape(
    inner: &RnxTy,
    shapes: &BTreeMap<String, (Vec<String>, Vec<(String, RnxTy)>)>,
    opaque_shapes: &BTreeSet<String>,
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

fn lower_struct_fields(
    fields: &[(String, RnxTy)],
    type_params: &[String],
    args: &[String],
    shapes: &BTreeMap<String, (Vec<String>, Vec<(String, RnxTy)>)>,
    enums: &BTreeMap<String, EnumInfo>,
    opaque_shapes: &BTreeSet<String>,
    prefix: &[String],
    depth: usize,
) -> (Vec<StructField>, Option<String>) {
    let mut mapped = Vec::new();
    for (name, field_ty) in fields {
        let mut ty = field_ty.clone();
        substitute(&mut ty, type_params, args);
        if let Some((rust_ty, slot, rnx_ty)) = rust_scalar(&ty) {
            mapped.push(StructField {
                name: name.clone(), rnx_type: rnx_ty.to_string(), slot,
                kind: StructFieldKind::Scalar { rust_ty: rust_ty.to_string() },
            });
        } else if let Some((rust_ty, view)) = numeric_vec(&ty).or_else(|| numeric_slice(&ty)) {
            mapped.push(StructField {
                name: name.clone(), rnx_type: view.to_string(), slot: Slot::Int,
                kind: StructFieldKind::View { rust_ty: rust_ty.to_string(), view: view.to_string(), owned: numeric_vec(&ty).is_some() },
            });
        } else if let RnxTy::Vec(inner) = &ty {
            if let Some((stride, field_from_bits, field_to_bits)) = tuple_vec_view_shape(inner, shapes, opaque_shapes, prefix) {
                mapped.push(StructField {
                    name: name.clone(), rnx_type: "UInt64View".to_string(), slot: Slot::Int,
                    kind: StructFieldKind::TupleView {
                        view: "UInt64View".to_string(), stride, field_from_bits, field_to_bits,
                    },
                });
                continue;
            }
            return (Vec::new(), Some(format!("field `{name}` has type {}", ty.ty_text())));
        } else if let RnxTy::Named { path, args } = &ty {
            let last = path.last().map(String::as_str).unwrap_or("");
            if args.is_empty() && opaque_shapes.contains(last) {
                let field_path = if path.len() == 1 && !prefix.is_empty() {
                    format!("crate::{}::{}", prefix.join("::"), last)
                } else {
                    path.join("::")
                };
                mapped.push(StructField {
                    name: name.clone(), rnx_type: safe_rnx_name(&rnx_type_name(last)), slot: Slot::Int,
                    kind: StructFieldKind::Opaque { rust_path: field_path },
                });
            } else if let Some(info) = tagged_info(&ty, enums, &BTreeMap::new(), &BTreeMap::new(), &BTreeSet::new(), 0) {
                mapped.push(StructField {
                    name: name.clone(), rnx_type: info.rnx_name.clone(), slot: Slot::Int,
                    kind: StructFieldKind::Tagged { info },
                });
            } else if depth < 4 {
                if let Some((nested_params, nested_fields)) = shapes.get(last) {
                    if args.is_empty() || nested_params.is_empty() {
                        let (inner, reason) = lower_struct_fields(nested_fields, nested_params, &[], shapes, enums, opaque_shapes, prefix, depth + 1);
                        if let Some(reason) = reason { return (Vec::new(), Some(reason)); }
                        mapped.push(StructField {
                            name: name.clone(), rnx_type: safe_rnx_name(&rnx_type_name(last)), slot: Slot::Int,
                            kind: StructFieldKind::Struct { fields: inner },
                        });
                        continue;
                    }
                }
                return (Vec::new(), Some(format!("field `{name}` has type {}", ty.ty_text())));
            } else {
                return (Vec::new(), Some(format!("field `{name}` has type {}", ty.ty_text())));
            }
        } else {
            return (Vec::new(), Some(format!("field `{name}` has type {}", ty.ty_text())));
        }
    }
    (mapped, None)
}

pub fn collect_structs(module: &str, items: &[RustItem], monomorphs: &[Vec<String>], enums: &BTreeMap<String, EnumInfo>) -> (BTreeMap<String, StructInfo>, Vec<UnsupportedItem>) {
    let mut out = BTreeMap::new();
    let mut unsupported = Vec::new();
    let mut use_args: BTreeMap<String, BTreeSet<Vec<RnxTy>>> = BTreeMap::new();
    for item in items {
        let Some(sig) = &item.typed_signature else { continue };
        for (_, ty) in &sig.params {
            collect_named_args(ty, &mut use_args);
        }
        if let Some(ty) = &sig.result {
            collect_named_args(ty, &mut use_args);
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
    for item in items {
        let Some(TypeShape::Struct { type_params, fields, all_public }) = &item.shape else { continue };
        if !all_public {
            continue;
        }
        let mut variants: BTreeSet<Vec<RnxTy>> = BTreeSet::new();
        if type_params.is_empty() {
            variants.insert(Vec::new());
        } else {
            for types in monomorphs.iter().filter(|types| types.len() == type_params.len()) {
                let args: Vec<RnxTy> = types.iter().map(|t| primitive_ty(t).unwrap_or_else(|| RnxTy::Named { path: t.split("::").map(str::to_string).collect(), args: Vec::new() })).collect();
                variants.insert(args);
            }
            if let Some(seen) = use_args.get(&item.name) {
                for args in seen {
                    if args.len() == type_params.len() {
                        variants.insert(args.clone());
                    }
                }
            }
        }
        let mut path_parts: Vec<String> = std::iter::once(module.to_string()).chain(clean_path(&item.path)).collect();
        if path_parts.last().is_some_and(|last| last == &item.name) {
            path_parts.pop();
        }
        path_parts.push(item.name.clone());
        let rust_path = if item.rust_def_path.first().map(String::as_str) == Some("std") {
            item.rust_def_path.join("::")
        } else {
            format!("crate::{}", path_parts.join("::"))
        };
        let mut any = false;
        for args in variants {
            let arg_names: Vec<String> = args.iter().map(|arg| rust_ty_text(arg).unwrap_or_else(|| arg.ty_text())).collect();
            let mut prefix: Vec<String> = std::iter::once(module.to_string()).chain(clean_path(&item.path)).collect();
            prefix.pop();
            let (mapped, field_reason) = lower_struct_fields(fields, type_params, &arg_names, &shapes, enums, &opaque_shapes, &prefix, 0);
            if let Some(reason) = field_reason {
                if !any {
                    unsupported.push(UnsupportedItem {
                        module_path: Vec::new(),
                        name: item.name.clone(),
                        reason: format!("struct field does not lower: {reason}"),
                    });
                }
                continue;
            }
            let suffix = args.iter().map(type_suffix).collect::<Vec<_>>().join("");
            let name = format!("{}{}", item.name, suffix);
            out.insert(name.clone(), StructInfo {
                rnx_name: safe_rnx_name(&name),
                rust_path: rust_path.clone(),
                module_path: path_parts.clone(),
                fields: mapped,
                convert: None,
                doc: item.doc.clone(),
            });
            any = true;
        }
    }
    (out, unsupported)
}

fn collect_named_args(ty: &RnxTy, out: &mut BTreeMap<String, BTreeSet<Vec<RnxTy>>>) {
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
        RnxTy::ImplTrait { target, .. } => collect_named_args(target, out),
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
            doc: String::new(),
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
    let mut out = BTreeMap::new();
    for item in items {
        let Some(TypeShape::Enum { type_params, variants, field_names }) = &item.shape else { continue };
        let mut path_parts: Vec<String> = std::iter::once(module.to_string()).chain(clean_path(&item.path)).collect();
        if path_parts.last().is_some_and(|last| last == &item.name) { path_parts.pop(); }
        path_parts.push(item.name.clone());
        let rust_path = format!("crate::{}", path_parts.join("::"));
        let unlowerable = variants
            .iter()
            .any(|(_, fields)| fields.iter().any(|ty| payload_rnx_type(ty).is_none()));
        if unlowerable && !partial_enum(&rust_path) {
            continue;
        }
        let rnx_name = match item.name.as_str() {
            "FontFamily" => "FontFamilyValue".to_string(),
            "FontStyle" => "FontStyleValue".to_string(),
            "LineHeight" => "LineHeightValue".to_string(),
            _ => safe_rnx_name(&item.name),
        };
        out.insert(item.name.clone(), EnumInfo {
            rnx_name,
            rust_path,
            module_path: path_parts.clone(),
            type_params: type_params.clone(),
            variants: variants.clone(),
            field_names: field_names.clone(),
            doc: item.doc.clone(),
            partial: unlowerable
                || matches!(item.name.as_str(), "FontFamily" | "FontFamilyName" | "FontStyle" | "StyleProperty"),
        });
    }
    out
}

pub fn collect_opaques(
    module: &str,
    items: &[RustItem],
    structs: &BTreeMap<String, StructInfo>,
    enums: &BTreeMap<String, EnumInfo>,
    generic_params: &BTreeSet<String>,
    monomorphs: &[Vec<String>],
) -> BTreeMap<String, OpaqueInfo> {
    let mut generic_defs: BTreeMap<String, (usize, usize, String, Vec<String>, Vec<String>)> = BTreeMap::new();
    for item in items {
        if item.impl_trait.is_some() || item.owner.is_none() && item.shape.is_none() {
            continue;
        }
        let name = item.owner.clone().unwrap_or_else(|| item.name.clone());
        let (types, lifetimes, params) = match &item.shape {
            Some(TypeShape::Struct { type_params, .. }) | Some(TypeShape::Enum { type_params, .. }) => {
                (type_params.len(), item.generic_lifetimes, type_params.clone())
            }
            None => (item.type_params.len(), item.generic_lifetimes, item.type_params.clone()),
        };
        if types == 0 && lifetimes == 0 {
            continue;
        }
        generic_defs.entry(name).or_insert_with(|| {
            (types, lifetimes, item.doc.clone(), item.path.clone(), params)
        });
    }
    let is_generic_item = |item: &RustItem| {
        item.impl_trait.is_some()
            || !item.type_params.is_empty()
            || item.generic_lifetimes > 0
            || matches!(&item.shape, Some(TypeShape::Struct { type_params, .. }) if !type_params.is_empty())
            || matches!(&item.shape, Some(TypeShape::Enum { type_params, .. }) if !type_params.is_empty())
    };
    let defined: BTreeSet<String> = items.iter().filter(|item| item.shape.is_some()).map(|item| item.name.clone()).collect();
    let defined_paths: BTreeMap<String, Vec<String>> = items.iter().filter(|item| item.shape.is_some()).map(|item| (item.name.clone(), item.path.clone())).collect();
    let mut names: Vec<(String, Vec<String>, String)> = Vec::new();
    for item in items {
        if is_generic_item(item) {
            continue;
        }
        if matches!(&item.shape, Some(TypeShape::Struct { all_public: false, .. })) {
            names.push((item.name.clone(), item.path.clone(), item.doc.clone()));
        }
    }
    for item in items {
        if let Some(owner) = &item.owner {
            names.push((owner.clone(), item.path.clone(), String::new()));
        }
        let Some(sig) = &item.typed_signature else { continue };
        for (_, ty) in &sig.params {
            collect_named_refs(ty, &mut names);
        }
        if let Some(ty) = &sig.result {
            collect_named_refs(ty, &mut names);
        }
    }
    let alias_paths: BTreeMap<String, Vec<String>> = items.iter().filter_map(|item| {
        item.alias_target.as_ref().map(|target| (item.name.clone(), target.split("::").map(str::to_string).collect()))
    }).collect();
    fn named_args(ty: &RnxTy, out: &mut BTreeMap<String, Vec<String>>) {
        match ty {
            RnxTy::Named { path, args } => {
                if path.len() > 1 {
                    let name = path.last().cloned().unwrap_or_default();
                    let rendered: Vec<String> = args.iter().filter_map(rust_ty_text).collect();
                    if rendered.len() == args.len() {
                        out.entry(name).or_insert(rendered);
                    }
                }
                for arg in args { named_args(arg, out); }
            }
            RnxTy::Ref { inner, .. } | RnxTy::Ptr { inner, .. } | RnxTy::Option(inner)
            | RnxTy::Vec(inner) | RnxTy::Slice(inner) | RnxTy::Future(inner)
            | RnxTy::Iterator(inner) | RnxTy::Array(inner, _) => named_args(inner, out),
            RnxTy::Result(ok, err) => { named_args(ok, out); named_args(err, out); }
            RnxTy::Tuple(items) => for item in items { named_args(item, out); },
            RnxTy::ImplTrait { target, .. } => named_args(target, out),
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
    let mut external_args: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for item in items {
        if let Some(sig) = &item.typed_signature {
            for (_, ty) in &sig.params { named_args(ty, &mut external_args); }
            if let Some(ty) = &sig.result { named_args(ty, &mut external_args); }
        }
    }
    let mut out = BTreeMap::new();
    for (name, path, doc) in names {
        let path = alias_paths.get(&name).cloned().or_else(|| defined_paths.get(&name).cloned()).unwrap_or(path);
        let external = !defined.contains(&name);
        if name == "String" || name == "Result" || name == "Self" || generic_params.contains(&name)
            || trait_bound_names.contains(&name)
            || primitive_ty(&name).is_some()
            || structs.contains_key(&name) || enums.contains_key(&name)
            || path.first().is_some_and(|first| matches!(first.as_str(), "core" | "std" | "alloc" | "crate"))
        {
            continue;
        }
        let (type_count, lifetimes, def_doc, def_path, def_params) = generic_defs
            .get(&name)
            .cloned()
            .unwrap_or((0, 0, String::new(), Vec::new(), Vec::new()));
        let path = if def_path.is_empty() { path } else { def_path };
        let doc = if doc.is_empty() { def_doc } else { doc };
        let variants: Vec<(String, Vec<String>)> = if type_count == 0 {
            vec![(String::new(), Vec::new())]
        } else {
            monomorphs
                .iter()
                .filter(|types| types.len() == type_count)
                .map(|types| {
                    let suffix = types.iter().map(|ty| suffix_for(&RnxTy::Named {
                        path: ty.split("::").map(str::to_string).collect(),
                        args: Vec::new(),
                    })).collect::<String>();
                    (suffix, types.clone())
                })
                .collect()
        };
        let variants: Vec<(String, Vec<String>)> = if variants.len() == 1 {
            variants.into_iter().map(|(_, types)| (String::new(), types)).collect()
        } else {
            variants
        };
        let facade_name = safe_rnx_name(&rnx_type_name(&name));
        for (variant_index, (suffix, types)) in variants.into_iter().enumerate() {
            let mut generics = vec!["'static".to_string(); lifetimes];
            generics.extend(types.iter().cloned());
            if external {
                if let Some(args) = external_args.get(&name) {
                    generics = args.clone();
                }
            }
            let key = if external {
                let arg_suffix: String = generics.iter().map(|ty| suffix_for(&RnxTy::Named {
                    path: ty.split("::").map(str::to_string).collect(),
                    args: Vec::new(),
                })).collect();
                format!("{name}{arg_suffix}")
            } else {
                format!("{name}{suffix}")
            };
            if out.contains_key(&key) {
                continue;
            }
            let generic_text = if generics.is_empty() {
                String::new()
            } else {
                format!("<{}>", generics.join(", "))
            };
            let mut clean_parts: Vec<String> = if external {
                clean_path(&path).collect()
            } else {
                std::iter::once(module.to_string()).chain(clean_path(&path)).collect()
            };
            if clean_parts.last().is_some_and(|last| last == &name) {
                clean_parts.pop();
            }
            clean_parts.push(name.clone());
            let stem = clean_parts.join("_");
            let mut rust_parts = clean_parts.clone();
            if let Some(last) = rust_parts.last_mut() {
                *last = format!("{name}{generic_text}");
            }
            out.insert(key, OpaqueInfo {
                rnx_name: safe_rnx_name(&format!("{}{}", rnx_type_name(&name), suffix)),
                rust_path: if external {
                    rust_parts.join("::")
                } else {
                    format!("crate::{}", rust_parts.join("::"))
                },
                module_path: clean_parts,
                destroy_symbol: format!("rnx_{stem}{suffix}_destroy"),
                destroy_alias: format!("rust{}{suffix}Destroy", rnx_type_name(&name)),
                doc: doc.clone(),
                has_default_ctor: false,
                facade_name: facade_name.clone(),
                variant_index,
                generic_types: types,
                type_params: def_params.clone(),
            });
        }
    }
    out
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
        RnxTy::ImplTrait { target, .. } => collect_named_refs(target, out),
        RnxTy::Callback { inputs, output, .. } => {
            for ty in inputs { collect_named_refs(ty, out); }
            if let Some(ty) = output { collect_named_refs(ty, out); }
        }
        _ => {}
    }
}

pub fn type_declarations(
    structs: &BTreeMap<String, StructInfo>,
    enums: &BTreeMap<String, EnumInfo>,
    opaques: &BTreeMap<String, OpaqueInfo>,
) -> String {
    let builtins = ["Int", "Float", "Bool", "String", "Result", "UInt8View", "UInt16View", "UInt32View", "UInt64View", "Float32View", "Float64View"];
    let known: BTreeSet<String> = structs.values().map(|i| i.rnx_name.clone())
        .chain(enums.values().map(|i| i.rnx_name.clone()))
        .chain(opaques.values().map(|i| i.rnx_name.clone()))
        .chain(builtins.iter().map(|s| s.to_string()))
        .collect();
    let mut out = String::from("// Generated by rnx from rustdoc JSON. Do not edit.\n");
    for info in structs.values() {
        if !info.doc.is_empty() { out.push_str(&docs_to_rnx(&info.doc)); }
        out.push_str(&format!("pub struct {} {{\n", info.rnx_name));
        for field in &info.fields {
            out.push_str(&format!("    let {}: {}\n", field.name, field.rnx_type));
        }
        out.push_str("}\n\n");
    }
    for info in enums.values() {
        let mut variants = Vec::new();
        let mut lowerable = true;
        for (variant, fields) in &info.variants {
            if fields.is_empty() {
                variants.push(format!("    {variant},"));
                continue;
            }
            let mut names = Vec::new();
            for field in fields {
                let is_param = matches!(field, RnxTy::Named { path, args }
                    if args.is_empty() && path.len() == 1 && info.type_params.contains(&path[0]));
                if is_param {
                    names.push(payload_rnx_type(field).unwrap_or_else(|| "Int".to_string()));
                    continue;
                }
                let Some(layout) = payload_layout(field, enums, structs, opaques, &BTreeSet::new(), 0) else {
                    lowerable = false;
                    break;
                };
                names.push(layout.rnx_type);
            }
            if !lowerable {
                break;
            }
            if names.iter().any(|name| {
                let base = name.trim_end_matches('?').split('<').next().unwrap_or(name).trim();
                !known.contains(base) && !info.type_params.iter().any(|param| param == base)
            }) {
                lowerable = false;
                break;
            }
            variants.push(format!("    {variant}({}),", names.join(", ")));
        }
        if !lowerable {
            continue;
        }
        if !info.doc.is_empty() { out.push_str(&docs_to_rnx(&info.doc)); }
        let generics = if info.type_params.is_empty() {
            String::new()
        } else {
            format!("<{}>", info.type_params.join(", "))
        };
        out.push_str(&format!("pub enum {}{} {{\n", info.rnx_name, generics));
        for variant in variants {
            out.push_str(&variant);
            out.push('\n');
        }
        out.push_str("}\n\n");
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
        None => rnx_type_name(rust_type.rsplit("::").next().unwrap_or(rust_type)),
    }
}

fn facade_zero(rnx_type: &str) -> &'static str {
    match rnx_type {
        "Float" => "0.0",
        "Bool" => "false",
        "String" => "\"\"",
        t if t.ends_with('?') => "null",
        _ => "0",
    }
}

pub fn facade_type_suffix(rust_type: &str) -> Option<String> {
    specialization_type_name(rust_type)
}

pub fn facade_suffix(info: &OpaqueInfo) -> Option<String> {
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
    let suffix = facade_suffix(info)?;
    Some(format!("{}{}", info.facade_name, suffix))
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

fn concrete_class_declaration_named(
    class_name: &str,
    info: &OpaqueInfo,
    fns: &[BridgeFn],
    specialization: Option<(&str, &str)>,
) -> String {
    let mut body = String::new();
    if !info.doc.is_empty() {
        body.push_str(&docs_to_rnx(&info.doc));
    }
    if let Some((facade, suffix)) = specialization {
        body.push_str(&format!("#[RustSpecialization({facade}, {suffix})]\n"));
    }
    body.push_str(&format!("export class {class_name} {{\n"));
    body.push_str("    let handle: Int;\n");
    let constructor = fns.iter().find(|f| {
        f.owner.as_deref() == Some(info.rnx_name.as_str()) && f.rnx_name == "create"
    });
    if let Some(ctor) = constructor {
        let signature_line = ctor.wrapper_body.lines().find(|line| line.trim_start().starts_with("fn ")).unwrap_or("");
        let params = signature_params(signature_line);
        let params = if params == ": Void" || params.is_empty() { String::new() } else { params };
        body.push_str(&format!("    init({params}) {{\n"));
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
                body.push_str("\n        this.handle = result\n");
            } else {
                body.push_str("        ");
                body.push_str(line);
                body.push('\n');
            }
        }
        body.push_str("    }\n");
    } else {
        body.push_str("    init(handle: Int) { this.handle = handle }\n");
    }
    body.push_str(&format!("    deinit {{ unsafe {{ {}(this.handle) }} }}\n", info.destroy_alias));
    let defaults = constructor.map(|ctor| {
        ctor.wrapper_body.lines().find(|line| line.trim_start().starts_with("fn "))
            .map(signature_params)
            .map(|params| split_params(&params).into_iter().filter(|p| p.contains(':')).map(|p| {
                let ty = p.split_once(':').map(|(_, t)| t.trim()).unwrap_or("Int");
                facade_zero(ty)
            }).collect::<Vec<_>>().join(", "))
            .unwrap_or_default()
    }).unwrap_or_default();
    if constructor.is_some() {
        body.push_str(&format!(
            "    static fn wrap(handle: Int): {class_name} {{\n        let out = new {class_name}({defaults})\n        let old = out.handle\n        out.handle = handle\n        unsafe {{ {}(old) }}\n        return out\n    }}\n",
            info.destroy_alias
        ));
    } else {
        body.push_str(&format!(
            "    static fn wrap(handle: Int): {class_name} {{ return new {class_name}(handle) }}\n"
        ));
    }
    for function in fns {
        if function.owner.as_deref() != Some(info.rnx_name.as_str()) || (function.rnx_name == "create") {
            continue;
        }
        for line in function.wrapper_body.trim_end().lines() {
            body.push_str("    ");
            if function.is_static && line.trim_start().starts_with("fn ") {
                body.push_str("static ");
            }
            body.push_str(line.trim_start());
            body.push('\n');
        }
    }
    body.push_str("}\n\n");
    body
}

fn concrete_class_declaration(info: &OpaqueInfo, fns: &[BridgeFn]) -> String {
    concrete_class_declaration_named(&info.rnx_name, info, fns, None)
}

fn facade_class_declaration(facade_name: &str, variants: &[&OpaqueInfo], fns: &[BridgeFn]) -> String {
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
            fns.iter()
                .find(|f| f.owner.as_deref() == Some(info.rnx_name.as_str()) && f.rnx_name == "create")
                .map(|f| (index, f))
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
        body.push_str(&format!("        let result = 0\n        {}\n", dispatch_chain(&branches)));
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
                format!("{{ unsafe {{ {}(this.handle) }} }}", info.destroy_alias),
            )
        })
        .collect();
    body.push_str(&format!("    deinit {{ {} }}\n", dispatch_chain(&destroy_branches)));

    if constructors.len() == variants.len() {
        let defaults = constructors[0]
            .1
            .facade_params
            .iter()
            .map(|(_, ty, _)| facade_zero(ty))
            .collect::<Vec<_>>()
            .join(", ");
        body.push_str(&format!(
            "    static fn wrap(handle: Int, tag: Int): {facade_name}{tparam_text} {{\n        let out = new {facade_name}({defaults})\n        let old = out.handle\n        out.handle = handle\n        out.tag = tag\n        unsafe {{ {}(old) }}\n        return out\n    }}\n",
            variants[0].destroy_alias
        ));
    } else {
        body.push_str(&format!(
            "    static fn wrap(handle: Int, tag: Int): {facade_name}{tparam_text} {{ return new {facade_name}(handle, tag) }}\n"
        ));
    }

    let mut method_names: BTreeSet<String> = BTreeSet::new();
    for f in fns {
        if f.rnx_name == "create" {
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
        let params = lead
            .facade_params
            .iter()
            .map(|(name, ty, _)| {
                format!("{}: {}", name, facade_type(ty, first, &tparams, lead.facade_type_params.get(name).copied()))
            })
            .collect::<Vec<_>>()
            .join(", ");
        let result_type = facade_type(&lead.facade_result_type, first, &tparams, lead.facade_result_type_param);
        let static_prefix = if lead.is_static { "static " } else { "" };
        body.push_str(&format!("    {static_prefix}fn {name}({params}): {result_type} {{\n"));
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
                let call = facade_native_call(f, variants[*index], &tparams);
                if f.facade_result_type == "Void" {
                    block.push_str(&format!("            unsafe {{ {call} }}\n            return this\n"));
                } else {
                    let concrete = &f.facade_result_type;
                    let mapped = facade_type(concrete, variants[*index], &tparams, f.facade_result_type_param);
                    if mapped != *concrete {
                        block.push_str("            let result: Any = 0\n");
                        block.push_str(&format!("            unsafe {{ result = {call} }}\n"));
                        block.push_str(&format!("            return result as {mapped}\n"));
                    } else {
                        block.push_str(&format!("            let result = {}\n", facade_zero(concrete)));
                        block.push_str(&format!("            unsafe {{ result = {call} }}\n"));
                        block.push_str("            return result\n");
                    }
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
        if lead.facade_result_type == "Void" {
            body.push_str("        return this\n");
        } else if result_type == lead.facade_result_type {
            body.push_str(&format!("        return {}\n", facade_zero(&result_type)));
        } else {
            body.push_str(&format!("        let fallback: Any = {}\n        return fallback as {result_type}\n", facade_zero(&lead.facade_result_type)));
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
) -> String {
    let mut groups: BTreeMap<String, Vec<&OpaqueInfo>> = BTreeMap::new();
    for info in opaques.values() {
        groups.entry(info.facade_name.clone()).or_default().push(info);
    }
    let mut out = String::new();
    for (facade_name, mut variants) in groups {
        variants.sort_by_key(|info| info.variant_index);
        if variants.len() > 1 {
            let mut counts: BTreeMap<String, usize> = BTreeMap::new();
            for info in &variants {
                if let Some(suffix) = facade_suffix(info) {
                    *counts.entry(suffix).or_default() += 1;
                }
            }
            if counts.values().all(|count| *count == 1) {
                for info in &variants {
                    if let Some(suffix) = facade_suffix(info) {
                        let class_name = format!("{facade_name}{suffix}");
                        out.push_str(&concrete_class_declaration_named(
                            &class_name,
                            info,
                            fns,
                            Some((facade_name.as_str(), suffix.as_str())),
                        ));
                    }
                }
            }
            out.push_str(&facade_class_declaration(&facade_name, &variants, fns));
        } else {
            out.push_str(&concrete_class_declaration(variants[0], fns));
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
        return Some(CallbackType { rust: rust_ty.to_string(), rnx: rnx_ty.to_string(), value, layout: None });
    }
    match ty {
        RnxTy::Str => return Some(CallbackType { rust: "&str".to_string(), rnx: "String".to_string(), value: CallbackValue::StringRef, layout: None }),
        RnxTy::Named { path, .. } if path.last().map(String::as_str) == Some("String") => {
            return Some(CallbackType { rust: "String".to_string(), rnx: "String".to_string(), value: CallbackValue::StringOwned, layout: None });
        }
        RnxTy::Unit | RnxTy::Never => {
            return Some(CallbackType { rust: "()".to_string(), rnx: "Void".to_string(), value: CallbackValue::Unit, layout: None });
        }
        RnxTy::Ref { inner, .. } => {
            if let RnxTy::Named { path, args } = inner.as_ref() {
                let name = path.last().map(String::as_str).unwrap_or("");
                if find_opaque(opaques, name, args).is_some() {
                    return Some(CallbackType {
                        rust: format!("&{}", qualified_rust_ty(inner, enums, structs, opaques)?),
                        rnx: "Int".to_string(),
                        value: CallbackValue::Opaque,
                        layout: None,
                    });
                }
            }
        }
        _ => {}
    }
    let layout = payload_layout(ty, enums, structs, opaques, trait_impls, 0)?;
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
            (value, payload_rnx_type(ty).unwrap_or_else(|| "Int".to_string()))
        }
        PayloadKind::String => (CallbackValue::StringOwned, "String".to_string()),
        PayloadKind::Buffer { view, .. } | PayloadKind::TupleVec { view, .. } => (CallbackValue::Buffer, view.clone()),
        PayloadKind::Opaque { .. } | PayloadKind::BorrowedOpaque { .. } | PayloadKind::BorrowedHandle { .. } => {
            (CallbackValue::Opaque, "Int".to_string())
        },
        PayloadKind::Struct { rnx_name, .. } => (CallbackValue::Struct, rnx_name.clone()),
        PayloadKind::Tuple { .. } => (CallbackValue::Tuple, "Int".to_string()),
        PayloadKind::Tagged { .. } => (CallbackValue::Tagged, "Int".to_string()),
        PayloadKind::Convert { .. } => (CallbackValue::Int, "Int".to_string()),
    };
    let _ = rust;
    Some(CallbackType { rust, rnx, value, layout: Some(layout.kind) })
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
        PayloadKind::Tagged { .. } => (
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
         {writes} {tmp}_h as u64 }}",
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
) -> bool {
    if info.variants.iter().flat_map(|(_, fields)| fields).any(|p| {
        let kind = match &p.kind {
            PayloadKind::Convert { inner, .. } => inner.as_ref(),
            other => other,
        };
        matches!(kind, PayloadKind::String | PayloadKind::Tagged { .. } | PayloadKind::Struct { .. } | PayloadKind::Tuple { .. })
    }) {
        return lower_tagged_param_buffer(
            info, name, source, slots, lifts, rnx_params, rnx_args, prelude,
            needs_plain_fn, needs_byte_buffer, rnx_type,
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
        let expr = rnx_param_bits(&field.kind, &format!("{name}.{index}"), name, &mut counter, prelude);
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
) -> bool {
    let retain = retain_strings;
    if let Some((rust_ty, slot, rnx_ty)) = rust_scalar(ty) {
        slots.push((name.to_string(), slot));
        lifts.push(scalar_expr(name, rust_ty));
        rnx_params.push(format!("{name}: {rnx_ty}"));
        rnx_args.push(name.to_string());
        return true;
    }
    if let Some(conv) = std_scalar_conversion(ty) {
        match &conv.inner {
            PayloadKind::Scalar { rust_ty, .. } => {
                slots.push((name.to_string(), Slot::Int));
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
    match ty {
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
        RnxTy::Ref { inner, .. } => {
            if matches!(inner.as_ref(), RnxTy::Unsupported(_)) {
                return false;
            }
            if let Some(conv) = std_scalar_conversion(inner) {
                if matches!(conv.inner, PayloadKind::String) {
                    let start = lifts.len();
                    if !lower_string_param(name, false, retain, slots, lifts, rnx_params, rnx_args, prelude, needs_byte_buffer) {
                        return false;
                    }
                    lifts[start] = conv.to_rust.replace("{value}", &lifts[start]).replace("{param}", "value");
                    return true;
                }
            }
            if let RnxTy::Named { path, args } = inner.as_ref() {
                let base = path.last().cloned().unwrap_or_default();
                if let Some(info) = find_opaque(opaques, &base, args) {
                    slots.push((name.to_string(), Slot::Int));
                    lifts.push(format!("&mut *(({name} as usize) as *mut {})", opaque_rust_path(info, args, enums, structs, opaques)));
                    rnx_params.push(format!("{name}: {}", info.rnx_name));
                    rnx_args.push(format!("{name}.handle"));
                    *needs_plain_fn = true;
                    return true;
                }
            }
            return false;
        }
        RnxTy::Ptr { inner, .. } => {
            if matches!(inner.as_ref(), RnxTy::Unsupported(_)) {
                return false;
            }
            if let RnxTy::Named { path, args } = inner.as_ref() {
                let base = path.last().cloned().unwrap_or_default();
                if let Some(info) = find_opaque(opaques, &base, args) {
                    slots.push((name.to_string(), Slot::Int));
                    lifts.push(format!("&mut *(({name} as usize) as *mut {})", opaque_rust_path(info, args, enums, structs, opaques)));
                    rnx_params.push(format!("{name}: {}", info.rnx_name));
                    rnx_args.push(format!("{name}.handle"));
                    *needs_plain_fn = true;
                    return true;
                }
            }
            return false;
        }
        RnxTy::Result(..) => {
            let Some(tagged) = tagged_info(ty, enums, structs, opaques, trait_impls, 0) else { return false };
            let rnx_type = payload_rnx_type(ty).unwrap_or_else(|| "Result".to_string());
            lower_tagged_param(&tagged, name, name, slots, lifts, rnx_params, rnx_args, prelude, needs_plain_fn, needs_byte_buffer, &rnx_type)
        }
        RnxTy::Tuple(items) => {
            let fields: Option<Vec<PayloadLayout>> = items.iter()
                .map(|item| payload_layout(item, enums, structs, opaques, trait_impls, 0))
                .collect();
            let Some(fields) = fields else { return false };
            let rnx_type = payload_rnx_type(ty).unwrap_or_else(|| "Int".to_string());
            lower_tuple_param(name, &fields, &rnx_type, slots, lifts, rnx_params, rnx_args, prelude, needs_plain_fn)
        }
        RnxTy::Named { path, args } => {
            let base = path.last().cloned().unwrap_or_default();
            let key = type_key(&base, args);
            if let Some(tagged) = tagged_info(ty, enums, structs, opaques, trait_impls, 0) {
                let rnx_type = payload_rnx_type(ty).unwrap_or_else(|| tagged.rnx_name.clone());
                return lower_tagged_param(&tagged, name, name, slots, lifts, rnx_params, rnx_args, prelude, needs_plain_fn, needs_byte_buffer, &rnx_type);
            }
            if let Some(info) = structs.get(&key) {
                let rendered: Vec<String> = args.iter().filter_map(|arg| qualified_rust_ty(arg, enums, structs, opaques)).collect();
                let generics = if rendered.len() == args.len() && !args.is_empty() {
                    format!("::<{}>", rendered.join(", "))
                } else {
                    String::new()
                };
                let mut field_exprs = Vec::new();
                for field in &info.fields {
                    let slot_name = format!("{name}_{}", field.name);
                    let lift = match &field.kind {
                        StructFieldKind::Scalar { rust_ty } => {
                            slots.push((slot_name.clone(), field.slot));
                            rnx_args.push(format!("{name}.{}", field.name));
                            scalar_expr(&slot_name, rust_ty)
                        }
                        StructFieldKind::View { rust_ty, view, owned } => {
                            slots.push((slot_name.clone(), field.slot));
                            buffer_types.insert(view.clone());
                            prelude.push(format!("let {slot_name}: Int = {name}.{}.handle()", field.name));
                            rnx_args.push(slot_name.clone());
                            let read = buffer_read(rust_ty, &slot_name);
                            if *owned { format!("{read}.to_vec()") } else { read }
                        }
                        StructFieldKind::TupleView { view, stride, field_from_bits, .. } => {
                            slots.push((slot_name.clone(), field.slot));
                            buffer_types.insert(view.clone());
                            prelude.push(format!("let {slot_name}: Int = {name}.{}.handle()", field.name));
                            rnx_args.push(slot_name.clone());
                            let read = buffer_read("i64", &slot_name);
                            format!(
                                "{{ {read}.chunks({stride}).map(|__raw| ({})).collect::<Vec<_>>() }}",
                                field_from_bits.join(", ")
                            )
                        }
                        StructFieldKind::Opaque { rust_path } => {
                            slots.push((slot_name.clone(), field.slot));
                            rnx_args.push(format!("{name}.{}.handle", field.name));
                            format!("std::ptr::read(({slot_name} as usize) as *const {rust_path})")
                        }
                        StructFieldKind::Tagged { info: tagged } => {
                            let source = format!("{}.{}", name, field.name);
                            let mut ignored = Vec::new();
                            lower_tagged_param(tagged, &slot_name, &source, slots, lifts, &mut ignored, rnx_args, prelude, needs_plain_fn, needs_byte_buffer, &field.rnx_type);
                            lifts.pop().unwrap_or_default()
                        }
                        StructFieldKind::Struct { .. } => return false,
                    };
                    field_exprs.push((field.name.clone(), lift));
                }
                let lift = if let Some(conv) = &info.convert {
                    let mut expr = conv.to_rust.clone().replace("{param}", "field");
                    for (field_name, value) in &field_exprs {
                        expr = expr.replace(&format!("{{{field_name}}}"), value);
                    }
                    expr
                } else {
                    let pairs = field_exprs.iter().map(|(name, value)| format!("{name}: {value}")).collect::<Vec<_>>().join(", ");
                    format!("{}{} {{ {} }}", info.rust_path, generics, pairs)
                };
                lifts.push(lift);
                rnx_params.push(format!("{name}: {}", info.rnx_name));
                *needs_plain_fn = true;
                return true;
            }
            if let Some(info) = find_opaque(opaques, &base, args) {
                slots.push((name.to_string(), Slot::Int));
                lifts.push(format!("std::ptr::read(({name} as usize) as *const {})", opaque_rust_path(info, args, enums, structs, opaques)));
                rnx_params.push(format!("{name}: {}", info.rnx_name));
                rnx_args.push(format!("{name}.handle"));
                *needs_plain_fn = true;
                return true;
            }
            return false;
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
        _ => false,
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum PayloadKind {
    Unit,
    Scalar { rust_ty: String, float: bool },
    String,
    Buffer { rust_ty: String, view: String, owned: bool },
    Opaque { rust_path: String, rnx_name: String },
    BorrowedOpaque { rust_path: String, rnx_name: String, copy_expr: String },
    BorrowedHandle { rust_path: String, rnx_name: String },
    Tagged { info: TaggedInfo },
    Struct { rust_path: String, rnx_name: String, fields: Vec<(String, PayloadLayout)>, convert: Option<StructConversion> },
    Tuple { fields: Vec<(String, PayloadLayout)> },
    TupleVec { rust_ty: String, view: String, stride: usize, field_from_bits: Vec<String>, field_to_bits: Vec<String>, owned: bool },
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
        StructFieldKind::Tagged { info } => PayloadKind::Tagged { info: info.clone() },
        StructFieldKind::Struct { fields } => PayloadKind::Struct {
            rust_path: String::new(), rnx_name: field.rnx_type.clone(), convert: None,
            fields: fields.iter().map(|inner| (inner.name.clone(), PayloadLayout {
                kind: struct_field_payload(inner), rnx_type: inner.rnx_type.clone(),
            })).collect(),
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
    if let Some(conv) = std_scalar_conversion(ty) {
        return Some(PayloadLayout { kind: conv.payload(), rnx_type: conv.rnx_type });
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
        RnxTy::Option(inner) if matches!(inner.as_ref(), RnxTy::Str)
            || matches!(inner.as_ref(), RnxTy::Ref { inner: nested, .. } if matches!(nested.as_ref(), RnxTy::Str)) =>
        {
            return Some(PayloadLayout { kind: PayloadKind::String, rnx_type: "String?".to_string() });
        }
        RnxTy::Tuple(items) => {
            let payloads = items.iter().map(|item| {
                payload_layout(item, enums, structs, opaques, trait_impls, depth + 1)
            }).collect::<Option<Vec<_>>>()?;
            return Some(PayloadLayout {
                kind: PayloadKind::Tuple { fields: named_payloads(&payloads) },
                rnx_type: payload_rnx_type(ty)?,
            });
        }
        RnxTy::Result(..) => {
            let info = tagged_info(ty, enums, structs, opaques, trait_impls, depth + 1)?;
            let rnx_type = payload_rnx_type(ty)?;
            return Some(PayloadLayout { kind: PayloadKind::Tagged { info }, rnx_type });
        }
        RnxTy::Named { path, args } => {
            let name = path.last().map(String::as_str).unwrap_or("");
            if name == "String" {
                return Some(PayloadLayout { kind: PayloadKind::String, rnx_type: "String".to_string() });
            }
            if let Some(info) = find_opaque(opaques, name, args) {
                return Some(PayloadLayout {
                    kind: PayloadKind::Opaque { rust_path: info.rust_path.clone(), rnx_name: info.rnx_name.clone() },
                    rnx_type: info.rnx_name.clone(),
                });
            }
            if let Some(info) = enums.get(name) {
                let tagged = tagged_info(ty, enums, structs, opaques, trait_impls, depth + 1)?;
                return Some(PayloadLayout {
                    kind: PayloadKind::Tagged { info: tagged },
                    rnx_type: info.rnx_name.clone(),
                });
            }
            if let Some(info) = structs.get(&type_key(name, args)).or_else(|| if args.is_empty() { structs.get(name) } else { None }) {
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
                if let Some(info) = find_opaque(opaques, name, args) {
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
        RnxTy::Named { path, args } => {
            let name = path.last().map(String::as_str).unwrap_or("");
            if let Some(info) = enums.get(name) {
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

fn payload_to_bits(kind: &PayloadKind, value: &str) -> String {
    match kind {
        PayloadKind::Unit => "0".to_string(),
        PayloadKind::Scalar { float: true, rust_ty } if rust_ty == "f32" => {
            format!("(({value}) as f64).to_bits() as i64")
        }
        PayloadKind::Scalar { float: true, .. } => format!("({value}).to_bits() as i64"),
        PayloadKind::Scalar { .. } => format!("({value}) as i64"),
        PayloadKind::String => format!(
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
        PayloadKind::Opaque { .. } => format!("Box::into_raw(Box::new({value})) as i64"),
        PayloadKind::BorrowedOpaque { copy_expr, .. } => {
            format!("Box::into_raw(Box::new({})) as i64", copy_expr.replace("{value}", value))
        }
        PayloadKind::BorrowedHandle { rust_path, .. } => {
            format!("({value}) as *const {rust_path} as i64")
        }
        PayloadKind::Tagged { .. } | PayloadKind::Struct { .. } | PayloadKind::Tuple { .. } => value.to_string(),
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
        PayloadKind::Buffer { rust_ty, owned, .. } => {
            let read = format!(
                "std::slice::from_raw_parts(rnx_bytes_data({bits} as *mut u8) as *const {rust_ty}, rnx_bytes_len({bits} as *mut u8) as usize / std::mem::size_of::<{rust_ty}>())"
            );
            if *owned { format!("{read}.to_vec()") } else { read }
        }
        PayloadKind::Opaque { rust_path, .. } => format!("*Box::from_raw(({bits}) as *mut {rust_path})"),
        PayloadKind::BorrowedOpaque { rust_path, copy_expr, .. } => {
            let read = format!("*Box::from_raw(({bits}) as *mut {rust_path})");
            copy_expr.replace("{value}", &read)
        }
        PayloadKind::BorrowedHandle { rust_path, .. } => {
            format!("&*(({bits}) as *const {rust_path})")
        }
        PayloadKind::Tagged { .. } | PayloadKind::Struct { .. } | PayloadKind::Tuple { .. } => bits.to_string(),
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
        PayloadKind::String => value.to_string(),
        PayloadKind::Buffer { .. } | PayloadKind::TupleVec { .. } => format!("{value}.handle()"),
        PayloadKind::Opaque { .. } | PayloadKind::BorrowedOpaque { .. } => format!("{value}.handle"),
        PayloadKind::BorrowedHandle { .. } => format!("{value}.handle"),
        PayloadKind::Tagged { .. } | PayloadKind::Struct { .. } | PayloadKind::Tuple { .. } => value.to_string(),
        PayloadKind::Convert { inner, .. } => payload_to_rnx_slot(inner, value),
    }
}

fn payload_from_rnx_slot(kind: &PayloadKind, slot: &str, prelude: &mut Vec<String>, tmp: &str, opaques: &BTreeMap<String, OpaqueInfo>) -> String {
    match kind {
        PayloadKind::Unit => slot.to_string(),
        PayloadKind::Scalar { float: true, .. } => format!("Float.fromBits({slot})"),
        PayloadKind::Scalar { rust_ty, .. } if rust_ty == "bool" => format!("{slot} != 0"),
        PayloadKind::Scalar { .. } => slot.to_string(),
        PayloadKind::String => {
            prelude.push(format!("let {tmp}_buf = new ByteBuffer({slot})"));
            format!("{tmp}_buf.readString(0, {tmp}_buf.length())")
        }
        PayloadKind::Buffer { view, .. } | PayloadKind::TupleVec { view, .. } => format!("{view}.fromHandle({slot})"),
        PayloadKind::Opaque { rnx_name, .. } | PayloadKind::BorrowedOpaque { rnx_name, .. }
        | PayloadKind::BorrowedHandle { rnx_name, .. } => {
            if opaques.get(rnx_name).is_some() {
                format!("{rnx_name}.wrap({slot})")
            } else {
                format!("new {rnx_name}({slot})")
            }
        },
        PayloadKind::Tagged { info } => {
            let buf = format!("{tmp}_buf");
            prelude.push(format!("let {buf} = new ByteBuffer({slot})"));
            let tag = format!("{tmp}_tag");
            prelude.push(format!("let {tag} = {buf}.readInt64LE(0)"));
            for (index, (variant, fields)) in info.variants.iter().enumerate() {
                let args: Vec<String> = fields.iter().enumerate().map(|(p, layout)| {
                    let inner = format!("{buf}.readInt64LE({})", (p + 1) * 8);
                    payload_from_rnx_slot(&layout.kind, &inner, prelude, &format!("{tmp}_{p}"), opaques)
                }).collect();
                let expr = if args.is_empty() {
                    format!("{}.{}", info.rnx_name, variant)
                } else {
                    format!("{}.{}({})", info.rnx_name, variant, args.join(", "))
                };
                if index == 0 {
                    prelude.push(format!("let {tmp} = {expr}"));
                } else {
                    prelude.push(format!("if {tag} == {index} {{ {tmp} = {expr} }}"));
                }
            }
            tmp.to_string()
        },
        PayloadKind::Struct { .. } => slot.to_string(),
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

fn zero_payload(kind: &PayloadKind) -> String {
    match kind {
        PayloadKind::Unit => "0".to_string(),
        PayloadKind::Scalar { float: true, .. } => "0.0".to_string(),
        PayloadKind::Scalar { rust_ty, .. } if rust_ty == "bool" => "false".to_string(),
        PayloadKind::Scalar { .. } => "0".to_string(),
        PayloadKind::String => "\"\"".to_string(),
        PayloadKind::Buffer { view, .. } | PayloadKind::TupleVec { view, .. } => format!("{view}.fromHandle(0)"),
        PayloadKind::Opaque { rnx_name, .. } | PayloadKind::BorrowedOpaque { rnx_name, .. }
        | PayloadKind::BorrowedHandle { rnx_name, .. } => {
            format!("new {rnx_name}(0)")
        }
        PayloadKind::Struct { rnx_name, fields, .. } => {
            let args: Vec<String> = fields.iter().map(|(_, field)| zero_payload(&field.kind)).collect();
            format!("{rnx_name}({})", args.join(", "))
        }
        PayloadKind::Tuple { fields } => {
            let args: Vec<String> = fields.iter().map(|(_, field)| zero_payload(&field.kind)).collect();
            format!("({})", args.join(", "))
        }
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

fn rnx_param_bits(
    kind: &PayloadKind,
    value: &str,
    tmp: &str,
    counter: &mut usize,
    prelude: &mut Vec<String>,
) -> String {
    match kind {
        PayloadKind::Unit => "0".to_string(),
        PayloadKind::Scalar { float: true, .. } => format!("({value}).toBits()"),
        PayloadKind::Scalar { rust_ty, .. } if rust_ty == "bool" => format!("if {value} {{ 1 }} else {{ 0 }}"),
        PayloadKind::Scalar { .. } => value.to_string(),
        PayloadKind::String => {
            let buffer = fresh_param_name(tmp, counter);
            prelude.push(format!("let {buffer} = ByteBuffer.fromString({value})"));
            format!("{buffer}.handle")
        }
        PayloadKind::Buffer { .. } | PayloadKind::TupleVec { .. } => format!("{value}.handle()"),
        PayloadKind::Opaque { .. } | PayloadKind::BorrowedOpaque { .. } => format!("{value}.handle"),
        PayloadKind::BorrowedHandle { .. } => format!("{value}.handle"),
        PayloadKind::Struct { fields, .. } => {
            let mut bits = Vec::new();
            for (field, layout) in fields {
                bits.push(rnx_param_bits(&layout.kind, &format!("{value}.{field}"), tmp, counter, prelude));
            }
            let buffer = fresh_param_name(tmp, counter);
            prelude.push(format!("let {buffer} = ByteBuffer.allocate({})", bits.len().max(1) * 8));
            for (index, expr) in bits.iter().enumerate() {
                prelude.push(format!("{buffer}.writeInt64LE({}, {expr})", index * 8));
            }
            format!("{buffer}.handle")
        }
        PayloadKind::Tuple { fields } => {
            let mut bits = Vec::new();
            for (index, (_, layout)) in fields.iter().enumerate() {
                bits.push(rnx_param_bits(&layout.kind, &format!("{value}.{index}"), tmp, counter, prelude));
            }
            let buffer = fresh_param_name(tmp, counter);
            prelude.push(format!("let {buffer} = ByteBuffer.allocate({})", bits.len().max(1) * 8));
            for (index, expr) in bits.iter().enumerate() {
                prelude.push(format!("{buffer}.writeInt64LE({}, {expr})", index * 8));
            }
            format!("{buffer}.handle")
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
                    let cases: Vec<String> = info.variants.iter().filter_map(|(variant, nested)| {
                        let field = nested.get(position)?;
                        if field.rnx_type != layout.rnx_type {
                            return None;
                        }
                        let names: Vec<String> = (0..nested.len()).map(|q| format!("__{tmp}_{variant_index}_{q}")).collect();
                        Some(format!("case .{variant}({}): {} as {},", names.join(", "), names[position], layout.rnx_type))
                    }).collect();
                    prelude.push(format!(
                        "let {local} = switch ({value}) {{\n        {}\n        default: {},\n    }}",
                        cases.join("\n        "),
                        zero_payload(&layout.kind)
                    ));
                    let expr = rnx_param_bits(&layout.kind, &local, tmp, counter, prelude);
                    bits.push((variant_index, position, expr));
                }
            }
            let highest = bits.iter().map(|(_, position, _)| *position).max().unwrap_or(0);
            let buffer = fresh_param_name(tmp, counter);
            prelude.push(format!("let {buffer} = ByteBuffer.allocate({})", (highest + 2) * 8));
            prelude.push(format!("{buffer}.writeInt64LE(0, {tag_local})"));
            for (variant_index, position, expr) in &bits {
                prelude.push(format!(
                    "if {tag_local} == {variant_index} {{ {buffer}.writeInt64LE({}, {expr}) }}",
                    (*position + 1) * 8
                ));
            }
            format!("{buffer}.handle")
        }
        PayloadKind::Convert { inner, .. } => rnx_param_bits(inner, value, tmp, counter, prelude),
    }
}

fn rust_param_value(kind: &PayloadKind, bits: &str) -> String {
    match kind {
        PayloadKind::Struct { rust_path, fields, convert, .. } => {
            let mut offset = 0;
            let reads: Vec<(String, String)> = fields.iter().map(|(name, layout)| {
                let value = rust_param_value(&layout.kind, &format!("*slots.add({offset})"));
                offset += payload_slot_count(&layout.kind);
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
        PayloadKind::Tuple { fields } => {
            let reads: Vec<String> = fields.iter().enumerate().map(|(index, (_, layout))| {
                rust_param_value(&layout.kind, &format!("*slots.add({index})"))
            }).collect();
            format!(
                "{{ let slots = rnx_bytes_data(({bits}) as *mut u8) as *mut i64; ({}) }}",
                reads.join(", ")
            )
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
                "{{ let slots = rnx_bytes_data(({bits}) as *mut u8) as *mut i64; let tag = *slots.add(0); match tag {{ {}, _ => {fallback} }} }}",
                arms.join(", ")
            )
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
            let cases: Vec<String> = info.variants.iter().filter_map(|(variant, nested)| {
                let field = nested.get(position)?;
                if field.rnx_type != layout.rnx_type {
                    return None;
                }
                let binds: Vec<String> = (0..nested.len()).map(|q| format!("__{name}_p{q}")).collect();
                Some(format!("case .{variant}({}): {} as {},", binds.join(", "), binds[position], layout.rnx_type))
            }).collect();
            extractions.push(format!(
                "let {local} = switch ({source}) {{\n        {}\n        default: {},\n    }}",
                cases.join("\n        "),
                zero_payload(&layout.kind)
            ));
            variant_bits.push(rnx_param_bits(
                &layout.kind,
                &local,
                &format!("{name}_b{variant_index}_{position}"),
                &mut counter,
                &mut extractions,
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
    if let RnxTy::Named { path, args } = ty {
        let base = path.last().map(String::as_str).unwrap_or("");
        let known = enums.get(base).map(|info| info.rust_path.clone())
            .or_else(|| structs.get(&type_key(base, args)).map(|info| info.rust_path.clone()))
            .or_else(|| find_opaque(opaques, base, args).map(|info| info.rust_path.clone()));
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
    if let Some(info) = find_opaque(opaques, name, args) {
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
    let name = path.last()?;
    find_opaque(opaques, name, args).map(|info| info.rnx_name.clone())
}

fn payload_slot_count(kind: &PayloadKind) -> usize {
    match kind {
        PayloadKind::Tagged { info } => 1 + info.variants.iter().map(|(_, fields)| fields.iter().map(|field| payload_slot_count(&field.kind)).sum::<usize>()).max().unwrap_or(0),
        PayloadKind::Struct { fields, .. } | PayloadKind::Tuple { fields } => {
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
                        format!("{}::{}", info.rust_path, variant)
                    } else {
                        rust_variant(info, variant, &inner_binds)
                    };
                    let mut statements = vec![format!("*slots.add({offset}) = {index}")];
                    statements.extend(inner_writes);
                    format!("{pattern} => {{ {} }},", statements.join("; "))
                }).collect();
                if info.partial {
                    arms.push("_ => {}".to_string());
                }
                out.push(format!("match {val} {{ {} }}", arms.join(" ")));
                offset += payload_slot_count(&layout.kind);
            }
            PayloadKind::Struct { fields: inner, .. } => {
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
    let mut out = Vec::new();
    let mut offset = base;
    for (p, (field_name, layout)) in fields.iter().enumerate() {
        let slot = format!("{buffer}.readInt64LE({})", offset * 8);
        match &layout.kind {
            PayloadKind::Unit => {
                out.push(slot);
                offset += 1;
            }
            PayloadKind::Tagged { info } => {
                let name = format!("{tmp}_{p}");
                let tag = format!("{name}_tag");
                lines.push(format!("let {tag} = {slot}"));
                for (index, (variant, inner_fields)) in info.variants.iter().enumerate() {
                    let names: Vec<(String, PayloadLayout)> = inner_fields.iter().enumerate().map(|(i, field)| (format!("{i}"), field.clone())).collect();
                    let inner = field_decodes(&names, buffer, offset + 1, &format!("{name}_{index}"), lines, opaques);
                    let expr = if inner.is_empty() {
                        format!("{}.{}", info.rnx_name, variant)
                    } else {
                        format!("{}.{}({})", info.rnx_name, variant, inner.join(", "))
                    };
                    if index == 0 {
                        lines.push(format!("let {name} = {expr}"));
                    } else {
                        lines.push(format!("if {tag} == {index} {{ {name} = {expr} }}"));
                    }
                }
                out.push(name);
                offset += payload_slot_count(&layout.kind);
            }
            PayloadKind::Struct { rnx_name, fields: inner, .. } => {
                let name = format!("{tmp}_{p}_{field_name}");
                let args = field_decodes(inner, buffer, offset, &name, lines, opaques);
                out.push(format!("{rnx_name}({})", args.join(", ")));
                offset += payload_slot_count(&layout.kind);
            }
            PayloadKind::Tuple { fields: inner } => {
                let args = field_decodes(inner, buffer, offset, &format!("{tmp}_{p}"), lines, opaques);
                out.push(format!("({})", args.join(", ")));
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
        RnxTy::Result(ok, err) => {
            let ok = payload_layout(ok, enums, structs, opaques, trait_impls, depth + 1)?;
            let err = payload_layout(err, enums, structs, opaques, trait_impls, depth + 1)?;
            Some(TaggedInfo {
                rnx_name: "Result".to_string(),
                rust_path: "std::result::Result".to_string(),
                variants: vec![("Ok".to_string(), vec![ok]), ("Err".to_string(), vec![err])],
                field_names: BTreeMap::new(),
                partial: false,
            })
        }
        RnxTy::Named { path, args } => {
            let name = path.last().map(String::as_str).unwrap_or("");
            let info = enums.get(name)?;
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
    Some(payload_to_bits(kind, value))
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
    if let Some(conv) = std_scalar_conversion(ty) {
        return Some(ResultLayout {
            kind: ResultKind::Convert { to_bits: conv.from_rust.clone() },
            rust_type: "i64".to_string(),
            rnx_type: conv.rnx_type,
            native_type: "Int".to_string(),
        });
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
    if let Some((rust_ty, view)) = numeric_vec(ty) {
        return Some(ResultLayout {
            kind: ResultKind::Buffer { rust_ty, view },
            rust_type: "i64".to_string(),
            rnx_type: view.to_string(),
            native_type: "Int".to_string(),
        });
    }
    if let RnxTy::Iterator(item) = ty {
        let rust_path = iterator_item_rust_ty(item, enums, structs, opaques, items)?;
        let payload = payload_layout(item, enums, structs, opaques, trait_impls, 0).unwrap_or_else(|| PayloadLayout {
            kind: PayloadKind::Opaque { rust_path, rnx_name: "Int".to_string() },
            rnx_type: "Int".to_string(),
        });
        let class_name = iterator_item_class(item, opaques);
        return Some(ResultLayout {
            kind: ResultKind::Iterator { item: payload, class_name },
            rust_type: "i64".to_string(),
            rnx_type: "Array<Int>".to_string(),
            native_type: "Int".to_string(),
        });
    }
    if let RnxTy::Ref { inner, .. } = ty {
        if let RnxTy::Named { path, args } = inner.as_ref() {
            let name = path.last().map(String::as_str).unwrap_or("");
            if let Some(info) = structs.get(&type_key(name, args)).or_else(|| if args.is_empty() { structs.get(name) } else { None }) {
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
        let inner_rnx = payload_rnx_type(inner)?;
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
            rnx_type: ty_name_or(ty),
            native_type: "Int".to_string(),
        });
    }
    if let Some(tagged) = tagged_info(ty, enums, structs, opaques, trait_impls, 0) {
        return Some(ResultLayout {
            kind: ResultKind::Tagged(tagged),
            rust_type: "i64".to_string(),
            rnx_type: ty_name_or(ty),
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
                rnx_type: ty_name_or(ty),
                native_type: "Int".to_string(),
            }),
            _ => {}
        }
    }
    None
}

fn ty_name_or(ty: &RnxTy) -> String {
    payload_rnx_type(ty).unwrap_or_else(|| "Int".to_string())
}

struct AsyncPromisePlan {
    bridge_code: String,
    import_line: String,
    wrapper_body: String,
    declared_ret: String,
}

fn opaque_fulfill_expr(rnx_name: &str, opaques: &BTreeMap<String, OpaqueInfo>) -> String {
    if let Some(class) = specialized_class_name(rnx_name, opaques) {
        return format!("{class}.wrap(payload as Int)");
    }
    match opaques.get(rnx_name) {
        Some(info) if info.facade_name != info.rnx_name => {
            format!("{}.wrap(payload as Int, {})", info.facade_name, info.variant_index)
        }
        Some(_) => format!("{rnx_name}.wrap(payload as Int)"),
        None => format!("new {rnx_name}(payload as Int)"),
    }
}

fn async_promise_plan(
    module: &str,
    item: &RustItem,
    symbol: &str,
    call: &str,
    result_ty: Option<&RnxTy>,
    layout: &ResultLayout,
    with_error: bool,
    slots: &[(String, Slot)],
    lifts: &[String],
    prelude: &[String],
    native_params: &[String],
    rnx_params: &[String],
    rnx_args: &[String],
    alias: &str,
    opaques: &BTreeMap<String, OpaqueInfo>,
) -> Option<AsyncPromisePlan> {
    let result_ty = result_ty?;
    let future_symbol = format!("rnx_future_{}", symbol.strip_prefix("rnx_").unwrap_or(symbol));
    let poll_name = format!("poll_{}", symbol);
    let drop_name = format!("drop_{}", symbol);
    let (output_ty, ok_value, fulfill_value) = match &layout.kind {
        ResultKind::Scalar(slot) => {
            let ty = rust_ty_text(result_ty).unwrap_or_else(|| layout.rust_type.clone());
            if matches!(slot, Slot::Float) {
                (
                    ty,
                    "rnx_any_box(2, (value as f64).to_bits())".to_string(),
                    "payload as Float".to_string(),
                )
            } else if layout.rnx_type == "Bool" {
                (
                    ty,
                    "rnx_any_box(1, value as u64)".to_string(),
                    "payload as Bool".to_string(),
                )
            } else {
                (
                    ty,
                    "rnx_any_box(0, value as u64)".to_string(),
                    "payload as Int".to_string(),
                )
            }
        }
        ResultKind::Opaque { rust_path, rnx_name } => (
            rust_path.clone(),
            "{\n        let handle = Box::into_raw(Box::new(value)) as i64;\n        rnx_any_box(0, handle as u64)\n    }".to_string(),
            opaque_fulfill_expr(rnx_name, opaques),
        ),
        ResultKind::String => (
            "String".to_string(),
            "{\n        let text = rnx_string_from_utf8(value.as_ptr(), value.len());\n        let boxed = rnx_any_box(3, text as u64);\n        rnx_release_str(text);\n        boxed\n    }".to_string(),
            "payload as String".to_string(),
        ),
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
    let start_code = format!(
        "#[no_mangle]\npub unsafe extern \"C\" fn {future_symbol}({}) -> i64 {{\n    \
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
        layout.rnx_type,
    ));
    for line in prelude {
        wrapper.push_str(&format!("    {line}\n"));
    }
    wrapper.push_str(&format!(
        "    let wr = Promise.withResolvers<{}>()\n    \
         let settle = wr.promise\n    \
         let done = (payload: Any, flag: Int, error: Int): Void => {{\n        \
         if flag == 0 {{ settle.fulfill({fulfill_value}) }}\n        \
         else {{ settle.rejectForeign(payload as String, error) }}\n    \
         }}\n    \
         let id: Int = 0\n    \
         unsafe {{ id = {alias}({}) }}\n    \
         if id > 0 {{\n        \
         wr.promise.bindFuture(id)\n    \
         }} else {{\n        \
         wr.reject(\"Rust future `{qualified}` could not start\")\n    \
         }}\n    \
         return wr.promise\n}}\n\n",
        layout.rnx_type,
        call_args.join(", "),
    ));
    Some(AsyncPromisePlan {
        bridge_code: format!("{start_code}{poll_code}{drop_code}"),
        import_line: import,
        wrapper_body: wrapper,
        declared_ret: format!(": Promise<{}>", layout.rnx_type),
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
        if segments.last() != Some(&part) {
            segments.push(part);
        }
    }
    segments
}

fn call_path(module: &str, item: &RustItem) -> String {
    let mut segments = vec!["crate".to_string()];
    segments.extend(module_segments(module, item));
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
    format!("rnx_{}_{}{}", segments.join("_"), item.name, suffix)
}

fn contains_unsupported(ty: &RnxTy) -> bool {
    match ty {
        RnxTy::Unsupported(_) => true,
        RnxTy::Slice(inner) | RnxTy::Vec(inner) | RnxTy::Option(inner) | RnxTy::Future(inner) | RnxTy::Iterator(inner)
        | RnxTy::Ref { inner, .. } | RnxTy::Ptr { inner, .. } | RnxTy::Array(inner, _)
        | RnxTy::ImplTrait { target: inner, .. } => contains_unsupported(inner),
        RnxTy::Callback { inputs, output, .. } => {
            inputs.iter().any(contains_unsupported)
                || output.as_ref().is_some_and(|ty| contains_unsupported(ty))
        }
        RnxTy::Result(ok, err) => contains_unsupported(ok) || contains_unsupported(err),
        RnxTy::Tuple(items) => items.iter().any(contains_unsupported),
        RnxTy::Named { args, .. } => args.iter().any(contains_unsupported),
        _ => false,
    }
}

fn resolve_impl_trait(ty: &mut RnxTy) {
    if let RnxTy::ImplTrait { trait_name, target } = ty {
        if matches!(trait_name.as_str(), "Into" | "RangeBounds") && !contains_unsupported(target) {
            *ty = (**target).clone();
        } else {
            *ty = RnxTy::Unsupported(format!("impl {trait_name} parameter has no concrete type binding"));
        }
    }
}

fn instantiate(sig: &FnSig, item: &RustItem, monomorphs: &[Vec<String>]) -> Vec<(String, FnSig, Vec<String>)> {
    let all_params: Vec<String> = item.type_params.iter().chain(item.fn_type_params.iter()).cloned().collect();
    let data_params: Vec<String> = all_params
        .iter()
        .filter(|param| !item.callback_params.contains_key(*param))
        .cloned()
        .collect();
    if !item.callback_params.is_empty() {
        let matched: Vec<&Vec<String>> = if data_params.is_empty() {
            Vec::new()
        } else {
            monomorphs.iter().filter(|types| types.len() == data_params.len()).collect()
        };
        if matched.is_empty() {
            let mut concrete = sig.clone();
            for (_, ty) in concrete.params.iter_mut() {
                substitute_callback(ty, &item.callback_params);
                resolve_impl_trait(ty);
            }
            if let Some(result) = concrete.result.as_mut() {
                substitute_callback(result, &item.callback_params);
                resolve_impl_trait(result);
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
                    types
                        .iter()
                        .map(|name| suffix_for(&RnxTy::Named {
                            path: name.split("::").map(str::to_string).collect(),
                            args: Vec::new(),
                        }))
                        .collect()
                };
                let mut concrete = sig.clone();
                for (_, ty) in concrete.params.iter_mut() {
                    substitute_callback(ty, &item.callback_params);
                    substitute(ty, &data_params, types);
                    resolve_impl_trait(ty);
                }
                if let Some(result) = concrete.result.as_mut() {
                    substitute_callback(result, &item.callback_params);
                    substitute(result, &data_params, types);
                    resolve_impl_trait(result);
                }
                (suffix, concrete, types.clone())
            })
            .collect();
    }
    if !item.is_generic {
        let mut concrete = sig.clone();
        for (_, ty) in concrete.params.iter_mut() {
            resolve_impl_trait(ty);
        }
        if let Some(result) = concrete.result.as_mut() {
            resolve_impl_trait(result);
        }
        return vec![(String::new(), concrete, Vec::new())];
    }
    let params: Vec<String> = item.type_params.iter().chain(item.fn_type_params.iter()).cloned().collect();
    let matched: Vec<&Vec<String>> = monomorphs
        .iter()
        .filter(|types| types.len() == params.len())
        .collect();
    let single = matched.len() == 1;
    matched
        .into_iter()
        .map(move |types| {
            let suffix: String = if single { String::new() } else { types.iter().map(|t| suffix_for(&RnxTy::Named { path: t.split("::").map(str::to_string).collect(), args: Vec::new() })).collect() };
            let mut concrete = sig.clone();
            for (_, ty) in concrete.params.iter_mut() {
                substitute(ty, &params, types);
                resolve_impl_trait(ty);
            }
            if let Some(result) = concrete.result.as_mut() {
                substitute(result, &params, types);
                resolve_impl_trait(result);
            }
            (suffix, concrete, types.clone())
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
        RnxTy::Ref { inner, .. } | RnxTy::Ptr { inner, .. } => substitute_ty(inner, params, types),
        RnxTy::ImplTrait { target, .. } => substitute_ty(target, params, types),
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

fn substitute(ty: &mut RnxTy, params: &[String], types: &[String]) {
    if let RnxTy::Named { path, .. } = ty {
        if path.len() == 1 {
            if let Some(index) = params.iter().position(|p| p == &path[0]) {
                if let Some(replacement) = types.get(index) {
                    if let Some(scalar) = primitive_ty(replacement) {
                        *ty = scalar;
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
        RnxTy::Ref { inner, .. } | RnxTy::Ptr { inner, .. } => substitute(inner, params, types),
        RnxTy::ImplTrait { target, .. } => substitute(target, params, types),
        _ => {}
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
        RnxTy::ImplTrait { target, .. } => substitute_callback(target, callbacks),
        RnxTy::Callback { inputs, output, .. } => {
            for ty in inputs { substitute_callback(ty, callbacks); }
            if let Some(ty) = output { substitute_callback(ty, callbacks); }
        }
        _ => {}
    }
}

fn bounds_satisfied(item: &RustItem, rust_types: &[String], trait_impls: &BTreeSet<(String, String)>) -> bool {
    for (param, traits) in &item.impl_bounds {
        if item.callback_params.contains_key(param) {
            continue;
        }
        let Some(index) = item.type_params.iter().position(|p| p == param) else { continue };
        let Some(ty) = rust_types.get(index) else { continue };
        let name = ty.rsplit("::").next().unwrap_or(ty).trim().to_string();
        for trait_name in traits {
            if matches!(trait_name.as_str(), "Send" | "Sync") {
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
        }
    }
    true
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
        RnxTy::ImplTrait { target, .. } => contains_param_value(target, param),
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

fn generate_trait_impl(
    module: &str,
    def: &TraitDef,
    bindings: &[RnxTy],
    enums: &BTreeMap<String, EnumInfo>,
    structs: &BTreeMap<String, StructInfo>,
    opaques: &BTreeMap<String, OpaqueInfo>,
    trait_impls: &BTreeSet<(String, String)>,
) -> Result<(BridgeFn, OpaqueInfo), String> {
    if !def.supertraits.is_empty() {
        return Err(format!("trait `{}` has supertraits {}", def.name, def.supertraits.join(", ")));
    }
    if def.methods.is_empty() {
        return Err(format!("trait `{}` has no callable methods", def.name));
    }
    if bindings.len() != def.type_params.len() {
        return Err(format!("trait `{}` needs a concrete binding for type parameters {}", def.name, def.type_params.join(", ")));
    }
    if bindings.iter().any(|ty| matches!(ty, RnxTy::Unsupported(_))) {
        return Err(format!("trait `{}` has an unlowerable type binding", def.name));
    }
    let suffix = bindings.iter().map(type_suffix).collect::<Vec<_>>().join("");
    let symbol_suffix = if suffix.is_empty() { String::new() } else { format!("_{}", snake_ident(&suffix)) };
    let impl_rnx = format!("{}Impl{}", def.name, suffix);
    let rust_struct = format!("Rnx{}", impl_rnx);
    let base_trait_path = if def.path.first().map(String::as_str) == Some(module) {
        format!("crate::{}", def.path.join("::"))
    } else {
        format!("crate::{module}::{}", def.path.join("::"))
    };
    let rust_bindings = bindings.iter().map(binding_rust_ty).collect::<Option<Vec<_>>>()
        .ok_or_else(|| format!("trait `{}` has a type binding that does not name a Rust type", def.name))?;
    let trait_path = if rust_bindings.is_empty() {
        base_trait_path
    } else {
        format!("{}<{}>", base_trait_path, rust_bindings.join(", "))
    };
    let snake = snake_ident(&def.name);
    let new_symbol = format!("rnx_{}_{}_impl{}_create", module, snake, symbol_suffix);
    let destroy_symbol = format!("rnx_{}_{}_impl{}_destroy", module, snake, symbol_suffix);
    let ctor_alias = format!("rust{}Create", impl_rnx);
    let destroy_alias = format!("rust{}Destroy", impl_rnx);

    let mut struct_fields = Vec::new();
    let mut impl_methods = Vec::new();
    let mut field_inits = Vec::new();
    let mut rnx_params = Vec::new();
    let mut native_params = Vec::new();
    let mut ctor_args = Vec::new();
    let mut native_args = Vec::new();

    for method in &def.methods {
        let field = format!("__cb_{}", snake_ident(&method.name));
        if method.sig.params.first().map(|entry| entry.0.as_str()) != Some("self") {
            return Err(format!("trait `{}` method `{}` has no receiver", def.name, method.name));
        }
        let mut inputs = Vec::new();
        for (_, ty) in method.sig.params.iter().skip(1) {
            let mut ty = ty.clone();
            substitute_self(&mut ty, &rust_struct);
            substitute_ty(&mut ty, &def.type_params, bindings);
            let Some(mapped) = callback_type(&ty, enums, structs, opaques, trait_impls) else {
                return Err(format!("trait `{}` method `{}` has a payload that does not lower", def.name, method.name));
            };
            inputs.push(mapped);
        }
        let output = match method.sig.result.as_ref() {
            None => None,
            Some(ty) => {
                let mut ty = ty.clone();
                substitute_self(&mut ty, &rust_struct);
                substitute_ty(&mut ty, &def.type_params, bindings);
                let Some(mapped) = callback_type(&ty, enums, structs, opaques, trait_impls) else {
                    return Err(format!("trait `{}` method `{}` has a payload that does not lower", def.name, method.name));
                };
                Some(mapped)
            }
        };
        let Some(body_lines) = callback_body(&format!("self.{field}.ptr()"), &inputs, output.as_ref()) else {
            return Err(format!("trait `{}` method `{}` has a payload that does not lower", def.name, method.name));
        };
        let self_ref = match &method.sig.params[0].1 {
            RnxTy::Ref { mutable, .. } => if *mutable { "&mut self" } else { "&self" },
            RnxTy::Ptr { .. } => "&self",
            _ => "self",
        };
        let rust_params = inputs.iter().enumerate()
            .map(|(index, ty)| format!("__a{index}: {}", ty.rust))
            .collect::<Vec<_>>().join(", ");
        let result_ty = output.as_ref().map(|ty| ty.rust.as_str()).unwrap_or("()");
        let body = body_lines.iter().map(|line| format!("        {line}")).collect::<Vec<_>>().join("\n");
        impl_methods.push(format!(
            "    fn {}({}, {}) -> {} {{\n{}\n    }}",
            method.name, self_ref, rust_params, result_ty, body
        ));
        struct_fields.push(format!("    {field}: RnxPersistentCallback"));
        field_inits.push(format!("            {field}: RnxPersistentCallback::new({field}_ctx)"));
        let rnx_name = rnx_ident(&rnx_function_name(&method.name));
        rnx_params.push(format!("{rnx_name}: {}", callback_rnx_signature(&inputs, output.as_ref())));
        native_params.push(format!("{field}_ctx: Any"));
        ctor_args.push(rnx_name.clone());
        native_args.push(rnx_name);
    }
    let rust_native_params = native_params.iter()
        .map(|param| param.replace(": Any", ": i64"))
        .collect::<Vec<_>>().join(", ");
    let bridge_code = format!(
        "pub struct {rust_struct} {{\n{}\n}}\n\n\
         unsafe impl Send for {rust_struct} {{}}\nunsafe impl Sync for {rust_struct} {{}}\n\n\
         impl {} for {rust_struct} {{\n{}\n}}\n\n\
         #[no_mangle]\npub unsafe extern \"C\" fn {new_symbol}({}) -> i64 {{\n    \
             let value = {rust_struct} {{\n{}\n    }};\n    \
             Box::into_raw(Box::new(value)) as i64\n}}\n\n",
        struct_fields.join(",\n"),
        trait_path,
        impl_methods.join("\n\n"),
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
        variant_index: 0,
        generic_types: Vec::new(),
        type_params: Vec::new(),
    };
    Ok((constructor, opaque))
}

pub struct ModuleLowering {
    pub fns: Vec<BridgeFn>,
    pub unsupported: Vec<UnsupportedItem>,
    pub opaques: BTreeMap<String, OpaqueInfo>,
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
        variant_index: 0,
        generic_types: Vec::new(),
        type_params: Vec::new(),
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

fn resolve_trait_bindings(def: &TraitDef, args: Option<&Vec<RnxTy>>) -> Option<Vec<RnxTy>> {
    let mut out = Vec::with_capacity(def.type_params.len());
    for (index, _) in def.type_params.iter().enumerate() {
        if let Some(ty) = args.and_then(|values| values.get(index)) {
            if matches!(ty, RnxTy::Unsupported(_)) {
                return None;
            }
            out.push(ty.clone());
        } else if let Some(Some(default)) = def.type_param_defaults.get(index) {
            if matches!(default, RnxTy::Unsupported(_)) {
                return None;
            }
            out.push(default.clone());
        } else {
            return None;
        }
    }
    Some(out)
}

pub fn lower_module(module: &str, items: &[RustItem], traits: &[TraitDef], monomorphs: &[Vec<String>]) -> ModuleLowering {
    lower_module_with_promise(module, items, traits, monomorphs, false, false)
}

pub fn lower_module_with_promise(
    module: &str,
    items: &[RustItem],
    traits: &[TraitDef],
    monomorphs: &[Vec<String>],
    async_promise: bool,
    native_trace: bool,
) -> ModuleLowering {
    let mut out = Vec::new();
    let mut unsupported = Vec::new();
    let mut enums = collect_enums(module, items);
    let (mut structs, struct_unsupported) = collect_structs(module, items, monomorphs, &enums);
    augment_std_structs(module, items, &mut structs);
    unsupported.extend(struct_unsupported);
    let generic_params: BTreeSet<String> = items.iter()
        .flat_map(|item| item.type_params.iter().chain(item.fn_type_params.iter()).cloned())
        .collect();
    let trait_impls: BTreeSet<(String, String)> = items.iter().flat_map(|item| item.trait_impls.iter().cloned()).collect();
    let mut opaques = collect_opaques(module, items, &structs, &enums, &generic_params, monomorphs);
    let needed_std = referenced_std_opaques(items);
    for info in std_opaques(module).into_iter().filter(|info| needed_std.contains(&info.rnx_name)) {
        opaques.entry(info.rnx_name.clone()).or_insert(info);
    }
    let enums_snapshot = enums.clone();
    for info in enums.values_mut() {
        if !partial_enum(&info.rust_path) {
            continue;
        }
        let before = info.variants.len();
        info.variants.retain(|(_, fields)| {
            fields.iter().all(|ty| payload_layout(ty, &enums_snapshot, &structs, &opaques, &trait_impls, 0).is_some())
        });
        if info.variants.len() < before {
            info.partial = true;
        }
    }
    let mut trait_impl_names: BTreeMap<(String, String), String> = BTreeMap::new();
    let mut trait_reasons: BTreeMap<(String, String), String> = BTreeMap::new();
    let mut requested_traits: BTreeMap<String, BTreeMap<String, Vec<RnxTy>>> = BTreeMap::new();
    for item in items {
        let Some(sig) = item.typed_signature.as_ref() else { continue };
        for (param, trait_name) in &item.trait_bounds {
            let in_signature = sig.params.iter().any(|(_, ty)| contains_param_value(ty, param))
                || sig.result.as_ref().is_some_and(|ty| contains_param_value(ty, param));
            // A monomorph tuple of the same arity is not a binding for a
            // foreign-trait parameter. An unrelated rnx call can infer a
            // one-element tuple globally; treating that as a binding used to
            // skip the adapter and leave the parameter unbound.
            if !in_signature {
                continue;
            }
            let Some(def) = traits.iter().find(|def| def.name == *trait_name) else { continue };
            let Some(bindings) = resolve_trait_bindings(def, item.trait_bound_args.get(param)) else { continue };
            requested_traits.entry(trait_name.clone()).or_default().insert(binding_key(&bindings), bindings);
        }
    }
    for (trait_name, variants) in requested_traits {
        let Some(def) = traits.iter().find(|def| def.name == trait_name) else { continue };
        for (key, bindings) in variants {
            match generate_trait_impl(module, def, &bindings, &enums, &structs, &opaques, &trait_impls) {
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
    let mut prepared: Vec<RustItem> = Vec::new();
    for item in items {
        let mut item = item.clone();
        let mut blocked = false;
        for (param, trait_name) in &item.trait_bounds {
            let Some(def) = traits.iter().find(|def| def.name == *trait_name) else { continue };
            let Some(bindings) = resolve_trait_bindings(def, item.trait_bound_args.get(param)) else {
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
            } else if trait_reasons.contains_key(&(trait_name.clone(), key)) {
                blocked = true;
            }
        }
        if !blocked {
            prepared.push(item);
        }
    }
    for item in &mut prepared {
        let Some(owner) = item.owner.clone() else { continue };
        let Some(index) = item.type_params.iter().position(|param| *param == owner) else { continue };
        if item.impl_trait.is_none() {
            continue;
        }
        let Some(types) = monomorphs.iter().find(|types| types.len() == item.type_params.len()) else {
            unsupported.push(UnsupportedItem {
                module_path: module_segments(module, item),
                name: item.name.clone(),
                reason: format!("blanket impl of `{}` needs a monomorph for `{}`", owner, item.impl_trait.as_deref().unwrap_or("?")),
            });
            continue;
        };
        item.owner = Some(types[index].clone());
        item.type_params.remove(index);
    }
    let mut async_shim = false;
    for item in &prepared {
        if item.kind != RustItemKind::Function && item.kind != RustItemKind::Method {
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
        if item.impl_trait.is_some() && item.owner.as_deref().is_some_and(|owner| !opaques.contains_key(owner)) {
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
        for (suffix, mut concrete, rust_types) in instantiate(sig, item, monomorphs) {
            if !bounds_satisfied(item, &rust_types, &item.trait_impls) {
                unsupported.push(UnsupportedItem {
                    module_path: module_segments(module, item),
                    name: item.name.clone(),
                    reason: format!("impl bounds not satisfied by monomorph {}", rust_types.join(", ")),
                });
                continue;
            }
            let symbol = symbol_for(module, item, &suffix);
            let base = call_path(module, item);
            let split = item.type_params.len().min(rust_types.len());
            let impl_types = &rust_types[..split];
            let fn_types = &rust_types[split..];
            let render_generics = |types: &[String]| {
                if types.is_empty() { String::new() } else { format!("::<{}>", types.join(", ")) }
            };
            let call = if let Some(trait_path) = &item.impl_trait {
                let trait_path = if let Some(rest) = trait_path.strip_prefix("crate::") {
                    let first = rest.split("::").next().unwrap_or(rest);
                    if first == module { trait_path.clone() } else { format!("crate::{module}::{rest}") }
                } else if trait_path.contains("::") {
                    trait_path.clone()
                } else {
                    format!("crate::{module}::{trait_path}")
                };
                let mut owner_generics = vec!["'static".to_string(); item.generic_lifetimes];
                owner_generics.extend(impl_types.iter().cloned());
                let owner_generics = render_generics(&owner_generics);
                let method_generics = render_generics(fn_types);
                format!("<{base}{owner_generics} as {trait_path}>::{}{method_generics}", item.name)
            } else if item.owner.is_some() {
                let mut owner_generics = vec!["'static".to_string(); item.generic_lifetimes];
                owner_generics.extend(impl_types.iter().cloned());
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
            let owner_key = item.owner.as_ref().map(|owner| format!("{owner}{suffix}"));
            let owner = owner_key.as_ref().and_then(|key| opaques.get(key));
            let owner_rnx = owner.as_ref().map(|info| info.rnx_name.clone()).or_else(|| {
                owner_key.as_ref().and_then(|key| structs.get(key).map(|info| info.rnx_name.clone()))
            });
            if owner.is_none() && concrete.params.first().is_some_and(|(name, _)| name == "self") {
                let owner_name = item.owner.as_deref().unwrap_or("");
                let key = format!("{owner_name}{suffix}");
                let struct_owner = structs.get(&key);
                if let Some(info) = struct_owner {
                    let rnx_ty = RnxTy::Named { path: vec![info.rnx_name.clone()], args: Vec::new() };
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
                    consume_self = by_value;
                    slots.push(("this".to_string(), Slot::Int));
                    lifts.push(if by_value {
                        format!("std::ptr::read((this as usize) as *const {})", info.rust_path)
                    } else {
                        format!("&mut *((this as usize) as *mut {})", info.rust_path)
                    });
                    rnx_args.push("this.handle".to_string());
                    params = &params[1..];
                }
            }
            let method = owner.is_some();
            let retain_strings = concrete.result.as_ref().is_some_and(|ty| {
                match ty {
                    RnxTy::Named { path, args } => find_opaque(&opaques, path.last().map(String::as_str).unwrap_or(""), args).is_some(),
                    RnxTy::Result(ok, _) => matches!(ok.as_ref(), RnxTy::Named { path, args } if find_opaque(&opaques, path.last().map(String::as_str).unwrap_or(""), args).is_some()),
                    _ => false,
                }
            });
            let mut ok = true;
            let mut item_trampolines: Vec<String> = Vec::new();
            let mut callback_reason = None;
            let mut bridge_prelude: Vec<String> = Vec::new();
            let mut callback_slots: BTreeSet<String> = BTreeSet::new();
            for (name, ty) in params {
                let ident = if name == "self" { "this".to_string() } else { rnx_ident(name) };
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
                            let Some(body_lines) = callback_body(&format!("({ctx_slot} as *mut u8)"), &inputs, output.as_ref()) else {
                                ok = false;
                                callback_reason = Some(format!("callback payload in `{name}` does not lower"));
                                break;
                            };
                            bridge_prelude.push(format!("let __guard{index} = RnxCallbackGuard::enter({ctx_slot});"));
                            let binding = if kind == CallbackKind::FnMut {
                                format!("let mut {closure_name}")
                            } else {
                                format!("let {closure_name}")
                            };
                            bridge_prelude.push(format!(
                                "{binding} = move |{}| -> {} {{
{} }};",
                                params.join(", "),
                                output.as_ref().map(|ty| ty.rust.as_str()).unwrap_or("()"),
                                body_lines.iter().map(|line| format!("        {line}")).collect::<Vec<_>>().join("
")
                            ));
                            lifts.push(closure_name);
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
                ) {
                    ok = false;
                    break;
                }
            }
            let promise_async = async_promise && item.is_async;
            let mut promise_with_error = false;
            let promise_result_ty: Option<RnxTy> = if promise_async {
                match &concrete.result {
                    Some(RnxTy::Result(ok, err)) if payload_rnx_type(err).as_deref() == Some("String") => {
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
                        if matches!(layout.kind,
                            ResultKind::Tagged(_) | ResultKind::Option { .. } | ResultKind::Tuple(_)
                            | ResultKind::Opaque { .. } | ResultKind::BorrowedOpaque { .. } | ResultKind::BorrowedHandle { .. }
                            | ResultKind::String | ResultKind::Struct { .. } | ResultKind::BorrowedStruct { .. }
                            | ResultKind::Iterator { .. } | ResultKind::TupleVec(_))
                            || (matches!(layout.kind, ResultKind::Convert { .. }) && layout.rnx_type == "String")
                        {
                            needs_plain_fn = true;
                        }
                        if matches!(layout.kind, ResultKind::Tagged(_) | ResultKind::Option { .. }
                            | ResultKind::Tuple(_) | ResultKind::String
                            | ResultKind::Struct { .. } | ResultKind::BorrowedStruct { .. }
                            | ResultKind::Iterator { .. })
                            || (matches!(layout.kind, ResultKind::Convert { .. }) && layout.rnx_type == "String")
                        {
                            needs_byte_buffer = true;
                        }
                        Some(layout)
                    }
                    None => { ok = false; None }
                },
            };
            if method {
                if let Some(layout) = result.as_mut() {
                    if let ResultKind::Tuple(fields) = &layout.kind {
                        let name = tuple_result_name(&rnx_function_name(&item.name), &structs, &enums, &opaques);
                        let rendered: Vec<(String, String)> = fields.iter().enumerate().map(|(index, field)| {
                            let ty = specialized_class_name(&field.rnx_type, &opaques).unwrap_or_else(|| field.rnx_type.clone());
                            (format!("field{index}"), ty)
                        }).collect();
                        layout.rnx_type = name.clone();
                        tuple_result = Some(TupleResultInfo { name, fields: rendered });
                    }
                }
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
            let mut out_slots = false;
            let body = match &result {
                None => format!("    let _ = {};\n", tagged_call(&call, &lifts, item.is_async)),
                Some(layout) => match &layout.kind {
                    ResultKind::Scalar(_) => format!("    ({}) as {}\n", tagged_call(&call, &lifts, item.is_async), layout.rust_type),
                    ResultKind::Convert { to_bits } => {
                        let converted = to_bits.replace("{value}", "value");
                        let written = if layout.rnx_type == "String" {
                            payload_to_bits(&PayloadKind::String, &converted)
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
                    ResultKind::Tagged(info) => {
                        out_slots = true;
                        let mut arms: Vec<String> = info.variants.iter().enumerate().map(|(index, (variant, fields))| {
                            let binds: Vec<String> = (0..fields.len()).map(|p| format!("__v{p}")).collect();
                            let writes = field_writes(&named_payloads(fields), &binds, 0);
                            let pattern = if binds.is_empty() {
                                format!("{}::{}", info.rust_path, variant)
                            } else {
                                rust_variant(info, variant, &binds)
                            };
                            format!("{pattern} => {{ {} {index} }}",
                                if writes.is_empty() { String::new() } else { format!("{}; ", writes.join("; ")) })
                        }).collect();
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
                lifts.clear();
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
                rnx_function_name(&item.name)
            } else {
                format!("{}{}", rnx_function_name(&item.name), suffix)
            };
            let alias = match &owner_rnx {
                Some(class) if item.owner.is_some() => format!("rust{}{}", class, capitalize(&rnx_name)),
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
                            specialized_class_name(rnx_name, &opaques).unwrap_or_else(|| r.rnx_type.clone())
                        }
                        ResultKind::Iterator { class_name: Some(class), .. } => {
                            format!("Array<{}>", specialized_class_name(class, &opaques).unwrap_or_else(|| class.clone()))
                        }
                        _ => r.rnx_type.clone(),
                    };
                    format!(": {ty}")
                })
                .unwrap_or_else(|| ": Void".to_string());
            let visibility = if method { "fn" } else if buffer_types.is_empty() && !needs_plain_fn { "export fn" } else { "fn" };
            wrapper.push_str(&format!("{visibility} {rnx_name}({}){declared_ret} {{\n", rnx_params.join(", ")));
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
                let lines = tagged_wrapper_result(info, "out_slots", "result_tag", &opaques);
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
            } else {
                let zero = match result.as_ref().map(|r| &r.kind) {
                    Some(ResultKind::Scalar(Slot::Float)) => "0.0",
                    _ if result.as_ref().is_some_and(|r| r.rnx_type == "Bool") => "false",
                    _ => "0",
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
                    Some(ResultKind::Opaque { rnx_name, .. }) | Some(ResultKind::BorrowedOpaque { rnx_name, .. })
                    | Some(ResultKind::BorrowedHandle { rnx_name, .. }) => {
                        let ctor = if let Some(class) = specialized_class_name(rnx_name, &opaques) {
                            format!("{class}.wrap(result)")
                        } else {
                            match opaques.get(rnx_name.as_str()) {
                                Some(info) if info.facade_name != info.rnx_name => {
                                    format!("{}.wrap(result, {})", info.facade_name, info.variant_index)
                                }
                                Some(_) => format!("{rnx_name}.wrap(result)"),
                                None => format!("new {rnx_name}(result)"),
                            }
                        };
                        wrapper.push_str(&format!("    return {ctor}\n"));
                    }
                    _ => wrapper.push_str("    return result\n"),
                }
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
                    &slots,
                    &lifts,
                    &prelude,
                    &native_params,
                    &rnx_params,
                    &rnx_args,
                    &alias,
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
                if let Some(param_index) = type_param_index(&sig.params[index + self_offset].1, &all_type_params) {
                    facade_type_params.insert(rnx_ident(name), param_index);
                }
            }
            let facade_result_type_param = sig.result.as_ref().and_then(|ty| type_param_index(ty, &all_type_params));
            let facade_result_type = result
                .as_ref()
                .map(|layout| layout.native_type.clone())
                .unwrap_or_else(|| "Void".to_string());
            out.push(BridgeFn {
                symbol,
                rnx_name,
                module_path: module_segments(module, item),
                owner: if method { owner.map(|info| info.rnx_name.clone()) } else { None },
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
                native_args: rnx_args,
                prelude_lines: prelude,
                tuple_result,
                is_async_promise: promise_async,
            });
            async_shim |= item.is_async && !promise_async;
        }
    }
    for info in opaques.values() {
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
            native_alias: String::new(),
            native_args: Vec::new(),
            prelude_lines: Vec::new(),
            tuple_result: None,
            is_async_promise: false,
        });
    }
    for info in opaques.values_mut() {
        info.has_default_ctor = out.iter().any(|f| {
            f.owner.as_deref() == Some(info.rnx_name.as_str())
                && f.rnx_name == "create"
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
    ModuleLowering { fns: out, unsupported, opaques, async_shim }
}

fn tagged_call(call: &str, lifts: &[String], is_async: bool) -> String {
    let invocation = format!("{}({})", call, lifts.join(", "));
    if is_async {
        format!("rnx_block_on({invocation})")
    } else {
        invocation
    }
}

fn tagged_wrapper_result(info: &TaggedInfo, buffer: &str, tag: &str, opaques: &BTreeMap<String, OpaqueInfo>) -> Vec<String> {
    let nested = info.variants.iter().flat_map(|(_, fields)| fields)
        .any(|layout| payload_slot_count(&layout.kind) > 1);
    if !nested {
        let mut lines = Vec::new();
        let mut decodes: BTreeMap<String, String> = BTreeMap::new();
        for (p, layout) in info.variants.iter().flat_map(|(_, fields)| fields).enumerate() {
            let slot = format!("{buffer}.readInt64LE({})", p * 8);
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
        lines.push("return result".to_string());
        return lines;
    }
    let mut lines = Vec::new();
    for (index, (variant, fields)) in info.variants.iter().enumerate() {
        let mut decodes = Vec::new();
        let args = field_decodes(&named_payloads(fields), buffer, 0, &format!("__v{index}"), &mut decodes, opaques);
        let construct = if args.is_empty() {
            format!("{}.{}", info.rnx_name, variant)
        } else {
            format!("{}.{}({})", info.rnx_name, variant, args.join(", "))
        };
        let last = index + 1 == info.variants.len();
        if !last {
            lines.push(format!("if {tag} == {index} {{"));
        }
        for line in decodes {
            if last { lines.push(line); } else { lines.push(format!("    {line}")); }
        }
        lines.push(format!("{}return {construct}", if last { "" } else { "    " }));
        if !last {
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
    use crate::rustdep::docs::TraitMethodDef;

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
            rust_def_path: Vec::new(),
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
        let classes = class_declarations(&lowered.opaques, &lowered.fns);
        assert!(classes.contains("export class Counter {"), "{classes}");
        assert!(classes.contains("deinit { unsafe { rustCounterDestroy(this.handle) } }"), "{classes}");
        assert!(classes.contains("fn value(): Int {"), "{classes}");
        let ctor = lowered.fns.iter().find(|f| f.rnx_name == "createCounter").unwrap();
        assert!(ctor.wrapper_body.contains("return Counter.wrap(result)"), "{}", ctor.wrapper_body);
        let destroy = lowered.fns.iter().find(|f| f.symbol == "rnx_probe_Counter_destroy").unwrap();
        assert!(destroy.bridge_code.contains("Box::from_raw(handle as *mut crate::probe::Counter)"));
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
        let classes = class_declarations(&lowered.opaques, &lowered.fns);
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
        let classes = class_declarations(&lowered.opaques, &lowered.fns);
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
        let classes = class_declarations(&lowered.opaques, &lowered.fns);
        assert!(classes.contains("export class Counting<T> {"), "{classes}");
        assert!(classes.contains("export class CountingInt32 {"), "{classes}");
        assert!(classes.contains("export class CountingInt64 {"), "{classes}");
        assert!(classes.contains("#[RustSpecialization(Counting, Int32)]"), "{classes}");
        assert!(classes.contains("#[RustSpecialization(Counting, Int64)]"), "{classes}");
        assert!(facade_specialization_unsupported(&lowered.opaques).is_empty());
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
        let classes = class_declarations(&lowered.opaques, &lowered.fns);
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
        let classes = class_declarations(&lowered.opaques, &lowered.fns);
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
        assert!(f.wrapper_body.contains("if __v0_0_tag == 1 { __v0_0 = Result.Err(out_slots.readInt64LE(8)) }"), "{}", f.wrapper_body);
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
    fn struct_fields_with_unlowerable_types_are_reported() {
        let mut shape = item("Bad", Vec::new(), None);
        shape.kind = RustItemKind::Struct;
        shape.path = vec!["Bad".to_string()];
        shape.shape = Some(TypeShape::Struct {
            type_params: Vec::new(),
            fields: vec![("value".to_string(), RnxTy::Option(Box::new(RnxTy::I32)))],
            all_public: true,
        });
        let (_, unsupported) = collect_structs("probe", &[shape], &[], &BTreeMap::new());
        assert_eq!(unsupported.len(), 1, "{unsupported:?}");
        assert!(unsupported[0].reason.contains("field `value` has type Option<I32>"), "{unsupported:?}");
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
    fn unlowerable_enum_variant_makes_the_item_unsupported() {
        let mut shape = item("Choice", Vec::new(), None);
        shape.kind = RustItemKind::Enum;
        shape.path = vec!["Choice".to_string()];
        shape.shape = Some(TypeShape::Enum {
            type_params: Vec::new(),
            variants: vec![
                ("Good".to_string(), vec![RnxTy::I64]),
                ("Bad".to_string(), vec![RnxTy::Option(Box::new(RnxTy::I64))]),
            ],
            field_names: BTreeMap::new(),
        });
        let use_it = item("select", vec![("choice".into(), named("Choice"))], Some(RnxTy::I64));
        let items = vec![shape, use_it];
        let (fns, unsupported) = lower_items("probe", &items, &[]);
        assert!(fns.iter().all(|entry| entry.rnx_name != "select"), "{fns:?}");
        assert!(unsupported.iter().any(|entry| {
            entry.name == "select" && entry.reason.contains("Choice::Bad") && entry.reason.contains("cannot be lowered")
        }), "{unsupported:?}");
        let enums = collect_enums("probe", &items);
        let declarations = type_declarations(&BTreeMap::new(), &enums, &BTreeMap::new());
        assert!(!declarations.contains("pub enum Choice"), "{}", declarations);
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
        assert!(f.bridge_code.contains("*slots.add(0) = Box::into_raw(Box::new(__t0)) as i64"), "{}", f.bridge_code);
        assert!(f.wrapper_body.contains("return (Counter.wrap(out_slots.readInt64LE(0)), __t_1_buf.readString"), "{}", f.wrapper_body);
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
        };
        let opaques = BTreeMap::from([("Counter".to_string(), opaque_info)]);
        let input = callback_type(&owner, &enums, &structs, &opaques, &BTreeSet::new()).unwrap();
        assert_eq!(input.value, CallbackValue::Opaque);
        assert_eq!(input.rnx, "Int");
        let result = callback_type(&named("Point"), &enums, &structs, &opaques, &BTreeSet::new()).unwrap();
        assert_eq!(result.value, CallbackValue::Struct);
        let lines = callback_body("self.ctx.ptr()", &[input.clone(), result.clone()], None).unwrap();
        assert!(lines.iter().any(|line| line.contains("rnx_bytes_alloc")), "{lines:?}");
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
                },
                TraitMethodDef {
                    name: "on_tick".to_string(),
                    sig: FnSig {
                        params: vec![("self".to_string(), named("Self")), ("count".to_string(), RnxTy::I32)],
                        result: Some(RnxTy::I32),
                    },
                    doc: String::new(),
                    callback_params: BTreeMap::new(),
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
        caller.trait_bounds.insert("H".to_string(), "Handler".to_string());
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
    }

    #[test]
    fn unrelated_monomorph_does_not_hide_a_foreign_trait_adapter() {
        let def = TraitDef {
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
        caller.trait_bounds.insert("H".to_string(), "Handler".to_string());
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
            }],
            supertraits: Vec::new(),
            doc: String::new(),
        };
        let mut caller = item("use_it", vec![("h".to_string(), RnxTy::Ref { mutable: true, inner: Box::new(named("O")) })], None);
        caller.trait_bounds.insert("O".to_string(), "Odd".to_string());
        let lowered = lower_module("probe", &[caller], &[def], &[]);
        assert!(lowered.fns.is_empty(), "{:?}", lowered.fns);
        assert!(lowered.unsupported.iter().any(|entry| entry.reason.contains("method `bad` has a payload that does not lower")), "{:?}", lowered.unsupported);
    }

    #[test]
    fn foreign_trait_binds_type_parameter_from_call_site() {
        let def = TraitDef {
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
                },
                TraitMethodDef {
                    name: "on_tick".to_string(),
                    sig: FnSig {
                        params: vec![("self".to_string(), named("Self")), ("count".to_string(), RnxTy::I32)],
                        result: Some(RnxTy::I32),
                    },
                    doc: String::new(),
                    callback_params: BTreeMap::new(),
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
        caller.trait_bounds.insert("H".to_string(), "Handler".to_string());
        caller.trait_bound_args.insert("H".to_string(), vec![RnxTy::I32]);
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
    fn generic_enum_payload_substitutes_the_type_argument() {
        let token = OpaqueInfo {
            rnx_name: "Token".to_string(), rust_path: "crate::probe::Token".to_string(),
            module_path: vec!["probe".to_string()], destroy_symbol: "rnx_probe_token_destroy".to_string(),
            destroy_alias: "rustTokenDestroy".to_string(), doc: String::new(), has_default_ctor: false,
            facade_name: "Token".to_string(), variant_index: 0, generic_types: Vec::new(), type_params: Vec::new(),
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
}
