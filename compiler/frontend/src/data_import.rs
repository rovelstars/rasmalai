use crate::ast as A;
use diagnostics::{Code, Diagnostic, Span};
use std::path::{Path, PathBuf};

pub const MAX_DATA_FILE_BYTES: usize = 1024 * 1024;
pub const MAX_DATA_DEPTH: usize = 64;

pub fn has_data_imports(module: &A::Module) -> bool {
    module.decls.iter().any(|decl| {
        matches!(
            &decl.node,
            A::Decl::Import(d) if matches!(d.source, A::ImportSource::Json(_) | A::ImportSource::Toml(_))
        )
    })
}

fn data_err(span: Span, file: &Path, message: String, hint: &str) -> Diagnostic {
    Diagnostic::new(Code::E108, message)
        .with_span(span)
        .with_file(file.to_path_buf())
        .with_hint(hint.to_string())
}

pub const HOLDER_PREFIX: &str = "__rnx_data_";

fn spanned(expr: A::Expr, span: Span) -> A::Spanned<A::Expr> {
    A::sp(expr, span)
}

fn inferred_type(expr: &A::Expr) -> A::Type {
    match expr {
        A::Expr::Bool(_) => A::Type::named("Bool"),
        A::Expr::Int(_) => A::Type::named("Int"),
        A::Expr::UInt(_) => A::Type::named("UInt"),
        A::Expr::Float(_) => A::Type::named("Float"),
        A::Expr::Interp(_) => A::Type::named("String"),
        A::Expr::Array(_) => A::Type {
            path: vec!["Array".into()],
            args: vec![A::Type::named("Any")],
            nullable: false,
            fn_sig: None,
            tuple: Vec::new(),
            union: Vec::new(),
        },
        A::Expr::MapLiteral(_) => A::Type {
            path: vec!["Map".into()],
            args: vec![A::Type::named("String"), A::Type::named("Any")],
            nullable: false,
            fn_sig: None,
            tuple: Vec::new(),
            union: Vec::new(),
        },
        _ => A::Type::named("Any"),
    }
}

fn decl_name(decl: &A::Decl) -> Option<&str> {
    match decl {
        A::Decl::Fn(d) => Some(&*d.name),
        A::Decl::Const { name, .. } => Some(&**name),
        A::Decl::Class { name, .. }
        | A::Decl::Struct { name, .. }
        | A::Decl::Enum { name, .. }
        | A::Decl::Interface { name, .. }
        | A::Decl::Record { name, .. } => Some(&**name),
        _ => None,
    }
}

fn json_to_expr(value: &serde_json::Value, span: Span, depth: usize) -> Result<A::Spanned<A::Expr>, String> {
    match value {
        serde_json::Value::Null => Ok(spanned(A::Expr::Null, span)),
        serde_json::Value::Bool(b) => Ok(spanned(A::Expr::Bool(*b), span)),
        serde_json::Value::Number(n) => {
            if let Some(i) = n.as_i64() {
                Ok(spanned(A::Expr::Int(i as i64), span))
            } else {
                let f = n.as_f64().unwrap_or(f64::NAN);
                if !f.is_finite() {
                    return Err("number is not finite".to_string());
                }
                Ok(spanned(A::Expr::Float(f), span))
            }
        }
        serde_json::Value::String(s) => Ok(crate::macros::str_lit(s, span)),
        serde_json::Value::Array(items) => {
            if depth + 1 > MAX_DATA_DEPTH {
                return Err(format!("document nests deeper than {MAX_DATA_DEPTH} levels"));
            }
            let mut out = Vec::with_capacity(items.len());
            for item in items {
                out.push(A::ArrayElem { spread: false, expr: json_to_expr(item, span, depth + 1)? });
            }
            Ok(spanned(A::Expr::Array(out), span))
        }
        serde_json::Value::Object(map) => {
            if depth + 1 > MAX_DATA_DEPTH {
                return Err(format!("document nests deeper than {MAX_DATA_DEPTH} levels"));
            }
            let mut out = Vec::with_capacity(map.len());
            for (key, val) in map {
                out.push(A::MapEntry::Field(key.clone().into(), json_to_expr(val, span, depth + 1)?));
            }
            Ok(spanned(A::Expr::MapLiteral(out), span))
        }
    }
}

fn toml_to_expr(value: &toml::Value, span: Span, depth: usize) -> Result<A::Spanned<A::Expr>, String> {
    match value {
        toml::Value::String(s) => Ok(crate::macros::str_lit(s, span)),
        toml::Value::Integer(i) => Ok(spanned(A::Expr::Int(*i), span)),
        toml::Value::Float(f) => {
            if !f.is_finite() {
                return Err("non-finite floats (`inf` and `nan`) cannot be imported".to_string());
            }
            Ok(spanned(A::Expr::Float(*f), span))
        }
        toml::Value::Boolean(b) => Ok(spanned(A::Expr::Bool(*b), span)),
        toml::Value::Datetime(dt) => Ok(crate::macros::str_lit(&dt.to_string(), span)),
        toml::Value::Array(items) => {
            if depth + 1 > MAX_DATA_DEPTH {
                return Err(format!("document nests deeper than {MAX_DATA_DEPTH} levels"));
            }
            let mut out = Vec::with_capacity(items.len());
            for item in items {
                out.push(A::ArrayElem { spread: false, expr: toml_to_expr(item, span, depth + 1)? });
            }
            Ok(spanned(A::Expr::Array(out), span))
        }
        toml::Value::Table(map) => {
            if depth + 1 > MAX_DATA_DEPTH {
                return Err(format!("document nests deeper than {MAX_DATA_DEPTH} levels"));
            }
            let mut entries: Vec<(&String, &toml::Value)> = map.iter().collect();
            entries.sort_by(|a, b| a.0.cmp(b.0));
            let mut out = Vec::with_capacity(entries.len());
            for (key, val) in entries {
                out.push(A::MapEntry::Field(key.clone().into(), toml_to_expr(val, span, depth + 1)?));
            }
            Ok(spanned(A::Expr::MapLiteral(out), span))
        }
    }
}

pub fn parse_json_text(text: &str, span: Span) -> Result<A::Spanned<A::Expr>, String> {
    let value: serde_json::Value = serde_json::from_str(text).map_err(|e| {
        format!("invalid JSON at line {} column {}: {}", e.line(), e.column(), e)
    })?;
    json_to_expr(&value, span, 0)
}

pub fn parse_toml_text(text: &str, span: Span) -> Result<A::Spanned<A::Expr>, String> {
    let value: toml::Value = toml::from_str(text).map_err(|e| format!("invalid TOML: {e}"))?;
    toml_to_expr(&value, span, 0)
}

fn expr_has_map_literal(expr: &A::Expr) -> bool {
    match expr {
        A::Expr::MapLiteral(_) => true,
        A::Expr::Array(items) => items.iter().any(|i| expr_has_map_literal(&i.expr.node)),
        A::Expr::Record(entries) => entries.iter().any(|e| expr_has_map_literal(&e.value().node)),
        _ => false,
    }
}

fn file_imports_map(module: &A::Module) -> bool {
    module.decls.iter().any(|decl| {
        let A::Decl::Import(d) = &decl.node else { return false };
        let A::ImportSource::Module(source) = &d.source else { return false };
        source == "@std/collections"
            && matches!(&d.clause, A::ImportClause::Named(specs) | A::ImportClause::DefaultAndNamed(_, specs) if specs.iter().any(|s| &*s.name == "Map"))
    })
}

pub fn synthesize_data_imports(
    module: &mut A::Module,
    importer: &Path,
    confinement_root: Option<&Path>,
) -> Result<Vec<(PathBuf, String)>, Vec<Diagnostic>> {
    if !has_data_imports(module) {
        return Ok(Vec::new());
    }
    let importer_dir = importer.parent().map(|p| p.to_path_buf()).unwrap_or_else(|| PathBuf::from("."));
    let confinement = confinement_root.map(|p| p.to_path_buf()).unwrap_or_else(|| importer_dir.clone());
    let confinement_canon = std::fs::canonicalize(&confinement).unwrap_or_else(|_| confinement.clone());
    let mut resolved: Vec<(PathBuf, String)> = Vec::new();
    let mut needs_map = false;
    let mut first_data_index: Option<usize> = None;
    let existing_names: Vec<std::sync::Arc<str>> =
        module.decls.iter().filter_map(|d| decl_name(&d.node).map(std::sync::Arc::from)).collect();
    let mut bound_names: Vec<std::sync::Arc<str>> = Vec::new();
    for (index, decl) in std::sync::Arc::make_mut(&mut module.decls).iter_mut().enumerate() {
        let (name, path_text, is_json, source_span) = match &decl.node {
            A::Decl::Import(d) => match &d.source {
                A::ImportSource::Json(p) => match &d.clause {
                    A::ImportClause::Default(n) => (n.clone(), p.clone(), true, d.source_span),
                    _ => {
                        return Err(vec![data_err(
                            d.source_span,
                            importer,
                            "json imports bind exactly one default name".to_string(),
                            "use `import settings from json \"./settings.json\"`",
                        )]);
                    }
                },
                A::ImportSource::Toml(p) => match &d.clause {
                    A::ImportClause::Default(n) => (n.clone(), p.clone(), false, d.source_span),
                    _ => {
                        return Err(vec![data_err(
                            d.source_span,
                            importer,
                            "toml imports bind exactly one default name".to_string(),
                            "use `import cfg from toml \"./Cargo.toml\"`",
                        )]);
                    }
                },
                _ => continue,
            },
            _ => continue,
        };
        if first_data_index.is_none() {
            first_data_index = Some(index);
        }
        if bound_names.contains(&name) || existing_names.contains(&name) {
            return Err(vec![data_err(
                source_span,
                importer,
                format!("`{name}` is already declared in this file"),
                "pick a different name for the data import",
            )]);
        }
        bound_names.push(name.clone());
        let kind = if is_json { "json" } else { "toml" };
        if path_text.is_empty() {
            return Err(vec![data_err(
                source_span,
                importer,
                format!("`{kind}` import path is empty"),
                "use a path relative to the importing file",
            )]);
        }
        let rel = Path::new(&path_text);
        if rel.is_absolute() {
            return Err(vec![data_err(
                source_span,
                importer,
                format!("`{kind}` import path `{path_text}` must be relative"),
                "use a path relative to the importing file, inside the project",
            )]);
        }
        let joined = importer_dir.join(rel);
        let canon = match std::fs::canonicalize(&joined) {
            Ok(c) => c,
            Err(_) => {
                return Err(vec![data_err(
                    source_span,
                    importer,
                    format!("`{kind}` import cannot read `{path_text}`"),
                    "the file must exist at build time",
                )]);
            }
        };
        if !canon.starts_with(&confinement_canon) {
            return Err(vec![data_err(
                source_span,
                importer,
                format!("`{kind}` import path `{path_text}` escapes the project root"),
                "keep imported data files inside the project or package root",
            )]);
        }
        let bytes = match std::fs::read(&canon) {
            Ok(b) => b,
            Err(_) => {
                return Err(vec![data_err(
                    source_span,
                    importer,
                    format!("`{kind}` import cannot read `{path_text}`"),
                    "the file must exist at build time",
                )]);
            }
        };
        if bytes.len() > MAX_DATA_FILE_BYTES {
            return Err(vec![data_err(
                source_span,
                importer,
                format!("`{kind}` import `{path_text}` is {} bytes, over the {MAX_DATA_FILE_BYTES} byte limit", bytes.len()),
                "split the data file or embed smaller assets with EmbedBytes!",
            )]);
        }
        let text = match String::from_utf8(bytes) {
            Ok(t) => t,
            Err(_) => {
                return Err(vec![data_err(
                    source_span,
                    importer,
                    format!("`{kind}` import `{path_text}` is not valid UTF-8"),
                    "data imports read text files",
                )]);
            }
        };
        let parsed = if is_json {
            parse_json_text(&text, source_span)
        } else {
            parse_toml_text(&text, source_span)
        };
        let value = match parsed {
            Ok(v) => v,
            Err(msg) => {
                return Err(vec![data_err(
                    source_span,
                    importer,
                    format!("`{kind}` import `{path_text}`: {msg}"),
                    "fix the data file; the error position is in the data file, the span here is the import",
                )]);
            }
        };
        if expr_has_map_literal(&value.node) {
            needs_map = true;
        }
        resolved.push((canon, path_text));
        let ret = inferred_type(&value.node);
        std::sync::Arc::make_mut(decl).node = A::Decl::Fn(A::FnDecl {
            access: A::Access::Internal,
            name: format!("{HOLDER_PREFIX}{name}").into(),
            type_params: Vec::new(),
            params: Vec::new(),
            ret: Some(ret),
            throws: false,
            is_unsafe: false,
            is_async: false,
            is_static: false,
            is_test: false,
            is_bench: false,
            is_macro: false,
            body: A::FnBody::Block(A::Block {
                attrs: Vec::new(),
                stmts: vec![
                    A::sp(
                        A::Stmt::Var {
                            mutable: false,
                            is_static: true,
                            is_threadlocal: false,
                            name: "value".into(),
                            ty: None,
                            value,
                        },
                        source_span,
                    ),
                    A::sp(
                        A::Stmt::Return(Some(spanned(A::Expr::Ident("value".into()), source_span))),
                        source_span,
                    ),
                ],
            }),
            attrs: Vec::new(),
            docs: A::empty_docs(),
        });
    }
    if needs_map && !file_imports_map(module) {
        let at = first_data_index.unwrap_or(module.decls.len());
        let span = module.decls.get(at).map(|d| d.span).unwrap_or(Span { start: 0, end: 0 });
        let mut decls = module.decls.to_vec();
        decls.insert(
            at,
            std::sync::Arc::new(A::sp(
                A::Decl::Import(A::ImportDecl {
                    clause: A::ImportClause::Named(vec![A::ImportSpecifier {
                        name: "Map".into(),
                        alias: None,
                        is_export: false,
                        native_fn: None,
                    }]),
                    source: A::ImportSource::Module("@std/collections".to_string()),
                    source_span: span,
                }),
                span,
            )),
        );
        module.decls = std::sync::Arc::from(decls);
    }
    Ok(resolved)
}
