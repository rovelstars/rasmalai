use crate::{CompileConfig, RunOutcome, TestBackend, Value, run_files_cfg};
use std::path::{Path, PathBuf};

mod embedded_sources {
    include!(concat!(env!("OUT_DIR"), "/selfhost_sources.rs"));
}

pub fn embedded_source_count() -> usize {
    embedded_sources::SELFHOST_SOURCES.len()
}

pub fn embedded_source(rel: &str) -> Option<&'static str> {
    embedded_sources::SELFHOST_SOURCES
        .iter()
        .find(|(name, _)| *name == rel)
        .map(|(_, contents)| *contents)
}

pub fn ensure_vendor_pinned(facts: &DriverFacts) {
    let existing = std::env::var(frontend::fetch::LOCAL_VENDOR_ENV).ok();
    let facts_path = Path::new(&facts.stdlib_path);
    let is_stdlib = facts_path.join("app").join("Project.config").is_file();
    if let Some(pin) = vendor_dir_to_pin(existing.as_deref(), &facts.stdlib_path, is_stdlib) {
        set_env(frontend::fetch::LOCAL_VENDOR_ENV, &pin);
    }
}

fn vendor_dir_to_pin(existing: Option<&str>, facts_stdlib_path: &str, is_stdlib_dir: bool) -> Option<String> {
    if existing.is_some_and(|v| !v.trim().is_empty()) {
        return None;
    }
    if facts_stdlib_path.trim().is_empty() || !is_stdlib_dir {
        return None;
    }
    Some(facts_stdlib_path.to_string())
}

fn materialize_embedded_driver(root: &Path) -> Result<PathBuf, String> {
    for (rel, contents) in embedded_sources::SELFHOST_SOURCES {
        let target = root.join(rel);
        if let Some(parent) = target.parent() {
            std::fs::create_dir_all(parent)
                .map_err(|e| format!("cannot create {}: {e}", parent.display()))?;
        }
        std::fs::write(&target, contents)
            .map_err(|e| format!("cannot write {}: {e}", target.display()))?;
    }
    Ok(root.join("cli").join("tools").join("hostentry.rnx"))
}

pub const SELECT_ENV: &str = "RNX_SELFHOST_DRIVER";
pub const REQUEST_ENV: &str = "RNX_SEAM_REQUEST_OUT";

pub fn driver_selected_from(value: Option<&str>) -> bool {
    matches!(value, Some("1") | Some("true"))
}

pub fn driver_selected() -> bool {
    driver_selected_from(std::env::var(SELECT_ENV).ok().as_deref())
}

pub const RUNTIME_ARCHIVE_ENV: &str = "RNX_SELFHOST_RUNTIME_ARCHIVE";
pub const RUNTIME_ARCHIVE_SHA256_ENV: &str = "RNX_SELFHOST_RUNTIME_ARCHIVE_SHA256";

pub fn runtime_archive_lane_from(archive: Option<&str>, digest: Option<&str>) -> bool {
    matches!(archive, Some(value) if !value.is_empty())
        && matches!(digest, Some(value) if !value.is_empty())
}

fn runtime_archive_lane() -> bool {
    runtime_archive_lane_from(
        std::env::var(RUNTIME_ARCHIVE_ENV).ok().as_deref(),
        std::env::var(RUNTIME_ARCHIVE_SHA256_ENV).ok().as_deref(),
    )
}

pub struct DriverFacts {
    pub binary_path: String,
    pub stdlib_kind: String,
    pub stdlib_path: String,
    pub commit: String,
    pub built: String,
    pub install_reason: String,
    pub target_triple: String,
    pub llvm_version: String,
    pub host_sysroot: String,
    pub stdin_tty: bool,
}

#[derive(Debug, PartialEq)]
pub struct SeamRequest {
    pub kind: String,
    pub command: String,
    pub lines: Vec<(String, String)>,
}

pub fn parse_seam_request(text: &str) -> Option<SeamRequest> {
    let mut lines = text.lines();
    let first = lines.next()?;
    let kind = first.strip_prefix("host-request kind=")?.to_string();
    if kind.is_empty() {
        return None;
    }
    let second = lines.next()?;
    let command = second.strip_prefix("command=")?.to_string();
    let mut pairs = Vec::new();
    for line in lines {
        if line.is_empty() {
            continue;
        }
        match line.split_once('=') {
            Some((key, value)) => pairs.push((key.to_string(), value.to_string())),
            None => pairs.push((line.to_string(), String::new())),
        }
    }
    Some(SeamRequest {
        kind,
        command,
        lines: pairs,
    })
}

pub struct EmbeddedOutcome {
    pub code: i64,
    pub stdout: String,
    pub stderr: String,
    pub request: Option<SeamRequest>,
}

fn set_env(key: &str, value: &str) {
    unsafe { std::env::set_var(key, value) }
}

fn restore_env(key: &str, previous: Option<String>) {
    match previous {
        Some(value) => set_env(key, &value),
        None => unsafe { std::env::remove_var(key) },
    }
}

// The spawn allowlist is process-global; this window runs pre-gate on the
// stock main path, so clearing on drop restores the unrestricted default
// and the stock locked gate re-decides user code afterwards.
struct SpawnGrantGuard {
    active: bool,
}

impl SpawnGrantGuard {
    fn new(active: bool) -> Self {
        if active {
            let csv = b"cc";
            runtime::native::rnx_set_spawn_allowlist(csv.as_ptr(), csv.len());
        }
        Self { active }
    }
}

impl Drop for SpawnGrantGuard {
    fn drop(&mut self) {
        if self.active {
            runtime::native::rnx_clear_spawn_restriction();
        }
    }
}

pub fn run_embedded_driver(
    entry_override: Option<&Path>,
    argv: &[String],
    facts: &DriverFacts,
) -> Result<EmbeddedOutcome, String> {
    let dir = std::env::temp_dir().join(format!("rnx-selfhost-{}", std::process::id()));
    std::fs::create_dir_all(&dir)
        .map_err(|e| format!("cannot create {}: {e}", dir.display()))?;
    let entry_owned;
    let entry: &Path = match entry_override {
        Some(path) => path,
        None => {
            entry_owned = materialize_embedded_driver(&dir.join("selfhost"))?;
            &entry_owned
        }
    };
    let stdout_path = dir.join("stdout.txt");
    let stderr_path = dir.join("stderr.txt");
    let request_path = dir.join("request.txt");
    let _ = std::fs::remove_file(&request_path);
    let previous_select = std::env::var(SELECT_ENV).ok();
    let previous_request = std::env::var(REQUEST_ENV).ok();
    let previous_vendor = std::env::var(frontend::fetch::LOCAL_VENDOR_ENV).ok();
    let facts_path = Path::new(&facts.stdlib_path);
    let is_stdlib = facts_path.join("app").join("Project.config").is_file();
    let pin_vendor =
        vendor_dir_to_pin(previous_vendor.as_deref(), &facts.stdlib_path, is_stdlib);
    if let Some(pin) = &pin_vendor {
        set_env(frontend::fetch::LOCAL_VENDOR_ENV, pin);
    }
    set_env(SELECT_ENV, "1");
    set_env(REQUEST_ENV, &request_path.to_string_lossy());
    let mut raw_args: Vec<String> = vec![
        facts.binary_path.clone(),
        facts.stdlib_kind.clone(),
        facts.stdlib_path.clone(),
        facts.commit.clone(),
        facts.built.clone(),
        facts.install_reason.clone(),
        facts.target_triple.clone(),
        facts.llvm_version.clone(),
        facts.host_sysroot.clone(),
        if facts.stdin_tty { "1" } else { "0" }.to_string(),
        stdout_path.to_string_lossy().into_owned(),
        stderr_path.to_string_lossy().into_owned(),
    ];
    raw_args.extend(argv.iter().skip(1).cloned());
    let args: Vec<Value> = raw_args
        .iter()
        .map(|a| Value::Str(std::sync::Arc::from(a.clone())))
        .collect();
    let cfg = CompileConfig::default();
    let prefer = frontend::native::NativePrefer::from_env();
    frontend::fetch::suppress_local_override_warnings(true);
    let spawn_grant = SpawnGrantGuard::new(runtime_archive_lane());
    let result = run_files_cfg(
        &entry.to_string_lossy(),
        "Main",
        args,
        1,
        TestBackend::Interpreter,
        &cfg,
        prefer,
    );
    frontend::fetch::suppress_local_override_warnings(false);
    drop(spawn_grant);
    restore_env(SELECT_ENV, previous_select);
    restore_env(REQUEST_ENV, previous_request);
    if pin_vendor.is_some() {
        restore_env(frontend::fetch::LOCAL_VENDOR_ENV, previous_vendor);
    }
    let request = std::fs::read_to_string(&request_path)
        .ok()
        .and_then(|text| parse_seam_request(&text));
    let stdout = std::fs::read_to_string(&stdout_path).unwrap_or_default();
    let stderr = std::fs::read_to_string(&stderr_path).unwrap_or_default();
    let _ = std::fs::remove_dir_all(&dir);
    match result.outcome {
        RunOutcome::Value(Value::Int(code)) => Ok(EmbeddedOutcome {
            code,
            stdout,
            stderr,
            request,
        }),
        RunOutcome::Value(other) => Err(format!(
            "embedded driver returned non-integer status `{}`",
            other.display()
        )),
        RunOutcome::Compile(failure) => {
            let mut message = String::from("embedded driver failed to compile:\n");
            for diag in &failure.diags {
                message.push_str(&diag.message);
                message.push('\n');
            }
            Err(message)
        }
        RunOutcome::Thrown(value) => Err(format!(
            "embedded driver threw `{}`",
            value.display()
        )),
        RunOutcome::Uncaught { message, .. } => {
            Err(format!("embedded driver raised uncaught error: {message}"))
        }
        RunOutcome::Fatal { message, .. } => {
            Err(format!("embedded driver fatal error: {message}"))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn selection_values() {
        assert!(driver_selected_from(Some("1")));
        assert!(driver_selected_from(Some("true")));
        assert!(!driver_selected_from(Some("0")));
        assert!(!driver_selected_from(Some("")));
        assert!(!driver_selected_from(None));
    }

    #[test]
    fn seam_request_parses_rendered_plan() {
        let text = "host-request kind=codegen\ncommand=build\nmode=release\nentry=Main\n--entry=<x>\n";
        let req = parse_seam_request(text).expect("request parses");
        assert_eq!(req.kind, "codegen");
        assert_eq!(req.command, "build");
        assert_eq!(
            req.lines,
            vec![
                ("mode".to_string(), "release".to_string()),
                ("entry".to_string(), "Main".to_string()),
                ("--entry".to_string(), "<x>".to_string()),
            ]
        );
    }

    #[test]
    fn runtime_archive_lane_requires_both_envs() {
        assert!(runtime_archive_lane_from(Some("/tmp/libruntime.a"), Some("abc123")));
        assert!(!runtime_archive_lane_from(Some("/tmp/libruntime.a"), None));
        assert!(!runtime_archive_lane_from(None, Some("abc123")));
        assert!(!runtime_archive_lane_from(None, None));
        assert!(!runtime_archive_lane_from(Some(""), Some("abc123")));
        assert!(!runtime_archive_lane_from(Some("/tmp/libruntime.a"), Some("")));
        assert!(!runtime_archive_lane_from(Some(""), Some("")));
    }

    #[test]
    fn vendor_pin_uses_facts_path_only_when_unset() {
        assert_eq!(
            vendor_dir_to_pin(None, "/repo/compiler/stdlib/src", true).as_deref(),
            Some("/repo/compiler/stdlib/src")
        );
        assert_eq!(vendor_dir_to_pin(Some("/elsewhere"), "/repo/src", true), None);
        assert_eq!(vendor_dir_to_pin(Some("  "), "/repo/src", true).as_deref(), Some("/repo/src"));
        assert_eq!(vendor_dir_to_pin(None, "", true), None);
        assert_eq!(vendor_dir_to_pin(None, "/not/stdlib", false), None);
    }

    #[test]
    fn embedded_sources_include_driver_entry() {
        assert!(embedded_source_count() > 100);
        assert!(
            embedded_sources::SELFHOST_SOURCES
                .iter()
                .any(|(rel, _)| *rel == "cli/tools/hostentry.rnx")
        );
    }

    #[test]
    fn embedded_source_lookup() {
        assert!(embedded_source("runtime/trampoline_direct.rnx").is_some());
        assert!(embedded_source("runtime/no_such_file.rnx").is_none());
    }

    #[test]
    fn seam_request_rejects_other_text() {
        assert!(parse_seam_request("").is_none());
        assert!(parse_seam_request("host-request kind=\ncommand=build\n").is_none());
        assert!(parse_seam_request("host-request kind=codegen\n").is_none());
        assert!(parse_seam_request("Checked cli (ok)\n").is_none());
    }
}
