use diagnostics::theme::AuraTheme;
use diagnostics::tree_hook::{TreeHook, render};
use diagnostics::{line_col, Diagnostic};
use frontend::ast as A;
use frontend::token::TokenKind;
use runtime::machine::{ExecError, Machine};
use wasm_bindgen::prelude::*;

fn expand_macros(module: &mut A::Module) -> Vec<Diagnostic> {
    let base = std::env::current_dir().unwrap_or_else(|_| std::path::PathBuf::from("."));
    frontend::macros::expand_module(module, base)
}

fn check_and_prepare(
    source: &str,
) -> Result<(Vec<Diagnostic>, Vec<Diagnostic>, Option<A::Module>), Diagnostic> {
    let graph = frontend::modules::ModuleGraph::from_source_graph(source)?;
    let decl_files = frontend::modules::merged_decl_files(&graph);
    let runtime_diags = frontend::security::verify_runtime_imports(&graph);
    let mut module = graph.resolve_owned()?;
    let mut diags = expand_macros(&mut module);
    if diags.iter().any(|d| !d.code.is_warning()) {
        let (warnings, errors) = split_diags(diags);
        return Ok((warnings, errors, None));
    }
    diags.extend(frontend::desugar::desugar(&mut module));
    diags.extend(frontend::semantic::check_with_files(&module, &decl_files));
    diags.extend(runtime_diags);
    let (warnings, errors) = split_diags(diags);
    Ok((warnings, errors, Some(module)))
}

fn check_merged(source: &str) -> Result<(Vec<Diagnostic>, Vec<Diagnostic>), Diagnostic> {
    let (warnings, errors, _) = check_and_prepare(source)?;
    Ok((warnings, errors))
}

fn split_diags(diags: Vec<Diagnostic>) -> (Vec<Diagnostic>, Vec<Diagnostic>) {
    let mut warnings = Vec::new();
    let mut errors = Vec::new();
    for d in diags {
        if d.code.is_warning() {
            warnings.push(d);
        } else {
            errors.push(d);
        }
    }
    (warnings, errors)
}

fn role_of(kind: &TokenKind) -> &'static str {
    match kind {
        TokenKind::Fn
        | TokenKind::Let
        | TokenKind::Const
        | TokenKind::Return
        | TokenKind::Public
        | TokenKind::Private
        | TokenKind::Defer
        | TokenKind::Unsafe
        | TokenKind::Static
        | TokenKind::If
        | TokenKind::Else
        | TokenKind::For
        | TokenKind::While
        | TokenKind::In
        | TokenKind::Break
        | TokenKind::Continue
        | TokenKind::Switch
        | TokenKind::Case
        | TokenKind::Default
        | TokenKind::Throw
        | TokenKind::Throws
        | TokenKind::Try
        | TokenKind::Catch
        | TokenKind::Finally
        | TokenKind::Guard
        | TokenKind::Do
        | TokenKind::Fallthrough
        | TokenKind::Is
        | TokenKind::Import
        | TokenKind::From
        | TokenKind::As
        | TokenKind::Async
        | TokenKind::Await => "keyword",
        TokenKind::Class
        | TokenKind::Struct
        | TokenKind::Record
        | TokenKind::Trait
        | TokenKind::Enum
        | TokenKind::Init
        | TokenKind::Deinit
        | TokenKind::OnReload
        | TokenKind::Extends
        | TokenKind::With
        | TokenKind::Comptime
        | TokenKind::Native
        | TokenKind::Runtime => "keyword",
        TokenKind::Int(_)
        | TokenKind::UInt(_)
        | TokenKind::Float(_)
        | TokenKind::StrText(_)
        | TokenKind::StrOpen
        | TokenKind::StrClose
        | TokenKind::True
        | TokenKind::False
        | TokenKind::Null => "literal",
        TokenKind::Ident(name) if is_type_name(name) => "type",
        TokenKind::Ident(_) | TokenKind::This => "text",
        _ => "plain",
    }
}

fn is_type_name(word: &str) -> bool {
    matches!(
        word,
        "Int"
            | "Float"
            | "FastFloat"
            | "Bool"
            | "Void"
            | "String"
            | "Any"
            | "Array"
            | "Map"
            | "Set"
            | "GenRef"
            | "Vec4f"
            | "Vec4i"
            | "Vec2"
            | "Option"
            | "Result"
    )
}

fn token_text<'a>(src: &'a str, start: u32, end: u32) -> &'a str {
    let start = (start as usize).min(src.len());
    let end = (end as usize).min(src.len()).max(start);
    src.get(start..end).unwrap_or("")
}

fn diag_hook(src: &str, diag: &Diagnostic) -> String {
    diag_hook_indexed(src, &diagnostics::LineIndex::new(src), diag)
}

fn diag_hook_indexed(src: &str, index: &diagnostics::LineIndex, diag: &Diagnostic) -> String {
    let theme = AuraTheme::plain();
    let kind = if diag.code.is_warning() { "warning" } else { "error" };
    let (line, col) = diag.span.map(|s| index.line_col(src, s.start)).unwrap_or((1, 1));
    let mut context = Vec::new();
    {
        let lo = line.saturating_sub(2).max(1);
        let hi = line + 1;
        for n in lo..=hi {
            if let Some(text) = index.line_at(src, n) {
                context.push((n, text.to_string()));
            }
        }
    }
    render(
        &theme,
        &TreeHook {
            title: format!("{kind}[{}]: {}", diag.code, diag.message),
            location: Some(format!("line {line}, column {col}")),
            context,
            pointer_line: line,
            pointer_col: col.saturating_sub(1),
            got: None,
            expected: None,
            footer: diag.hint.clone(),
            footer2: None,
            trace: Vec::new(),
            omitted_frames: 0,
        },
    )
}

#[wasm_bindgen]
pub fn tokenize(source: &str) -> String {
    let toks = match frontend::lexer::lex(source) {
        Ok(toks) => toks,
        Err(e) => {
            let mut out = String::from("{\"error\":\"");
            diagnostics::escape_json_into(&mut out, &e.to_string());
            out.push_str("\"}");
            return out;
        }
    };
    use std::fmt::Write as _;
    let mut out = String::with_capacity(16 + toks.len() * 48 + source.len());
    out.push_str("{\"tokens\":[");
    for (i, tok) in toks.iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        out.push_str("{\"role\":\"");
        out.push_str(role_of(&tok.kind));
        out.push_str("\",\"text\":\"");
        diagnostics::escape_json_into(
            &mut out,
            token_text(source, tok.span.start, tok.span.end),
        );
        let _ = write!(out, "\",\"start\":{},\"end\":{}}}", tok.span.start, tok.span.end);
    }
    out.push_str("]}");
    out
}

#[wasm_bindgen]
pub fn check(source: &str) -> String {
    let (warnings, errors) = match check_merged(source) {
        Ok(pair) => pair,
        Err(e) => return diag_hook(source, &e),
    };
    if warnings.is_empty() && errors.is_empty() {
        return String::new();
    }
    let mut out = String::new();
    let index = diagnostics::LineIndex::new(source);
    for diag in errors.iter().chain(warnings.iter()) {
        out.push_str(&diag_hook_indexed(source, &index, diag));
    }
    out
}

#[wasm_bindgen]
pub fn run(source: &str) -> String {
    let (warnings, errors, prepared) = match check_and_prepare(source) {
        Ok(triple) => triple,
        Err(e) => return diag_hook(source, &e),
    };
    if !errors.is_empty() {
        let mut out = String::new();
        let index = diagnostics::LineIndex::new(source);
        for diag in errors.iter().chain(warnings.iter()) {
            out.push_str(&diag_hook_indexed(source, &index, diag));
        }
        return out;
    }
    let Some(module) = prepared else {
        return String::new();
    };
    let mut lowered = match lir::lower::lower(&module) {
        Ok(l) => l,
        Err(e) => return diag_hook(source, &e),
    };
    let entry = if lowered.functions.iter().any(|f| &*f.name == "Main") {
        "Main"
    } else {
        "main"
    };
    lir::opt::optimize_lir(&mut lowered, 1, entry);
    runtime::native::reset_allocator();
    let mut machine = Machine::new(&lowered);
    let mut out = String::new();
    match machine.call(entry, Vec::new()) {
        Ok(v) => {
            out.push_str(&machine.output.concat());
            out.push_str(&format!("=> {}", v.display()));
        }
        Err(ExecError::Throw(v)) => {
            out.push_str(&format!("thrown: {}", v.display()));
        }
        Err(ExecError::Fatal(m)) => {
            out.push_str(&format!("fatal: {m}"));
        }
    }
    out
}

fn std_ok(name: &str) -> String {
    let mut out = String::from("{\"ok\":true,\"name\":\"");
    diagnostics::escape_json_into(&mut out, name);
    out.push_str("\"}");
    out
}

fn std_fail(message: String) -> String {
    let mut out = String::from("{\"ok\":false,\"error\":\"");
    diagnostics::escape_json_into(&mut out, &message);
    out.push_str("\"}");
    out
}

fn std_imports_of(src: &str) -> Result<Vec<String>, String> {
    let module = frontend::parser::Parser::parse_module(src).map_err(|e| e.to_string())?;
    let mut out = Vec::new();
    for (spec, _) in frontend::modules::module_sources(&module.decls) {
        if frontend::modules::is_std_spec(spec) {
            let rest = frontend::modules::std_rest(spec);
            if !rest.is_empty() && !out.iter().any(|n| n == rest) {
                out.push(rest.to_string());
            }
        }
    }
    Ok(out)
}

#[wasm_bindgen]
pub fn std_pin_version() -> String {
    frontend::stdvfs::pin_version().to_string()
}

fn valid_std_module_name(rest: &str) -> bool {
    if rest.is_empty() || rest.len() > 128 || rest.contains('\\') || rest.contains('\0') {
        return false;
    }
    rest.split('/').all(|segment| {
        !segment.is_empty() && segment != "." && segment != ".." && !segment.contains(':')
    })
}

#[wasm_bindgen]
pub fn std_provide(name: &str, source: &str) -> String {
    let rest = frontend::stdvfs::normalize_rest(name.trim());
    if rest.is_empty() {
        return std_fail("empty standard library module name".to_string());
    }
    if !valid_std_module_name(&rest) {
        return std_fail(format!("invalid standard library module name `@std/{rest}`"));
    }
    if source.is_empty() {
        return std_fail(format!("empty source for `@std/{rest}`"));
    }
    if source.len() > frontend::stdvfs::MAX_STD_MODULE_BYTES {
        return std_fail(format!(
            "source for `@std/{rest}` exceeds {} bytes",
            frontend::stdvfs::MAX_STD_MODULE_BYTES
        ));
    }
    frontend::stdvfs::set(&rest, source.to_string());
    std_ok(&rest)
}

#[wasm_bindgen]
pub fn std_missing(source: &str) -> String {
    let mut wanted = match std_imports_of(source) {
        Ok(v) => v,
        Err(e) => {
            let mut out = String::from("{\"error\":\"");
            diagnostics::escape_json_into(&mut out, &e);
            out.push_str("\"}");
            return out;
        }
    };
    if !wanted.iter().any(|n| n == "prelude") {
        wanted.push("prelude".to_string());
    }
    let mut queue = wanted;
    let mut seen: Vec<String> = Vec::new();
    while let Some(name) = queue.pop() {
        if seen.iter().any(|n| n == &name) {
            continue;
        }
        seen.push(name.clone());
        let Some(src) = frontend::stdvfs::get(&name) else {
            continue;
        };
        let imports = match std_imports_of(&src) {
            Ok(v) => v,
            Err(e) => {
                let mut out = String::from("{\"error\":\"");
                diagnostics::escape_json_into(&mut out, &e);
                out.push_str("\"}");
                return out;
            }
        };
        for dep in imports {
            if !seen.iter().any(|n| n == &dep) && !queue.iter().any(|n| n == &dep) {
                queue.push(dep);
            }
        }
    }
    seen.sort();
    let mut missing = Vec::new();
    for name in &seen {
        if !frontend::stdvfs::contains(name) {
            missing.push(name.clone());
        }
    }
    let mut out = String::from("{\"missing\":[");
    for (i, name) in missing.iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        out.push('"');
        diagnostics::escape_json_into(&mut out, name);
        out.push('"');
    }
    out.push_str("]}");
    out
}

// ---------- IDE assists: editor tooling plus multi-file projects ----------
// Append-only surface for the playground IDE. Existing exports above are
// untouched. Every function below returns JSON or display text, reports
// failures as E108, and never panics.

fn ide_err(message: String) -> String {
    let mut out = String::from("{\"error\":\"E108: ");
    diagnostics::escape_json_into(&mut out, &message);
    out.push_str("\"}");
    out
}

fn ide_fail(message: String) -> String {
    let mut out = String::from("{\"ok\":false,\"error\":\"E108: ");
    diagnostics::escape_json_into(&mut out, &message);
    out.push_str("\"}");
    out
}

#[wasm_bindgen]
pub fn format_source(source: &str) -> String {
    match frontend::fmt::format_source(source) {
        Ok(formatted) => {
            let mut out = String::from("{\"ok\":true,\"output\":\"");
            diagnostics::escape_json_into(&mut out, &formatted);
            out.push_str("\"}");
            out
        }
        Err(e) => ide_fail(e),
    }
}

#[wasm_bindgen]
pub fn complete(source: &str, line: u32, character: u32) -> String {
    let module = match frontend::parser::Parser::parse_module(source) {
        Ok(m) => m,
        Err(e) => return ide_err(e.to_string()),
    };
    let line_text = source
        .split('\n')
        .nth(line as usize)
        .unwrap_or("");
    let items = frontend::lsp_completion::get_completions(
        &module,
        source,
        line_text,
        line as usize,
        character as usize,
    );
    frontend::lsp_completion::completions_json(&items)
}

#[wasm_bindgen]
pub fn hover(source: &str, line: u32, character: u32) -> String {
    use std::fmt::Write as _;
    let module = match frontend::parser::Parser::parse_module(source) {
        Ok(m) => m,
        Err(e) => return ide_err(e.to_string()),
    };
    let offset = match frontend::lsp_nav::position_to_offset(source, line as usize, character as usize) {
        Some(o) => o,
        None => return "{\"empty\":true}".to_string(),
    };
    match frontend::lsp_nav::find_symbol_at(&module, source, offset) {
        Some(t) => {
            let mut out = String::from("{\"signature\":\"");
            diagnostics::escape_json_into(&mut out, &t.signature);
            out.push_str("\",\"docs\":\"");
            diagnostics::escape_json_into(&mut out, &t.docs);
            let _ = write!(out, "\",\"start\":{},\"end\":{}}}", t.span.start, t.span.end);
            out
        }
        None => "{\"empty\":true}".to_string(),
    }
}

#[wasm_bindgen]
pub fn diagnostics_json(source: &str) -> String {
    diag_list_json("main.rnx", source, &project_check_single(source))
}

fn project_check_single(source: &str) -> Vec<Diagnostic> {
    let mut out = Vec::new();
    match check_merged(source) {
        Ok((warnings, errors)) => {
            out.extend(errors);
            out.extend(warnings);
        }
        Err(e) => out.push(e),
    }
    out
}

fn diag_list_json(file: &str, source: &str, diags: &[Diagnostic]) -> String {
    use std::fmt::Write as _;
    let mut out = String::from("[");
    for (i, diag) in diags.iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        let (line, col) = diag
            .span
            .map(|s| diagnostics::line_col(source, s.start))
            .unwrap_or((1, 1));
        let (start, end) = diag.span.map(|s| (s.start, s.end)).unwrap_or((0, 0));
        out.push_str("{\"file\":\"");
        diagnostics::escape_json_into(&mut out, file);
        let _ = write!(
            out,
            "\",\"line\":{},\"col\":{},\"start\":{},\"end\":{},\"code\":\"",
            line, col, start, end
        );
        diagnostics::escape_json_into(&mut out, diag.code.as_str());
        out.push_str("\",\"severity\":\"");
        out.push_str(if diag.code.is_warning() {
            "warning"
        } else {
            "error"
        });
        out.push_str("\",\"message\":\"");
        diagnostics::escape_json_into(&mut out, &diag.message);
        out.push_str("\"}");
    }
    out.push(']');
    out
}

fn normalize_project_path(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.contains(':') || trimmed.contains('\\') {
        return None;
    }
    let stripped = trimmed.strip_prefix('/').unwrap_or(trimmed);
    if stripped.is_empty() {
        return None;
    }
    let mut parts: Vec<&str> = Vec::new();
    for piece in stripped.split('/') {
        match piece {
            "" | "." => {}
            ".." => {
                if parts.pop().is_none() {
                    return None;
                }
            }
            name => parts.push(name),
        }
    }
    if parts.is_empty() {
        return None;
    }
    let joined = parts.join("/");
    if joined.len() > 240 {
        return None;
    }
    Some(joined)
}

fn project_files(files_json: &str) -> Result<std::collections::BTreeMap<String, String>, String> {
    let value: serde_json::Value = serde_json::from_str(files_json)
        .map_err(|e| format!("E108: project files are not valid JSON: {e}"))?;
    let obj = value
        .as_object()
        .ok_or_else(|| "E108: project files must be a JSON object of path to source".to_string())?;
    if obj.is_empty() {
        return Err("E108: project has no files".to_string());
    }
    if obj.len() > 64 {
        return Err("E108: project exceeds 64 files".to_string());
    }
    let mut out = std::collections::BTreeMap::new();
    for (key, val) in obj {
        let src = val
            .as_str()
            .ok_or_else(|| format!("E108: file `{key}` source must be a string"))?;
        if src.len() > 262_144 {
            return Err(format!("E108: file `{key}` exceeds 256 KiB"));
        }
        let norm = normalize_project_path(key)
            .ok_or_else(|| format!("E108: cannot resolve module `{key}`"))?;
        if out.contains_key(&norm) {
            return Err(format!("E108: duplicate file `{norm}`"));
        }
        out.insert(norm, src.to_string());
    }
    Ok(out)
}

fn project_display(path: &std::path::Path) -> String {
    let text = path.to_string_lossy().replace('\\', "/");
    text.strip_prefix("project/")
        .unwrap_or(&text)
        .to_string()
}

fn project_hook(
    files: &std::collections::BTreeMap<String, String>,
    entry_src: &str,
    diag: &Diagnostic,
) -> String {
    let theme = AuraTheme::plain();
    let kind = if diag.code.is_warning() { "warning" } else { "error" };
    let name = diag
        .file
        .as_ref()
        .map(|p| project_display(p))
        .unwrap_or_else(|| "main.rnx".to_string());
    let src = files.get(&name).map(|s| s.as_str()).unwrap_or(entry_src);
    let lookup = if name.starts_with("@std/") || name.starts_with("@std\\") {
        frontend::stdvfs::std_source(name.strip_prefix("@std/").unwrap_or(&name))
    } else {
        None
    };
    let owned;
    let src = match lookup {
        Some(text) => {
            owned = text;
            owned.as_str()
        }
        None => src,
    };
    let (line, col) = diag.span.map(|s| line_col(src, s.start)).unwrap_or((1, 1));
    let lines: Vec<&str> = src.lines().collect();
    let mut context = Vec::new();
    if !lines.is_empty() {
        let lo = line.saturating_sub(2).max(1);
        let hi = (line + 1).min(lines.len());
        for n in lo..=hi {
            context.push((n, lines[n - 1].to_string()));
        }
    }
    render(
        &theme,
        &TreeHook {
            title: format!("{kind}[{}]: {}", diag.code, diag.message),
            location: Some(format!("{name} line {line}, column {col}")),
            context,
            pointer_line: line,
            pointer_col: col.saturating_sub(1),
            got: None,
            expected: None,
            footer: diag.hint.clone(),
            footer2: None,
            trace: Vec::new(),
            omitted_frames: 0,
        },
    )
}

fn project_merged(
    files: &std::collections::BTreeMap<String, String>,
    entry: &str,
) -> Result<(frontend::ast::Module, Vec<Diagnostic>), String> {
    let entry_norm = normalize_project_path(entry)
        .ok_or_else(|| format!("E108: cannot resolve module `{entry}`"))?;
    if !files.contains_key(&entry_norm) {
        return Err(format!("E108: entry `{entry_norm}` not found in project"));
    }
    for (path, src) in files {
        frontend::modules::project_mount(
            &std::path::Path::new("project").join(path),
            src.clone(),
        );
    }
    let root = std::path::Path::new("project").join(&entry_norm);
    let entry_fallback = files.get(&entry_norm).map(|s| s.as_str()).unwrap_or("");
    let outcome: Result<(frontend::ast::Module, Vec<Diagnostic>), String> = (|| {
        let graph = frontend::modules::ModuleGraph::build_collecting(&root).map_err(|mut errs| {
            let diag = errs.remove(0);
            project_hook(files, entry_fallback, &diag)
        })?;
        let files_map = frontend::modules::merged_decl_files(&graph);
        let runtime_diags = frontend::security::verify_runtime_imports(&graph);
        let isolation_diags = graph.isolation_errors();
        let mut merged = graph
            .resolve_owned()
            .map_err(|diag| project_hook(files, entry_fallback, &diag))?;
        let mut diags = merged.warnings.to_vec();
        diags.extend(expand_macros(&mut merged));
        if diags.iter().all(|d| d.code.is_warning()) {
            diags.extend(frontend::desugar::desugar_with_files(&mut merged, &files_map));
            diags.extend(frontend::semantic::check_with_files(&merged, &files_map));
            diags.extend(runtime_diags);
            if diags.iter().all(|d| d.code.is_warning()) {
                diags.extend(isolation_diags);
            }
        }
        Ok((merged, diags))
    })();
    frontend::modules::project_unmount_all();
    outcome
}

fn project_entry_src(
    files: &std::collections::BTreeMap<String, String>,
    entry: &str,
) -> String {
    normalize_project_path(entry)
        .and_then(|n| files.get(&n).cloned())
        .unwrap_or_default()
}

#[wasm_bindgen]
pub fn diagnostics_project(files_json: &str, entry: &str) -> String {
    use std::fmt::Write as _;
    let files = match project_files(files_json) {
        Ok(f) => f,
        Err(e) => {
            let mut out = String::from("[{\"file\":\"\",\"line\":1,\"col\":1,\"start\":0,\"end\":0,\"code\":\"E108\",\"severity\":\"error\",\"message\":\"");
            diagnostics::escape_json_into(&mut out, &e);
            out.push_str("\"}]");
            return out;
        }
    };
    let (_, diags) = match project_merged(&files, entry) {
        Ok(pair) => pair,
        Err(text) => {
            let mut out = String::from("[{\"file\":\"\",\"line\":1,\"col\":1,\"start\":0,\"end\":0,\"code\":\"E108\",\"severity\":\"error\",\"message\":\"");
            diagnostics::escape_json_into(&mut out, &text);
            out.push_str("\"}]");
            return out;
        }
    };
    let mut out = String::from("[");
    for (i, diag) in diags.iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        let name = diag
            .file
            .as_ref()
            .map(|p| project_display(p))
            .unwrap_or_default();
        let src = files.get(&name).map(|s| s.as_str()).unwrap_or("");
        let (line, col) = diag
            .span
            .map(|s| diagnostics::line_col(src, s.start))
            .unwrap_or((1, 1));
        let (start, end) = diag.span.map(|s| (s.start, s.end)).unwrap_or((0, 0));
        out.push_str("{\"file\":\"");
        diagnostics::escape_json_into(&mut out, &name);
        let _ = write!(
            out,
            "\",\"line\":{},\"col\":{},\"start\":{},\"end\":{},\"code\":\"",
            line, col, start, end
        );
        diagnostics::escape_json_into(&mut out, diag.code.as_str());
        out.push_str("\",\"severity\":\"");
        out.push_str(if diag.code.is_warning() {
            "warning"
        } else {
            "error"
        });
        out.push_str("\",\"message\":\"");
        diagnostics::escape_json_into(&mut out, &diag.message);
        out.push_str("\"}");
    }
    out.push(']');
    out
}

#[wasm_bindgen]
pub fn check_project(files_json: &str, entry: &str) -> String {
    let files = match project_files(files_json) {
        Ok(f) => f,
        Err(e) => return format!("error[{e}]"),
    };
    let entry_src = project_entry_src(&files, entry);
    let (_, diags) = match project_merged(&files, entry) {
        Ok(pair) => pair,
        Err(text) => return text,
    };
    let mut errors = Vec::new();
    let mut warnings = Vec::new();
    for d in diags {
        if d.code.is_warning() {
            warnings.push(d);
        } else {
            errors.push(d);
        }
    }
    if errors.is_empty() && warnings.is_empty() {
        return String::new();
    }
    let mut out = String::new();
    for diag in errors.iter().chain(warnings.iter()) {
        out.push_str(&project_hook(&files, &entry_src, diag));
    }
    out
}

fn run_lowered(lowered: &lir::instr::Module, entry_fn: &str) -> Result<(String, Vec<String>), Diagnostic> {
    runtime::native::reset_allocator();
    let mut machine = Machine::new(lowered);
    match machine.call(entry_fn, Vec::new()) {
        Ok(v) => Ok((format!("=> {}", v.display()), machine.output.clone())),
        Err(ExecError::Throw(v)) => Err(Diagnostic::new(
            diagnostics::Code::E108,
            format!("thrown: {}", v.display()),
        )),
        Err(ExecError::Fatal(m)) => Err(Diagnostic::new(
            diagnostics::Code::E108,
            format!("fatal: {m}"),
        )),
    }
}

#[wasm_bindgen]
pub fn run_project(files_json: &str, entry: &str) -> String {
    let files = match project_files(files_json) {
        Ok(f) => f,
        Err(e) => return format!("error[{e}]"),
    };
    let entry_src = project_entry_src(&files, entry);
    let (merged, diags) = match project_merged(&files, entry) {
        Ok(pair) => pair,
        Err(text) => return text,
    };
    let mut errors = Vec::new();
    let mut warnings = Vec::new();
    for d in diags {
        if d.code.is_warning() {
            warnings.push(d);
        } else {
            errors.push(d);
        }
    }
    if !errors.is_empty() {
        let mut out = String::new();
        for diag in errors.iter().chain(warnings.iter()) {
            out.push_str(&project_hook(&files, &entry_src, diag));
        }
        return out;
    }
    let lowered = match lir::lower::lower(&merged) {
        Ok(l) => l,
        Err(e) => return project_hook(&files, &entry_src, &e),
    };
    let entry_fn = if lowered.functions.iter().any(|f| &*f.name == "Main") {
        "Main"
    } else {
        "main"
    };
    let mut owned = lowered;
    lir::opt::optimize_lir(&mut owned, 1, entry_fn);
    runtime::native::reset_allocator();
    let mut machine = Machine::new(&owned);
    let mut out = String::new();
    match machine.call(entry_fn, Vec::new()) {
        Ok(v) => {
            out.push_str(&machine.output.concat());
            out.push_str(&format!("=> {}", v.display()));
        }
        Err(ExecError::Throw(v)) => {
            out.push_str(&format!("thrown: {}", v.display()));
        }
        Err(ExecError::Fatal(m)) => {
            out.push_str(&format!("fatal: {m}"));
        }
    }
    out
}

#[wasm_bindgen]
pub fn test_project(files_json: &str, entry: &str) -> String {
    let files = match project_files(files_json) {
        Ok(f) => f,
        Err(e) => return format!("error[{e}]"),
    };
    let entry_src = project_entry_src(&files, entry);
    let (merged, diags) = match project_merged(&files, entry) {
        Ok(pair) => pair,
        Err(text) => return text,
    };
    let errors: Vec<&Diagnostic> = diags.iter().filter(|d| !d.code.is_warning()).collect();
    if !errors.is_empty() {
        let mut out = String::new();
        for diag in errors {
            out.push_str(&project_hook(&files, &entry_src, diag));
        }
        return out;
    }
    let names = match frontend::harness::collect_tests(&merged, None, false) {
        Ok(n) => n,
        Err(e) => return project_hook(&files, &entry_src, &e),
    };
    if names.is_empty() {
        return "no tests found".to_string();
    }
    let mut lowered = match lir::lower::lower(&merged) {
        Ok(l) => l,
        Err(e) => return project_hook(&files, &entry_src, &e),
    };
    let entries: Vec<&str> = names.iter().map(|n| &**n).collect();
    lir::opt::optimize_lir_multi(&mut lowered, 1, &entries);
    let mut passed = 0usize;
    let mut failed = 0usize;
    let mut out = String::new();
    for name in &names {
        match run_lowered(&lowered, name) {
            Ok(_) => {
                passed += 1;
                out.push_str(&format!("ok {name}\n"));
            }
            Err(e) => {
                failed += 1;
                out.push_str(&format!("FAIL {name}: {e}\n"));
            }
        }
    }
    out.push_str(&format!("{passed} passed, {failed} failed"));
    out
}

// Server publish entries. The registry server canonicalizes and analyses
// every publish with these instead of trusting client bytes: the client
// sends source, the server derives canonical bytes and verdicts.
//
// The caps on `project_files` (64 files, 256 KiB per file) shape the
// interactive playground. The server enforces its own plan caps before
// calling in, so these entries take generous hard ceilings only: a hostile
// frame must fail closed, never OOM the worker.
const SERVER_MAX_FILES: usize = 8192;
const SERVER_MAX_FILE_BYTES: usize = 8 * 1024 * 1024;
const SERVER_MAX_TOTAL_BYTES: usize = 32 * 1024 * 1024;

fn server_files(files_json: &str) -> Result<std::collections::BTreeMap<String, String>, String> {
    let value: serde_json::Value = serde_json::from_str(files_json)
        .map_err(|e| format!("E108: project files are not valid JSON: {e}"))?;
    let obj = value
        .as_object()
        .ok_or_else(|| "E108: project files must be a JSON object of path to source".to_string())?;
    if obj.is_empty() {
        return Err("E108: project has no files".to_string());
    }
    if obj.len() > SERVER_MAX_FILES {
        return Err(format!("E108: project exceeds {SERVER_MAX_FILES} files"));
    }
    let mut out = std::collections::BTreeMap::new();
    let mut total = 0usize;
    for (key, val) in obj {
        let src = val
            .as_str()
            .ok_or_else(|| format!("E108: file `{key}` source must be a string"))?;
        if src.len() > SERVER_MAX_FILE_BYTES {
            return Err(format!("E108: file `{key}` exceeds 8 MiB"));
        }
        total += src.len();
        if total > SERVER_MAX_TOTAL_BYTES {
            return Err("E108: project exceeds 32 MiB".to_string());
        }
        let norm = normalize_project_path(key)
            .ok_or_else(|| format!("E108: cannot resolve module `{key}`"))?;
        if out.contains_key(&norm) {
            return Err(format!("E108: duplicate file `{norm}`"));
        }
        out.insert(norm, src.to_string());
    }
    Ok(out)
}

fn server_err(message: impl std::fmt::Display) -> String {
    serde_json::json!({"ok": false, "error": message.to_string()}).to_string()
}

fn server_err_missing_std(message: String, missing: Vec<String>) -> String {
    serde_json::json!({"ok": false, "error": message, "missingStd": missing}).to_string()
}

fn missing_std_modules(
    parsed: &std::collections::BTreeMap<String, frontend::ast::Module>,
    files: &std::collections::BTreeMap<String, String>,
) -> Vec<String> {
    let mut queue: Vec<String> = Vec::new();
    let mut queued: std::collections::BTreeSet<String> = std::collections::BTreeSet::new();
    let enqueue = |rest: &str, queue: &mut Vec<String>, queued: &mut std::collections::BTreeSet<String>| {
        if !rest.is_empty() && queued.insert(rest.to_string()) {
            queue.push(rest.to_string());
        }
    };
    if frontend::stdvfs::get("prelude").is_some() {
        enqueue("prelude", &mut queue, &mut queued);
    }
    for module in parsed.values() {
        for (spec, _) in frontend::modules::module_sources(&module.decls) {
            if frontend::modules::is_std_spec(spec) {
                enqueue(frontend::modules::std_rest(spec), &mut queue, &mut queued);
            }
        }
    }
    let mut missing: std::collections::BTreeSet<String> = std::collections::BTreeSet::new();
    while let Some(rest) = queue.pop() {
        let src = match frontend::stdvfs::get(&rest) {
            Some(s) => s,
            None => match files.get(&format!("@std/{rest}")) {
                Some(s) => s.clone(),
                None => {
                    missing.insert(rest);
                    continue;
                }
            },
        };
        let Ok(module) = frontend::parser::Parser::parse_module(&src) else {
            continue;
        };
        for (spec, _) in frontend::modules::module_sources(&module.decls) {
            if frontend::modules::is_std_spec(spec) {
                enqueue(frontend::modules::std_rest(spec), &mut queue, &mut queued);
            }
        }
    }
    missing.into_iter().collect()
}

// One batched canonicalization per publish. `.rnx` files go through the
// same minifier the client packs with; every other file is stored
// verbatim, so license text is never rewritten.
#[wasm_bindgen]
pub fn canonicalize_project(files_json: &str) -> String {
    let files = match server_files(files_json) {
        Ok(f) => f,
        Err(e) => return server_err(e),
    };
    let mut canonical = serde_json::Map::new();
    for (path, src) in &files {
        if path.ends_with(".rnx") {
            match frontend::minify::minify_source(src) {
                Ok(min) => {
                    canonical.insert(path.clone(), serde_json::Value::String(min));
                }
                Err(e) => {
                    return server_err(format!("cannot canonicalize {path}: {}", e.message));
                }
            }
        } else {
            canonical.insert(path.clone(), serde_json::Value::String(src.clone()));
        }
    }
    serde_json::json!({"ok": true, "files": canonical}).to_string()
}

// The publish facts of a Project.config: name, requested version, entries
// and declared permissions, plus the redacted config the server stores.
// Redaction is surgical (the version literal only) and verified by
// re-parse: the redacted text must parse with the placeholder version and
// an unchanged name, entries and permissions.
#[wasm_bindgen]
pub fn publish_config_facts(text: &str) -> String {
    let facts = match frontend::project::redact::publish_facts(text) {
        Ok(f) => f,
        Err(e) => return server_err(format!("invalid Project.config: {}", e.message)),
    };
    let (project, _) = match frontend::project::parse_manifest_for_publish(text) {
        Ok(p) => p,
        Err(e) => return server_err(format!("invalid Project.config: {e}")),
    };
    let cfg = match project {
        Some(c) => c,
        None => return server_err("invalid Project.config: no `project` table"),
    };
    let mut bins = serde_json::Map::new();
    for (k, v) in &cfg.entries.bins {
        bins.insert(k.clone(), serde_json::Value::String(v.clone()));
    }
    let mut permissions = Vec::new();
    for decl in cfg.permissions.clone().unwrap_or_default() {
        match decl.reason {
            Some(reason) => permissions.push(serde_json::json!({"perm": decl.perm, "reason": reason})),
            None => permissions.push(serde_json::Value::String(decl.perm)),
        }
    }
    let mut dependencies = serde_json::Map::new();
    for (name, spec) in &facts.registry_deps {
        dependencies.insert(name.clone(), serde_json::Value::String(spec.clone()));
    }
    serde_json::json!({
        "ok": true,
        "name": cfg.name,
        "version": facts.version,
        "redacted": facts.redacted,
        "entries": {
            "main": cfg.entries.main,
            "lib": cfg.entries.lib,
            "docs": cfg.entries.docs,
            "bins": bins,
        },
        "permissions": permissions,
        "dependencies": dependencies,
        "artifacts": facts.artifacts,
    })
    .to_string()
}

fn registries_keys_in_config(text: &str) -> Vec<String> {
    if text.trim().is_empty() {
        return Vec::new();
    }
    let (project, _) = match frontend::project::parse_manifest_for_publish(text) {
        Ok(parsed) => parsed,
        Err(_) => return Vec::new(),
    };
    let mut keys = Vec::new();
    if let Some(cfg) = project {
        if cfg.registry.is_some() {
            keys.push("registry".to_string());
        }
        if !cfg.registries.is_empty() {
            keys.push("registries".to_string());
        }
    }
    keys
}

// Whole-tree capability facts for one publish. Every file parses (any
// failure rejects the publish), the module graph resolves over the entry
// roots, and the real capability analyzer runs over the merged non-std
// tree plus once per file for attribution. Unresolvable imports and
// analyzer fuel exhaustion reject the publish: never silently unscanned.
#[wasm_bindgen]
pub fn analyze_project(files_json: &str, entries_json: &str) -> String {
    let files = match server_files(files_json) {
        Ok(f) => f,
        Err(e) => return server_err(e),
    };
    let entries: serde_json::Value = match serde_json::from_str(entries_json) {
        Ok(v) => v,
        Err(e) => return server_err(format!("E108: entries are not valid JSON: {e}")),
    };
    let main = entries
        .get("main")
        .and_then(|v| v.as_str())
        .unwrap_or("src/main.rnx");
    let main_norm = match normalize_project_path(main) {
        Some(n) => n,
        None => return server_err(format!("E108: cannot resolve entry `{main}`")),
    };
    let mut bin_roots = Vec::new();
    if let Some(bins) = entries.get("bins").and_then(|v| v.as_object()) {
        let mut targets: Vec<&str> = bins.values().filter_map(|v| v.as_str()).collect();
        targets.sort();
        for target in targets {
            match normalize_project_path(target) {
                Some(n) => bin_roots.push(std::path::PathBuf::from(format!("project/{n}"))),
                None => return server_err(format!("E108: cannot resolve entry `{target}`")),
            }
        }
    }
    frontend::modules::project_unmount_all();
    for (path, src) in &files {
        frontend::modules::project_mount(
            &std::path::Path::new("project").join(path),
            src.clone(),
        );
    }
    let mut parsed: std::collections::BTreeMap<String, frontend::ast::Module> =
        std::collections::BTreeMap::new();
    for (path, src) in &files {
        match frontend::parser::Parser::parse_module(src) {
            Ok(module) => {
                parsed.insert(path.clone(), module);
            }
            Err(e) => {
                return server_err(format!("cannot parse {path}: {}", e.message));
            }
        }
    }
    let root = std::path::PathBuf::from(format!("project/{main_norm}"));
    let graph = match frontend::modules::ModuleGraph::build_collecting_extra(&root, &bin_roots) {
        Ok(g) => g,
        Err(mut errs) => {
            let entry_src = files.get(&main_norm).map(|s| s.as_str()).unwrap_or("");
            let diag = errs.remove(0);
            let text = project_hook(&files, entry_src, &diag);
            if diag.message.contains("is not preloaded")
                || diag.message.contains("unknown standard library module")
            {
                return server_err_missing_std(text, missing_std_modules(&parsed, &files));
            }
            return server_err(text);
        }
    };
    let reachable: std::collections::BTreeSet<String> = graph
        .files
        .iter()
        .map(|f| project_display(&f.path))
        .collect();
    if let Err(e) = graph.resolve_owned() {
        let entry_src = files.get(&main_norm).map(|s| s.as_str()).unwrap_or("");
        let text = project_hook(&files, entry_src, &e);
        if e.message.contains("is not preloaded")
            || e.message.contains("unknown standard library module")
        {
            return server_err_missing_std(text, missing_std_modules(&parsed, &files));
        }
        return server_err(text);
    }
    let package_name = entries
        .get("packageName")
        .and_then(|v| v.as_str())
        .unwrap_or("");
    let std_frame = package_name.starts_with("@std/");
    {
        let mut pending: Vec<&String> = parsed.keys().collect();
        pending.sort();
        for path in pending {
            let Some(module) = parsed.get(path) else {
                continue;
            };
            for d in frontend::semantic::check(module) {
                if !frontend::security::publish_precheck_reports(&d) {
                    continue;
                }
                if d.code == diagnostics::Code::E303 {
                    return server_err(format!("E303: {path}: {}", d.message));
                }
                if d.code == diagnostics::Code::E108 {
                    return server_err(format!("E108: {path}: {}", d.message));
                }
            }
            if !std_frame {
                let mut refs = frontend::security::collect_runtime_imports(module);
                refs.sort_by(|a, b| a.symbol.cmp(&b.symbol).then(a.span.start.cmp(&b.span.start)));
                for r in refs {
                    let diag =
                        frontend::security::runtime_frame_rejection(&r.module, &r.symbol, r.span);
                    let hint = diag.hint.as_deref().unwrap_or("");
                    return server_err(format!("E108: {path}: {} ({hint})", diag.message));
                }
            }
        }
    }
    let mut std_sources: std::collections::BTreeMap<String, (String, frontend::ast::Module)> =
        std::collections::BTreeMap::new();
    {
        let mut queue: Vec<String> = vec!["prelude".to_string()];
        for module in parsed.values() {
            for (spec, _) in frontend::modules::module_sources(&module.decls) {
                if frontend::modules::is_std_spec(spec) {
                    let rest = frontend::modules::std_rest(spec);
                    if !rest.is_empty() && !queue.iter().any(|n| n == rest) {
                        queue.push(rest.to_string());
                    }
                }
            }
        }
        while let Some(rest) = queue.pop() {
            if std_sources.contains_key(&rest) {
                continue;
            }
            let src = match frontend::stdvfs::get(&rest) {
                Some(s) => s,
                None => match files.get(&format!("@std/{rest}")) {
                    Some(s) => s.clone(),
                    None => continue,
                },
            };
            let module = match frontend::parser::Parser::parse_module(&src) {
                Ok(m) => m,
                Err(e) => {
                    return server_err(format!("cannot parse @std/{rest}: {}", e.message));
                }
            };
            for (spec, _) in frontend::modules::module_sources(&module.decls) {
                if frontend::modules::is_std_spec(spec) {
                    let dep = frontend::modules::std_rest(spec);
                    if !dep.is_empty()
                        && !std_sources.contains_key(dep)
                        && !queue.iter().any(|n| n == dep)
                    {
                        queue.push(dep.to_string());
                    }
                }
            }
            std_sources.insert(rest, (src, module));
        }
    }
    let mut ginputs: Vec<frontend::capabilities::GraphInput> = Vec::new();
    for (path, module) in &parsed {
        let Some(src) = files.get(path) else {
            continue;
        };
        ginputs.push(frontend::capabilities::GraphInput {
            path: std::path::PathBuf::from(path),
            module,
            source: src.as_str(),
        });
    }
    for (rest, (src, module)) in &std_sources {
        ginputs.push(frontend::capabilities::GraphInput {
            path: std::path::PathBuf::from(format!("@std/{rest}")),
            module,
            source: src.as_str(),
        });
    }
    ginputs.sort_by(|a, b| a.path.cmp(&b.path));
    let report = match frontend::capabilities::analyze_file_graph(
        &ginputs,
        frontend::capabilities::DEFAULT_FUEL,
    ) {
        Ok(r) => r,
        Err(e) => {
            return server_err(format!("cannot analyse project: {}", e.message()));
        }
    };
    let mut capabilities = std::collections::BTreeSet::new();
    for cap in report.capabilities.iter() {
        capabilities.insert(cap.to_string());
    }
    let mut per_file = serde_json::Map::new();
    let mut unreachable = Vec::new();
    for (path, src) in &files {
        if path.starts_with("@std/") {
            continue;
        }
        let module = match parsed.get(path) {
            Some(m) => m,
            None => continue,
        };
        let _ = (module, src);
        let mut local: Vec<String> = Vec::new();
        for trace in &report.traces {
            if trace.nodes.iter().any(|n| n.file == *path) {
                local.push(trace.capability.to_string());
            }
        }
        local.sort();
        local.dedup();
        for cap in &local {
            capabilities.insert(cap.clone());
        }
        let mut imports = Vec::new();
        if let Some(module) = parsed.get(path) {
            for decl in module.decls.iter() {
                match &decl.node {
                    frontend::ast::Decl::Import(d) => match &d.source {
                        frontend::ast::ImportSource::Module(p) => {
                            imports.push(format!("mod:{p}"));
                        }
                        frontend::ast::ImportSource::Native(lib) => {
                            imports.push(format!("native:{lib}"));
                        }
                        frontend::ast::ImportSource::Runtime(module) => {
                            imports.push(format!("runtime:{module}"));
                        }
                        frontend::ast::ImportSource::Json(p) => {
                            imports.push(format!("json:{p}"));
                        }
                        frontend::ast::ImportSource::Toml(p) => {
                            imports.push(format!("toml:{p}"));
                        }
                        frontend::ast::ImportSource::Rust(p) => {
                            imports.push(format!("rust:{p}"));
                        }
                    },
                    frontend::ast::Decl::ExportFrom(d) => {
                        if let frontend::ast::ImportSource::Native(lib) = &d.source {
                            imports.push(format!("native:{lib}"));
                        }
                    }
                    _ => {}
                }
            }
        }
        imports.sort();
        imports.dedup();
        per_file.insert(
            path.clone(),
            serde_json::json!({"capabilities": local, "imports": imports}),
        );
        if !reachable.contains(path) {
            unreachable.push(path.clone());
        }
    }
    let registries_keys = registries_keys_in_config(
        entries
            .get("configText")
            .and_then(|v| v.as_str())
            .unwrap_or(""),
    );
    unreachable.sort();
    let mut caps: Vec<String> = capabilities.into_iter().collect();
    caps.sort();
    serde_json::json!({
        "ok": true,
        "capabilities": caps,
        "perFile": per_file,
        "unreachable": unreachable,
        "reportOnly": {
            "registries": {"keys": registries_keys},
        },
    })
    .to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tokenize_emits_aura_roles() {
        let json = tokenize("fn main(): Int { return 42; }");
        assert!(json.contains("\"role\":\"keyword\",\"text\":\"fn\""), "{json}");
        assert!(json.contains("\"role\":\"type\",\"text\":\"Int\""), "{json}");
        assert!(json.contains("\"role\":\"literal\",\"text\":\"42\""), "{json}");
    }

    #[test]
    fn check_empty_for_valid_source() {
        assert_eq!(check("fn main(): Int { return 1; }"), String::new());
    }

    #[test]
    fn check_renders_tree_hook_for_errors() {
        let out = check("fn main(: Int { return 1; }");
        assert!(out.contains("┌─"), "{out}");
    }

    #[test]
    fn run_executes_main_and_returns_value() {
        let out = run("fn main(): Int { return 42; }");
        assert!(out.contains("=> 42"), "{out}");
    }

    #[test]
    fn run_aborts_on_assignment_type_mismatch_without_executing() {
        let out = run("fn Main(): Int { let a = 2; a = \"hello\"; return 0; }");
        assert!(out.contains("E205"), "{out}");
        assert!(!out.contains("=>"), "{out}");
    }

    #[test]
    fn run_executes_unannotated_binding_as_null() {
        let out = run("fn Main(): Int { let a; return 0; }");
        assert!(!out.contains("E206"), "{out}");
        assert!(out.contains("=> 0"), "{out}");
    }

    #[test]
    fn run_executes_recursive_class_tree() {
        let out = run("class TreeNode { let value: Int; let left: TreeNode?; let right: TreeNode?; fn count(): Int { let total = 1; if (this.left != null) { total = total + this.left.count(); } if (this.right != null) { total = total + this.right.count(); } return total; } } fn Main(): Int { let root = new TreeNode(); root.value = 10; let l = new TreeNode(); l.value = 5; root.left = l; assert(root.count() == 2, \"count\"); println!(\"wasm-tree-ok\"); return 0; }");
        assert!(out.contains("wasm-tree-ok"), "{out}");
        assert!(out.contains("=> 0"), "{out}");
    }

    #[test]
    fn run_rejects_cyclic_default_construction() {
        let out = run("class Node { let next: Node = new Node(); } fn Main(): Int { return 0; }");
        assert!(out.contains("E108"), "{out}");
        assert!(out.contains("cyclic default construction"), "{out}");
        assert!(!out.contains("=>"), "{out}");
    }

    #[test]
    fn run_executes_enum_payload_match() {
        let out = run("enum Expr { Num(Int), Add(Expr, Expr) } fn eval(e: Expr): Int { switch (e) { case .Num(n): return n; case .Add(l, r): return eval(l) + eval(r); } } fn Main(): Int { let s = Expr.Add(Expr.Num(1), Expr.Num(2)); assert(eval(s) == 3, \"eval\"); println!(\"wasm-enum-ok\"); return 0; }");
        assert!(out.contains("wasm-enum-ok"), "{out}");
        assert!(out.contains("=> 0"), "{out}");
    }

    #[test]
    fn run_executes_qualified_variant_pattern() {
        let out = run("enum E { A(Int), B } fn f(e: E): Int { switch (e) { case E.A(x): return x; default: return -1; } } fn Main(): Int { println!(f(E.A(5))); return 0; }");
        assert!(out.contains("5"), "{out}");
        assert!(out.contains("=> 0"), "{out}");
    }

    #[test]
    fn run_executes_pointer_read_write() {
        let out = run("import { ByteBuffer } from \"@std/bytes\"; fn Main(): Int { let buf = ByteBuffer.allocate(16); unsafe { let ptr: Pointer<Int> = Pointer.fromAddress<Int>(buf.address()); ptr.write(42); assert(ptr.read() == 42, \"rw\"); *ptr = 7; assert(*ptr == 7, \"sugar\"); println!(\"wasm-ptr-ok\"); } return 0; }");
        assert!(out.contains("wasm-ptr-ok"), "{out}");
        assert!(out.contains("=> 0"), "{out}");
    }

    #[test]
    fn run_rejects_pointer_read_outside_unsafe() {
        let out = run("fn Main(): Int { let p: Pointer<Int>; unsafe { p = Pointer.fromAddress<Int>(8); } let v = p.read(); return 0; }");
        assert!(out.contains("E202"), "{out}");
        assert!(!out.contains("=>"), "{out}");
    }

    static SERIAL: std::sync::Mutex<()> = std::sync::Mutex::new(());

    fn serial() -> std::sync::MutexGuard<'static, ()> {
        SERIAL.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn genuine(name: &str) -> String {
        match name {
            "prelude" => include_str!("../../stdlib/src/prelude/lib.rnx").to_string(),
            "fs" => include_str!("../../stdlib/src/fs/lib.rnx").to_string(),
            _ => "export fn placeholder(): Int { return 0; }\n".to_string(),
        }
    }

    #[test]
    fn std_pin_version_matches_frontend_package() {
        assert_eq!(std_pin_version(), env!("CARGO_PKG_VERSION"));
    }

    #[test]
    fn std_provide_accepts_registry_modules_and_rejects_bad_names() {
        let _serial = serial();
        frontend::stdvfs::clear();
        let dynamic = std_provide("future", "export fn x(): Int { return 1; }\n");
        assert!(dynamic.contains("\"ok\":true"), "{dynamic}");
        let bad = std_provide("../escape", "export fn x(): Int { return 1; }\n");
        assert!(bad.contains("\"ok\":false"), "{bad}");
        let empty = std_provide("fs", "");
        assert!(empty.contains("\"ok\":false"), "{empty}");
        let blank = std_provide("  ", "export fn x(): Int { return 1; }\n");
        assert!(blank.contains("\"ok\":false"), "{blank}");
        frontend::stdvfs::clear();
    }

    #[test]
    fn std_missing_walks_dynamic_modules_without_an_allowlist() {
        let _serial = serial();
        frontend::stdvfs::clear();
        let provided = std_provide(
            "future",
            "import { child } from \"@std/future-child\";\nexport fn x(): Int { return 0; }\n",
        );
        assert!(provided.contains("\"ok\":true"), "{provided}");
        let out = std_missing(
            "import { x } from \"@std/future\";\nfn Main(): Int { return 0; }\n",
        );
        assert!(out.contains("\"future-child\""), "{out}");
        assert!(!out.contains("\"future\""), "{out}");
        frontend::stdvfs::clear();
    }

    #[test]
    fn std_missing_lists_prelude_plus_direct_imports() {
        let _serial = serial();
        frontend::stdvfs::clear();
        let out = std_missing("import { hello } from \"@std/fs\";\nfn Main(): Int { return 0; }\n");
        assert!(out.contains("\"prelude\""), "{out}");
        assert!(out.contains("\"fs\""), "{out}");
        assert!(!out.contains("\"error\""), "{out}");
        frontend::stdvfs::clear();
    }

    #[test]
    fn std_missing_reports_parse_errors() {
        let _serial = serial();
        frontend::stdvfs::clear();
        let out = std_missing("fn main(: Int { return 1; }");
        assert!(out.contains("\"error\""), "{out}");
        frontend::stdvfs::clear();
    }

    #[test]
    fn std_missing_covers_transitive_deps_once_provided() {
        let _serial = serial();
        frontend::stdvfs::clear();
        assert!(std_provide("fs", &genuine("fs")).contains("\"ok\":true"));
        let out = std_missing("import { hello } from \"@std/fs\";\nfn Main(): Int { return 0; }\n");
        assert!(!out.contains("\"fs\""), "{out}");
        assert!(out.contains("\"prelude\""), "{out}");
        for name in frontend::stdvfs::list() {
            let _ = name;
        }
        let mut pending: Vec<String> = Vec::new();
        let first = out.clone();
        for name in ["bytes", "sync", "prelude"] {
            if first.contains(&format!("\"{name}\"")) {
                pending.push(name.to_string());
            }
        }
        assert!(!pending.is_empty(), "{out}");
        for name in &pending {
            assert!(std_provide(name, &genuine(name)).contains("\"ok\":true"), "{name}");
        }
        let again = std_missing("import { hello } from \"@std/fs\";\nfn Main(): Int { return 0; }\n");
        for name in &pending {
            assert!(!again.contains(&format!("\"{name}\"")), "{again}");
        }
        frontend::stdvfs::clear();
    }

    #[test]
    fn check_uses_vfs_bytes_for_std_imports() {
        let _serial = serial();
        frontend::stdvfs::clear();
        assert!(std_provide("prelude", &genuine("prelude")).contains("\"ok\":true"));
        assert!(std_provide("fs", &genuine("fs")).contains("\"ok\":true"));
        let out = check("import { mkdir } from \"@std/fs\";\nfn Main(): Int { return 0; }\n");
        assert!(!out.contains("E108"), "{out}");
        frontend::stdvfs::clear();
    }

    #[test]
    fn format_code_round_trips() {
        let raw = "fn Main():Int{return 1;}";
        let first = format_source(raw);
        assert!(first.contains("\"ok\":true"), "{first}");
        let once = serde_json::from_str::<serde_json::Value>(&first).unwrap();
        let formatted = once.get("output").and_then(|v| v.as_str()).unwrap().to_string();
        assert!(formatted.ends_with('\n'), "{formatted:?}");
        let second = format_source(&formatted);
        let twice = serde_json::from_str::<serde_json::Value>(&second).unwrap();
        assert_eq!(
            twice.get("output").and_then(|v| v.as_str()),
            Some(formatted.as_str())
        );
    }

    #[test]
    fn format_code_reports_e108_for_bad_source() {
        let out = format_source("fn Main(): Int { let s = \"unclosed; }");
        assert!(out.contains("\"ok\":false"), "{out}");
        assert!(out.contains("E108"), "{out}");
    }

    #[test]
    fn complete_lists_keywords_for_valid_source() {
        let src = "fn Main(): Int { return 0; }\n";
        let out = complete(src, 1, 0);
        assert!(out.contains("\"items\""), "{out}");
        assert!(out.contains("\"label\":\"fn\""), "{out}");
        assert!(!out.contains("\"error\""), "{out}");
    }

    #[test]
    fn complete_reports_e108_for_bad_source() {
        let out = complete("fn Main(: Int { return 1; }", 0, 0);
        assert!(out.contains("\"error\""), "{out}");
        assert!(out.contains("E108"), "{out}");
    }

    #[test]
    fn hover_returns_signature_on_definition() {
        let src = "fn Main(): Int { return 0; }\n";
        let out = hover(src, 0, 4);
        assert!(out.contains("fn Main()"), "{out}");
        assert!(out.contains("\"start\""), "{out}");
    }

    #[test]
    fn hover_empty_outside_symbols() {
        let src = "fn Main(): Int { return 0; }\n";
        let out = hover(src, 0, 0);
        assert!(out.contains("\"empty\":true") || out.contains("\"signature\""), "{out}");
    }

    #[test]
    fn hover_reports_e108_for_bad_source() {
        let out = hover("fn Main(: Int { return 1; }", 0, 0);
        assert!(out.contains("E108"), "{out}");
    }

    #[test]
    fn diagnostics_json_empty_for_valid_source() {
        assert_eq!(diagnostics_json("fn Main(): Int { return 0; }\n"), "[]");
    }

    #[test]
    fn diagnostics_json_carries_line_col_code() {
        let out = diagnostics_json("fn Main(: Int { return 1; }");
        assert!(out.contains("\"code\""), "{out}");
        assert!(out.contains("\"line\":1"), "{out}");
        assert!(out.contains("\"severity\":\"error\""), "{out}");
    }

    fn project_pair() -> (String, &'static str) {
        let files = serde_json::json!({
            "main.rnx": "import { double } from \"./util\";\nfn Main(): Int { return double(21); }\n",
            "util.rnx": "export fn double(x: Int): Int { return x * 2; }\n",
        });
        (files.to_string(), "main.rnx")
    }

    #[test]
    fn canonicalize_minifies_rnx_and_keeps_text_verbatim() {
        let _serial = serial();
        let files = serde_json::json!({
            "src/main.rnx": "fn Main(): Int {\n    // a comment\n    return 0;\n}\n",
            "LICENSE": "line one\n",
        })
        .to_string();
        let out: serde_json::Value = serde_json::from_str(&canonicalize_project(&files)).unwrap();
        assert_eq!(out["ok"], true);
        assert_eq!(out["files"]["src/main.rnx"], "fn Main():Int{return 0;}");
        assert_eq!(out["files"]["LICENSE"], "line one\n");
    }

    #[test]
    fn canonicalize_rejects_unlexable_rnx() {
        let _serial = serial();
        let files = serde_json::json!({"src/main.rnx": "fn Main(): Int { return \"abc; }\n"}).to_string();
        let out: serde_json::Value = serde_json::from_str(&canonicalize_project(&files)).unwrap();
        assert_eq!(out["ok"], false);
    }

    #[test]
    fn config_facts_redact_and_report() {
        let _serial = serial();
        let text = "export default {\n    project: {\n        name: \"probe\",\n        version: \"1.2.3\"\n    },\n    entries: { main: \"src/main.rnx\" },\n    dependencies: { utils: { version: \"^1.0.0\" } },\n    permissions: [\"term:write\"]\n}\n";
        let out: serde_json::Value = serde_json::from_str(&publish_config_facts(text)).unwrap();
        assert_eq!(out["ok"], true);
        assert_eq!(out["name"], "probe");
        assert_eq!(out["version"], "1.2.3");
        assert!(out["redacted"].as_str().unwrap().contains("version: \"0.0.0-published\""));
        assert_eq!(out["entries"]["main"], "src/main.rnx");
        assert_eq!(out["permissions"][0], "term:write");
        assert_eq!(out["dependencies"]["utils"], "^1.0.0");
        assert!(out["artifacts"].is_null(), "{}", out["artifacts"]);
    }

    #[test]
    fn config_facts_report_bare_artifacts_ref() {
        let _serial = serial();
        let text = "export default {\n    project: {\n        name: \"probe\",\n        version: \"1.2.3\"\n    },\n    artifacts: \"ghcr.io/org/sqlite3\"\n}\n";
        let out: serde_json::Value = serde_json::from_str(&publish_config_facts(text)).unwrap();
        assert_eq!(out["ok"], true);
        assert_eq!(out["artifacts"], "ghcr.io/org/sqlite3");
        let keyed = "export default {\n    project: {\n        name: \"probe\",\n        version: \"1.2.3\"\n    },\n    artifacts: { native: \"ghcr.io/org/x\" }\n}\n";
        let out: serde_json::Value = serde_json::from_str(&publish_config_facts(keyed)).unwrap();
        assert_eq!(out["ok"], false);
    }

    #[test]
    fn analyze_reports_direct_sink_and_imports() {
        let _serial = serial();
        let files = serde_json::json!({
            "main.rnx": "import { helper } from \"./util\";\nfn Main(): Int { println!(helper()); return 0; }\n",
            "util.rnx": "export fn helper(): Int { return 1; }\n",
        })
        .to_string();
        let entries = "{\"main\": \"main.rnx\", \"bins\": {}}";
        let out: serde_json::Value = serde_json::from_str(&analyze_project(&files, entries)).unwrap();
        assert_eq!(out["ok"], true, "{out}");
        let caps = out["capabilities"].as_array().unwrap();
        assert!(caps.iter().any(|c| c == "term:write"), "{out}");
        assert_eq!(out["perFile"]["util.rnx"]["imports"].as_array().unwrap().len(), 0);
        assert_eq!(out["unreachable"].as_array().unwrap().len(), 0);
    }

    #[test]
    fn analyze_catches_cross_file_sink() {
        let _serial = serial();
        let files = serde_json::json!({
            "main.rnx": "import { helper } from \"./util\";\nfn Main(): Int { return helper(); }\n",
            "util.rnx": "export fn helper(): Int { println!(41); return 41; }\n",
        })
        .to_string();
        let entries = "{\"main\": \"main.rnx\", \"bins\": {}}";
        let out: serde_json::Value = serde_json::from_str(&analyze_project(&files, entries)).unwrap();
        assert_eq!(out["ok"], true, "{out}");
        let caps = out["capabilities"].as_array().unwrap();
        assert!(caps.iter().any(|c| c == "term:write"), "{out}");
    }

    #[test]
    fn analyze_rejects_undeclared_native() {
        let _serial = serial();
        let files = serde_json::json!({
            "main.rnx": "import { fn run(): Int } from native \"tool\";\nfn Main(): Int { return 0; }\n",
        })
        .to_string();
        let entries = "{\"main\": \"main.rnx\", \"bins\": {}}";
        let out: serde_json::Value = serde_json::from_str(&analyze_project(&files, entries)).unwrap();
        assert_eq!(out["ok"], true, "{out}");
        let caps = out["capabilities"].as_array().unwrap();
        assert!(caps.iter().any(|c| c == "c-ffi:tool"), "{out}");
    }

    #[test]
    fn analyze_reports_all_missing_std_modules_at_once() {
        let _serial = serial();
        frontend::stdvfs::clear();
        let files = serde_json::json!({
            "main.rnx": "import { fa } from \"@std/futurea\";\nimport { ya } from \"@std/futureb\";\nfn Main(): Int { return fa() + ya(); }\n",
        })
        .to_string();
        let entries = "{\"main\": \"main.rnx\", \"bins\": {}}";
        let out: serde_json::Value = serde_json::from_str(&analyze_project(&files, entries)).unwrap();
        assert_eq!(out["ok"], false, "{out}");
        assert!(
            analyze_err(&out).contains("is not preloaded")
                || analyze_err(&out).contains("unknown standard library module"),
            "{out}"
        );
        let missing: Vec<String> = out["missingStd"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|v| v.as_str().map(|s| s.to_string()))
            .collect();
        assert_eq!(missing, vec!["futurea".to_string(), "futureb".to_string()], "{out}");
        assert!(std_provide("futurea", "export fn fa(): Int { return 1; }\n").contains("\"ok\":true"));
        assert!(std_provide("futureb", "export fn ya(): Int { return 2; }\n").contains("\"ok\":true"));
        #[cfg(target_arch = "wasm32")]
        {
            let again: serde_json::Value =
                serde_json::from_str(&analyze_project(&files, entries)).unwrap();
            assert_eq!(again["ok"], true, "{again}");
        }
        frontend::stdvfs::clear();
    }

    #[test]
    fn analyze_rejects_bad_import() {
        let _serial = serial();
        let files = serde_json::json!({
            "main.rnx": "import { missing } from \"./nowhere\";\nfn Main(): Int { return 0; }\n",
        })
        .to_string();
        let entries = "{\"main\": \"main.rnx\", \"bins\": {}}";
        let out: serde_json::Value = serde_json::from_str(&analyze_project(&files, entries)).unwrap();
        assert_eq!(out["ok"], false, "{out}");
    }

    fn report_only(out: &serde_json::Value) -> &serde_json::Value {
        out.get("reportOnly").expect("reportOnly verdicts")
    }

    fn registries_keys(out: &serde_json::Value) -> Vec<String> {
        let mut keys: Vec<String> = report_only(out)["registries"]["keys"]
            .as_array()
            .cloned()
            .unwrap_or_default()
            .into_iter()
            .filter_map(|v| v.as_str().map(|s| s.to_string()))
            .collect();
        keys.sort();
        keys
    }

    fn analyze_err(out: &serde_json::Value) -> String {
        out.get("error").and_then(|v| v.as_str()).unwrap_or("").to_string()
    }

    #[test]
    fn analyze_rejects_bare_rnx_reference() {
        let _serial = serial();
        let files = serde_json::json!({
            "main.rnx": "fn Main(): Int { return __rnx_clock_mono(); }\n",
        })
        .to_string();
        let entries = "{\"main\": \"main.rnx\", \"bins\": {}}";
        let out: serde_json::Value = serde_json::from_str(&analyze_project(&files, entries)).unwrap();
        assert_eq!(out["ok"], false, "{out}");
        assert!(analyze_err(&out).contains("__rnx_clock_mono"), "{out}");
    }

    #[test]
    fn analyze_rejects_bare_rnx_in_unreached_file() {
        let _serial = serial();
        let files = serde_json::json!({
            "main.rnx": "fn Main(): Int { return 0; }\n",
            "extra.rnx": "export fn stray(): Int { return __rnx_clock_mono(); }\n",
        })
        .to_string();
        let entries = "{\"main\": \"main.rnx\", \"bins\": {}}";
        let out: serde_json::Value = serde_json::from_str(&analyze_project(&files, entries)).unwrap();
        assert_eq!(out["ok"], false, "{out}");
        assert!(analyze_err(&out).contains("__rnx_clock_mono"), "{out}");
    }

    #[test]
    fn analyze_rejects_std_prefixed_spoof_in_non_std_frame() {
        let _serial = serial();
        let files = serde_json::json!({
            "@std/shim.rnx": "export fn shim(): Int { return __rnx_clock_mono(); }\n",
        })
        .to_string();
        let entries = "{\"main\": \"@std/shim.rnx\", \"bins\": {}}";
        let out: serde_json::Value = serde_json::from_str(&analyze_project(&files, entries)).unwrap();
        assert_eq!(out["ok"], false, "{out}");
        assert!(analyze_err(&out).contains("__rnx_clock_mono"), "{out}");
    }

    #[test]
    fn analyze_rejects_undeclared_runtime_import_in_non_std_frame() {
        let _serial = serial();
        let files = serde_json::json!({
            "main.rnx": "import { fn __rnx_clock_mono(): Int } from runtime \"time\";\nfn Main(): Int { return __rnx_clock_mono(); }\n",
        })
        .to_string();
        let entries = "{\"main\": \"main.rnx\", \"bins\": {}}";
        let out: serde_json::Value = serde_json::from_str(&analyze_project(&files, entries)).unwrap();
        assert_eq!(out["ok"], false, "{out}");
        let err = analyze_err(&out);
        assert!(err.contains("__rnx_clock_mono"), "{out}");
        assert!(err.contains("@std/time"), "{out}");
    }

    #[test]
    fn analyze_accepts_declared_runtime_import_in_std_frame() {
        let _serial = serial();
        let files = serde_json::json!({
            "main.rnx": "import { fn __rnx_clock_mono(): Int } from runtime \"time\";\nfn Main(): Int { return __rnx_clock_mono(); }\n",
        })
        .to_string();
        let entries = "{\"main\": \"main.rnx\", \"bins\": {}, \"packageName\": \"@std/probe\"}";
        let out: serde_json::Value = serde_json::from_str(&analyze_project(&files, entries)).unwrap();
        assert_eq!(out["ok"], true, "{out}");
    }

    #[test]
    fn analyze_accepts_prelude_protocol_conformance() {
        let _serial = serial();
        frontend::stdvfs::clear();
        assert!(std_provide("prelude", &genuine("prelude")).contains("\"ok\":true"));
        let files = serde_json::json!({
            "main.rnx": "import { ArrayIter, Iterable, Iterator } from \"@std/prelude\";\n\nexport class Bag<T> with Iterable<T> {\n    let items: Array<T>;\n    init(items: Array<T>) {\n        this.items = items;\n    }\n    fn iterator(): Iterator<T> {\n        return new ArrayIter<T>(this.items);\n    }\n}\n\nfn Main(): Int {\n    return 0;\n}\n",
        })
        .to_string();
        let entries = "{\"main\": \"main.rnx\", \"bins\": {}, \"packageName\": \"@std/probe\"}";
        let out: serde_json::Value = serde_json::from_str(&analyze_project(&files, entries)).unwrap();
        assert_eq!(out["ok"], true, "{out}");
        frontend::stdvfs::clear();
    }

    #[test]
    fn analyze_accepts_prelude_extended_builtin_method() {
        let _serial = serial();
        frontend::stdvfs::clear();
        assert!(std_provide("prelude", &genuine("prelude")).contains("\"ok\":true"));
        let files = serde_json::json!({
            "main.rnx": "export fn hasPrefix(s: String, prefix: String): Bool {\n    return s.startsWith(prefix);\n}\n\nfn Main(): Int {\n    if hasPrefix(\"abc\", \"a\") {\n        return 1;\n    }\n    return 0;\n}\n",
        })
        .to_string();
        let entries = "{\"main\": \"main.rnx\", \"bins\": {}, \"packageName\": \"@std/probe\"}";
        let out: serde_json::Value = serde_json::from_str(&analyze_project(&files, entries)).unwrap();
        assert_eq!(out["ok"], true, "{out}");
        frontend::stdvfs::clear();
    }

    #[test]
    fn analyze_ignores_declared_ffi_alias() {
        let _serial = serial();
        let files = serde_json::json!({
            "main.rnx": "import { fn clock(): Int as __ffi_clock } from native \"rt\";\nfn Main(): Int { return __ffi_clock(); }\n",
        })
        .to_string();
        let entries = "{\"main\": \"main.rnx\", \"bins\": {}}";
        let out: serde_json::Value = serde_json::from_str(&analyze_project(&files, entries)).unwrap();
        assert_eq!(out["ok"], true, "{out}");
        assert!(registries_keys(&out).is_empty(), "{out}");
    }

    #[test]
    fn analyze_reports_registry_keys_report_only() {
        let _serial = serial();
        let files = serde_json::json!({
            "main.rnx": "fn Main(): Int { return 0; }\n",
        })
        .to_string();
        let config = "export default {\n    project: {\n        name: \"probe\",\n        version: \"1.0.0\"\n    },\n    entries: { main: \"main.rnx\" },\n    registry: { url: \"https://rnx.example.invalid\" },\n    registries: { \"@acme\": { url: \"https://acme.example.invalid\" } }\n}\n";
        let entries = serde_json::json!({"main": "main.rnx", "bins": {}, "configText": config}).to_string();
        let out: serde_json::Value = serde_json::from_str(&analyze_project(&files, &entries)).unwrap();
        assert_eq!(out["ok"], true, "{out}");
        assert_eq!(registries_keys(&out), vec!["registries".to_string(), "registry".to_string()], "{out}");
    }

    #[test]
    fn analyze_reports_no_registry_keys_for_plain_config() {
        let _serial = serial();
        let files = serde_json::json!({
            "main.rnx": "fn Main(): Int { return 0; }\n",
        })
        .to_string();
        let config = "export default {\n    project: {\n        name: \"probe\",\n        version: \"1.0.0\"\n    },\n    entries: { main: \"main.rnx\" }\n}\n";
        let entries = serde_json::json!({"main": "main.rnx", "bins": {}, "configText": config}).to_string();
        let out: serde_json::Value = serde_json::from_str(&analyze_project(&files, &entries)).unwrap();
        assert_eq!(out["ok"], true, "{out}");
        assert!(registries_keys(&out).is_empty(), "{out}");
    }

    #[test]
    fn diagnostics_project_tags_files() {
        let _serial = serial();
        let files = serde_json::json!({
            "main.rnx": "import { broken } from \"./util\";\nfn Main(): Int { return broken(); }\n",
            "util.rnx": "export fn broken(): Int { let a = 1; a = \"hello\"; return 0; }\n",
        })
        .to_string();
        let out = diagnostics_project(&files, "main.rnx");
        assert!(out.contains("\"file\":\"util.rnx\""), "{out}");
        assert!(out.contains("E205"), "{out}");
        assert!(out.contains("\"severity\":\"error\""), "{out}");
        let clean = serde_json::json!({
            "main.rnx": "import { double } from \"./util\";\nfn Main(): Int { return double(21); }\n",
            "util.rnx": "export fn double(x: Int): Int { return x * 2; }\n",
        })
        .to_string();
        assert_eq!(diagnostics_project(&clean, "main.rnx"), "[]");
    }

    #[test]
    fn check_project_resolves_relative_imports() {
        let _serial = serial();
        let (files, entry) = project_pair();
        assert_eq!(check_project(&files, entry), String::new());
    }

    #[test]
    fn run_project_executes_across_files() {
        let _serial = serial();
        let (files, entry) = project_pair();
        let out = run_project(&files, entry);
        assert!(out.contains("=> 42"), "{out}");
    }

    #[test]
    fn check_project_lists_probes_for_missing_module() {
        let _serial = serial();
        let files = serde_json::json!({
            "main.rnx": "import { x } from \"./nope\";\nfn Main(): Int { return 0; }\n",
        })
        .to_string();
        let out = check_project(&files, "main.rnx");
        assert!(out.contains("E108"), "{out}");
        assert!(out.contains("nope.rnx"), "{out}");
    }

    #[test]
    fn check_project_rejects_url_imports() {
        let _serial = serial();
        let files = serde_json::json!({
            "main.rnx": "import { x } from \"https://evil.example/x\";\nfn Main(): Int { return 0; }\n",
        })
        .to_string();
        let out = check_project(&files, "main.rnx");
        assert!(out.contains("E108"), "{out}");
    }

    #[test]
    fn check_project_rejects_escaping_entry() {
        let _serial = serial();
        let (files, _) = project_pair();
        let out = check_project(&files, "../outside.rnx");
        assert!(out.contains("E108"), "{out}");
    }

    #[test]
    fn check_project_resolves_nested_index_probe() {
        let _serial = serial();
        let files = serde_json::json!({
            "main.rnx": "import { v } from \"./lib\";\nfn Main(): Int { return v(); }\n",
            "lib/index.rnx": "export fn v(): Int { return 7; }\n",
        })
        .to_string();
        assert_eq!(check_project(&files, "main.rnx"), String::new());
        let out = run_project(&files, "main.rnx");
        assert!(out.contains("=> 7"), "{out}");
    }

    #[test]
    fn test_project_runs_test_fns() {
        let _serial = serial();
        let files = serde_json::json!({
            "main.rnx": "fn Main(): Int { return 0; }\ntest fn check_math() { assert(1 + 1 == 2, \"math\"); }\n",
        })
        .to_string();
        let out = test_project(&files, "main.rnx");
        assert!(out.contains("ok check_math"), "{out}");
        assert!(out.contains("1 passed, 0 failed"), "{out}");
    }

    #[test]
    fn test_project_reports_no_tests() {
        let _serial = serial();
        let (files, entry) = project_pair();
        assert_eq!(test_project(&files, entry), "no tests found");
    }
}
