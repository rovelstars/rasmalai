use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

pub const WORKER_ENV: &str = "RNX_TEST_WORKER";

pub const CHILD_WORKER_ENV: &str = "RNX_WORKER";

pub const CHILD_WORKER_CONFIG_ENV: &str = "RNX_WORKER_CONFIG";

pub const FILE_ENV: &str = "RNX_TEST_FILE";

pub const ORDER_ENV: &str = "RNX_TEST_ORDER";

pub const SANDBOX_ENV: &str = "RNX_TEST_SANDBOX";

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

static SANDBOX_COUNTER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

struct SandboxDir {
    path: Option<PathBuf>,
}

impl SandboxDir {
    fn create() -> SandboxDir {
        let base = match std::env::temp_dir() {
            dir if dir.is_absolute() => dir,
            dir => std::env::current_dir()
                .unwrap_or_else(|_| PathBuf::from("."))
                .join(dir),
        };
        for _ in 0..16 {
            let n = SANDBOX_COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            let mut rng = SimpleRng::new(default_seed().wrapping_add(n.wrapping_mul(0x9E37_79B9_7F4A_7C15)));
            let candidate = base.join(format!(
                "rnx-test-sandbox-{}-{}-{:016x}",
                std::process::id(),
                n,
                rng.next_u64()
            ));
            match std::fs::create_dir(&candidate) {
                Ok(()) => return SandboxDir { path: Some(candidate) },
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(_) => return SandboxDir { path: None },
            }
        }
        SandboxDir { path: None }
    }

    fn as_path(&self) -> Option<&Path> {
        self.path.as_deref()
    }
}

impl Drop for SandboxDir {
    fn drop(&mut self) {
        if let Some(path) = &self.path {
            let _ = std::fs::remove_dir_all(path);
        }
    }
}

fn apply_worker_env(
    command: &mut Command,
    req: &RunRequest,
    file: &str,
    order: &[String],
    suppress_setup: bool,
    sandbox: Option<&Path>,
) {
    command.env(WORKER_ENV, "1");
    command.env(CHILD_WORKER_ENV, "1");
    command.env_remove(CHILD_WORKER_CONFIG_ENV);
    if suppress_setup {
        command.env(frontend::harness::SUPPRESS_SETUP_ENV, "1");
    } else {
        command.env_remove(frontend::harness::SUPPRESS_SETUP_ENV);
    }
    if let Some(fingerprint) = &req.config_fingerprint {
        command.env(CHILD_WORKER_CONFIG_ENV, fingerprint);
    }
    command.env(FILE_ENV, file);
    command.env(ORDER_ENV, order.join(","));
    match sandbox {
        Some(dir) => {
            command.env(SANDBOX_ENV, dir);
        }
        None => {
            command.env_remove(SANDBOX_ENV);
        }
    }
    if req.update_snapshots {
        command.env("RNX_TEST_UPDATE_SNAPSHOTS", "1");
    } else {
        command.env_remove("RNX_TEST_UPDATE_SNAPSHOTS");
    }
    if req.coverage {
        command.env("RNX_TEST_COVERAGE", "1");
    } else {
        command.env_remove("RNX_TEST_COVERAGE");
    }
}

pub const COVERAGE_ENV: &str = "RNX_TEST_COVERAGE";

pub fn coverage_enabled() -> bool {
    std::env::var(COVERAGE_ENV).is_ok_and(|value| value == "1")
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
    pub coverage: bool,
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
    pub coverage_index: Vec<(String, String, i64)>,
    pub coverage_hits: Vec<(String, String, i64)>,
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
    run_file_worker_opts(req, file, order, false)
}

// A cargo rebuild mid-run replaces the binary; /proc/self/exe then reports the
// old inode's path with a " (deleted)" suffix and execve fails with ENOENT for
// every later worker. The stripped path resolves to the replacement binary.
fn exe_path_without_deleted_marker(path: PathBuf) -> PathBuf {
    match path.to_string_lossy().strip_suffix(" (deleted)") {
        Some(stripped) => PathBuf::from(stripped),
        None => path,
    }
}

fn run_file_worker_opts(
    req: &RunRequest,
    file: &str,
    order: &[String],
    suppress_setup: bool,
) -> FileOutcome {
    use std::io::{BufRead, BufReader};
    use std::sync::mpsc;
    use std::time::{Duration, Instant};

    let exe = std::env::current_exe()
        .map(exe_path_without_deleted_marker)
        .unwrap_or_else(|_| Path::new("rnx").to_path_buf());
    let sandbox = SandboxDir::create();
    let mut spawn = Command::new(&exe);
    apply_worker_env(&mut spawn, req, file, order, suppress_setup, sandbox.as_path());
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
                coverage_index: Vec::new(),
                coverage_hits: Vec::new(),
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
    let mut coverage_index: Vec<(String, String, i64)> = Vec::new();
    let mut coverage_hits: Vec<(String, String, i64)> = Vec::new();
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
                "coverage_index" => {
                    coverage_index.push((event.file.clone(), event.name.clone(), event.ns));
                }
                "coverage_hit" => {
                    coverage_hits.push((event.file.clone(), event.name.clone(), event.ns));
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
    FileOutcome {
        results,
        orphan_stdout,
        snapshots_written,
        inline_snapshots,
        coverage_index,
        coverage_hits,
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Segment {
    pub names: Vec<String>,
    pub serial: bool,
}

pub fn segment_plan(order: &[String], serial: &std::collections::BTreeMap<String, bool>) -> Vec<Segment> {
    let mut segments: Vec<Segment> = Vec::new();
    for name in order {
        let is_serial = serial.get(name).copied().unwrap_or(false);
        if is_serial {
            match segments.last_mut() {
                Some(seg) if seg.serial => seg.names.push(name.clone()),
                _ => segments.push(Segment {
                    names: vec![name.clone()],
                    serial: true,
                }),
            }
        } else {
            segments.push(Segment {
                names: vec![name.clone()],
                serial: false,
            });
        }
    }
    segments
}

fn concurrent_jobs(req: &RunRequest, group: usize) -> usize {
    let from_env = std::env::var("RNX_JOBS").ok().and_then(|v| v.parse::<usize>().ok()).filter(|n| *n > 0);
    let jobs = req.jobs.or(from_env).unwrap_or_else(|| crate::resolve_jobs(None));
    jobs.max(1).min(group.max(1))
}

fn ensure_named_result(outcome: &mut FileOutcome, req: &RunRequest, file: &str, name: &str) {
    if outcome.results.iter().any(|r| r.name == name) {
        return;
    }
    if let Some(synthetic) = outcome.results.iter_mut().find(|r| r.name == file) {
        synthetic.name = name.to_string();
        return;
    }
    let mut result = TestResult::new(&req.package, file, name, Status::Fail, 0.0);
    result.message = format!("worker produced no result for {name}");
    outcome.results.push(result);
}

fn ensure_group_results(outcome: &mut FileOutcome, req: &RunRequest, file: &str, names: &[String]) {
    if let Some(first_missing) = names
        .iter()
        .find(|name| !outcome.results.iter().any(|r| &r.name == *name))
    {
        ensure_named_result(outcome, req, file, first_missing);
    }
}

fn run_unit(
    req: &RunRequest,
    file: &str,
    segment: &Segment,
    suppress_setup: bool,
) -> FileOutcome {
    let mut outcome = run_file_worker_opts(req, file, &segment.names, suppress_setup);
    ensure_group_results(&mut outcome, req, file, &segment.names);
    outcome
}

fn empty_outcome(req: &RunRequest, file: &str, segment: &Segment) -> FileOutcome {
    let name = segment.names.first().cloned().unwrap_or_default();
    let mut result = TestResult::new(&req.package, file, &name, Status::Fail, 0.0);
    result.message = format!("worker produced no result for {name}");
    FileOutcome {
        results: vec![result],
        orphan_stdout: Vec::new(),
        snapshots_written: 0,
        inline_snapshots: Vec::new(),
        coverage_index: Vec::new(),
        coverage_hits: Vec::new(),
    }
}

pub fn run_file_segments(
    req: &RunRequest,
    file: &str,
    order: &[String],
    serial: &std::collections::BTreeMap<String, bool>,
) -> FileOutcome {
    let segments = segment_plan(order, serial);
    if segments.len() <= 1 {
        return run_file_worker(req, file, order);
    }
    let jobs = concurrent_jobs(req, segments.len());
    let mut outcomes: Vec<Option<FileOutcome>> = (0..segments.len()).map(|_| None).collect();
    for (chunk_idx, chunk) in segments.chunks(jobs).enumerate() {
        let base = chunk_idx * jobs;
        std::thread::scope(|scope| {
            let handles: Vec<_> = chunk
                .iter()
                .enumerate()
                .map(|(off, segment)| {
                    let suppress_setup = base + off != 0;
                    scope.spawn(move || {
                        let outcome = run_unit(req, file, segment, suppress_setup);
                        (off, outcome)
                    })
                })
                .collect();
            for handle in handles {
                if let Ok((off, outcome)) = handle.join() {
                    outcomes[base + off] = Some(outcome);
                }
            }
        });
    }
    let mut merged = FileOutcome {
        results: Vec::new(),
        orphan_stdout: Vec::new(),
        snapshots_written: 0,
        inline_snapshots: Vec::new(),
        coverage_index: Vec::new(),
        coverage_hits: Vec::new(),
    };
    for (idx, outcome) in outcomes.into_iter().enumerate() {
        let outcome = outcome.unwrap_or_else(|| empty_outcome(req, file, &segments[idx]));
        merged.snapshots_written += outcome.snapshots_written;
        merged.inline_snapshots.extend(outcome.inline_snapshots);
        merged.coverage_index.extend(outcome.coverage_index);
        merged.coverage_hits.extend(outcome.coverage_hits);
        merged.orphan_stdout.extend(outcome.orphan_stdout);
        merged.results.extend(outcome.results);
    }
    merged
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

pub fn render_html(results: &[TestResult]) -> String {
    let (passed, failed, skipped) = summarize(results);
    let mut out = String::from(
        "<!DOCTYPE html>\n<html><head><meta charset=\"utf-8\"><title>rnx test report</title></head><body>\n",
    );
    out.push_str(&format!(
        "<h1>rnx test</h1><p>{passed} passed, {failed} failed, {skipped} skipped</p>\n<table>\n<tr><th>File</th><th>Test</th><th>Status</th><th>ms</th><th>Message</th></tr>\n"
    ));
    for result in results {
        out.push_str(&format!(
            "<tr><td>{}</td><td>{}</td><td>{}</td><td>{:.2}</td><td>{}</td></tr>\n",
            xml_escape(&result.file),
            xml_escape(&result.name),
            result.status.as_str(),
            result.ms,
            xml_escape(result.message.lines().next().unwrap_or(""))
        ));
    }
    out.push_str("</table>\n</body></html>\n");
    out
}

pub const REPORTER_NAMES: &[&str] = &["spec", "dot", "json", "tap", "junit", "github-actions", "html"];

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
        "html" => render_html(results),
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
    fn segment_plan_groups_consecutive_serial_tests() {
        let mut flags = std::collections::BTreeMap::new();
        flags.insert("b".to_string(), true);
        flags.insert("c".to_string(), true);
        flags.insert("e".to_string(), true);
        let order: Vec<String> = ["a", "b", "c", "d", "e", "f"]
            .iter()
            .map(|s| s.to_string())
            .collect();
        let segments = segment_plan(&order, &flags);
        assert_eq!(
            segments,
            vec![
                Segment { names: vec!["a".to_string()], serial: false },
                Segment { names: vec!["b".to_string(), "c".to_string()], serial: true },
                Segment { names: vec!["d".to_string()], serial: false },
                Segment { names: vec!["e".to_string()], serial: true },
                Segment { names: vec!["f".to_string()], serial: false },
            ]
        );
        assert!(segment_plan(&[], &flags).is_empty());
    }

    #[test]
    fn sandbox_dir_is_unique_and_removed_on_drop() {
        let first = SandboxDir::create();
        let second = SandboxDir::create();
        let first_path = first.as_path().map(Path::to_path_buf);
        let second_path = second.as_path().map(Path::to_path_buf);
        assert!(first_path.is_some() && second_path.is_some());
        assert_ne!(first_path, second_path);
        let first_path = first_path.unwrap();
        assert!(first_path.is_dir());
        drop(first);
        assert!(!first_path.exists());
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

#[derive(Clone, Default, Debug)]
pub struct CoverageData {
    pub index: std::collections::BTreeSet<(String, String, i64)>,
    pub hits: std::collections::BTreeSet<(String, String, i64)>,
}

impl CoverageData {
    pub fn merge_outcome(&mut self, outcome: &FileOutcome) {
        for point in &outcome.coverage_index {
            self.index.insert(point.clone());
        }
        for point in &outcome.coverage_hits {
            self.hits.insert(point.clone());
        }
    }

    pub fn is_empty(&self) -> bool {
        self.index.is_empty()
    }
}

#[derive(Clone, Debug)]
pub struct FileCoverage {
    pub file: String,
    pub source_key: String,
    pub total_lines: usize,
    pub covered_lines: usize,
    pub total_funcs: usize,
    pub covered_funcs: usize,
    pub uncovered_lines: Vec<u32>,
    pub fn_lines: Vec<(String, u32, bool)>,
}

fn coverage_line_starts(src: &str) -> Vec<u32> {
    let mut starts = vec![0u32];
    for (i, b) in src.bytes().enumerate() {
        if b == b'\n' {
            starts.push(i as u32 + 1);
        }
    }
    starts
}

fn coverage_line_of(starts: &[u32], offset: i64) -> u32 {
    let off = offset.max(0) as u32;
    starts.partition_point(|&s| s <= off).max(1) as u32
}

fn coverage_source_path(file: &str, pkg_root: &Path) -> Option<PathBuf> {
    let direct = if Path::new(file).is_absolute() {
        PathBuf::from(file)
    } else {
        pkg_root.join(file)
    };
    if direct.is_file() {
        return Some(direct);
    }
    if let Some(rest) = file.strip_prefix("@std/") {
        let mut bases: Vec<PathBuf> = Vec::new();
        if let Ok(vendor) = std::env::var("RNX_VENDOR_DIR") {
            bases.push(PathBuf::from(vendor));
        }
        if let Some(parent) = pkg_root.parent() {
            bases.push(parent.to_path_buf());
        }
        for base in bases {
            for cand in import_candidates(&base, Path::new(rest)) {
                if cand.is_file() {
                    return Some(
                        std::fs::canonicalize(&cand).unwrap_or(cand),
                    );
                }
            }
        }
    }
    None
}

pub fn coverage_rows(data: &CoverageData, pkg_root: &Path) -> Vec<FileCoverage> {
    let mut files: Vec<String> = Vec::new();
    for (file, _, _) in &data.index {
        if !files.contains(file) {
            files.push(file.clone());
        }
    }
    files.sort();
    let mut rows = Vec::new();
    for file in files {
        let Some(path) = coverage_source_path(&file, pkg_root) else {
            continue;
        };
        let label = match path.strip_prefix(pkg_root) {
            Ok(rel) => rel.to_string_lossy().replace('\\', "/"),
            Err(_) => file.clone(),
        };
        let src = std::fs::read_to_string(&path).unwrap_or_default();
        let starts = coverage_line_starts(&src);
        let mut index_lines: std::collections::BTreeSet<u32> = Default::default();
        let mut hit_lines: std::collections::BTreeSet<u32> = Default::default();
        let mut fn_min: std::collections::BTreeMap<String, u32> = Default::default();
        let mut index_fns: std::collections::BTreeSet<String> = Default::default();
        let mut hit_fns: std::collections::BTreeSet<String> = Default::default();
        for (f, name, offset) in &data.index {
            if f != &file {
                continue;
            }
            let line = coverage_line_of(&starts, *offset);
            index_lines.insert(line);
            index_fns.insert(name.clone());
            let entry = fn_min.entry(name.clone()).or_insert(line);
            *entry = (*entry).min(line);
        }
        for (f, name, offset) in &data.hits {
            if f != &file {
                continue;
            }
            hit_lines.insert(coverage_line_of(&starts, *offset));
            hit_fns.insert(name.clone());
        }
        let covered_lines = index_lines.intersection(&hit_lines).count();
        let uncovered_lines: Vec<u32> = index_lines.difference(&hit_lines).copied().collect();
        let covered_funcs = index_fns.intersection(&hit_fns).count();
        let fn_lines: Vec<(String, u32, bool)> = fn_min
            .iter()
            .map(|(name, line)| (name.clone(), *line, hit_fns.contains(name)))
            .collect();
        rows.push(FileCoverage {
            source_key: file.clone(),
            file: label,
            total_lines: index_lines.len(),
            covered_lines,
            total_funcs: index_fns.len(),
            covered_funcs,
            uncovered_lines,
            fn_lines,
        });
    }
    rows
}

pub fn coverage_pct(covered: usize, total: usize) -> f64 {
    if total == 0 {
        100.0
    } else {
        covered as f64 * 100.0 / total as f64
    }
}

fn uncovered_ranges(lines: &[u32]) -> String {
    let mut parts: Vec<String> = Vec::new();
    let mut i = 0;
    while i < lines.len() {
        let start = lines[i];
        let mut end = start;
        while i + 1 < lines.len() && lines[i + 1] == end + 1 {
            i += 1;
            end = lines[i];
        }
        if end > start {
            parts.push(format!("{start}-{end}"));
        } else {
            parts.push(start.to_string());
        }
        i += 1;
    }
    parts.join(",")
}

pub fn render_coverage_table(rows: &[FileCoverage]) -> String {
    let mut out = String::from("% Coverage report from interpreter counters (lines and functions only; branches and statements are not instrumented)\n");
    out.push_str("File            | % Lines | % Funcs | Uncovered Line #s\n");
    let total_lines: usize = rows.iter().map(|r| r.total_lines).sum();
    let covered_lines: usize = rows.iter().map(|r| r.covered_lines).sum();
    let total_funcs: usize = rows.iter().map(|r| r.total_funcs).sum();
    let covered_funcs: usize = rows.iter().map(|r| r.covered_funcs).sum();
    out.push_str(&format!(
        "All files       | {:>7.2} | {:>7.2} | ({} lines, {} functions)\n",
        coverage_pct(covered_lines, total_lines),
        coverage_pct(covered_funcs, total_funcs),
        total_lines,
        total_funcs
    ));
    for row in rows {
        out.push_str(&format!(
            "{:<15} | {:>7.2} | {:>7.2} | {}\n",
            row.file,
            coverage_pct(row.covered_lines, row.total_lines),
            coverage_pct(row.covered_funcs, row.total_funcs),
            uncovered_ranges(&row.uncovered_lines)
        ));
    }
    out
}

pub fn render_coverage_lcov(rows: &[FileCoverage], data: &CoverageData, pkg_root: &Path) -> String {
    let mut out = String::new();
    for row in rows {
        let path = coverage_source_path(&row.source_key, pkg_root)
            .unwrap_or_else(|| pkg_root.join(&row.file));
        let src = std::fs::read_to_string(&path).unwrap_or_default();
        let starts = coverage_line_starts(&src);
        let mut index_lines: std::collections::BTreeSet<u32> = Default::default();
        let mut hit_lines: std::collections::BTreeSet<u32> = Default::default();
        for (f, _, offset) in &data.index {
            if f == &row.source_key {
                index_lines.insert(coverage_line_of(&starts, *offset));
            }
        }
        for (f, _, offset) in &data.hits {
            if f == &row.source_key {
                hit_lines.insert(coverage_line_of(&starts, *offset));
            }
        }
        out.push_str(&format!("TN:\nSF:{}\n", row.file));
        for (name, line, hit) in &row.fn_lines {
            out.push_str(&format!("FN:{line},{name}\n"));
            let _ = hit;
        }
        out.push_str(&format!("FNF:{}\n", row.total_funcs));
        out.push_str(&format!(
            "FNH:{}\n",
            row.fn_lines.iter().filter(|(_, _, hit)| *hit).count()
        ));
        for line in &index_lines {
            let hits = if hit_lines.contains(line) { 1 } else { 0 };
            out.push_str(&format!("DA:{line},{hits}\n"));
        }
        out.push_str(&format!("LF:{}\n", index_lines.len()));
        out.push_str(&format!(
            "LH:{}\n",
            index_lines.intersection(&hit_lines).count()
        ));
        out.push_str("end_of_record\n");
    }
    out
}

pub fn render_coverage_json(rows: &[FileCoverage]) -> String {
    let total_lines: usize = rows.iter().map(|r| r.total_lines).sum();
    let covered_lines: usize = rows.iter().map(|r| r.covered_lines).sum();
    let total_funcs: usize = rows.iter().map(|r| r.total_funcs).sum();
    let covered_funcs: usize = rows.iter().map(|r| r.covered_funcs).sum();
    let file_items: Vec<serde_json::Value> = rows
        .iter()
        .map(|r| {
            serde_json::json!({
                "file": r.file,
                "lines": {"covered": r.covered_lines, "total": r.total_lines, "pct": coverage_pct(r.covered_lines, r.total_lines)},
                "functions": {"covered": r.covered_funcs, "total": r.total_funcs, "pct": coverage_pct(r.covered_funcs, r.total_funcs)},
                "uncovered_lines": r.uncovered_lines,
            })
        })
        .collect();
    serde_json::json!({
        "schema": 1,
        "lines": {"covered": covered_lines, "total": total_lines, "pct": coverage_pct(covered_lines, total_lines)},
        "functions": {"covered": covered_funcs, "total": total_funcs, "pct": coverage_pct(covered_funcs, total_funcs)},
        "files": file_items,
    })
    .to_string()
}

fn normalize_lexical(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for comp in path.components() {
        use std::path::Component;
        match comp {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            other => out.push(other.as_os_str()),
        }
    }
    out
}

fn absolutize(path: &Path) -> PathBuf {
    let joined = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir()
            .unwrap_or_else(|_| PathBuf::from("."))
            .join(path)
    };
    std::fs::canonicalize(&joined).unwrap_or_else(|_| normalize_lexical(&joined))
}

fn collect_pkg_rnx_files(dir: &Path, root: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    let mut paths: Vec<PathBuf> = entries.filter_map(|e| e.ok().map(|e| e.path())).collect();
    paths.sort();
    for path in paths {
        let name = path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        if path.is_dir() {
            if dir != root && path.join("Project.config").is_file() {
                continue;
            }
            if name.starts_with('.')
                || name == "target"
                || name == ".rnx-cache"
                || name == ".git"
            {
                continue;
            }
            collect_pkg_rnx_files(&path, root, out);
        } else if path.extension().is_some_and(|ext| ext == "rnx") {
            out.push(path);
        }
    }
}

fn import_candidates(base: &Path, rest: &Path) -> Vec<PathBuf> {
    if rest.as_os_str().is_empty() {
        return vec![base.join("lib.rnx"), base.join("mod.rnx"), base.join("index.rnx")];
    }
    let joined = base.join(rest);
    let mut out = vec![joined.clone()];
    if joined.extension().is_none() {
        out.push(joined.with_extension("rnx"));
    }
    out.push(joined.join("lib.rnx"));
    out.push(joined.join("mod.rnx"));
    out.push(joined.join("index.rnx"));
    out
}

fn resolve_import(
    importer: &Path,
    spec: &str,
    pkg_root: &Path,
    package_name: &str,
) -> Option<PathBuf> {
    let mut candidates: Vec<PathBuf> = Vec::new();
    if spec.starts_with('.') {
        let base = importer.parent()?.join(spec);
        if base.extension().is_some() {
            candidates.push(base);
        } else {
            candidates.push(base.with_extension("rnx"));
            candidates.push(base.join("mod.rnx"));
            candidates.push(base.join("index.rnx"));
        }
    } else if let Some(rest) = spec.strip_prefix("@std/") {
        let mut segments = rest.split('/');
        let first = segments.next().unwrap_or("");
        let tail: Vec<&str> = segments.collect();
        let tail_path = tail.iter().collect::<PathBuf>();
        let pkg_short = package_name.rsplit('/').next().unwrap_or(package_name);
        if first == pkg_short {
            candidates.extend(import_candidates(pkg_root, &tail_path));
            if tail.is_empty()
                && let Ok(Some(cfg)) = frontend::project::ProjectConfig::load_from_dir(pkg_root)
            {
                candidates.push(cfg.main_path(pkg_root));
            }
            if tail.is_empty() {
                candidates.push(pkg_root.join("src").join("lib.rnx"));
            }
        }
        if let Ok(vendor) = std::env::var("RNX_VENDOR_DIR") {
            let vendor_root = PathBuf::from(vendor);
            candidates.extend(import_candidates(&vendor_root, Path::new(rest)));
            candidates.extend(import_candidates(&vendor_root.join(first), &tail_path));
        }
        if let Some(parent) = pkg_root.parent() {
            candidates.extend(import_candidates(&parent.join(first), &tail_path));
            candidates.extend(import_candidates(parent, Path::new(rest)));
        }
    } else {
        if let Some(parent) = pkg_root.parent() {
            let spec_path = Path::new(spec);
            candidates.extend(import_candidates(&parent.join(spec_path), Path::new("")));
            let first = spec.split('/').next().unwrap_or(spec);
            let tail = spec.strip_prefix(first).unwrap_or("").trim_start_matches('/');
            candidates.extend(import_candidates(
                &parent.join(first),
                Path::new(tail),
            ));
        }
    }
    for cand in candidates {
        if let Ok(canon) = std::fs::canonicalize(&cand) {
            return Some(canon);
        }
    }
    None
}

pub fn related_test_files(
    pkg_root: &Path,
    package_name: &str,
    test_files: &[String],
    changed: &[PathBuf],
) -> std::collections::BTreeSet<String> {
    let root_abs = absolutize(pkg_root);
    let changed_abs: std::collections::BTreeSet<PathBuf> =
        changed.iter().map(|p| absolutize(p)).collect();
    for path in &changed_abs {
        if let Ok(rel) = path.strip_prefix(&root_abs) {
            let rel = rel.to_string_lossy().replace('\\', "/");
            if rel == "Project.config" || rel == "tests/setup.rnx" {
                return test_files.iter().cloned().collect();
            }
        }
    }
    let mut scanned: Vec<PathBuf> = Vec::new();
    collect_pkg_rnx_files(&root_abs, &root_abs, &mut scanned);
    let mut edges: std::collections::BTreeMap<PathBuf, Vec<PathBuf>> = Default::default();
    for file in &scanned {
        let abs = absolutize(file);
        let Ok(src) = std::fs::read_to_string(file) else {
            continue;
        };
        let Ok(module) = frontend::parser::Parser::parse_module(&src) else {
            continue;
        };
        let mut targets = Vec::new();
        for (spec, _) in frontend::modules::module_sources(&module.decls) {
            if let Some(target) = resolve_import(&abs, spec, &root_abs, package_name) {
                targets.push(target);
            }
        }
        edges.insert(abs, targets);
    }
    let mut out = std::collections::BTreeSet::new();
    for test_file in test_files {
        let start = absolutize(&root_abs.join(test_file));
        if changed_abs.contains(&start) {
            out.insert(test_file.clone());
            continue;
        }
        let mut seen: std::collections::BTreeSet<PathBuf> = Default::default();
        let mut stack = vec![start];
        let mut hit = false;
        while let Some(node) = stack.pop() {
            if !seen.insert(node.clone()) {
                continue;
            }
            if changed_abs.contains(&node) {
                hit = true;
                break;
            }
            if let Some(targets) = edges.get(&node) {
                for target in targets {
                    stack.push(target.clone());
                }
            }
        }
        if hit {
            out.insert(test_file.clone());
        }
    }
    out
}

pub fn changed_since_git(cwd: &Path, git_ref: &str) -> Result<Vec<PathBuf>, String> {
    let top = Command::new("git")
        .args(["rev-parse", "--show-toplevel"])
        .current_dir(cwd)
        .output()
        .map_err(|e| {
            format!(
                "--changed-since needs `git` on PATH: {e}; hint: pass the changed files with `--related` instead"
            )
        })?;
    if !top.status.success() {
        let stderr = String::from_utf8_lossy(&top.stderr).trim().to_string();
        return Err(format!(
            "--changed-since {git_ref}: not inside a git repository ({stderr}); hint: pass the changed files with `--related` instead"
        ));
    }
    let toplevel = PathBuf::from(String::from_utf8_lossy(&top.stdout).trim());
    let diff = Command::new("git")
        .args(["diff", "--name-only", git_ref])
        .current_dir(cwd)
        .output()
        .map_err(|e| {
            format!(
                "--changed-since needs `git` on PATH: {e}; hint: pass the changed files with `--related` instead"
            )
        })?;
    if !diff.status.success() {
        let stderr = String::from_utf8_lossy(&diff.stderr).trim().to_string();
        return Err(format!(
            "--changed-since {git_ref}: `git diff --name-only {git_ref}` failed: {stderr}; hint: check the ref, or pass the changed files with `--related`"
        ));
    }
    let text = String::from_utf8_lossy(&diff.stdout);
    Ok(text
        .lines()
        .filter(|line| !line.trim().is_empty())
        .map(|line| toplevel.join(line.trim()))
        .collect())
}

pub fn default_seed() -> u64 {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos() as u64)
        .unwrap_or(0);
    nanos ^ (std::process::id() as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15)
}
