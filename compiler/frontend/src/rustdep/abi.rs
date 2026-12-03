use crate::rustdep::docs::{CallbackKind, FnSig, RnxTy, RustItem, RustItemKind, TraitDef, TypeShape, docs_to_rnx, rnx_function_name, rnx_ident, rnx_type_name, specialization_type_name};
use std::collections::{BTreeMap, BTreeSet};

const MAX_PAYLOAD_DEPTH: usize = 8;

thread_local! {
    static MEDIA_MODULES: std::cell::RefCell<BTreeSet<String>> = std::cell::RefCell::new(BTreeSet::new());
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

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StructFieldKind {
    Scalar { rust_ty: String },
    BitFlags { rust_path: String, bits_rust: String },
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

fn clean_path(path: &[String]) -> impl Iterator<Item = String> + '_ {
    path.iter()
        .filter(|part| !matches!(part.as_str(), "crate" | "self" | "super"))
        .cloned()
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
    let RnxTy::Named { path, args } = ty else { return None };
    if !args.is_empty() {
        return None;
    }
    let base = path.last().map(String::as_str)?;
    let info = structs.get(base)?;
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
    opaques.get(&key).or_else(|| {
        if args.is_empty() { None } else {
            opaques.get(name).filter(|info| info.generic_types.len() == args.len())
        }
    })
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
        RnxTy::ImplTrait { trait_name, target } => format!("Impl{trait_name}{}", type_suffix(target)),
    }
}

fn rust_ty_text(ty: &RnxTy) -> Option<String> {
    match ty {
        RnxTy::I8 => Some("i8".into()), RnxTy::I16 => Some("i16".into()), RnxTy::I32 => Some("i32".into()),
        RnxTy::I64 => Some("i64".into()), RnxTy::Isize => Some("isize".into()), RnxTy::U8 => Some("u8".into()),
        RnxTy::U16 => Some("u16".into()), RnxTy::U32 => Some("u32".into()), RnxTy::U64 => Some("u64".into()),
        RnxTy::Usize => Some("usize".into()), RnxTy::Bool => Some("bool".into()), RnxTy::Char => Some("char".into()),
        RnxTy::F32 => Some("f32".into()), RnxTy::F64 => Some("f64".into()), RnxTy::Str => Some("str".into()),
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
        RnxTy::Ptr { inner, .. } => rust_ty_text(inner).map(|name| format!("*{name}")),
        _ => None,
    }
}

fn concrete_bound_arg(ty: &RnxTy) -> Option<String> {
    match ty {
        RnxTy::Named { path, args } if args.is_empty() => path.last().cloned(),
        RnxTy::Str => Some("String".into()),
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

fn payload_rnx_type(ty: &RnxTy, structs: Option<&BTreeMap<String, StructInfo>>) -> Option<String> {
    if let Some(structs) = structs {
        if let Some(conv) = bitflags_conversion(ty, structs) {
            return Some(conv.rnx_type);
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
        RnxTy::Vec(inner) | RnxTy::Slice(inner) => numeric_view(inner).map(|(_, view)| view.to_string()),
        RnxTy::Option(inner) => payload_rnx_type(inner, structs).map(|name| format!("{name}?")),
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

fn optional_inner_field(
    inner: &RnxTy,
    module: &str,
    type_params: &[String],
    shapes: &BTreeMap<String, (Vec<String>, Vec<(String, RnxTy)>)>,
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
        module, type_params, FieldArgs::Names(&[]), shapes, structs, &BTreeMap::new(), bitflags, enums, opaque_shapes, external_opaques, prefix, depth + 1,
    );
    if reason.is_some() {
        return None;
    }
    let field = fields.into_iter().next()?;
    if matches!(field.kind,
        StructFieldKind::String | StructFieldKind::View { .. }
        | StructFieldKind::TupleView { .. } | StructFieldKind::Optional { .. })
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

fn lower_struct_fields(
    fields: &[(String, RnxTy)],
    module: &str,
    type_params: &[String],
    args: FieldArgs<'_>,
    shapes: &BTreeMap<String, (Vec<String>, Vec<(String, RnxTy)>)>,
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
        } else if let RnxTy::Option(inner) = &ty {
            let Some(inner_field) = optional_inner_field(
                inner, module, type_params, shapes, structs, &BTreeMap::new(), bitflags, enums, opaque_shapes, external_opaques, prefix, depth,
            ) else {
                return (Vec::new(), Some(format!("field `{name}` has type {}", ty.ty_text())));
            };
            let inner_rnx = if matches!(inner_field.kind, StructFieldKind::BitFlags { .. }) {
                "Int".to_string()
            } else {
                payload_rnx_type(inner, None).unwrap_or_else(|| inner_field.rnx_type.clone())
            };
            mapped.push(StructField {
                name: name.clone(), rnx_type: format!("Option<{inner_rnx}>"), slot: Slot::Int,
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
        } else if let Some(plan) = enum_slice_plan(&ty, enums) {
            mapped.push(StructField {
                name: name.clone(), rnx_type: plan.view.clone(), slot: Slot::Int,
                kind: StructFieldKind::EnumSlice { plan, owned: matches!(ty, RnxTy::Vec(_)) },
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
        } else if let RnxTy::Ref { inner, .. } = &ty {
            if matches!(inner.as_ref(), RnxTy::Str) {
                mapped.push(StructField {
                    name: name.clone(), rnx_type: "String".to_string(), slot: Slot::Int,
                    kind: StructFieldKind::BorrowedString,
                });
                continue;
            }
            if let RnxTy::Slice(tuple) = inner.as_ref() {
                if let RnxTy::Tuple(items) = tuple.as_ref() {
                    if items.len() == 2 && is_borrowed_str(&items[0]) {
                        if let Some((rust_ty, _, rnx_ty)) = rust_scalar(&items[1]) {
                            let value_rnx = payload_rnx_type(&items[1], None).unwrap_or_else(|| rnx_ty.to_string());
                            mapped.push(StructField {
                                name: name.clone(),
                                rnx_type: format!("Array<(String, {value_rnx})>"),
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
            let mut borrowed = None;
            if let RnxTy::Named { path, args } = inner.as_ref() {
                let last = path.last().map(String::as_str).unwrap_or("");
                if opaque_shapes.contains(last) || external_opaques.contains(last) && !type_params.contains(&last.to_string()) {
                    borrowed = Some(StructField {
                        name: name.clone(), rnx_type: safe_rnx_name(&rnx_type_name(last)), slot: Slot::Int,
                        kind: StructFieldKind::BorrowedOpaque { rust_path: if prefix.first().map(String::as_str) == Some(crate::rustdep::docs::EXTERNAL_PREFIX) && external_opaques.contains(last) {
                            format!("crate::{}::{}", module, last)
                        } else {
                            structs.get(&type_key(last, args)).map(|info| info.rust_path.clone()).unwrap_or_else(|| named_rust_path(path, args, prefix))
                        } },
                    });
                }
            }
            match borrowed {
                Some(field) => mapped.push(field),
                None => return (Vec::new(), Some(format!("field `{name}` has type {}", ty.ty_text()))),
            }
        } else if let RnxTy::Named { path, args: named_args } = &ty {
            let last = path.last().map(String::as_str).unwrap_or("");
            if let Some(info) = bitflags.get(last) {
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
            if opaque_shapes.contains(last) || external_opaques.contains(last) && !type_params.contains(&last.to_string()) {
                mapped.push(StructField {
                    name: name.clone(), rnx_type: safe_rnx_name(&rnx_type_name(last)), slot: Slot::Int,
                    kind: StructFieldKind::Opaque { rust_path: if prefix.first().map(String::as_str) == Some(crate::rustdep::docs::EXTERNAL_PREFIX) && external_opaques.contains(last) {
                        format!("crate::{}::{}", module, last)
                    } else {
                        structs.get(&type_key(last, named_args)).map(|info| info.rust_path.clone()).unwrap_or_else(|| named_rust_path(path, named_args, prefix))
                    } },
                });
            } else if let Some(info) = tagged_info(&ty, enums, &BTreeMap::new(), &BTreeMap::new(), &BTreeSet::new(), 0) {
                mapped.push(StructField {
                    name: name.clone(), rnx_type: info.rnx_name.clone(), slot: Slot::Int,
                    kind: StructFieldKind::Tagged { info },
                });
            } else if depth < 4 {
                if let Some((nested_params, nested_fields)) = shapes.get(last) {
                    if named_args.is_empty() || nested_params.is_empty() {
                        let (nested_args, suffix) = match args {
                            FieldArgs::Names(names) => (
                                FieldArgs::Names(&[]),
                                owner_arg_suffix(names),
                            ),
                            FieldArgs::Types(_) => (
                                FieldArgs::Types(named_args),
                                named_args.iter().map(type_suffix).collect::<Vec<_>>().join(""),
                            ),
                        };
                        let (inner, reason) = lower_struct_fields(nested_fields, module, nested_params, nested_args, shapes, structs, &BTreeMap::new(), bitflags, enums, opaque_shapes, external_opaques, prefix, depth + 1);
                        if let Some(reason) = reason { return (Vec::new(), Some(reason)); }
                        let nested_name = format!("{}{}", rnx_type_name(last), suffix);
                        mapped.push(StructField {
                            name: name.clone(), rnx_type: safe_rnx_name(&nested_name), slot: Slot::Int,
                            kind: StructFieldKind::Struct { rust_path: named_rust_path(path, named_args, prefix), fields: inner },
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
        StructFieldKind::Struct { fields, .. } => fields.iter().any(|field| has_string_pair_slice(&field.kind)),
        StructFieldKind::Optional { inner } => has_string_pair_slice(inner),
        _ => false,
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
    let mut field_path = if path.len() == 1 && !base.is_empty() {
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
        let source = format!("{value}.{}", field.name);
        let lift = match &field.kind {
            StructFieldKind::Scalar { rust_ty } => {
                slots.push((slot_name.clone(), field.slot));
                rnx_args.push(source);
                scalar_expr(&slot_name, rust_ty)
            }
            StructFieldKind::BitFlags { rust_path, bits_rust } => {
                slots.push((slot_name.clone(), field.slot));
                rnx_args.push(source);
                format!("{rust_path}::from_bits_truncate(({}) as _)", scalar_expr(&slot_name, bits_rust))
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
                    format!("{source}[{idx}].1.toBits()")
                } else if value_rust == "bool" {
                    format!("if {source}[{idx}].1 {{ 1 }} else {{ 0 }}")
                } else {
                    format!("{source}[{idx}].1")
                };
                prelude.push(format!("let {len}: Int = {source}.length()"));
                prelude.push(format!("let {bufs}: Array<ByteBuffer> = []"));
                prelude.push(format!("let {buf} = ByteBuffer.allocate({len} * 16)"));
                prelude.push(format!("let {idx}: Int = 0"));
                prelude.push(format!(
                    "while {idx} < {len} {{ let {slot_name}_s = ByteBuffer.fromString({source}[{idx}].0); {bufs}.push({slot_name}_s); {buf}.writeInt64LE({idx} * 16, {slot_name}_s.handle); {buf}.writeInt64LE({idx} * 16 + 8, {value_bits}); {idx} = {idx} + 1; }}"
                ));
                slots.push((buf.clone(), Slot::Int));
                rnx_args.push(buf.clone());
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
                if !lower_tagged_param(tagged, &slot_name, &source, slots, &mut scratch, &mut scratch_params, rnx_args, prelude, needs_plain_fn, needs_byte_buffer, &field.rnx_type) {
                    return None;
                }
                scratch.pop().unwrap_or_default()
            }
            StructFieldKind::Optional { inner } => {
                let inner_rnx = field.rnx_type
                    .strip_prefix("Option<")
                    .and_then(|rest| rest.strip_suffix('>'))
                    .unwrap_or(&field.rnx_type)
                    .to_string();
                let payload = struct_field_payload(&StructField {
                    name: field.name.clone(), rnx_type: inner_rnx.clone(), slot: field.slot,
                    kind: (**inner).clone(),
                });
                if payload_slot_count(&payload) > 1 {
                    if has_string_pair_slice(inner.as_ref()) {
                        return None;
                    }
                    let tagged = TaggedInfo {
                        rnx_name: "Option".to_string(),
                        rust_path: "std::option::Option".to_string(),
                        variants: vec![
                            ("None".to_string(), Vec::new()),
                            ("Some".to_string(), vec![PayloadLayout { kind: payload, rnx_type: inner_rnx }]),
                        ],
                        field_names: BTreeMap::new(),
                        partial: false,
                    };
                    let mut scratch = Vec::new();
                    let mut scratch_params = Vec::new();
                    if !lower_tagged_param(
                        &tagged, &slot_name, &source, slots, &mut scratch, &mut scratch_params,
                        rnx_args, prelude, needs_plain_fn, needs_byte_buffer, &field.rnx_type,
                    ) {
                        return None;
                    }
                    scratch.pop().unwrap_or_default()
                } else {
                    let tag = format!("{slot_name}_tag");
                    let bits = format!("{slot_name}_bits");
                    let string_inner = matches!(payload, PayloadKind::String);
                    for line in rnx_optional_slot_exprs(&source, &payload, &tag, &bits) {
                        prelude.push(line);
                    }
                    if string_inner {
                        buffer_types.insert("ByteBuffer".to_string());
                        *needs_byte_buffer = true;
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
        };
        field_exprs.push((field.name.clone(), lift));
    }
    let literal = if let Some(conv) = convert {
        let mut expr = conv.to_rust.clone().replace("{param}", "field");
        for (field_name, value) in &field_exprs {
            expr = expr.replace(&format!("{{{field_name}}}"), value);
        }
        expr
    } else {
        let pairs = field_exprs.iter().map(|(name, value)| format!("{name}: {value}")).collect::<Vec<_>>().join(", ");
        format!("{rust_path}{generics} {{ {pairs} }}")
    };
    Some(literal)
}

fn item_pub_paths(module: &str, item: &RustItem) -> (Vec<String>, String) {
    let external_crate = crate::rustdep::docs::item_external_crate(item);
    let mut path_parts: Vec<String> = if let Some(crate_name) = external_crate {
        let mut parts = vec![crate_name.to_string()];
        parts.extend(item.rust_def_path.iter().skip(2).cloned());
        parts
    } else {
        std::iter::once(module.to_string()).chain(clean_path(&item.path)).collect()
    };
    if path_parts.last().is_some_and(|last| last == &item.name) {
        path_parts.pop();
    }
    path_parts.push(item.name.clone());
    let rust_path = if let Some(crate_name) = external_crate {
        let mut parts = vec![crate_name.to_string()];
        parts.extend(item.rust_def_path.iter().skip(2).cloned());
        if parts.last().map(String::as_str) != Some(item.name.as_str()) {
            parts.push(item.name.clone());
        }
        parts.join("::")
    } else if item.rust_def_path.first().map(String::as_str) == Some("std") {
        item.rust_def_path.join("::")
    } else {
        format!("crate::{}", path_parts.join("::"))
    };
    (path_parts, rust_path)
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
    let external_opaques: BTreeSet<String> = external_opaque_names(items).into_iter()
        .filter(|name| !enums.contains_key(name) && !shapes.contains_key(name))
        .collect();
    let stem = module.replace("::", "_");
    let bitflags: BTreeMap<String, BitFlagsInfo> = items.iter().filter_map(|item| {
        let TypeShape::BitFlags { bits, flags, .. } = item.shape.as_ref()? else { return None };
        let (_, base_rust_path) = item_pub_paths(module, item);
        let rust_path = if base_rust_path.ends_with(&format!("::{}", item.name)) || base_rust_path == item.name {
            base_rust_path
        } else {
            format!("{base_rust_path}::{}", item.name)
        };
        let accessors = flags.iter().map(|rust_name| BitFlagsAccessor {
            name: rnx_ident(rust_name),
            rust_name: rust_name.clone(),
            symbol: format!("rnx_{stem}_{}_{rust_name}", item.name),
            alias: format!("rust{}{}{}", rnx_type_name(&stem), rnx_type_name(&item.name), rnx_type_name(rust_name)),
        }).collect();
        Some((item.name.clone(), BitFlagsInfo {
            rust_path,
            bits: bits.clone(),
            accessors,
        }))
    }).collect();
    for (name, info) in &bitflags {
        let Some(item) = items.iter().find(|item| item.name == *name) else { continue };
        let (path_parts, _) = item_pub_paths(module, item);
        out.insert(name.clone(), StructInfo {
            rnx_name: safe_rnx_name(name),
            rust_path: info.rust_path.clone(),
            module_path: path_parts,
            fields: Vec::new(),
            convert: None,
            bitflags: Some(info.clone()),
            doc: item.doc.clone(),
        });
    }
    for item in items {
        if item.rust_def_path.iter().any(|part| part == "platform_impl") {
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
        let external_crate = crate::rustdep::docs::item_external_crate(item);
        let (path_parts, rust_path) = item_pub_paths(module, item);
        let mut any = false;
        for args in variants {
            let arg_names: Vec<String> = args.iter().map(|arg| rust_ty_text(arg).unwrap_or_else(|| arg.ty_text())).collect();
            if arg_names.iter().any(|name| name.len() == 1 && name.chars().all(|c| c.is_ascii_uppercase())) {
                continue;
            }
            let mut prefix: Vec<String> = if let Some(crate_name) = external_crate {
                let mut parts = vec![crate::rustdep::docs::EXTERNAL_PREFIX.to_string(), crate_name.to_string()];
                parts.extend(item.rust_def_path.iter().skip(2).cloned());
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
            let (mapped, field_reason) = lower_struct_fields(fields, module, type_params, field_args, &shapes, &out, &BTreeMap::new(), &bitflags, enums, &opaque_shapes, &external_opaques, &prefix, 0);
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
            let duplicate = out.contains_key(&name);
            let qualifier: String = path_parts
                .iter()
                .rev()
                .skip(1)
                .take(2)
                .rev()
                .map(|part| rnx_type_name(part))
                .collect();
            let rnx_name = if duplicate {
                format!("{}{qualifier}", safe_rnx_name(&name))
            } else {
                safe_rnx_name(&name)
            };
            let info = StructInfo {
                rnx_name,
                rust_path: rust_path.clone(),
                module_path: path_parts.clone(),
                fields: mapped,
                convert: None,
                bitflags: None,
                doc: item.doc.clone(),
            };
            if !duplicate {
                out.insert(name.clone(), info.clone());
            }
            let joined = path_parts.join("::");
            out.insert(info.rust_path.clone(), info.clone());
            if joined.contains("::") {
                out.insert(joined.clone(), info.clone());
                out.insert(format!("crate::{joined}"), info);
            }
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
            bitflags: None,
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
        if item.rust_def_path.iter().any(|part| part == "platform_impl") {
            continue;
        }
        let Some(TypeShape::Enum { type_params, variants, field_names }) = &item.shape else { continue };
        let external_crate = crate::rustdep::docs::item_external_crate(item);
        let mut path_parts: Vec<String> = if let Some(crate_name) = external_crate {
            let mut parts = vec![crate_name.to_string()];
            parts.extend(item.rust_def_path.iter().skip(2).cloned());
            parts
        } else {
            std::iter::once(module.to_string()).chain(clean_path(&item.path)).collect()
        };
        if path_parts.last().is_some_and(|last| last == &item.name) { path_parts.pop(); }
        path_parts.push(item.name.clone());
        let rust_path = if let Some(crate_name) = external_crate {
            let mut parts = vec![crate_name.to_string()];
            parts.extend(item.rust_def_path.iter().skip(2).cloned());
            parts.join("::")
        } else {
            format!("crate::{}", path_parts.join("::"))
        };
        let unlowerable = variants
            .iter()
            .any(|(_, fields)| fields.iter().any(|ty| payload_rnx_type(ty, None).is_none()));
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
        let duplicate = out.contains_key(&item.name) && !synthetic;
        let qualifier: String = path_parts
            .iter()
            .rev()
            .skip(1)
            .take(2)
            .rev()
            .map(|part| rnx_type_name(part))
            .collect();
        let qualified_name = if duplicate { format!("{rnx_name}{qualifier}") } else { rnx_name };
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
        if synthetic || !duplicate {
            out.insert(item.name.clone(), info.clone());
        }
        if !synthetic {
            let joined = path_parts.join("::");
            out.insert(info.rust_path.clone(), info.clone());
            if joined.contains("::") {
                out.insert(joined.clone(), info.clone());
                out.insert(format!("crate::{joined}"), info);
            }
        }
    }
    out
}

fn enum_for<'a>(ty: &RnxTy, enums: &'a BTreeMap<String, EnumInfo>) -> Option<&'a EnumInfo> {
    if let RnxTy::Named { path, args } = ty {
        if args.is_empty() {
            if let Some(text) = rust_ty_text(ty) {
                if let Some(info) = enums.get(&text) {
                    return Some(info);
                }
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
    let mut out = BTreeMap::new();
    let mut unsupported = Vec::new();
    let canonical_by_name: BTreeMap<String, Vec<String>> = items.iter()
        .filter(|item| item.owner.is_none() && !item.rust_def_path.is_empty())
        .filter(|item| crate::rustdep::docs::item_external_crate(item).is_none())
        .map(|item| (item.name.clone(), item.rust_def_path.clone()))
        .collect();
    let type_alias_names: BTreeSet<String> = items.iter()
        .filter(|item| item.kind == RustItemKind::TypeAlias)
        .map(|item| item.name.clone())
        .collect();
    for (name, rust_path) in externals {
        let rnx_name = safe_rnx_name(&rnx_type_name(name));
        let stem = module.replace("::", "_");
        out.insert(name.clone(), OpaqueInfo {
            rnx_name: rnx_name.clone(),
            rust_path: rust_path.clone(),
            module_path: vec![module.to_string()],
            destroy_symbol: format!("rnx_{stem}_{name}_destroy"),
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
    for item in items {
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
    let external_type_names: BTreeSet<String> = items.iter()
        .filter(|item| crate::rustdep::docs::item_external_crate(item).is_some())
        .map(|item| item.name.clone())
        .collect();
    let is_media = MEDIA_MODULES.with(|modules| modules.borrow().contains(module));
    let state_model = if is_media {
        crate::rustdep::media_state::MediaStateModel::from_items(items)
    } else {
        crate::rustdep::media_state::MediaStateModel::default()
    };
    for (name, path, doc) in names {
        if state_model.get(&name) == Some(crate::rustdep::media_state::MediaBinding::QueueState) {
            unsupported.push(UnsupportedItem {
                module_path: vec![module.to_string()],
                name: name.clone(),
                reason: "stateful Rust type needs an explicit handle model".to_string(),
            });
            continue;
        }
        if external_type_names.contains(&name) {
            continue;
        }
        let path = alias_paths.get(&name).cloned().or_else(|| defined_paths.get(&name).cloned()).unwrap_or(path);
        let external = !defined.contains(&name);
        let shape_def_path = items.iter()
            .find(|item| item.name == name && item.shape.is_some()
                && crate::rustdep::docs::item_external_crate(item).is_none()
                && !item.rust_def_path.iter().any(|part| part == "platform_impl"))
            .or_else(|| items.iter().find(|item| item.name == name && item.shape.is_some()))
            .map(|item| item.rust_def_path.clone())
            .unwrap_or_default();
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
        if external && path.len() > 2 && !bitflags_iter && !public_std_path {
            continue;
        }
        if external && !public_std_path && !bitflags_iter && path.len() < 2 && !entry_names.contains(&name) {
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
        if name == "String" || name == "Result" || name == "Option" || name == "Self"
            || trait_bound_names.contains(&name)
            || primitive_ty(&name).is_some()
            || structs.contains_key(&name) || enums.contains_key(&name)
            || (!public_std_path && path.first().is_some_and(|first| matches!(first.as_str(), "core" | "std" | "alloc" | "crate")))
            || (public_std_path && std_predefined_name(&name))
        {
            continue;
        }
        let (type_count, lifetimes, def_doc, def_path, def_params) = generic_defs
            .get(&name)
            .cloned()
            .unwrap_or((0, 0, String::new(), Vec::new(), Vec::new()));
        let path = if def_path.is_empty() { path } else { def_path };
        let public_std = path.first().is_some_and(|first| matches!(first.as_str(), "std" | "core" | "alloc" | "crate"));
        let mut local_canonical = false;
        let path = if path.len() <= 2 && !public_std {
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
            } else if type_alias_names.contains(&name) {
                Some(format!("type alias `{name}` has no boxable opaque value"))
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
                generics.iter().map(|ty| {
                    let short = ty.rsplit("::").next().unwrap_or(ty);
                    facade_type_suffix(short).unwrap_or_else(|| rnx_type_name(short))
                }).collect::<String>()
            } else {
                suffix.clone()
            };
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
            let qualified_generics: Vec<String> = if bitflags_iter {
                generics.iter().map(|arg| {
                    let short = arg.rsplit("::").next().unwrap_or(arg);
                    defined_rust_paths.get(short).cloned()
                        .or_else(|| structs.get(short).map(|info| info.rust_path.clone()))
                        .or_else(|| enums.get(short).map(|info| info.rust_path.clone()))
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
            let mut clean_parts: Vec<String> = if local_reexport {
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
            if clean_parts.last().is_some_and(|last| last == &name) {
                clean_parts.pop();
            }
            clean_parts.push(name.clone());
            let stem = clean_parts.join("_");
            let mut rust_parts = clean_parts.clone();
            if let Some(last) = rust_parts.last_mut() {
                *last = format!("{name}{generic_text}");
            }
            let base_rnx_name = safe_rnx_name(&format!("{}{}", rnx_type_name(&name), class_suffix));
            let duplicate = out.values().any(|info| info.rnx_name == base_rnx_name);
            let qualifier: String = clean_parts
                .iter()
                .rev()
                .skip(1)
                .take(2)
                .rev()
                .map(|part| rnx_type_name(part))
                .collect();
            let rnx_name = if duplicate { format!("{base_rnx_name}{qualifier}") } else { base_rnx_name };
            out.insert(key, OpaqueInfo {
                rnx_name,
                rust_path: if local_reexport {
                    format!("crate::{}", rust_parts.join("::"))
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
                destroy_alias: format!("rust{}{class_suffix}Destroy", rnx_type_name(&name)),
                doc: doc.clone(),
                has_default_ctor: false,
                facade_name: facade_name.clone(),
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
            let stem = parts.join("_");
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
    (out, unsupported)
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

pub fn type_declarations(
    structs: &BTreeMap<String, StructInfo>,
    enums: &BTreeMap<String, EnumInfo>,
    opaques: &BTreeMap<String, OpaqueInfo>,
) -> String {
    let builtins = ["Int", "Float", "Bool", "String", "Result", "Option", "UInt8View", "UInt16View", "UInt32View", "UInt64View", "Float32View", "Float64View"];
    let known: BTreeSet<String> = structs.values().map(|i| i.rnx_name.clone())
        .chain(enums.values().map(|i| i.rnx_name.clone()))
        .chain(opaques.values().map(|i| i.rnx_name.clone()))
        .chain(builtins.iter().map(|s| s.to_string()))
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
            out.push_str(&format!("    let {}: {}\n", field.name, field.rnx_type));
        }
        out.push_str("}\n\n");
    }
    let mut emitted_enums = BTreeSet::new();
    for info in enums.values() {
        if !emitted_enums.insert(info.rnx_name.clone()) {
            continue;
        }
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
                    names.push(payload_rnx_type(field, Some(structs)).unwrap_or_else(|| "Int".to_string()));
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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConstructorParamKind {
    Scalar,
    MutBytes,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConstructorParam {
    pub name: String,
    pub rust_type: String,
    pub rnx_type: String,
    pub slot: Slot,
    pub kind: ConstructorParamKind,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConstructorResult {
    Value,
    Optional,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConstructorSignature {
    pub params: Vec<ConstructorParam>,
    pub result: ConstructorResult,
}

pub fn parse_constructor_signature(text: &str) -> Result<ConstructorSignature, String> {
    let signature = text.trim();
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
        _ => return Err(format!("constructor must return `Self` or `Option<Self>`, got `{result}`")),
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
        let (rust_type, rnx_type, slot, kind) = match ty {
            "f64" => ("f64", "Float", Slot::Float, ConstructorParamKind::Scalar),
            "i64" => ("i64", "Int", Slot::Int, ConstructorParamKind::Scalar),
            "u8" => ("u8", "Int", Slot::Int, ConstructorParamKind::Scalar),
            "u16" => ("u16", "Int", Slot::Int, ConstructorParamKind::Scalar),
            "usize" => ("usize", "Int", Slot::Int, ConstructorParamKind::Scalar),
            "bool" => ("bool", "Bool", Slot::Int, ConstructorParamKind::Scalar),
            "&mut [u8]" => ("&mut [u8]", "UInt8View", Slot::Int, ConstructorParamKind::MutBytes),
            "&[u8]" => {
                return Err("immutable byte slices are not supported in constructors; use `&mut [u8]`".to_string());
            }
            _ => {
                return Err(format!(
                    "unsupported parameter type `{ty}` (expected f64, i64, usize, or bool, plus u8, u16 and &mut [u8] for constructors)"
                ));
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
        });
    }
    Ok(ConstructorSignature { params, result })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MethodParamKind {
    Scalar,
    Opaque,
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
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MethodResult {
    Void,
    Opaque { type_name: String },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MethodSignature {
    pub receiver: MethodReceiver,
    pub params: Vec<MethodParam>,
    pub result: MethodResult,
}

fn is_simple_rust_type(name: &str) -> bool {
    let Some(first) = name.as_bytes().first() else { return false };
    (first.is_ascii_alphabetic() || *first == b'_')
        && name.bytes().all(|byte| byte.is_ascii_alphanumeric() || byte == b'_')
}

pub fn parse_method_signature(text: &str) -> Result<MethodSignature, String> {
    let signature = text.trim();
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
        } else if matches!(name, "f64" | "i64" | "u8" | "u16" | "u32" | "usize" | "bool" | "char" | "str") {
            return Err(format!(
                "unsupported result type `{name}` (expected `Void`, `Self`, or a declared opaque type name)"
            ));
        } else if !is_simple_rust_type(name) {
            return Err(format!(
                "unsupported result type `{name}` (expected `Void`, `Self`, or a declared opaque type name)"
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
            if entry == "self" || entry.starts_with("self:") {
                return Err("receiver must be `&self` or `&mut self`; by-value receivers are not supported".to_string());
            }
        }
        if entry == "&self" || entry == "&mut self" || entry == "self" {
            return Err("a method receiver must be the first parameter".to_string());
        }
        let Some((name, ty)) = entry.split_once(':') else {
            return Err(format!("parameter `{entry}` must be `name: type`"));
        };
        let name = name.trim();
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
            "Self" => return Err("use the declared type name instead of `Self` in parameters".to_string()),
            "f32" | "i8" | "i16" | "i32" | "i128" | "isize" | "u64" | "u128" => {
                return Err(format!("unsupported parameter type `{ty}` (expected f64, i64, u8, u16, u32, usize, bool, or a declared opaque type name)"));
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
    Ok(MethodSignature { receiver, params, result })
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
        f.owner.as_deref() == Some(info.rnx_name.as_str()) && f.rnx_name == "create"
    });
    let uses_buffer_init = !retained_views.is_empty();
    if let Some(ctor) = constructor.filter(|_| !uses_buffer_init) {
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
    } else if uses_buffer_init {
        let separator = if retained_params.is_empty() { "" } else { ", " };
        body.push_str(&format!("    init(handle: Int{separator}{retained_params}) {{\n"));
        body.push_str("        this.handle = handle\n");
        body.push_str(&retained_assignments);
        body.push_str("    }\n");
    } else {
        body.push_str("    init(handle: Int) { this.handle = handle }\n");
    }
    body.push_str(&format!("    deinit {{ unsafe {{ {}(this.handle) }} }}\n", info.destroy_alias));
    let defaults = constructor.filter(|_| !uses_buffer_init).map(|ctor| {
        ctor.wrapper_body.lines().find(|line| line.trim_start().starts_with("fn "))
            .map(signature_params)
            .map(|params| split_params(&params).into_iter().filter(|p| p.contains(':')).map(|p| {
                let ty = p.split_once(':').map(|(_, t)| t.trim()).unwrap_or("Int");
                facade_zero(ty)
            }).collect::<Vec<_>>().join(", "))
            .unwrap_or_default()
    }).unwrap_or_default();
    if constructor.is_some() && !uses_buffer_init {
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
            (value, payload_rnx_type(ty, Some(structs)).unwrap_or_else(|| "Int".to_string()))
        }
        PayloadKind::String => (CallbackValue::StringOwned, "String".to_string()),
        PayloadKind::Buffer { view, .. } | PayloadKind::TupleVec { view, .. } => (CallbackValue::Buffer, view.clone()),
        PayloadKind::Opaque { .. } | PayloadKind::BorrowedOpaque { .. } | PayloadKind::BorrowedHandle { .. } => {
            (CallbackValue::Opaque, "Int".to_string())
        },
        PayloadKind::Struct { rnx_name, .. } => (CallbackValue::Struct, rnx_name.clone()),
        PayloadKind::Tuple { .. } => (CallbackValue::Tuple, "Int".to_string()),
        PayloadKind::Tagged { .. } => (CallbackValue::Tagged, "Int".to_string()),
        PayloadKind::Optional { .. } => (CallbackValue::Struct, "Option".to_string()),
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
            PayloadKind::Optional { inner } => {
                let value = single_slot_from_bits(&inner.kind, &format!("*{slots}.add({})", offset + 1))
                    .unwrap_or_else(|| "0".to_string());
                out.push(format!("if *{slots}.add({offset}) == 0 {{ None }} else {{ Some({value}) }}"));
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
                let value = single_slot_from_bits(&inner.kind, "*__out_slots.add(1)")
                    .unwrap_or_else(|| "0".to_string());
                return Some(format!("if *__out_slots.add(0) == 0 {{ None }} else {{ Some({value}) }}"));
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
    if let Some(conv) = bitflags_conversion(ty, structs).or_else(|| std_scalar_conversion(ty)) {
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
                    lifts[start] = conv.to_rust.replace("{value}", &lifts[start]).replace("{param}", "value");
                    return true;
                }
            }
            if let RnxTy::Named { path, args } = inner.as_ref() {
                let base = path.last().cloned().unwrap_or_default();
                if let Some(info) = find_opaque(opaques, &base, args) {
                    slots.push((name.to_string(), Slot::Int));
                    lifts.push(format!("&mut *(({name} as usize) as *mut {})", opaque_pointee(path, info, args, enums, structs, opaques)));
                    rnx_params.push(format!("{name}: {}", info.rnx_name));
                    rnx_args.push(format!("{name}.handle"));
                    *needs_plain_fn = true;
                    return true;
                }
                if structs.contains_key(&type_key(&base, args)) || enums.contains_key(&base) {
                    let start = lifts.len();
                    if !lower_param(
                        &inner.as_ref().clone(), name, retain, slots, lifts, rnx_params, rnx_args, prelude,
                        buffer_types, structs, enums, opaques, trait_impls, needs_plain_fn, needs_byte_buffer,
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
                    lifts.push(format!("&mut *(({name} as usize) as *mut {})", opaque_pointee(path, info, args, enums, structs, opaques)));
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
            let rnx_type = payload_rnx_type(ty, Some(structs)).unwrap_or_else(|| "Result".to_string());
            lower_tagged_param(&tagged, name, name, slots, lifts, rnx_params, rnx_args, prelude, needs_plain_fn, needs_byte_buffer, &rnx_type)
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
            let key = type_key(&base, args);
            if let Some(tagged) = tagged_info(ty, enums, structs, opaques, trait_impls, 0) {
                let rnx_type = payload_rnx_type(ty, Some(structs)).unwrap_or_else(|| tagged.rnx_name.clone());
                return lower_tagged_param(&tagged, name, name, slots, lifts, rnx_params, rnx_args, prelude, needs_plain_fn, needs_byte_buffer, &rnx_type);
            }
            if let Some(info) = struct_for(ty, structs) {
                let rendered: Vec<String> = args.iter().filter_map(|arg| qualified_rust_ty(arg, enums, structs, opaques)).collect();
                let generics = if rendered.len() == args.len() && !args.is_empty() {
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
            if let Some(info) = find_opaque(opaques, &base, args) {
                slots.push((name.to_string(), Slot::Int));
                lifts.push(format!("std::ptr::read(({name} as usize) as *const {})", opaque_pointee(path, info, args, enums, structs, opaques)));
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
            if let RnxTy::Named { path, args } = inner.as_ref() {
                let base = path.last().map(String::as_str).unwrap_or("");
                if args.is_empty() {
                    if let Some(info) = enum_for(inner.as_ref(), enums) {
                        if !info.variants.is_empty() && info.variants.iter().all(|(_, fields)| fields.is_empty()) {
                            let len = format!("{name}_len");
                            let cap = format!("{name}_cap");
                            let arms = info.variants.iter().enumerate().map(|(index, (variant, _))| {
                                format!("{index} => {}::{variant}", info.rust_path)
                            }).collect::<Vec<_>>().join(", ");
                            let fallback = format!("{}::{}", info.rust_path, info.variants[0].0);
                            slots.push((name.to_string(), Slot::Int));
                            slots.push((len.clone(), Slot::Int));
                            slots.push((cap.clone(), Slot::Int));
                            lifts.push(format!(
                                "Vec::from_raw_parts({name} as *mut i64, {len} as usize, {cap} as usize).into_iter().map(|__tag| match __tag {{ {arms}, _ => {fallback} }}).collect()"
                            ));
                            rnx_params.push(format!("{name}: UInt64View"));
                            rnx_args.push(name.to_string());
                            rnx_args.push(len);
                            rnx_args.push(cap);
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
            if find_opaque(opaques, base, args).is_none()
                && !enums.contains_key(base)
                && !structs.contains_key(&type_key(base, args))
            {
                return false;
            }
            let Some(layout) = payload_layout(inner, enums, structs, opaques, trait_impls, 0) else { return false };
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
                    format!("std::ptr::read(({handle} as usize) as *const {rust_path})")
                }
                _ => {
                    let mut counter = 0usize;
                    let bits = rnx_param_bits(
                        &layout.kind,
                        &format!("({name} ?? {})", zero_payload(&layout.kind)),
                        name,
                        &mut counter,
                        prelude,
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
    Optional { inner: Box<PayloadLayout> },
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
        StructFieldKind::BitFlags { rust_path, bits_rust } => PayloadKind::Convert {
            inner: Box::new(PayloadKind::Scalar { rust_ty: bits_rust.clone(), float: false }),
            to_rust: format!("{rust_path}::from_bits_truncate(({{value}}) as _)"),
            from_rust: "({value}).bits()".to_string(),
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
        StructFieldKind::String | StructFieldKind::BorrowedString => PayloadKind::String,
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
        StructFieldKind::Optional { inner } => PayloadKind::Optional {
            inner: Box::new(PayloadLayout {
                kind: struct_field_payload(&StructField {
                    name: String::new(), rnx_type: String::new(), slot: Slot::Int,
                    kind: (**inner).clone(),
                }),
                rnx_type: String::new(),
            }),
        },
        StructFieldKind::Struct { rust_path, fields } => PayloadKind::Struct {
            rust_path: rust_path.clone(), rnx_name: field.rnx_type.clone(), convert: None,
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
    if let Some(conv) = bitflags_conversion(ty, structs).or_else(|| std_scalar_conversion(ty)) {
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
        RnxTy::Option(inner) => {
            let inner_layout = payload_layout(inner, enums, structs, opaques, trait_impls, depth + 1)?;
            if !matches!(inner_layout.kind, PayloadKind::Opaque { .. } | PayloadKind::Tagged { .. } | PayloadKind::Struct { .. }) {
                return None;
            }
            let info = tagged_info(ty, enums, structs, opaques, trait_impls, depth + 1)?;
            return Some(PayloadLayout { kind: PayloadKind::Tagged { info }, rnx_type: payload_rnx_type(ty, Some(structs))? });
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
                if let Some(opaque) = opaques.values().find(|candidate| candidate.rnx_name == info.rnx_name) {
                    return Some(PayloadLayout {
                        kind: PayloadKind::Opaque {
                            rust_path: opaque.rust_path.clone(),
                            rnx_name: opaque.rnx_name.clone(),
                        },
                        rnx_type: opaque.rnx_name.clone(),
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
        PayloadKind::Opaque { .. } => format!("Box::into_raw(Box::new({value})) as *mut u8 as i64"),
        PayloadKind::BorrowedOpaque { copy_expr, .. } => {
            format!("Box::into_raw(Box::new({})) as *mut u8 as i64", copy_expr.replace("{value}", value))
        }
        PayloadKind::BorrowedHandle { rust_path, .. } => {
            format!("({value}) as *const {rust_path} as i64")
        }
        PayloadKind::Tagged { .. } | PayloadKind::Struct { .. } | PayloadKind::Tuple { .. } => value.to_string(),
        PayloadKind::Optional { .. } => value.to_string(),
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
        PayloadKind::String => value.to_string(),
        PayloadKind::Buffer { .. } | PayloadKind::TupleVec { .. } => format!("{value}.handle()"),
        PayloadKind::Opaque { .. } | PayloadKind::BorrowedOpaque { .. } => format!("{value}.handle"),
        PayloadKind::BorrowedHandle { .. } => format!("{value}.handle"),
        PayloadKind::Tagged { .. } | PayloadKind::Struct { .. } | PayloadKind::Tuple { .. } => value.to_string(),
        PayloadKind::Optional { .. } => value.to_string(),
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
        PayloadKind::Optional { inner } => {
            let buf = format!("{tmp}_opt_buf");
            let tag = format!("{tmp}_opt_tag");
            prelude.push(format!("let {buf} = new ByteBuffer({slot})"));
            prelude.push(format!("let {tag} = {buf}.readInt64LE(0)"));
            let bits = format!("{buf}.readInt64LE(8)");
            let value = single_slot_from_rnx_bits(&inner.kind, &bits, tmp, prelude, opaques)
                .unwrap_or_else(|| "0".to_string());
            prelude.push(format!("let {tmp} = Option.None"));
            prelude.push(format!("if {tag} != 0 {{ {tmp} = Option.Some({value}) }}"));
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
        PayloadKind::Optional { inner } => {
            let bits_local = fresh_param_name(tmp, counter);
            let tag_local = fresh_param_name(tmp, counter);
            let buffer = fresh_param_name(tmp, counter);
            let bound = optional_inner_rnx_type(&inner.kind)
                .map(|ty| format!("(__v as {ty})"))
                .unwrap_or_else(|| "__v".to_string());
            let inner_bits = single_slot_to_rnx_bits(&inner.kind, &bound).unwrap_or_else(|| "0".to_string());
            prelude.push(format!(
                "let {bits_local} = switch ({value}) {{\n        case .Some(__v): {inner_bits},\n        default: 0,\n    }}"
            ));
            prelude.push(format!(
                "let {tag_local} = switch ({value}) {{\n        case .None: 0,\n        case .Some(__v): 1,\n        default: 0,\n    }}"
            ));
            prelude.push(format!("let {buffer} = ByteBuffer.allocate(16)"));
            prelude.push(format!("{buffer}.writeInt64LE(0, {tag_local})"));
            prelude.push(format!("{buffer}.writeInt64LE(8, {bits_local})"));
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
        PayloadKind::Optional { inner } => {
            let value = single_slot_from_bits(&inner.kind, "*slots.add(1)").unwrap_or_else(|| "0".to_string());
            format!(
                "{{ let slots = rnx_bytes_data(({bits}) as *mut u8) as *mut i64; \
                 if *slots.add(0) == 0 {{ None }} else {{ Some({value}) }} }}"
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

fn opaque_pointee(path: &[String], info: &OpaqueInfo, args: &[RnxTy], enums: &BTreeMap<String, EnumInfo>, structs: &BTreeMap<String, StructInfo>, opaques: &BTreeMap<String, OpaqueInfo>) -> String {
    // External type paths are only useful for documentation here: the pointee
    // type is fixed by the callee signature. Inferring it avoids naming private
    // modules (kurbo::bezpath) and aliased crates (wgpu::wgc).
    if !info.from_config && path.len() > 1 && path.first().map(String::as_str) != Some("crate") {
        "_".to_string()
    } else {
        opaque_rust_path(info, args, enums, structs, opaques)
    }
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
        let base = path.last().map(String::as_str).unwrap_or("");
        let known = enum_for(ty, enums).map(|info| info.rust_path.clone())
            .or_else(|| struct_for(ty, structs).map(|info| info.rust_path.clone()))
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
        PayloadKind::Optional { inner } => 1 + payload_slot_count(&inner.kind),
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
            PayloadKind::Optional { inner } => {
                let name = format!("{tmp}_{p}_{field_name}");
                let tag = format!("{name}_tag");
                lines.push(format!("let {tag} = {slot}"));
                let inner_slot = format!("{buffer}.readInt64LE({})", (offset + 1) * 8);
                let value = single_slot_from_rnx_bits(&inner.kind, &inner_slot, &name, lines, opaques)
                    .unwrap_or_else(|| "0".to_string());
                lines.push(format!("let {name} = Option.None"));
                lines.push(format!("if {tag} != 0 {{ {name} = Option.Some({value}) }}"));
                out.push(name);
                offset += 1 + payload_slot_count(&inner.kind);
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
            .map(|(index, (variant, _))| format!("{}::{} => {index}", info.rust_path, variant))
            .collect::<Vec<_>>().join(", ");
        return Some(format!("match ({value}) {{ {arms}, _ => 0 }}"));
    }
    Some(payload_to_bits(kind, value))
}

fn single_slot_to_rnx_bits(kind: &PayloadKind, value: &str) -> Option<String> {
    match kind {
        PayloadKind::Scalar { float: true, .. } => Some(format!("{value}.toBits()")),
        PayloadKind::Scalar { rust_ty, .. } if rust_ty == "bool" => Some(format!("if {value} {{ 1 }} else {{ 0 }}")),
        PayloadKind::Scalar { .. } | PayloadKind::Unit => Some(value.to_string()),
        PayloadKind::Opaque { .. } | PayloadKind::BorrowedOpaque { .. } | PayloadKind::BorrowedHandle { .. } => {
            Some(format!("{value}.handle"))
        }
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
            single_slot_to_rnx_bits(&fields[0].1.kind, &format!("{value}.{}", fields[0].0))
        }
        PayloadKind::Convert { inner, .. } => single_slot_to_rnx_bits(inner, value),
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
        PayloadKind::Scalar { .. } | PayloadKind::Opaque { .. }
        | PayloadKind::BorrowedOpaque { .. } | PayloadKind::BorrowedHandle { .. }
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
        PayloadKind::Convert { inner, .. } => optional_inner_rnx_type(inner),
        _ => None,
    }
}

fn rnx_optional_slot_exprs(value: &str, kind: &PayloadKind, tag: &str, bits: &str) -> Vec<String> {
    if matches!(kind, PayloadKind::String) {
        let buf = format!("{bits}_buf");
        return vec![
            format!("let {tag}: Int = switch ({value}) {{\n        case .None: 0,\n        case .Some(__v): 1,\n        default: 0,\n    }}"),
            format!("let {buf} = switch ({value}) {{\n        case .Some(__v): ByteBuffer.fromString(__v),\n        default: ByteBuffer.allocate(0),\n    }}"),
            format!("let {bits}: Int = switch ({value}) {{\n        case .None: 0,\n        case .Some(__v): {buf}.handle,\n        default: 0,\n    }}"),
        ];
    }
    let bound = optional_inner_rnx_type(kind)
        .map(|ty| format!("(__v as {ty})"))
        .unwrap_or_else(|| "__v".to_string());
    let inner = single_slot_to_rnx_bits(kind, &bound).unwrap_or_else(|| "0".to_string());
    vec![
        format!("let {tag}: Int = switch ({value}) {{\n        case .None: 0,\n        case .Some(__v): 1,\n        default: 0,\n    }}"),
        format!("let {bits}: Int = switch ({value}) {{\n        case .None: 0,\n        case .Some(__v): {inner},\n        default: 0,\n    }}"),
    ]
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
    if let Some(conv) = bitflags_conversion(ty, structs).or_else(|| std_scalar_conversion(ty)) {
        return Some(ResultLayout {
            kind: ResultKind::Convert { to_bits: conv.from_rust.clone() },
            rust_type: "i64".to_string(),
            rnx_type: conv.rnx_type,
            native_type: "Int".to_string(),
        });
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
        let inner_rnx = payload_rnx_type(inner, Some(structs))?;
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
    payload_rnx_type(ty, None).unwrap_or_else(|| "Int".to_string())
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
    if let Some(crate_name) = crate::rustdep::docs::item_external_crate(item) {
        let mut path: Vec<String> = item.rust_def_path.iter().skip(2).cloned().collect();
        if path.last().map(String::as_str) == Some(item.name.as_str()) {
            path.pop();
        }
        path.push(item.name.clone());
        return format!("{crate_name}::{}", path.join("::"));
    }
    let mut segments = vec!["crate".to_string()];
    if item.owner.is_none() && !item.rust_def_path.is_empty() {
        let mut path = item.rust_def_path.clone();
        if path.last().map(String::as_str) == Some(item.name.as_str()) {
            path.pop();
        }
        segments.push(module.to_string());
        for part in clean_path(&path) {
            if segments.last() != Some(&part) {
                segments.push(part);
            }
        }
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

fn is_concrete_type_name(name: &str) -> bool {
    !name.is_empty() && !name.starts_with('\'')
        && !name.contains(|c: char| matches!(c, '<' | '>' | '&' | '*' | '(' | ')' | '[' | ']'))
}

fn is_marker_bound(trait_name: &str) -> bool {
    matches!(trait_name, "Send" | "Sync" | "Sized" | "Unpin" | "UnwindSafe" | "RefUnwindSafe")
}

fn bound_arg_implementor(item: &RustItem, param: &str) -> Option<String> {
    let args = item.trait_bound_args.get(param)?;
    if args.len() != 1 {
        return None;
    }
    concrete_bound_arg(&args[0]).filter(|name| {
        is_concrete_type_name(name) && !item.type_params.contains(name) && !item.fn_type_params.contains(name)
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
) -> Option<Vec<String>> {
    let params: Vec<String> = item.type_params.iter().chain(item.fn_type_params.iter()).cloned().collect();
    if params.is_empty() {
        return None;
    }
    let mut matching = monomorphs.iter().filter(|tuple| tuple.len() == params.len());
    let module_tuple = matching.next();
    let module_tuple = if matching.next().is_some() { None } else { module_tuple };
    let mut tuple = Vec::with_capacity(params.len());
    for (index, param) in params.iter().enumerate() {
        let bound = bound_arg_implementor(item, param).or_else(|| impl_bound_implementor(item, param));
        let name = bound.or_else(|| module_tuple.and_then(|types| types.get(index).cloned()))?;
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
            resolve_impl_trait(result);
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
            if primitive_ty(&name).is_some()
                && matches!(trait_name.as_str(), "Clone" | "Copy" | "Debug" | "Default" | "PartialEq" | "Eq" | "PartialOrd" | "Ord" | "Hash" | "Display" | "ToString")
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
        if matches!(inner.as_ref(), RnxTy::Named { .. }) {
            let rust = qualified_rust_ty(ty, enums, structs, opaques)
                .or_else(|| rust_ty_text(ty))
                .ok_or_else(|| format!("trait `{}` method `{}` has an unsupported reference parameter `{}`", def.name, method, param))?;
            return Ok(CallbackType { rust, rnx: "Int".to_string(), value: CallbackValue::Opaque, layout: None });
        }
        return Err(format!(
            "trait `{}` method `{}` has an unsupported reference parameter `{}`; pass an opaque handle instead",
            def.name, method, param
        ));
    }
    if let RnxTy::Named { path, args } = ty {
        if path.last().map(String::as_str) != Some("String") {
            let name = path.last().map(String::as_str).unwrap_or("");
            let known = find_opaque(opaques, name, args).is_some()
                || enums.contains_key(name)
                || structs.contains_key(name)
                || path.len() > 1;
            if !known {
                return Err(format!("trait `{}` method `{}` has a payload that does not lower", def.name, method));
            }
            let rust = qualified_rust_ty(ty, enums, structs, opaques)
                .or_else(|| rust_ty_text(ty))
                .ok_or_else(|| format!("trait `{}` method `{}` has a payload that does not lower", def.name, method))?;
            return Ok(CallbackType { rust, rnx: "Int".to_string(), value: CallbackValue::Opaque, layout: None });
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
    let mapped = callback_type(ty, enums, structs, opaques, trait_impls)
        .ok_or_else(|| format!("trait `{}` method `{}` has a payload that does not lower", def.name, method))?;
    if callback_has_out_slots(Some(&mapped)) {
        return Err(format!(
            "trait `{}` method `{}` result needs out slots, which trait adapters do not support",
            def.name, method
        ));
    }
    match mapped.value {
        CallbackValue::Int | CallbackValue::Bool | CallbackValue::Char | CallbackValue::F32
        | CallbackValue::F64 | CallbackValue::StringRef | CallbackValue::StringOwned
        | CallbackValue::Unit | CallbackValue::Opaque => Ok(mapped),
        _ => Err(format!(
            "trait `{}` method `{}` result must be a scalar, string, unit, or opaque handle",
            def.name, method
        )),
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
    enums: &BTreeMap<String, EnumInfo>,
    structs: &BTreeMap<String, StructInfo>,
    opaques: &BTreeMap<String, OpaqueInfo>,
    trait_impls: &BTreeSet<(String, String)>,
    trampolines: &mut BTreeMap<String, TraitTrampoline>,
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
    for (index, ty) in bindings.iter().enumerate() {
        if def.type_params.iter().any(|param| contains_param_value(ty, param)) {
            return Err(format!(
                "trait `{}` type parameter `{}` needs a concrete binding from an rnx call site",
                def.name, def.type_params[index]
            ));
        }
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
    let new_symbol = format!("rnx_{}_{}_impl{}_register", module, snake, symbol_suffix);
    let destroy_symbol = format!("rnx_{}_{}_impl{}_destroy", module, snake, symbol_suffix);
    let ctor_alias = format!("rust{}Create", impl_rnx);
    let destroy_alias = format!("rust{}Destroy", impl_rnx);
    let vtable_name = format!("{}Vtable", rust_struct);
    let vtable_static = format!("{}_VTABLE", snake_ident(&rust_struct).to_ascii_uppercase());

    let mut struct_fields = Vec::new();
    let mut vtable_fields = Vec::new();
    let mut vtable_inits = Vec::new();
    let mut impl_methods = Vec::new();
    let mut field_inits = Vec::new();
    let mut used_trampolines = Vec::new();
    let mut rnx_params = Vec::new();
    let mut native_params = Vec::new();
    let mut ctor_args = Vec::new();
    let mut native_args = Vec::new();
    let mut used_fields = BTreeSet::new();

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
        for (param, ty) in method.sig.params.iter().skip(1) {
            let mut ty = ty.clone();
            substitute_self(&mut ty, &rust_struct);
            substitute_ty(&mut ty, &def.type_params, bindings);
            inputs.push(trait_param_type(
                &ty, param, def, &method.name, enums, structs, opaques, trait_impls,
            )?);
        }
        let output = match method.sig.result.as_ref() {
            None => None,
            Some(ty) => {
                let mut ty = ty.clone();
                substitute_self(&mut ty, &rust_struct);
                substitute_ty(&mut ty, &def.type_params, bindings);
                Some(trait_result_type(&ty, def, &method.name, enums, structs, opaques, trait_impls)?)
            }
        };
        let key = trait_signature_key(&inputs, output.as_ref());
        let trampoline = trampoline_symbol(module, &key);
        if !trampolines.contains_key(&key) {
            let Some(code) = trait_trampoline_code(&trampoline, &inputs, output.as_ref()) else {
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
        let rnx_name = rnx_ident(&rnx_function_name(&method.name));
        rnx_params.push(format!("{rnx_name}: {}", callback_rnx_signature(&inputs, output.as_ref())));
        native_params.push(format!("{ctx_field}_ctx: Any"));
        ctor_args.push(rnx_name.clone());
        native_args.push(rnx_name);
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
         impl {} for {rust_struct} {{\n{}\n}}\n\n\
         #[no_mangle]\npub unsafe extern \"C\" fn {new_symbol}({}) -> i64 {{\n    \
             let value = {rust_struct} {{\n        vtable: &{vtable_static},\n{}\n    }};\n    \
             Box::into_raw(Box::new(value)) as i64\n}}\n\n",
        vtable_fields.join("\n"),
        vtable_inits.join("\n"),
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
                    Some(candidates.iter().find_map(|tuple| {
                        tuple.get(param_index).and_then(|name| concrete_binding_ty(name, &params))
                    }).unwrap_or_else(|| ty.clone()))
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
                .map(|param| {
                    let ty = match param.slot { Slot::Float => "f64", Slot::Int => "i64" };
                    format!("{}: {}", param.name, ty)
                })
                .collect();
            let call_args: Vec<String> = params
                .iter()
                .map(|param| match param.rust_type.as_str() {
                    "bool" => format!("{} != 0", param.name),
                    "u8" => format!("{} as u8", param.name),
                    "u16" => format!("{} as u16", param.name),
                    "usize" => format!("{} as usize", param.name),
                    "&mut [u8]" => {
                        let handle = param.name.as_str();
                        format!(
                            "std::slice::from_raw_parts_mut(rnx_bytes_data({handle} as *mut u8) as *mut u8, (rnx_bytes_len({handle} as *mut u8) as usize) / std::mem::size_of::<u8>())"
                        )
                    }
                    _ => param.name.clone(),
                })
                .collect();
            let construct = format!("{}::{}({})", rust_path, snake_ident(name), call_args.join(", "));
            let bridge_code = if parsed.result == ConstructorResult::Optional {
                format!(
                    "#[no_mangle]\npub unsafe extern \"C\" fn {symbol}({}) -> i64 {{\n    match {construct} {{\n        None => 0,\n        Some(value) => Box::into_raw(Box::new(value)) as i64,\n    }}\n}}\n\n",
                    native_params.join(", ")
                )
            } else {
                format!(
                    "#[no_mangle]\npub unsafe extern \"C\" fn {symbol}({}) -> i64 {{\n    let value = {construct};\n    Box::into_raw(Box::new(value)) as i64\n}}\n\n",
                    native_params.join(", ")
                )
            };
            let rnx_params: Vec<String> = params
                .iter()
                .map(|param| format!("{}: {}", param.name, param.rnx_type))
                .collect();
            let import_params: Vec<String> = params
                .iter()
                .map(|param| {
                    let ty = if param.kind == ConstructorParamKind::MutBytes {
                        "Int"
                    } else {
                        param.rnx_type.as_str()
                    };
                    format!("{}: {}", param.name, ty)
                })
                .collect();
            let import_line = format!(
                "    fn {symbol}({}): Int as {alias}",
                import_params.join(", ")
            );
            let prelude = params
                .iter()
                .filter(|param| param.kind == ConstructorParamKind::MutBytes)
                .map(|param| format!("    let {}_handle: Int = {}.handle()\n", param.name, param.name))
                .collect::<String>();
            let native_args = params
                .iter()
                .map(|param| {
                    if param.kind == ConstructorParamKind::MutBytes {
                        format!("{}_handle", param.name)
                    } else {
                        param.name.clone()
                    }
                })
                .collect::<Vec<_>>();
            let buffer_types: Vec<String> = params
                .iter()
                .filter(|param| param.kind == ConstructorParamKind::MutBytes)
                .map(|param| param.rnx_type.clone())
                .collect::<BTreeSet<_>>()
                .into_iter()
                .collect();
            let nullable = parsed.result == ConstructorResult::Optional;
            let return_type = if nullable { format!("{}?", info.rnx_name) } else { info.rnx_name.clone() };
            let none_check = if nullable { "    if result == 0 { return null }\n" } else { "" };
            let epilogue = if buffer_types.is_empty() {
                format!("{none_check}    return {}.wrap(result)\n", info.rnx_name)
            } else {
                let retained = params
                    .iter()
                    .filter(|param| param.kind == ConstructorParamKind::MutBytes)
                    .map(|param| param.name.clone())
                    .collect::<Vec<_>>()
                    .join(", ");
                format!("{none_check}    return new {}(result, {retained})\n", info.rnx_name)
            };
            let static_name = if name == "new" { "create" } else { name.as_str() };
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
            }
            for param in &parsed.params {
                rnx_params.push(format!("{}: {}", param.name, param.rnx_type));
                match param.kind {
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
                    MethodParamKind::Opaque => {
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
                        prelude.push(format!(
                            "let {}_ref = &*({} as *const {});",
                            param.name, param.name, param_path
                        ));
                        prelude.push(format!("let {} = *{}_ref;", param.name, param.name));
                        call_args.push(param.name.clone());
                        rnx_args.push(format!("{}.handle", param.name));
                    }
                }
            }
            let result_info = match &parsed.result {
                MethodResult::Void => None,
                MethodResult::Opaque { type_name: result_name } => {
                    let resolved = if result_name == "Self" { type_name.as_str() } else { result_name.as_str() };
                    match opaques.get(resolved) {
                        Some(result_info) => Some(result_info),
                        None => {
                            unsupported.push(UnsupportedItem {
                                module_path: vec![module.to_string()],
                                name: format!("{type_name}.{name}"),
                                reason: format!(
                                    "opaqueMethods.{type_name}.{name}: result type `{result_name}` is not declared in `opaquePaths`"
                                ),
                            });
                            ok = false;
                            None
                        }
                    }
                }
            };
            if !ok {
                continue;
            }
            let rust_name = snake_ident(name);
            let method_rnx_name = rnx_ident(name);
            let trait_prefix = result_info
                .and_then(|entry| entry.rust_path.rsplit_once("::"))
                .map(|(prefix, _)| prefix.to_string())
                .unwrap_or_default();
            let call = if parsed.receiver == MethodReceiver::None && name.starts_with("from") {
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
            if result_info.is_some() {
                lines.push(format!("let result = {call};"));
                lines.push("Box::into_raw(Box::new(result)) as i64".to_string());
            } else {
                lines.push(format!("{call};"));
            }
            let return_type = if result_info.is_some() { " -> i64" } else { "" };
            let bridge_code = format!(
                "#[no_mangle]\npub unsafe extern \"C\" fn {symbol}({}){return_type} {{\n{}}}\n\n",
                native_params.join(", "),
                lines.iter().map(|line| format!("    {line}\n")).collect::<String>()
            );
            let native_ret = if result_info.is_some() { ": Int" } else { ": Void" };
            let import_line = format!(
                "    fn {symbol}({}){native_ret} as {alias}",
                import_params.join(", ")
            );
            let result_class = result_info
                .map(|entry| specialized_class_name(&entry.rnx_name, opaques).unwrap_or_else(|| entry.rnx_name.clone()));
            let declared_ret = match &result_class {
                Some(class) => format!(": {class}"),
                None => ": Void".to_string(),
            };
            let mut wrapper = format!("fn {method_rnx_name}({}){declared_ret} {{\n", rnx_params.join(", "));
            if let Some(class) = &result_class {
                wrapper.push_str("    let result = 0\n");
                wrapper.push_str(&format!(
                    "    unsafe {{ result = {alias}({}) }}\n",
                    rnx_args.join(", ")
                ));
                wrapper.push_str(&format!("    return {class}.wrap(result)\n"));
            } else {
                wrapper.push_str(&format!(
                    "    unsafe {{ {alias}({}) }}\n",
                    rnx_args.join(", ")
                ));
                if parsed.receiver == MethodReceiver::Mutable {
                    wrapper.push_str("    return this\n");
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
                facade_result_type: result_class.unwrap_or_else(|| "Void".to_string()),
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
) -> ModuleLowering {
    MEDIA_MODULES.with(|modules| *modules.borrow_mut() = media_modules.clone());
    let mut out = Vec::new();
    let mut unsupported = Vec::new();
    let mut enums = collect_enums(module, items);
    enums.retain(|_, info| !info.rust_path.contains("::platform_impl::"));
    let private_struct_names: BTreeSet<String> = items.iter().filter_map(|item| {
        matches!(&item.shape, Some(TypeShape::Struct { all_public: false, .. })).then(|| item.name.clone())
    }).collect();
    enums.retain(|name, _| !private_struct_names.contains(name));
    let (mut structs, struct_unsupported) = collect_structs(module, items, monomorphs, &enums);
    augment_std_structs(module, items, &mut structs);
    unsupported.extend(struct_unsupported);
    let generic_params: BTreeSet<String> = items.iter()
        .flat_map(|item| item.type_params.iter().chain(item.fn_type_params.iter()).cloned())
        .collect();
    let trait_impls: BTreeSet<(String, String)> = items.iter().flat_map(|item| item.trait_impls.iter().cloned()).collect();
    let (mut opaques, opaque_unsupported) = collect_opaques(module, items, &structs, &enums, &generic_params, monomorphs, main_class, externals);
    unsupported.extend(opaque_unsupported);
    let needed_std = referenced_std_opaques(items);
    for info in std_opaques(module).into_iter().filter(|info| needed_std.contains(&info.rnx_name)) {
        opaques.entry(info.rnx_name.clone()).or_insert(info);
    }
    let enums_snapshot = enums.clone();
    let declared: BTreeSet<String> = structs.values().map(|info| info.rnx_name.clone())
        .chain(enums_snapshot.values().map(|info| info.rnx_name.clone()))
        .chain(opaques.values().map(|info| info.rnx_name.clone()))
        .chain(["Int", "Float", "Bool", "String", "Result", "UInt8View", "UInt16View", "UInt32View", "UInt64View", "Float32View", "Float64View"].iter().map(|name| name.to_string()))
        .collect();
    for info in enums.values_mut() {
        let before = info.variants.len();
        info.variants.retain(|(_, fields)| {
            fields.iter().all(|ty| {
                if let RnxTy::Named { path, args } = ty {
                    if args.is_empty() && path.len() == 1 && info.type_params.contains(&path[0]) {
                        return true;
                    }
                }
                let Some(layout) = payload_layout(ty, &enums_snapshot, &structs, &opaques, &trait_impls, 0) else { return false };
                let base = layout.rnx_type.trim_end_matches('?').split('<').next().unwrap_or(&layout.rnx_type).trim();
                declared.contains(base) || info.type_params.iter().any(|param| param == base)
            })
        });
        if info.variants.len() < before {
            info.partial = true;
        }
    }
    enums.retain(|_, info| !info.variants.is_empty());
    let (mut structs, _) = collect_structs(module, items, monomorphs, &enums);
    augment_std_structs(module, items, &mut structs);
    out.extend(bitflags_accessor_fns(module, &structs, &enums, &opaques));
    let mut trait_impl_names: BTreeMap<(String, String), String> = BTreeMap::new();
    let mut trait_reasons: BTreeMap<(String, String), String> = BTreeMap::new();
    let mut requested_traits: BTreeMap<String, BTreeMap<String, Vec<RnxTy>>> = BTreeMap::new();
    let mut trait_trampolines: BTreeMap<String, TraitTrampoline> = BTreeMap::new();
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
            let Some(bindings) = resolve_trait_bindings(def, item.trait_bound_args.get(param), item, monomorphs) else { continue };
            requested_traits.entry(trait_name.clone()).or_default().insert(binding_key(&bindings), bindings);
        }
    }
    for (trait_name, variants) in requested_traits {
        let Some(def) = traits.iter().find(|def| def.name == trait_name) else { continue };
        for (key, bindings) in variants {
            match generate_trait_impl(module, def, &bindings, &enums, &structs, &opaques, &trait_impls, &mut trait_trampolines) {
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
            let Some(bindings) = resolve_trait_bindings(def, item.trait_bound_args.get(param), &item, monomorphs) else {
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
        .map(|item| resolve_item_monomorph(item, monomorphs, &qualified_types))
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
        let valid_instances = instances
            .iter()
            .filter(|(_, _, types)| bounds_satisfied(item, types, &item.trait_impls))
            .count();
        for (suffix, mut concrete, rust_types) in instances {
            if !bounds_satisfied(item, &rust_types, &item.trait_impls) {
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
            let main_rnx = main_class
                .filter(|_| use_main_class)
                .and_then(|_| main_info.as_ref().map(|(name, _)| name.clone()));
            let owner_key = item.owner.as_ref().map(|owner| {
                main_rnx.clone().unwrap_or_else(|| format!("{owner}{suffix}"))
            });
            let owner = owner_key.as_ref().and_then(|key| opaques.get(key));
            let owner_rnx = owner.as_ref().map(|info| info.rnx_name.clone()).or_else(|| {
                owner_key.as_ref().and_then(|key| {
                    structs.get(key).map(|info| info.rnx_name.clone())
                        .or_else(|| enums.get(key).map(|info| info.rnx_name.clone()))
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
                        let partial = info.partial;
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
                        if partial {
                            arms.push("_ => 0".to_string());
                        }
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
    let (constructor_fns, constructor_unsupported) = opaque_constructor_fns(module, externals, constructors, &opaques);
    out.extend(constructor_fns);
    unsupported.extend(constructor_unsupported);
    let (method_fns, method_unsupported) = opaque_method_fns(module, externals, methods, &opaques);
    out.extend(method_fns);
    unsupported.extend(method_unsupported);
    for info in opaques.values() {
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
    use crate::rustdep::docs::{TraitMethodDef, parse_rustdoc_json, parse_trait_defs};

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
        assert!(function.wrapper_body.contains("this: ElementState"), "{}", function.wrapper_body);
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
        method.trait_bound_args.insert("P".to_string(), vec![named("String")]);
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
            "_"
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
        let classes = class_declarations(&lowered.opaques, &lowered.fns);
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
                && error.contains("expected f64, i64, usize, or bool"),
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
        assert!(error.contains("must return `Self` or `Option<Self>`"), "{error}");
    }

    #[test]
    fn constructor_signature_accepts_u8_scalars() {
        let signature = parse_constructor_signature("fn(r: u8, g: u8, b: u8, a: u8) -> Self")
            .expect("u8 constructor accepted");
        assert_eq!(signature.params.len(), 4);
        assert!(signature.params.iter().all(|param| param.rust_type == "u8" && param.rnx_type == "Int"));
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
            ("fn(self)", "by-value receivers"),
            ("fn(&self, x: f32)", "unsupported parameter type `f32`"),
            ("fn(&self, x: Vec<u8>)", "unsupported parameter type `Vec<u8>`"),
            ("fn(&self, x: Self)", "use the declared type name"),
            ("fn(&self) -> f64", "unsupported result type `f64`"),
            ("fn(&self) -> Option<BezPath>", "unsupported result type"),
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
            "vello_cpu", &[], &[], &[], false, false, None, &externals, &BTreeMap::new(), &methods, &BTreeSet::new(),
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
        assert!(from_color.bridge_code.contains("let color_ref = &*(color as *const crate::vello_cpu::peniko::Color);"), "{}", from_color.bridge_code);
        assert!(from_color.bridge_code.contains("crate::vello_cpu::peniko::PaintType::from(color)"), "{}", from_color.bridge_code);
        assert!(from_color.bridge_code.contains("PaintType::from(color)"), "{}", from_color.bridge_code);
        assert!(from_color.wrapper_body.contains("fn fromColor(color: Color): PaintType {"), "{}", from_color.wrapper_body);
        assert!(from_color.wrapper_body.contains("rustPaintTypeFromColor(color.handle)"), "{}", from_color.wrapper_body);
        assert!(from_color.is_static);

        let method_names = ["moveTo", "lineTo", "closePath", "toPath", "fromColor"];
        let all_rust: String = lowered
            .fns
            .iter()
            .filter(|f| method_names.contains(&f.rnx_name.as_str()))
            .map(|f| f.bridge_code.as_str())
            .collect();
        assert!(!all_rust.contains("Box::from_raw"), "{all_rust}");
        let classes = class_declarations(&lowered.opaques, &lowered.fns);
        assert!(classes.contains("static fn fromColor(color: Color): PaintType {"), "{classes}");
        assert!(classes.contains("fn moveTo(x: Float, y: Float): Void {"), "{classes}");
        assert!(classes.contains("fn closePath(): Void {"), "{classes}");
        assert!(classes.contains("fn toPath(tolerance: Float): BezPath {"), "{classes}");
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
            "vello_cpu", &[], &[], &[], false, false, None, &externals, &BTreeMap::new(), &methods, &BTreeSet::new(),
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
        let classes = class_declarations(&lowered.opaques, &lowered.fns);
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
        assert!(consume_fn.bridge_code.contains("Option::Some"), "{}", consume_fn.bridge_code);
        assert!(consume_fn.bridge_code.contains("crate::probe::Inner"), "{}", consume_fn.bridge_code);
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
        assert_eq!(structs["Options"].fields[0].rnx_type, "Array<(String, Float)>");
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
        assert_eq!(fields[0].rnx_type, "Option<Int>");
        assert!(matches!(fields[0].kind, StructFieldKind::Optional { .. }));
        let declarations = type_declarations(&structs, &BTreeMap::new(), &BTreeMap::new());
        assert!(declarations.contains("pub enum Option<T> {"), "{declarations}");
        assert!(declarations.contains("let value: Option<Int>"), "{declarations}");

        let read = item("read", vec![("input".into(), named("MaybeValue"))], Some(RnxTy::I32));
        let (fns, unsupported) = lower_items("probe", &[shape.clone(), read], &[]);
        assert!(unsupported.is_empty(), "{unsupported:?}");
        let f = fns.iter().find(|entry| entry.rnx_name == "read").unwrap();
        assert!(f.wrapper_body.contains("let input_value_tag: Int = switch (input.value)"), "{}", f.wrapper_body);
        assert!(f.wrapper_body.contains("let input_value_bits: Int = switch (input.value)"), "{}", f.wrapper_body);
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
        assert_eq!(structs["Touch"].fields[0].rnx_type, "Option<Force>");

        let read = item("read", vec![("touch".into(), named("Touch"))], Some(RnxTy::I32));
        let (fns, unsupported) = lower_items("probe", &[force, touch, read], &[]);
        assert!(unsupported.is_empty(), "{unsupported:?}");
        let f = fns.iter().find(|entry| entry.rnx_name == "read").unwrap();
        assert!(f.wrapper_body.contains("let touch_force_tag: Int = switch (touch.force)"), "{}", f.wrapper_body);
        assert!(f.wrapper_body.contains("case .Some(__v): switch ((__v as Force))"), "{}", f.wrapper_body);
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
        assert!(unsupported.is_empty(), "{unsupported:?}");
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
        };
        let def = TraitDef {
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
        caller.trait_bounds.insert("H".to_string(), "Handler".to_string());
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
                },
            ],
            supertraits: Vec::new(),
            doc: String::new(),
        };
        let mut caller = item("run_app", vec![("handler".to_string(), named("A"))], None);
        caller.trait_bounds.insert("A".to_string(), "EventDriver".to_string());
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
    fn trait_adapter_reports_unsupported_reference_parameters() {
        let def = TraitDef {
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
            }],
            supertraits: Vec::new(),
            doc: String::new(),
        };
        let mut caller = item("drive", vec![("handler".to_string(), named("H"))], None);
        caller.trait_bounds.insert("H".to_string(), "Handler".to_string());
        let lowered = lower_module("probe", &[caller], &[def], &[]);
        assert!(lowered.fns.is_empty(), "{:?}", lowered.fns);
        assert!(lowered.unsupported.iter().any(|entry| entry.reason.contains("unsupported reference parameter `nums`")), "{:?}", lowered.unsupported);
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
    fn call_site_monomorph_binds_a_generic_trait_method_payload() {
        let def = TraitDef {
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
        caller.trait_bounds.insert("A".to_string(), "Handler".to_string());
        caller.trait_bound_args.insert("A".to_string(), vec![named("T")]);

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
}
