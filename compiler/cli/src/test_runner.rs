use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

pub const WORKER_ENV: &str = "RNX_TEST_WORKER";

pub const CHILD_WORKER_ENV: &str = "RNX_WORKER";

pub const CHILD_WORKER_CONFIG_ENV: &str = "RNX_WORKER_CONFIG";

pub const FILE_ENV: &str = "RNX_TEST_FILE";

pub const ORDER_ENV: &str = "RNX_TEST_ORDER";

pub const EVENT_PREFIX: &str = "__RNX_TEST_EVENT__";

pub fn is_worker() -> bool {
    std::env::var_os(WORKER_ENV).is_some()
}

pub fn worker_requested() -> bool {
    std::env::var(CHILD_WORKER_ENV).is_ok_and(|value| !value.is_empty() && value != "0")
}

pub fn worker_config_fingerprint(
    cfg: &frontend::project::ProjectConfig,
    opt_level: u8,
    jobs: Option<usize>,
    memory_cap: Option<u64>,
) -> Option<String> {
    use frontend::config::resolve::CliOverrides;
    use frontend::project::BacktraceMode;
    use frontend::rustdep::bridge::LtoMode;

    let mut overrides = CliOverrides::default();
    if let Ok(value) = std::env::var("RNX_RUST_LTO")
        && (value == "0" || value.eq_ignore_ascii_case("off"))
    {
        overrides.lto_disable = Some(true);
    }
    match std::env::var("RNX_RUST_LTO_MODE").as_deref() {
        Ok("thin") => overrides.lto_mode = Some(LtoMode::Thin),
        Ok("fat") => overrides.lto_mode = Some(LtoMode::Fat),
        _ => {}
    }
    overrides.opt_level = Some(opt_level);
    if jobs.is_some() {
        overrides.jobs = jobs;
    }
    if memory_cap.is_some() {
        overrides.memory_cap = memory_cap;
    }
    if let Ok(value) = std::env::var("RNX_PREFER_NATIVE") {
        match value.as_str() {
            "system" => overrides.native_prefer = Some(frontend::native::NativePrefer::System),
            "bundled" => overrides.native_prefer = Some(frontend::native::NativePrefer::Bundled),
            _ => {}
        }
    }
    if let Ok(value) = std::env::var("RNX_BACKTRACE")
        && !value.is_empty()
        && let Some(mode) = BacktraceMode::from_str(&value)
    {
        overrides.backtrace = Some(mode);
    }
    cfg.resolve("test", &overrides)
        .ok()
        .map(|resolved| resolved.fingerprint())
}

fn apply_worker_env(command: &mut Command, req: &RunRequest, file: &str, order: &[String]) {
    command.env(WORKER_ENV, "1");
    command.env(CHILD_WORKER_ENV, "1");
    command.env_remove(CHILD_WORKER_CONFIG_ENV);
    if let Some(fingerprint) = &req.config_fingerprint {
        command.env(CHILD_WORKER_CONFIG_ENV, fingerprint);
    }
    command.env(FILE_ENV, file);
    command.env(ORDER_ENV, order.join(","));
    if req.update_snapshots {
        command.env("RNX_TEST_UPDATE_SNAPSHOTS", "1");
    } else {
        command.env_remove("RNX_TEST_UPDATE_SNAPSHOTS");
    }
}

pub fn worker_file() -> Option<String> {
    std::env::var(FILE_ENV).ok().filter(|v| !v.is_empty())
}

pub fn worker_order() -> Option<Vec<String>> {
    let raw = std::env::var(ORDER_ENV).ok()?;
    if raw.is_empty() {
        return None;
    }
    Some(raw.split(',').filter(|s| !s.is_empty()).map(str::to_string).collect())
}

pub struct RunRequest {
    pub pkg_root: PathBuf,
    pub package: String,
    pub filter: Option<String>,
    pub opt_level: String,
    pub backend: String,
    pub exact: bool,
    pub jobs: Option<usize>,
    pub memory_cap: Option<u64>,
    pub timeout_ms: Option<u64>,
    pub config_fingerprint: Option<String>,
    pub update_snapshots: bool,
}

#[derive(Clone, Debug)]
pub struct InlineSnapshot {
    pub file: String,
    pub key: String,
    pub value: String,
}

fn child_args(req: &RunRequest) -> Vec<String> {
    let mut args = vec!["test".to_string()];
    args.push("-O".to_string());
    args.push(req.opt_level.clone());
    args.push("--backend".to_string());
    args.push(req.backend.clone());
    if req.exact {
        args.push("--exact".to_string());
    }
    if let Some(jobs) = req.jobs {
        args.push("--jobs".to_string());
        args.push(jobs.to_string());
    }
    if let Some(cap) = req.memory_cap {
        args.push("--memory-cap".to_string());
        args.push(cap.to_string());
    }
    args
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Status {
    Pass,
    Fail,
    Skip,
}

impl Status {
    pub fn as_str(&self) -> &'static str {
        match self {
            Status::Pass => "pass",
            Status::Fail => "fail",
            Status::Skip => "skip",
        }
    }

    fn from_str(text: &str) -> Status {
        match text {
            "pass" => Status::Pass,
            "skip" => Status::Skip,
            _ => Status::Fail,
        }
    }
}

#[derive(Clone, Debug)]
pub struct TestResult {
    pub package: String,
    pub file: String,
    pub name: String,
    pub status: Status,
    pub ms: f64,
    pub message: String,
    pub stdout: String,
    pub attempts: u32,
    pub flaky: bool,
}

impl TestResult {
    fn new(package: &str, file: &str, name: &str, status: Status, ms: f64) -> TestResult {
        TestResult {
            package: package.to_string(),
            file: file.to_string(),
            name: name.to_string(),
            status,
            ms,
            message: String::new(),
            stdout: String::new(),
            attempts: 1,
            flaky: false,
        }
    }
}

pub fn summarize(results: &[TestResult]) -> (usize, usize, usize) {
    let mut passed = 0;
    let mut failed = 0;
    let mut skipped = 0;
    for r in results {
        match r.status {
            Status::Pass => passed += 1,
            Status::Fail => failed += 1,
            Status::Skip => skipped += 1,
        }
    }
    (passed, failed, skipped)
}

pub struct FileOutcome {
    pub results: Vec<TestResult>,
    pub orphan_stdout: Vec<String>,
    pub snapshots_written: usize,
    pub inline_snapshots: Vec<InlineSnapshot>,
}

struct Event {
    kind: String,
    file: String,
    name: String,
    ns: i64,
    message: String,
}

fn parse_event(line: &str) -> Option<Event> {
    let plain = crate::term::strip_ansi(line);
    let json = plain.strip_prefix(EVENT_PREFIX)?;
    let value: serde_json::Value = serde_json::from_str(json).ok()?;
    let get = |key: &str| value.get(key).and_then(|v| v.as_str()).unwrap_or("").to_string();
    Some(Event {
        kind: get("kind"),
        file: get("file"),
        name: get("name"),
        ns: value.get("ns").and_then(|v| v.as_i64()).unwrap_or(0),
        message: get("message"),
    })
}

pub fn run_file_worker(req: &RunRequest, file: &str, order: &[String]) -> FileOutcome {
    use std::io::{BufRead, BufReader};
    use std::sync::mpsc;
    use std::time::{Duration, Instant};

    let exe = std::env::current_exe().unwrap_or_else(|_| Path::new("rnx").to_path_buf());
    let mut spawn = Command::new(&exe);
    apply_worker_env(&mut spawn, req, file, order);
    let mut child = match spawn
        .args(child_args(req))
        .current_dir(&req.pkg_root)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit())
        .spawn()
    {
        Ok(child) => child,
        Err(e) => {
            let mut synthetic = TestResult::new(&req.package, file, file, Status::Fail, 0.0);
            synthetic.message = format!("cannot spawn test worker: {e}");
            return FileOutcome {
                results: vec![synthetic],
                orphan_stdout: Vec::new(),
                snapshots_written: 0,
                inline_snapshots: Vec::new(),
            };
        }
    };
    let stdout = child.stdout.take();
    let (tx, rx) = mpsc::channel::<String>();
    if let Some(pipe) = stdout {
        std::thread::spawn(move || {
            let mut reader = BufReader::new(pipe);
            let mut buf = String::new();
            loop {
                buf.clear();
                match reader.read_line(&mut buf) {
                    Ok(0) | Err(_) => break,
                    Ok(_) => {
                        let line = buf.trim_end_matches(['\n', '\r']).to_string();
                        if tx.send(line).is_err() {
                            break;
                        }
                    }
                }
            }
        });
    }
    let timeout = req.timeout_ms.filter(|ms| *ms > 0).map(Duration::from_millis);
    let deadline = timeout.map(|d| Instant::now() + d);
    let started = Instant::now();
    let mut timed_out = false;
    let mut saw_done = false;
    let mut current: Option<(String, String)> = None;
    let mut capture: Vec<String> = Vec::new();
    let mut results: Vec<TestResult> = Vec::new();
    let mut orphan_stdout: Vec<String> = Vec::new();
    let mut snapshots_written = 0usize;
    let mut inline_snapshots: Vec<InlineSnapshot> = Vec::new();
    loop {
        let received = match deadline {
            Some(limit) => {
                let now = Instant::now();
                if now >= limit {
                    timed_out = true;
                    let _ = child.kill();
                    break;
                }
                match rx.recv_timeout(Duration::from_millis(25)) {
                    Ok(line) => Some(line),
                    Err(mpsc::RecvTimeoutError::Timeout) => continue,
                    Err(mpsc::RecvTimeoutError::Disconnected) => None,
                }
            }
            None => match rx.recv() {
                Ok(line) => Some(line),
                Err(_) => None,
            },
        };
        let Some(line) = received else { break };
        if let Some(event) = parse_event(&line) {
            match event.kind.as_str() {
                "test_start" => {
                    current = Some((event.file.clone(), event.name.clone()));
                    capture.clear();
                }
                "test_pass" | "test_fail" | "test_skip" => {
                    let name = if event.name.is_empty() {
                        current.as_ref().map(|(_, n)| n.clone()).unwrap_or_default()
                    } else {
                        event.name.clone()
                    };
                    let file_name = if event.file.is_empty() {
                        current.as_ref().map(|(f, _)| f.clone()).unwrap_or_else(|| file.to_string())
                    } else {
                        event.file.clone()
                    };
                    let stdout_text = capture.join("\n");
                    let status = match event.kind.as_str() {
                        "test_pass" => Status::Pass,
                        "test_skip" => Status::Skip,
                        _ => Status::Fail,
                    };
                    let mut result = TestResult::new(
                        &req.package,
                        &file_name,
                        &name,
                        status,
                        event.ns as f64 / 1_000_000.0,
                    );
                    result.stdout = stdout_text.clone();
                    if status == Status::Fail {
                        result.message = if !event.message.is_empty() {
                            event.message.clone()
                        } else {
                            stdout_text.trim().to_string()
                        };
                    }
                    if status == Status::Skip {
                        result.message = event.message.clone();
                    }
                    results.push(result);
                    current = None;
                    capture.clear();
                }
                "snapshot_written" => {
                    snapshots_written += 1;
                }
                "inline_snapshot" => {
                    inline_snapshots.push(InlineSnapshot {
                        file: event.file.clone(),
                        key: event.name.clone(),
                        value: event.message.clone(),
                    });
                }
                "file_done" | "summary" => {
                    saw_done = true;
                }
                _ => {}
            }
        } else if current.is_some() {
            capture.push(line);
        } else {
            orphan_stdout.push(line);
        }
    }
    let exit_code = match child.wait() {
        Ok(status) => status.code().unwrap_or(1),
        Err(_) => 1,
    };
    if timed_out || !saw_done {
        let elapsed = started.elapsed().as_secs_f64() * 1000.0;
        let mut synthetic = TestResult::new(&req.package, file, file, Status::Fail, elapsed);
        synthetic.message = if timed_out {
            format!("test file timed out after {} ms", req.timeout_ms.unwrap_or(0))
        } else {
            format!("worker exited with code {exit_code} before completing {file}")
        };
        let mut note = capture.join("\n");
        if !orphan_stdout.is_empty() {
            if !note.is_empty() {
                note.push('\n');
            }
            note.push_str(&orphan_stdout.join("\n"));
        }
        synthetic.stdout = note;
        if let Some(existing) = results.iter_mut().find(|r| r.status == Status::Fail) {
            existing.message = synthetic.message.clone();
            if existing.stdout.trim().is_empty() {
                existing.stdout = synthetic.stdout.clone();
            }
            existing.ms = synthetic.ms;
        } else {
            results.push(synthetic);
        }
    }
    FileOutcome { results, orphan_stdout, snapshots_written, inline_snapshots }
}

pub fn merge_attempt(base: &mut Vec<TestResult>, attempt: Vec<TestResult>) {
    for next in attempt {
        match base.iter_mut().find(|r| r.file == next.file && r.name == next.name) {
            Some(existing) => {
                existing.attempts += 1;
                existing.ms = next.ms;
                existing.stdout = next.stdout.clone();
                if next.status == Status::Pass {
                    if existing.status == Status::Fail {
                        existing.flaky = true;
                    }
                    existing.status = Status::Pass;
                    existing.message.clear();
                } else if existing.status != Status::Pass {
                    existing.status = next.status;
                    existing.message = next.message.clone();
                }
            }
            None => base.push(next),
        }
    }
}

pub fn json_escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out
}

fn xml_escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            c if (c as u32) < 0x20 && c != '\n' && c != '\t' => {}
            c => out.push(c),
        }
    }
    out
}

pub const SLOW_MS: f64 = 300.0;

fn format_ms(ms: f64) -> String {
    format!("{ms:.2} ms")
}

fn summary_line(passed: usize, failed: usize, skipped: usize, ms: f64) -> String {
    let skip = if skipped > 0 { format!(", {skipped} skipped") } else { String::new() };
    format!("tests: {passed} passed, {failed} failed{skip} in {:.2} ms", ms)
}

fn package_groups(results: &[TestResult]) -> Vec<(String, Vec<TestResult>)> {
    let mut groups: Vec<(String, Vec<TestResult>)> = Vec::new();
    for result in results {
        match groups.last_mut() {
            Some((pkg, items)) if *pkg == result.package => items.push(result.clone()),
            _ => groups.push((result.package.clone(), vec![result.clone()])),
        }
    }
    groups
}

pub fn render_spec(results: &[TestResult], show_stdout: bool) -> String {
    if results.is_empty() {
        return format!("{}\n", summary_line(0, 0, 0, 0.0));
    }
    let mut out = String::new();
    for (_pkg, items) in package_groups(results) {
        let width = items.iter().map(|r| r.name.chars().count()).max().unwrap_or(1);
        let mut prev_file: Option<String> = None;
        for result in &items {
            if prev_file.as_deref() != Some(result.file.as_str()) {
                if prev_file.is_some() {
                    out.push('\n');
                }
                out.push_str(&result.file);
                out.push('\n');
                prev_file = Some(result.file.clone());
            }
            let mark = match result.status {
                Status::Pass => "✓",
                Status::Fail => "✗",
                Status::Skip => "-",
            };
            let slow = if result.ms > SLOW_MS { " ↳ slow" } else { "" };
            out.push_str(&format!(
                "  {mark} {:<width$}  {}{slow}\n",
                result.name,
                format_ms(result.ms)
            ));
            if result.status == Status::Fail {
                out.push_str(&format!("┌─ failure in {} > {}\n", result.file, result.name));
                let message = if !result.message.is_empty() {
                    result.message.clone()
                } else {
                    result.stdout.trim().to_string()
                };
                let message_is_stdout = result.message.is_empty() && !result.stdout.trim().is_empty();
                if !message_is_stdout && !message.is_empty() {
                    for line in message.lines() {
                        out.push_str(&format!("│  {line}\n"));
                    }
                }
                let stdout_text = result.stdout.trim_end_matches('\n');
                if !message_is_stdout && !stdout_text.trim().is_empty() {
                    out.push_str("│  captured stdout:\n");
                    for line in stdout_text.lines() {
                        out.push_str(&format!("│    {line}\n"));
                    }
                }
                if message_is_stdout {
                    out.push_str("│  captured stdout:\n");
                    for line in stdout_text.lines() {
                        out.push_str(&format!("│    {line}\n"));
                    }
                }
                out.push_str(&format!("└─ note: rerun with `rnx test {}`\n", result.name));
            } else if show_stdout && !result.stdout.trim().is_empty() {
                out.push_str("│  captured stdout:\n");
                for line in result.stdout.trim_end_matches('\n').lines() {
                    out.push_str(&format!("│    {line}\n"));
                }
            }
        }
        let (passed, failed, skipped) = summarize(&items);
        let total_ms: f64 = items.iter().map(|r| r.ms).sum();
        out.push('\n');
        out.push_str(&summary_line(passed, failed, skipped, total_ms));
        out.push('\n');
    }
    out
}

pub fn render_dot(results: &[TestResult]) -> String {
    let mut out = String::new();
    for result in results {
        out.push(match result.status {
            Status::Pass => '.',
            Status::Fail => 'F',
            Status::Skip => 'S',
        });
    }
    let (passed, failed, skipped) = summarize(results);
    let total_ms: f64 = results.iter().map(|r| r.ms).sum();
    out.push_str(&format!("\n\n{}\n", summary_line(passed, failed, skipped, total_ms)));
    out
}

pub fn render_json(results: &[TestResult]) -> String {
    let mut out = String::new();
    for (pkg, items) in package_groups(results) {
        let (passed, failed, skipped) = summarize(&items);
        let total_ms: f64 = items.iter().map(|r| r.ms).sum();
        out.push_str(&format!(
            "{{\"schema\":1,\"package\":\"{}\",\"summary\":{{\"passed\":{passed},\"failed\":{failed},\"skipped\":{skipped},\"ms\":{total_ms:.2}}}}}\n",
            json_escape(&pkg)
        ));
        for result in &items {
            let mut line = format!(
                "{{\"file\":\"{}\",\"name\":\"{}\",\"status\":\"{}\",\"ms\":{:.2}",
                json_escape(&result.file),
                json_escape(&result.name),
                result.status.as_str(),
                result.ms
            );
            if result.status == Status::Fail {
                line.push_str(&format!(",\"message\":\"{}\"", json_escape(&result.message)));
            }
            if result.status == Status::Skip && !result.message.is_empty() {
                line.push_str(&format!(",\"reason\":\"{}\"", json_escape(&result.message)));
            }
            if result.attempts > 1 {
                line.push_str(&format!(",\"attempts\":{}", result.attempts));
            }
            if result.flaky {
                line.push_str(",\"flaky\":true");
            }
            line.push('}');
            out.push_str(&line);
            out.push('\n');
        }
    }
    if results.is_empty() {
        out.push_str("{\"schema\":1,\"package\":\"\",\"summary\":{\"passed\":0,\"failed\":0,\"skipped\":0,\"ms\":0.00}}\n");
    }
    out
}

pub fn render_tap(results: &[TestResult]) -> String {
    let mut out = String::from("TAP version 13\n");
    for (index, result) in results.iter().enumerate() {
        let n = index + 1;
        match result.status {
            Status::Pass => out.push_str(&format!("ok {n} - {} > {}\n", result.file, result.name)),
            Status::Fail => out.push_str(&format!("not ok {n} - {} > {}\n", result.file, result.name)),
            Status::Skip => {
                out.push_str(&format!("ok {n} - {} > {} # SKIP", result.file, result.name));
                if !result.message.is_empty() {
                    out.push_str(&format!(" {}", result.message.replace('\n', " ")));
                }
                out.push('\n');
            }
        }
    }
    out.push_str(&format!("1..{}\n", results.len()));
    out
}

pub fn render_junit(results: &[TestResult]) -> String {
    let mut out = String::from("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<testsuites>\n");
    for (pkg, items) in package_groups(results) {
        let (_passed, failed, skipped) = summarize(&items);
        let total_s: f64 = items.iter().map(|r| r.ms / 1000.0).sum();
        out.push_str(&format!(
            "  <testsuite name=\"{}\" tests=\"{}\" failures=\"{}\" skipped=\"{}\" time=\"{total_s:.3}\">\n",
            xml_escape(&pkg),
            items.len(),
            failed,
            skipped
        ));
        for result in &items {
            let time_s = result.ms / 1000.0;
            match result.status {
                Status::Pass => {
                    out.push_str(&format!(
                        "    <testcase classname=\"{}\" name=\"{}\" time=\"{time_s:.6}\"/>\n",
                        xml_escape(&result.file),
                        xml_escape(&result.name)
                    ));
                }
                Status::Skip => {
                    out.push_str(&format!(
                        "    <testcase classname=\"{}\" name=\"{}\" time=\"{time_s:.6}\"><skipped/></testcase>\n",
                        xml_escape(&result.file),
                        xml_escape(&result.name)
                    ));
                }
                Status::Fail => {
                    let first = result.message.lines().next().unwrap_or("test failed");
                    let body = if result.stdout.trim().is_empty() || result.stdout.trim() == result.message.trim() {
                        result.message.clone()
                    } else {
                        format!("{}\n{}", result.message, result.stdout)
                    };
                    out.push_str(&format!(
                        "    <testcase classname=\"{}\" name=\"{}\" time=\"{time_s:.6}\"><failure message=\"{}\">{}</failure></testcase>\n",
                        xml_escape(&result.file),
                        xml_escape(&result.name),
                        xml_escape(first),
                        xml_escape(&body)
                    ));
                }
            }
        }
        out.push_str("  </testsuite>\n");
    }
    out.push_str("</testsuites>\n");
    out
}

fn gh_escape_data(text: &str) -> String {
    text.replace('%', "%25").replace('\r', "%0D").replace('\n', "%0A")
}

fn gh_escape_property(text: &str) -> String {
    gh_escape_data(text).replace(':', "%3A").replace(',', "%2C")
}

pub fn render_github_annotations(results: &[TestResult]) -> String {
    let mut out = String::new();
    for result in results.iter().filter(|r| r.status == Status::Fail) {
        let first = result.message.lines().next().unwrap_or("test failed");
        out.push_str(&format!(
            "::error file={},title={}::{}\n",
            gh_escape_property(&result.file),
            gh_escape_property(&result.name),
            gh_escape_data(first)
        ));
    }
    out
}

pub fn render_github_summary(results: &[TestResult]) -> String {
    let (passed, failed, skipped) = summarize(results);
    let total_ms: f64 = results.iter().map(|r| r.ms).sum();
    let mut out = String::from("### rnx test\n\n");
    out.push_str(&format!("`{passed}` passed, `{failed}` failed"));
    if skipped > 0 {
        out.push_str(&format!(", `{skipped}` skipped"));
    }
    out.push_str(&format!(" in {:.2} ms\n\n", total_ms));
    let failures: Vec<&TestResult> = results.iter().filter(|r| r.status == Status::Fail).collect();
    if !failures.is_empty() {
        out.push_str("| File | Test | Message |\n| --- | --- | --- |\n");
        for result in failures {
            let first = result.message.lines().next().unwrap_or("").replace('|', "\\|");
            out.push_str(&format!("| {} | {} | {} |\n", result.file, result.name, first));
        }
        out.push('\n');
    }
    out
}

#[derive(Clone, Debug)]
pub struct ReporterSpec {
    pub name: String,
    pub output_file: Option<PathBuf>,
}

pub const REPORTER_NAMES: &[&str] = &["spec", "dot", "json", "tap", "junit", "github-actions"];

pub fn build_reporters(reporters: &[String], output_files: &[PathBuf]) -> Result<Vec<ReporterSpec>, String> {
    for name in reporters {
        if !REPORTER_NAMES.contains(&name.as_str()) {
            return Err(format!(
                "unknown reporter `{name}`: expected one of {}",
                REPORTER_NAMES.join(", ")
            ));
        }
    }
    if output_files.len() > reporters.len().max(1) {
        return Err("more `--output-file` values than `--reporter` values".to_string());
    }
    let mut specs: Vec<ReporterSpec> = Vec::new();
    if reporters.is_empty() {
        specs.push(ReporterSpec {
            name: "spec".to_string(),
            output_file: output_files.first().cloned(),
        });
    } else {
        for (index, name) in reporters.iter().enumerate() {
            specs.push(ReporterSpec {
                name: name.clone(),
                output_file: output_files.get(index).cloned(),
            });
        }
    }
    if std::env::var_os("GITHUB_ACTIONS").is_some_and(|v| v == "true")
        && !specs.iter().any(|s| s.name == "github-actions")
    {
        specs.push(ReporterSpec { name: "github-actions".to_string(), output_file: None });
    }
    Ok(specs)
}

pub fn render_reporter(spec: &ReporterSpec, results: &[TestResult], show_stdout: bool) -> String {
    match spec.name.as_str() {
        "dot" => render_dot(results),
        "json" => render_json(results),
        "tap" => render_tap(results),
        "junit" => render_junit(results),
        "github-actions" => {
            let mut out = render_github_annotations(results);
            out.push_str(&render_github_summary(results));
            out
        }
        _ => render_spec(results, show_stdout),
    }
}

pub fn append_github_summary(results: &[TestResult]) {
    if let Ok(path) = std::env::var("GITHUB_STEP_SUMMARY")
        && !path.is_empty()
    {
        use std::io::Write;
        if let Ok(mut file) = std::fs::OpenOptions::new().create(true).append(true).open(&path) {
            let _ = write!(file, "{}", render_github_summary(results));
        }
    }
}

pub fn results_store_path() -> PathBuf {
    std::env::current_dir()
        .unwrap_or_else(|_| PathBuf::from("."))
        .join(".rnx-cache")
        .join("test-results.json")
}

pub fn load_stored_results(path: &Path) -> Vec<TestResult> {
    let Ok(text) = std::fs::read_to_string(path) else {
        return Vec::new();
    };
    let Ok(value) = serde_json::from_str::<serde_json::Value>(&text) else {
        return Vec::new();
    };
    let Some(items) = value.get("results").and_then(|v| v.as_array()) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for item in items {
        let get = |key: &str| item.get(key).and_then(|v| v.as_str()).unwrap_or("").to_string();
        out.push(TestResult {
            package: get("package"),
            file: get("file"),
            name: get("name"),
            status: Status::from_str(&get("status")),
            ms: item.get("ms").and_then(|v| v.as_f64()).unwrap_or(0.0),
            message: get("message"),
            stdout: get("stdout"),
            attempts: item.get("attempts").and_then(|v| v.as_u64()).unwrap_or(1) as u32,
            flaky: item.get("flaky").and_then(|v| v.as_bool()).unwrap_or(false),
        });
    }
    out
}

pub fn store_results(path: &Path, results: &[TestResult]) {
    let items: Vec<serde_json::Value> = results
        .iter()
        .map(|r| {
            serde_json::json!({
                "package": r.package,
                "file": r.file,
                "name": r.name,
                "status": r.status.as_str(),
                "ms": r.ms,
                "message": r.message,
                "stdout": r.stdout,
                "attempts": r.attempts,
                "flaky": r.flaky,
            })
        })
        .collect();
    let payload = serde_json::json!({ "schema": 1, "results": items }).to_string();
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let _ = std::fs::write(path, payload);
}

pub struct SimpleRng(pub u64);

impl SimpleRng {
    pub fn new(seed: u64) -> SimpleRng {
        SimpleRng(if seed == 0 { 0x9E37_79B9_7F4A_7C15 } else { seed })
    }

    pub fn next_u64(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x >> 12;
        x ^= x << 25;
        x ^= x >> 27;
        self.0 = x;
        x.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }

    pub fn shuffle<T>(&mut self, items: &mut [T]) {
        if items.len() < 2 {
            return;
        }
        for i in (1..items.len()).rev() {
            let j = (self.next_u64() % (i as u64 + 1)) as usize;
            items.swap(i, j);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn result(name: &str, status: Status, ms: f64) -> TestResult {
        let mut r = TestResult::new("@std/fs", "tests/x.rnx", name, status, ms);
        if status == Status::Fail {
            r.message = "broken".to_string();
        }
        r
    }

    #[test]
    fn spec_flags_slow_tests_over_300ms() {
        let results = vec![
            result("quick", Status::Pass, 1.0),
            result("slowpoke", Status::Pass, 301.0),
        ];
        let text = render_spec(&results, false);
        assert!(text.contains("quick"), "{text}");
        assert!(!text.contains("quick") || !text.lines().any(|l| l.contains("quick") && l.contains("slow")), "{text}");
        let slow_line = text.lines().find(|l| l.contains("slowpoke")).unwrap();
        assert!(slow_line.contains("↳ slow"), "{slow_line}");
    }

    #[test]
    fn json_reporter_shape() {
        let results = vec![result("a", Status::Pass, 1.5), result("b", Status::Fail, 2.25)];
        let text = render_json(&results);
        let mut lines = text.lines();
        let head: serde_json::Value = serde_json::from_str(lines.next().unwrap()).unwrap();
        assert_eq!(head["schema"], 1);
        assert_eq!(head["summary"]["passed"], 1);
        assert_eq!(head["summary"]["failed"], 1);
        let row: serde_json::Value = serde_json::from_str(lines.nth(1).unwrap()).unwrap();
        assert_eq!(row["status"], "fail");
        assert_eq!(row["message"], "broken");
    }

    #[test]
    fn shuffle_is_seed_deterministic() {
        let mut a: Vec<u64> = (0..12).collect();
        let mut b = a.clone();
        SimpleRng::new(42).shuffle(&mut a);
        SimpleRng::new(42).shuffle(&mut b);
        assert_eq!(a, b);
        let mut sorted = a.clone();
        sorted.sort();
        assert_eq!(sorted, (0..12).collect::<Vec<u64>>());
    }

    #[test]
    fn merge_attempt_marks_flaky() {
        let mut base = vec![result("flaky", Status::Fail, 1.0)];
        base[0].attempts = 1;
        merge_attempt(&mut base, vec![result("flaky", Status::Pass, 1.0)]);
        assert_eq!(base[0].status, Status::Pass);
        assert!(base[0].flaky);
        assert_eq!(base[0].attempts, 2);
    }
}

pub fn default_seed() -> u64 {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos() as u64)
        .unwrap_or(0);
    nanos ^ (std::process::id() as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15)
}
