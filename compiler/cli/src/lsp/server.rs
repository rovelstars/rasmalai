use crate::lsp::json::{parse_json, JVal};
use diagnostics::{escape_json_into, line_col};
use std::borrow::Cow;
use std::collections::HashMap;
use std::fmt::Write as _;
use std::io::{BufRead, Write};
use std::sync::mpsc::{RecvTimeoutError, TryRecvError};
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
            RpcId::Str(s) => {
                let mut out = String::with_capacity(s.len() + 2);
                out.push('"');
                escape_json_into(&mut out, s);
                out.push('"');
                out
            }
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
    let mut out = String::with_capacity(message.len() + 64);
    out.push_str("{\"jsonrpc\":\"2.0\",\"id\":");
    out.push_str(&id.render());
    let _ = write!(out, ",\"error\":{{\"code\":{code},\"message\":\"");
    escape_json_into(&mut out, message);
    out.push_str("\"}}");
    send(&out);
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
            let mut item = String::with_capacity(issue.message.len() + issue.code.as_str().len() + 160);
            let _ = write!(
                item,
                "{{\"range\":{},\"severity\":{},\"code\":\"{}\",\"source\":\"rasmalai\",\"message\":\"",
                line_range_json(issue.line),
                if issue.error { 1 } else { 2 },
                issue.code.as_str(),
            );
            escape_json_into(&mut item, &issue.message);
            item.push_str("\"}");
            items.push(item);
        }
        if let Some(root) = root
            && let Ok(Some(lock)) = frontend::deplock::ProjectDepLock::load(&root)
            && let Ok(Some(config)) = frontend::project::ProjectConfig::load_from_dir(&root)
            && let Err(diag) = frontend::deplock::verify_lock(&root, &config, &lock)
        {
            let mut item = String::with_capacity(diag.message.len() + diag.code.as_str().len() + 176);
            let _ = write!(
                item,
                "{{\"range\":{},\"severity\":1,\"code\":\"{}\",\"source\":\"rasmalai\",\"message\":\"Project.deplock: ",
                line_range_json(0),
                diag.code.as_str(),
            );
            escape_json_into(&mut item, &diag.message);
            item.push_str("\"}");
            items.push(item);
        }
    } else if let Err(msg) = frontend::deplock::ProjectDepLock::parse(src) {
        let mut item = String::with_capacity(msg.len() + 160);
        let _ = write!(
            item,
            "{{\"range\":{},\"severity\":1,\"code\":\"E108\",\"source\":\"rasmalai\",\"message\":\"",
            line_range_json(0),
        );
        escape_json_into(&mut item, &msg);
        item.push_str("\"}");
        items.push(item);
    }
    let mut out = String::with_capacity(uri.len() + 24);
    out.push_str("{\"uri\":\"");
    escape_json_into(&mut out, uri);
    out.push_str("\",\"diagnostics\":[");
    for (i, item) in items.iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        out.push_str(item);
    }
    out.push_str("]}");
    out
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

fn analyze(uri: &str, src: &str, cache: &mut NavCache) -> String {
    let parsed = cache.parsed(uri, src);
    analyze_snapshot(uri, src, parsed)
}

fn analyze_snapshot(uri: &str, src: &str, parsed: Option<ParsedDoc>) -> String {
    let path = uri.strip_prefix("file://").unwrap_or(uri);
    let (warnings, errors, lints) = match parsed.as_ref() {
        Some(ParsedDoc::Errors(errs)) => {
            let lints = errs
                .first()
                .map(|e| frontend::lint::lint_parse_error(e, None))
                .into_iter()
                .collect();
            (Vec::new(), Cow::Borrowed(errs.as_slice()), lints)
        }
        Some(ParsedDoc::Module(module)) => {
            if frontend::security::collect_runtime_imports(module).is_empty() {
                let ((warnings, errors), lints) =
                    frontend::check::check_and_lint_arc(module.clone(), None);
                (warnings, Cow::Owned(errors), lints)
            } else {
                let ((warnings, errors), lints) = frontend::check::check_and_lint_source_at(
                    src,
                    Some(std::path::Path::new(path)),
                );
                (warnings, Cow::Owned(errors), lints)
            }
        }
        None => {
            let ((warnings, errors), lints) = frontend::check::check_and_lint_source_at(
                src,
                Some(std::path::Path::new(path)),
            );
            (warnings, Cow::Owned(errors), lints)
        }
    };
    let mut items: Vec<String> = Vec::new();
    for diag in errors.iter() {
        let (start, end) = match diag.span {
            Some(span) => (span.start, span.end),
            None => (0, 0),
        };
        let mut item = String::with_capacity(diag.message.len() + diag.code.as_str().len() + 160);
        let _ = write!(
            item,
            "{{\"range\":{},\"severity\":1,\"code\":\"{}\",\"source\":\"rasmalai\",\"message\":\"",
            lsp_range(src, start, end),
            diag.code.as_str(),
        );
        escape_json_into(&mut item, &diag.message);
        item.push_str("\"}");
        items.push(item);
    }
    for diag in &warnings {
        let (start, end) = match diag.span {
            Some(span) => (span.start, span.end),
            None => (0, 0),
        };
        let mut item = String::with_capacity(diag.message.len() + diag.code.as_str().len() + 160);
        let _ = write!(
            item,
            "{{\"range\":{},\"severity\":2,\"code\":\"{}\",\"source\":\"rasmalai\",\"message\":\"",
            lsp_range(src, start, end),
            diag.code.as_str(),
        );
        escape_json_into(&mut item, &diag.message);
        item.push_str("\"}");
        items.push(item);
    }
    for lint in lints {
        let mut item = String::with_capacity(lint.message.len() + lint.code.len() + 160);
        let _ = write!(
            item,
            "{{\"range\":{},\"severity\":2,\"code\":\"{}\",\"source\":\"rasmalai\",\"message\":\"",
            lsp_range(src, lint.span.start, lint.span.end),
            lint.code,
        );
        escape_json_into(&mut item, &lint.message);
        item.push_str("\"}");
        items.push(item);
    }
    let mut out = String::with_capacity(uri.len() + 24);
    out.push_str("{\"uri\":\"");
    escape_json_into(&mut out, uri);
    out.push_str("\",\"diagnostics\":[");
    for (i, item) in items.iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        out.push_str(item);
    }
    out.push_str("]}");
    out
}

fn with_version(params: String, version: Option<u64>) -> String {
    match version {
        Some(v) => format!("{},\"version\":{}}}", params.strip_suffix('}').unwrap_or(&params), v),
        None => params,
    }
}

fn publish_with(uri: &str, src: &str, cache: &mut NavCache) {
    let version = cache.version(uri);
    if is_config_uri(uri) {
        send_notification(
            "textDocument/publishDiagnostics",
            &with_version(analyze_config(uri, src), version),
        );
    } else if uri.ends_with(".rnx") {
        send_notification(
            "textDocument/publishDiagnostics",
            &with_version(analyze(uri, src, cache), version),
        );
    } else {
        publish_empty(uri);
    }
}

struct PendingDiag {
    version: u64,
    since: Instant,
}

fn schedule_diag(
    pending: &mut HashMap<String, PendingDiag>,
    uri: &str,
    version: u64,
    now: Instant,
) {
    if let Some(entry) = pending.get_mut(uri) {
        entry.version = version;
        entry.since = now;
    } else {
        pending.insert(uri.to_string(), PendingDiag { version, since: now });
    }
}

fn take_due_diags(
    pending: &mut HashMap<String, PendingDiag>,
    current_version: &dyn Fn(&str) -> Option<u64>,
    now: Instant,
    debounce: Duration,
) -> Vec<(String, u64)> {
    let mut due: Vec<(String, u64)> = Vec::new();
    for (uri, entry) in pending.extract_if(|uri, entry| {
        current_version(uri) != Some(entry.version) || now.duration_since(entry.since) >= debounce
    }) {
        if current_version(&uri) == Some(entry.version) {
            due.push((uri, entry.version));
        }
    }
    due
}

fn flush_pending(
    pending: &mut HashMap<String, PendingDiag>,
    docs: &HashMap<String, String>,
    cache: &mut NavCache,
) {
    let entries: Vec<(String, u64)> =
        pending.drain().map(|(uri, entry)| (uri, entry.version)).collect();
    for (uri, version) in entries {
        if cache.version(&uri) == Some(version)
            && let Some(text) = docs.get(&uri)
        {
            publish_with(&uri, text, cache);
        }
    }
}

fn publish_empty(uri: &str) {
    let mut params = String::with_capacity(uri.len() + 32);
    params.push_str("{\"uri\":\"");
    escape_json_into(&mut params, uri);
    params.push_str("\",\"diagnostics\":[]}");
    send_notification("textDocument/publishDiagnostics", &params);
}

struct DiagJob {
    uri: String,
    version: u64,
    kind: DiagJobKind,
}

enum DiagJobKind {
    Source {
        src: String,
        parsed: Option<ParsedDoc>,
    },
    Config {
        src: String,
    },
}

fn run_diag_job(job: DiagJob) -> String {
    let DiagJob { uri, kind, .. } = job;
    match kind {
        DiagJobKind::Source { src, parsed } => analyze_snapshot(&uri, &src, parsed),
        DiagJobKind::Config { src } => analyze_config(&uri, &src),
    }
}

fn make_diag_job(uri: &str, version: u64, src: &str, cache: &mut NavCache) -> DiagJob {
    if is_config_uri(uri) {
        DiagJob {
            uri: uri.to_string(),
            version,
            kind: DiagJobKind::Config {
                src: src.to_string(),
            },
        }
    } else {
        DiagJob {
            uri: uri.to_string(),
            version,
            kind: DiagJobKind::Source {
                src: src.to_string(),
                parsed: cache.parsed(uri, src),
            },
        }
    }
}

fn run_and_publish_diag(job: DiagJob, is_current: &dyn Fn(&str) -> Option<u64>) {
    let uri = job.uri.clone();
    let version = job.version;
    let params = run_diag_job(job);
    if is_current(&uri) == Some(version) {
        send_notification(
            "textDocument/publishDiagnostics",
            &with_version(params, Some(version)),
        );
    }
}

fn dispatch_diag(
    worker: &mut DiagWorker,
    job: DiagJob,
    is_current: &dyn Fn(&str) -> Option<u64>,
) {
    if let Err(job) = worker.dispatch(job) {
        run_and_publish_diag(job, is_current);
    }
}

#[derive(Default)]
struct DiagQueue {
    in_flight: Option<(String, u64)>,
    pending: HashMap<String, DiagJob>,
}

impl DiagQueue {
    fn dispatch(&mut self, job: DiagJob) -> Option<DiagJob> {
        if self.in_flight.is_none() {
            self.pending.remove(&job.uri);
            self.in_flight = Some((job.uri.clone(), job.version));
            Some(job)
        } else {
            self.pending.insert(job.uri.clone(), job);
            None
        }
    }

    fn finish(&mut self, uri: &str, version: u64) -> Option<DiagJob> {
        if self.in_flight.as_ref().map(|(u, v)| (u.as_str(), *v)) != Some((uri, version)) {
            return None;
        }
        self.in_flight = None;
        self.take_pending()
    }

    fn take_pending(&mut self) -> Option<DiagJob> {
        let next_uri = self.pending.keys().min()?.clone();
        let job = self.pending.remove(&next_uri)?;
        self.in_flight = Some((job.uri.clone(), job.version));
        Some(job)
    }

    fn cancel(&mut self, uri: &str) {
        self.pending.remove(uri);
    }

    fn clear_pending(&mut self) {
        self.pending.clear();
    }

    fn clear_in_flight(&mut self) {
        self.in_flight = None;
    }
}

type DiagWorkerResult = (String, u64, Result<String, ()>);

struct DiagWorker {
    job_tx: Option<std::sync::mpsc::Sender<DiagJob>>,
    result_rx: Option<std::sync::mpsc::Receiver<DiagWorkerResult>>,
    queue: DiagQueue,
    muted: bool,
}

fn diag_worker_loop(
    rx: std::sync::mpsc::Receiver<DiagJob>,
    tx: std::sync::mpsc::Sender<DiagWorkerResult>,
) {
    while let Ok(job) = rx.recv() {
        let uri = job.uri.clone();
        let version = job.version;
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            run_diag_job(job)
        }));
        match result {
            Ok(params) => {
                if tx.send((uri, version, Ok(params))).is_err() {
                    break;
                }
            }
            Err(_) => {
                eprintln!(
                    "lsp: analysis panicked for {uri} version {version}; dropping diagnostics"
                );
                if tx.send((uri, version, Err(()))).is_err() {
                    break;
                }
            }
        }
    }
}

impl DiagWorker {
    fn new() -> Self {
        DiagWorker {
            job_tx: None,
            result_rx: None,
            queue: DiagQueue::default(),
            muted: false,
        }
    }

    fn ensure_started(&mut self) -> bool {
        if self.job_tx.is_some() {
            return true;
        }
        let (job_tx, job_rx) = std::sync::mpsc::channel();
        let (result_tx, result_rx) = std::sync::mpsc::channel();
        // Analysis recurses like the main-thread passes did; the default
        // 2 MiB worker stack is smaller than the stack they ran on.
        match std::thread::Builder::new()
            .name("rnx-lsp-diag".to_string())
            .stack_size(32 * 1024 * 1024)
            .spawn(move || diag_worker_loop(job_rx, result_tx))
        {
            Ok(_handle) => {
                self.job_tx = Some(job_tx);
                self.result_rx = Some(result_rx);
                true
            }
            Err(_) => {
                self.job_tx = None;
                self.result_rx = None;
                false
            }
        }
    }

    fn try_send(&mut self, mut job: DiagJob) -> Result<(), DiagJob> {
        for _ in 0..2 {
            if !self.ensure_started() {
                return Err(job);
            }
            match self.job_tx.as_ref().unwrap().send(job) {
                Ok(()) => return Ok(()),
                Err(err) => {
                    self.job_tx = None;
                    self.result_rx = None;
                    job = err.0;
                }
            }
        }
        Err(job)
    }

    fn dispatch(&mut self, job: DiagJob) -> Result<(), DiagJob> {
        if self.muted {
            return Err(job);
        }
        match self.queue.dispatch(job) {
            Some(to_send) => match self.try_send(to_send) {
                Ok(()) => Ok(()),
                Err(back) => {
                    self.queue.clear_in_flight();
                    Err(back)
                }
            },
            None => Ok(()),
        }
    }

    fn cancel(&mut self, uri: &str) {
        self.queue.cancel(uri);
    }

    fn mute(&mut self) {
        self.muted = true;
        self.queue.clear_pending();
    }

    fn shutdown(&mut self) {
        self.mute();
        self.job_tx = None;
        self.result_rx = None;
    }

    fn pump(&mut self, fallback: &mut Vec<DiagJob>) {
        if self.muted || self.queue.in_flight.is_some() {
            return;
        }
        if let Some(next) = self.queue.take_pending()
            && let Err(back) = self.try_send(next)
        {
            self.queue.clear_in_flight();
            fallback.push(back);
        }
    }

    fn poll(
        &mut self,
        is_current: &dyn Fn(&str) -> Option<u64>,
    ) -> (Vec<(String, u64, String)>, Vec<DiagJob>) {
        let in_flight_at_drain = self.queue.in_flight.clone();
        let mut received: Vec<DiagWorkerResult> = Vec::new();
        let mut disconnected = false;
        if let Some(rx) = &self.result_rx {
            loop {
                match rx.try_recv() {
                    Ok(result) => received.push(result),
                    Err(TryRecvError::Empty) => break,
                    Err(TryRecvError::Disconnected) => {
                        disconnected = true;
                        break;
                    }
                }
            }
        }
        let mut ready: Vec<(String, u64, String)> = Vec::new();
        let mut fallback: Vec<DiagJob> = Vec::new();
        for (uri, version, result) in received {
            if !self.muted
                && let Ok(params) = result
                && is_current(&uri) == Some(version)
            {
                ready.push((uri.clone(), version, params));
            }
            if let Some(next) = self.queue.finish(&uri, version)
                && let Err(back) = self.try_send(next)
            {
                self.queue.clear_in_flight();
                fallback.push(back);
            }
        }
        if disconnected {
            self.job_tx = None;
            self.result_rx = None;
            if self.queue.in_flight == in_flight_at_drain {
                self.queue.clear_in_flight();
            }
        }
        self.pump(&mut fallback);
        (ready, fallback)
    }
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
    let item = |label: &str, detail: &str| {
        let label: std::sync::Arc<str> = std::sync::Arc::from(label);
        frontend::lsp_completion::CompletionItem {
            insert_text: label.clone(),
            label,
            kind: 12,
            detail: detail.to_string(),
        }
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

fn collect_rnx_files_cached(root: &std::path::Path) -> std::sync::Arc<Vec<String>> {
    static CACHE: std::sync::Mutex<
        Option<(
            std::path::PathBuf,
            Vec<(std::path::PathBuf, std::time::SystemTime)>,
            std::sync::Arc<Vec<String>>,
        )>,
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
    let found = std::sync::Arc::new(found);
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
            let label: std::sync::Arc<str> = std::sync::Arc::from(format!("[{section}]"));
            items.push(frontend::lsp_completion::CompletionItem {
                insert_text: label.clone(),
                label,
                kind: 14,
                detail: "section".to_string(),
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
                label: std::sync::Arc::from(*key),
                kind: 10,
                detail,
                insert_text: std::sync::Arc::from(format!("{key}: ")),
            });
        }
        if items.is_empty() {
            return None;
        }
    }
    Some(frontend::lsp_completion::completions_json(&items))
}

fn request_doc<'m, 'd>(
    message: &'m JVal,
    docs: &'d HashMap<String, String>,
) -> Option<(&'m str, &'d str)> {
    let uri = message
        .get("params")
        .and_then(|p| p.get("textDocument"))
        .and_then(|d| d.get("uri"))
        .and_then(|u| u.as_str())?;
    let src = docs.get(uri)?;
    Some((uri, src.as_str()))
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

#[derive(Clone)]
enum ParsedDoc {
    Module(std::sync::Arc<frontend::ast::Module>),
    Errors(std::sync::Arc<Vec<diagnostics::Diagnostic>>),
}

pub struct NavCache {
    versions: HashMap<String, u64>,
    modules: HashMap<String, (u64, ParsedDoc)>,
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
        if let Some(version) = self.versions.get_mut(uri) {
            *version += 1;
        } else {
            self.versions.insert(uri.to_string(), 1);
        }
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

    fn version(&self, uri: &str) -> Option<u64> {
        self.versions.get(uri).copied()
    }

    fn parsed(&mut self, uri: &str, src: &str) -> Option<ParsedDoc> {
        let version = *self.versions.get(uri)?;
        if let Some((v, parsed)) = self.modules.get(uri) {
            if *v == version {
                return Some(parsed.clone());
            }
        }
        let parsed = match frontend::parser::Parser::parse_module_all(src) {
            Ok(module) => ParsedDoc::Module(std::sync::Arc::new(module)),
            Err(errs) => ParsedDoc::Errors(std::sync::Arc::new(errs)),
        };
        self.modules.insert(uri.to_string(), (version, parsed.clone()));
        Some(parsed)
    }

    fn module(&mut self, uri: &str, src: &str) -> Option<std::sync::Arc<frontend::ast::Module>> {
        match self.parsed(uri, src)? {
            ParsedDoc::Module(module) => Some(module),
            ParsedDoc::Errors(_) => None,
        }
    }
}

fn lookup_symbol(
    message: &JVal,
    docs: &HashMap<String, String>,
    cache: &mut NavCache,
) -> Option<frontend::lsp_nav::SymbolTarget> {
    let (uri, src) = request_doc(message, docs)?;
    let offset = request_offset(message, src)?;
    let index = cache.nav_index(uri, src)?;
    index.find_symbol_at(offset)
}

fn hover_target(
    message: &JVal,
    docs: &HashMap<String, String>,
    cache: &mut NavCache,
) -> Option<frontend::lsp_nav::SymbolTarget> {
    lookup_symbol(message, docs, cache)
}

fn definition_target(
    message: &JVal,
    docs: &HashMap<String, String>,
    cache: &mut NavCache,
) -> Option<(u32, u32)> {
    let target = lookup_symbol(message, docs, cache)?;
    Some((target.span.start, target.span.end))
}

fn parse_for_nav<'a>(
    cache: &mut NavCache,
    uri: &str,
    src: &'a str,
    line: usize,
) -> Option<(std::sync::Arc<frontend::ast::Module>, Cow<'a, str>)> {
    if let Some(module) = cache.module(uri, src) {
        return Some((module, Cow::Borrowed(src)));
    }
    let mut lines: Vec<&str> = src.split('\n').collect();
    if line >= lines.len() {
        return None;
    }
    lines[line] = "";
    let blanked = lines.join("\n");
    frontend::parser::Parser::parse_module(&blanked)
        .ok()
        .map(|module| (std::sync::Arc::new(module), Cow::Owned(blanked)))
}

fn formatting_edit(message: &JVal, docs: &HashMap<String, String>) -> String {
    let (uri, src) = match request_doc(message, docs) {
        Some(doc) => doc,
        None => return "null".to_string(),
    };
    let formatted = if is_manifest_uri(uri) {
        match frontend::project::format_manifest_text(src) {
            Ok(formatted) => formatted,
            Err(_) => return "null".to_string(),
        }
    } else if is_config_uri(uri) {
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
    let mut out = String::with_capacity(formatted.len() + 128);
    let _ = write!(
        out,
        "[{{\"range\":{{\"start\":{{\"line\":0,\"character\":0}},\"end\":{{\"line\":{last_line},\"character\":{last_col}}}}},\"newText\":\""
    );
    escape_json_into(&mut out, &formatted);
    out.push_str("\"}]");
    out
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
                let mut action = String::with_capacity(title.len() + uri.len() + text.len() + 128);
                action.push_str("{\"title\":\"");
                escape_json_into(&mut action, &title);
                action.push_str("\",\"kind\":\"quickfix\",\"edit\":{\"changes\":{\"");
                escape_json_into(&mut action, uri);
                action.push_str("\":[{");
                let _ = write!(action, "\"range\":{}", lsp_range(src, es as u32, ee as u32));
                action.push_str(",\"newText\":\"");
                escape_json_into(&mut action, &text);
                action.push_str("\"}]}}}");
                actions.push(action);
            }
        }
    }
    let mut out = String::from("[");
    for (i, action) in actions.iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        out.push_str(action);
    }
    out.push(']');
    out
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
    let mut text = match items.first().and_then(|c| c.get("range")) {
        Some(_) => doc.to_string(),
        None => String::new(),
    };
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
                text.replace_range(from..to, replacement);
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
    let mut pending: HashMap<String, PendingDiag> = HashMap::new();
    let mut diag_worker = DiagWorker::new();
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
        let (ready, fallback) = diag_worker.poll(&|uri: &str| nav_cache.version(uri));
        for job in fallback {
            run_and_publish_diag(job, &|uri: &str| nav_cache.version(uri));
        }
        for (_uri, version, params) in ready {
            send_notification(
                "textDocument/publishDiagnostics",
                &with_version(params, Some(version)),
            );
        }
        let body = match rx.recv_timeout(Duration::from_millis(10)) {
            Ok(body) => body,
            Err(RecvTimeoutError::Timeout) => {
                let now = Instant::now();
                let due = take_due_diags(
                    &mut pending,
                    &|uri: &str| nav_cache.version(uri),
                    now,
                    DIAG_DEBOUNCE,
                );
                for (uri, version) in due {
                    if let Some(text) = docs.get(&uri) {
                        if is_config_uri(&uri) || uri.ends_with(".rnx") {
                            let job = make_diag_job(&uri, version, text, &mut nav_cache);
                            dispatch_diag(&mut diag_worker, job, &|u: &str| {
                                nav_cache.version(u)
                            });
                        } else {
                            publish_empty(&uri);
                        }
                    }
                }
                continue;
            }
            Err(RecvTimeoutError::Disconnected) => {
                flush_pending(&mut pending, &docs, &mut nav_cache);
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
                flush_pending(&mut pending, &docs, &mut nav_cache);
                diag_worker.mute();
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
                        diag_worker.cancel(uri);
                        let version = nav_cache.version(uri).unwrap_or(0);
                        if is_config_uri(uri) || uri.ends_with(".rnx") {
                            let job = make_diag_job(uri, version, text, &mut nav_cache);
                            dispatch_diag(&mut diag_worker, job, &|u: &str| {
                                nav_cache.version(u)
                            });
                        } else {
                            publish_empty(uri);
                        }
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
                        diag_worker.cancel(uri);
                        let version = nav_cache.version(uri).unwrap_or(0);
                        schedule_diag(&mut pending, uri, version, Instant::now());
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
                        diag_worker.cancel(uri);
                        publish_empty(uri);
                    }
                    None => eprintln!("lsp: didClose missing uri"),
                }
            }
            "textDocument/hover" => {
                if let Some(id) = id {
                    let result = (|| {
                        let (uri, src) = request_doc(&message, &docs)?;
                        if is_config_uri(uri) {
                            let (line, character) = request_position(&message)?;
                            return config_hover(src, line, character);
                        }
                        hover_target(&message, &docs, &mut nav_cache).map(|target| {
                            frontend::doc::render_hover_markdown(&target.signature, &target.docs)
                        })
                    })();
                    let result = result.map(|value| {
                        let mut out = String::with_capacity(value.len() + 48);
                        out.push_str("{\"contents\":{\"kind\":\"markdown\",\"value\":\"");
                        escape_json_into(&mut out, &value);
                        out.push_str("\"}}");
                        out
                    });
                    send_response(&id, result.as_deref().unwrap_or("null"));
                }
            }
            "textDocument/definition" => {
                if let Some(id) = id {
                    let result = (|| {
                        let (uri, src) = request_doc(&message, &docs)?;
                        let (start, end) = definition_target(&message, &docs, &mut nav_cache)?;
                        let line_index = diagnostics::LineIndex::new(src);
                        let (sl, sc) =
                            frontend::lsp_nav::offset_to_position_indexed(&line_index, src, start as usize);
                        let (el, ec) =
                            frontend::lsp_nav::offset_to_position_indexed(&line_index, src, end as usize);
                        let mut out = String::with_capacity(uri.len() + 96);
                        out.push_str("{\"uri\":\"");
                        escape_json_into(&mut out, uri);
                        let _ = write!(
                            out,
                            "\",\"range\":{{\"start\":{{\"line\":{sl},\"character\":{sc}}},\"end\":{{\"line\":{el},\"character\":{ec}"
                        );
                        out.push_str("}}}");
                        Some(out)
                    })();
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
                        let module = nav_cache.module(uri, src)?;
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
                        if is_config_uri(uri) {
                            let line_text = src.split('\n').nth(line).unwrap_or("");
                            let _ = character;
                            return config_completions(src, line, line_text, uri_dir(uri));
                        }
                        let (module, effective) = parse_for_nav(&mut nav_cache, uri, src, line)?;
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
                        Some(code_actions_json(uri, src, diags))
                    })();
                    send_response(&id, result.as_deref().unwrap_or("null"));
                }
            }
            "textDocument/semanticTokens/full" => {
                if let Some(id) = id {
                    let result = (|| {
                        let (uri, src) = request_doc(&message, &docs)?;
                        match nav_cache.module(uri, src) {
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
    diag_worker.shutdown();
    i32::from(!shutdown)
}

#[cfg(test)]
mod incremental_tests {
    use super::*;

    fn change(text: &str) -> JVal {
        let mut s = String::with_capacity(text.len() + 12);
        s.push_str("{\"text\":\"");
        escape_json_into(&mut s, text);
        s.push_str("\"}");
        parse_json(&s).unwrap()
    }

    fn ranged(sl: usize, sc: usize, el: usize, ec: usize, text: &str) -> JVal {
        let mut s = String::with_capacity(text.len() + 96);
        let _ = write!(
            s,
            "{{\"range\":{{\"start\":{{\"line\":{sl},\"character\":{sc}}},\"end\":{{\"line\":{el},\"character\":{ec}}}}},\"text\":\""
        );
        escape_json_into(&mut s, text);
        s.push_str("\"}");
        parse_json(&s).unwrap()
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

#[cfg(test)]
mod debounce_tests {
    use super::*;

    fn at(base: Instant, ms: u64) -> Instant {
        base + Duration::from_millis(ms)
    }

    #[test]
    fn burst_collapses_to_latest_version() {
        let base = Instant::now();
        let mut pending: HashMap<String, PendingDiag> = HashMap::new();
        let mut versions: HashMap<String, u64> = HashMap::new();
        for (version, ms) in [(1u64, 0u64), (2, 50), (3, 100)] {
            versions.insert("file:///a.rnx".to_string(), version);
            schedule_diag(&mut pending, "file:///a.rnx", version, at(base, ms));
        }
        let current = |uri: &str| versions.get(uri).copied();
        assert!(take_due_diags(&mut pending, &current, at(base, 249), DIAG_DEBOUNCE).is_empty());
        assert_eq!(
            take_due_diags(&mut pending, &current, at(base, 250), DIAG_DEBOUNCE),
            vec![("file:///a.rnx".to_string(), 3)]
        );
        assert!(take_due_diags(&mut pending, &current, at(base, 400), DIAG_DEBOUNCE).is_empty());
    }

    #[test]
    fn stale_version_never_publishes() {
        let base = Instant::now();
        let mut pending: HashMap<String, PendingDiag> = HashMap::new();
        schedule_diag(&mut pending, "file:///a.rnx", 1, base);
        let versions: HashMap<String, u64> = HashMap::from([("file:///a.rnx".to_string(), 2)]);
        let current = |uri: &str| versions.get(uri).copied();
        assert!(take_due_diags(&mut pending, &current, at(base, 1000), DIAG_DEBOUNCE).is_empty());
        assert!(pending.is_empty());
    }

    #[test]
    fn analyze_reports_semantic_error_and_lint_from_cached_parse() {
        let src = "fn Main(): Int {\n    let unused = 42;\n    await foo();\n    return 0;\n}\n";
        let mut cache = NavCache::new();
        cache.touch("file:///both.rnx");
        let out = analyze("file:///both.rnx", src, &mut cache);
        assert!(out.contains("\"code\":\"E109\""), "{out}");
        assert!(out.contains("\"code\":\"L001\""), "{out}");
        let again = analyze("file:///both.rnx", src, &mut cache);
        assert_eq!(again, out);
    }
}

#[cfg(test)]
mod diag_worker_tests {
    use super::*;

    fn job(uri: &str, version: u64) -> DiagJob {
        DiagJob {
            uri: uri.to_string(),
            version,
            kind: DiagJobKind::Source {
                src: "fn Main(): Int {\n    return 0;\n}\n".to_string(),
                parsed: None,
            },
        }
    }

    fn wait_idle(worker: &mut DiagWorker, is_current: &dyn Fn(&str) -> Option<u64>) -> Vec<String> {
        let mut params = Vec::new();
        for _ in 0..5000 {
            let (ready, fallback) = worker.poll(is_current);
            assert!(fallback.is_empty(), "unexpected fallback jobs");
            params.extend(ready.into_iter().map(|(_, _, p)| p));
            if worker.queue.in_flight.is_none() && worker.queue.pending.is_empty() {
                return params;
            }
            std::thread::sleep(Duration::from_millis(1));
        }
        panic!("diag worker did not go idle");
    }

    #[test]
    fn newer_dispatch_supersedes_pending_while_busy() {
        let mut queue = DiagQueue::default();
        let first = queue.dispatch(job("file:///a.rnx", 1)).expect("first runs");
        assert_eq!(first.version, 1);
        assert!(queue.dispatch(job("file:///a.rnx", 2)).is_none());
        assert!(queue.dispatch(job("file:///a.rnx", 3)).is_none());
        assert_eq!(queue.pending.len(), 1);
        let next = queue.finish("file:///a.rnx", 1).expect("latest pending runs");
        assert_eq!(next.version, 3);
        assert!(queue.pending.is_empty());
        assert!(queue.finish("file:///a.rnx", 1).is_none());
    }

    #[test]
    fn worker_result_publishes_for_current_version() {
        let mut worker = DiagWorker::new();
        worker.dispatch(job("file:///a.rnx", 1)).ok().expect("dispatched");
        let params = wait_idle(&mut worker, &|uri: &str| {
            if uri == "file:///a.rnx" { Some(1) } else { None }
        });
        assert_eq!(params.len(), 1);
        assert!(params[0].contains("\"uri\":\"file:///a.rnx\""), "{}", params[0]);
        worker.shutdown();
    }

    #[test]
    fn stale_worker_result_never_publishes() {
        let mut worker = DiagWorker::new();
        worker.dispatch(job("file:///a.rnx", 1)).ok().expect("dispatched");
        let params = wait_idle(&mut worker, &|uri: &str| {
            if uri == "file:///a.rnx" { Some(2) } else { None }
        });
        assert!(params.is_empty(), "{params:?}");
        worker.shutdown();
    }
}
