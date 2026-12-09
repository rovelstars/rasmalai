use crate::rustdep::docs::{RustItem, RustItemKind, docs_to_rnx, rnx_function_name, rnx_type_name};
use std::collections::BTreeSet;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AbiType {
    Int,
    Float,
    Handle,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ParamKind {
    Scalar(AbiType),
    Handle(String),
    Str,
    Slice(String),
    Vec(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CParam {
    pub name: String,
    pub kind: ParamKind,
    pub rust_type: String,
    pub by_ref: bool,
    pub mutable: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CExport {
    pub symbol: String,
    pub rust_call: String,
    pub alias: String,
    pub rnx_name: String,
    pub module_path: Vec<String>,
    pub params: Vec<CParam>,
    pub result: Option<ParamKind>,
    pub doc: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnsupportedItem {
    pub module_path: Vec<String>,
    pub name: String,
    pub reason: String,
}

fn abi_type(ty: AbiType) -> &'static str {
    match ty {
        AbiType::Int | AbiType::Handle => "i64",
        AbiType::Float => "f64",
    }
}

fn rnx_type(ty: AbiType) -> &'static str {
    match ty {
        AbiType::Int | AbiType::Handle => "Int",
        AbiType::Float => "Float",
    }
}

fn scalar(text: &str) -> Option<AbiType> {
    match text.trim() {
        "i8" | "i16" | "i32" | "i64" | "isize" | "u8" | "u16" | "u32" | "u64" | "usize"
        | "bool" => Some(AbiType::Int),
        "f32" | "f64" => Some(AbiType::Float),
        _ => None,
    }
}

fn is_str(text: &str) -> bool {
    matches!(text.trim(), "String" | "&str" | "&String" | "&mut String")
}

fn slice_element(text: &str) -> Option<String> {
    let t = text.trim();
    if let Some(inner) = t.strip_prefix("Vec<").and_then(|s| s.strip_suffix('>')) {
        return Some(inner.trim().to_string());
    }
    if let Some(inner) = t.strip_prefix("&[") {
        if let Some(inner) = inner.strip_suffix(']') {
            return Some(inner.trim().to_string());
        }
    }
    if let Some(inner) = t.strip_prefix("[") {
        if let Some(inner) = inner.strip_suffix(']') {
            return Some(inner.trim().to_string());
        }
    }
    None
}

fn numeric_view(text: &str) -> Option<(&'static str, &'static str)> {
    match text.trim() {
        "i8" => Some(("i8", "UInt8View")),
        "u8" => Some(("u8", "UInt8View")),
        "i16" => Some(("i16", "UInt16View")),
        "u16" => Some(("u16", "UInt16View")),
        "i32" => Some(("i32", "UInt32View")),
        "u32" => Some(("u32", "UInt32View")),
        "i64" => Some(("i64", "UInt64View")),
        "u64" => Some(("u64", "UInt64View")),
        "isize" => Some(("isize", "UInt64View")),
        "usize" => Some(("usize", "UInt64View")),
        "f32" => Some(("f32", "Float32View")),
        "f64" => Some(("f64", "Float64View")),
        _ => None,
    }
}

fn buffer_read(elem: &str, handle: &str) -> String {
    format!(
        "std::slice::from_raw_parts(rnx_bytes_data({handle} as *mut u8) as *const {elem}, (rnx_bytes_len({handle} as *mut u8) as usize) / std::mem::size_of::<{elem}>())"
    )
}

fn handle_target(text: &str) -> Option<String> {
    let t = text.trim();
    for prefix in ["*mut ", "*const ", "&mut ", "&"] {
        if let Some(rest) = t.strip_prefix(prefix) {
            let rest = rest.trim().trim_start_matches(|c: char| c.is_ascii_alphabetic() && c == '\'');
            let rest = rest.split_whitespace().next().unwrap_or(rest);
            let rest = rest.trim_start_matches('\'');
            if rest.is_empty() {
                return None;
            }
            return Some(rest.to_string());
        }
    }
    if t == "Self" || t.starts_with("Self<") {
        return None;
    }
    if t.starts_with('_') || t.contains('<') || t.contains('(') {
        return None;
    }
    if t.chars().next().is_some_and(|c| c.is_ascii_alphabetic())
        && t.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == ':')
    {
        return Some(t.to_string());
    }
    None
}

fn is_concrete_signature(signature: &str) -> bool {
    let words: Vec<&str> = signature.split(|c: char| !c.is_ascii_alphanumeric() && c != '_').collect();
    !words.iter().any(|w| *w == "Self" || w.starts_with('_'))
}

fn classify(text: &str) -> Option<ParamKind> {
    let t = text.trim();
    if scalar(t).is_some() {
        return Some(ParamKind::Scalar(scalar(t).unwrap()));
    }
    if is_str(t) {
        return Some(ParamKind::Str);
    }
    if let Some(elem) = slice_element(t) {
        return numeric_view(&elem).map(|(rust_ty, _)| {
            if t.starts_with("Vec<") {
                ParamKind::Vec(rust_ty.to_string())
            } else {
                ParamKind::Slice(rust_ty.to_string())
            }
        });
    }
    if t.starts_with("Result<") || t == "()" || t.is_empty() || t == "_" {
        return None;
    }
    handle_target(t).map(ParamKind::Handle)
}

fn type_suffix(rust_type: &str) -> String {
    let cleaned = rust_type
        .rsplit("::")
        .next()
        .unwrap_or(rust_type)
        .replace(['<', '>', ',', ' ', '&', '*'], "");
    let known = match cleaned.as_str() {
        "i32" => "I32",
        "u32" => "U32",
        "i64" => "I64",
        "u64" => "U64",
        "f32" => "F32",
        "f64" => "F64",
        "bool" => "Bool",
        "str" | "String" => "String",
        _ => "",
    };
    if !known.is_empty() {
        return known.to_string();
    }
    rnx_type_name(&cleaned)
}

fn monomorph_suffix(types: &[String]) -> String {
    types.iter().map(|ty| type_suffix(ty)).collect()
}

fn substitute_signature(signature: &str, params: &[String], types: &[String]) -> String {
    if params.is_empty() {
        return signature.to_string();
    }
    let mut out = String::with_capacity(signature.len());
    let mut rest = signature;
    while !rest.is_empty() {
        let index = rest
            .char_indices()
            .find(|(_, c)| c.is_ascii_alphanumeric() || *c == '_')
            .map(|(i, _)| i);
        let Some(index) = index else {
            out.push_str(rest);
            break;
        };
        out.push_str(&rest[..index]);
        rest = &rest[index..];
        let len = rest
            .char_indices()
            .take_while(|(_, c)| c.is_ascii_alphanumeric() || *c == '_')
            .map(|(i, c)| i + c.len_utf8())
            .last()
            .unwrap_or(0);
        let word = &rest[..len];
        let replacement = params
            .iter()
            .zip(types.iter())
            .find(|(param, _)| word == param.as_str())
            .map(|(_, ty)| ty.as_str());
        out.push_str(replacement.unwrap_or(word));
        rest = &rest[len..];
    }
    out
}

fn parse_signature(signature: &str) -> Option<(Vec<CParam>, Option<ParamKind>)> {
    let body = signature.strip_prefix("fn ")?;
    let open = body.find('(')?;
    let close = body.find(')')?;
    let params_text = &body[open + 1..close];
    let result_text = body[close + 1..]
        .trim_start()
        .strip_prefix("->")
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let mut params = Vec::new();
    if !params_text.trim().is_empty() {
        for part in params_text.split(',') {
            let (name, ty) = part.split_once(':')?;
            let ty = ty.trim();
            let name = name.trim();
            let name = if name == "self" { "handle" } else { name };
            params.push(CParam {
                name: name.to_string(),
                kind: classify(ty)?,
                rust_type: ty.to_string(),
                by_ref: ty.starts_with('&'),
                mutable: ty.starts_with("&mut") || ty.starts_with("*mut"),
            });
        }
    }
    let result = result_text.and_then(classify);
    Some((params, result))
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

fn symbol_path(module: &str, item: &RustItem) -> String {
    let mut segments = module_segments(module, item);
    if let Some(owner) = &item.owner {
        if segments.last() != Some(owner) {
            segments.push(owner.clone());
        }
    }
    segments.join("_")
}

fn wrapper_file_stem(module: &str, item: &RustItem) -> Vec<String> {
    module_segments(module, item)
}

pub fn exports_from_items(
    module: &str,
    items: &[RustItem],
    monomorphs: &[Vec<String>],
) -> (Vec<CExport>, Vec<UnsupportedItem>) {
    exports_from_items_with_promise(module, items, monomorphs, false)
}

pub fn exports_from_items_with_promise(
    module: &str,
    items: &[RustItem],
    monomorphs: &[Vec<String>],
    async_promise: bool,
) -> (Vec<CExport>, Vec<UnsupportedItem>) {
    let mut out = Vec::new();
    let mut unsupported = Vec::new();
    for item in items {
        if item.kind != RustItemKind::Function && item.kind != RustItemKind::Method {
            continue;
        }
        if item.is_async() && !async_promise {
            unsupported.push(UnsupportedItem {
                module_path: wrapper_file_stem(module, item),
                name: item.name.clone(),
                reason: "async functions need an explicit block_on policy".to_string(),
            });
            continue;
        }
        let Some(signature) = &item.signature else {
            continue;
        };
        let concrete_base = match &item.owner {
            Some(owner) => signature.replace("Self", owner),
            None => signature.clone(),
        };
        if !item.is_generic && !is_concrete_signature(&concrete_base) {
            unsupported.push(UnsupportedItem {
                module_path: wrapper_file_stem(module, item),
                name: item.name.clone(),
                reason: "signature uses generic or unresolved types".to_string(),
            });
            continue;
        }
        let variants: Vec<(String, String, String, Vec<Vec<String>>)> = if item.is_generic {
            monomorphs
                .iter()
                .filter(|types| types.len() == item.type_params.len())
                .map(|types| {
                    let suffix = monomorph_suffix(types);
                    (
                        format!("rnx_{}_{}{}", symbol_path(module, item), item.name, suffix),
                        format!("{}::{}::<{}>", call_path(module, item), item.name, types.join(", ")),
                        format!("{}{}", rnx_function_name(&item.name), suffix),
                        vec![types.clone()],
                    )
                })
                .collect()
        } else {
            vec![(
                format!("rnx_{}_{}", symbol_path(module, item), item.name),
                format!("{}::{}", call_path(module, item), item.name),
                rnx_function_name(&item.name),
                vec![Vec::new()],
            )]
        };
        for (symbol, rust_call, rnx_name, substitutions) in variants {
            let concrete = substitute_signature(&concrete_base, &item.type_params, &substitutions[0]);
            let Some((params, result)) = parse_signature(&concrete) else {
                unsupported.push(UnsupportedItem {
                    module_path: wrapper_file_stem(module, item),
                    name: item.name.clone(),
                    reason: format!("signature `{concrete}` uses an unsupported type"),
                });
                continue;
            };
            if !matches!(result, None | Some(ParamKind::Scalar(_)) | Some(ParamKind::Vec(_))) {
                unsupported.push(UnsupportedItem {
                    module_path: wrapper_file_stem(module, item),
                    name: item.name.clone(),
                    reason: "return values must be scalars or owned numeric vectors; borrowed aggregates need explicit marshalling".to_string(),
                });
                continue;
            }
            out.push(CExport {
                symbol,
                rust_call,
                alias: format!("rust{}", capitalize(&rnx_name)),
                rnx_name,
                module_path: wrapper_file_stem(module, item),
                params,
                result,
                doc: item.doc.clone(),
            });
        }
    }
    let mut seen = BTreeSet::new();
    out.retain(|e| seen.insert(e.symbol.clone()));
    out.sort_by(|a, b| a.symbol.cmp(&b.symbol));
    unsupported.sort_by(|a, b| a.module_path.cmp(&b.module_path).then(a.name.cmp(&b.name)));
    (out, unsupported)
}

fn capitalize(word: &str) -> String {
    let mut chars = word.chars();
    match chars.next() {
        None => String::new(),
        Some(first) => first.to_uppercase().collect::<String>() + chars.as_str(),
    }
}

pub fn bridge_c_exports(exports: &[CExport]) -> String {
    if exports.is_empty() {
        return String::new();
    }
    let mut out = String::from("// Generated C ABI exports for rnx wrappers.\n");
    for export in exports {
        let mut args = Vec::new();
        for param in &export.params {
            match &param.kind {
                ParamKind::Scalar(ty) => args.push(format!("{}: {}", param.name, abi_type(*ty))),
                ParamKind::Handle(_) | ParamKind::Slice(_) | ParamKind::Vec(_) => {
                    args.push(format!("{}: i64", param.name))
                }
                ParamKind::Str => {
                    args.push(format!("{}: i64", param.name));
                    args.push(format!("{}_len: i64", param.name));
                }
            }
        }
        let result = export
            .result
            .as_ref()
            .and_then(|kind| match kind {
                ParamKind::Scalar(ty) => Some(*ty),
                ParamKind::Handle(_) | ParamKind::Vec(_) => Some(AbiType::Handle),
                _ => None,
            })
            .map(|ty| format!(" -> {}", abi_type(ty)))
            .unwrap_or_default();
        out.push_str(&format!(
            "#[no_mangle]\npub unsafe extern \"C\" fn {}({}){result} {{\n",
            export.symbol,
            args.join(", ")
        ));
        let mut call_args = Vec::new();
        for param in &export.params {
            match &param.kind {
                ParamKind::Scalar(_) => {
                    if param.rust_type == "bool" {
                        call_args.push(format!("{} != 0", param.name));
                    } else {
                        call_args.push(format!("{} as {}", param.name, param.rust_type));
                    }
                }
                ParamKind::Handle(_) => {
                    if param.by_ref && param.mutable {
                        call_args.push(format!("&mut *(({} as usize) as *mut _)", param.name))
                    } else if param.by_ref {
                        call_args.push(format!("&*(({} as usize) as *const _)", param.name))
                    } else {
                        call_args.push(format!("std::ptr::read(({} as usize) as *const _)", param.name))
                    }
                }
                ParamKind::Str => {
                    let len = format!("{}_len", param.name);
                    call_args.push(format!(
                        "std::str::from_utf8_unchecked(std::slice::from_raw_parts({} as *const u8, {} as usize))",
                        param.name, len
                    ));
                }
                ParamKind::Slice(elem) => call_args.push(buffer_read(elem, &param.name)),
                ParamKind::Vec(elem) => {
                    call_args.push(format!("{}.to_vec()", buffer_read(elem, &param.name)))
                }
            }
        }
        let call = format!("{}({})", export.rust_call, call_args.join(", "));
        let body = match &export.result {
            Some(ParamKind::Scalar(ty)) => format!("    ({call}) as {}\n", abi_type(*ty)),
            Some(ParamKind::Handle(_)) => format!("    (&raw const ({call})) as i64\n"),
            Some(ParamKind::Vec(elem)) => format!(
                "    let value = {call};\n    \
                 let byte_len = value.len() * std::mem::size_of::<{elem}>();\n    \
                 let handle = rnx_bytes_alloc(byte_len as i64);\n    \
                 if handle.is_null() {{ rnx_panic(b\"byte buffer out of memory\\0\".as_ptr(), 25) }}\n    \
                 std::ptr::copy_nonoverlapping(value.as_ptr() as *const u8, rnx_bytes_data(handle), byte_len);\n    \
                 handle as i64\n"
            ),
            _ => String::new(),
        };
        out.push_str(&body);
        out.push_str("}\n\n");
    }
    out
}

fn buffer_view(kind: &ParamKind) -> Option<&'static str> {
    match kind {
        ParamKind::Slice(elem) | ParamKind::Vec(elem) => numeric_view(elem).map(|(_, view)| view),
        _ => None,
    }
}

fn native_result(e: &CExport) -> String {
    e.result
        .as_ref()
        .and_then(|kind| match kind {
            ParamKind::Scalar(ty) => Some(rnx_type(*ty)),
            ParamKind::Handle(_) | ParamKind::Vec(_) => Some("Int"),
            _ => None,
        })
        .map(|ty| format!(": {ty}"))
        .unwrap_or_default()
}

fn rnx_result(e: &CExport) -> String {
    e.result
        .as_ref()
        .and_then(|kind| match kind {
            ParamKind::Scalar(ty) => Some(rnx_type(*ty).to_string()),
            ParamKind::Handle(_) => Some("Int".to_string()),
            ParamKind::Vec(_) => buffer_view(kind).map(|view| view.to_string()),
            _ => None,
        })
        .map(|ty| format!(": {ty}"))
        .unwrap_or_else(|| ": Void".to_string())
}

pub fn buffer_types(e: &CExport) -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    for param in &e.params {
        if let Some(view) = buffer_view(&param.kind) {
            out.insert(view.to_string());
        }
    }
    if let Some(kind) = &e.result {
        if let Some(view) = buffer_view(kind) {
            out.insert(view.to_string());
        }
    }
    out
}

pub fn native_import_line(e: &CExport) -> String {
    let mut params: Vec<String> = Vec::new();
    for param in &e.params {
        match &param.kind {
            ParamKind::Scalar(ty) => params.push(format!("{}: {}", param.name, rnx_type(*ty))),
            ParamKind::Handle(_) | ParamKind::Slice(_) | ParamKind::Vec(_) => {
                params.push(format!("{}: Int", param.name))
            }
            ParamKind::Str => {
                params.push(format!("{}: Int", param.name));
                params.push(format!("{}_len: Int", param.name));
            }
        }
    }
    format!(
        "    fn {}({}){} as {}",
        e.symbol,
        params.join(", "),
        native_result(e),
        e.alias
    )
}

pub fn wrapper_fn_source(e: &CExport) -> String {
    let mut out = String::new();
    if !e.doc.is_empty() {
        out.push_str(&docs_to_rnx(&e.doc));
    }
    let mut params: Vec<String> = Vec::new();
    let mut prelude: Vec<String> = Vec::new();
    let mut args: Vec<String> = Vec::new();
    for param in &e.params {
        match &param.kind {
            ParamKind::Scalar(ty) => {
                params.push(format!("{}: {}", param.name, rnx_type(*ty)));
                args.push(param.name.clone());
            }
            ParamKind::Handle(_) => {
                params.push(format!("{}: Int", param.name));
                args.push(param.name.clone());
            }
            ParamKind::Str => {
                params.push(format!("{}: Int", param.name));
                params.push(format!("{}_len: Int", param.name));
                args.push(param.name.clone());
                args.push(format!("{}_len", param.name));
            }
            ParamKind::Slice(_) | ParamKind::Vec(_) => {
                let view = buffer_view(&param.kind).unwrap_or("UInt8View");
                params.push(format!("{}: {view}", param.name));
                let handle = format!("{}_handle", param.name);
                prelude.push(format!("let {handle}: Int = {}.handle()", param.name));
                args.push(handle);
            }
        }
    }
    let visibility = if buffer_types(e).is_empty() { "export fn" } else { "fn" };
    out.push_str(&format!(
        "{visibility} {}({}){} {{\n",
        e.rnx_name,
        params.join(", "),
        rnx_result(e)
    ));
    for line in &prelude {
        out.push_str(&format!("    {line}\n"));
    }
    let call = format!("{}({})", e.alias, args.join(", "));
    match &e.result {
        None => out.push_str(&format!("    unsafe {{ {call} }}\n")),
        Some(ParamKind::Vec(elem)) => {
            let view = numeric_view(elem).map(|(_, view)| view).unwrap_or("UInt8View");
            out.push_str("    let result = 0\n");
            out.push_str(&format!("    unsafe {{ result = {call} }}\n"));
            out.push_str(&format!("    return {view}.fromHandle(result)\n"));
        }
        Some(_) => {
            let zero = match &e.result {
                Some(ParamKind::Scalar(AbiType::Float)) => "0.0",
                _ => "0",
            };
            out.push_str(&format!("    let result = {zero}\n"));
            out.push_str(&format!("    unsafe {{ result = {call} }}\n"));
            out.push_str("    return result\n");
        }
    }
    out.push_str("}\n\n");
    out
}

pub fn wrapper_rnx_source(exports: &[CExport]) -> String {
    let mut out = String::from("// Generated by rnx from rustdoc JSON. Do not edit.\n");
    let imports: Vec<String> = exports.iter().map(native_import_line).collect();
    if imports.is_empty() {
        return out;
    }
    let mut views: BTreeSet<String> = BTreeSet::new();
    for export in exports {
        views.extend(buffer_types(export));
    }
    if !views.is_empty() {
        out.push_str(&format!(
            "import {{ {} }} from \"@std/bytes\";\n\n",
            views.into_iter().collect::<Vec<_>>().join(", ")
        ));
    }
    out.push_str(&format!(
        "import {{\n{}\n}} from native \"{}\"\n\n",
        imports.join(",\n"),
        crate::rustdep::graph::BRIDGE_CRATE_NAME
    ));
    for export in exports {
        out.push_str(&wrapper_fn_source(export));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item(name: &str, signature: &str, doc: &str) -> RustItem {
        RustItem {
            name: name.to_string(),
            path: Vec::new(),
            owner: None,
            impl_trait: None,
            kind: RustItemKind::Function,
            doc: doc.to_string(),
            signature: Some(signature.to_string()),
            typed_signature: None,
            shape: None,
            is_generic: false,
            is_async: false,
            type_params: Vec::new(),
            fn_type_params: Vec::new(),
            generic_lifetimes: 0,
            impl_bounds: Vec::new(),
            callback_params: std::collections::BTreeMap::new(),
            trait_bounds: std::collections::BTreeMap::new(),
            trait_bound_args: std::collections::BTreeMap::new(),
            trait_impls: std::sync::Arc::new(std::collections::BTreeSet::new()),
            alias_target: None,
            owner_args: Vec::new(),
            rust_def_path: Vec::new(),
            ..Default::default()
        }
    }

    #[test]
    fn lowers_a_documented_function_to_c_and_rnx() {
        let items = vec![item("add_numbers", "fn add_numbers(a: i32, b: i32) -> i32", "Adds two numbers.")];
        let (exports, unsupported) = exports_from_items("probe", &items, &[]);
        assert!(unsupported.is_empty());
        assert_eq!(exports.len(), 1);
        assert_eq!(exports[0].symbol, "rnx_probe_add_numbers");
        assert_eq!(exports[0].rnx_name, "addNumbers");
        let rust = bridge_c_exports(&exports);
        assert!(rust.contains("pub unsafe extern \"C\" fn rnx_probe_add_numbers(a: i64, b: i64) -> i64"));
        assert!(rust.contains("crate::probe::add_numbers(a as i32, b as i32)"));
        let rnx = wrapper_rnx_source(&exports);
        assert!(rnx.contains("fn rnx_probe_add_numbers(a: Int, b: Int): Int as rustAddNumbers"));
        assert!(rnx.contains("/**\n * Adds two numbers.\n */"));
        assert!(rnx.contains("export fn addNumbers(a: Int, b: Int): Int {"));
        assert!(rnx.contains("result = rustAddNumbers(a, b)"));
        assert!(crate::parser::Parser::parse_module(&rnx).is_ok());
    }

    #[test]
    fn preserves_full_module_path() {
        let mut nested = item("layout", "fn layout(text: &str, width: f64) -> i32", "");
        nested.path = vec!["util".to_string(), "belt".to_string(), "layout".to_string()];
        let (exports, _) = exports_from_items("wgpu", &[nested], &[]);
        assert_eq!(exports[0].symbol, "rnx_wgpu_util_belt_layout");
        let rust = bridge_c_exports(&exports);
        assert!(rust.contains("crate::wgpu::util::belt::layout("));
    }

    #[test]
    fn marshals_handles_and_strings() {
        let mut method = item("write_buffer", "fn write_buffer(self: &mut Self, data: &[u8]) -> i32", "");
        method.kind = RustItemKind::Method;
        method.owner = Some("StagingBelt".to_string());
        method.path = vec!["util".to_string()];
        let (exports, unsupported) = exports_from_items("wgpu", &[method], &[]);
        assert!(unsupported.is_empty());
        let rust = bridge_c_exports(&exports);
        assert!(rust.contains("crate::wgpu::util::StagingBelt::write_buffer("));
        assert!(rust.contains("rnx_bytes_data(data as *mut u8) as *const u8"));
        assert!(rust.contains("rnx_bytes_len(data as *mut u8)"));
        let rnx = wrapper_rnx_source(&exports);
        assert!(rnx.contains("import { UInt8View } from \"@std/bytes\";"));
        assert!(rnx.contains("fn writeBuffer(handle: Int, data: UInt8View): Int {"));
        assert!(rnx.contains("let data_handle: Int = data.handle()"));
        assert!(crate::parser::Parser::parse_module(&rnx).is_ok());
    }

    #[test]
    fn receiver_mutability_is_preserved_in_c_exports() {
        let mut shared = item("poll", "fn poll(self: &Self) -> i32", "");
        shared.kind = RustItemKind::Method;
        shared.owner = Some("Loop".to_string());
        let (exports, unsupported) = exports_from_items("probe", &[shared], &[]);
        assert!(unsupported.is_empty(), "{unsupported:?}");
        let rust = bridge_c_exports(&exports);
        assert!(rust.contains("&*((handle as usize) as *const _)"), "{rust}");
        assert!(!rust.contains("&mut *((handle as usize)"), "{rust}");

        let mut exclusive = item("poll", "fn poll(self: &mut Self) -> i32", "");
        exclusive.kind = RustItemKind::Method;
        exclusive.owner = Some("Loop".to_string());
        let (exports, unsupported) = exports_from_items("probe", &[exclusive], &[]);
        assert!(unsupported.is_empty(), "{unsupported:?}");
        let rust = bridge_c_exports(&exports);
        assert!(rust.contains("&mut *((handle as usize) as *mut _)"), "{rust}");
    }

    #[test]
    fn legacy_vec_result_returns_a_typed_view() {
        let items = vec![item("values", "fn values() -> Vec<f64>", "")];
        let (exports, unsupported) = exports_from_items("probe", &items, &[]);
        assert!(unsupported.is_empty());
        let rust = bridge_c_exports(&exports);
        assert!(rust.contains("rnx_bytes_alloc(byte_len as i64)"));
        assert!(rust.contains("std::mem::size_of::<f64>()"));
        let rnx = wrapper_rnx_source(&exports);
        assert!(rnx.contains("fn values(): Float64View {"));
        assert!(rnx.contains("return Float64View.fromHandle(result)"));
        assert!(crate::parser::Parser::parse_module(&rnx).is_ok());
    }

    #[test]
    fn void_functions_declare_a_c_abi_return_type() {
        let (exports, _) = exports_from_items("probe", &[item("reset", "fn reset()", "")], &[]);
        let rnx = wrapper_rnx_source(&exports);
        assert!(rnx.contains("export fn reset(): Void {"));
        assert!(crate::parser::Parser::parse_module(&rnx).is_ok());
    }

    #[test]
    fn reports_unsupported_items() {
        let mut async_fn = item("is_ready", "fn is_ready() -> bool", "");
        async_fn.is_async = true;
        let (exports, unsupported) = exports_from_items("probe", &[async_fn], &[]);
        assert!(exports.is_empty());
        assert_eq!(unsupported[0].reason, "async functions need an explicit block_on policy");
    }

    #[test]
    fn monomorphizes_native_generics_with_stable_names() {
        let mut generic = item("scale", "fn scale(value: T, by: i32) -> T", "Scales a value.");
        generic.is_generic = true;
        generic.type_params = vec!["T".to_string()];
        let monomorphs = vec![vec!["i32".to_string()], vec!["f64".to_string()]];
        let (exports, _) = exports_from_items("probe", &[generic], &monomorphs);
        let names: Vec<&str> = exports.iter().map(|e| e.rnx_name.as_str()).collect();
        assert_eq!(names, vec!["scaleF64", "scaleI32"]);
        let rust = bridge_c_exports(&exports);
        assert!(rust.contains("crate::probe::scale::<i32>(value as i32, by as i32)"));
        let rnx = wrapper_rnx_source(&exports);
        assert!(rnx.contains("export fn scaleI32(value: Int, by: Int): Int {"));
        assert_eq!(exports_from_items("probe", &[], &monomorphs).0.len(), 0);
    }

    #[test]
    fn skips_unsupported_signatures() {
        let items = vec![item("no_sig", "not-a-signature", "")];
        let (exports, unsupported) = exports_from_items("probe", &items, &[]);
        assert!(exports.is_empty());
        assert_eq!(unsupported.len(), 1);
    }

    #[test]
    fn type_suffix_is_deterministic() {
        assert_eq!(type_suffix("i32"), "I32");
        assert_eq!(type_suffix("f64"), "F64");
        assert_eq!(type_suffix("std::string::String"), "String");
        assert_eq!(type_suffix("Vec<T>"), "VecT");
    }
}
