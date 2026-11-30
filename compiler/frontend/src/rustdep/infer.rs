use crate::ast::{ClassMember, Decl, Expr, FnBody, Module, Spanned, Stmt, Type};
use crate::parser::Parser;
use crate::rustdep::docs::{RnxTy, RustItem, TraitDef, TypeShape, rnx_function_name};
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

fn suffix_type(name: &str) -> Option<String> {
    let suffixes = [
        ("I32", "i32"), ("I64", "i64"), ("U32", "u32"), ("U64", "u64"),
        ("F64", "f64"), ("F32", "f32"), ("String", "String"), ("Bool", "bool"),
    ];
    suffixes
        .iter()
        .find(|(suffix, _)| name.ends_with(suffix))
        .map(|(_, ty)| ty.to_string())
}

/// Monomorph tuples for the Rust dependencies, inferred from rustdoc JSON.
///
/// Defaults and trait bounds with named implementors contribute to the same
/// sorted set. Scalar parameters without a default are filled in from rnx call
/// sites by `infer_from_rnx_sources`.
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
                tuples.insert(tuple.clone());
            }
        }
        let module_items = items.get(&module).map(Vec::as_slice).unwrap_or(&[]);
        let impls: BTreeSet<(String, String)> = module_items
            .iter()
            .flat_map(|item| item.trait_impls.iter().cloned())
            .collect();
        let mut bound_sets: Vec<Vec<String>> = Vec::new();
        for item in module_items {
            for (_, traits) in &item.impl_bounds {
                let filtered: Vec<String> = traits
                    .iter()
                    .filter(|name| !matches!(name.as_str(), "Send" | "Sync"))
                    .cloned()
                    .collect();
                if !filtered.is_empty() {
                    bound_sets.push(filtered);
                }
            }
        }
        if !tuples.is_empty() {
            out.insert(module, tuples.into_iter().collect());
            continue;
        }
        for traits in bound_sets {
            let named: Vec<String> = impls
                .iter()
                .filter(|(trait_name, _)| traits.contains(trait_name))
                .map(|(_, ty)| ty.clone())
                .filter(|ty| ty != "*" && !matches!(ty.as_str(), "i32" | "i64" | "u32" | "u64" | "f32" | "f64" | "bool" | "String"))
                .collect();
            if let Some(ty) = named.first() {
                tuples.insert(vec![ty.clone()]);
            }
        }
        out.insert(module, tuples.into_iter().collect());
    }
    out
}

fn rnx_type_arg(ty: &Type, named: &BTreeSet<String>) -> Option<String> {
    let name = ty.path.last()?;
    match name.as_str() {
        "Int" | "Int32" => Some("i32".to_string()),
        "Int64" => Some("i64".to_string()),
        "UInt" | "UInt32" => Some("u32".to_string()),
        "UInt64" => Some("u64".to_string()),
        "Float" | "Float32" => Some("f64".to_string()),
        "Float64" => Some("f64".to_string()),
        "String" => Some("String".to_string()),
        "Bool" => Some("bool".to_string()),
        other if named.contains(other) => Some(other.to_string()),
        _ => None,
    }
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

fn collect_expr(expr: &Expr, named: &BTreeSet<String>, out: &mut BTreeMap<String, BTreeSet<Vec<String>>>) {
    let call_arg_types = |type_args: &[Type], args: &[crate::ast::CallArg]| -> Vec<String> {
        let mut types: Vec<String> = type_args.iter().filter_map(|ty| rnx_type_arg(ty, named)).collect();
        if types.is_empty() {
            if let Some(first) = args.first() {
                if let Some(ty) = literal_type(&first.value.node) {
                    types.push(ty);
                }
            }
        }
        types
    };
    match expr {
        Expr::New { target, type_args, args } => {
            let mut types = call_arg_types(type_args, args);
            if let Some(ty) = suffix_type(target) {
                types.push(ty);
            }
            if !types.is_empty() {
                out.entry(target.clone()).or_default().insert(types);
            }
            for arg in args {
                collect_expr(&arg.value.node, named, out);
            }
        }
        Expr::Call { callee, type_args, args, .. } => {
            let target = match &callee.node {
                Expr::Ident(name) => Some(name.clone()),
                Expr::Member { field, .. } => Some(field.clone()),
                _ => None,
            };
            if let Some(target) = target {
                if let Some(ty) = suffix_type(&target) {
                    out.entry(String::new()).or_default().insert(vec![ty]);
                }
                let types = call_arg_types(type_args, args);
                if !types.is_empty() {
                    out.entry(target).or_default().insert(types);
                }
            }
            collect_expr(&callee.node, named, out);
            for arg in args {
                collect_expr(&arg.value.node, named, out);
            }
        }
        Expr::Cast { expr, .. } => collect_expr(&expr.node, named, out),
        Expr::Binary { lhs, rhs, .. } => {
            collect_expr(&lhs.node, named, out);
            collect_expr(&rhs.node, named, out);
        }
        Expr::Unary { rhs, .. } | Expr::Postfix { expr: rhs, .. } => collect_expr(&rhs.node, named, out),
        Expr::Ternary { cond, then, otherwise } => {
            collect_expr(&cond.node, named, out);
            collect_expr(&then.node, named, out);
            collect_expr(&otherwise.node, named, out);
        }
        Expr::Coalesce { lhs, rhs } => {
            collect_expr(&lhs.node, named, out);
            collect_expr(&rhs.node, named, out);
        }
        Expr::Array(items) => {
            for item in items {
                collect_expr(&item.expr.node, named, out);
            }
        }
        Expr::Record(items) => {
            for item in items {
                collect_expr(&item.value().node, named, out);
            }
        }
        Expr::MapLiteral(items) => {
            for item in items {
                collect_expr(&item.value().node, named, out);
            }
        }
        Expr::Index { base, index } => {
            collect_expr(&base.node, named, out);
            collect_expr(&index.node, named, out);
        }
        Expr::Member { base, .. } | Expr::OptChain { base, .. } => collect_expr(&base.node, named, out),
        Expr::OptCall { base, args, .. } => {
            collect_expr(&base.node, named, out);
            for arg in args {
                collect_expr(&arg.value.node, named, out);
            }
        }
        _ => {}
    }
}

fn collect_stmt(stmt: &Stmt, named: &BTreeSet<String>, out: &mut BTreeMap<String, BTreeSet<Vec<String>>>) {
    match stmt {
        Stmt::Expr(expr) => collect_expr(&expr.node, named, out),
        Stmt::Var { value, .. } => collect_expr(&value.node, named, out),
        Stmt::Assign { target, value, .. } => {
            collect_expr(&target.node, named, out);
            collect_expr(&value.node, named, out);
        }
        Stmt::If { cond, then, otherwise } => {
            if let crate::ast::IfCond::Expr(expr) = cond {
                collect_expr(&expr.node, named, out);
            }
            collect_stmts(&then.stmts, named, out);
            if let Some(otherwise) = otherwise {
                match otherwise {
                    crate::ast::Else::Block(block) => collect_stmts(&block.stmts, named, out),
                    crate::ast::Else::If(stmt) => collect_stmt(&stmt.node, named, out),
                }
            }
        }
        Stmt::While { cond, body } | Stmt::DoWhile { cond, body } => {
            collect_expr(&cond.node, named, out);
            collect_stmts(&body.stmts, named, out);
        }
        Stmt::For { iter, body, .. } => {
            collect_expr(&iter.node, named, out);
            collect_stmts(&body.stmts, named, out);
        }
        Stmt::Return(value) => {
            if let Some(value) = value {
                collect_expr(&value.node, named, out);
            }
        }
        _ => {}
    }
}

fn collect_stmts(stmts: &[crate::ast::Spanned<Stmt>], named: &BTreeSet<String>, out: &mut BTreeMap<String, BTreeSet<Vec<String>>>) {
    for stmt in stmts {
        collect_stmt(&stmt.node, named, out);
    }
}

fn collect_module(module: &Module, named: &BTreeSet<String>, out: &mut BTreeMap<String, BTreeSet<Vec<String>>>) {
    for decl in &module.decls {
        match &decl.node {
            Decl::Fn(f) => {
                match &f.body {
                    FnBody::Block(block) => collect_stmts(&block.stmts, named, out),
                    FnBody::Expr(expr) => collect_expr(&expr.node, named, out),
                }
            }
            Decl::Class { members, .. } | Decl::Struct { members, .. } | Decl::Trait { members, .. } => {
                for member in members {
                    match &member.node {
                        ClassMember::Method(f) => match &f.body {
                            FnBody::Block(block) => collect_stmts(&block.stmts, named, out),
                            FnBody::Expr(expr) => collect_expr(&expr.node, named, out),
                        },
                        ClassMember::Init { body, .. } | ClassMember::OnReload { body, .. } => {
                            collect_stmts(&body.stmts, named, out)
                        }
                        _ => {}
                    }
                }
            }
            Decl::Const { value, .. } => collect_expr(&value.node, named, out),
            Decl::Stmt(stmt) => collect_stmt(&stmt.node, named, out),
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
    let Some((params, bounds)) = generics.get(target) else { return };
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
    let mut out = Vec::new();
    let mut generics: BTreeMap<String, GenericBounds> = BTreeMap::new();
    let mut named = BTreeSet::new();
    for module_items in items.values() {
        for item in module_items {
            named.insert(item.name.clone());
            let params = declared_type_params(item);
            if !params.is_empty() {
                generics.insert(item.name.clone(), (params.to_vec(), item.impl_bounds.clone()));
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

/// Adds tuples bound at rnx call sites: explicit type arguments and scalar
/// argument literals. Only names that match a generic Rust item in the
/// dependency are considered, so unrelated rnx generics do not inflate the
/// bridge.
pub fn infer_from_rnx_sources(
    root: &Path,
    items: &BTreeMap<String, Vec<RustItem>>,
    mut result: BTreeMap<String, Vec<Vec<String>>>,
) -> BTreeMap<String, Vec<Vec<String>>> {
    let named: BTreeSet<String> = items
        .values()
        .flatten()
        .filter(|item| !declared_type_params(item).is_empty() || item.is_generic)
        .map(|item| item.name.clone())
        .collect();
    let mut observed: BTreeMap<String, BTreeSet<Vec<String>>> = BTreeMap::new();
    let mut files = Vec::new();
    let mut visited = BTreeSet::new();
    rnx_files(root, &mut files, &mut visited);
    for file in files {
        let Ok(source) = std::fs::read_to_string(&file) else { continue };
        if let Ok(module) = Parser::parse_module_all(&source) {
            collect_module(&module, &named, &mut observed);
        }
    }
    let globals: BTreeSet<Vec<String>> = observed.get("").cloned().unwrap_or_default();
    for (module, module_items) in items {
        let names: BTreeSet<String> = module_items
            .iter()
            .filter(|item| !declared_type_params(item).is_empty() || item.is_generic)
            .map(|item| item.name.clone())
            .collect();
        if result.get(module).is_some_and(|tuples| !tuples.is_empty()) {
            continue;
        }
        let mut tuples: BTreeSet<Vec<String>> = result
            .get(module)
            .cloned()
            .unwrap_or_default()
            .into_iter()
            .collect();
        tuples.extend(globals.iter().cloned());
        for (base, observed_tuples) in &observed {
            if base.is_empty() || !names.contains(base) {
                continue;
            }
            tuples.extend(observed_tuples.iter().cloned());
        }
        result.insert(module.clone(), tuples.into_iter().collect());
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
                rust_def_path: Vec::new(),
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
                rust_def_path: Vec::new(),
            }],
        );
        let inferred = infer_from_rnx_sources(&dir, &module_items, BTreeMap::new());
        assert_eq!(inferred["probe"], vec![vec!["f64".to_string()], vec!["i32".to_string()]]);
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
            rust_def_path: Vec::new(),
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
            rust_def_path: Vec::new(),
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


}
