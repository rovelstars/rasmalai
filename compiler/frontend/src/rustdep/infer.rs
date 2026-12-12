use crate::ast::{ClassMember, Decl, Expr, FnBody, Module, Spanned, Stmt, Type};
use crate::parser::Parser;
use crate::rustdep::docs::{RnxTy, RustItem, TraitDef, TypeShape, rnx_function_name, rnx_type_name};
use diagnostics::{Code, Diagnostic, Span};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

fn declared_type_params(item: &RustItem) -> &[String] {
    match &item.shape {
        Some(TypeShape::Struct { type_params, .. } | TypeShape::Enum { type_params, .. })
            if !type_params.is_empty() =>
        {
            type_params
        }
        _ => &item.type_params,
    }
}

fn call_key(name: &str) -> String {
    name.chars().filter(|c| *c != '_').flat_map(char::to_lowercase).collect()
}

fn all_type_params(item: &RustItem) -> Vec<String> {
    declared_type_params(item).iter().chain(item.fn_type_params.iter()).cloned().collect()
}

fn binding_params(item: &RustItem) -> &[String] {
    if item.owner.is_some() && !item.fn_type_params.is_empty() {
        &item.fn_type_params
    } else {
        declared_type_params(item)
    }
}

fn is_generic_source(item: &RustItem) -> bool {
    !declared_type_params(item).is_empty() || item.is_generic || !item.fn_type_params.is_empty()
}

fn is_concrete_rust_type(name: &str) -> bool {
    if name.len() == 1 {
        return name.as_bytes()[0].is_ascii_lowercase() || name == "_";
    }
    !matches!(name, "T" | "U" | "P" | "S" | "F" | "G" | "R" | "K" | "V" | "E")
}

const SUFFIX_TYPES: [(&str, &str); 8] = [
    ("I32", "i32"), ("I64", "i64"), ("U32", "u32"), ("U64", "u64"),
    ("F64", "f64"), ("F32", "f32"), ("String", "String"), ("Bool", "bool"),
];

fn suffix_type(name: &str) -> Option<String> {
    SUFFIX_TYPES
        .iter()
        .find(|(suffix, _)| name.ends_with(suffix))
        .map(|(_, ty)| ty.to_string())
}

fn unsuffixed_name(name: &str) -> &str {
    for (suffix, _) in SUFFIX_TYPES {
        if name.len() > suffix.len() && name.ends_with(suffix) {
            return &name[..name.len() - suffix.len()];
        }
    }
    name
}

/// Monomorph tuples for the Rust dependencies, inferred from rustdoc JSON.
///
/// Defaults and trait bounds with named implementors contribute to the same
/// sorted set. Scalar parameters without a default are filled in from rnx call
/// sites by `infer_from_rnx_sources`.
fn is_nameable_default(name: &str) -> bool {
    if !is_concrete_rust_type(name) {
        return false;
    }
    !name.contains("::")
        || name.starts_with("std::")
        || name.starts_with("core::")
        || name.starts_with("alloc::")
}

pub fn infer_monomorphs(
    defaults: &BTreeMap<String, BTreeMap<String, Vec<String>>>,
    items: &BTreeMap<String, Vec<RustItem>>,
) -> BTreeMap<String, Vec<Vec<String>>> {
    let mut out = BTreeMap::new();
    let modules: BTreeSet<String> = defaults.keys().chain(items.keys()).cloned().collect();
    for module in modules {
        let mut tuples: BTreeSet<Vec<String>> = BTreeSet::new();
        if let Some(entry) = defaults.get(&module) {
            for tuple in entry.values() {
                if tuple.iter().all(|name| is_nameable_default(name)) {
                    tuples.insert(tuple.clone());
                }
            }
        }
        let module_items = items.get(&module).map(Vec::as_slice).unwrap_or(&[]);
        if !tuples.is_empty() {
            out.insert(module, tuples.into_iter().collect());
            continue;
        }
        let public_types: BTreeSet<String> = module_items
            .iter()
            .filter(|item| {
                item.owner.is_none()
                    && item.reachable
                    && matches!(
                        item.kind,
                        crate::rustdep::docs::RustItemKind::Struct
                            | crate::rustdep::docs::RustItemKind::Enum
                    )
            })
            .map(|item| item.name.clone())
            .collect();
        let mut impls_by_trait: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
        let mut impls: BTreeSet<(String, String)> = BTreeSet::new();
        let mut seen_impl_arcs: BTreeSet<usize> = BTreeSet::new();
        for item in module_items {
            if !seen_impl_arcs.insert(std::sync::Arc::as_ptr(&item.trait_impls) as usize) {
                continue;
            }
            for pair in item.trait_impls.iter() {
                impls.insert(pair.clone());
                impls_by_trait.entry(pair.0.clone()).or_default().insert(pair.1.clone());
            }
        }
        let mut bound_sets: BTreeSet<Vec<String>> = BTreeSet::new();
        for item in module_items {
            for (_, traits) in &item.impl_bounds {
                let filtered: Vec<String> = traits
                    .iter()
                    .filter(|name| !matches!(name.as_str(), "Send" | "Sync"))
                    .cloned()
                    .collect();
                if !filtered.is_empty() {
                    bound_sets.insert(filtered);
                }
            }
        }
        for traits in bound_sets {
            let mut candidates: BTreeSet<String> = BTreeSet::new();
            for trait_name in &traits {
                if let Some(types) = impls_by_trait.get(trait_name) {
                    for ty in types {
                        candidates.insert(ty.clone());
                    }
                }
            }
            candidates.retain(|ty| {
                *ty != "*"
                    && public_types.contains(ty)
                    && !matches!(
                        ty.as_str(),
                        "i32" | "i64" | "u32" | "u64" | "f32" | "f64" | "bool" | "String"
                    )
                    && traits.iter().all(|req| impls.contains(&(req.clone(), ty.clone())))
            });
            if candidates.len() == 1 {
                if let Some(ty) = candidates.into_iter().next() {
                    tuples.insert(vec![ty]);
                }
            }
        }
        out.insert(module, tuples.into_iter().collect());
    }
    out
}

struct CallSiteContext<'a> {
    named: &'a BTreeSet<String>,
    opaque_paths: &'a BTreeMap<String, String>,
    owner_paths: BTreeMap<(String, String), String>,
    imports: BTreeMap<String, String>,
    items: &'a BTreeMap<String, Vec<RustItem>>,
}

type Bindings = BTreeMap<String, String>;

fn owner_path(ctx: &CallSiteContext<'_>, module: &str, name: &str) -> Option<String> {
    ctx.owner_paths.get(&(module.to_string(), name.to_string())).cloned()
}

fn any_owner_path(ctx: &CallSiteContext<'_>, name: &str) -> Option<String> {
    ctx.owner_paths
        .iter()
        .find(|((_, item_name), _)| item_name == name)
        .map(|(_, path)| path.clone())
}

fn rnx_type_arg(ty: &Type, ctx: &CallSiteContext<'_>) -> Option<String> {
    let name = ty.path.last()?;
    match name.as_str() {
        "Int" | "Int32" => Some("i32".to_string()),
        "Int8" => Some("i8".to_string()),
        "Int16" => Some("i16".to_string()),
        "Int64" => Some("i64".to_string()),
        "UInt8" | "Byte" => Some("u8".to_string()),
        "UInt16" => Some("u16".to_string()),
        "UInt" | "UInt32" => Some("u32".to_string()),
        "UInt64" => Some("u64".to_string()),
        "Float" | "Float32" => Some("f64".to_string()),
        "Float64" => Some("f64".to_string()),
        "String" => Some("String".to_string()),
        "Bool" => Some("bool".to_string()),
        "Char" => Some("char".to_string()),
        other if ctx.opaque_paths.contains_key(other) => Some(ctx.opaque_paths[other].clone()),
        other if ctx.named.contains(other) => Some(other.to_string()),
        _ => None,
    }
}

fn rnx_type_to_rust(ty: &Type, ctx: &CallSiteContext<'_>) -> Option<String> {
    let name = ty.path.last()?;
    let base = ctx
        .opaque_paths
        .get(name)
        .cloned()
        .or_else(|| any_owner_path(ctx, name))?;
    if ty.args.is_empty() {
        return Some(base);
    }
    let args: Vec<String> = ty.args.iter().filter_map(|arg| rnx_type_arg(arg, ctx)).collect();
    (args.len() == ty.args.len()).then(|| format!("{base}<{}>", args.join(", ")))
}

fn literal_type(expr: &Expr) -> Option<String> {
    match expr {
        Expr::Int(_) => Some("i32".to_string()),
        Expr::Float(_) => Some("f64".to_string()),
        Expr::Bool(_) => Some("bool".to_string()),
        Expr::Interp(_) => Some("String".to_string()),
        _ => None,
    }
}

type Observed = BTreeMap<String, BTreeSet<Vec<String>>>;
type Annotations = BTreeMap<String, Vec<String>>;

fn call_arg_types(
    type_args: &[Type],
    args: &[crate::ast::CallArg],
    ctx: &CallSiteContext<'_>,
    bindings: &Bindings,
) -> Vec<String> {
    let mut types: Vec<String> = type_args.iter().filter_map(|ty| rnx_type_arg(ty, ctx)).collect();
    for arg in args.iter().skip(types.len()) {
        let ty = match &arg.value.node {
            Expr::Ident(name) => bindings.get(name).cloned(),
            other => literal_type(other),
        };
        if let Some(ty) = ty {
            types.push(ty);
        }
    }
    types
}

fn call_result_type(
    expr: &Expr,
    ctx: &CallSiteContext<'_>,
    bindings: &Bindings,
) -> Option<String> {
    match expr {
        Expr::New { target, type_args, args } => {
            let base = ctx.opaque_paths.get(target).cloned()
                .or_else(|| any_owner_path(ctx, target))?;
            let types = call_arg_types(type_args, args, ctx, bindings);
            Some(if types.is_empty() { base } else { format!("{base}<{}>", types.join(", ")) })
        }
        Expr::Call { callee, type_args, args, .. } => {
            if let Expr::Member { base, field } = &callee.node {
                if matches!(field.as_str(), "unwrap" | "expect") {
                    return call_result_type(&base.node, ctx, bindings);
                }
            }
            let (target, owner) = match &callee.node {
                Expr::Ident(name) => (Some(name.as_str()), None),
                Expr::Member { base, field } => (
                    Some(field.as_str()),
                    match &base.node {
                        Expr::Ident(name) => Some(name.as_str()),
                        _ => None,
                    },
                ),
                _ => (None, None),
            };
            let target = target?;
            if let Some(owner) = owner {
                if let Some(path) = ctx.opaque_paths.get(owner) {
                    return Some(path.clone());
                }
            }
            let key = call_key(target);
            let preferred = owner
                .and_then(|name| ctx.imports.get(name))
                .or_else(|| ctx.imports.get(target));
            let found = preferred
                .and_then(|module| {
                    ctx.items.get(module).and_then(|items| {
                        items
                            .iter()
                            .find(|item| {
                                call_key(&rnx_function_name(&item.name)) == key
                                    && owner.is_none_or(|owner| {
                                        item.owner
                                            .as_deref()
                                            .is_some_and(|o| call_key(o) == call_key(owner))
                                    })
                            })
                            .map(|item| (module.as_str(), item))
                    })
                })
                .or_else(|| {
                    ctx.items.iter().find_map(|(module, module_items)| {
                        module_items
                            .iter()
                            .find(|item| {
                                call_key(&rnx_function_name(&item.name)) == key
                                    && owner.is_none_or(|owner| {
                                        item.owner
                                            .as_deref()
                                            .is_some_and(|o| call_key(o) == call_key(owner))
                                    })
                            })
                            .map(|item| (module.as_str(), item))
                    })
                })
            .or_else(|| {
                ctx.items.iter().find_map(|(module, module_items)| {
                    module_items
                        .iter()
                        .find(|item| call_key(&rnx_function_name(&item.name)) == key)
                        .map(|item| (module.as_str(), item))
                })
            })?;
            let (module, found) = found;
            let base = found
                .owner
                .as_deref()
                .and_then(|owner| owner_path(ctx, module, owner))
                .or_else(|| owner_path(ctx, module, target))?;
            let types = call_arg_types(type_args, args, ctx, bindings);
            if types.is_empty() {
                if let Some(result) = found.typed_signature.as_ref().and_then(|sig| sig.result.as_ref())
                    && let RnxTy::Named { path, args: result_args } = result
                    && result_args.is_empty()
                    && let Some(name) = path.last()
                    && (name != "Self")
                {
                    if let Some(path) = ctx.owner_paths.get(&(module.to_string(), name.clone())) {
                        return Some(path.clone());
                    }
                    if let Some(path) = ctx.opaque_paths.get(name) {
                        return Some(path.clone());
                    }
                }
                return Some(base);
            }
            Some(format!("{base}<{}>", types.join(", ")))
        }
        _ => None,
    }
}

fn collect_expr(
    expr: &Expr,
    ctx: &CallSiteContext<'_>,
    annotations: &mut Annotations,
    bindings: &mut Bindings,
    out: &mut Observed,
) {
    match expr {
        Expr::New { target, type_args, args } => {
            let mut types = call_arg_types(type_args, args, ctx, bindings);
            if let Some(ty) = suffix_type(target) {
                types.push(ty.clone());
                out.entry(unsuffixed_name(target).to_string()).or_default().insert(vec![ty]);
            }
            if !types.is_empty() {
                out.entry(target.clone()).or_default().insert(types);
            }
            for arg in args {
                collect_expr(&arg.value.node, ctx, annotations, bindings, out);
            }
        }
        Expr::Call { callee, type_args, args, .. } => {
            let (target, receiver) = match &callee.node {
                Expr::Ident(name) => (Some(name.clone()), None),
                Expr::Member { base, field } => {
                    let receiver = match &base.node {
                        Expr::Ident(name) => Some(name.clone()),
                        _ => None,
                    };
                    (Some(field.clone()), receiver)
                }
                _ => (None, None),
            };
            if let Some(target) = target {
                if let Some(ty) = suffix_type(&target) {
                    out.entry(unsuffixed_name(&target).to_string()).or_default().insert(vec![ty]);
                }
                let types = call_arg_types(type_args, args, ctx, bindings);
                if !types.is_empty() {
                    if let Some(prefix) = receiver.and_then(|name| annotations.get(&name).cloned()) {
                        let mut combined = prefix;
                        combined.extend(types.iter().cloned());
                        out.entry(target).or_default().insert(combined);
                    } else {
                        out.entry(target.clone()).or_default().insert(types.clone());
                    }
                }
            }
            collect_expr(&callee.node, ctx, annotations, bindings, out);
            for arg in args {
                collect_expr(&arg.value.node, ctx, annotations, bindings, out);
            }
        }
        Expr::Cast { expr, .. } => collect_expr(&expr.node, ctx, annotations, bindings, out),
        Expr::Binary { lhs, rhs, .. } => {
            collect_expr(&lhs.node, ctx, annotations, bindings, out);
            collect_expr(&rhs.node, ctx, annotations, bindings, out);
        }
        Expr::Unary { rhs, .. } | Expr::Postfix { expr: rhs, .. } => {
            collect_expr(&rhs.node, ctx, annotations, bindings, out)
        }
        Expr::Ternary { cond, then, otherwise } => {
            collect_expr(&cond.node, ctx, annotations, bindings, out);
            collect_expr(&then.node, ctx, annotations, bindings, out);
            collect_expr(&otherwise.node, ctx, annotations, bindings, out);
        }
        Expr::Coalesce { lhs, rhs } => {
            collect_expr(&lhs.node, ctx, annotations, bindings, out);
            collect_expr(&rhs.node, ctx, annotations, bindings, out);
        }
        Expr::Array(items) => {
            for item in items {
                collect_expr(&item.expr.node, ctx, annotations, bindings, out);
            }
        }
        Expr::Record(items) => {
            for item in items {
                collect_expr(&item.value().node, ctx, annotations, bindings, out);
            }
        }
        Expr::MapLiteral(items) => {
            for item in items {
                collect_expr(&item.value().node, ctx, annotations, bindings, out);
            }
        }
        Expr::Index { base, index } => {
            collect_expr(&base.node, ctx, annotations, bindings, out);
            collect_expr(&index.node, ctx, annotations, bindings, out);
        }
        Expr::Member { base, .. } | Expr::OptChain { base, .. } => {
            collect_expr(&base.node, ctx, annotations, bindings, out)
        }
        Expr::OptCall { base, args, .. } => {
            collect_expr(&base.node, ctx, annotations, bindings, out);
            for arg in args {
                collect_expr(&arg.value.node, ctx, annotations, bindings, out);
            }
        }
        _ => {}
    }
}

fn collect_stmt(
    stmt: &Stmt,
    ctx: &CallSiteContext<'_>,
    annotations: &mut Annotations,
    bindings: &mut Bindings,
    out: &mut Observed,
) {
    match stmt {
        Stmt::Expr(expr) => collect_expr(&expr.node, ctx, annotations, bindings, out),
        Stmt::Var { name, ty, value, .. } => {
            if let Some(args) = ty.as_ref().map(|ty| {
                ty.args.iter().filter_map(|arg| rnx_type_arg(arg, ctx)).collect::<Vec<_>>()
            }) {
                if !args.is_empty() {
                    annotations.insert(name.clone(), args);
                }
            }
            if let Some(ty) = ty.as_ref().and_then(|ty| rnx_type_to_rust(ty, ctx)) {
                bindings.insert(name.clone(), ty);
            }
            if let Some(ty) = call_result_type(&value.node, ctx, bindings) {
                bindings.insert(name.clone(), ty);
            }
            collect_expr(&value.node, ctx, annotations, bindings, out);
        }
        Stmt::Assign { target, value, .. } => {
            collect_expr(&target.node, ctx, annotations, bindings, out);
            collect_expr(&value.node, ctx, annotations, bindings, out);
        }
        Stmt::If { cond, then, otherwise } => {
            if let crate::ast::IfCond::Expr(expr) = cond {
                collect_expr(&expr.node, ctx, annotations, bindings, out);
            }
            collect_stmts(&then.stmts, ctx, annotations, bindings, out);
            if let Some(otherwise) = otherwise {
                match otherwise {
                    crate::ast::Else::Block(block) => {
                        collect_stmts(&block.stmts, ctx, annotations, bindings, out)
                    }
                    crate::ast::Else::If(stmt) => {
                        collect_stmt(&stmt.node, ctx, annotations, bindings, out)
                    }
                }
            }
        }
        Stmt::While { cond, body } | Stmt::DoWhile { cond, body } => {
            collect_expr(&cond.node, ctx, annotations, bindings, out);
            collect_stmts(&body.stmts, ctx, annotations, bindings, out);
        }
        Stmt::For { iter, body, .. } => {
            collect_expr(&iter.node, ctx, annotations, bindings, out);
            collect_stmts(&body.stmts, ctx, annotations, bindings, out);
        }
        Stmt::Return(value) => {
            if let Some(value) = value {
                collect_expr(&value.node, ctx, annotations, bindings, out);
            }
        }
        _ => {}
    }
}

fn collect_stmts(
    stmts: &[crate::ast::Spanned<Stmt>],
    ctx: &CallSiteContext<'_>,
    annotations: &mut Annotations,
    bindings: &mut Bindings,
    out: &mut Observed,
) {
    for stmt in stmts {
        collect_stmt(&stmt.node, ctx, annotations, bindings, out);
    }
}

fn collect_module(
    module: &Module,
    ctx: &CallSiteContext<'_>,
    annotations: &mut Annotations,
    bindings: &mut Bindings,
    out: &mut Observed,
) {
    for decl in &module.decls {
        match &decl.node {
            Decl::Fn(f) => match &f.body {
                FnBody::Block(block) => collect_stmts(&block.stmts, ctx, annotations, bindings, out),
                FnBody::Expr(expr) => collect_expr(&expr.node, ctx, annotations, bindings, out),
            },
            Decl::Class { members, .. } | Decl::Struct { members, .. } | Decl::Trait { members, .. } => {
                for member in members {
                    match &member.node {
                        ClassMember::Method(f) => match &f.body {
                            FnBody::Block(block) => {
                                collect_stmts(&block.stmts, ctx, annotations, bindings, out)
                            }
                            FnBody::Expr(expr) => {
                                collect_expr(&expr.node, ctx, annotations, bindings, out)
                            }
                        },
                        ClassMember::Init { body, .. } | ClassMember::OnReload { body, .. } => {
                            collect_stmts(&body.stmts, ctx, annotations, bindings, out)
                        }
                        _ => {}
                    }
                }
            }
            Decl::Const { value, .. } => collect_expr(&value.node, ctx, annotations, bindings, out),
            Decl::Stmt(stmt) => collect_stmt(&stmt.node, ctx, annotations, bindings, out),
            _ => {}
        }
    }
}

fn rnx_files(root: &Path, out: &mut Vec<PathBuf>, visited: &mut BTreeSet<PathBuf>) {
    let Ok(canonical) = std::fs::canonicalize(root) else { return };
    if !visited.insert(canonical) {
        return;
    }
    let Ok(entries) = std::fs::read_dir(root) else { return };
    let mut paths: Vec<_> = entries.flatten().map(|entry| entry.path()).collect();
    paths.sort();
    for path in paths {
        let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        if name == ".rnx-cache" || name == "target" || name == "node_modules" || name == ".git" {
            continue;
        }
        let Ok(meta) = std::fs::symlink_metadata(&path) else { continue };
        let is_dir = if meta.file_type().is_symlink() {
            std::fs::canonicalize(&path).is_ok_and(|target| target.is_dir())
        } else {
            meta.is_dir()
        };
        if is_dir {
            rnx_files(&path, out, visited);
        } else if path.extension().is_some_and(|ext| ext == "rnx") {
            out.push(path);
        }
    }
}

type GenericBounds = (Vec<String>, Vec<(String, Vec<String>)>);

fn check_binding_args(
    target: &str,
    type_args: &[Type],
    span: Span,
    generics: &BTreeMap<String, GenericBounds>,
    named: &BTreeSet<String>,
    file: &Path,
    out: &mut Vec<Diagnostic>,
) {
    let Some((params, bounds)) = generics.get(&call_key(target)) else { return };
    for (slot, ty) in type_args.iter().enumerate() {
        let Some(arg) = ty.path.last() else { continue };
        if matches!(
            arg.as_str(),
            "Int" | "Int32" | "Int64" | "UInt" | "UInt32" | "UInt64"
                | "Float" | "Float32" | "Float64" | "String" | "Bool" | "Void"
        ) || named.contains(arg)
        {
            continue;
        }
        let param = params.get(slot).cloned().unwrap_or_else(|| format!("T{slot}"));
        let bound = bounds
            .iter()
            .find(|(p, _)| p == &param)
            .map(|(_, traits)| traits.join(" + "))
            .unwrap_or_else(|| "a lowerable rnx type".to_string());
        let mut diagnostic = Diagnostic::new(
            Code::E108,
            format!("cannot bind type parameter `{param}` to `{arg}` at this call; bound is `{bound}`"),
        )
        .with_file(file.to_path_buf());
        if let Some(span) = Span::new(span.start, span.end) {
            diagnostic = diagnostic.with_span(span);
        }
        out.push(diagnostic);
    }
}

fn check_binding_expr(
    expr: &Spanned<Expr>,
    generics: &BTreeMap<String, GenericBounds>,
    named: &BTreeSet<String>,
    file: &Path,
    out: &mut Vec<Diagnostic>,
) {
    match &expr.node {
        Expr::New { target, type_args, args } => {
            check_binding_args(target, type_args, expr.span, generics, named, file, out);
            for arg in args {
                check_binding_expr(&arg.value, generics, named, file, out);
            }
        }
        Expr::Call { callee, type_args, args, trailing } => {
            let target = match &callee.node {
                Expr::Ident(name) => Some(name.as_str()),
                Expr::Member { field, .. } => Some(field.as_str()),
                _ => None,
            };
            if let Some(target) = target {
                check_binding_args(target, type_args, expr.span, generics, named, file, out);
            }
            check_binding_expr(callee, generics, named, file, out);
            for arg in args {
                check_binding_expr(&arg.value, generics, named, file, out);
            }
            if let Some(block) = trailing {
                check_binding_stmts(&block.stmts, generics, named, file, out);
            }
        }
        Expr::Cast { expr: inner, .. }
        | Expr::Unary { rhs: inner, .. }
        | Expr::Postfix { expr: inner, .. }
        | Expr::Member { base: inner, .. }
        | Expr::OptChain { base: inner, .. }
        | Expr::TupleGet { base: inner, .. }
        | Expr::Is { base: inner, .. }
        | Expr::Await(inner)
        | Expr::Propagate(inner) => check_binding_expr(inner, generics, named, file, out),
        Expr::Binary { lhs, rhs, .. } | Expr::Coalesce { lhs, rhs } => {
            check_binding_expr(lhs, generics, named, file, out);
            check_binding_expr(rhs, generics, named, file, out);
        }
        Expr::Ternary { cond, then, otherwise } => {
            check_binding_expr(cond, generics, named, file, out);
            check_binding_expr(then, generics, named, file, out);
            check_binding_expr(otherwise, generics, named, file, out);
        }
        Expr::Range { lo, hi, .. } => {
            check_binding_expr(lo, generics, named, file, out);
            check_binding_expr(hi, generics, named, file, out);
        }
        Expr::Index { base, index } => {
            check_binding_expr(base, generics, named, file, out);
            check_binding_expr(index, generics, named, file, out);
        }
        Expr::Array(items) => {
            for item in items {
                check_binding_expr(&item.expr, generics, named, file, out);
            }
        }
        Expr::Tuple(items) => {
            for item in items {
                check_binding_expr(item, generics, named, file, out);
            }
        }
        Expr::Record(items) => {
            for item in items {
                check_binding_expr(item.value(), generics, named, file, out);
            }
        }
        Expr::MapLiteral(items) => {
            for item in items {
                check_binding_expr(item.value(), generics, named, file, out);
            }
        }
        Expr::OptCall { base, args, .. } => {
            check_binding_expr(base, generics, named, file, out);
            for arg in args {
                check_binding_expr(&arg.value, generics, named, file, out);
            }
        }
        Expr::Interp(parts) => {
            for part in parts {
                if let crate::ast::InterpPart::Expr(inner) = part {
                    check_binding_expr(inner, generics, named, file, out);
                }
            }
        }
        Expr::Macro { args, .. } => {
            for arg in args {
                check_binding_expr(arg, generics, named, file, out);
            }
        }
        Expr::Closure { params, body, .. } => {
            for param in params {
                if let Some(value) = &param.default {
                    check_binding_expr(value, generics, named, file, out);
                }
            }
            check_binding_body(body, generics, named, file, out);
        }
        Expr::UnsafeBlock(block) => check_binding_stmts(&block.stmts, generics, named, file, out),
        Expr::Switch { scrutinee, cases, default } => {
            check_binding_expr(scrutinee, generics, named, file, out);
            for case in cases {
                if let Some(guard) = &case.guard {
                    check_binding_expr(guard, generics, named, file, out);
                }
                check_binding_switch_body(&case.body, generics, named, file, out);
            }
            if let Some(default) = default {
                check_binding_switch_body(default, generics, named, file, out);
            }
        }
        _ => {}
    }
}

fn check_binding_switch_body(
    body: &crate::ast::SwitchExprBody,
    generics: &BTreeMap<String, GenericBounds>,
    named: &BTreeSet<String>,
    file: &Path,
    out: &mut Vec<Diagnostic>,
) {
    match body {
        crate::ast::SwitchExprBody::Expr(expr) => check_binding_expr(expr, generics, named, file, out),
        crate::ast::SwitchExprBody::Block(block) => check_binding_stmts(&block.stmts, generics, named, file, out),
    }
}

fn check_binding_body(
    body: &FnBody,
    generics: &BTreeMap<String, GenericBounds>,
    named: &BTreeSet<String>,
    file: &Path,
    out: &mut Vec<Diagnostic>,
) {
    match body {
        FnBody::Block(block) => check_binding_stmts(&block.stmts, generics, named, file, out),
        FnBody::Expr(expr) => check_binding_expr(expr, generics, named, file, out),
    }
}

fn check_binding_stmts(
    stmts: &[Spanned<Stmt>],
    generics: &BTreeMap<String, GenericBounds>,
    named: &BTreeSet<String>,
    file: &Path,
    out: &mut Vec<Diagnostic>,
) {
    for stmt in stmts {
        check_binding_stmt(stmt, generics, named, file, out);
    }
}

fn check_binding_stmt(
    stmt: &Spanned<Stmt>,
    generics: &BTreeMap<String, GenericBounds>,
    named: &BTreeSet<String>,
    file: &Path,
    out: &mut Vec<Diagnostic>,
) {
    match &stmt.node {
        Stmt::Expr(expr)
        | Stmt::Assert(expr)
        | Stmt::Throw(Some(expr))
        | Stmt::Spread { value: expr, .. } => check_binding_expr(expr, generics, named, file, out),
        Stmt::Var { value, .. }
        | Stmt::DestructureTuple { value, .. }
        | Stmt::DestructureRecord { value, .. }
        | Stmt::DestructureArray { value, .. } => check_binding_expr(value, generics, named, file, out),
        Stmt::Assign { target, value, .. } => {
            check_binding_expr(target, generics, named, file, out);
            check_binding_expr(value, generics, named, file, out);
        }
        Stmt::If { cond, then, otherwise } => {
            match cond {
                crate::ast::IfCond::Expr(expr) => check_binding_expr(expr, generics, named, file, out),
                crate::ast::IfCond::Let { value, .. } => check_binding_expr(value, generics, named, file, out),
            }
            check_binding_stmts(&then.stmts, generics, named, file, out);
            match otherwise {
                Some(crate::ast::Else::Block(block)) => check_binding_stmts(&block.stmts, generics, named, file, out),
                Some(crate::ast::Else::If(stmt)) => check_binding_stmt(stmt, generics, named, file, out),
                None => {}
            }
        }
        Stmt::For { iter, body, .. } | Stmt::While { cond: iter, body } => {
            check_binding_expr(iter, generics, named, file, out);
            check_binding_stmts(&body.stmts, generics, named, file, out);
        }
        Stmt::DoWhile { body, cond } => {
            check_binding_stmts(&body.stmts, generics, named, file, out);
            check_binding_expr(cond, generics, named, file, out);
        }
        Stmt::Switch { scrutinee, cases, default } => {
            check_binding_expr(scrutinee, generics, named, file, out);
            for case in cases {
                if let Some(guard) = &case.guard {
                    check_binding_expr(guard, generics, named, file, out);
                }
                check_binding_stmts(&case.body, generics, named, file, out);
            }
            if let Some(default) = default {
                check_binding_stmts(default, generics, named, file, out);
            }
        }
        Stmt::Return(Some(expr)) => check_binding_expr(expr, generics, named, file, out),
        Stmt::Defer(block) | Stmt::UnsafeBlock(block) => check_binding_stmts(&block.stmts, generics, named, file, out),
        Stmt::Slot { body, .. } => check_binding_stmts(&body.stmts, generics, named, file, out),
        Stmt::Guard { value, otherwise, .. } => {
            check_binding_expr(value, generics, named, file, out);
            check_binding_stmts(&otherwise.stmts, generics, named, file, out);
        }
        Stmt::Try { body, catch, finally } => {
            check_binding_stmts(&body.stmts, generics, named, file, out);
            if let Some((_, block)) = catch {
                check_binding_stmts(&block.stmts, generics, named, file, out);
            }
            if let Some(block) = finally {
                check_binding_stmts(&block.stmts, generics, named, file, out);
            }
        }
        _ => {}
    }
}

fn check_binding_module(
    module: &Module,
    generics: &BTreeMap<String, GenericBounds>,
    named: &BTreeSet<String>,
    file: &Path,
    out: &mut Vec<Diagnostic>,
) {
    for decl in &module.decls {
        match &decl.node {
            Decl::Fn(f) => check_binding_body(&f.body, generics, named, file, out),
            Decl::Class { members, .. }
            | Decl::Struct { members, .. }
            | Decl::Trait { members, .. }
            | Decl::Interface { members, .. }
            | Decl::Extension { members, .. } => {
                for member in members {
                    match &member.node {
                        ClassMember::Method(f) => check_binding_body(&f.body, generics, named, file, out),
                        ClassMember::Field(field) => {
                            if let Some(value) = &field.value {
                                check_binding_expr(value, generics, named, file, out);
                            }
                        }
                        ClassMember::Init { body, .. } | ClassMember::OnReload { body, .. } | ClassMember::Deinit(body) => {
                            check_binding_stmts(&body.stmts, generics, named, file, out);
                        }
                    }
                }
            }
            Decl::Const { value, .. } => check_binding_expr(value, generics, named, file, out),
            Decl::ExportDefault(value) => check_binding_expr(&value.expr, generics, named, file, out),
            Decl::Stmt(stmt) => check_binding_stmt(stmt, generics, named, file, out),
            _ => {}
        }
    }
}

pub fn rejected_rust_items(
    items: &BTreeMap<String, Vec<RustItem>>,
    traits: &BTreeMap<String, Vec<TraitDef>>,
    monomorphs: &BTreeMap<String, Vec<Vec<String>>>,
    used: Option<&BTreeSet<String>>,
) -> Vec<Diagnostic> {
    rejected_rust_items_with_promise(items, traits, monomorphs, used, false)
}

pub fn rejected_rust_items_with_promise(
    items: &BTreeMap<String, Vec<RustItem>>,
    traits: &BTreeMap<String, Vec<TraitDef>>,
    monomorphs: &BTreeMap<String, Vec<Vec<String>>>,
    used: Option<&BTreeSet<String>>,
    async_promise: bool,
) -> Vec<Diagnostic> {
    let mut out = Vec::new();
    for (module, module_items) in items {
        let module_traits = traits.get(module).map(Vec::as_slice).unwrap_or(&[]);
        let tuples = monomorphs.get(module).map(Vec::as_slice).unwrap_or(&[]);
        let lowered = crate::rustdep::abi::lower_module_with_promise(module, module_items, module_traits, tuples, async_promise, false);
        let untyped: Vec<RustItem> = module_items
            .iter()
            .filter(|item| item.typed_signature.is_none())
            .cloned()
            .collect();
        let (legacy, _) = crate::rustdep::wrapper::exports_from_items_with_promise(module, &untyped, tuples, async_promise);
        let used_items: BTreeSet<String> = lowered
            .fns
            .iter()
            .filter(|f| used.is_none_or(|symbols| symbols.contains(&f.symbol)))
            .map(|f| f.rnx_name.clone())
            .chain(
                legacy
                    .iter()
                    .filter(|f| used.is_none_or(|symbols| symbols.contains(&f.symbol)))
                    .map(|f| f.rnx_name.clone()),
            )
            .collect();
        for item in module_items {
            let rnx_name = rnx_function_name(&item.name);
            if used.is_some() && !used_items.contains(&rnx_name) && !used_items.iter().any(|name| {
                name.strip_prefix(&rnx_name).is_some_and(|suffix| {
                    suffix.chars().next().is_some_and(|c| c.is_ascii_uppercase() || c.is_ascii_digit())
                })
            }) {
                continue;
            }
            let qualified = if module.is_empty() {
                item.name.clone()
            } else {
                format!("{module}::{}", item.name)
            };
            if item.is_async && !async_promise {
                out.push(
                    Diagnostic::new(
                        Code::E108,
                        format!("Rust async fn `{qualified}` cannot be wrapped in rnx; provide a synchronous or blocking Rust wrapper instead"),
                    )
                    .with_hint(format!(
                        "block on the future inside Rust and expose a plain fn for rnx to call"
                    )),
                );
                continue;
            }
        }
    }
    out
}

/// Checks explicit generic arguments at call sites against the bounds
/// recorded in rustdoc JSON. A type that is neither a supported scalar nor a
/// named Rust item produces a diagnostic that names the call site, the type
/// parameter, and the bound it must satisfy.
pub fn check_call_site_bindings(
    root: &Path,
    items: &BTreeMap<String, Vec<RustItem>>,
) -> Vec<Diagnostic> {
    check_call_site_bindings_with_opaques(root, items, &BTreeMap::new())
}

pub fn check_call_site_bindings_with_opaques(
    root: &Path,
    items: &BTreeMap<String, Vec<RustItem>>,
    opaque_paths: &BTreeMap<String, String>,
) -> Vec<Diagnostic> {
    let mut out = Vec::new();
    let mut generics: BTreeMap<String, GenericBounds> = BTreeMap::new();
    let mut named: BTreeSet<String> = opaque_paths.keys().cloned().collect();
    for module_items in items.values() {
        for item in module_items {
            named.insert(item.name.clone());
            let params = binding_params(item);
            if !params.is_empty() {
                generics.insert(call_key(&rnx_function_name(&item.name)), (params.to_vec(), item.impl_bounds.clone()));
            }
        }
    }
    let mut files = Vec::new();
    let mut visited = BTreeSet::new();
    rnx_files(root, &mut files, &mut visited);
    for file in files {
        let Ok(source) = std::fs::read_to_string(&file) else { continue };
        if let Ok(module) = Parser::parse_module_all(&source) {
            check_binding_module(&module, &generics, &named, &file, &mut out);
        }
    }
    out
}

fn observed_for_item(item: &RustItem, observed: &Observed) -> BTreeSet<Vec<String>> {
    let key = call_key(&rnx_function_name(&item.name));
    let mut out = observed.get(&key).cloned().unwrap_or_default();
    let raw_key = call_key(&item.name);
    if raw_key != key {
        if let Some(extra) = observed.get(&raw_key) {
            out.extend(extra.iter().cloned());
        }
    }
    out
}

fn ty_mentions_param(ty: &RnxTy, param: &str) -> bool {
    match ty {
        RnxTy::Named { path, .. } => path.len() == 1 && path[0] == param,
        RnxTy::Slice(inner) | RnxTy::Vec(inner) | RnxTy::Option(inner) | RnxTy::Future(inner)
        | RnxTy::Iterator(inner) | RnxTy::Array(inner, _) | RnxTy::Ref { inner, .. }
        | RnxTy::Ptr { inner, .. } => ty_mentions_param(inner, param),
        RnxTy::Result(ok, err) => ty_mentions_param(ok, param) || ty_mentions_param(err, param),
        RnxTy::Tuple(items) => items.iter().any(|item| ty_mentions_param(item, param)),
        RnxTy::Assoc { self_ty, trait_args, args, .. } => {
            ty_mentions_param(self_ty, param)
                || trait_args.iter().any(|arg| ty_mentions_param(arg, param))
                || args.iter().any(|arg| ty_mentions_param(arg, param))
        }
        RnxTy::ImplTrait { traits, target, .. } => traits.iter().flat_map(|b| b.args.iter()).any(|arg| ty_mentions_param(arg, param)) || ty_mentions_param(target, param),
        _ => false,
    }
}

fn symbolic_bound_index(item: &RustItem, ty: &RnxTy) -> Option<usize> {
    let RnxTy::Named { path, args } = ty else { return None };
    if path.len() != 1 || !args.is_empty() {
        return None;
    }
    all_type_params(item).iter().position(|param| param == &path[0])
}

fn trait_keyed_call_site_tuples(
    items: &BTreeMap<String, Vec<RustItem>>,
    observed: &Observed,
) -> BTreeMap<String, Vec<Vec<String>>> {
    let mut by_trait: BTreeMap<String, BTreeSet<Vec<String>>> = BTreeMap::new();
    for module_items in items.values() {
        for item in module_items {
            if item.trait_bounds.is_empty() {
                continue;
            }
            let params = all_type_params(item);
            let candidates = observed_for_item(item, observed);
            for (param, trait_names) in &item.trait_bounds {
              for trait_name in trait_names {
                let Some(args) = item.trait_bound_args.get(&(param.clone(), trait_name.clone())) else { continue };
                for arg in args {
                    let Some(index) = symbolic_bound_index(item, arg) else { continue };
                    for tuple in candidates.iter().filter(|tuple| tuple.len() == params.len()) {
                        let Some(value) = tuple.get(index) else { continue };
                        if is_concrete_rust_type(value) && !params.contains(value) {
                            by_trait.entry(trait_name.clone()).or_default().insert(tuple.clone());
                        }
                    }
                }
              }
            }
        }
    }
    by_trait.into_iter().map(|(name, tuples)| (name, tuples.into_iter().collect())).collect()
}

/// Adds tuples bound at rnx call sites: explicit type arguments, scalar
/// argument literals, and type annotations on a method receiver. Tuples are
/// matched to the full arity of a generic item, including both the owner and
/// the method type parameters of a generic impl. Existing tuples from rustdoc
/// defaults win at the same arity, except for items whose foreign-trait bound
/// needs a call-site binding, so call sites only fill gaps otherwise.
pub fn infer_from_rnx_sources(
    root: &Path,
    items: &BTreeMap<String, Vec<RustItem>>,
    result: BTreeMap<String, Vec<Vec<String>>>,
) -> BTreeMap<String, Vec<Vec<String>>> {
    infer_from_rnx_sources_with_opaques(root, items, result, &BTreeMap::new())
}

/// Like `infer_from_rnx_sources`, but also treats configured `opaquePaths` as
/// concrete Rust types. This lets a local binding such as
/// `let reader = BufReader.create(file)` bind a generic parameter at a later
/// call site (`Decoder.newWav(reader)`).
pub fn infer_from_rnx_sources_with_opaques(
    root: &Path,
    items: &BTreeMap<String, Vec<RustItem>>,
    mut result: BTreeMap<String, Vec<Vec<String>>>,
    opaque_paths: &BTreeMap<String, String>,
) -> BTreeMap<String, Vec<Vec<String>>> {
    let mut named: BTreeSet<String> = items.values().flatten().map(|item| item.name.clone()).collect();
    named.extend(opaque_paths.keys().cloned());
    let mut owner_paths = BTreeMap::new();
    for (module, module_items) in items {
        for item in module_items {
            if !matches!(
                item.kind,
                crate::rustdep::docs::RustItemKind::Struct | crate::rustdep::docs::RustItemKind::Enum
            ) {
                continue;
            }
            let path = if !item.path.is_empty() { &item.path } else { &item.rust_def_path };
            if !path.is_empty() {
                owner_paths
                    .entry((module.clone(), item.name.clone()))
                    .or_insert_with(|| path.join("::"));
            }
        }
    }
    let mut imports = BTreeMap::new();
    let mut files = Vec::new();
    let mut visited = BTreeSet::new();
    rnx_files(root, &mut files, &mut visited);
    let infer_workers = std::thread::available_parallelism().map(|n| n.get()).unwrap_or(4);
    let parse_batch = |files: &[PathBuf]| -> Vec<Option<crate::ast::Module>> {
        let parse_one = |file: &PathBuf| -> Option<crate::ast::Module> {
            let source = std::fs::read_to_string(file).ok()?;
            Parser::parse_module_all(&source).ok()
        };
        if infer_workers > 1 && files.len() >= 4 {
            use rayon::prelude::*;
            files.par_iter().map(parse_one).collect()
        } else {
            files.iter().map(parse_one).collect()
        }
    };
    let mut parsed_files: Vec<(PathBuf, crate::ast::Module)> = Vec::new();
    fn absorb(
        files: &[PathBuf],
        modules: Vec<Option<crate::ast::Module>>,
        parsed_files: &mut Vec<(PathBuf, crate::ast::Module)>,
        imports: &mut BTreeMap<String, String>,
    ) {
        for (file, module) in files.iter().zip(modules) {
            let Some(module) = module else { continue };
            for decl in &module.decls {
                if let crate::ast::Decl::Import(import) = &decl.node
                    && let crate::ast::ImportSource::Module(source) = &import.source
                {
                    match &import.clause {
                        crate::ast::ImportClause::Named(specs) | crate::ast::ImportClause::DefaultAndNamed(_, specs) => {
                            for spec in specs {
                                imports.insert(spec.alias.clone().unwrap_or_else(|| spec.name.clone()), source.clone());
                            }
                        }
                        crate::ast::ImportClause::Default(name) => {
                            imports.insert(name.clone(), source.clone());
                        }
                        _ => {}
                    }
                }
            }
            parsed_files.push((file.clone(), module));
        }
    }
    absorb(&files, parse_batch(&files), &mut parsed_files, &mut imports);
    let dep_sources: BTreeSet<String> = imports.values().cloned().collect();
    for source in &dep_sources {
        if let Some(dir) = crate::fetch::local_override_dir(source, root) {
            let mut dep_files = Vec::new();
            rnx_files(&dir, &mut dep_files, &mut visited);
            absorb(&dep_files, parse_batch(&dep_files), &mut parsed_files, &mut imports);
        }
    }
    let ctx = CallSiteContext {
        named: &named,
        opaque_paths,
        owner_paths,
        imports,
        items,
    };
    let mut raw_observed: Observed = BTreeMap::new();
    let mut annotations = BTreeMap::new();
    let mut bindings = BTreeMap::new();
    for (_, module) in &parsed_files {
        collect_module(module, &ctx, &mut annotations, &mut bindings, &mut raw_observed);
    }
    let observed: Observed = raw_observed
        .into_iter()
        .map(|(name, tuples)| (call_key(&name), tuples))
        .collect();
    let hints: BTreeMap<String, BTreeSet<Vec<String>>> = observed
        .iter()
        .filter(|(name, _)| !name.is_empty())
        .map(|(name, tuples)| (name.clone(), tuples.clone()))
        .collect();
    crate::rustdep::abi::set_call_site_hints(hints);
    let trait_call_sites = trait_keyed_call_site_tuples(items, &observed);
    let module_entries: Vec<(&String, &Vec<RustItem>)> = items.iter().collect();
    let compute_module = |(module, module_items): &(&String, &Vec<RustItem>)| -> (String, Vec<Vec<String>>) {
        let module: &String = module;
        let module_items: &Vec<RustItem> = module_items;
        let mut tuples: BTreeSet<Vec<String>> = result
            .get(module)
            .cloned()
            .unwrap_or_default()
            .into_iter()
            .collect();
        let had_defaults = !tuples.is_empty();
        let initial_tuples = tuples.clone();
        let module_type_names: BTreeSet<String> = module_items
            .iter()
            .flat_map(|item| {
                let mut names = vec![item.name.clone()];
                if let Some(owner) = &item.owner {
                    names.push(owner.clone());
                }
                names
            })
            .collect();
        let plausible = |tuple: &[String]| {
            tuple.iter().all(|elem| {
                let base = elem.split('<').next().unwrap_or(elem);
                let last = base.rsplit("::").next().unwrap_or(base);
                module_type_names.contains(last)
                    || elem.starts_with("std::")
                    || elem.starts_with("core::")
                    || elem.starts_with("alloc::")
                    || matches!(
                        elem.as_str(),
                        "i8" | "i16" | "i32" | "i64" | "isize" | "u8" | "u16" | "u32" | "u64"
                            | "usize" | "f32" | "f64" | "bool" | "char" | "String" | "Unit" | "()"
                    )
            })
        };
        let owner_matches = |item: &RustItem, tuple: &[String]| -> bool {
            let Some(owner) = &item.owner else { return true };
            if item.type_params.is_empty() {
                let _ = tuple;
                return true;
            }
            let seeded: Vec<&Vec<String>> = initial_tuples
                .iter()
                .filter(|seeded| seeded.len() == item.type_params.len())
                .collect();
            if seeded.is_empty() {
                return true;
            }
            let owner_key = call_key(&rnx_type_name(owner));
            let observed_owner: Vec<&Vec<String>> = observed
                .get(&owner_key)
                .into_iter()
                .flat_map(|found| found.iter().filter(|candidate| candidate.len() == item.type_params.len()))
                .collect();
            let all_seeds: Vec<&Vec<String>> = seeded.iter().chain(observed_owner.iter()).cloned().collect();
            if all_seeds.is_empty() {
                return true;
            }
            all_seeds.iter().any(|seed| {
                tuple.iter().take(item.type_params.len()).eq(seed.iter())
            })
        };
        for item in module_items.iter().filter(|item| is_generic_source(item)) {
            let params = all_type_params(item);
            let arity = params.len();
            let trait_binding_needed = item.trait_bounds.values().any(|names| {
                names.iter().any(|name| trait_call_sites.get(name).is_some_and(|found| {
                    found.iter().any(|tuple| tuple.len() == arity)
                }))
            });
            if arity == 0 || (had_defaults && !trait_binding_needed && tuples.iter().any(|tuple| tuple.len() == arity)) {
                continue;
            }
            let candidates = observed_for_item(item, &observed);
            let mut owner_tuples: BTreeSet<Vec<String>> = initial_tuples
                .iter()
                .filter(|tuple| tuple.len() == item.type_params.len())
                .cloned()
                .collect();
            if item.owner.is_some() && item.type_params.is_empty() {
                owner_tuples.insert(Vec::new());
            }
            if let Some(owner) = &item.owner {
                let owner_key = call_key(&rnx_type_name(owner));
                if let Some(found) = observed.get(&owner_key) {
                    owner_tuples.extend(
                        found.iter().filter(|tuple| tuple.len() == item.type_params.len()).cloned(),
                    );
                }
            }
            for tuple in candidates {
                if tuple.len() == arity {
                    let owner_bound_by_args = item.typed_signature.as_ref().is_some_and(|sig| {
                        sig.params.iter().any(|(_, ty)| {
                            item.type_params.iter().any(|param| ty_mentions_param(ty, param))
                        })
                    });
                    if (item.owner.is_none()
                        || !item.fn_type_params.is_empty()
                        || item.typed_signature.is_none()
                        || owner_bound_by_args)
                        && plausible(&tuple)
                        && (tuple.len() != arity || owner_matches(item, &tuple))
                    {
                        tuples.insert(tuple);
                    }
                } else if !item.fn_type_params.is_empty() && tuple.len() == item.fn_type_params.len() {
                    for owner in &owner_tuples {
                        let mut combined = owner.clone();
                        combined.extend(tuple.iter().cloned());
                        if combined.len() == arity && plausible(&combined) {
                            tuples.insert(combined);
                        }
                    }
                }
            }
        }
        (
            module.clone(),
            tuples
                .into_iter()
                .filter(|tuple| tuple.iter().all(|name| is_concrete_rust_type(name)))
                .collect(),
        )
    };
    let computed: Vec<(String, Vec<Vec<String>>)> = if infer_workers > 1 && module_entries.len() >= 4 {
        use rayon::prelude::*;
        module_entries.par_iter().map(compute_module).collect()
    } else {
        module_entries.iter().map(compute_module).collect()
    };
    for (module, tuples) in computed {
        result.insert(module, tuples);
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rustdep::docs::FnSig;

    #[test]
    fn inferred_tuples_are_deduplicated_and_sorted() {
        let mut defaults = BTreeMap::new();
        let mut items = BTreeMap::new();
        items.insert("parley".to_string(), Vec::new());
        let mut entry = BTreeMap::new();
        entry.insert("LayoutContext".to_string(), vec!["i32".to_string()]);
        entry.insert("RangedBuilder".to_string(), vec!["i32".to_string()]);
        entry.insert("Counter".to_string(), vec!["f64".to_string()]);
        defaults.insert("parley".to_string(), entry);
        let inferred = infer_monomorphs(&defaults, &items);
        assert_eq!(inferred["parley"], vec![vec!["f64".to_string()], vec!["i32".to_string()]]);
    }

    #[test]
    fn bound_with_named_implementor_contributes_that_type() {
        let items = BTreeMap::new();
        let defaults = BTreeMap::new();
        let inferred = infer_monomorphs(&defaults, &items);
        assert!(inferred.is_empty());
    }

    #[test]
    fn defaults_win_over_bound_derived_implementors() {
        let item = crate::rustdep::docs::RustItem {
            name: "Layout".to_string(),
            typed_signature: None,
            shape: None,
            path: vec!["parley".to_string()],
            owner: None,
            impl_trait: None,
            kind: crate::rustdep::docs::RustItemKind::Struct,
            doc: String::new(),
            signature: None,
            is_generic: true,
            is_async: false,
            type_params: vec!["T".to_string()],
            fn_type_params: Vec::new(),
            generic_lifetimes: 0,
            impl_bounds: vec![("T".to_string(), vec!["Copy".to_string()])],
            callback_params: BTreeMap::new(),
            trait_bounds: BTreeMap::new(),
            trait_bound_args: BTreeMap::new(),
            trait_impls: std::sync::Arc::new(BTreeSet::from([(
                "Copy".to_string(),
                "Tree".to_string(),
            )])),
            alias_target: None,
            owner_args: Vec::new(),
            rust_def_path: Vec::new(),
            ..Default::default()
        };
        let items = BTreeMap::from([("parley".to_string(), vec![item])]);
        let mut defaults = BTreeMap::new();
        let mut entry = BTreeMap::new();
        entry.insert("Layout".to_string(), vec!["i32".to_string()]);
        defaults.insert("parley".to_string(), entry);
        let inferred = infer_monomorphs(&defaults, &items);
        assert_eq!(inferred["parley"], vec![vec!["i32".to_string()]]);
    }

    #[test]
    fn unresolvable_call_site_argument_names_parameter_and_bound() {
        let dir = crate::scratch::dir("infer-diagnostic");
        std::fs::write(
            dir.join("main.rnx"),
            "import { Counting } from \"probe\"\nfn Main(): Int {\n    let value = new Counting<MissingType>(1)\n    return 0\n}\n",
        )
        .unwrap();
        let mut items = BTreeMap::new();
        items.insert(
            "probe".to_string(),
            vec![crate::rustdep::docs::RustItem {
                name: "Counting".to_string(),
                typed_signature: None,
                shape: None,
                path: vec!["probe".to_string()],
                owner: None,
                impl_trait: None,
                kind: crate::rustdep::docs::RustItemKind::Function,
                doc: String::new(),
                signature: None,
                is_generic: true,
                is_async: false,
                type_params: vec!["T".to_string()],
                fn_type_params: Vec::new(),
                generic_lifetimes: 0,
                impl_bounds: vec![("T".to_string(), vec!["Copy".to_string(), "Add".to_string()])],
                callback_params: BTreeMap::new(),
                trait_bounds: BTreeMap::new(),
                trait_bound_args: BTreeMap::new(),
                trait_impls: std::sync::Arc::new(BTreeSet::new()),
                alias_target: None,
                owner_args: Vec::new(),
                rust_def_path: Vec::new(),
                ..Default::default()
            }],
        );
        let diagnostics = check_call_site_bindings(&dir, &items);
        assert_eq!(diagnostics.len(), 1, "{diagnostics:?}");
        let message = &diagnostics[0].message;
        assert!(message.contains("type parameter `T`"), "{message}");
        assert!(message.contains("`MissingType`"), "{message}");
        assert!(message.contains("Copy + Add"), "{message}");
    }

    #[test]
    fn rnx_call_sites_contribute_their_type_arguments() {
        let dir = crate::scratch::dir("infer-from-rnx");
        std::fs::write(
            dir.join("main.rnx"),
            "import { Counting } from \"probe\"\nfn Main(): Int {\n    let a = new Counting<Int32>(1)\n    let b = new Counting(2.5)\n    return 0\n}\n",
        )
        .unwrap();
        let mut module_items = BTreeMap::new();
        module_items.insert(
            "probe".to_string(),
            vec![crate::rustdep::docs::RustItem {
                name: "Counting".to_string(),
                typed_signature: None,
                shape: None,
                path: vec!["probe".to_string()],
                owner: None,
                impl_trait: None,
                kind: crate::rustdep::docs::RustItemKind::Function,
                doc: String::new(),
                signature: None,
                is_generic: true,
                is_async: false,
                type_params: vec!["T".to_string()],
                fn_type_params: Vec::new(),
                generic_lifetimes: 0,
                impl_bounds: Vec::new(),
                callback_params: BTreeMap::new(),
                trait_bounds: BTreeMap::new(),
                trait_bound_args: BTreeMap::new(),
                trait_impls: std::sync::Arc::new(BTreeSet::new()),
                alias_target: None,
                owner_args: Vec::new(),
                rust_def_path: Vec::new(),
                ..Default::default()
            }],
        );
        let inferred = infer_from_rnx_sources(&dir, &module_items, BTreeMap::new());
        assert_eq!(inferred["probe"], vec![vec!["f64".to_string()], vec!["i32".to_string()]]);
    }

    #[test]
    fn suffixed_call_names_bind_their_monomorph_to_the_base_item() {
        let dir = crate::scratch::dir("infer-suffixed-call");
        std::fs::write(
            dir.join("main.rnx"),
            "export fn main(): Int {\n    let a = scaleI32(6, 7)\n    let b = scaleF64(1.5, 2.0)\n    return a\n}\n",
        )
        .unwrap();
        let items = BTreeMap::from([(
            "probe".to_string(),
            vec![crate::rustdep::docs::RustItem {
                name: "scale".to_string(),
                is_generic: true,
                type_params: vec!["T".to_string()],
                kind: crate::rustdep::docs::RustItemKind::Function,
                ..Default::default()
            }],
        )]);
        let inferred = infer_from_rnx_sources(&dir, &items, BTreeMap::new());
        let tuples = inferred.get("probe").map(Vec::as_slice).unwrap_or(&[]);
        assert!(tuples.contains(&vec!["i32".to_string()]), "missing i32: {tuples:?}");
        assert!(tuples.contains(&vec!["f64".to_string()]), "missing f64: {tuples:?}");
    }

    #[test]
    fn literal_globals_do_not_bind_unrelated_trait_bounds() {
        let dir = crate::scratch::dir("infer-literal-bound-gap");
        std::fs::write(
            dir.join("main.rnx"),
            "export fn main(): Int {\n    let value = 2.5\n    let count = 7\n    return 0\n}\n",
        )
        .unwrap();
        let items = BTreeMap::from([(
            "probe".to_string(),
            vec![crate::rustdep::docs::RustItem {
                name: "from_read".to_string(),
                is_generic: true,
                type_params: vec!["T".to_string()],
                impl_bounds: vec![("T".to_string(), vec!["Read".to_string()])],
                kind: crate::rustdep::docs::RustItemKind::Function,
                ..Default::default()
            }],
        )]);
        let inferred = infer_from_rnx_sources(&dir, &items, BTreeMap::new());
        let tuples = inferred.get("probe").map(Vec::as_slice).unwrap_or(&[]);
        assert!(
            !tuples.iter().any(|tuple| tuple.iter().any(|ty| ty == "f64" || ty == "f32" || ty == "i64" || ty == "i32")),
            "literal types leaked into a Read-bound generic: {tuples:?}"
        );
    }

    fn decoder_like_items() -> BTreeMap<String, Vec<crate::rustdep::docs::RustItem>> {
        use crate::rustdep::docs::RustItemKind;
        let decoder = crate::rustdep::docs::RustItem {
            name: "Decoder".to_string(),
            shape: Some(crate::rustdep::docs::TypeShape::Struct {
                type_params: vec!["R".to_string()],
                fields: Vec::new(),
                all_public: true,
            }),
            path: vec!["rodio".into(), "decoder".into(), "Decoder".into()],
            kind: RustItemKind::Struct,
            is_generic: true,
            type_params: vec!["R".to_string()],
            ..Default::default()
        };
        let new_wav = crate::rustdep::docs::RustItem {
            name: "new_wav".to_string(),
            path: vec!["rodio".into(), "decoder".into(), "Decoder".into()],
            owner: Some("Decoder".to_string()),
            kind: RustItemKind::Method,
            type_params: vec!["R".to_string()],
            ..Default::default()
        };
        let player = crate::rustdep::docs::RustItem {
            name: "Player".to_string(),
            path: vec!["rodio".into(), "player".into(), "Player".into()],
            kind: RustItemKind::Struct,
            ..Default::default()
        };
        let append = crate::rustdep::docs::RustItem {
            name: "append".to_string(),
            path: vec!["rodio".into(), "player".into(), "Player".into()],
            owner: Some("Player".to_string()),
            kind: RustItemKind::Method,
            fn_type_params: vec!["S".to_string()],
            trait_bounds: BTreeMap::from([("S".to_string(), vec!["Source".to_string()])]),
            ..Default::default()
        };
        BTreeMap::from([(
            "rodio".to_string(),
            vec![decoder, new_wav, player, append],
        )])
    }

    fn decoder_opaque_paths() -> BTreeMap<String, String> {
        BTreeMap::from([
            ("File".to_string(), "std::fs::File".to_string()),
            (
                "BufReader".to_string(),
                "std::io::BufReader<std::fs::File>".to_string(),
            ),
        ])
    }

    #[test]
    fn local_bindings_and_opaque_paths_bind_generic_call_sites() {
        let dir = crate::scratch::dir("infer-opaque-bindings");
        std::fs::write(
            dir.join("main.rnx"),
            "import { File, BufReader, Decoder, Player } from \"rodio\"\n\
             fn Main(): Int {\n\
                 let file = File.open(\"tone.wav\").unwrap()\n\
                 let reader = BufReader.create(file)\n\
                 let d = Decoder.newWav(reader)\n\
                 let p = Player.connectNew(0)\n\
                 p.append(d)\n\
                 return 0\n\
             }\n",
        )
        .unwrap();
        let inferred = infer_from_rnx_sources_with_opaques(
            &dir,
            &decoder_like_items(),
            BTreeMap::new(),
            &decoder_opaque_paths(),
        );
        let decoder = "rodio::decoder::Decoder<std::io::BufReader<std::fs::File>>".to_string();
        let reader = "std::io::BufReader<std::fs::File>".to_string();
        assert_eq!(inferred["rodio"], vec![vec![decoder], vec![reader]]);
    }

    #[test]
    fn dependency_package_sources_feed_call_site_inference() {
        let base = crate::scratch::dir("infer-dep-scan");
        let vendor = base.join("vendor");
        let dep = vendor.join("dep-pkg").join("src");
        std::fs::create_dir_all(&dep).unwrap();
        std::fs::write(
            vendor.join("dep-pkg").join("Project.config"),
            "export default { project: { name: \"dep-pkg\", version: \"0.1.0\" } }\n",
        )
        .unwrap();
        std::fs::write(
            dep.join("lib.rnx"),
            "import { File, BufReader, Decoder, Player } from \"rodio\"\n\
             fn go(): Int {\n\
                 let file = File.open(\"tone.wav\").unwrap()\n\
                 let reader = BufReader.create(file)\n\
                 let d = Decoder.newWav(reader)\n\
                 let p = Player.connectNew(0)\n\
                 p.append(d)\n\
                 return 0\n\
             }\n",
        )
        .unwrap();
        let root = base.join("root");
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(
            root.join("main.rnx"),
            "import { go } from \"dep-pkg\"\nfn Main(): Int { return go() }\n",
        )
        .unwrap();
        let previous = std::env::var(crate::fetch::LOCAL_VENDOR_ENV).ok();
        unsafe { std::env::set_var(crate::fetch::LOCAL_VENDOR_ENV, &vendor) };
        let inferred = infer_from_rnx_sources_with_opaques(
            &root,
            &decoder_like_items(),
            BTreeMap::new(),
            &decoder_opaque_paths(),
        );
        match previous {
            Some(value) => unsafe { std::env::set_var(crate::fetch::LOCAL_VENDOR_ENV, value) },
            None => unsafe { std::env::remove_var(crate::fetch::LOCAL_VENDOR_ENV) },
        }
        let decoder = "rodio::decoder::Decoder<std::io::BufReader<std::fs::File>>".to_string();
        let reader = "std::io::BufReader<std::fs::File>".to_string();
        assert_eq!(inferred["rodio"], vec![vec![decoder], vec![reader]]);
    }

    #[test]
    fn no_arg_method_call_binds_the_let_variable_type() {
        use crate::rustdep::docs::RustItemKind;
        let dir = crate::scratch::dir("infer-noarg-binding");
        std::fs::write(
            dir.join("main.rnx"),
            "fn Main(el: ActiveEventLoop): Int {\n\
                 let owned = el.ownedDisplayHandle()\n\
                 return consume(owned)\n\
             }\n",
        )
        .unwrap();
        let event_loop = crate::rustdep::docs::RustItem {
            name: "ActiveEventLoop".to_string(),
            path: vec!["winit".into(), "event_loop".into(), "ActiveEventLoop".into()],
            kind: RustItemKind::Struct,
            ..Default::default()
        };
        let owned_method = crate::rustdep::docs::RustItem {
            name: "owned_display_handle".to_string(),
            path: vec!["winit".into(), "event_loop".into(), "ActiveEventLoop".into()],
            owner: Some("ActiveEventLoop".to_string()),
            kind: RustItemKind::Method,
            typed_signature: Some(crate::rustdep::docs::FnSig {
                params: Vec::new(),
                result: Some(RnxTy::Named {
                    path: vec!["OwnedDisplayHandle".to_string()],
                    args: Vec::new(),
                }),
            }),
            ..Default::default()
        };
        let owned_handle = crate::rustdep::docs::RustItem {
            name: "OwnedDisplayHandle".to_string(),
            path: vec!["winit".into(), "event_loop".into(), "OwnedDisplayHandle".into()],
            kind: RustItemKind::Struct,
            ..Default::default()
        };
        let items = BTreeMap::from([("winit".to_string(), vec![event_loop, owned_method, owned_handle])]);
        let _ = infer_from_rnx_sources(&dir, &items, BTreeMap::new());
        let hints = crate::rustdep::abi::call_site_hints_snapshot();
        let tuples = hints.get("consume").expect("consume hint recorded");
        assert!(
            tuples.iter().any(|tuple| tuple.iter().any(|ty| ty.ends_with("OwnedDisplayHandle"))),
            "{tuples:?}"
        );
        crate::rustdep::abi::set_call_site_hints(BTreeMap::new());
    }

    #[test]
    fn specialized_constructor_binding_feeds_trait_method_monomorph() {
        let dir = crate::scratch::dir("infer-specialized-binding");
        std::fs::write(
            dir.join("main.rnx"),
            "import { BufReader, DecoderBufReaderFile, Player } from \"rodio\"\n\
             fn Main(): Int {\n\
                 let reader = BufReader.create(0)\n\
                 let d = DecoderBufReaderFile.newWav(reader).unwrap()\n\
                 let p = Player.connectNew(0)\n\
                 p.append(d)\n\
                 return 0\n\
             }\n",
        )
        .unwrap();
        let inferred = infer_from_rnx_sources_with_opaques(
            &dir,
            &decoder_like_items(),
            BTreeMap::new(),
            &decoder_opaque_paths(),
        );
        let decoder = "rodio::decoder::Decoder<std::io::BufReader<std::fs::File>>".to_string();
        let reader = "std::io::BufReader<std::fs::File>".to_string();
        assert_eq!(inferred["rodio"], vec![vec![decoder], vec![reader]]);
    }

    #[test]
    fn opaque_names_are_accepted_as_explicit_type_arguments() {
        let dir = crate::scratch::dir("infer-opaque-type-arg");
        std::fs::write(
            dir.join("main.rnx"),
            "import { BufReader, Decoder } from \"rodio\"\n\
             fn Main(): Int {\n\
                 let d = new Decoder<BufReader>(0)\n\
                 return 0\n\
             }\n",
        )
        .unwrap();
        let diagnostics = check_call_site_bindings_with_opaques(
            &dir,
            &decoder_like_items(),
            &decoder_opaque_paths(),
        );
        assert!(diagnostics.is_empty(), "{diagnostics:?}");
    }

    fn counting_item() -> crate::rustdep::docs::RustItem {
        crate::rustdep::docs::RustItem {
            name: "Counting".to_string(),
            typed_signature: None,
            shape: Some(crate::rustdep::docs::TypeShape::Struct {
                type_params: vec!["T".to_string()],
                fields: Vec::new(),
                all_public: true,
            }),
            path: vec!["probe".to_string()],
            owner: None,
            impl_trait: None,
            kind: crate::rustdep::docs::RustItemKind::Function,
            doc: String::new(),
            signature: None,
            is_generic: false,
            is_async: false,
            type_params: Vec::new(),
            fn_type_params: Vec::new(),
            generic_lifetimes: 0,
            impl_bounds: vec![("T".to_string(), vec!["Copy".to_string(), "Add".to_string()])],
            callback_params: BTreeMap::new(),
            trait_bounds: BTreeMap::new(),
            trait_bound_args: BTreeMap::new(),
            trait_impls: std::sync::Arc::new(BTreeSet::new()),
            alias_target: None,
            owner_args: Vec::new(),
            rust_def_path: Vec::new(),
            ..Default::default()
        }
    }

    #[test]
    fn shape_generic_without_default_contributes_call_site_tuple() {
        let dir = crate::scratch::dir("infer-shape-generic");
        std::fs::write(
            dir.join("main.rnx"),
            "import { Counting } from \"probe\"\nfn Main(): Int {\n    let value = new Counting<Int32>(1)\n    return 0\n}\n",
        )
        .unwrap();
        let items = BTreeMap::from([("probe".to_string(), vec![counting_item()])]);
        let inferred = infer_from_rnx_sources(&dir, &items, BTreeMap::new());
        assert_eq!(inferred["probe"], vec![vec!["i32".to_string()]]);
    }

    #[test]
    fn rust_defaults_take_precedence_over_call_site_tuples() {
        let dir = crate::scratch::dir("infer-default-merge");
        std::fs::write(
            dir.join("main.rnx"),
            "import { Counting } from \"probe\"\nfn Main(): Int {\n    let value = new Counting<Int64>(1)\n    return 0\n}\n",
        )
        .unwrap();
        let items = BTreeMap::from([("probe".to_string(), vec![counting_item()])]);
        let mut defaults = BTreeMap::new();
        let mut entry = BTreeMap::new();
        entry.insert("Counting".to_string(), vec!["i32".to_string()]);
        defaults.insert("probe".to_string(), entry);
        let inferred = infer_monomorphs(&defaults, &items);
        let inferred = infer_from_rnx_sources(&dir, &items, inferred);
        assert_eq!(inferred["probe"], vec![vec!["i32".to_string()]]);

        let inferred = infer_from_rnx_sources(&dir, &items, BTreeMap::new());
        assert_eq!(inferred["probe"], vec![vec!["i64".to_string()]]);
    }

    #[cfg(unix)]
    #[test]
    fn symlink_cycle_terminates_during_binding_check() {
        let dir = crate::scratch::dir("infer-symlink-cycle");
        std::fs::write(
            dir.join("main.rnx"),
            "import { Counting } from \"probe\"\nfn Main(): Int {\n    let value = new Counting<MissingType>(1)\n    return 0\n}\n",
        )
        .unwrap();
        std::os::unix::fs::symlink(&dir, dir.join("loop")).unwrap();
        let items = BTreeMap::from([("probe".to_string(), vec![counting_item()])]);
        let diagnostics = check_call_site_bindings(&dir, &items);
        assert_eq!(diagnostics.len(), 1, "{diagnostics:?}");
    }

    #[test]
    fn commented_generic_argument_is_not_a_binding_error() {
        let dir = crate::scratch::dir("infer-comment-binding");
        std::fs::write(
            dir.join("main.rnx"),
            "import { Counting } from \"probe\"\nfn Main(): Int {\n    // Counting<MissingType>\n    let text = \"Counting<MissingType>\"\n    let value = new Counting(1)\n    return 0\n}\n",
        )
        .unwrap();
        let items = BTreeMap::from([("probe".to_string(), vec![counting_item()])]);
        let diagnostics = check_call_site_bindings(&dir, &items);
        assert!(diagnostics.is_empty(), "{diagnostics:?}");
    }

    fn bridge_item(name: &str, typed: Option<FnSig>, text: Option<&str>, is_async: bool) -> RustItem {
        RustItem {
            name: name.to_string(),
            typed_signature: typed,
            shape: None,
            path: vec!["probe".to_string()],
            owner: None,
            impl_trait: None,
            kind: crate::rustdep::docs::RustItemKind::Function,
            doc: String::new(),
            signature: text.map(str::to_string),
            is_generic: false,
            is_async,
            type_params: Vec::new(),
            fn_type_params: Vec::new(),
            generic_lifetimes: 0,
            impl_bounds: Vec::new(),
            callback_params: BTreeMap::new(),
            trait_bounds: BTreeMap::new(),
            trait_bound_args: BTreeMap::new(),
            trait_impls: std::sync::Arc::new(BTreeSet::new()),
            alias_target: None,
            owner_args: Vec::new(),
            rust_def_path: Vec::new(),
            ..Default::default()
        }
    }

    #[test]
    fn async_rust_function_is_rejected_before_wrappers_are_written() {
        let items = BTreeMap::from([(
            "probe".to_string(),
            vec![bridge_item(
                "never_ready",
                Some(FnSig { params: Vec::new(), result: Some(RnxTy::I32) }),
                None,
                true,
            )],
        )]);
        let diagnostics = rejected_rust_items(&items, &BTreeMap::new(), &BTreeMap::new(), None);
        assert_eq!(diagnostics.len(), 1, "{diagnostics:?}");
        assert_eq!(diagnostics[0].code, Code::E108);
        let message = &diagnostics[0].message;
        assert!(message.contains("`probe::never_ready`"), "{message}");
        assert!(message.contains("blocking Rust wrapper"), "{message}");
        assert!(diagnostics[0].hint.as_deref().is_some_and(|hint| hint.contains("future")));
        let used = BTreeSet::from(["rnx_probe_never_ready".to_string()]);
        assert_eq!(
            rejected_rust_items(&items, &BTreeMap::new(), &BTreeMap::new(), Some(&used)).len(),
            1
        );
        let unused = BTreeSet::from(["rnx_probe_something_else".to_string()]);
        assert!(rejected_rust_items(&items, &BTreeMap::new(), &BTreeMap::new(), Some(&unused)).is_empty());
    }

    fn impl_method_item(
        name: &str,
        owner: &str,
        owner_params: &[&str],
        method_params: &[&str],
        bounds: Vec<(String, Vec<String>)>,
    ) -> RustItem {
        RustItem {
            name: name.to_string(),
            typed_signature: None,
            shape: None,
            path: vec!["winit".to_string()],
            owner: Some(owner.to_string()),
            impl_trait: None,
            kind: crate::rustdep::docs::RustItemKind::Method,
            doc: String::new(),
            signature: None,
            is_generic: true,
            is_async: false,
            type_params: owner_params.iter().map(|name| name.to_string()).collect(),
            fn_type_params: method_params.iter().map(|name| name.to_string()).collect(),
            generic_lifetimes: 0,
            impl_bounds: bounds,
            callback_params: BTreeMap::new(),
            trait_bounds: BTreeMap::new(),
            trait_bound_args: BTreeMap::new(),
            trait_impls: std::sync::Arc::new(BTreeSet::new()),
            alias_target: None,
            owner_args: Vec::new(),
            rust_def_path: Vec::new(),
            ..Default::default()
        }
    }

    fn named_type_item(name: &str) -> crate::rustdep::docs::RustItem {
        crate::rustdep::docs::RustItem {
            name: name.to_string(),
            typed_signature: None,
            shape: None,
            path: vec!["winit".to_string()],
            owner: None,
            impl_trait: None,
            kind: crate::rustdep::docs::RustItemKind::Struct,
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
            trait_impls: std::sync::Arc::new(BTreeSet::new()),
            alias_target: None,
            owner_args: Vec::new(),
            rust_def_path: Vec::new(),
            ..Default::default()
        }
    }

    #[test]
    fn generic_impl_method_binds_owner_and_method_parameters_from_calls() {
        let dir = crate::scratch::dir("infer-impl-owner-and-method");
        std::fs::write(
            dir.join("main.rnx"),
            "import { Event } from \"winit\"\nfn Main(): Int {\n    let event: Event<Int32> = createEvent()\n    event.mapNonuserEvent(\"hello\")\n    return 0\n}\n",
        )
        .unwrap();
        let items = BTreeMap::from([(
            "winit".to_string(),
            vec![impl_method_item("map_nonuser_event", "Event", &["T"], &["U"], Vec::new())],
        )]);
        let inferred = infer_from_rnx_sources(&dir, &items, BTreeMap::new());
        assert_eq!(inferred["winit"], vec![vec!["i32".to_string(), "String".to_string()]]);
    }

    #[test]
    fn method_parameters_are_inferred_from_each_literal_argument() {
        let dir = crate::scratch::dir("infer-method-arity");
        std::fs::write(
            dir.join("main.rnx"),
            "fn Main(): Int {\n    window.setImeCursorArea(7, \"hi\")\n    return 0\n}\n",
        )
        .unwrap();
        let items = BTreeMap::from([(
            "winit".to_string(),
            vec![impl_method_item("set_ime_cursor_area", "Window", &[], &["P", "S"], Vec::new())],
        )]);
        let inferred = infer_from_rnx_sources(&dir, &items, BTreeMap::new());
        assert_eq!(inferred["winit"], vec![vec!["i32".to_string(), "String".to_string()]]);
    }

    #[test]
    fn defaults_fill_owner_parameter_and_calls_fill_method_parameter() {
        let dir = crate::scratch::dir("infer-default-owner-method");
        std::fs::write(
            dir.join("main.rnx"),
            "fn Main(): Int {\n    event.mapNonuserEvent(2.5)\n    return 0\n}\n",
        )
        .unwrap();
        let items = BTreeMap::from([(
            "winit".to_string(),
            vec![impl_method_item("map_nonuser_event", "Event", &["T"], &["U"], Vec::new())],
        )]);
        let mut defaults = BTreeMap::new();
        let mut entry = BTreeMap::new();
        entry.insert("Event".to_string(), vec!["i32".to_string()]);
        defaults.insert("winit".to_string(), entry);
        let inferred = infer_monomorphs(&defaults, &items);
        let inferred = infer_from_rnx_sources(&dir, &items, inferred);
        assert_eq!(inferred["winit"], vec![
            vec!["i32".to_string()],
            vec!["i32".to_string(), "f64".to_string()],
        ]);
    }

    #[test]
    fn run_callback_binding_combines_with_known_owner_tuple() {
        let dir = crate::scratch::dir("infer-run-callback-owner");
        std::fs::write(
            dir.join("main.rnx"),
            "import { run, Callback } from \"winit\"\nfn Main(): Int {\n    eventLoop.run<Callback>(1)\n    return 0\n}\n",
        )
        .unwrap();
        let items = BTreeMap::from([(
            "winit".to_string(),
            vec![
                impl_method_item("run", "EventLoop", &["T"], &["F"], Vec::new()),
                named_type_item("Callback"),
            ],
        )]);
        let mut defaults = BTreeMap::new();
        let mut entry = BTreeMap::new();
        entry.insert("EventLoop".to_string(), vec!["i32".to_string()]);
        defaults.insert("winit".to_string(), entry);
        let inferred = infer_monomorphs(&defaults, &items);
        let inferred = infer_from_rnx_sources(&dir, &items, inferred);
        assert_eq!(inferred["winit"], vec![
            vec!["i32".to_string()],
            vec!["i32".to_string(), "Callback".to_string()],
        ]);
    }

    #[test]
    fn run_callback_binding_combines_with_unit_owner_tuple() {
        let dir = crate::scratch::dir("infer-run-callback-unit-owner");
        std::fs::write(
            dir.join("main.rnx"),
            "import { run, Callback } from \"winit\"\nfn Main(): Int {\n    eventLoop.run<Callback>(1)\n    return 0\n}\n",
        )
        .unwrap();
        let items = BTreeMap::from([(
            "winit".to_string(),
            vec![
                impl_method_item("run", "EventLoop", &[], &["F"], Vec::new()),
                named_type_item("Callback"),
            ],
        )]);

        let with_unit_owner = BTreeMap::from([("winit".to_string(), vec![Vec::new()])]);
        let inferred = infer_from_rnx_sources(&dir, &items, with_unit_owner);
        assert!(inferred["winit"].contains(&vec!["Callback".to_string()]), "{inferred:?}");

        let inferred = infer_from_rnx_sources(&dir, &items, BTreeMap::new());
        assert!(inferred["winit"].contains(&vec!["Callback".to_string()]), "{inferred:?}");
    }

    #[test]
    fn trait_keyed_call_site_tuples_follow_symbolic_bound_arguments() {
        let mut run_app = impl_method_item("run_app", "EventLoop", &["T"], &["A"], Vec::new());
        run_app.trait_bounds.insert("A".to_string(), vec!["ApplicationHandler".to_string()]);
        run_app.trait_bound_args.insert(
            ("A".to_string(), "ApplicationHandler".to_string()),
            vec![crate::rustdep::docs::RnxTy::Named {
                path: vec!["T".to_string()],
                args: Vec::new(),
            }],
        );
        let items = BTreeMap::from([(
            "winit".to_string(),
            vec![run_app, named_type_item("MyEvent"), named_type_item("MyHandler")],
        )]);
        let observed = Observed::from([(
            "runapp".to_string(),
            BTreeSet::from([
                vec!["MyEvent".to_string(), "MyHandler".to_string()],
                vec!["OtherEvent".to_string(), "OtherHandler".to_string()],
            ]),
        )]);
        let keyed = trait_keyed_call_site_tuples(&items, &observed);
        assert_eq!(keyed["ApplicationHandler"], vec![
            vec!["MyEvent".to_string(), "MyHandler".to_string()],
            vec!["OtherEvent".to_string(), "OtherHandler".to_string()],
        ]);
    }

    #[test]
    fn trait_call_sites_keep_tuples_when_defaults_have_the_same_arity() {
        let dir = crate::scratch::dir("infer-trait-call-site");
        std::fs::write(
            dir.join("main.rnx"),
            "import { runApp } from \"winit\"\nfn Main(): Int {\n    let app: EventLoop<MyEvent> = createLoop()\n    app.runApp<MyHandler>(1)\n    return 0\n}\n",
        )
        .unwrap();
        let mut run_app = impl_method_item("run_app", "EventLoop", &["T"], &["A"], Vec::new());
        run_app.trait_bounds.insert("A".to_string(), vec!["ApplicationHandler".to_string()]);
        run_app.trait_bound_args.insert(
            ("A".to_string(), "ApplicationHandler".to_string()),
            vec![crate::rustdep::docs::RnxTy::Named {
                path: vec!["T".to_string()],
                args: Vec::new(),
            }],
        );
        let items = BTreeMap::from([(
            "winit".to_string(),
            vec![run_app, named_type_item("EventLoop"), named_type_item("MyEvent"), named_type_item("MyHandler")],
        )]);
        let defaults = BTreeMap::from([(
            "winit".to_string(),
            vec![vec!["i32".to_string(), "DefaultHandler".to_string()]],
        )]);
        let inferred = infer_from_rnx_sources(&dir, &items, defaults);
        assert!(inferred["winit"].contains(&vec!["MyEvent".to_string(), "MyHandler".to_string()]), "{inferred:?}");
    }

    #[test]
    fn cross_owner_create_tuple_does_not_bind_event_loop_owner() {
        let dir = crate::scratch::dir("infer-cross-owner-create");
        std::fs::write(
            dir.join("main.rnx"),
            "import { EventLoop } from \"winit\"\nfn Main(): Int {\n    let created = EventLoop.create()\n    let event_loop: EventLoop = created.unwrap()\n    return 0\n}\n",
        )
        .unwrap();
        let mut run_app = impl_method_item("run_app", "EventLoop", &["T"], &["A"], Vec::new());
        run_app.trait_bounds.insert("A".to_string(), vec!["ApplicationHandler".to_string()]);
        run_app.trait_bound_args.insert(
            ("A".to_string(), "ApplicationHandler".to_string()),
            vec![crate::rustdep::docs::RnxTy::Named {
                path: vec!["T".to_string()],
                args: Vec::new(),
            }],
        );
        let mut create = impl_method_item("create", "Renderer", &["U"], &[], Vec::new());
        create.typed_signature = None;
        let items = BTreeMap::from([(
            "winit".to_string(),
            vec![run_app, create, named_type_item("EventLoop"), named_type_item("Renderer")],
        )]);
        let defaults = BTreeMap::from([(
            "winit".to_string(),
            vec![vec!["Unit".to_string()]],
        )]);
        let inferred = infer_from_rnx_sources(&dir, &items, defaults);
        let winit = &inferred["winit"];
        assert!(winit.contains(&vec!["Unit".to_string()]), "{inferred:?}");
        assert!(!winit.iter().any(|tuple| tuple.len() == 2 && tuple[0] == "Unit"), "{inferred:?}");
    }

    #[test]
    fn window_attributes_argument_does_not_bind_the_event_loop_user_event() {
        let dir = crate::scratch::dir("infer-window-attributes-leak");
        std::fs::write(
            dir.join("main.rnx"),
            "import { EventLoop, ApplicationHandlerImpl, WindowAttributes } from \"winit\"\nfn Main(): Int {\n    let created = EventLoop.create()\n    let event_loop: EventLoop = created.unwrap()\n    let handler = new ApplicationHandlerImpl()\n    let result = event_loop.runApp(handler)\n    let attrs = new WindowAttributes()\n    let made = event_loop.createWindow(attrs)\n    return 0\n}\n",
        )
        .unwrap();
        let mut run_app = impl_method_item("run_app", "EventLoop", &["T"], &["A"], Vec::new());
        run_app.trait_bounds.insert("A".to_string(), vec!["ApplicationHandler".to_string()]);
        run_app.trait_bound_args.insert(
            ("A".to_string(), "ApplicationHandler".to_string()),
            vec![crate::rustdep::docs::RnxTy::Named {
                path: vec!["T".to_string()],
                args: Vec::new(),
            }],
        );
        let mut create_window = impl_method_item("create_window", "EventLoop", &["T"], &[], Vec::new());
        create_window.typed_signature = Some(FnSig {
            params: vec![
                ("self".to_string(), RnxTy::Ref { mutable: false, inner: Box::new(RnxTy::Named { path: vec!["Self".to_string()], args: Vec::new() }) }),
                ("window_attributes".to_string(), RnxTy::Named { path: vec!["WindowAttributes".to_string()], args: Vec::new() }),
            ],
            result: None,
        });
        let mut window_attributes = named_type_item("WindowAttributes");
        window_attributes.path = vec!["WindowAttributes".to_string()];
        let mut handler_impl = named_type_item("ApplicationHandlerImpl");
        handler_impl.path = vec!["ApplicationHandlerImpl".to_string()];
        let items = BTreeMap::from([(
            "winit".to_string(),
            vec![
                create_window,
                run_app,
                named_type_item("EventLoop"),
                window_attributes,
                handler_impl,
            ],
        )]);
        let defaults = BTreeMap::from([("winit".to_string(), Vec::new())]);
        let inferred = infer_from_rnx_sources(&dir, &items, defaults);
        assert!(
            !inferred["winit"].contains(&vec!["WindowAttributes".to_string(), "ApplicationHandlerImpl".to_string()]),
            "{inferred:?}"
        );
        assert!(
            !inferred["winit"].contains(&vec!["WindowAttributes".to_string()]),
            "{inferred:?}"
        );
    }

    #[test]
    fn call_site_binding_error_names_the_method_parameter() {
        let dir = crate::scratch::dir("infer-method-param-diagnostic");
        std::fs::write(
            dir.join("main.rnx"),
            "fn Main(): Int {\n    window.setImeCursorArea<MissingType>(7, \"hi\")\n    return 0\n}\n",
        )
        .unwrap();
        let items = BTreeMap::from([(
            "winit".to_string(),
            vec![impl_method_item(
                "set_ime_cursor_area",
                "Window",
                &["T"],
                &["S"],
                vec![("S".to_string(), vec!["Copy".to_string()])],
            )],
        )]);
        let diagnostics = check_call_site_bindings(&dir, &items);
        assert_eq!(diagnostics.len(), 1, "{diagnostics:?}");
        let message = &diagnostics[0].message;
        assert!(message.contains("type parameter `S`"), "{message}");
        assert!(message.contains("`MissingType`"), "{message}");
        assert!(message.contains("Copy"), "{message}");
    }
}
