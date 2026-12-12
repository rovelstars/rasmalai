use crate::lsp::json::{parse_json, JVal};
use diagnostics::{escape_json, line_col};
use std::collections::HashMap;
use std::io::{BufRead, Write};
use std::sync::mpsc::RecvTimeoutError;
use std::time::{Duration, Instant};

const DIAG_DEBOUNCE: Duration = Duration::from_millis(150);

pub enum RpcId {
    Num(String),
    Str(String),
}

impl RpcId {
    fn render(&self) -> String {
        match self {
            RpcId::Num(raw) => raw.clone(),
            RpcId::Str(s) => format!("\"{}\"", escape_json(s)),
        }
    }
}

fn read_message(reader: &mut impl BufRead) -> Option<String> {
    let mut content_length: Option<usize> = None;
    loop {
        let mut line = String::new();
        match reader.read_line(&mut line) {
            Ok(0) => return None,
            Ok(_) => {}
            Err(_) => return None,
        }
        let trimmed = line.trim();
        if trimmed.is_empty() {
            break;
        }
        if let Some(value) = trimmed.strip_prefix("Content-Length:") {
            content_length = value.trim().parse::<usize>().ok();
        }
    }
    let length = content_length?;
    let mut buf = vec![0u8; length];
    reader.read_exact(&mut buf).ok()?;
    String::from_utf8(buf).ok()
}

fn send(text: &str) {
    print!("Content-Length: {}\r\n\r\n{text}", text.len());
    let _ = std::io::stdout().flush();
}

fn send_response(id: &RpcId, result_json: &str) {
    send(&format!("{{\"jsonrpc\":\"2.0\",\"id\":{},\"result\":{result_json}}}", id.render()));
}

fn send_error(id: &RpcId, code: i64, message: &str) {
    send(&format!(
        "{{\"jsonrpc\":\"2.0\",\"id\":{},\"error\":{{\"code\":{code},\"message\":\"{}\"}}}}",
        id.render(),
        escape_json(message)
    ));
}

fn send_notification(method: &str, params_json: &str) {
    send(&format!("{{\"jsonrpc\":\"2.0\",\"method\":\"{method}\",\"params\":{params_json}}}"));
}

fn rpc_id(value: &JVal) -> Option<RpcId> {
    match value.get("id") {
        Some(JVal::Num(raw)) => Some(RpcId::Num(raw.clone())),
        Some(JVal::Str(s)) => Some(RpcId::Str(s.clone())),
        _ => None,
    }
}

fn lsp_range(src: &str, start: u32, end: u32) -> String {
    let (sl, sc) = line_col(src, start);
    let (el, ec) = line_col(src, end);
    format!(
        "{{\"start\":{{\"line\":{},\"character\":{}}},\"end\":{{\"line\":{},\"character\":{}}}}}",
        sl.saturating_sub(1),
        sc.saturating_sub(1),
        el.saturating_sub(1),
        ec.saturating_sub(1),
    )
}

fn is_config_uri(uri: &str) -> bool {
    let base = uri.rsplit('/').next().unwrap_or(uri);
    base == frontend::project::MANIFEST_FILE || base == frontend::deplock::LOCK_FILE
}

fn is_manifest_uri(uri: &str) -> bool {
    uri.rsplit('/').next().unwrap_or(uri) == frontend::project::MANIFEST_FILE
}

fn uri_dir(uri: &str) -> Option<std::path::PathBuf> {
    let path = uri.strip_prefix("file://").unwrap_or(uri);
    std::path::Path::new(path).parent().map(|p| p.to_path_buf())
}

fn line_range_json(line_0: usize) -> String {
    format!(
        "{{\"start\":{{\"line\":{line_0},\"character\":0}},\"end\":{{\"line\":{line_0},\"character\":10000}}}}"
    )
}

fn analyze_config(uri: &str, src: &str) -> String {
    let root = uri_dir(uri);
    let mut items: Vec<String> = Vec::new();
    if is_manifest_uri(uri) {
        for issue in
            frontend::project::validate_manifest_text(src, root.as_deref())
        {
            items.push(format!(
                "{{\"range\":{},\"severity\":{},\"code\":\"{}\",\"source\":\"rasmalai\",\"message\":\"{}\"}}",
                line_range_json(issue.line),
                if issue.error { 1 } else { 2 },
                issue.code.as_str(),
                escape_json(&issue.message),
            ));
        }
        if let Some(root) = root
            && let Ok(Some(lock)) = frontend::deplock::ProjectDepLock::load(&root)
            && let Ok(Some(config)) = frontend::project::ProjectConfig::load_from_dir(&root)
            && let Err(diag) = frontend::deplock::verify_lock(&root, &config, &lock)
        {
            items.push(format!(
                "{{\"range\":{},\"severity\":1,\"code\":\"{}\",\"source\":\"rasmalai\",\"message\":\"Project.deplock: {}\"}}",
                line_range_json(0),
                diag.code.as_str(),
                escape_json(&diag.message),
            ));
        }
    } else if let Err(msg) = frontend::deplock::ProjectDepLock::parse(src) {
        items.push(format!(
            "{{\"range\":{},\"severity\":1,\"code\":\"E108\",\"source\":\"rasmalai\",\"message\":\"{}\"}}",
            line_range_json(0),
            escape_json(&msg),
        ));
    }
    format!(
        "{{\"uri\":\"{}\",\"diagnostics\":[{}]}}",
        escape_json(uri),
        items.join(",")
    )
}

fn config_section_at(src: &str, line: usize) -> String {
    config_section_at_indexed(&diagnostics::LineIndex::new(src), src, line)
}

fn config_section_at_indexed(index: &diagnostics::LineIndex, src: &str, line: usize) -> String {
    let mut stack: Vec<String> = Vec::new();
    for li in 0..=line {
        let Some(l) = index.line_at(src, li + 1) else {
            break;
        };
        let t = l.trim();
        if let Some((key, _)) = t.split_once(':') {
            let key = key.trim().trim_matches('"').trim();
            if !key.is_empty()
                && key.chars().all(|c| c.is_alphanumeric() || c == '_' || c == '-')
                && t.ends_with('{')
            {
                stack.push(key.to_string());
                continue;
            }
        }
        let opens = t.chars().filter(|&c| c == '{').count();
        let closes = t.chars().filter(|&c| c == '}').count();
        for _ in 0..closes.saturating_sub(opens) {
            stack.pop();
        }
    }
    stack.last().cloned().unwrap_or_default()
}

fn config_word_at(line_text: &str, character: usize) -> String {
    let chars: Vec<char> = line_text.chars().collect();
    let mut col = character.min(chars.len());
    while col > 0 && (chars[col - 1].is_alphanumeric() || chars[col - 1] == '_' || chars[col - 1] == '-') {
        col -= 1;
    }
    let start = col;
    while col < chars.len() && (chars[col].is_alphanumeric() || chars[col] == '_' || chars[col] == '-') {
        col += 1;
    }
    chars[start..col].iter().collect()
}

fn analyze(uri: &str, src: &str) -> String {
    let ((warnings, errors), lints) = frontend::check::check_and_lint_source(src);
    let mut items: Vec<String> = Vec::new();
    for diag in &errors {
        let (start, end) = match diag.span {
            Some(span) => (span.start, span.end),
            None => (0, 0),
        };
        items.push(format!(
            "{{\"range\":{},\"severity\":1,\"code\":\"{}\",\"source\":\"rasmalai\",\"message\":\"{}\"}}",
            lsp_range(src, start, end),
            diag.code.as_str(),
            escape_json(&diag.message),
        ));
    }
    for diag in &warnings {
        let (start, end) = match diag.span {
            Some(span) => (span.start, span.end),
            None => (0, 0),
        };
        items.push(format!(
            "{{\"range\":{},\"severity\":2,\"code\":\"{}\",\"source\":\"rasmalai\",\"message\":\"{}\"}}",
            lsp_range(src, start, end),
            diag.code.as_str(),
            escape_json(&diag.message),
        ));
    }
    for lint in lints {
        items.push(format!(
            "{{\"range\":{},\"severity\":2,\"code\":\"{}\",\"source\":\"rasmalai\",\"message\":\"{}\"}}",
            lsp_range(src, lint.span.start, lint.span.end),
            lint.code,
            escape_json(&lint.message),
        ));
    }
    format!(
        "{{\"uri\":\"{}\",\"diagnostics\":[{}]}}",
        escape_json(uri),
        items.join(",")
    )
}

fn publish(uri: &str, src: &str) {
    if is_config_uri(uri) {
        send_notification("textDocument/publishDiagnostics", &analyze_config(uri, src));
    } else if uri.ends_with(".rnx") {
        send_notification("textDocument/publishDiagnostics", &analyze(uri, src));
    } else {
        publish_empty(uri);
    }
}

fn publish_empty(uri: &str) {
    send_notification(
        "textDocument/publishDiagnostics",
        &format!("{{\"uri\":\"{}\",\"diagnostics\":[]}}", escape_json(uri)),
    );
}

fn config_hover(src: &str, line: usize, character: usize) -> Option<String> {
    let index = diagnostics::LineIndex::new(src);
    let line_text = index.line_at(src, line + 1)?;
    let word = config_word_at(line_text, character);
    if word.is_empty() {
        return None;
    }
    let section = config_section_at_indexed(&index, src, line);
    if line_text.trim_start().starts_with('[') {
        let name = word.trim_matches(['[', ']']);
        let doc = frontend::project::manifest_section_doc(name)?;
        return Some(format!("```rnx\n{name}\n```\n\n{doc}"));
    }
    let doc = frontend::project::manifest_field_doc(&section, &word)?;
    Some(format!("```rnx\n{word}\n```\n\n{doc}"))
}

fn config_value_completions(
    root: Option<&std::path::Path>,
    section: &str,
    key: &str,
) -> Vec<frontend::lsp_completion::CompletionItem> {
    let mut items = Vec::new();
    let item = |label: &str, detail: &str| frontend::lsp_completion::CompletionItem {
        label: label.to_string(),
        kind: 12,
        detail: detail.to_string(),
        insert_text: label.to_string(),
    };
    match (section, key) {
        ("project", "version") => {
            items.push(item("\"0.1.0\"", "SemVer major.minor.patch"));
        }
        ("entries", "main") => {
            if let Some(root) = root {
                let found = collect_rnx_files_cached(root);
                for rel in found.iter().take(20) {
                    items.push(item(
                        &format!("\"{rel}\""),
                        "main entry file relative to the project root",
                    ));
                }
            }
            if items.is_empty() {
                items.push(item("\"src/main.rnx\"", "default main entry file"));
            }
        }
        ("dependencies", _) => {
            items.push(item(
                "{ path = \"\" }",
                "local path dependency with its own Project.config",
            ));
            items.push(item(
                "{ git = \"\", rev = \"\" }",
                "pinned git dependency (tag or commit, never a branch)",
            ));
        }
        ("workspace", "members") => {
            if let Some(root) = root
                && let Ok(entries) = std::fs::read_dir(root)
            {
                let mut dirs: Vec<String> = entries
                    .flatten()
                    .filter(|e| {
                        e.path().is_dir() && e.path().join(frontend::project::MANIFEST_FILE).is_file()
                    })
                    .map(|e| e.file_name().to_string_lossy().into_owned())
                    .collect();
                dirs.sort();
                for d in dirs.iter().take(20) {
                    items.push(item(
                        &format!("\"{d}\""),
                        "workspace member package",
                    ));
                }
            }
        }
        _ => {}
    }
    items
}

fn collect_rnx_files_cached(root: &std::path::Path) -> Vec<String> {
    static CACHE: std::sync::Mutex<
        Option<(std::path::PathBuf, Vec<(std::path::PathBuf, std::time::SystemTime)>, Vec<String>)>,
    > = std::sync::Mutex::new(None);
    {
        let guard = CACHE.lock().unwrap_or_else(|e| e.into_inner());
        if let Some((cached_root, stamps, found)) = guard.as_ref()
            && cached_root == root
            && stamps.iter().all(|(dir, mtime)| {
                std::fs::metadata(dir).is_ok_and(|m| m.modified().is_ok_and(|t| t == *mtime))
            })
        {
            return found.clone();
        }
    }
    let mut found = Vec::new();
    let mut stamps = Vec::new();
    collect_rnx_files_stamp(root, root, &mut found, &mut stamps, 3);
    found.sort();
    let mut guard = CACHE.lock().unwrap_or_else(|e| e.into_inner());
    *guard = Some((root.to_path_buf(), stamps, found.clone()));
    found
}

fn collect_rnx_files_stamp(
    root: &std::path::Path,
    dir: &std::path::Path,
    out: &mut Vec<String>,
    stamps: &mut Vec<(std::path::PathBuf, std::time::SystemTime)>,
    depth: usize,
) {
    if depth == 0 {
        return;
    }
    if let Ok(mtime) = std::fs::metadata(dir).and_then(|m| m.modified()) {
        stamps.push((dir.to_path_buf(), mtime));
    }
    let entries = match std::fs::read_dir(dir) {
        Ok(e) => e,
        Err(_) => return,
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            let name = entry.file_name().to_string_lossy().into_owned();
            if name == "target" || name == ".git" || name == ".rnx" {
                continue;
            }
            collect_rnx_files_stamp(root, &path, out, stamps, depth - 1);
        } else if path.extension().is_some_and(|e| e == "rnx") {
            let rel = path
                .strip_prefix(root)
                .map(|p| p.to_string_lossy().replace('\\', "/"))
                .unwrap_or_else(|_| path.to_string_lossy().replace('\\', "/"));
            out.push(rel);
        }
    }
}

fn config_key_at(line_text: &str) -> Option<String> {
    let before_eq = line_text.split(':').next()?;
    let key = before_eq.trim().trim_matches('"');
    if key.is_empty() || key.contains(' ') || key.contains('[') || key.contains('{') {
        return None;
    }
    if !key.chars().all(|c| c.is_alphanumeric() || c == '_' || c == '-') {
        return None;
    }
    Some(key.to_string())
}

fn config_completions(
    src: &str,
    line: usize,
    line_text: &str,
    root: Option<std::path::PathBuf>,
) -> Option<String> {
    let t = line_text.trim();
    let mut items = Vec::new();
    if t.starts_with('[') {
        for section in frontend::project::manifest_sections() {
            items.push(frontend::lsp_completion::CompletionItem {
                label: format!("[{section}]"),
                kind: 14,
                detail: "section".to_string(),
                insert_text: format!("[{section}]"),
            });
        }
    } else {
        let section = config_section_at(src, line);
        if line_text.contains(':') {
            if let Some(key) = config_key_at(line_text) {
                let values = config_value_completions(root.as_deref(), &section, &key);
                if !values.is_empty() {
                    return Some(frontend::lsp_completion::completions_json(&values));
                }
            }
        }
        for key in frontend::project::manifest_keys(&section) {
            let detail = frontend::project::manifest_field_doc(&section, key)
                .unwrap_or("")
                .to_string();
            items.push(frontend::lsp_completion::CompletionItem {
                label: (*key).to_string(),
                kind: 10,
                detail,
                insert_text: format!("{key}: "),
            });
        }
        if items.is_empty() {
            return None;
        }
    }
    Some(frontend::lsp_completion::completions_json(&items))
}

fn request_doc<'a>(
    message: &JVal,
    docs: &'a HashMap<String, String>,
) -> Option<(String, &'a str)> {
    let uri = message
        .get("params")
        .and_then(|p| p.get("textDocument"))
        .and_then(|d| d.get("uri"))
        .and_then(|u| u.as_str())?;
    let src = docs.get(uri)?;
    Some((uri.to_string(), src.as_str()))
}

fn request_position(message: &JVal) -> Option<(usize, usize)> {
    let position = message.get("params").and_then(|p| p.get("position"))?;
    let line = match position.get("line") {
        Some(JVal::Num(raw)) => raw.parse::<usize>().ok()?,
        _ => return None,
    };
    let character = match position.get("character") {
        Some(JVal::Num(raw)) => raw.parse::<usize>().ok()?,
        _ => return None,
    };
    Some((line, character))
}

fn request_offset(message: &JVal, src: &str) -> Option<usize> {
    let (line, character) = request_position(message)?;
    frontend::lsp_nav::position_to_offset(src, line, character)
}

pub struct NavCache {
    versions: HashMap<String, u64>,
    modules: HashMap<String, (u64, std::sync::Arc<frontend::ast::Module>)>,
    indexes: HashMap<String, (u64, std::sync::Arc<frontend::lsp_nav::NavIndex>)>,
}

impl NavCache {
    fn new() -> Self {
        NavCache {
            versions: HashMap::new(),
            modules: HashMap::new(),
            indexes: HashMap::new(),
        }
    }

    fn touch(&mut self, uri: &str) {
        *self.versions.entry(uri.to_string()).or_insert(0) += 1;
        self.modules.remove(uri);
        self.indexes.remove(uri);
    }

    fn close(&mut self, uri: &str) {
        self.versions.remove(uri);
        self.modules.remove(uri);
        self.indexes.remove(uri);
    }

    fn nav_index(
        &mut self,
        uri: &str,
        src: &str,
    ) -> Option<std::sync::Arc<frontend::lsp_nav::NavIndex>> {
        let version = *self.versions.get(uri)?;
        if let Some((v, index)) = self.indexes.get(uri) {
            if *v == version {
                return Some(index.clone());
            }
        }
        let module = self.module(uri, src)?;
        let index = std::sync::Arc::new(frontend::lsp_nav::NavIndex::new(&module, src));
        self.indexes.insert(uri.to_string(), (version, index.clone()));
        Some(index)
    }

    fn module(&mut self, uri: &str, src: &str) -> Option<std::sync::Arc<frontend::ast::Module>> {
        let version = *self.versions.get(uri)?;
        if let Some((v, m)) = self.modules.get(uri) {
            if *v == version {
                return Some(m.clone());
            }
        }
        let module = frontend::parser::Parser::parse_module(src).ok()?;
        let arc = std::sync::Arc::new(module);
        self.modules.insert(uri.to_string(), (version, arc.clone()));
        Some(arc)
    }
}

fn lookup_symbol(
    message: &JVal,
    docs: &HashMap<String, String>,
    cache: &mut NavCache,
) -> Option<frontend::lsp_nav::SymbolTarget> {
    let (uri, src) = request_doc(message, docs)?;
    let offset = request_offset(message, src)?;
    let index = cache.nav_index(&uri, src)?;
    index.find_symbol_at(offset)
}

fn hover_target(message: &JVal, docs: &HashMap<String, String>, cache: &mut NavCache) -> Option<(String, String)> {
    lookup_symbol(message, docs, cache).map(|target| (target.signature, target.docs))
}

fn definition_target(message: &JVal, docs: &HashMap<String, String>, cache: &mut NavCache) -> Option<(String, u32, u32)> {
    let (uri, _) = request_doc(message, docs)?;
    let target = lookup_symbol(message, docs, cache)?;
    Some((uri, target.span.start, target.span.end))
}

fn parse_for_nav(
    cache: &mut NavCache,
    uri: &str,
    src: &str,
    line: usize,
) -> Option<(std::sync::Arc<frontend::ast::Module>, String)> {
    if let Some(module) = cache.module(uri, src) {
        return Some((module, src.to_string()));
    }
    let mut lines: Vec<&str> = src.split('\n').collect();
    if line >= lines.len() {
        return None;
    }
    lines[line] = "";
    let blanked = lines.join("\n");
    frontend::parser::Parser::parse_module(&blanked)
        .ok()
        .map(|module| (std::sync::Arc::new(module), blanked))
}

fn formatting_edit(message: &JVal, docs: &HashMap<String, String>) -> String {
    let (uri, src) = match request_doc(message, docs) {
        Some(doc) => doc,
        None => return "null".to_string(),
    };
    let formatted = if is_manifest_uri(&uri) {
        match frontend::project::format_manifest_text(src) {
            Ok(formatted) => formatted,
            Err(_) => return "null".to_string(),
        }
    } else if is_config_uri(&uri) {
        match frontend::deplock::ProjectDepLock::parse(src) {
            Ok(lock) => lock.to_rnx(),
            Err(_) => return "null".to_string(),
        }
    } else {
        match frontend::fmt::format_source(src) {
            Ok(formatted) => formatted,
            Err(_) => return "null".to_string(),
        }
    };
    if formatted == src {
        return "[]".to_string();
    }
    let (last_line, last_col) = if src.ends_with('\n') {
        (src.lines().count(), 0)
    } else {
        let count = src.lines().count();
        let col = src.lines().last().map(|l| l.chars().count()).unwrap_or(0);
        (count.saturating_sub(1), col)
    };
    format!(
        "[{{\"range\":{{\"start\":{{\"line\":0,\"character\":0}},\"end\":{{\"line\":{last_line},\"character\":{last_col}}}}},\"newText\":\"{}\"}}]",
        escape_json(&formatted)
    )
}

fn semantic_tokens_json(src: &str, module: &frontend::ast::Module) -> String {
    let mut data: Vec<u32> = Vec::new();
    let mut prev_line = 0u32;
    let mut prev_col = 0u32;
    let line_index = diagnostics::LineIndex::new(src);
    for span in frontend::semantic_tokens::parameter_spans(&module) {
        let (line, col) =
            frontend::lsp_nav::offset_to_position_indexed(&line_index, src, span.start as usize);
        let len = src
            .get(span.start as usize..span.end as usize)
            .map(|s| s.chars().count())
            .unwrap_or(0);
        let (line, col, len) = (line as u32, col as u32, len as u32);
        data.push(line - prev_line);
        data.push(if line == prev_line { col - prev_col } else { col });
        data.push(len);
        data.push(0);
        data.push(0);
        prev_line = line;
        prev_col = col;
    }
    format!(
        "{{\"data\":[{}]}}",
        data.iter().map(|n| n.to_string()).collect::<Vec<_>>().join(",")
    )
}

fn e105_fix(src: &str, start: usize, end: usize) -> Option<(String, usize, usize, String)> {
    let bytes = src.as_bytes();
    if end > bytes.len() || start > end {
        return None;
    }
    match src.get(start..end) {
        Some("fn") => {
            let mut e = end;
            while e < bytes.len() && (bytes[e] == b' ' || bytes[e] == b'\t') {
                e += 1;
            }
            Some(("Convert to arrow lambda".to_string(), start, e, String::new()))
        }
        Some("=>") => {
            let line_start = src.get(..start)?.rfind('\n').map(|i| i + 1).unwrap_or(0);
            let line_end = src.get(start..)?.find('\n').map(|i| start + i).unwrap_or(src.len());
            let line = src.get(line_start..line_end)?;
            let indent: String = line.chars().take_while(|c| *c == ' ' || *c == '\t').collect();
            let after = src.get(start + 2..line_end)?;
            let mut tail = after.trim_end();
            tail = match tail.strip_suffix(';') {
                Some(t) => t,
                None => tail,
            };
            if tail.contains(';') {
                return None;
            }
            let expr = tail.trim();
            if expr.is_empty() || expr.contains('\n') {
                return None;
            }
            let replace_end = line_end - (after.len() - after.trim_end().len());
            let new_text = format!("{{\n{indent}    return {expr};\n{indent}}}");
            Some(("Convert to block body".to_string(), start, replace_end, new_text))
        }
        _ => None,
    }
}

fn code_actions_json(uri: &str, src: &str, diags: &JVal) -> String {
    let mut actions = Vec::new();
    if let JVal::Arr(items) = diags {
        for diag in items {
            if diag.get("code").and_then(|c| c.as_str()) != Some("E105") {
                continue;
            }
            let pos = |key: &str| {
                let obj = diag.get("range")?.get(key)?;
                let line = match obj.get("line") {
                    Some(JVal::Num(raw)) => raw.parse::<usize>().ok()?,
                    _ => return None,
                };
                let character = match obj.get("character") {
                    Some(JVal::Num(raw)) => raw.parse::<usize>().ok()?,
                    _ => return None,
                };
                Some((line, character))
            };
            let ((sl, sc), (el, ec)) = match (pos("start"), pos("end")) {
                (Some(a), Some(b)) => (a, b),
                _ => continue,
            };
            let (start, end) = match (
                frontend::lsp_nav::position_to_offset(src, sl, sc),
                frontend::lsp_nav::position_to_offset(src, el, ec),
            ) {
                (Some(a), Some(b)) => (a, b),
                _ => continue,
            };
            if let Some((title, es, ee, text)) = e105_fix(src, start, end) {
                actions.push(format!(
                    "{{\"title\":\"{}\",\"kind\":\"quickfix\",\"edit\":{{\"changes\":{{\"{}\":[{{\"range\":{},\"newText\":\"{}\"}}]}}}}}}",
                    escape_json(&title),
                    escape_json(uri),
                    lsp_range(src, es as u32, ee as u32),
                    escape_json(&text),
                ));
            }
        }
    }
    format!("[{}]", actions.join(","))
}


fn position_byte_offset(src: &str, line: usize, character: usize) -> usize {
    let mut line_start = 0usize;
    let bytes = src.as_bytes();
    for _ in 0..line {
        match bytes[line_start..].iter().position(|&b| b == b'\n') {
            Some(pos) => line_start += pos + 1,
            None => return src.len(),
        }
    }
    if line_start >= src.len() {
        return src.len();
    }
    let line_end = bytes[line_start..]
        .iter()
        .position(|&b| b == b'\n')
        .map(|pos| line_start + pos)
        .unwrap_or(src.len());
    let mut offset = line_start;
    let mut units = 0usize;
    // Editors count `character` in UTF-16 code units; clamp past the line end.
    let mut end = line_end;
    if end > line_start && bytes[end - 1] == b'\r' {
        end -= 1;
    }
    while offset < end && units < character {
        let ch = src[offset..end].chars().next().unwrap_or('\u{0}');
        let width = ch.len_utf16();
        if units + width > character {
            break;
        }
        units += width;
        offset += ch.len_utf8();
    }
    offset
}

fn num_field(value: &JVal, key: &str) -> Option<usize> {
    match value.get(key) {
        Some(JVal::Num(raw)) => raw.trim().trim_end_matches(".0").parse::<usize>().ok(),
        _ => None,
    }
}

fn apply_content_changes(doc: &str, changes: &JVal) -> Option<String> {
    let JVal::Arr(items) = changes else {
        return None;
    };
    let mut text = doc.to_string();
    let mut saw_change = false;
    for change in items {
        let replacement = change.get("text").and_then(|v| v.as_str())?;
        saw_change = true;
        match change.get("range") {
            Some(range) => {
                let start = range.get("start")?;
                let end = range.get("end")?;
                let (sl, sc) = (num_field(start, "line")?, num_field(start, "character")?);
                let (el, ec) = (num_field(end, "line")?, num_field(end, "character")?);
                let from = position_byte_offset(&text, sl, sc);
                let to = position_byte_offset(&text, el, ec);
                if to < from {
                    return None;
                }
                let mut next = String::with_capacity(text.len() - (to - from) + replacement.len());
                next.push_str(&text[..from]);
                next.push_str(replacement);
                next.push_str(&text[to..]);
                text = next;
            }
            None => {
                text = replacement.to_string();
            }
        }
    }
    saw_change.then_some(text)
}

pub fn run_lsp() -> i32 {
    let mut docs: HashMap<String, String> = HashMap::new();
    let mut nav_cache = NavCache::new();
    let mut shutdown = false;
    let mut pending: HashMap<String, Instant> = HashMap::new();
    let (tx, rx) = std::sync::mpsc::channel::<String>();
    std::thread::spawn(move || {
        let stdin = std::io::stdin();
        let mut reader = stdin.lock();
        while let Some(body) = read_message(&mut reader) {
            if tx.send(body).is_err() {
                break;
            }
        }
    });
    loop {
        let body = match rx.recv_timeout(Duration::from_millis(10)) {
            Ok(body) => body,
            Err(RecvTimeoutError::Timeout) => {
                let now = Instant::now();
                let due: Vec<String> = pending
                    .iter()
                    .filter(|(_, t)| now.duration_since(**t) >= DIAG_DEBOUNCE)
                    .map(|(uri, _)| uri.clone())
                    .collect();
                for uri in due {
                    pending.remove(&uri);
                    if let Some(text) = docs.get(&uri).cloned() {
                        publish(&uri, &text);
                    }
                }
                continue;
            }
            Err(RecvTimeoutError::Disconnected) => {
                let uris: Vec<String> = pending.keys().cloned().collect();
                for uri in uris {
                    if let Some(text) = docs.get(&uri).cloned() {
                        publish(&uri, &text);
                    }
                }
                break;
            }
        };
        let message = match parse_json(&body) {
            Ok(message) => message,
            Err(e) => {
                eprintln!("lsp: dropping malformed frame: {e}");
                continue;
            }
        };
        let method = message.get("method").and_then(|m| m.as_str()).unwrap_or("");
        let id = rpc_id(&message);
        match method {
            "initialize" => {
                if let Some(id) = id {
                    send_response(
                        &id,
                        "{\"capabilities\":{\"textDocumentSync\":2,\"hoverProvider\":true,\"definitionProvider\":true,\"documentFormattingProvider\":true,\"documentSymbolProvider\":true,\"codeActionProvider\":true,\"semanticTokensProvider\":{\"legend\":{\"tokenTypes\":[\"parameter\"],\"tokenModifiers\":[]},\"full\":true},\"completionProvider\":{\"triggerCharacters\":[\".\"]}},\"serverInfo\":{\"name\":\"rasmalai-lsp\",\"version\":\"1.0.0\"}}",
                    );
                }
            }
            "initialized" => {}
            "shutdown" => {
                shutdown = true;
                let uris: Vec<String> = pending.drain().map(|(uri, _)| uri).collect();
                for uri in uris {
                    if let Some(text) = docs.get(&uri).cloned() {
                        publish(&uri, &text);
                    }
                }
                if let Some(id) = id {
                    send_response(&id, "null");
                }
            }
            "exit" => break,
            "textDocument/didOpen" => {
                let params = message.get("params");
                let doc = params.and_then(|p| p.get("textDocument"));
                let uri = doc.and_then(|d| d.get("uri")).and_then(|u| u.as_str());
                let text = doc.and_then(|d| d.get("text")).and_then(|t| t.as_str());
                match (uri, text) {
                    (Some(uri), Some(text)) => {
                        docs.insert(uri.to_string(), text.to_string());
                        nav_cache.touch(uri);
                        pending.remove(uri);
                        publish(uri, text);
                    }
                    _ => eprintln!("lsp: didOpen missing uri or text"),
                }
            }
            "textDocument/didChange" => {
                let params = message.get("params");
                let doc = params.and_then(|p| p.get("textDocument"));
                let uri = doc.and_then(|d| d.get("uri")).and_then(|u| u.as_str());
                let changes = params.and_then(|p| p.get("contentChanges"));
                let applied = match (uri, changes) {
                    (Some(uri), Some(changes)) => docs
                        .get(uri)
                        .and_then(|current| apply_content_changes(current, changes)),
                    _ => None,
                };
                match (uri, applied) {
                    (Some(uri), Some(text)) => {
                        docs.insert(uri.to_string(), text);
                        nav_cache.touch(uri);
                        pending.insert(uri.to_string(), Instant::now());
                    }
                    _ => eprintln!("lsp: didChange missing uri or text"),
                }
            }
            "textDocument/didClose" => {
                let uri = message
                    .get("params")
                    .and_then(|p| p.get("textDocument"))
                    .and_then(|d| d.get("uri"))
                    .and_then(|u| u.as_str());
                match uri {
                    Some(uri) => {
                        docs.remove(uri);
                        nav_cache.close(uri);
                        pending.remove(uri);
                        publish_empty(uri);
                    }
                    None => eprintln!("lsp: didClose missing uri"),
                }
            }
            "textDocument/hover" => {
                if let Some(id) = id {
                    let result = (|| {
                        let (uri, src) = request_doc(&message, &docs)?;
                        if is_config_uri(&uri) {
                            let (line, character) = request_position(&message)?;
                            return config_hover(src, line, character);
                        }
                        hover_target(&message, &docs, &mut nav_cache).map(|(signature, docs_text)| {
                            frontend::doc::render_hover_markdown(&signature, &docs_text)
                        })
                    })();
                    let result = result.map(|value| {
                        format!(
                            "{{\"contents\":{{\"kind\":\"markdown\",\"value\":\"{}\"}}}}",
                            escape_json(&value)
                        )
                    });
                    send_response(&id, result.as_deref().unwrap_or("null"));
                }
            }
            "textDocument/definition" => {
                if let Some(id) = id {
                    let result = definition_target(&message, &docs, &mut nav_cache).map(|(uri, start, end)| {
                        let line_index = diagnostics::LineIndex::new(&docs[&uri]);
                        let (sl, sc) = frontend::lsp_nav::offset_to_position_indexed(&line_index, &docs[&uri], start as usize);
                        let (el, ec) = frontend::lsp_nav::offset_to_position_indexed(&line_index, &docs[&uri], end as usize);
                        format!(
                            "{{\"uri\":\"{}\",\"range\":{{\"start\":{{\"line\":{sl},\"character\":{sc}}},\"end\":{{\"line\":{el},\"character\":{ec}}}}}}}",
                            escape_json(&uri)
                        )
                    });
                    send_response(&id, result.as_deref().unwrap_or("null"));
                }
            }
            "textDocument/formatting" => {
                if let Some(id) = id {
                    send_response(&id, &formatting_edit(&message, &docs));
                }
            }
            "textDocument/documentSymbol" => {
                if let Some(id) = id {
                    let result = (|| {
                        let (uri, src) = request_doc(&message, &docs)?;
                        let module = nav_cache.module(&uri, src)?;
                        Some(frontend::lsp_symbols::symbols_json(&module, src))
                    })();
                    send_response(&id, result.as_deref().unwrap_or("[]"));
                }
            }
            "textDocument/completion" => {
                if let Some(id) = id {
                    let result = (|| {
                        let (uri, src) = request_doc(&message, &docs)?;
                        let (line, character) = request_position(&message)?;
                        if is_config_uri(&uri) {
                            let line_text = src.split('\n').nth(line).unwrap_or("");
                            let _ = character;
                            return config_completions(src, line, line_text, uri_dir(&uri));
                        }
                        let (module, effective) = parse_for_nav(&mut nav_cache, &uri, src, line)?;
                        let line_text = src.split('\n').nth(line).unwrap_or("");
                        Some(frontend::lsp_completion::completions_json(
                            &frontend::lsp_completion::get_completions(&module, &effective, line_text, line, character),
                        ))
                    })();
                    send_response(&id, result.as_deref().unwrap_or("null"));
                }
            }
            "textDocument/codeAction" => {
                if let Some(id) = id {
                    let result = (|| {
                        let (uri, src) = request_doc(&message, &docs)?;
                        let diags = message.get("params")?.get("context")?.get("diagnostics")?;
                        Some(code_actions_json(&uri, src, diags))
                    })();
                    send_response(&id, result.as_deref().unwrap_or("null"));
                }
            }
            "textDocument/semanticTokens/full" => {
                if let Some(id) = id {
                    let result = (|| {
                        let (uri, src) = request_doc(&message, &docs)?;
                        match nav_cache.module(&uri, src) {
                            Some(module) => Some(semantic_tokens_json(src, &module)),
                            None => Some("{\"data\":[]}".to_string()),
                        }
                    })();
                    send_response(&id, result.as_deref().unwrap_or("null"));
                }
            }
            _ => {
                if let Some(id) = id {
                    send_error(&id, -32601, "Method not found");
                }
            }
        }
    }
    i32::from(!shutdown)
}

#[cfg(test)]
mod incremental_tests {
    use super::*;

    fn change(text: &str) -> JVal {
        parse_json(&format!("{{\"text\":\"{}\"}}", escape_json(text))).unwrap()
    }

    fn ranged(sl: usize, sc: usize, el: usize, ec: usize, text: &str) -> JVal {
        parse_json(&format!(
            "{{\"range\":{{\"start\":{{\"line\":{},\"character\":{}}},\"end\":{{\"line\":{},\"character\":{}}}}},\"text\":\"{}\"}}",
            sl, sc, el, ec, escape_json(text)
        ))
        .unwrap()
    }

    #[test]
    fn insert_and_replace_by_range() {
        let doc = "fn Main(): Int {\n    return 0;\n}\n";
        let out = apply_content_changes(doc, &JVal::Arr(vec![ranged(1, 11, 1, 12, "42")])).unwrap();
        assert_eq!(out, "fn Main(): Int {\n    return 42;\n}\n");
        let _ = change("unused");
    }

    #[test]
    fn full_text_change_replaces_document() {
        let out = apply_content_changes("old", &JVal::Arr(vec![change("new text")])).unwrap();
        assert_eq!(out, "new text");
    }

    #[test]
    fn utf16_character_offsets() {
        // U+1F600 is one char in Rust but two UTF-16 code units.
        let doc = "\u{1f600}x\n";
        let out = apply_content_changes(doc, &JVal::Arr(vec![ranged(0, 2, 0, 3, "y")])).unwrap();
        assert_eq!(out, "\u{1f600}y\n");
    }

    #[test]
    fn out_of_range_end_clamps_to_line_end() {
        let doc = "abc\ndef\n";
        let out = apply_content_changes(doc, &JVal::Arr(vec![ranged(0, 1, 0, 99, "Z")])).unwrap();
        assert_eq!(out, "aZ\ndef\n");
    }
}
