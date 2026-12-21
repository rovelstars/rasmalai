pub mod redact;

use crate::native::NativePrefer;
use crate::rustdep::bridge::LtoMode;
use diagnostics::{Code, Diagnostic};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

pub const MANIFEST_FILE: &str = "Project.config";

fn config_cache() -> &'static std::sync::Mutex<std::collections::BTreeMap<(PathBuf, Option<std::time::SystemTime>, u64, String, String, String), Arc<ProjectConfig>>> {
    static CACHE: std::sync::OnceLock<std::sync::Mutex<std::collections::BTreeMap<(PathBuf, Option<std::time::SystemTime>, u64, String, String, String), Arc<ProjectConfig>>>> = std::sync::OnceLock::new();
    CACHE.get_or_init(|| std::sync::Mutex::new(std::collections::BTreeMap::new()))
}

fn project_root_cache() -> &'static std::sync::Mutex<std::collections::BTreeMap<PathBuf, PathBuf>> {
    static CACHE: std::sync::OnceLock<std::sync::Mutex<std::collections::BTreeMap<PathBuf, PathBuf>>> = std::sync::OnceLock::new();
    CACHE.get_or_init(|| std::sync::Mutex::new(std::collections::BTreeMap::new()))
}
pub const DEFAULT_ENTRY: &str = "src/main.rnx";

pub type OpaqueConstructors = BTreeMap<String, BTreeMap<String, String>>;
pub type OpaqueMethods = BTreeMap<String, BTreeMap<String, String>>;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RustSource {
    CratesIo,
    Registry(String),
    Git { url: String, rev: Option<String> },
    Path { path: PathBuf },
}

impl RustSource {
    pub fn describe(&self) -> String {
        match self {
            RustSource::CratesIo => "crates.io".to_string(),
            RustSource::Registry(name) => format!("registry:{name}"),
            RustSource::Git { url, rev } => match rev {
                Some(rev) => format!("git:{url}#{rev}"),
                None => format!("git:{url}"),
            },
            RustSource::Path { path } => format!("path:{}", path.display()),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DependencySpec {
    Semver { version: String, link: crate::license::LinkPreference },
    Path { path: PathBuf, link: crate::license::LinkPreference },
    Git { git: String, rev: String, link: crate::license::LinkPreference },
    Url { version: String, url: String, checksum: Option<String>, link: crate::license::LinkPreference },
    Native { lib: String, system: bool, path: Option<PathBuf>, version: Option<String>, from: Option<String>, link: crate::license::LinkPreference },
    Rust { package: Option<String>, source: RustSource, version: Option<String>, features: Vec<String>, default_features: bool, async_promise: bool, main_class: Option<String>, opaque_paths: BTreeMap<String, String>, opaque_constructors: OpaqueConstructors, opaque_methods: OpaqueMethods, link: crate::license::LinkPreference },
    Alias { package: String, version: Option<String> },
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct NativePin {
    pub system: bool,
    pub version: Option<String>,
    pub from: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PatchSource {
    Path { path: PathBuf, subdir: Option<PathBuf> },
    Git { git: String, rev: String, subdir: Option<PathBuf> },
    Oci { oci: String, subdir: Option<PathBuf> },
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PatchConfig {
    pub vendor: Option<PatchSource>,
    pub wrappers: Option<PatchSource>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TaskStep {
    Shell(String),
    Invoke(TaskRef),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TaskRef {
    Local(String),
    Imported { package: String, task: String },
}

impl TaskRef {
    pub fn parse(s: &str) -> Result<TaskRef, String> {
        match s.split_once('#') {
            None => {
                validate_task_name(s)?;
                Ok(TaskRef::Local(s.to_string()))
            }
            Some((package, task)) => {
                if package.is_empty() || task.is_empty() || task.contains('#') {
                    return Err(format!(
                        "`{s}` is not a task reference (expected `<package>#<task>` or a local name)"
                    ));
                }
                if package == "self" {
                    return Err(
                        "use the bare name for a local task; `self#` is not a package".to_string()
                    );
                }
                if !is_package_name(package) {
                    return Err(format!("`{package}` is not a package name"));
                }
                validate_task_name(task)?;
                Ok(TaskRef::Imported { package: package.to_string(), task: task.to_string() })
            }
        }
    }

    pub fn display(&self) -> String {
        match self {
            TaskRef::Local(name) => name.clone(),
            TaskRef::Imported { package, task } => format!("{package}#{task}"),
        }
    }
}

pub fn validate_task_name(name: &str) -> Result<(), String> {
    let valid = !name.is_empty()
        && name.chars().next().is_some_and(|c| c.is_ascii_lowercase() || c.is_ascii_digit())
        && name.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-');
    if valid {
        Ok(())
    } else {
        Err(format!("`{name}` is not a task name (use lowercase letters, digits, and hyphens)"))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum TaskStrategy {
    #[default]
    Serial,
    Parallel,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum TaskOnFailure {
    #[default]
    Stop,
    Continue,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum RunsIn {
    #[default]
    Package,
    Project,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct TaskMeta {
    pub export: bool,
    pub runs_in: RunsIn,
    pub description: Option<String>,
    pub inputs: Vec<String>,
    pub outputs: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TaskDef {
    File { meta: TaskMeta, path: String },
    Steps { meta: TaskMeta, steps: Vec<TaskStep>, matrix: Vec<String> },
    Group { meta: TaskMeta, tasks: Vec<TaskRef>, strategy: TaskStrategy, on_failure: TaskOnFailure },
}

impl TaskDef {
    pub fn meta(&self) -> &TaskMeta {
        match self {
            TaskDef::File { meta, .. }
            | TaskDef::Steps { meta, .. }
            | TaskDef::Group { meta, .. } => meta,
        }
    }

    pub fn is_exported(&self) -> bool {
        self.meta().export
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BindgenOutputDecl {
    pub title: String,
    pub target: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct BindgenDriver {
    pub headers: Vec<String>,
    pub include: Vec<String>,
    pub prefix: Vec<String>,
    pub skip: Vec<String>,
    pub case: Option<String>,
    pub rename: Vec<String>,
    pub native_lib: Option<String>,
    pub upstream: Option<String>,
    pub outputs: BTreeMap<String, BindgenOutputDecl>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RegistryConfig {
    pub url: String,
    pub token_env: Option<String>,
    pub ca_cert: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entries {
    pub main: String,
    pub lib: Option<String>,
    pub cabi: Option<String>,
    pub docs: Option<String>,
    pub bins: BTreeMap<String, String>,
}

impl Default for Entries {
    fn default() -> Self {
        Entries {
            main: DEFAULT_ENTRY.to_string(),
            lib: None,
            cabi: None,
            docs: None,
            bins: BTreeMap::new(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PermissionDecl {
    pub perm: String,
    pub reason: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BacktraceMode {
    Off,
    Auto,
    On,
    Full,
}

impl BacktraceMode {
    pub fn from_str(value: &str) -> Option<Self> {
        match value {
            "off" => Some(BacktraceMode::Off),
            "auto" => Some(BacktraceMode::Auto),
            "on" => Some(BacktraceMode::On),
            "full" => Some(BacktraceMode::Full),
            _ => None,
        }
    }

    pub fn as_str(&self) -> &'static str {
        match self {
            BacktraceMode::Off => "off",
            BacktraceMode::Auto => "auto",
            BacktraceMode::On => "on",
            BacktraceMode::Full => "full",
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DiagnosticsSettings {
    pub backtrace: Option<BacktraceMode>,
    pub max_frames: Option<usize>,
    pub max_frames_full: Option<usize>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ProfileSettings {
    pub lto: Option<LtoMode>,
    pub opt_level: Option<u8>,
    pub debug: Option<bool>,
    pub jobs: Option<usize>,
    pub memory_cap: Option<u64>,
    pub native_prefer: Option<NativePrefer>,
    pub diagnostics: Option<DiagnosticsSettings>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Profiles {
    pub default: ProfileSettings,
    pub modes: BTreeMap<String, ProfileSettings>,
}

#[derive(Debug, Clone)]
pub struct ProjectConfig {
    pub name: String,
    pub version: String,
    pub description: String,
    pub engine: String,
    pub targets: Vec<String>,
    pub capabilities: Vec<String>,
    pub entries: Entries,
    pub registry: Option<RegistryConfig>,
    pub registries: BTreeMap<String, RegistryConfig>,
    pub dependencies: BTreeMap<String, DependencySpec>,
    pub permissions: Option<Vec<PermissionDecl>>,
    pub keywords: Vec<String>,
    pub artifacts: Option<String>,
    pub rust_bridge_artifacts: Option<String>,
    pub shims: Option<String>,
    pub license: Option<String>,
    pub native_pins: BTreeMap<String, NativePin>,
    pub patch: Option<PatchConfig>,
    pub tasks: BTreeMap<String, TaskDef>,
    pub bindgen: Option<BindgenDriver>,
    pub profiles: Profiles,
}

impl ProjectConfig {
    pub fn load_from_dir(dir: &Path) -> Result<Option<Arc<ProjectConfig>>, Diagnostic> {
        Self::load_from_dir_with_target(dir, crate::config::evaluation_target())
    }

    pub fn load_from_dir_with_target(
        dir: &Path,
        target: crate::config::ConfigTarget,
    ) -> Result<Option<Arc<ProjectConfig>>, Diagnostic> {
        let path = dir.join(MANIFEST_FILE);
        let meta = match std::fs::metadata(&path) {
            Ok(m) => m,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(e) => {
                return Err(Diagnostic::new(
                    Code::E108,
                    format!("cannot read {}: {e}", path.display()),
                ));
            }
        };
        let key = (
            std::fs::canonicalize(dir).unwrap_or_else(|_| dir.to_path_buf()),
            meta.modified().ok(),
            meta.len(),
            target.os.clone(),
            target.arch.clone(),
            target.env.clone(),
        );
        if let Some(cached) = config_cache().lock().unwrap_or_else(|e| e.into_inner()).get(&key) {
            return Ok(Some(cached.clone()));
        }
        let text = std::fs::read_to_string(&path).map_err(|e| {
            Diagnostic::new(Code::E108, format!("cannot read {}: {e}", path.display()))
        })?;
        let (project, workspace_only) = match parse_manifest_with(&text, target) {
            Ok((project, workspace)) => (project, workspace.is_some()),
            Err(msg) => {
                let mut diagnostic = Diagnostic::new(
                    Code::E108,
                    format!("{}: {msg}", path.display()),
                );
                if !msg.contains('\n') {
                    diagnostic = diagnostic
                        .with_hint("Project.config is an `.rnx` module exporting a default object");
                }
                return Err(diagnostic);
            }
        };
        let Some(c) = project else {
            if workspace_only {
                return Ok(None);
            }
            return Err(Diagnostic::new(
                Code::E108,
                format!("{}: missing `project` object", path.display()),
            )
            .with_hint("Project.config is an `.rnx` module exporting a default object"));
        };
        let cached = Arc::new(c);
        let mut cache = config_cache().lock().unwrap_or_else(|e| e.into_inner());
        if cache.len() >= 256 {
            cache.clear();
        }
        cache.insert(key, cached.clone());
        Ok(Some(cached))
    }

    pub fn main_path(&self, root: &Path) -> PathBuf {
        root.join(&self.entries.main)
    }

    pub fn lib_path(&self, root: &Path) -> Option<PathBuf> {
        self.entries.lib.as_ref().map(|l| root.join(l))
    }

    pub fn cabi_path(&self, root: &Path) -> Option<PathBuf> {
        self.entries.cabi.as_ref().map(|c| root.join(c))
    }

    pub fn shims_path(&self, root: &Path) -> Option<PathBuf> {
        self.shims.as_ref().map(|s| root.join(s))
    }

    pub fn bin_path(&self, root: &Path, name: &str) -> Option<PathBuf> {
        self.entries.bins.get(name).map(|b| root.join(b))
    }
}

#[derive(Debug, Clone, Default)]
pub struct WorkspaceConfig {
    pub members: Vec<String>,
}

#[derive(Debug, Clone)]
pub struct Manifest {
    pub project: Option<Arc<ProjectConfig>>,
    pub workspace: Option<WorkspaceConfig>,
}

pub fn set_evaluation_target_for_triple(triple: &str) -> bool {
    match crate::config::ConfigTarget::from_triple(triple) {
        Some(target) => {
            crate::config::set_evaluation_target(target);
            true
        }
        None => false,
    }
}

pub fn load_manifest(dir: &Path) -> Result<Option<Manifest>, Diagnostic> {
    load_manifest_with_target(dir, crate::config::evaluation_target())
}

pub fn load_manifest_for_triple(
    dir: &Path,
    triple: Option<&str>,
) -> Result<Option<Manifest>, Diagnostic> {
    match triple {
        Some(triple) => {
            let target = crate::config::ConfigTarget::from_triple(triple).ok_or_else(|| {
                Diagnostic::new(Code::E108, format!("unsupported target `{triple}`"))
            })?;
            load_manifest_with_target(dir, target)
        }
        None => load_manifest(dir),
    }
}

pub fn load_manifest_with_target(
    dir: &Path,
    target: crate::config::ConfigTarget,
) -> Result<Option<Manifest>, Diagnostic> {
    let path = dir.join(MANIFEST_FILE);
    let text = match std::fs::read_to_string(&path) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => {
            return Err(Diagnostic::new(
                Code::E108,
                format!("cannot read {}: {e}", path.display()),
            ));
        }
    };
    match parse_manifest_with(&text, target) {
        Ok((project, workspace)) => Ok(Some(Manifest { project: project.map(Arc::new), workspace })),
        Err(msg) => {
            let mut diagnostic = Diagnostic::new(
                Code::E108,
                format!("{}: {msg}", path.display()),
            );
            if !msg.contains('\n') {
                diagnostic = diagnostic
                    .with_hint("Project.config is an `.rnx` module exporting a default object");
            }
            Err(diagnostic)
        }
    }
}

fn manifest_has_workspace(dir: &Path) -> bool {
    match load_manifest(dir) {
        Ok(Some(m)) => m.workspace.is_some(),
        _ => false,
    }
}

pub fn find_workspace_root_strict(start: &Path) -> Option<PathBuf> {
    let mut dir = if start.is_file() {
        start.parent()?.to_path_buf()
    } else {
        start.to_path_buf()
    };
    if dir.is_relative() {
        dir = std::env::current_dir().ok()?.join(dir);
    }
    loop {
        if dir.join(MANIFEST_FILE).is_file() && manifest_has_workspace(&dir) {
            return Some(std::fs::canonicalize(&dir).unwrap_or(dir));
        }
        dir = dir.parent()?.to_path_buf();
    }
}

fn workspace_member_roots(ws_root: &Path, ws: &WorkspaceConfig) -> Vec<PathBuf> {
    let mut roots = Vec::new();
    for pattern in &ws.members {
        if let Some(prefix) = pattern.strip_suffix("/*") {
            let base = ws_root.join(prefix);
            if let Ok(entries) = std::fs::read_dir(&base) {
                let mut paths: Vec<PathBuf> = entries
                    .flatten()
                    .map(|entry| entry.path())
                    .filter(|path| {
                        path.is_dir()
                            && path.join(MANIFEST_FILE).is_file()
                    })
                    .collect();
                paths.sort();
                roots.extend(paths);
            }
        } else {
            roots.push(ws_root.join(pattern));
        }
    }
    roots
}

pub fn find_workspace_root(start: &Path) -> Option<PathBuf> {
    let proj_root = find_project_root(start)?;
    let Some(ws_root) = find_workspace_root_strict(start) else {
        return Some(proj_root);
    };
    if proj_root == ws_root || !proj_root.starts_with(&ws_root) {
        return Some(proj_root);
    }
    let manifest = match load_manifest(&ws_root) {
        Ok(Some(manifest)) => manifest,
        _ => return Some(ws_root),
    };
    let Some(ws) = &manifest.workspace else {
        return Some(ws_root);
    };
    let is_member = workspace_member_roots(&ws_root, ws).iter().any(|root| {
        root == &proj_root
            || std::fs::canonicalize(root)
                .is_ok_and(|canon| canon == proj_root)
    });
    if is_member {
        Some(ws_root)
    } else {
        Some(proj_root)
    }
}

pub fn resolve_workspace_members(
    ws_root: &Path,
    ws: &WorkspaceConfig,
) -> Result<BTreeMap<String, (PathBuf, std::sync::Arc<ProjectConfig>)>, Diagnostic> {
    resolve_workspace_members_with_target(ws_root, ws, crate::config::evaluation_target())
}

pub fn resolve_workspace_members_with_target(
    ws_root: &Path,
    ws: &WorkspaceConfig,
    target: crate::config::ConfigTarget,
) -> Result<BTreeMap<String, (PathBuf, std::sync::Arc<ProjectConfig>)>, Diagnostic> {
    let mut members: BTreeMap<String, (PathBuf, std::sync::Arc<ProjectConfig>)> = BTreeMap::new();
    for pattern in &ws.members {
        let mut roots: Vec<PathBuf> = Vec::new();
        if let Some(prefix) = pattern.strip_suffix("/*") {
            let base = ws_root.join(prefix);
            let mut names: Vec<String> = Vec::new();
            let entries = std::fs::read_dir(&base).map_err(|_| {
                Diagnostic::new(Code::E108, format!("workspace member `{pattern}` not found"))
            })?;
            for entry in entries {
                let entry = entry.map_err(|e| {
                    Diagnostic::new(Code::E108, format!("cannot read workspace member `{pattern}`: {e}"))
                })?;
                if entry.file_type().map(|t| t.is_dir()).unwrap_or(false)
                    && entry.path().join(MANIFEST_FILE).is_file()
                {
                    names.push(entry.file_name().to_string_lossy().into_owned());
                }
            }
            names.sort();
            for name in names {
                roots.push(base.join(name));
            }
        } else {
            roots.push(ws_root.join(pattern));
        }
        for root in roots {
            let cfg = ProjectConfig::load_from_dir_with_target(&root, target.clone())?.ok_or_else(|| {
                Diagnostic::new(
                    Code::E108,
                    format!("workspace member `{pattern}` has no Project.config"),
                )
            })?;
            if cfg.name.is_empty() {
                return Err(Diagnostic::new(
                    Code::E108,
                    format!("workspace member `{pattern}` has an empty name"),
                ));
            }
            let root = std::fs::canonicalize(&root).unwrap_or(root);
            if members.contains_key(&cfg.name) {
                return Err(Diagnostic::new(
                    Code::E108,
                    format!("duplicate workspace member `{}`", cfg.name),
                ));
            }
            members.insert(cfg.name.clone(), (root, cfg));
        }
    }
    Ok(members)
}

pub fn find_project_root(start: &Path) -> Option<PathBuf> {
    let mut dir = if start.is_file() {
        start.parent()?.to_path_buf()
    } else {
        start.to_path_buf()
    };
    if dir.is_relative() {
        dir = std::env::current_dir().ok()?.join(dir);
    }
    if let Some(hit) = project_root_cache().lock().unwrap_or_else(|e| e.into_inner()).get(&dir) {
        return Some(hit.clone());
    }
    let mut walk = dir.clone();
    loop {
        if walk.join(MANIFEST_FILE).is_file() {
            let found = std::fs::canonicalize(&walk).unwrap_or(walk);
            let mut cache = project_root_cache().lock().unwrap_or_else(|e| e.into_inner());
            if cache.len() >= 512 {
                cache.clear();
            }
            cache.insert(dir, found.clone());
            return Some(found);
        }
        walk = walk.parent()?.to_path_buf();
    }
}

use crate::config::{ConfigTarget, ConfigValue, eval_module, parse_with};
use crate::parser::Parser;

fn eval_config_text_with(text: &str, target: ConfigTarget) -> Result<ConfigValue, String> {
    parse_with(text, target)
}

fn obj_get<'a>(v: &'a ConfigValue, key: &str) -> Option<&'a ConfigValue> {
    v.get(key)
}

fn peek_field<'a>(fields: &'a [(String, ConfigValue)], key: &str) -> Option<&'a ConfigValue> {
    fields.iter().find(|(k, _)| k == key).map(|(_, v)| v)
}

fn take_field(fields: &mut Vec<(String, ConfigValue)>, key: &str) -> Option<ConfigValue> {
    let pos = fields.iter().position(|(k, _)| k == key)?;
    Some(fields.remove(pos).1)
}

fn take_field_value(val: ConfigValue, key: &str) -> Option<ConfigValue> {
    match val {
        ConfigValue::Object(mut fields) => take_field(&mut fields, key),
        _ => None,
    }
}

fn has_field(fields: &[(String, ConfigValue)], key: &str) -> bool {
    peek_field(fields, key).is_some()
}

fn take_string_value(val: Option<ConfigValue>) -> Option<String> {
    match val {
        Some(ConfigValue::String(s)) => Some(s),
        _ => None,
    }
}

fn req_str(fields: &mut Vec<(String, ConfigValue)>, key: &str) -> Result<String, String> {
    match take_field(fields, key) {
        Some(ConfigValue::String(s)) => Ok(s),
        Some(_) => Err(format!("field `{key}` must be a string")),
        None => Err(format!("missing required field `{key}`")),
    }
}

fn opt_str(fields: &mut Vec<(String, ConfigValue)>, key: &str, default: &str) -> Result<String, String> {
    match take_field(fields, key) {
        Some(ConfigValue::String(s)) => Ok(s),
        Some(_) => Err(format!("field `{key}` must be a string")),
        None => Ok(default.to_string()),
    }
}

pub fn check_artifact_ref(value: &str) -> Result<(), String> {
    if value.is_empty() {
        return Err("field `artifacts` must be a bare OCI repo ref string (e.g. `artifacts: \"ghcr.io/org/sqlite3\"`); digest-bearing or keyed `artifacts` tables are rejected".to_string());
    }
    if value.contains('@') || value.contains("sha256:") {
        return Err("field `artifacts` must be a bare OCI repo ref string (e.g. `artifacts: \"ghcr.io/org/sqlite3\"`); digest-bearing or keyed `artifacts` tables are rejected".to_string());
    }
    if value.chars().any(|c| c.is_whitespace() || c.is_ascii_uppercase()) {
        return Err("field `artifacts` must be a bare OCI repo ref string (e.g. `artifacts: \"ghcr.io/org/sqlite3\"`); digest-bearing or keyed `artifacts` tables are rejected".to_string());
    }
    let mut parts = value.split('/');
    let host = parts.next().unwrap_or_default();
    let rest: Vec<&str> = parts.collect();
    if !host.contains('.') || rest.is_empty() {
        return Err("field `artifacts` must be a bare OCI repo ref string (e.g. `artifacts: \"ghcr.io/org/sqlite3\"`); digest-bearing or keyed `artifacts` tables are rejected".to_string());
    }
    let host_ok = host
        .split(':')
        .enumerate()
        .all(|(i, seg)| {
            if i == 1 {
                !seg.is_empty() && seg.bytes().all(|b| b.is_ascii_digit())
            } else {
                !seg.is_empty()
                    && seg.bytes().all(|b| {
                        b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'.' || b == b'-'
                    })
            }
        })
        && host.matches(':').count() <= 1;
    let seg_ok = |seg: &str| {
        !seg.is_empty()
            && seg.bytes().all(|b| {
                b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'.' || b == b'_' || b == b'-'
            })
    };
    if !host_ok || rest.iter().any(|s| !seg_ok(s)) {
        return Err("field `artifacts` must be a bare OCI repo ref string (e.g. `artifacts: \"ghcr.io/org/sqlite3\"`); digest-bearing or keyed `artifacts` tables are rejected".to_string());
    }
    if let Some(last) = rest.last()
        && last.contains(':')
    {
        return Err("field `artifacts` must be a bare OCI repo ref string (e.g. `artifacts: \"ghcr.io/org/sqlite3\"`); digest-bearing or keyed `artifacts` tables are rejected".to_string());
    }
    Ok(())
}

pub fn validate_artifact_ref(value: &str) -> Result<String, String> {
    check_artifact_ref(value)?;
    Ok(value.to_string())
}

fn check_artifact_decl(val: &ConfigValue) -> Result<(), String> {
    match val {
        ConfigValue::String(s) => check_artifact_ref(s),
        _ => Err("field `artifacts` must be a bare OCI repo ref string (e.g. `artifacts: \"ghcr.io/org/sqlite3\"`); digest-bearing or keyed `artifacts` tables are rejected".to_string()),
    }
}

pub fn parse_artifact_decl(val: &ConfigValue) -> Result<Option<String>, String> {
    match val {
        ConfigValue::String(s) => Ok(Some(validate_artifact_ref(s)?)),
        _ => Err("field `artifacts` must be a bare OCI repo ref string (e.g. `artifacts: \"ghcr.io/org/sqlite3\"`); digest-bearing or keyed `artifacts` tables are rejected".to_string()),
    }
}

fn parse_link_value(name: &str, val: &ConfigValue) -> Result<crate::license::LinkPreference, String> {
    match obj_get(val, "link") {
        None => Ok(crate::license::LinkPreference::Auto),
        Some(ConfigValue::String(s)) => crate::license::LinkPreference::parse(s)
            .map_err(|e| format!("dependency `{name}`: {e}")),
        Some(_) => Err(format!("dependency `{name}`: `link` must be a string")),
    }
}

fn parse_link_value_take(name: &str, fields: &[(String, ConfigValue)]) -> Result<crate::license::LinkPreference, String> {
    match peek_field(fields, "link") {
        None => Ok(crate::license::LinkPreference::Auto),
        Some(ConfigValue::String(s)) => crate::license::LinkPreference::parse(s)
            .map_err(|e| format!("dependency `{name}`: {e}")),
        Some(_) => Err(format!("dependency `{name}`: `link` must be a string")),
    }
}

fn is_rust_ident(name: &str) -> bool {
    let Some(first) = name.as_bytes().first() else { return false };
    (first.is_ascii_alphabetic() || *first == b'_')
        && name.bytes().all(|byte| byte.is_ascii_alphanumeric() || byte == b'_')
}

fn check_opaque_constructors(name: &str, val: &ConfigValue) -> Result<(), String> {
    let ConfigValue::Object(entries) = val else {
        return Err(format!("dependency `{name}`: rust `opaqueConstructors` must be an object"));
    };
    for (type_name, constructors) in entries {
        if !is_rust_ident(type_name) {
            return Err(format!("dependency `{name}`: rust `opaqueConstructors` key `{type_name}` is not a Rust type name"));
        }
        let ConfigValue::Object(constructors) = constructors else {
            return Err(format!("dependency `{name}`: rust `opaqueConstructors.{type_name}` must be an object"));
        };
        if constructors.is_empty() {
            return Err(format!("dependency `{name}`: rust `opaqueConstructors.{type_name}` needs at least one constructor"));
        }
        for (ctor_name, signature) in constructors {
            if !is_rust_ident(ctor_name) {
                return Err(format!("dependency `{name}`: rust `opaqueConstructors.{type_name}` key `{ctor_name}` is not a Rust function name"));
            }
            let ConfigValue::String(signature) = signature else {
                return Err(format!("dependency `{name}`: rust `opaqueConstructors.{type_name}.{ctor_name}` must be a string"));
            };
            crate::rustdep::abi::parse_constructor_signature(signature).map_err(|reason| {
                format!("dependency `{name}`: rust `opaqueConstructors.{type_name}.{ctor_name}` {reason}")
            })?;
        }
    }
    Ok(())
}

fn check_opaque_methods(name: &str, val: &ConfigValue) -> Result<(), String> {
    let ConfigValue::Object(entries) = val else {
        return Err(format!("dependency `{name}`: rust `opaqueMethods` must be an object"));
    };
    for (type_name, methods) in entries {
        if !is_rust_ident(type_name) {
            return Err(format!("dependency `{name}`: rust `opaqueMethods` key `{type_name}` is not a Rust type name"));
        }
        let ConfigValue::Object(methods) = methods else {
            return Err(format!("dependency `{name}`: rust `opaqueMethods.{type_name}` must be an object"));
        };
        if methods.is_empty() {
            return Err(format!("dependency `{name}`: rust `opaqueMethods.{type_name}` needs at least one method"));
        }
        for (method_name, signature) in methods {
            if !is_rust_ident(method_name) {
                return Err(format!("dependency `{name}`: rust `opaqueMethods.{type_name}` key `{method_name}` is not a Rust function name"));
            }
            let ConfigValue::String(signature) = signature else {
                return Err(format!("dependency `{name}`: rust `opaqueMethods.{type_name}.{method_name}` must be a string"));
            };
            crate::rustdep::abi::parse_method_signature(signature).map_err(|reason| {
                format!("dependency `{name}`: rust `opaqueMethods.{type_name}.{method_name}` {reason}")
            })?;
        }
    }
    Ok(())
}

fn parse_opaque_constructors_take(name: &str, val: ConfigValue) -> Result<OpaqueConstructors, String> {
    let ConfigValue::Object(entries) = val else {
        return Err(format!("dependency `{name}`: rust `opaqueConstructors` must be an object"));
    };
    let mut out = BTreeMap::new();
    for (type_name, constructors) in entries {
        if !is_rust_ident(&type_name) {
            return Err(format!("dependency `{name}`: rust `opaqueConstructors` key `{type_name}` is not a Rust type name"));
        }
        let ConfigValue::Object(constructors) = constructors else {
            return Err(format!("dependency `{name}`: rust `opaqueConstructors.{type_name}` must be an object"));
        };
        if constructors.is_empty() {
            return Err(format!("dependency `{name}`: rust `opaqueConstructors.{type_name}` needs at least one constructor"));
        }
        let mut methods = BTreeMap::new();
        for (ctor_name, signature) in constructors {
            if !is_rust_ident(&ctor_name) {
                return Err(format!("dependency `{name}`: rust `opaqueConstructors.{type_name}` key `{ctor_name}` is not a Rust function name"));
            }
            let ConfigValue::String(signature) = signature else {
                return Err(format!("dependency `{name}`: rust `opaqueConstructors.{type_name}.{ctor_name}` must be a string"));
            };
            crate::rustdep::abi::parse_constructor_signature(&signature).map_err(|reason| {
                format!("dependency `{name}`: rust `opaqueConstructors.{type_name}.{ctor_name}` {reason}")
            })?;
            methods.insert(ctor_name, signature);
        }
        out.insert(type_name, methods);
    }
    Ok(out)
}

fn parse_opaque_methods_take(name: &str, val: ConfigValue) -> Result<OpaqueMethods, String> {
    let ConfigValue::Object(entries) = val else {
        return Err(format!("dependency `{name}`: rust `opaqueMethods` must be an object"));
    };
    let mut out = BTreeMap::new();
    for (type_name, methods) in entries {
        if !is_rust_ident(&type_name) {
            return Err(format!("dependency `{name}`: rust `opaqueMethods` key `{type_name}` is not a Rust type name"));
        }
        let ConfigValue::Object(methods) = methods else {
            return Err(format!("dependency `{name}`: rust `opaqueMethods.{type_name}` must be an object"));
        };
        if methods.is_empty() {
            return Err(format!("dependency `{name}`: rust `opaqueMethods.{type_name}` needs at least one method"));
        }
        let mut entries = BTreeMap::new();
        for (method_name, signature) in methods {
            if !is_rust_ident(&method_name) {
                return Err(format!("dependency `{name}`: rust `opaqueMethods.{type_name}` key `{method_name}` is not a Rust function name"));
            }
            let ConfigValue::String(signature) = signature else {
                return Err(format!("dependency `{name}`: rust `opaqueMethods.{type_name}.{method_name}` must be a string"));
            };
            crate::rustdep::abi::parse_method_signature(&signature).map_err(|reason| {
                format!("dependency `{name}`: rust `opaqueMethods.{type_name}.{method_name}` {reason}")
            })?;
            entries.insert(method_name, signature);
        }
        out.insert(type_name, entries);
    }
    Ok(out)
}

enum DepProbe<'a> {
    Path(&'a str),
    NativeFrom(&'a str),
    Other,
}

fn check_dependency<'a>(name: &str, val: &'a ConfigValue) -> Result<DepProbe<'a>, String> {
    match val {
        ConfigValue::String(s) => {
            if s.starts_with('.') || s.contains('/') {
                return Ok(DepProbe::Path(s));
            }
            if s.is_empty() {
                return Err(format!("dependency `{name}`: version must not be empty"));
            }
            Ok(DepProbe::Other)
        }
        ConfigValue::Object(fields) => {
            let get_str = |key: &str| match obj_get(val, key) {
                Some(ConfigValue::String(s)) => Some(s.as_str()),
                _ => None,
            };
            let has = |key: &str| obj_get(val, key).is_some();
            if has("alias") {
                for (key, _) in fields {
                    if key != "alias" && key != "version" {
                        return Err(format!(
                            "dependency `{name}`: `alias` cannot combine with `{key}`"
                        ));
                    }
                }
                let package = match obj_get(val, "alias") {
                    Some(ConfigValue::String(s)) if !s.is_empty() => s.as_str(),
                    Some(ConfigValue::String(_)) => {
                        return Err(format!("dependency `{name}`: `alias` must not be empty"));
                    }
                    Some(_) => return Err(format!("dependency `{name}`: `alias` must be a string")),
                    None => return Err(format!("dependency `{name}`: missing field `alias`")),
                };
                if !is_package_name(package) {
                    return Err(format!(
                        "dependency `{name}`: `alias` `{package}` is not a valid package name (expected `name` or `@scope/name`, lowercase letters, digits, hyphens)"
                    ));
                }
                match obj_get(val, "version") {
                    Some(ConfigValue::String(s)) => {
                        if !crate::fetch::is_valid_range(s) {
                            return Err(format!("dependency `{name}`: `version` `{s}` is not a valid range (expected `*`, `^1.2.0`, `~1.2.0`, `>=1.2.0`, or an exact `1.2.0`)"));
                        }
                    }
                    Some(_) => return Err(format!("dependency `{name}`: `version` must be a string")),
                    None => {}
                }
                return Ok(DepProbe::Other);
            }
            let has_path = has("path");
            let has_git = has("git");
            let has_url = has("url");
            let has_version = has("version");
            let has_native = has("native");
            let has_rust = has("rust");
            if obj_get(val, "async").is_some() && !has_rust {
                return Err(format!("dependency `{name}`: `async` is only valid on a rust dependency"));
            }
            if obj_get(val, "opaquePaths").is_some() && !has_rust {
                return Err(format!("dependency `{name}`: `opaquePaths` is only valid on a rust dependency"));
            }
            if obj_get(val, "opaqueConstructors").is_some() && !has_rust {
                return Err(format!("dependency `{name}`: `opaqueConstructors` is only valid on a rust dependency"));
            }
            if obj_get(val, "opaqueMethods").is_some() && !has_rust {
                return Err(format!("dependency `{name}`: `opaqueMethods` is only valid on a rust dependency"));
            }
            if has_rust {
                if has_path || has_url || has_version || has_native {
                    return Err(format!("dependency `{name}`: `rust` cannot mix with `path`, `url`, `version`, or `native`"));
                }
                match obj_get(val, "package") {
                    Some(ConfigValue::String(s)) if !s.is_empty()
                        && s.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-') => {}
                    Some(_) => return Err(format!("dependency `{name}`: rust `package` must be a non-empty crate name")),
                    None => {}
                }
                let read_version = |v: Option<&'a ConfigValue>| -> Result<Option<&'a str>, String> {
                    match v {
                        None => Ok(None),
                        Some(ConfigValue::String(s)) if !s.is_empty() => Ok(Some(s.as_str())),
                        Some(_) => Err(format!("dependency `{name}`: rust `version` must be a non-empty string")),
                    }
                };
                let read_registry = |v: Option<&'a ConfigValue>| -> Result<Option<&'a str>, String> {
                    match v {
                        None => Ok(None),
                        Some(ConfigValue::String(s)) if !s.is_empty() => Ok(Some(s.as_str())),
                        Some(_) => Err(format!("dependency `{name}`: rust `registry` must be a non-empty string")),
                    }
                };
                let read_git = |v: Option<&'a ConfigValue>| -> Result<Option<&'a str>, String> {
                    match v {
                        None => Ok(None),
                        Some(ConfigValue::String(s)) if !s.is_empty() => Ok(Some(s.as_str())),
                        Some(_) => Err(format!("dependency `{name}`: rust `git` must be a non-empty URL")),
                    }
                };
                let read_rev = |v: Option<&'a ConfigValue>| -> Result<Option<&'a str>, String> {
                    match v {
                        None => Ok(None),
                        Some(ConfigValue::String(s)) if !s.is_empty() => Ok(Some(s.as_str())),
                        Some(_) => Err(format!("dependency `{name}`: rust `rev` must be a non-empty string")),
                    }
                };
                let read_path = |v: Option<&'a ConfigValue>| -> Result<Option<&'a str>, String> {
                    match v {
                        None => Ok(None),
                        Some(ConfigValue::String(s)) if !s.is_empty() => {
                            let path = Path::new(s);
                            if path.is_absolute() {
                                return Err(format!("dependency `{name}`: rust `path` must be relative to the package root"));
                            }
                            if path.components().any(|part| matches!(part, std::path::Component::ParentDir)) {
                                return Err(format!("dependency `{name}`: rust `path` must stay inside the package root"));
                            }
                            Ok(Some(s.as_str()))
                        }
                        Some(_) => Err(format!("dependency `{name}`: rust `path` must be a non-empty relative string")),
                    }
                };
                let (version, registry, git, rev, path) = match obj_get(val, "rust") {
                    Some(ConfigValue::String(s)) => {
                        if s.is_empty() {
                            return Err(format!("dependency `{name}`: rust version must not be empty"));
                        }
                        (
                            Some(s.as_str()),
                            read_registry(obj_get(val, "registry"))?,
                            read_git(obj_get(val, "git"))?,
                            read_rev(obj_get(val, "rev"))?,
                            read_path(obj_get(val, "path"))?,
                        )
                    }
                    Some(inner @ ConfigValue::Object(inner_fields)) => {
                        for (key, _) in inner_fields {
                            if !["version", "registry", "git", "rev", "path"].contains(&key.as_str()) {
                                return Err(format!("dependency `{name}`: unknown rust field `{key}` (expected `version`, `registry`, `git`, `rev`, or `path`)"));
                            }
                        }
                        for key in ["registry", "git", "rev", "path"] {
                            if obj_get(val, key).is_some() {
                                return Err(format!("dependency `{name}`: declare rust `{key}` inside the `rust` table, not next to it"));
                            }
                        }
                        (
                            read_version(inner.get("version"))?,
                            read_registry(inner.get("registry"))?,
                            read_git(inner.get("git"))?,
                            read_rev(inner.get("rev"))?,
                            read_path(inner.get("path"))?,
                        )
                    }
                    Some(_) => {
                        return Err(format!("dependency `{name}`: `rust` must be a version string or an inline table"));
                    }
                    None => return Err(format!("dependency `{name}`: missing `rust` field")),
                };
                if git.is_some() && registry.is_some() {
                    return Err(format!("dependency `{name}`: rust `git` and `registry` cannot combine"));
                }
                if path.is_some() && (git.is_some() || registry.is_some() || version.is_some()) {
                    return Err(format!("dependency `{name}`: rust `path` cannot combine with `git`, `registry`, or `version`"));
                }
                if rev.is_some() && git.is_none() {
                    return Err(format!("dependency `{name}`: rust `rev` requires a `git` source"));
                }
                if version.is_none() && git.is_none() && path.is_none() {
                    return Err(format!("dependency `{name}`: rust dependency needs a version, a git source, or a path"));
                }
                match obj_get(val, "features") {
                    Some(ConfigValue::Array(items)) => {
                        for item in items {
                            match item {
                                ConfigValue::String(s) if !s.is_empty() => {}
                                _ => return Err(format!("dependency `{name}`: rust `features` must hold non-empty strings")),
                            }
                        }
                    }
                    Some(_) => return Err(format!("dependency `{name}`: rust `features` must be an array")),
                    None => {}
                }
                match (obj_get(val, "default_features"), obj_get(val, "default-features")) {
                    (Some(_), Some(_)) => {
                        return Err(format!("dependency `{name}`: use `default_features`, not both spellings"));
                    }
                    (Some(ConfigValue::Bool(_)), None) | (None, Some(ConfigValue::Bool(_))) => {}
                    (Some(_), None) | (None, Some(_)) => {
                        return Err(format!("dependency `{name}`: rust `default_features` must be a boolean"));
                    }
                    (None, None) => {}
                }
                match obj_get(val, "async") {
                    Some(ConfigValue::String(value)) if value == "promise" || value == "block" => {}
                    Some(_) => {
                        return Err(format!(
                            "dependency `{name}`: rust `async` must be \"promise\" or \"block\""
                        ));
                    }
                    None => {}
                }
                if obj_get(val, "monomorphs").is_some() {
                    return Err(format!(
                        "dependency `{name}`: `monomorphs` is no longer supported.\nRemove the `monomorphs` key from this dependency; Rust monomorphs are inferred from rustdoc JSON."
                    ));
                }
                match obj_get(val, "main_class") {
                    Some(ConfigValue::String(value)) if !value.is_empty() => {}
                    Some(_) => return Err(format!("dependency `{name}`: rust `main_class` must be a non-empty string")),
                    None => {}
                }
                match obj_get(val, "opaquePaths") {
                    None => {}
                    Some(ConfigValue::Object(entries)) => {
                        for (key, value) in entries {
                            let ConfigValue::String(_) = value else {
                                return Err(format!("dependency `{name}`: rust `opaquePaths.{key}` must be a string"));
                            };
                        }
                    }
                    Some(_) => return Err(format!("dependency `{name}`: rust `opaquePaths` must be an object")),
                }
                match obj_get(val, "opaqueConstructors") {
                    None => {}
                    Some(value) => check_opaque_constructors(name, value)?,
                }
                match obj_get(val, "opaqueMethods") {
                    None => {}
                    Some(value) => check_opaque_methods(name, value)?,
                }
                let link = parse_link_value(name, val)?;
                if link == crate::license::LinkPreference::Dynamic {
                    return Err(format!("dependency `{name}`: `link: \"dynamic\"` needs a native dependency (rust dependencies link statically)"));
                }
                return Ok(DepProbe::Other);
            }
            if has_native {
                if has_git || has_url {
                    return Err(format!("dependency `{name}`: `native` must not mix with `git` or `url`"));
                }
                match obj_get(val, "native") {
                    Some(ConfigValue::String(s)) if !s.is_empty() => {}
                    _ => return Err(format!("dependency `{name}`: `native` must be a non-empty string")),
                }
                let system = match obj_get(val, "system") {
                    Some(ConfigValue::Bool(b)) => *b,
                    Some(_) => return Err(format!("dependency `{name}`: `system` must be a boolean")),
                    None => false,
                };
                let path = match obj_get(val, "path") {
                    Some(ConfigValue::String(s)) => Some(s.as_str()),
                    Some(_) => return Err(format!("dependency `{name}`: `path` must be a string")),
                    None => None,
                };
                let version = match obj_get(val, "version") {
                    Some(ConfigValue::String(s)) => {
                        if !crate::fetch::is_valid_range(s) {
                            return Err(format!("dependency `{name}`: `version` `{s}` is not a valid range (expected `*`, `^1.2.0`, `~1.2.0`, `>=1.2.0`, or an exact `1.2.0`)"));
                        }
                        Some(s.as_str())
                    }
                    Some(_) => return Err(format!("dependency `{name}`: `version` must be a string")),
                    None => None,
                };
                let from = match obj_get(val, "from") {
                    Some(ConfigValue::String(s)) if !s.is_empty() => Some(s.as_str()),
                    Some(_) => return Err(format!("dependency `{name}`: `from` must be a non-empty string")),
                    None => None,
                };
                if system && from.is_some() {
                    return Err(format!("dependency `{name}`: `system: true` and `from` cannot combine (host libraries have no image titles)"));
                }
                if path.is_some() && system {
                    return Err(format!("dependency `{name}`: vendored `path` and `system: true` cannot combine (pick one source)"));
                }
                if path.is_some() && version.is_some() {
                    return Err(format!("dependency `{name}`: vendored `path` and `version` cannot combine (a local checkout carries no version to check)"));
                }
                if path.is_some() && from.is_some() {
                    return Err(format!("dependency `{name}`: vendored `path` and `from` cannot combine (titles live in the declared `artifacts` image, not in a checkout)"));
                }
                let _link = parse_link_value(name, val)?;
                return Ok(match from {
                    Some(title) => DepProbe::NativeFrom(title),
                    None => DepProbe::Other,
                });
            }
            let kinds = [has_path, has_git, has_url || (has_version && !has_git && !has_path)].iter().filter(|&&b| b).count();
            if kinds > 1 {
                return Err(format!("dependency `{name}`: specify only one of `path`, `git`, `url`, or `version`"));
            }
            if has_path {
                if has_git || has_url || has_version {
                    return Err(format!("dependency `{name}`: specify either `path`, `git`, or `version`/`url`, not a mix"));
                }
                let link = parse_link_value(name, val)?;
                if link == crate::license::LinkPreference::Dynamic {
                    return Err(format!("dependency `{name}`: `link: \"dynamic\"` needs a native dependency (path dependencies link statically)"));
                }
                return match obj_get(val, "path") {
                    Some(ConfigValue::String(s)) => Ok(DepProbe::Path(s)),
                    _ => Err(format!("dependency `{name}`: `path` must be a string")),
                };
            }
            if has_git {
                match obj_get(val, "git") {
                    Some(ConfigValue::String(_)) => {}
                    _ => return Err(format!("dependency `{name}`: `git` must be a string")),
                }
                let rev = get_str("rev")
                    .or_else(|| get_str("tag"))
                    .or_else(|| get_str("branch"));
                let rev = match rev {
                    Some(r) if !r.is_empty() => r,
                    _ => {
                        return Err(format!(
                            "dependency `{name}`: git dependencies require one of `rev`, `tag`, or `branch`"
                        ))
                    }
                };
                if obj_get(val, "rev").is_some() && matches!(rev, "main" | "master" | "HEAD") {
                    return Err(format!(
                        "dependency `{name}`: pin a tag or commit in `rev`, not branch `{rev}` (use `branch = \"{rev}\"` for a moving target)"
                    ));
                }
                let link = parse_link_value(name, val)?;
                if link == crate::license::LinkPreference::Dynamic {
                    return Err(format!("dependency `{name}`: `link: \"dynamic\"` needs a native dependency (git dependencies link statically)"));
                }
                return Ok(DepProbe::Other);
            }
            if has_url {
                match obj_get(val, "url") {
                    Some(ConfigValue::String(_)) => {}
                    _ => return Err(format!("dependency `{name}`: `url` must be a string")),
                }
                let link = parse_link_value(name, val)?;
                if link == crate::license::LinkPreference::Dynamic {
                    return Err(format!("dependency `{name}`: `link: \"dynamic\"` needs a native dependency (tarball dependencies link statically)"));
                }
                return Ok(DepProbe::Other);
            }
            if has_version {
                return match obj_get(val, "version") {
                    Some(ConfigValue::String(_)) => {
                        let link = parse_link_value(name, val)?;
                        if link == crate::license::LinkPreference::Dynamic {
                            return Err(format!("dependency `{name}`: `link: \"dynamic\"` needs a native dependency (registry sources link statically)"));
                        }
                        Ok(DepProbe::Other)
                    }
                    _ => Err(format!("dependency `{name}`: `version` must be a string")),
                };
            }
            Err(format!(
                "dependency `{name}`: expected a version string, `{{ path = ... }}`, `{{ git = ..., rev/tag/branch = ... }}`, `{{ version = ..., url = ... }}`, `{{ native = ... }}`, or `{{ alias = ... }}`"
            ))
        }
        _ => Err(format!(
            "dependency `{name}`: expected a version string, path string, or inline object"
        )),
    }
}

fn parse_dependency_take(name: &str, val: ConfigValue) -> Result<DependencySpec, String> {
    match val {
        ConfigValue::String(s) => {
            if s.starts_with('.') || s.contains('/') {
                return Ok(DependencySpec::Path {
                    path: PathBuf::from(s),
                    link: crate::license::LinkPreference::Auto,
                });
            }
            if s.is_empty() {
                return Err(format!("dependency `{name}`: version must not be empty"));
            }
            Ok(DependencySpec::Semver { version: s, link: crate::license::LinkPreference::Auto })
        }
        ConfigValue::Object(mut fields) => {
            if has_field(&fields, "alias") {
                for (key, _) in &fields {
                    if key != "alias" && key != "version" {
                        return Err(format!(
                            "dependency `{name}`: `alias` cannot combine with `{key}`"
                        ));
                    }
                }
                let package = match take_field(&mut fields, "alias") {
                    Some(ConfigValue::String(s)) if !s.is_empty() => s,
                    Some(ConfigValue::String(_)) => {
                        return Err(format!("dependency `{name}`: `alias` must not be empty"));
                    }
                    Some(_) => return Err(format!("dependency `{name}`: `alias` must be a string")),
                    None => return Err(format!("dependency `{name}`: missing field `alias`")),
                };
                if !is_package_name(&package) {
                    return Err(format!(
                        "dependency `{name}`: `alias` `{package}` is not a valid package name (expected `name` or `@scope/name`, lowercase letters, digits, hyphens)"
                    ));
                }
                let version = match take_field(&mut fields, "version") {
                    Some(ConfigValue::String(s)) => {
                        if !crate::fetch::is_valid_range(&s) {
                            return Err(format!("dependency `{name}`: `version` `{s}` is not a valid range (expected `*`, `^1.2.0`, `~1.2.0`, `>=1.2.0`, or an exact `1.2.0`)"));
                        }
                        Some(s)
                    }
                    Some(_) => return Err(format!("dependency `{name}`: `version` must be a string")),
                    None => None,
                };
                return Ok(DependencySpec::Alias { package, version });
            }
            let has_path = has_field(&fields, "path");
            let has_git = has_field(&fields, "git");
            let has_url = has_field(&fields, "url");
            let has_version = has_field(&fields, "version");
            let has_native = has_field(&fields, "native");
            let has_rust = has_field(&fields, "rust");
            if has_field(&fields, "async") && !has_rust {
                return Err(format!("dependency `{name}`: `async` is only valid on a rust dependency"));
            }
            if has_field(&fields, "opaquePaths") && !has_rust {
                return Err(format!("dependency `{name}`: `opaquePaths` is only valid on a rust dependency"));
            }
            if has_field(&fields, "opaqueConstructors") && !has_rust {
                return Err(format!("dependency `{name}`: `opaqueConstructors` is only valid on a rust dependency"));
            }
            if has_field(&fields, "opaqueMethods") && !has_rust {
                return Err(format!("dependency `{name}`: `opaqueMethods` is only valid on a rust dependency"));
            }
            if has_rust {
                if has_path || has_url || has_version || has_native {
                    return Err(format!("dependency `{name}`: `rust` cannot mix with `path`, `url`, `version`, or `native`"));
                }
                let package = match take_field(&mut fields, "package") {
                    Some(ConfigValue::String(s)) if !s.is_empty()
                        && s.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-') => Some(s),
                    Some(_) => return Err(format!("dependency `{name}`: rust `package` must be a non-empty crate name")),
                    None => None,
                };
                let read_version = |v: Option<ConfigValue>| -> Result<Option<String>, String> {
                    match v {
                        None => Ok(None),
                        Some(ConfigValue::String(s)) if !s.is_empty() => Ok(Some(s)),
                        Some(_) => return Err(format!("dependency `{name}`: rust `version` must be a non-empty string")),
                    }
                };
                let read_registry = |v: Option<ConfigValue>| -> Result<Option<String>, String> {
                    match v {
                        None => Ok(None),
                        Some(ConfigValue::String(s)) if !s.is_empty() => Ok(Some(s)),
                        Some(_) => return Err(format!("dependency `{name}`: rust `registry` must be a non-empty string")),
                    }
                };
                let read_git = |v: Option<ConfigValue>| -> Result<Option<String>, String> {
                    match v {
                        None => Ok(None),
                        Some(ConfigValue::String(s)) if !s.is_empty() => Ok(Some(s)),
                        Some(_) => return Err(format!("dependency `{name}`: rust `git` must be a non-empty URL")),
                    }
                };
                let read_rev = |v: Option<ConfigValue>| -> Result<Option<String>, String> {
                    match v {
                        None => Ok(None),
                        Some(ConfigValue::String(s)) if !s.is_empty() => Ok(Some(s)),
                        Some(_) => return Err(format!("dependency `{name}`: rust `rev` must be a non-empty string")),
                    }
                };
                let read_path = |v: Option<ConfigValue>| -> Result<Option<PathBuf>, String> {
                    match v {
                        None => Ok(None),
                        Some(ConfigValue::String(s)) if !s.is_empty() => {
                            let path = PathBuf::from(s);
                            if path.is_absolute() {
                                return Err(format!("dependency `{name}`: rust `path` must be relative to the package root"));
                            }
                            if path.components().any(|part| matches!(part, std::path::Component::ParentDir)) {
                                return Err(format!("dependency `{name}`: rust `path` must stay inside the package root"));
                            }
                            Ok(Some(path))
                        }
                        Some(_) => return Err(format!("dependency `{name}`: rust `path` must be a non-empty relative string")),
                    }
                };
                let (version, registry, git, rev, path) = match take_field(&mut fields, "rust") {
                    Some(ConfigValue::String(s)) => {
                        if s.is_empty() {
                            return Err(format!("dependency `{name}`: rust version must not be empty"));
                        }
                        (
                            Some(s),
                            read_registry(take_field(&mut fields, "registry"))?,
                            read_git(take_field(&mut fields, "git"))?,
                            read_rev(take_field(&mut fields, "rev"))?,
                            read_path(take_field(&mut fields, "path"))?,
                        )
                    }
                    Some(ConfigValue::Object(mut inner_fields)) => {
                        for (key, _) in &inner_fields {
                            if !["version", "registry", "git", "rev", "path"].contains(&key.as_str()) {
                                return Err(format!("dependency `{name}`: unknown rust field `{key}` (expected `version`, `registry`, `git`, `rev`, or `path`)"));
                            }
                        }
                        for key in ["registry", "git", "rev", "path"] {
                            if peek_field(&fields, key).is_some() {
                                return Err(format!("dependency `{name}`: declare rust `{key}` inside the `rust` table, not next to it"));
                            }
                        }
                        (
                            read_version(take_field(&mut inner_fields, "version"))?,
                            read_registry(take_field(&mut inner_fields, "registry"))?,
                            read_git(take_field(&mut inner_fields, "git"))?,
                            read_rev(take_field(&mut inner_fields, "rev"))?,
                            read_path(take_field(&mut inner_fields, "path"))?,
                        )
                    }
                    Some(_) => {
                        return Err(format!("dependency `{name}`: `rust` must be a version string or an inline table"));
                    }
                    None => return Err(format!("dependency `{name}`: missing `rust` field")),
                };
                if git.is_some() && registry.is_some() {
                    return Err(format!("dependency `{name}`: rust `git` and `registry` cannot combine"));
                }
                if path.is_some() && (git.is_some() || registry.is_some() || version.is_some()) {
                    return Err(format!("dependency `{name}`: rust `path` cannot combine with `git`, `registry`, or `version`"));
                }
                if rev.is_some() && git.is_none() {
                    return Err(format!("dependency `{name}`: rust `rev` requires a `git` source"));
                }
                if version.is_none() && git.is_none() && path.is_none() {
                    return Err(format!("dependency `{name}`: rust dependency needs a version, a git source, or a path"));
                }
                let source = match path {
                    Some(path) => RustSource::Path { path },
                    None => match git {
                        Some(url) => RustSource::Git { url, rev },
                        None => match registry {
                            Some(name) => RustSource::Registry(name),
                            None => RustSource::CratesIo,
                        },
                    },
                };
                let features = match take_field(&mut fields, "features") {
                    Some(ConfigValue::Array(items)) => {
                        let mut out = Vec::with_capacity(items.len());
                        for item in items {
                            match item {
                                ConfigValue::String(s) if !s.is_empty() => out.push(s),
                                _ => return Err(format!("dependency `{name}`: rust `features` must hold non-empty strings")),
                            }
                        }
                        out
                    }
                    Some(_) => return Err(format!("dependency `{name}`: rust `features` must be an array")),
                    None => Vec::new(),
                };
                let default_features = match (peek_field(&fields, "default_features"), peek_field(&fields, "default-features")) {
                    (Some(_), Some(_)) => {
                        return Err(format!("dependency `{name}`: use `default_features`, not both spellings"));
                    }
                    (Some(ConfigValue::Bool(b)), None) | (None, Some(ConfigValue::Bool(b))) => *b,
                    (Some(_), None) | (None, Some(_)) => {
                        return Err(format!("dependency `{name}`: rust `default_features` must be a boolean"));
                    }
                    (None, None) => true,
                };
                let async_promise = match peek_field(&fields, "async") {
                    Some(ConfigValue::String(value)) if value == "promise" => true,
                    Some(ConfigValue::String(value)) if value == "block" => false,
                    Some(_) => {
                        return Err(format!(
                            "dependency `{name}`: rust `async` must be \"promise\" or \"block\""
                        ));
                    }
                    None => true,
                };
                if peek_field(&fields, "monomorphs").is_some() {
                    return Err(format!(
                        "dependency `{name}`: `monomorphs` is no longer supported.\nRemove the `monomorphs` key from this dependency; Rust monomorphs are inferred from rustdoc JSON."
                    ));
                }
                let main_class = match take_field(&mut fields, "main_class") {
                    Some(ConfigValue::String(s)) if !s.is_empty() => Some(s),
                    Some(_) => return Err(format!("dependency `{name}`: rust `main_class` must be a non-empty string")),
                    None => None,
                };
                let opaque_paths = match take_field(&mut fields, "opaquePaths") {
                    None => BTreeMap::new(),
                    Some(ConfigValue::Object(entries)) => {
                        let mut out = BTreeMap::new();
                        for (key, value) in entries {
                            let ConfigValue::String(path) = value else {
                                return Err(format!("dependency `{name}`: rust `opaquePaths.{key}` must be a string"));
                            };
                            out.insert(key, path);
                        }
                        out
                    }
                    Some(_) => return Err(format!("dependency `{name}`: rust `opaquePaths` must be an object")),
                };
                let opaque_constructors = match take_field(&mut fields, "opaqueConstructors") {
                    None => BTreeMap::new(),
                    Some(value) => parse_opaque_constructors_take(name, value)?,
                };
                let opaque_methods = match take_field(&mut fields, "opaqueMethods") {
                    None => BTreeMap::new(),
                    Some(value) => parse_opaque_methods_take(name, value)?,
                };
                let link = parse_link_value_take(name, &fields)?;
                if link == crate::license::LinkPreference::Dynamic {
                    return Err(format!("dependency `{name}`: `link: \"dynamic\"` needs a native dependency (rust dependencies link statically)"));
                }
                return Ok(DependencySpec::Rust { package, source, version, features, default_features, async_promise, main_class, opaque_paths, opaque_constructors, opaque_methods, link });
            }
            if has_native {
                if has_git || has_url {
                    return Err(format!("dependency `{name}`: `native` must not mix with `git` or `url`"));
                }
                let lib = match take_field(&mut fields, "native") {
                    Some(ConfigValue::String(s)) if !s.is_empty() => s,
                    _ => return Err(format!("dependency `{name}`: `native` must be a non-empty string")),
                };
                let system = match take_field(&mut fields, "system") {
                    Some(ConfigValue::Bool(b)) => b,
                    Some(_) => return Err(format!("dependency `{name}`: `system` must be a boolean")),
                    None => false,
                };
                let path = match take_field(&mut fields, "path") {
                    Some(ConfigValue::String(s)) => Some(PathBuf::from(s)),
                    Some(_) => return Err(format!("dependency `{name}`: `path` must be a string")),
                    None => None,
                };
                let version = match take_field(&mut fields, "version") {
                    Some(ConfigValue::String(s)) => {
                        if !crate::fetch::is_valid_range(&s) {
                            return Err(format!("dependency `{name}`: `version` `{s}` is not a valid range (expected `*`, `^1.2.0`, `~1.2.0`, `>=1.2.0`, or an exact `1.2.0`)"));
                        }
                        Some(s)
                    }
                    Some(_) => return Err(format!("dependency `{name}`: `version` must be a string")),
                    None => None,
                };
                let from = match take_field(&mut fields, "from") {
                    Some(ConfigValue::String(s)) if !s.is_empty() => Some(s),
                    Some(_) => return Err(format!("dependency `{name}`: `from` must be a non-empty string")),
                    None => None,
                };
                if system && from.is_some() {
                    return Err(format!("dependency `{name}`: `system: true` and `from` cannot combine (host libraries have no image titles)"));
                }
                if path.is_some() && system {
                    return Err(format!("dependency `{name}`: vendored `path` and `system: true` cannot combine (pick one source)"));
                }
                if path.is_some() && version.is_some() {
                    return Err(format!("dependency `{name}`: vendored `path` and `version` cannot combine (a local checkout carries no version to check)"));
                }
                if path.is_some() && from.is_some() {
                    return Err(format!("dependency `{name}`: vendored `path` and `from` cannot combine (titles live in the declared `artifacts` image, not in a checkout)"));
                }
                let link = parse_link_value_take(name, &fields)?;
                return Ok(DependencySpec::Native { lib, system, path, version, from, link });
            }
            let kinds = [has_path, has_git, has_url || (has_version && !has_git && !has_path)].iter().filter(|&&b| b).count();
            if kinds > 1 {
                return Err(format!("dependency `{name}`: specify only one of `path`, `git`, `url`, or `version`"));
            }
            if has_path {
                if has_git || has_url || has_version {
                    return Err(format!("dependency `{name}`: specify either `path`, `git`, or `version`/`url`, not a mix"));
                }
                let link = parse_link_value_take(name, &fields)?;
                if link == crate::license::LinkPreference::Dynamic {
                    return Err(format!("dependency `{name}`: `link: \"dynamic\"` needs a native dependency (path dependencies link statically)"));
                }
                return match take_field(&mut fields, "path") {
                    Some(ConfigValue::String(s)) => Ok(DependencySpec::Path {
                        path: PathBuf::from(s),
                        link,
                    }),
                    _ => Err(format!("dependency `{name}`: `path` must be a string")),
                };
            }
            if has_git {
                let git = match take_field(&mut fields, "git") {
                    Some(ConfigValue::String(s)) => s,
                    _ => return Err(format!("dependency `{name}`: `git` must be a string")),
                };
                let has_rev = has_field(&fields, "rev");
                let mut rev = take_string_value(take_field(&mut fields, "rev"));
                if rev.is_none() {
                    rev = take_string_value(take_field(&mut fields, "tag"));
                }
                if rev.is_none() {
                    rev = take_string_value(take_field(&mut fields, "branch"));
                }
                let rev = match rev {
                    Some(r) if !r.is_empty() => r,
                    _ => {
                        return Err(format!(
                            "dependency `{name}`: git dependencies require one of `rev`, `tag`, or `branch`"
                        ))
                    }
                };
                if has_rev && matches!(rev.as_str(), "main" | "master" | "HEAD") {
                    return Err(format!(
                        "dependency `{name}`: pin a tag or commit in `rev`, not branch `{rev}` (use `branch = \"{rev}\"` for a moving target)"
                    ));
                }
                let link = parse_link_value_take(name, &fields)?;
                if link == crate::license::LinkPreference::Dynamic {
                    return Err(format!("dependency `{name}`: `link: \"dynamic\"` needs a native dependency (git dependencies link statically)"));
                }
                return Ok(DependencySpec::Git { git, rev, link });
            }
            if has_url {
                let url = match take_field(&mut fields, "url") {
                    Some(ConfigValue::String(s)) => s,
                    _ => return Err(format!("dependency `{name}`: `url` must be a string")),
                };
                let version = take_string_value(take_field(&mut fields, "version")).unwrap_or_default();
                let checksum = take_string_value(take_field(&mut fields, "checksum"));
                let link = parse_link_value_take(name, &fields)?;
                if link == crate::license::LinkPreference::Dynamic {
                    return Err(format!("dependency `{name}`: `link: \"dynamic\"` needs a native dependency (tarball dependencies link statically)"));
                }
                return Ok(DependencySpec::Url { version, url, checksum, link });
            }
            if has_version {
                return match take_field(&mut fields, "version") {
                    Some(ConfigValue::String(s)) => {
                        let link = parse_link_value_take(name, &fields)?;
                        if link == crate::license::LinkPreference::Dynamic {
                            return Err(format!("dependency `{name}`: `link: \"dynamic\"` needs a native dependency (registry sources link statically)"));
                        }
                        Ok(DependencySpec::Semver { version: s, link })
                    }
                    _ => Err(format!("dependency `{name}`: `version` must be a string")),
                };
            }
            Err(format!(
                "dependency `{name}`: expected a version string, `{{ path = ... }}`, `{{ git = ..., rev/tag/branch = ... }}`, `{{ version = ..., url = ... }}`, `{{ native = ... }}`, or `{{ alias = ... }}`"
            ))
        }
        _ => Err(format!(
            "dependency `{name}`: expected a version string, path string, or inline object"
        )),
    }
}

fn parse_patch(val: ConfigValue) -> Result<PatchConfig, String> {
    let ConfigValue::Object(entries) = val else {
        return Err("field `patch` must be an object".to_string());
    };
    let mut patch = PatchConfig::default();
    for (name, source) in entries {
        if name != "vendor" && name != "wrappers" {
            return Err(format!(
                "field `patch.{name}` is not a patch target (expected `vendor` or `wrappers`)"
            ));
        }
        let source = parse_patch_source(&name, source)?;
        match name.as_str() {
            "vendor" => patch.vendor = Some(source),
            "wrappers" => patch.wrappers = Some(source),
            _ => unreachable!(),
        }
    }
    Ok(patch)
}

fn parse_patch_source(name: &str, val: ConfigValue) -> Result<PatchSource, String> {
    let ConfigValue::Object(mut fields) = val else {
        return Err(format!("field `patch.{name}` must be an object"));
    };
    for (key, _) in &fields {
        if !["path", "git", "rev", "tag", "branch", "oci", "subdir"].contains(&key.as_str()) {
            return Err(format!(
                "field `patch.{name}.{key}` is not a patch field (expected `path`, `git`, `rev`, `tag`, `branch`, `oci`, or `subdir`)"
            ));
        }
    }
    let subdir = match take_field(&mut fields, "subdir") {
        Some(ConfigValue::String(s)) if !s.trim().is_empty() => Some(PathBuf::from(s)),
        Some(_) => return Err(format!("field `patch.{name}.subdir` must be a non-empty string")),
        None => None,
    };
    let has_path = has_field(&fields, "path");
    let has_git = has_field(&fields, "git");
    let has_oci = has_field(&fields, "oci");
    if usize::from(has_path) + usize::from(has_git) + usize::from(has_oci) != 1 {
        return Err(format!(
            "field `patch.{name}` needs exactly one of `path`, `git`, or `oci`"
        ));
    }
    if has_path {
        let path = match take_field(&mut fields, "path") {
            Some(ConfigValue::String(s)) if !s.trim().is_empty() => PathBuf::from(s),
            _ => return Err(format!("field `patch.{name}.path` must be a non-empty string")),
        };
        return Ok(PatchSource::Path { path, subdir });
    }
    if has_oci {
        let oci = match take_field(&mut fields, "oci") {
            Some(ConfigValue::String(s)) if !s.trim().is_empty() && !s.chars().any(char::is_whitespace) => s,
            _ => return Err(format!("field `patch.{name}.oci` must be a non-empty OCI reference")),
        };
        return Ok(PatchSource::Oci { oci, subdir });
    }
    let git = match take_field(&mut fields, "git") {
        Some(ConfigValue::String(s)) if !s.trim().is_empty() => s,
        _ => return Err(format!("field `patch.{name}.git` must be a non-empty URL")),
    };
    let mut rev = None;
    for key in ["rev", "tag", "branch"] {
        if peek_field(&fields, key).is_some() {
            if rev.is_some() {
                return Err(format!(
                    "field `patch.{name}` needs exactly one of `rev`, `tag`, or `branch`"
                ));
            }
            match take_field(&mut fields, key) {
                Some(ConfigValue::String(s)) if !s.trim().is_empty() => rev = Some(s),
                _ => return Err(format!("field `patch.{name}.{key}` must be a non-empty string")),
            }
        }
    }
    let rev = rev.ok_or_else(|| {
        format!("field `patch.{name}` git source needs one of `rev`, `tag`, or `branch`")
    })?;
    Ok(PatchSource::Git { git, rev, subdir })
}

fn check_native_pin(name: &str, val: &ConfigValue) -> Result<(), String> {
    let obj = match val {
        ConfigValue::Object(_) => val,
        _ => return Err(format!("field `native.{name}` must be an object (`{{ system = ... }}`)")),
    };
    for (key, _) in object_fields(obj) {
        if !["system", "version", "from"].contains(&key.as_str()) {
            return Err(format!("field `native.{name}.{key}` is not a pin field (expected `system`, `version`, or `from`)"));
        }
    }
    let system = match obj_get(obj, "system") {
        Some(ConfigValue::Bool(b)) => *b,
        Some(_) => return Err(format!("field `native.{name}.system` must be a boolean")),
        None => return Err(format!("field `native.{name}` is missing required field `system`")),
    };
    match obj_get(obj, "version") {
        Some(ConfigValue::String(s)) => {
            if !crate::fetch::is_valid_range(s) {
                return Err(format!("field `native.{name}.version` `{s}` is not a valid range (expected `*`, `^1.2.0`, `~1.2.0`, `>=1.2.0`, or an exact `1.2.0`)"));
            }
        }
        Some(_) => return Err(format!("field `native.{name}.version` must be a string")),
        None => {}
    }
    let from = match obj_get(obj, "from") {
        Some(ConfigValue::String(s)) if !s.is_empty() => true,
        Some(_) => return Err(format!("field `native.{name}.from` must be a non-empty string")),
        None => false,
    };
    if system && from {
        return Err(format!("field `native.{name}`: `system: true` and `from` cannot combine (host libraries have no image titles)"));
    }
    Ok(())
}

fn parse_native_pin_take(name: &str, val: ConfigValue) -> Result<NativePin, String> {
    let ConfigValue::Object(mut fields) = val else {
        return Err(format!("field `native.{name}` must be an object (`{{ system = ... }}`)"));
    };
    for (key, _) in &fields {
        if !["system", "version", "from"].contains(&key.as_str()) {
            return Err(format!("field `native.{name}.{key}` is not a pin field (expected `system`, `version`, or `from`)"));
        }
    }
    let system = match take_field(&mut fields, "system") {
        Some(ConfigValue::Bool(b)) => b,
        Some(_) => return Err(format!("field `native.{name}.system` must be a boolean")),
        None => return Err(format!("field `native.{name}` is missing required field `system`")),
    };
    let version = match take_field(&mut fields, "version") {
        Some(ConfigValue::String(s)) => {
            if !crate::fetch::is_valid_range(&s) {
                return Err(format!("field `native.{name}.version` `{s}` is not a valid range (expected `*`, `^1.2.0`, `~1.2.0`, `>=1.2.0`, or an exact `1.2.0`)"));
            }
            Some(s)
        }
        Some(_) => return Err(format!("field `native.{name}.version` must be a string")),
        None => None,
    };
    let from = match take_field(&mut fields, "from") {
        Some(ConfigValue::String(s)) if !s.is_empty() => Some(s),
        Some(_) => return Err(format!("field `native.{name}.from` must be a non-empty string")),
        None => None,
    };
    if system && from.is_some() {
        return Err(format!("field `native.{name}`: `system: true` and `from` cannot combine (host libraries have no image titles)"));
    }
    Ok(NativePin { system, version, from })
}

fn check_glob_list(name: &str, field: &str, val: Option<&ConfigValue>) -> Result<(), String> {
    let items = match val {
        None => return Ok(()),
        Some(ConfigValue::Array(items)) => items,
        Some(_) => return Err(format!("task `{name}`: `{field}` must be an array of relative globs")),
    };
    for item in items {
        let glob = match item {
            ConfigValue::String(s) if !s.is_empty() => s.as_str(),
            _ => return Err(format!("task `{name}`: `{field}` entries must be non-empty strings")),
        };
        if glob.starts_with('/') || glob.contains("..") || glob.contains('\\') {
            return Err(format!(
                "task `{name}`: `{field}` entry `{glob}` must be relative and may not contain `..`"
            ));
        }
    }
    Ok(())
}

fn check_task_meta(name: &str, val: &ConfigValue) -> Result<(), String> {
    let export = match obj_get(val, "export") {
        Some(ConfigValue::Bool(b)) => *b,
        Some(_) => return Err(format!("task `{name}`: `export` must be a bool")),
        None => false,
    };
    let has_description = match obj_get(val, "description") {
        Some(ConfigValue::String(s)) if !s.is_empty() => true,
        Some(_) => return Err(format!("task `{name}`: `description` must be a non-empty string")),
        None => false,
    };
    if export && !has_description {
        return Err(format!("task `{name}`: an exported task needs a `description`"));
    }
    match obj_get(val, "runs_in") {
        Some(ConfigValue::String(s)) if s == "package" || s == "project" => {}
        Some(_) => return Err(format!("task `{name}`: `runs_in` must be `package` or `project`")),
        None => {}
    }
    check_glob_list(name, "inputs", obj_get(val, "inputs"))?;
    check_glob_list(name, "outputs", obj_get(val, "outputs"))?;
    Ok(())
}

fn check_task_ref(name: &str, raw: &ConfigValue) -> Result<(), String> {
    match raw {
        ConfigValue::String(s) if !s.is_empty() => {
            match s.split_once('#') {
                None => validate_task_name(s).map_err(|e| format!("task `{name}`: {e}"))?,
                Some((package, task)) => {
                    if package.is_empty() || task.is_empty() || task.contains('#') {
                        return Err(format!(
                            "task `{name}`: `{s}` is not a task reference (expected `<package>#<task>` or a local name)"
                        ));
                    }
                    if package == "self" {
                        return Err(format!(
                            "task `{name}`: use the bare name for a local task; `self#` is not a package"
                        ));
                    }
                    if !is_package_name(package) {
                        return Err(format!("task `{name}`: `{package}` is not a package name"));
                    }
                    validate_task_name(task).map_err(|e| format!("task `{name}`: {e}"))?;
                }
            }
            Ok(())
        }
        _ => Err(format!("task `{name}`: task references must be non-empty strings")),
    }
}

fn check_task_step(name: &str, index: usize, val: &ConfigValue) -> Result<(), String> {
    let obj = match val {
        ConfigValue::Object(_) => val,
        ConfigValue::String(_) => {
            return Err(format!(
                "task `{name}` step {index}: a command must be `{{ shell: \"...\" }}`; a bare string is a task reference only in a `tasks` list"
            ))
        }
        _ => {
            return Err(format!(
                "task `{name}` step {index}: expected `{{ shell: ... }}` or `{{ task: ... }}`"
            ))
        }
    };
    for (key, _) in object_fields(obj) {
        if !["shell", "task"].contains(&key.as_str()) {
            return Err(format!(
                "task `{name}` step {index}: unknown field `{key}` (expected `shell` or `task`)"
            ));
        }
    }
    match (obj_get(obj, "shell"), obj_get(obj, "task")) {
        (Some(ConfigValue::String(s)), None) if !s.is_empty() => Ok(()),
        (Some(_), None) => Err(format!("task `{name}` step {index}: `shell` must be a non-empty string")),
        (None, Some(raw)) => check_task_ref(name, raw),
        (None, None) => Err(format!("task `{name}` step {index}: specify `shell` or `task`")),
        (Some(_), Some(_)) => Err(format!("task `{name}` step {index}: specify only one of `shell` or `task`")),
    }
}

fn parse_glob_list_take(name: &str, field: &str, val: Option<ConfigValue>) -> Result<Vec<String>, String> {
    let items = match val {
        None => return Ok(Vec::new()),
        Some(ConfigValue::Array(items)) => items,
        Some(_) => return Err(format!("task `{name}`: `{field}` must be an array of relative globs")),
    };
    let mut out = Vec::with_capacity(items.len());
    for item in items {
        let glob = match item {
            ConfigValue::String(s) if !s.is_empty() => s,
            _ => return Err(format!("task `{name}`: `{field}` entries must be non-empty strings")),
        };
        if glob.starts_with('/') || glob.contains("..") || glob.contains('\\') {
            return Err(format!(
                "task `{name}`: `{field}` entry `{glob}` must be relative and may not contain `..`"
            ));
        }
        out.push(glob);
    }
    Ok(out)
}

fn parse_task_meta_take(name: &str, fields: &mut Vec<(String, ConfigValue)>) -> Result<TaskMeta, String> {
    let export = match take_field(fields, "export") {
        Some(ConfigValue::Bool(b)) => b,
        Some(_) => return Err(format!("task `{name}`: `export` must be a bool")),
        None => false,
    };
    let description = match take_field(fields, "description") {
        Some(ConfigValue::String(s)) if !s.is_empty() => Some(s),
        Some(_) => return Err(format!("task `{name}`: `description` must be a non-empty string")),
        None => None,
    };
    if export && description.is_none() {
        return Err(format!("task `{name}`: an exported task needs a `description`"));
    }
    let runs_in = match take_field(fields, "runs_in") {
        Some(ConfigValue::String(s)) if s == "package" => RunsIn::Package,
        Some(ConfigValue::String(s)) if s == "project" => RunsIn::Project,
        Some(_) => return Err(format!("task `{name}`: `runs_in` must be `package` or `project`")),
        None => RunsIn::Package,
    };
    let inputs = parse_glob_list_take(name, "inputs", take_field(fields, "inputs"))?;
    let outputs = parse_glob_list_take(name, "outputs", take_field(fields, "outputs"))?;
    Ok(TaskMeta { export, runs_in, description, inputs, outputs })
}

fn parse_task_ref_take(name: &str, raw: ConfigValue) -> Result<TaskRef, String> {
    match raw {
        ConfigValue::String(s) if !s.is_empty() => {
            if !s.contains('#') {
                validate_task_name(&s).map_err(|e| format!("task `{name}`: {e}"))?;
                Ok(TaskRef::Local(s))
            } else {
                TaskRef::parse(&s).map_err(|e| format!("task `{name}`: {e}"))
            }
        }
        _ => Err(format!("task `{name}`: task references must be non-empty strings")),
    }
}

fn parse_task_step_take(name: &str, index: usize, val: ConfigValue) -> Result<TaskStep, String> {
    let mut fields = match val {
        ConfigValue::Object(fields) => fields,
        ConfigValue::String(_) => {
            return Err(format!(
                "task `{name}` step {index}: a command must be `{{ shell: \"...\" }}`; a bare string is a task reference only in a `tasks` list"
            ));
        }
        _ => {
            return Err(format!(
                "task `{name}` step {index}: expected `{{ shell: ... }}` or `{{ task: ... }}`"
            ));
        }
    };
    for (key, _) in &fields {
        if !["shell", "task"].contains(&key.as_str()) {
            return Err(format!(
                "task `{name}` step {index}: unknown field `{key}` (expected `shell` or `task`)"
            ));
        }
    }
    let has_shell = has_field(&fields, "shell");
    let has_task = has_field(&fields, "task");
    match (has_shell, has_task) {
        (true, false) => match take_field(&mut fields, "shell") {
            Some(ConfigValue::String(s)) if !s.is_empty() => Ok(TaskStep::Shell(s)),
            _ => Err(format!("task `{name}` step {index}: `shell` must be a non-empty string")),
        },
        (false, true) => match take_field(&mut fields, "task") {
            Some(raw) => Ok(TaskStep::Invoke(parse_task_ref_take(name, raw)?)),
            None => Err(format!("task `{name}` step {index}: specify `shell` or `task`")),
        },
        (false, false) => Err(format!("task `{name}` step {index}: specify `shell` or `task`")),
        (true, true) => Err(format!("task `{name}` step {index}: specify only one of `shell` or `task`")),
    }
}

fn parse_task_def_take(name: &str, val: ConfigValue) -> Result<TaskDef, String> {
    match val {
        ConfigValue::Array(items) => {
            if items.is_empty() {
                return Err(format!("task `{name}`: a task list must not be empty"));
            }
            let mut refs = Vec::with_capacity(items.len());
            for item in items {
                refs.push(parse_task_ref_take(name, item)?);
            }
            Ok(TaskDef::Group {
                meta: TaskMeta::default(),
                tasks: refs,
                strategy: TaskStrategy::Serial,
                on_failure: TaskOnFailure::Stop,
            })
        }
        ConfigValue::Object(mut fields) => {
            const KEYS: &[&str] = &[
                "file", "steps", "tasks", "matrix", "export", "runs_in", "description",
                "inputs", "outputs", "strategy", "on_failure", "on-failure",
            ];
            for (key, _) in &fields {
                if !KEYS.contains(&key.as_str()) {
                    return Err(format!(
                        "task `{name}.{key}` is not a task field (expected file, steps, tasks, matrix, export, runs_in, description, inputs, outputs, strategy, or on_failure)"
                    ));
                }
            }
            let meta = parse_task_meta_take(name, &mut fields)?;
            let has_file = has_field(&fields, "file");
            let has_steps = has_field(&fields, "steps");
            let has_tasks = has_field(&fields, "tasks");
            let bodies = has_file as u8 + has_steps as u8 + has_tasks as u8;
            if bodies != 1 {
                return Err(format!(
                    "task `{name}`: specify exactly one of `file`, `steps`, or `tasks`"
                ));
            }
            if has_file {
                if has_field(&fields, "matrix")
                    || has_field(&fields, "strategy")
                    || has_field(&fields, "on_failure")
                    || has_field(&fields, "on-failure")
                {
                    return Err(format!(
                        "task `{name}`: a file task takes no `matrix` or group fields"
                    ));
                }
                let path = match take_field(&mut fields, "file") {
                    Some(ConfigValue::String(s)) if !s.is_empty() => s,
                    _ => return Err(format!("task `{name}`: `file` must be a non-empty string")),
                };
                if path.starts_with('/') || path.contains("..") || path.contains('\\') {
                    return Err(format!(
                        "task `{name}`: `file` path `{path}` must be relative to the package and may not contain `..`"
                    ));
                }
                return Ok(TaskDef::File { meta, path });
            }
            if has_steps {
                if has_field(&fields, "strategy")
                    || has_field(&fields, "on_failure")
                    || has_field(&fields, "on-failure")
                {
                    return Err(format!(
                        "task `{name}`: `steps` takes no `strategy` or `on_failure`"
                    ));
                }
                let items = match take_field(&mut fields, "steps") {
                    Some(ConfigValue::Array(items)) if !items.is_empty() => items,
                    Some(ConfigValue::Array(_)) => {
                        return Err(format!("task `{name}`: `steps` must not be empty"))
                    }
                    _ => return Err(format!("task `{name}`: `steps` must be an array")),
                };
                let mut steps = Vec::with_capacity(items.len());
                for (i, item) in items.into_iter().enumerate() {
                    steps.push(parse_task_step_take(name, i, item)?);
                }
                let matrix = match take_field(&mut fields, "matrix") {
                    Some(ConfigValue::Array(targets)) => {
                        let mut out = Vec::with_capacity(targets.len());
                        for t in targets {
                            match t {
                                ConfigValue::String(triple) if crate::oci::valid_target(&triple) => {
                                    out.push(triple)
                                }
                                _ => {
                                    return Err(format!(
                                        "task `{name}`: `matrix` entries must be arch-vendor-os-env triples"
                                    ))
                                }
                            }
                        }
                        out
                    }
                    Some(_) => {
                        return Err(format!(
                            "task `{name}`: `matrix` must be an array of target triples"
                        ))
                    }
                    None => Vec::new(),
                };
                return Ok(TaskDef::Steps { meta, steps, matrix });
            }
            if has_field(&fields, "matrix") {
                return Err(format!("task `{name}`: `matrix` applies to a `steps` task only"));
            }
            let items = match take_field(&mut fields, "tasks") {
                Some(ConfigValue::Array(items)) if !items.is_empty() => items,
                Some(ConfigValue::Array(_)) => {
                    return Err(format!("task `{name}`: `tasks` must not be empty"))
                }
                _ => return Err(format!("task `{name}`: `tasks` must be an array of task references")),
            };
            let mut refs = Vec::with_capacity(items.len());
            for item in items {
                refs.push(parse_task_ref_take(name, item)?);
            }
            let strategy = match take_field(&mut fields, "strategy") {
                Some(ConfigValue::String(s)) if s == "serial" => TaskStrategy::Serial,
                Some(ConfigValue::String(s)) if s == "parallel" => TaskStrategy::Parallel,
                Some(_) => {
                    return Err(format!("task `{name}`: `strategy` must be `serial` or `parallel`"))
                }
                None => TaskStrategy::Serial,
            };
            let on_failure = match (peek_field(&fields, "on_failure"), peek_field(&fields, "on-failure")) {
                (Some(_), Some(_)) => {
                    return Err(format!(
                        "task `{name}`: use `on_failure`, not both `on_failure` and `on-failure`"
                    ))
                }
                (Some(ConfigValue::String(s)), None) if s == "stop" => TaskOnFailure::Stop,
                (Some(ConfigValue::String(s)), None) if s == "continue" => TaskOnFailure::Continue,
                (Some(_), None) => {
                    return Err(format!("task `{name}`: `on_failure` must be `stop` or `continue`"))
                }
                (None, Some(ConfigValue::String(s))) if s == "stop" => TaskOnFailure::Stop,
                (None, Some(ConfigValue::String(s))) if s == "continue" => TaskOnFailure::Continue,
                (None, Some(_)) => {
                    return Err(format!("task `{name}`: `on-failure` must be `stop` or `continue`"))
                }
                (None, None) => TaskOnFailure::Stop,
            };
            Ok(TaskDef::Group { meta, tasks: refs, strategy, on_failure })
        }
        _ => Err(format!(
            "task `{name}`: expected a task list or a table with `file`, `steps`, or `tasks`"
        )),
    }
}

fn check_task_def(name: &str, val: &ConfigValue) -> Result<(), String> {
    match val {
        ConfigValue::Array(items) => {
            if items.is_empty() {
                return Err(format!("task `{name}`: a task list must not be empty"));
            }
            for item in items {
                check_task_ref(name, item)?;
            }
            Ok(())
        }
        ConfigValue::Object(_) => {
            const KEYS: &[&str] = &[
                "file", "steps", "tasks", "matrix", "export", "runs_in", "description",
                "inputs", "outputs", "strategy", "on_failure", "on-failure",
            ];
            for (key, _) in object_fields(val) {
                if !KEYS.contains(&key.as_str()) {
                    return Err(format!(
                        "task `{name}.{key}` is not a task field (expected file, steps, tasks, matrix, export, runs_in, description, inputs, outputs, strategy, or on_failure)"
                    ));
                }
            }
            check_task_meta(name, val)?;
            let has_file = obj_get(val, "file").is_some();
            let has_steps = obj_get(val, "steps").is_some();
            let has_tasks = obj_get(val, "tasks").is_some();
            let bodies = has_file as u8 + has_steps as u8 + has_tasks as u8;
            if bodies != 1 {
                return Err(format!(
                    "task `{name}`: specify exactly one of `file`, `steps`, or `tasks`"
                ));
            }
            if has_file {
                if obj_get(val, "matrix").is_some()
                    || obj_get(val, "strategy").is_some()
                    || obj_get(val, "on_failure").is_some()
                    || obj_get(val, "on-failure").is_some()
                {
                    return Err(format!(
                        "task `{name}`: a file task takes no `matrix` or group fields"
                    ));
                }
                let path = match obj_get(val, "file") {
                    Some(ConfigValue::String(s)) if !s.is_empty() => s.as_str(),
                    _ => return Err(format!("task `{name}`: `file` must be a non-empty string")),
                };
                if path.starts_with('/') || path.contains("..") || path.contains('\\') {
                    return Err(format!(
                        "task `{name}`: `file` path `{path}` must be relative to the package and may not contain `..`"
                    ));
                }
                return Ok(());
            }
            if has_steps {
                if obj_get(val, "strategy").is_some()
                    || obj_get(val, "on_failure").is_some()
                    || obj_get(val, "on-failure").is_some()
                {
                    return Err(format!(
                        "task `{name}`: `steps` takes no `strategy` or `on_failure`"
                    ));
                }
                let items = match obj_get(val, "steps") {
                    Some(ConfigValue::Array(items)) if !items.is_empty() => items,
                    Some(ConfigValue::Array(_)) => {
                        return Err(format!("task `{name}`: `steps` must not be empty"))
                    }
                    _ => return Err(format!("task `{name}`: `steps` must be an array")),
                };
                for (i, item) in items.iter().enumerate() {
                    check_task_step(name, i, item)?;
                }
                match obj_get(val, "matrix") {
                    Some(ConfigValue::Array(targets)) => {
                        for t in targets {
                            match t {
                                ConfigValue::String(triple) if crate::oci::valid_target(triple) => {}
                                _ => {
                                    return Err(format!(
                                        "task `{name}`: `matrix` entries must be arch-vendor-os-env triples"
                                    ))
                                }
                            }
                        }
                    }
                    Some(_) => {
                        return Err(format!(
                            "task `{name}`: `matrix` must be an array of target triples"
                        ))
                    }
                    None => {}
                }
                return Ok(());
            }
            if obj_get(val, "matrix").is_some() {
                return Err(format!("task `{name}`: `matrix` applies to a `steps` task only"));
            }
            let items = match obj_get(val, "tasks") {
                Some(ConfigValue::Array(items)) if !items.is_empty() => items,
                Some(ConfigValue::Array(_)) => {
                    return Err(format!("task `{name}`: `tasks` must not be empty"))
                }
                _ => return Err(format!("task `{name}`: `tasks` must be an array of task references")),
            };
            for item in items {
                check_task_ref(name, item)?;
            }
            match obj_get(val, "strategy") {
                Some(ConfigValue::String(s)) if s == "serial" || s == "parallel" => {}
                Some(_) => {
                    return Err(format!("task `{name}`: `strategy` must be `serial` or `parallel`"))
                }
                None => {}
            }
            match (obj_get(val, "on_failure"), obj_get(val, "on-failure")) {
                (Some(_), Some(_)) => {
                    return Err(format!(
                        "task `{name}`: use `on_failure`, not both `on_failure` and `on-failure`"
                    ))
                }
                (Some(ConfigValue::String(s)), None) if s == "stop" || s == "continue" => {}
                (Some(_), None) => {
                    return Err(format!("task `{name}`: `on_failure` must be `stop` or `continue`"))
                }
                (None, Some(ConfigValue::String(s))) if s == "stop" || s == "continue" => {}
                (None, Some(_)) => {
                    return Err(format!("task `{name}`: `on-failure` must be `stop` or `continue`"))
                }
                (None, None) => {}
            }
            Ok(())
        }
        _ => Err(format!(
            "task `{name}`: expected a task list or a table with `file`, `steps`, or `tasks`"
        )),
    }
}

fn check_string_list(field: &str, val: &ConfigValue) -> Result<(), String> {
    match val {
        ConfigValue::Array(items) => {
            for item in items {
                match item {
                    ConfigValue::String(s) if !s.is_empty() => {}
                    _ => return Err(format!("field `{field}` must hold non-empty strings")),
                }
            }
            Ok(())
        }
        _ => Err(format!("field `{field}` must be an array of strings")),
    }
}

fn check_bindgen_driver(val: &ConfigValue) -> Result<(), String> {
    let obj = match val {
        ConfigValue::Object(_) => val,
        _ => return Err("field `bindgen` must be an object".to_string()),
    };
    for (key, _) in object_fields(obj) {
        if !["headers", "include", "prefix", "skip", "case", "rename", "native_lib", "upstream", "outputs"].contains(&key.as_str()) {
            return Err(format!("field `bindgen.{key}` is not a driver field (expected `headers`, `include`, `prefix`, `skip`, `case`, `rename`, `native_lib`, `upstream`, or `outputs`)"));
        }
    }
    match obj_get(obj, "headers") {
        Some(v) => {
            check_string_list("bindgen.headers", v)?;
            if let ConfigValue::Array(items) = v
                && items.is_empty()
            {
                return Err("field `bindgen.headers` must hold at least one header".to_string());
            }
        }
        None => return Err("field `bindgen` is missing required field `headers`".to_string()),
    }
    if let Some(v) = obj_get(obj, "include") {
        check_string_list("bindgen.include", v)?;
    }
    if let Some(v) = obj_get(obj, "prefix") {
        check_string_list("bindgen.prefix", v)?;
    }
    if let Some(v) = obj_get(obj, "skip") {
        check_string_list("bindgen.skip", v)?;
    }
    match obj_get(obj, "case") {
        Some(ConfigValue::String(s)) => {
            crate::bindgen::CaseMode::parse(s)
                .map_err(|e| format!("field `bindgen.case`: {e}"))?;
        }
        Some(_) => return Err("field `bindgen.case` must be a string".to_string()),
        None => {}
    }
    if let Some(v) = obj_get(obj, "rename") {
        check_string_list("bindgen.rename", v)?;
        if let ConfigValue::Array(items) = v {
            for item in items {
                if let ConfigValue::String(item) = item {
                    crate::bindgen::parse_rename(item)
                        .map_err(|e| format!("field `bindgen.rename`: {e}"))?;
                }
            }
        }
    }
    match obj_get(obj, "native_lib") {
        Some(ConfigValue::String(s)) if !s.is_empty() => {}
        Some(_) => return Err("field `bindgen.native_lib` must be a non-empty string".to_string()),
        None => {}
    }
    match obj_get(obj, "upstream") {
        Some(ConfigValue::String(s)) => {
            if !crate::oci::valid_name(s) {
                return Err(format!("field `bindgen.upstream` `{s}` must match `[A-Za-z0-9._-]+`"));
            }
        }
        Some(_) => return Err("field `bindgen.upstream` must be a string".to_string()),
        None => {}
    }
    let entries = match obj_get(obj, "outputs") {
        Some(ConfigValue::Object(entries)) if !entries.is_empty() => entries,
        Some(ConfigValue::Object(_)) => return Err("field `bindgen.outputs` must hold at least one output".to_string()),
        Some(_) => return Err("field `bindgen.outputs` must be an object".to_string()),
        None => return Err("field `bindgen` is missing required field `outputs`".to_string()),
    };
    for (dir, decl) in entries {
        if dir.is_empty() {
            return Err("field `bindgen.outputs` holds an empty output directory".to_string());
        }
        let table = match decl {
            ConfigValue::Object(_) => decl,
            _ => return Err(format!("field `bindgen.outputs.{dir}` must be an object (`{{ title = ... }}`)")),
        };
        for (key, _) in object_fields(table) {
            if !["title", "target"].contains(&key.as_str()) {
                return Err(format!("field `bindgen.outputs.{dir}.{key}` is not an output field (expected `title` or `target`)"));
            }
        }
        match obj_get(table, "title") {
            Some(ConfigValue::String(s)) if crate::oci::valid_title(s) => {}
            _ => return Err(format!("field `bindgen.outputs.{dir}.title` must be a plain filename")),
        }
        match obj_get(table, "target") {
            Some(ConfigValue::String(s)) if crate::oci::valid_target(s) => {}
            Some(_) => return Err(format!("field `bindgen.outputs.{dir}.target` must be an arch-vendor-os-env triple")),
            None => {}
        }
    }
    Ok(())
}

fn parse_string_list_take(field: &str, val: ConfigValue) -> Result<Vec<String>, String> {
    match val {
        ConfigValue::Array(items) => {
            let mut out = Vec::with_capacity(items.len());
            for item in items {
                match item {
                    ConfigValue::String(s) if !s.is_empty() => out.push(s),
                    _ => return Err(format!("field `{field}` must hold non-empty strings")),
                }
            }
            Ok(out)
        }
        _ => Err(format!("field `{field}` must be an array of strings")),
    }
}

fn parse_bindgen_driver_take(val: ConfigValue) -> Result<BindgenDriver, String> {
    let ConfigValue::Object(mut fields) = val else {
        return Err("field `bindgen` must be an object".to_string());
    };
    for (key, _) in &fields {
        if !["headers", "include", "prefix", "skip", "case", "rename", "native_lib", "upstream", "outputs"].contains(&key.as_str()) {
            return Err(format!("field `bindgen.{key}` is not a driver field (expected `headers`, `include`, `prefix`, `skip`, `case`, `rename`, `native_lib`, `upstream`, or `outputs`)"));
        }
    }
    let headers = match take_field(&mut fields, "headers") {
        Some(v) => parse_string_list_take("bindgen.headers", v)?,
        None => return Err("field `bindgen` is missing required field `headers`".to_string()),
    };
    if headers.is_empty() {
        return Err("field `bindgen.headers` must hold at least one header".to_string());
    }
    let include = match take_field(&mut fields, "include") {
        Some(v) => parse_string_list_take("bindgen.include", v)?,
        None => Vec::new(),
    };
    let prefix = match take_field(&mut fields, "prefix") {
        Some(v) => parse_string_list_take("bindgen.prefix", v)?,
        None => Vec::new(),
    };
    let skip = match take_field(&mut fields, "skip") {
        Some(v) => parse_string_list_take("bindgen.skip", v)?,
        None => Vec::new(),
    };
    let case = match take_field(&mut fields, "case") {
        Some(ConfigValue::String(s)) => {
            crate::bindgen::CaseMode::parse(&s)
                .map_err(|e| format!("field `bindgen.case`: {e}"))?;
            Some(s)
        }
        Some(_) => return Err("field `bindgen.case` must be a string".to_string()),
        None => None,
    };
    let rename = match take_field(&mut fields, "rename") {
        Some(v) => {
            let items = parse_string_list_take("bindgen.rename", v)?;
            for item in &items {
                crate::bindgen::parse_rename(item)
                    .map_err(|e| format!("field `bindgen.rename`: {e}"))?;
            }
            items
        }
        None => Vec::new(),
    };
    let native_lib = match take_field(&mut fields, "native_lib") {
        Some(ConfigValue::String(s)) if !s.is_empty() => Some(s),
        Some(_) => return Err("field `bindgen.native_lib` must be a non-empty string".to_string()),
        None => None,
    };
    let upstream = match take_field(&mut fields, "upstream") {
        Some(ConfigValue::String(s)) => {
            if !crate::oci::valid_name(&s) {
                return Err(format!("field `bindgen.upstream` `{s}` must match `[A-Za-z0-9._-]+`"));
            }
            Some(s)
        }
        Some(_) => return Err("field `bindgen.upstream` must be a string".to_string()),
        None => None,
    };
    let entries = match take_field(&mut fields, "outputs") {
        Some(ConfigValue::Object(entries)) if !entries.is_empty() => entries,
        Some(ConfigValue::Object(_)) => return Err("field `bindgen.outputs` must hold at least one output".to_string()),
        Some(_) => return Err("field `bindgen.outputs` must be an object".to_string()),
        None => return Err("field `bindgen` is missing required field `outputs`".to_string()),
    };
    let mut outputs = BTreeMap::new();
    for (dir, decl) in entries {
        if dir.is_empty() {
            return Err("field `bindgen.outputs` holds an empty output directory".to_string());
        }
        let ConfigValue::Object(mut table) = decl else {
            return Err(format!("field `bindgen.outputs.{dir}` must be an object (`{{ title = ... }}`)"));
        };
        for (key, _) in &table {
            if !["title", "target"].contains(&key.as_str()) {
                return Err(format!("field `bindgen.outputs.{dir}.{key}` is not an output field (expected `title` or `target`)"));
            }
        }
        let title = match take_field(&mut table, "title") {
            Some(ConfigValue::String(s)) if crate::oci::valid_title(&s) => s,
            _ => return Err(format!("field `bindgen.outputs.{dir}.title` must be a plain filename")),
        };
        let target = match take_field(&mut table, "target") {
            Some(ConfigValue::String(s)) if crate::oci::valid_target(&s) => Some(s),
            Some(_) => return Err(format!("field `bindgen.outputs.{dir}.target` must be an arch-vendor-os-env triple")),
            None => None,
        };
        outputs.insert(dir, BindgenOutputDecl { title, target });
    }
    Ok(BindgenDriver { headers, include, prefix, skip, case, rename, native_lib, upstream, outputs })
}

const MAX_KEYWORDS: usize = 12;
const MAX_KEYWORD_LEN: usize = 24;

fn check_permission_perm(s: &str) -> Result<(), String> {
    use std::str::FromStr;
    crate::capabilities::Capability::from_str(s)
        .map(|_| ())
        .map_err(|e| format!("invalid permission `{s}`: {e}"))
}

fn parse_permission_item(item: ConfigValue) -> Result<PermissionDecl, String> {
    match item {
        ConfigValue::String(s) => {
            check_permission_perm(&s)?;
            Ok(PermissionDecl { perm: s, reason: None })
        }
        ConfigValue::Object(mut fields) => {
            let perm = match take_field(&mut fields, "perm") {
                Some(ConfigValue::String(s)) => s,
                Some(_) => return Err("field `permissions[].perm` must be a string".to_string()),
                None => return Err("permission entry is missing required field `perm`".to_string()),
            };
            check_permission_perm(&perm)?;
            let reason = match take_field(&mut fields, "reason") {
                Some(ConfigValue::String(s)) => Some(s),
                Some(_) => return Err("field `permissions[].reason` must be a string".to_string()),
                None => None,
            };
            Ok(PermissionDecl { perm, reason })
        }
        _ => Err("field `permissions` must be strings or `{ perm, reason }` tables".to_string()),
    }
}

fn parse_allowed_item(item: ConfigValue) -> Result<PermissionDecl, String> {
    match item {
        ConfigValue::String(s) => {
            check_permission_perm(&s)?;
            Ok(PermissionDecl { perm: s, reason: None })
        }
        _ => Err("field `permissions.allowed` must be strings".to_string()),
    }
}

fn check_keyword(word: &str) -> Result<(), String> {
    if word.is_empty() {
        return Err("keyword must not be empty".to_string());
    }
    if word.len() > MAX_KEYWORD_LEN {
        return Err(format!("keyword `{word}` exceeds {MAX_KEYWORD_LEN} characters"));
    }
    if !word
        .bytes()
        .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
    {
        return Err(format!(
            "keyword `{word}` must use lowercase letters, digits, and hyphens only"
        ));
    }
    Ok(())
}

fn parse_members(val: ConfigValue) -> Result<Vec<String>, String> {
    match val {
        ConfigValue::Array(items) => {
            let mut members = Vec::new();
            for item in items {
                match item {
                    ConfigValue::String(s) => members.push(s),
                    _ => return Err("workspace `members` must be strings".to_string()),
                }
            }
            Ok(members)
        }
        _ => Err("workspace field `members` must be an array".to_string()),
    }
}

fn check_registry_table(val: &ConfigValue) -> Result<(), String> {
    let obj = match val {
        ConfigValue::Object(_) => val,
        _ => return Err("registry must be an object".to_string()),
    };
    match obj_get(obj, "url") {
        Some(ConfigValue::String(_)) => {}
        Some(_) => return Err("registry field `url` must be a string".to_string()),
        None => return Err("registry is missing required field `url`".to_string()),
    }
    match obj_get(obj, "token_env") {
        Some(ConfigValue::String(_)) | None => {}
        Some(_) => return Err("registry field `token_env` must be a string".to_string()),
    }
    match obj_get(obj, "ca_cert") {
        Some(ConfigValue::String(_)) | None => {}
        Some(_) => return Err("registry field `ca_cert` must be a string".to_string()),
    }
    Ok(())
}

fn parse_registry_table_take(val: ConfigValue) -> Result<RegistryConfig, String> {
    let ConfigValue::Object(mut fields) = val else {
        return Err("registry must be an object".to_string());
    };
    let url = match take_field(&mut fields, "url") {
        Some(ConfigValue::String(s)) => s,
        Some(_) => return Err("registry field `url` must be a string".to_string()),
        None => return Err("registry is missing required field `url`".to_string()),
    };
    let token_env = match take_field(&mut fields, "token_env") {
        Some(ConfigValue::String(s)) => Some(s),
        Some(_) => return Err("registry field `token_env` must be a string".to_string()),
        None => None,
    };
    let ca_cert = match take_field(&mut fields, "ca_cert") {
        Some(ConfigValue::String(s)) => Some(s),
        Some(_) => return Err("registry field `ca_cert` must be a string".to_string()),
        None => None,
    };
    Ok(RegistryConfig { url, token_env, ca_cert })
}

fn parse_entries(val: ConfigValue) -> Result<Entries, String> {
    let ConfigValue::Object(mut fields) = val else {
        return Err("field `entries` must be an object".to_string());
    };
    let main = match take_field(&mut fields, "main") {
        Some(ConfigValue::String(s)) => s,
        Some(_) => return Err("field `entries.main` must be a string".to_string()),
        None => DEFAULT_ENTRY.to_string(),
    };
    let opt_entry = |fields: &mut Vec<(String, ConfigValue)>, key: &str| match take_field(fields, key) {
        Some(ConfigValue::String(s)) => Ok(Some(s)),
        Some(_) => Err(format!("field `entries.{key}` must be a string")),
        None => Ok(None),
    };
    let lib = opt_entry(&mut fields, "lib")?;
    let cabi = opt_entry(&mut fields, "cabi")?;
    let docs = opt_entry(&mut fields, "docs")?;
    let mut bins = BTreeMap::new();
    match take_field(&mut fields, "bins") {
        Some(ConfigValue::Object(items)) => {
            for (k, v) in items {
                match v {
                    ConfigValue::String(s) => {
                        bins.insert(k, s);
                    }
                    _ => return Err(format!("field `entries.bins.{k}` must be a string")),
                }
            }
        }
        Some(_) => return Err("field `entries.bins` must be an object".to_string()),
        None => {}
    }
    Ok(Entries { main, lib, cabi, docs, bins })
}

fn parse_lto_mode(value: &str) -> Option<LtoMode> {
    match value {
        "off" => Some(LtoMode::Off),
        "thin" => Some(LtoMode::Thin),
        "fat" => Some(LtoMode::Fat),
        _ => None,
    }
}

fn parse_prefer(value: &str) -> Option<NativePrefer> {
    match value {
        "none" | "auto" => Some(NativePrefer::None),
        "system" => Some(NativePrefer::System),
        "bundled" => Some(NativePrefer::Bundled),
        _ => None,
    }
}

fn positive_usize(value: Option<&ConfigValue>) -> Option<usize> {
    match value {
        Some(ConfigValue::Int(n)) if *n > 0 => usize::try_from(*n).ok(),
        _ => None,
    }
}

fn nonnegative_u64(value: Option<&ConfigValue>) -> Option<u64> {
    match value {
        Some(ConfigValue::Int(n)) if *n >= 0 => u64::try_from(*n).ok(),
        _ => None,
    }
}

fn diagnose_profiles(value: &ConfigValue) -> Vec<String> {
    let fields = match value {
        ConfigValue::Object(fields) => fields,
        _ => return vec!["field 'profiles' must be an object".to_string()],
    };
    let mut out = Vec::new();
    for (name, body) in fields {
        if !PROFILE_NAMES.contains(&name.as_str()) {
            out.push(format!(
                "unknown profile '{name}' in 'profiles'; expected one of {}",
                PROFILE_NAMES.join(", ")
            ));
            continue;
        }
        let entries = match body {
            ConfigValue::Object(entries) => entries,
            _ => {
                out.push(format!("profiles.{name}: expected an object"));
                continue;
            }
        };
        for (key, val) in entries {
            if !PROFILE_KEYS.contains(&key.as_str()) {
                out.push(format!(
                    "profiles.{name}: unknown key '{key}'; expected one of {}",
                    PROFILE_KEYS.join(", ")
                ));
                continue;
            }
            let path = format!("profiles.{name}.{key}");
            match key.as_str() {
                "lto" => {
                    if !matches!(val, ConfigValue::String(s) if parse_lto_mode(s).is_some()) {
                        out.push(format!("{path}: expected 'off', 'thin', or 'fat'"));
                    }
                }
                "opt_level" => {
                    if !matches!(val, ConfigValue::Int(0 | 1)) {
                        out.push(format!("{path}: expected 0 or 1"));
                    }
                }
                "debug" => {
                    if !matches!(val, ConfigValue::Bool(_)) {
                        out.push(format!("{path}: expected a boolean"));
                    }
                }
                "jobs" => {
                    if !matches!(val, ConfigValue::Int(n) if *n > 0) {
                        out.push(format!("{path}: expected a positive integer"));
                    }
                }
                "memory_cap" => {
                    if !matches!(val, ConfigValue::Int(n) if *n >= 0) {
                        out.push(format!("{path}: expected a non-negative integer"));
                    }
                }
                "native_prefer" => {
                    if !matches!(val, ConfigValue::String(s) if parse_prefer(s).is_some()) {
                        out.push(format!("{path}: expected 'none', 'system', or 'bundled'"));
                    }
                }
                "diagnostics" => {
                    let diag_entries = match val {
                        ConfigValue::Object(entries) => entries,
                        _ => {
                            out.push(format!("{path}: expected an object"));
                            continue;
                        }
                    };
                    for (diag_key, diag_val) in diag_entries {
                        if !DIAGNOSTICS_KEYS.contains(&diag_key.as_str()) {
                            out.push(format!(
                                "profiles.{name}.diagnostics: unknown key '{diag_key}'; expected one of {}",
                                DIAGNOSTICS_KEYS.join(", ")
                            ));
                            continue;
                        }
                        let diag_path = format!("profiles.{name}.diagnostics.{diag_key}");
                        match diag_key.as_str() {
                            "backtrace" => {
                                if !matches!(
                                    diag_val,
                                    ConfigValue::String(s) if BacktraceMode::from_str(s).is_some()
                                ) {
                                    out.push(format!(
                                        "{diag_path}: expected 'off', 'auto', 'on', or 'full'"
                                    ));
                                }
                            }
                            "max_frames" | "max_frames_full" => {
                                if !matches!(diag_val, ConfigValue::Int(n) if *n > 0) {
                                    out.push(format!("{diag_path}: expected a positive integer"));
                                }
                            }
                            _ => {}
                        }
                    }
                }
                _ => {}
            }
        }
    }
    out
}

fn parse_profile_settings(value: &ConfigValue) -> Result<ProfileSettings, String> {
    let lto = match obj_get(value, "lto") {
        Some(ConfigValue::String(s)) => parse_lto_mode(s),
        _ => None,
    };
    let opt_level = match obj_get(value, "opt_level") {
        Some(ConfigValue::Int(n)) => u8::try_from(*n).ok(),
        _ => None,
    };
    let debug = match obj_get(value, "debug") {
        Some(ConfigValue::Bool(b)) => Some(*b),
        _ => None,
    };
    let native_prefer = match obj_get(value, "native_prefer") {
        Some(ConfigValue::String(s)) => parse_prefer(s),
        _ => None,
    };
    let diagnostics = match obj_get(value, "diagnostics") {
        Some(d) => Some(DiagnosticsSettings {
            backtrace: match obj_get(d, "backtrace") {
                Some(ConfigValue::String(s)) => BacktraceMode::from_str(s),
                _ => None,
            },
            max_frames: positive_usize(obj_get(d, "max_frames")),
            max_frames_full: positive_usize(obj_get(d, "max_frames_full")),
        }),
        None => None,
    };
    Ok(ProfileSettings {
        lto,
        opt_level,
        debug,
        jobs: positive_usize(obj_get(value, "jobs")),
        memory_cap: nonnegative_u64(obj_get(value, "memory_cap")),
        native_prefer,
        diagnostics,
    })
}

fn parse_profiles(value: ConfigValue) -> Result<Profiles, String> {
    if let Some(msg) = diagnose_profiles(&value).into_iter().next() {
        return Err(msg);
    }
    let fields = match value {
        ConfigValue::Object(fields) => fields,
        _ => return Err("field 'profiles' must be an object".to_string()),
    };
    let mut profiles = Profiles::default();
    for (name, body) in fields {
        let settings = parse_profile_settings(&body)?;
        if name == "default" {
            profiles.default = settings;
        } else {
            profiles.modes.insert(name, settings);
        }
    }
    Ok(profiles)
}

pub fn parse_manifest_for_publish(
    text: &str,
) -> Result<(Option<ProjectConfig>, Option<WorkspaceConfig>), String> {
    parse_manifest_with(text, ConfigTarget::host())
}

pub fn parse_manifest_for_triple(
    text: &str,
    triple: Option<&str>,
) -> Result<(Option<ProjectConfig>, Option<WorkspaceConfig>), String> {
    match triple {
        Some(triple) => {
            let target = ConfigTarget::from_triple(triple)
                .ok_or_else(|| format!("unsupported target `{triple}`"))?;
            parse_manifest_with(text, target)
        }
        None => parse_manifest(text),
    }
}

pub fn parse_manifest_with_target(
    text: &str,
    target: ConfigTarget,
) -> Result<(Option<ProjectConfig>, Option<WorkspaceConfig>), String> {
    parse_manifest_with(text, target)
}

pub(crate) fn parse_manifest(text: &str) -> Result<(Option<ProjectConfig>, Option<WorkspaceConfig>), String> {
    parse_manifest_with(text, crate::config::evaluation_target())
}

pub fn parse_tasks_for_target(
    text: &str,
    target: ConfigTarget,
) -> Result<BTreeMap<String, TaskDef>, String> {
    let (project, _) = parse_manifest_with(text, target)?;
    Ok(project.map(|p| p.tasks).unwrap_or_default())
}

pub(crate) fn parse_manifest_with(
    text: &str,
    target: ConfigTarget,
) -> Result<(Option<ProjectConfig>, Option<WorkspaceConfig>), String> {
    let root = eval_config_text_with(text, target)?;
    let mut top_fields = match root {
        ConfigValue::Object(fields) => fields,
        _ => return Err("configuration `export default` must be an object".to_string()),
    };
    let project = match take_field(&mut top_fields, "project") {
        Some(p) => {
            let mut obj = match p {
                ConfigValue::Object(fields) => fields,
                _ => return Err("field `project` must be an object".to_string()),
            };
            let name = req_str(&mut obj, "name")?;
            let version = req_str(&mut obj, "version")?;
            if peek_field(&obj, "entry").is_some() {
                return Err("`entry` was removed, use `entries.main`".to_string());
            }
            if peek_field(&obj, "edition").is_some() {
                return Err("`edition` was removed, engine range only".to_string());
            }
            let engine = opt_str(&mut obj, "engine", "")?;
            let description = opt_str(&mut obj, "description", "")?;
            let targets = match take_field(&mut obj, "targets") {
                Some(ConfigValue::Array(items)) => {
                    let mut targets = Vec::with_capacity(items.len());
                    for item in items {
                        match item {
                            ConfigValue::String(triple) => {
                                sysroot::target::Target::parse(&triple).map_err(|e| {
                                    format!("field `project.targets`: {e}")
                                })?;
                                targets.push(triple);
                            }
                            _ => {
                                return Err(
                                    "field `project.targets` must be an array of strings"
                                        .to_string(),
                                );
                            }
                        }
                    }
                    targets
                }
                Some(_) => {
                    return Err("field `project.targets` must be an array of strings".to_string());
                }
                None => Vec::new(),
            };
            let capabilities = match take_field(&mut top_fields, "capabilities") {
                Some(ConfigValue::Array(items)) => {
                    let mut capabilities = Vec::with_capacity(items.len());
                    for item in items {
                        match item {
                            ConfigValue::String(name) => {
                                name.parse::<sysroot::target::Capability>()
                                    .map_err(|e| format!("field `capabilities`: {e}"))?;
                                capabilities.push(name);
                            }
                            _ => {
                                return Err(
                                    "field `capabilities` must be an array of strings".to_string(),
                                );
                            }
                        }
                    }
                    capabilities
                }
                Some(_) => {
                    return Err("field `capabilities` must be an array of strings".to_string());
                }
                None => Vec::new(),
            };
            if peek_field(&top_fields, "entry").is_some() {
                return Err("`entry` was removed, use `entries.main`".to_string());
            }
            if peek_field(&top_fields, "edition").is_some() {
                return Err("`edition` was removed, engine range only".to_string());
            }
            let entries = match take_field(&mut top_fields, "entries") {
                None => Entries::default(),
                Some(v) => parse_entries(v)?,
            };
            let mut dependencies = BTreeMap::new();
            if let Some(deps) = take_field(&mut top_fields, "dependencies") {
                match deps {
                    ConfigValue::Object(entries) => {
                        for (k, v) in entries {
                            let spec = parse_dependency_take(&k, v)?;
                            dependencies.insert(k, spec);
                        }
                    }
                    _ => return Err("field `dependencies` must be an object".to_string()),
                }
            }
            let permissions = match take_field(&mut top_fields, "permissions") {
                Some(ConfigValue::Array(items)) => {
                    let mut allowed = Vec::new();
                    for item in items {
                        allowed.push(parse_permission_item(item)?);
                    }
                    Some(allowed)
                }
                Some(p) => match take_field_value(p, "allowed") {
                    Some(ConfigValue::Array(items)) => {
                        let mut allowed = Vec::new();
                        for item in items {
                            allowed.push(parse_allowed_item(item)?);
                        }
                        Some(allowed)
                    }
                    Some(_) => {
                        return Err("field `permissions.allowed` must be an array".to_string());
                    }
                    None => Some(Vec::new()),
                },
                None => None,
            };
            let keywords = match take_field(&mut top_fields, "keywords") {
                Some(ConfigValue::Array(items)) => {
                    let mut words = Vec::new();
                    for item in items {
                        match item {
                            ConfigValue::String(s) => {
                                check_keyword(&s).map_err(|m| format!("field `keywords`: {m}"))?;
                                words.push(s);
                            }
                            _ => return Err("field `keywords` must be strings".to_string()),
                        }
                    }
                    if words.len() > MAX_KEYWORDS {
                        return Err(format!(
                            "field `keywords` holds {} entries, at most {MAX_KEYWORDS} allowed",
                            words.len()
                        ));
                    }
                    words
                }
                Some(_) => return Err("field `keywords` must be an array".to_string()),
                None => Vec::new(),
            };
            let registry = match take_field(&mut top_fields, "registry") {
                Some(r) => Some(parse_registry_table_take(r)?),
                None => None,
            };
            let mut registries: BTreeMap<String, RegistryConfig> = BTreeMap::new();
            match take_field(&mut top_fields, "registries") {
                Some(ConfigValue::Object(entries)) => {
                    for (scope, table) in entries {
                        if scope.is_empty() {
                            return Err("empty scope in `registries`".to_string());
                        }
                        if registries.contains_key(&scope) {
                            return Err(format!("duplicate registry scope `{scope}`"));
                        }
                        let cfg = parse_registry_table_take(table)?;
                        registries.insert(scope, cfg);
                    }
                }
                Some(_) => return Err("field `registries` must be an object".to_string()),
                None => {}
            }
            let artifacts = match take_field(&mut top_fields, "artifacts") {
                Some(v) => parse_artifact_decl(&v)?,
                None => None,
            };
            let rust_bridge_artifacts = match take_field(&mut top_fields, "rustBridgeArtifacts") {
                Some(v) => parse_artifact_decl(&v)
                    .map_err(|e| format!("field `rustBridgeArtifacts`: {e}"))?,
                None => None,
            };
            let shims = match take_field(&mut top_fields, "shims") {
                Some(ConfigValue::String(s)) => {
                    if s.is_empty() {
                        return Err("field `shims` must not be empty".to_string());
                    }
                    Some(s)
                }
                Some(_) => return Err("field `shims` must be a string".to_string()),
                None => None,
            };
            for (dep_name, spec) in &dependencies {
                if let DependencySpec::Native { from: Some(title), .. } = spec
                    && artifacts.is_none()
                {
                    return Err(format!("dependency `{dep_name}`: `from: \"{title}\"` names a title in the package's own `artifacts` image (declare `artifacts: \"host/org/repo\"` first)"));
                }
            }
            let mut native_pins = BTreeMap::new();
            match take_field(&mut top_fields, "native") {
                Some(ConfigValue::Object(entries)) => {
                    for (k, v) in entries {
                        let pin = parse_native_pin_take(&k, v)?;
                        native_pins.insert(k, pin);
                    }
                }
                Some(_) => return Err("field `native` must be an object".to_string()),
                None => {}
            }
            let patch = match take_field(&mut top_fields, "patch") {
                Some(v) => Some(parse_patch(v)?),
                None => None,
            };
            let mut tasks = BTreeMap::new();
            match take_field(&mut top_fields, "tasks") {
                Some(ConfigValue::Object(entries)) => {
                    for (k, v) in entries {
                        if k == "bindgen" {
                            return Err("task `bindgen` is reserved for the bindgen driver (declare `bindgen: { ... }` instead)".to_string());
                        }
                        let def = parse_task_def_take(&k, v)?;
                        tasks.insert(k, def);
                    }
                }
                Some(_) => return Err("field `tasks` must be an object".to_string()),
                None => {}
            }
            let bindgen = match take_field(&mut top_fields, "bindgen") {
                Some(v) => Some(parse_bindgen_driver_take(v)?),
                None => None,
            };
            let license = match take_field(&mut top_fields, "license") {
                Some(ConfigValue::String(s)) => {
                    if !crate::license::is_known_spdx(&s) {
                        return Err(format!(
                            "field `license` `{s}` is not a known SPDX id (expected one of {})",
                            crate::license::KNOWN_SPDX.join(", ")
                        ));
                    }
                    Some(s)
                }
                Some(_) => return Err("field `license` must be a string".to_string()),
                None => None,
            };
            let profiles = match take_field(&mut top_fields, "profiles") {
                Some(v) => parse_profiles(v)?,
                None => Profiles::default(),
            };
            Some(ProjectConfig {
                name,
                version,
                description,
                engine,
                targets,
                capabilities,
                entries,
                registry,
                registries,
                dependencies,
                permissions,
                keywords,
                artifacts,
                rust_bridge_artifacts,
                shims,
                license,
                native_pins,
                patch,
                tasks,
                bindgen,
                profiles,
            })
        }
        None => None,
    };
    let workspace = match take_field(&mut top_fields, "workspace") {
        Some(w) => {
            let members = match take_field_value(w, "members") {
                Some(m) => parse_members(m)?,
                None => Vec::new(),
            };
            Some(WorkspaceConfig { members })
        }
        None => None,
    };
    Ok((project, workspace))
}

#[cfg(test)]
fn parse_config(text: &str) -> Result<ProjectConfig, String> {
    parse_config_with(text, crate::config::evaluation_target())
}

#[cfg(test)]
fn parse_config_with(text: &str, target: ConfigTarget) -> Result<ProjectConfig, String> {
    match parse_manifest_with(text, target)? {
        (Some(config), _) => Ok(config),
        (None, _) => Err("missing `project` object".to_string()),
    }
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ManifestIssue {
    pub line: usize,
    pub error: bool,
    pub code: Code,
    pub message: String,
}

const PROJECT_KEYS: &[&str] = &["name", "version", "description", "engine", "targets"];
const ENTRIES_KEYS: &[&str] = &["main", "lib", "cabi", "docs", "bins"];
const REGISTRY_KEYS: &[&str] = &["url", "token_env", "ca_cert"];
const WORKSPACE_KEYS: &[&str] = &["members"];
const DEP_KEYS: &[&str] = &["path", "git", "rev", "tag", "branch", "version", "url", "checksum", "native", "system", "from", "link", "alias", "rust", "registry", "features", "default_features", "default-features", "package", "monomorphs", "async", "main_class", "opaquePaths", "opaqueConstructors", "opaqueMethods"];
const TOP_LEVEL_KEYS: &[&str] = &["project", "entries", "dependencies", "permissions", "keywords", "registry", "registries", "workspace", "artifacts", "rustBridgeArtifacts", "shims", "native", "patch", "tasks", "bindgen", "license", "capabilities", "profiles"];
pub(crate) const PROFILE_NAMES: &[&str] = &["default", "dev", "debug", "release", "bench", "test", "run", "check", "repl"];
const PROFILE_KEYS: &[&str] = &["lto", "opt_level", "debug", "jobs", "memory_cap", "native_prefer", "diagnostics"];
const DIAGNOSTICS_KEYS: &[&str] = &["backtrace", "max_frames", "max_frames_full"];

fn span_line(text: &str, offset: u32) -> usize {
    let off = (offset as usize).min(text.len());
    text[..off].bytes().filter(|&b| b == b'\n').count()
}

fn is_version_shape(version: &str) -> bool {
    let parts: Vec<&str> = version.split('.').collect();
    parts.len() == 3
        && parts
            .iter()
            .all(|p| !p.is_empty() && p.chars().all(|c| c.is_ascii_digit()))
}

pub fn manifest_to_rnx(manifest: &Manifest) -> String {
    manifest_to_rnx_inner(manifest, false)
}

pub fn manifest_to_rnx_for_publish(manifest: &Manifest) -> String {
    manifest_to_rnx_inner(manifest, true)
}

fn manifest_to_rnx_inner(manifest: &Manifest, strip_aux: bool) -> String {
    let mut out = String::from("export default {\n");
    if let Some(p) = &manifest.project {
        let mut fields = vec![
            format!("name: {}", crate::deplock::rnx_string(&p.name)),
            format!("version: {}", crate::deplock::rnx_string(&p.version)),
        ];
        if !p.engine.is_empty() {
            fields.push(format!("engine: {}", crate::deplock::rnx_string(&p.engine)));
        }
        if !p.description.is_empty() {
            fields.push(format!("description: {}", crate::deplock::rnx_string(&p.description)));
        }
        if !p.targets.is_empty() {
            let targets: Vec<String> = p
                .targets
                .iter()
                .map(|triple| crate::deplock::rnx_string(triple))
                .collect();
            fields.push(format!("targets: [{}]", targets.join(", ")));
        }
        out.push_str("    project: {\n");
        for (i, f) in fields.iter().enumerate() {
            out.push_str("        ");
            out.push_str(f);
            if i + 1 < fields.len() {
                out.push(',');
            }
            out.push('\n');
        }
        out.push_str("    },\n");
        let e = &p.entries;
        let mut efields: Vec<String> = Vec::new();
        if e.main != DEFAULT_ENTRY {
            efields.push(format!("main: {}", crate::deplock::rnx_string(&e.main)));
        }
        if let Some(l) = &e.lib {
            efields.push(format!("lib: {}", crate::deplock::rnx_string(l)));
        }
        if let Some(c) = &e.cabi {
            efields.push(format!("cabi: {}", crate::deplock::rnx_string(c)));
        }
        if let Some(d) = &e.docs {
            efields.push(format!("docs: {}", crate::deplock::rnx_string(d)));
        }
        if !e.bins.is_empty() {
            let mut names: Vec<&String> = e.bins.keys().collect();
            names.sort();
            let inner: Vec<String> = names
                .iter()
                .map(|k| {
                    let key: std::borrow::Cow<'_, str> = if is_ident_key(k) {
                        std::borrow::Cow::Borrowed(k.as_str())
                    } else {
                        std::borrow::Cow::Owned(crate::deplock::rnx_string(k))
                    };
                    format!("{key}: {}", crate::deplock::rnx_string(&e.bins[*k]))
                })
                .collect();
            efields.push(format!("bins: {{ {} }}", inner.join(", ")));
        }
        if !efields.is_empty() {
            out.push_str("    entries: {\n");
            for (i, f) in efields.iter().enumerate() {
                out.push_str("        ");
                out.push_str(f);
                if i + 1 < efields.len() {
                    out.push(',');
                }
                out.push('\n');
            }
            out.push_str("    },\n");
        }
    }
    if let Some(p) = &manifest.project {
        if !p.capabilities.is_empty() {
            out.push_str("    capabilities: [");
            for (i, capability) in p.capabilities.iter().enumerate() {
                if i > 0 {
                    out.push_str(", ");
                }
                out.push_str(&crate::deplock::rnx_string(capability));
            }
            out.push_str("],\n");
        }
        if !p.dependencies.is_empty() {
            out.push_str("    dependencies: {\n");
            let mut deps: Vec<(&String, &DependencySpec)> = p.dependencies.iter().collect();
            deps.sort_by(|a, b| a.0.cmp(b.0));
            let quote_all = deps.iter().any(|(k, _)| !is_ident_key(k));
            for (i, (k, v)) in deps.iter().enumerate() {
                let key: std::borrow::Cow<'_, str> = if quote_all || !is_ident_key(k) {
                    std::borrow::Cow::Owned(crate::deplock::rnx_string(k))
                } else {
                    std::borrow::Cow::Borrowed(k.as_str())
                };
                out.push_str(&format!("        {key}: {}", dep_to_rnx(v)));
                if i + 1 < deps.len() {
                    out.push(',');
                }
                out.push('\n');
            }
            out.push_str("    },\n");
        }
        if let Some(allowed) = &p.permissions {
            out.push_str("    permissions: [");
            for (i, decl) in allowed.iter().enumerate() {
                if i > 0 {
                    out.push_str(", ");
                }
                match &decl.reason {
                    Some(r) => out.push_str(&format!(
                        "{{ perm: {}, reason: {} }}",
                        crate::deplock::rnx_string(&decl.perm),
                        crate::deplock::rnx_string(r)
                    )),
                    None => out.push_str(&crate::deplock::rnx_string(&decl.perm)),
                }
            }
            out.push_str("],\n");
        }
        if !p.keywords.is_empty() {
            out.push_str("    keywords: [");
            for (i, k) in p.keywords.iter().enumerate() {
                if i > 0 {
                    out.push_str(", ");
                }
                out.push_str(&crate::deplock::rnx_string(k));
            }
            out.push_str("],\n");
        }
    }
    if let Some(p) = &manifest.project {
        if let Some(r) = &p.registry {
            out.push_str("    registry: {\n");
            let mut fields =
                vec![format!("url: {}", crate::deplock::rnx_string(&r.url))];
            if let Some(t) = &r.token_env {
                fields.push(format!("token_env: {}", crate::deplock::rnx_string(t)));
            }
            if let Some(c) = &r.ca_cert {
                fields.push(format!("ca_cert: {}", crate::deplock::rnx_string(c)));
            }
            for (i, f) in fields.iter().enumerate() {
                out.push_str("        ");
                out.push_str(f);
                if i + 1 < fields.len() {
                    out.push(',');
                }
                out.push('\n');
            }
            out.push_str("    },\n");
        }
        if !p.registries.is_empty() {
            out.push_str("    registries: {\n");
            let mut scopes: Vec<(&String, &RegistryConfig)> = p.registries.iter().collect();
            scopes.sort_by(|a, b| a.0.cmp(b.0));
            for (i, (scope, r)) in scopes.iter().enumerate() {
                out.push_str(&format!("        {}: {{\n", crate::deplock::rnx_string(scope)));
                let mut fields =
                    vec![format!("url: {}", crate::deplock::rnx_string(&r.url))];
                if let Some(t) = &r.token_env {
                    fields.push(format!("token_env: {}", crate::deplock::rnx_string(t)));
                }
                if let Some(c) = &r.ca_cert {
                    fields.push(format!("ca_cert: {}", crate::deplock::rnx_string(c)));
                }
                for (j, f) in fields.iter().enumerate() {
                    out.push_str("            ");
                    out.push_str(f);
                    if j + 1 < fields.len() {
                        out.push(',');
                    }
                    out.push('\n');
                }
                out.push_str("        }");
                if i + 1 < scopes.len() {
                    out.push(',');
                }
                out.push('\n');
            }
            out.push_str("    },\n");
        }
        if let Some(a) = &p.artifacts {
            out.push_str(&format!("    artifacts: {},\n", crate::deplock::rnx_string(a)));
        }
        if let Some(a) = &p.rust_bridge_artifacts {
            out.push_str(&format!(
                "    rustBridgeArtifacts: {},\n",
                crate::deplock::rnx_string(a)
            ));
        }
        if let Some(s) = &p.shims {
            out.push_str(&format!("    shims: {},\n", crate::deplock::rnx_string(s)));
        }
        if let Some(l) = &p.license {
            out.push_str(&format!("    license: {},\n", crate::deplock::rnx_string(l)));
        }
        if !p.native_pins.is_empty() {
            out.push_str("    native: {\n");
            let mut names: Vec<&String> = p.native_pins.keys().collect();
            names.sort();
            for (i, name) in names.iter().enumerate() {
                let key: std::borrow::Cow<'_, str> = if is_ident_key(name) {
                    std::borrow::Cow::Borrowed(name.as_str())
                } else {
                    std::borrow::Cow::Owned(crate::deplock::rnx_string(name))
                };
                out.push_str(&format!("        {key}: {}", native_pin_to_rnx(&p.native_pins[*name])));
                if i + 1 < names.len() {
                    out.push(',');
                }
                out.push('\n');
            }
            out.push_str("    },\n");
        }
        let mut tasks: Vec<(&String, &TaskDef)> = p
            .tasks
            .iter()
            .filter(|(_, def)| !strip_aux || def.is_exported())
            .collect();
        tasks.sort_by(|a, b| a.0.cmp(b.0));
        if !tasks.is_empty() {
            out.push_str("    tasks: {\n");
            for (i, (name, def)) in tasks.iter().enumerate() {
                let key: std::borrow::Cow<'_, str> = if is_ident_key(name) {
                    std::borrow::Cow::Borrowed(name.as_str())
                } else {
                    std::borrow::Cow::Owned(crate::deplock::rnx_string(name))
                };
                out.push_str(&format!("        {key}: {}", task_def_to_rnx(def)));
                if i + 1 < tasks.len() {
                    out.push(',');
                }
                out.push('\n');
            }
            out.push_str("    },\n");
        }
        if let Some(b) = &p.bindgen
            && !strip_aux
        {
            out.push_str(&format!("    bindgen: {},\n", bindgen_driver_to_rnx(b)));
        }
        let mut profile_lines = String::new();
        if p.profiles.default != ProfileSettings::default() {
            profile_lines.push_str(&format!(
                "        \"default\": {},\n",
                profile_settings_to_rnx(&p.profiles.default, 12)
            ));
        }
        for (name, settings) in &p.profiles.modes {
            let key: std::borrow::Cow<'_, str> = if name == "default" {
                std::borrow::Cow::Owned(crate::deplock::rnx_string(name))
            } else {
                std::borrow::Cow::Borrowed(name.as_str())
            };
            profile_lines.push_str(&format!(
                "        {key}: {},\n",
                profile_settings_to_rnx(settings, 12)
            ));
        }
        if !profile_lines.is_empty() {
            out.push_str("    profiles: {\n");
            out.push_str(&profile_lines);
            out.push_str("    },\n");
        }
    }
    if let Some(w) = &manifest.workspace {
        out.push_str("    workspace: {\n        members: [");
        for (i, m) in w.members.iter().enumerate() {
            if i > 0 {
                out.push_str(", ");
            }
            out.push_str(&crate::deplock::rnx_string(m));
        }
        out.push_str("]\n    },\n");
    }
    if out.ends_with(",\n") {
        out.pop();
        out.pop();
        out.push('\n');
    }
    out.push_str("}\n");
    out
}

fn edit_err(message: String) -> Diagnostic {
    Diagnostic::new(Code::E108, message)
}

fn source_object_entries(
    expr: &crate::ast::Spanned<crate::ast::Expr>,
) -> Option<Vec<SourceEntry<'_>>> {
    match &expr.node {
        crate::ast::Expr::Record(fields) => Some(
            fields
                .iter()
                .map(|f| match f {
                    crate::ast::RecordEntry::Field(k, v) => SourceEntry::Field(&*k, v),
                    crate::ast::RecordEntry::Spread(_) => SourceEntry::Spread,
                })
                .collect(),
        ),
        crate::ast::Expr::MapLiteral(entries) => Some(
            entries
                .iter()
                .map(|f| match f {
                    crate::ast::MapEntry::Field(k, v) => SourceEntry::Field(&*k, v),
                    crate::ast::MapEntry::Spread(_) => SourceEntry::Spread,
                })
                .collect(),
        ),
        _ => None,
    }
}

enum SourceEntry<'a> {
    Field(&'a str, &'a crate::ast::Spanned<crate::ast::Expr>),
    Spread,
}

fn export_default_source<'a>(
    module: &'a crate::ast::Module,
) -> Result<&'a crate::ast::Spanned<crate::ast::Expr>, Diagnostic> {
    for decl in module.decls.iter() {
        if let crate::ast::Decl::ExportDefault(d) = &decl.node {
            return Ok(&d.expr);
        }
    }
    Err(edit_err(
        "cannot edit Project.config: no `export default` object found".to_string(),
    ))
}

fn skip_ws_and_comments(text: &str, mut i: usize) -> usize {
    let bytes = text.as_bytes();
    loop {
        while i < bytes.len() && (bytes[i] as char).is_whitespace() {
            i += 1;
        }
        if bytes.get(i) == Some(&b'/') && bytes.get(i + 1) == Some(&b'/') {
            while i < bytes.len() && bytes[i] != b'\n' {
                i += 1;
            }
            continue;
        }
        if bytes.get(i) == Some(&b'/') && bytes.get(i + 1) == Some(&b'*') {
            i += 2;
            while i + 1 < bytes.len() && !(bytes[i] == b'*' && bytes[i + 1] == b'/') {
                i += 1;
            }
            i = (i + 2).min(bytes.len());
            continue;
        }
        return i;
    }
}

fn object_close_brace(text: &str, start: usize) -> Option<usize> {
    let bytes = text.as_bytes();
    let mut i = start;
    let mut depth = 0usize;
    while i < bytes.len() {
        match bytes[i] {
            b'"' => {
                i += 1;
                while i < bytes.len() {
                    if bytes[i] == b'\\' {
                        i += 2;
                        continue;
                    }
                    if bytes[i] == b'"' {
                        i += 1;
                        break;
                    }
                    i += 1;
                }
            }
            b'/' if bytes.get(i + 1) == Some(&b'/') => {
                while i < bytes.len() && bytes[i] != b'\n' {
                    i += 1;
                }
            }
            b'/' if bytes.get(i + 1) == Some(&b'*') => {
                i = skip_ws_and_comments(text, i);
            }
            b'{' => {
                depth += 1;
                i += 1;
            }
            b'}' => {
                depth -= 1;
                if depth == 0 {
                    return Some(i);
                }
                i += 1;
            }
            _ => i += 1,
        }
    }
    None
}

fn significant_tail(text: &str) -> Option<char> {
    let bytes = text.as_bytes();
    let mut i = 0usize;
    let mut last = None;
    while i < bytes.len() {
        match bytes[i] {
            b'"' => {
                last = Some('"');
                i += 1;
                while i < bytes.len() {
                    if bytes[i] == b'\\' {
                        i += 2;
                        continue;
                    }
                    if bytes[i] == b'"' {
                        i += 1;
                        break;
                    }
                    i += 1;
                }
            }
            b'/' if bytes.get(i + 1) == Some(&b'/') || bytes.get(i + 1) == Some(&b'*') => {
                i = skip_ws_and_comments(text, i);
            }
            c if (c as char).is_whitespace() => i += 1,
            _ => {
                match text[i..].chars().next() {
                    Some(ch) => {
                        last = Some(ch);
                        i += ch.len_utf8();
                    }
                    None => i += 1,
                }
            }
        }
    }
    last
}

fn insert_into_object(
    text: &str,
    object: &crate::ast::Spanned<crate::ast::Expr>,
    field: &str,
) -> Result<String, Diagnostic> {
    let close = object_close_brace(text, object.span.start as usize).ok_or_else(|| {
        edit_err("cannot edit Project.config: unterminated object literal".to_string())
    })?;
    let insertion = match significant_tail(&text[..close]) {
        Some('{') => format!(" {field} "),
        Some(',') => format!(" {field}"),
        _ => format!(", {field}"),
    };
    let mut out = String::with_capacity(text.len() + insertion.len());
    out.push_str(&text[..close]);
    out.push_str(&insertion);
    out.push_str(&text[close..]);
    Ok(out)
}

fn value_end(text: &str, end: u32) -> usize {
    let mut e = (end as usize).min(text.len());
    while e > 0 && text.as_bytes()[e - 1].is_ascii_whitespace() {
        e -= 1;
    }
    e
}

fn field_removal_range(
    text: &str,
    object_start: usize,
    value: &crate::ast::Spanned<crate::ast::Expr>,
) -> (usize, usize) {
    let value_start = value.span.start as usize;
    let colon = text[object_start..value_start]
        .rfind(':')
        .map(|i| object_start + i)
        .unwrap_or(value_start);
    let mut key_start = colon;
    let bytes = text.as_bytes();
    while key_start > object_start && bytes[key_start - 1].is_ascii_whitespace() {
        key_start -= 1;
    }
    if key_start > object_start && bytes[key_start - 1] == b'"' {
        let mut i = key_start - 1;
        while i > object_start + 1 {
            i -= 1;
            if bytes[i] == b'"' && bytes[i - 1] != b'\\' {
                break;
            }
        }
        key_start = i;
    } else {
        while key_start > object_start
            && (bytes[key_start - 1].is_ascii_alphanumeric() || bytes[key_start - 1] == b'_')
        {
            key_start -= 1;
        }
    }
    let vend = value_end(text, value.span.end);
    let after = skip_ws_and_comments(text, vend);
    let end = if text.as_bytes().get(after) == Some(&b',') {
        after + 1
    } else {
        vend
    };
    (key_start, end)
}

fn is_plain_literal(expr: &crate::ast::Spanned<crate::ast::Expr>) -> bool {
    match &expr.node {
        crate::ast::Expr::Bool(_) | crate::ast::Expr::Int(_) | crate::ast::Expr::UInt(_) | crate::ast::Expr::Bytes(_) => true,
        crate::ast::Expr::Interp(parts) => parts
            .iter()
            .all(|p| matches!(p, crate::ast::InterpPart::Text(_))),
        crate::ast::Expr::Array(elems) => {
            elems.iter().all(|e| !e.spread && is_plain_literal(&e.expr))
        }
        crate::ast::Expr::Record(fields) => fields.iter().all(|f| match f {
            crate::ast::RecordEntry::Field(_, v) => is_plain_literal(v),
            crate::ast::RecordEntry::Spread(_) => false,
        }),
        crate::ast::Expr::MapLiteral(entries) => entries.iter().all(|f| match f {
            crate::ast::MapEntry::Field(_, v) => is_plain_literal(v),
            crate::ast::MapEntry::Spread(_) => false,
        }),
        crate::ast::Expr::Unary { op: crate::ast::UnOp::Neg, rhs } => is_plain_literal(rhs),
        _ => false,
    }
}

pub fn upsert_dependency_source(
    text: &str,
    name: &str,
    spec: &DependencySpec,
) -> Result<String, Diagnostic> {
    let module = Parser::parse_module(text).map_err(|d| {
        edit_err(format!("cannot edit Project.config: {}", d.message))
    })?;
    let top = export_default_source(&module)?;
    let top_entries = source_object_entries(top).ok_or_else(|| {
        edit_err(format!(
            "cannot add dependency `{name}`: `export default` is not an object literal in Project.config; edit it manually"
        ))
    })?;
    if top_entries.iter().any(|e| matches!(e, SourceEntry::Spread)) {
        return Err(edit_err(format!(
            "cannot add dependency `{name}`: Project.config spreads the top-level object, so a written dependency could be shadowed; edit Project.config manually"
        )));
    }
    let key: std::borrow::Cow<'_, str> = if is_ident_key(name) {
        std::borrow::Cow::Borrowed(name)
    } else {
        std::borrow::Cow::Owned(crate::deplock::rnx_string(name))
    };
    let value = dep_to_rnx(spec);
    let mut dependencies = None;
    for entry in &top_entries {
        if let SourceEntry::Field(k, v) = entry
            && *k == "dependencies"
        {
            dependencies = Some(*v);
        }
    }
    let Some(deps_expr) = dependencies else {
        let field = format!("dependencies: {{ {key}: {value} }}");
        return insert_into_object(text, top, &field);
    };
    let deps_entries = source_object_entries(deps_expr).ok_or_else(|| {
        edit_err(format!(
            "cannot add dependency `{name}`: `dependencies` is computed in Project.config (not an object literal); edit Project.config manually"
        ))
    })?;
    for entry in &deps_entries {
        if let SourceEntry::Field(k, v) = entry
            && *k == name
        {
            if !is_plain_literal(v) {
                return Err(edit_err(format!(
                    "cannot rewrite dependency `{name}`: it is computed in Project.config; edit Project.config manually"
                )));
            }
            let start = v.span.start as usize;
            let end = value_end(text, v.span.end);
            let mut out = String::with_capacity(text.len());
            out.push_str(&text[..start]);
            out.push_str(&value);
            out.push_str(&text[end..]);
            return Ok(out);
        }
    }
    insert_into_object(text, deps_expr, &format!("{key}: {value}"))
}

pub fn manifest_source_for_publish(
    text: &str,
    manifest: &Manifest,
) -> Result<String, Diagnostic> {
    let Some(project) = &manifest.project else {
        return Ok(text.to_string());
    };
    let hidden_tasks: Vec<&String> = project
        .tasks
        .iter()
        .filter(|(_, def)| !def.is_exported())
        .map(|(name, _)| name)
        .collect();
    let has_bindgen = project.bindgen.is_some();
    if hidden_tasks.is_empty() && !has_bindgen {
        return Ok(text.to_string());
    }
    let module = Parser::parse_module(text).map_err(|d| {
        edit_err(format!("cannot prepare Project.config for publish: {}", d.message))
    })?;
    let top = export_default_source(&module)?;
    let top_entries = source_object_entries(top).ok_or_else(|| {
        edit_err(
            "cannot prepare Project.config for publish: `export default` is not an object literal; edit it manually"
                .to_string(),
        )
    })?;
    if top_entries.iter().any(|e| matches!(e, SourceEntry::Spread)) {
        return Err(edit_err(
            "cannot prepare Project.config for publish: the top-level object is spread in Project.config, so generated `tasks`/`bindgen` keys cannot be stripped without rewriting it; edit Project.config manually"
                .to_string(),
        ));
    }
    let top_start = top.span.start as usize;
    let mut removals: Vec<(usize, usize)> = Vec::new();
    let mut handled_tasks = false;
    let mut handled_bindgen = false;
    for entry in &top_entries {
        let SourceEntry::Field(k, v) = entry else {
            continue;
        };
        if *k == "bindgen" && has_bindgen {
            handled_bindgen = true;
            removals.push(field_removal_range(text, top_start, v));
        }
        if *k == "tasks" && !hidden_tasks.is_empty() {
            handled_tasks = true;
            if !project.tasks.values().any(|def| def.is_exported()) {
                removals.push(field_removal_range(text, top_start, v));
            } else {
                let task_entries = source_object_entries(v).ok_or_else(|| {
                    edit_err(
                        "cannot prepare Project.config for publish: `tasks` is computed in Project.config (not an object literal); edit Project.config manually"
                            .to_string(),
                    )
                })?;
                if task_entries
                    .iter()
                    .any(|e| matches!(e, SourceEntry::Spread))
                {
                    return Err(edit_err(
                        "cannot prepare Project.config for publish: `tasks` spreads another object in Project.config; edit Project.config manually".to_string(),
                    ));
                }
                let task_start = v.span.start as usize;
                for task_entry in &task_entries {
                    if let SourceEntry::Field(task_name, task_value) = task_entry
                        && hidden_tasks.iter().any(|h| h.as_str() == *task_name)
                    {
                        removals.push(field_removal_range(text, task_start, task_value));
                    }
                }
                for hidden in &hidden_tasks {
                    let found = task_entries.iter().any(|e| {
                        matches!(e, SourceEntry::Field(k, _) if k == *hidden)
                    });
                    if !found {
                        return Err(edit_err(format!(
                            "cannot prepare Project.config for publish: generated task `{hidden}` comes from a computed source in Project.config; edit Project.config manually"
                        )));
                    }
                }
            }
        }
    }
    if !hidden_tasks.is_empty() && !handled_tasks {
        return Err(edit_err(
            "cannot prepare Project.config for publish: generated `tasks` come from a computed source in Project.config; edit Project.config manually"
                .to_string(),
        ));
    }
    if has_bindgen && !handled_bindgen {
        return Err(edit_err(
            "cannot prepare Project.config for publish: generated `bindgen` comes from a computed source in Project.config; edit Project.config manually"
                .to_string(),
        ));
    }
    removals.sort_unstable_by(|a, b| b.0.cmp(&a.0));
    let mut out = text.to_string();
    for (start, end) in removals {
        out.replace_range(start..end, "");
    }
    Parser::parse_module(&out).map_err(|d| {
        edit_err(format!(
            "cannot prepare Project.config for publish: rewrite does not parse: {}",
            d.message
        ))
    })?;
    Ok(out)
}

fn profile_settings_to_rnx(settings: &ProfileSettings, indent: usize) -> String {
    let mut fields = Vec::new();
    if let Some(lto) = settings.lto {
        let mode = match lto {
            LtoMode::Off => "off",
            LtoMode::Thin => "thin",
            LtoMode::Fat => "fat",
        };
        fields.push(format!("lto: \"{mode}\""));
    }
    if let Some(level) = settings.opt_level {
        fields.push(format!("opt_level: {level}"));
    }
    if let Some(debug) = settings.debug {
        fields.push(format!("debug: {debug}"));
    }
    if let Some(jobs) = settings.jobs {
        fields.push(format!("jobs: {jobs}"));
    }
    if let Some(cap) = settings.memory_cap {
        fields.push(format!("memory_cap: {cap}"));
    }
    if let Some(prefer) = settings.native_prefer {
        let value = match prefer {
            NativePrefer::None => "none",
            NativePrefer::System => "system",
            NativePrefer::Bundled => "bundled",
        };
        fields.push(format!("native_prefer: \"{value}\""));
    }
    if let Some(diag) = &settings.diagnostics {
        let mut diag_fields = Vec::new();
        if let Some(mode) = diag.backtrace {
            diag_fields.push(format!("backtrace: \"{}\"", mode.as_str()));
        }
        if let Some(value) = diag.max_frames {
            diag_fields.push(format!("max_frames: {value}"));
        }
        if let Some(value) = diag.max_frames_full {
            diag_fields.push(format!("max_frames_full: {value}"));
        }
        if !diag_fields.is_empty() {
            let pad = " ".repeat(indent + 4);
            let close = " ".repeat(indent);
            let mut body = String::from("{\n");
            for (i, field) in diag_fields.iter().enumerate() {
                body.push_str(&pad);
                body.push_str(field);
                if i + 1 < diag_fields.len() {
                    body.push(',');
                }
                body.push('\n');
            }
            body.push_str(&close);
            body.push('}');
            fields.push(format!("diagnostics: {body}"));
        }
    }
    if fields.is_empty() {
        return "{}".to_string();
    }
    let pad = " ".repeat(indent);
    let close = " ".repeat(indent - 4);
    let mut body = String::from("{\n");
    for (i, field) in fields.iter().enumerate() {
        body.push_str(&pad);
        body.push_str(field);
        if i + 1 < fields.len() {
            body.push(',');
        }
        body.push('\n');
    }
    body.push_str(&close);
    body.push('}');
    body
}

fn task_meta_fields(meta: &TaskMeta) -> Vec<String> {
    let mut fields = Vec::new();
    if meta.export {
        fields.push("export: true".to_string());
    }
    if meta.runs_in == RunsIn::Project {
        fields.push("runs_in: \"project\"".to_string());
    }
    if let Some(d) = &meta.description {
        fields.push(format!("description: {}", crate::deplock::rnx_string(d)));
    }
    if !meta.inputs.is_empty() {
        let items: Vec<String> = meta.inputs.iter().map(|g| crate::deplock::rnx_string(g)).collect();
        fields.push(format!("inputs: [{}]", items.join(", ")));
    }
    if !meta.outputs.is_empty() {
        let items: Vec<String> = meta.outputs.iter().map(|g| crate::deplock::rnx_string(g)).collect();
        fields.push(format!("outputs: [{}]", items.join(", ")));
    }
    fields
}

fn task_step_to_rnx(step: &TaskStep) -> String {
    match step {
        TaskStep::Shell(cmd) => format!("{{ shell: {} }}", crate::deplock::rnx_string(cmd)),
        TaskStep::Invoke(task) => format!("{{ task: {} }}", task_ref_to_rnx(task)),
    }
}

fn task_ref_to_rnx(task: &TaskRef) -> String {
    match task {
        TaskRef::Local(name) => crate::deplock::rnx_string(name),
        TaskRef::Imported { package, task } => {
            crate::deplock::rnx_string(&format!("{package}#{task}"))
        }
    }
}

fn task_def_to_rnx(def: &TaskDef) -> String {
    let mut fields = task_meta_fields(def.meta());
    match def {
        TaskDef::File { path, .. } => {
            fields.insert(0, format!("file: {}", crate::deplock::rnx_string(path)));
        }
        TaskDef::Steps { steps, matrix, .. } => {
            let inner: Vec<String> = steps.iter().map(task_step_to_rnx).collect();
            fields.insert(0, format!("steps: [{}]", inner.join(", ")));
            if !matrix.is_empty() {
                let triples: Vec<String> = matrix.iter().map(|t| crate::deplock::rnx_string(t)).collect();
                fields.push(format!("matrix: [{}]", triples.join(", ")));
            }
        }
        TaskDef::Group { tasks, strategy, on_failure, .. } => {
            let refs: Vec<String> = tasks.iter().map(|t| task_ref_to_rnx(t)).collect();
            fields.insert(0, format!("tasks: [{}]", refs.join(", ")));
            if *strategy != TaskStrategy::Serial {
                fields.push("strategy: \"parallel\"".to_string());
            }
            if *on_failure != TaskOnFailure::Stop {
                fields.push("on_failure: \"continue\"".to_string());
            }
        }
    }
    format!("{{ {} }}", fields.join(", "))
}

fn native_pin_to_rnx(pin: &NativePin) -> String {
    let mut s = format!("{{ system: {}", pin.system);
    if let Some(v) = &pin.version {
        s.push_str(&format!(", version: {}", crate::deplock::rnx_string(v)));
    }
    if let Some(f) = &pin.from {
        s.push_str(&format!(", from: {}", crate::deplock::rnx_string(f)));
    }
    s.push_str(" }");
    s
}

fn bindgen_driver_to_rnx(driver: &BindgenDriver) -> String {
    let mut parts = Vec::new();
    let list = |items: &[String]| {
        let quoted: Vec<String> = items.iter().map(|s| crate::deplock::rnx_string(s)).collect();
        format!("[{}]", quoted.join(", "))
    };
    parts.push(format!("headers: {}", list(&driver.headers)));
    if !driver.include.is_empty() {
        parts.push(format!("include: {}", list(&driver.include)));
    }
    if !driver.prefix.is_empty() {
        parts.push(format!("prefix: {}", list(&driver.prefix)));
    }
    if !driver.skip.is_empty() {
        parts.push(format!("skip: {}", list(&driver.skip)));
    }
    if let Some(case) = &driver.case {
        parts.push(format!("case: {}", crate::deplock::rnx_string(case)));
    }
    if !driver.rename.is_empty() {
        parts.push(format!("rename: {}", list(&driver.rename)));
    }
    if let Some(lib) = &driver.native_lib {
        parts.push(format!("native_lib: {}", crate::deplock::rnx_string(lib)));
    }
    if let Some(upstream) = &driver.upstream {
        parts.push(format!("upstream: {}", crate::deplock::rnx_string(upstream)));
    }
    let mut outs: Vec<String> = Vec::new();
    for (dir, decl) in &driver.outputs {
        let mut o = format!("{{ title: {}", crate::deplock::rnx_string(&decl.title));
        if let Some(t) = &decl.target {
            o.push_str(&format!(", target: {}", crate::deplock::rnx_string(t)));
        }
        o.push_str(" }");
        outs.push(format!("{}: {o}", crate::deplock::rnx_string(dir)));
    }
    parts.push(format!("outputs: {{ {} }}", outs.join(", ")));
    format!("{{ {} }}", parts.join(", "))
}

fn is_ident_key(k: &str) -> bool {
    let mut chars = k.chars();
    match chars.next() {
        Some(c) if c.is_ascii_alphabetic() || c == '_' => {}
        _ => return false,
    }
    chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
}

fn is_scope_segment(s: &str, max: usize) -> bool {
    let mut chars = s.chars();
    match chars.next() {
        Some(c) if c.is_ascii_lowercase() || c.is_ascii_digit() => {}
        _ => return false,
    }
    let rest: String = chars.collect();
    rest.len() <= max && rest.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
}

pub fn is_package_name(full: &str) -> bool {
    if let Some(scoped) = full.strip_prefix('@') {
        let Some(slash) = scoped.find('/') else {
            return false;
        };
        let (scope, name) = scoped.split_at(slash);
        let name = &name[1..];
        return !scope.is_empty()
            && !name.is_empty()
            && is_scope_segment(scope, 31)
            && is_scope_segment(name, 63);
    }
    !full.is_empty() && is_scope_segment(full, 63)
}

fn dep_to_rnx(spec: &DependencySpec) -> String {
    match spec {
        DependencySpec::Rust { package, source, version, features, default_features, async_promise, main_class, opaque_paths, opaque_constructors, opaque_methods, link } => {
            let rust_val = match source {
                RustSource::Git { url, rev } => {
                    let mut s = format!("{{ git: {}", crate::deplock::rnx_string(url));
                    if let Some(rev) = rev {
                        s.push_str(&format!(", rev: {}", crate::deplock::rnx_string(rev)));
                    }
                    s.push_str(" }");
                    s
                }
                RustSource::Path { path } => {
                    format!("{{ path: {} }}", crate::deplock::rnx_string(&path.to_string_lossy()))
                }
                _ => crate::deplock::rnx_string(version.as_deref().unwrap_or("")),
            };
            let mut s = format!("{{ rust: {rust_val}");
            if let Some(package) = package {
                s.push_str(&format!(", package: {}", crate::deplock::rnx_string(package)));
            }
            if let RustSource::Registry(name) = source {
                s.push_str(&format!(", registry: {}", crate::deplock::rnx_string(name)));
            }
            if !features.is_empty() {
                let items: Vec<String> = features.iter().map(|f| crate::deplock::rnx_string(f)).collect();
                s.push_str(&format!(", features: [{}]", items.join(", ")));
            }
            if !default_features {
                s.push_str(", default_features: false");
            }
            if *async_promise {
                s.push_str(", \"async\": \"promise\"");
            }
            if let Some(main_class) = main_class {
                s.push_str(&format!(", main_class: {}", crate::deplock::rnx_string(main_class)));
            }
            if !opaque_paths.is_empty() {
                let entries: Vec<String> = opaque_paths
                    .iter()
                    .map(|(name, path)| {
                        let key: std::borrow::Cow<'_, str> = if is_ident_key(name) {
                            std::borrow::Cow::Borrowed(name.as_str())
                        } else {
                            std::borrow::Cow::Owned(crate::deplock::rnx_string(name))
                        };
                        format!("{key}: {}", crate::deplock::rnx_string(path))
                    })
                    .collect();
                s.push_str(&format!(", opaquePaths: {{ {} }}", entries.join(", ")));
            }
            if !opaque_constructors.is_empty() {
                let entries: Vec<String> = opaque_constructors
                    .iter()
                    .map(|(type_name, constructors)| {
                        let key: std::borrow::Cow<'_, str> = if is_ident_key(type_name) {
                            std::borrow::Cow::Borrowed(type_name.as_str())
                        } else {
                            std::borrow::Cow::Owned(crate::deplock::rnx_string(type_name))
                        };
                        let methods: Vec<String> = constructors
                            .iter()
                            .map(|(name, signature)| {
                                let key: std::borrow::Cow<'_, str> = if is_ident_key(name) {
                                    std::borrow::Cow::Borrowed(name.as_str())
                                } else {
                                    std::borrow::Cow::Owned(crate::deplock::rnx_string(name))
                                };
                                format!("{key}: {}", crate::deplock::rnx_string(signature))
                            })
                            .collect();
                        format!("{key}: {{ {} }}", methods.join(", "))
                    })
                    .collect();
                s.push_str(&format!(", opaqueConstructors: {{ {} }}", entries.join(", ")));
            }
            if !opaque_methods.is_empty() {
                let entries: Vec<String> = opaque_methods
                    .iter()
                    .map(|(type_name, methods)| {
                        let key: std::borrow::Cow<'_, str> = if is_ident_key(type_name) {
                            std::borrow::Cow::Borrowed(type_name.as_str())
                        } else {
                            std::borrow::Cow::Owned(crate::deplock::rnx_string(type_name))
                        };
                        let items: Vec<String> = methods
                            .iter()
                            .map(|(name, signature)| {
                                let key: std::borrow::Cow<'_, str> = if is_ident_key(name) {
                                    std::borrow::Cow::Borrowed(name.as_str())
                                } else {
                                    std::borrow::Cow::Owned(crate::deplock::rnx_string(name))
                                };
                                format!("{key}: {}", crate::deplock::rnx_string(signature))
                            })
                            .collect();
                        format!("{key}: {{ {} }}", items.join(", "))
                    })
                    .collect();
                s.push_str(&format!(", opaqueMethods: {{ {} }}", entries.join(", ")));
            }
            if *link != crate::license::LinkPreference::Auto {
                s.push_str(&format!(", link: {}", crate::deplock::rnx_string(link.as_str())));
            }
            s.push_str(" }");
            s
        }
        DependencySpec::Semver { version, link } => {
            if *link == crate::license::LinkPreference::Auto {
                crate::deplock::rnx_string(version)
            } else {
                format!(
                    "{{ version: {}, link: {} }}",
                    crate::deplock::rnx_string(version),
                    crate::deplock::rnx_string(link.as_str())
                )
            }
        }
        DependencySpec::Path { path, link } => {
            if *link == crate::license::LinkPreference::Auto {
                format!("{{ path: {} }}", crate::deplock::rnx_string(&path.to_string_lossy()))
            } else {
                format!(
                    "{{ path: {}, link: {} }}",
                    crate::deplock::rnx_string(&path.to_string_lossy()),
                    crate::deplock::rnx_string(link.as_str())
                )
            }
        }
        DependencySpec::Git { git, rev, link } => {
            let mut s = format!(
                "{{ git: {}, rev: {}",
                crate::deplock::rnx_string(git),
                crate::deplock::rnx_string(rev)
            );
            if *link != crate::license::LinkPreference::Auto {
                s.push_str(&format!(", link: {}", crate::deplock::rnx_string(link.as_str())));
            }
            s.push_str(" }");
            s
        }
        DependencySpec::Url { version, url, checksum, link } => {
            let mut s = String::from("{ ");
            if !version.is_empty() {
                s.push_str(&format!("version: {}, ", crate::deplock::rnx_string(version)));
            }
            s.push_str(&format!("url: {}", crate::deplock::rnx_string(url)));
            if let Some(c) = checksum {
                s.push_str(&format!(", checksum: {}", crate::deplock::rnx_string(c)));
            }
            if *link != crate::license::LinkPreference::Auto {
                s.push_str(&format!(", link: {}", crate::deplock::rnx_string(link.as_str())));
            }
            s.push_str(" }");
            s
        }
        DependencySpec::Native { lib, system, path, version, from, link } => {
            let mut s = format!("{{ native: {}", crate::deplock::rnx_string(lib));
            if *system {
                s.push_str(", system: true");
            }
            if let Some(p) = path {
                s.push_str(&format!(", path: {}", crate::deplock::rnx_string(&p.to_string_lossy())));
            }
            if let Some(v) = version {
                s.push_str(&format!(", version: {}", crate::deplock::rnx_string(v)));
            }
            if let Some(f) = from {
                s.push_str(&format!(", from: {}", crate::deplock::rnx_string(f)));
            }
            if *link != crate::license::LinkPreference::Auto {
                s.push_str(&format!(", link: {}", crate::deplock::rnx_string(link.as_str())));
            }
            s.push_str(" }");
            s
        }
        DependencySpec::Alias { package, version } => {
            let mut s = format!("{{ alias: {}", crate::deplock::rnx_string(package));
            if let Some(v) = version {
                s.push_str(&format!(", version: {}", crate::deplock::rnx_string(v)));
            }
            s.push_str(" }");
            s
        }
    }
}

pub fn manifest_sections() -> &'static [&'static str] {
    &["project", "entries", "registry", "dependencies", "workspace", "permissions", "keywords", "registries", "artifacts", "rustBridgeArtifacts", "shims", "license", "native", "tasks", "bindgen", "profiles"]
}

pub fn manifest_keys(section: &str) -> &'static [&'static str] {
    match section {
        "project" => PROJECT_KEYS,
        "entries" => ENTRIES_KEYS,
        "workspace" => WORKSPACE_KEYS,
        "profiles" => PROFILE_NAMES,
        _ => &[],
    }
}

pub fn manifest_section_doc(section: &str) -> Option<&'static str> {
    match section {
        "project" => Some("Package identity: `name` and `version` are required, `engine` states the minimum toolchain requirement, and `targets` lists the built-in triples the package supports."),
        "entries" => Some("Entry points: `main` defaults to `src/main.rnx`, `lib` names the library file, `docs` the guides folder, `bins` extra tool shims."),
        "registry" => Some("Default registry for unscoped packages: `url` is required, `token_env` names the auth token env var."),
        "dependencies" => Some("Semver (`\"^1.2.0\"`), path (`\"libs/x\"` or `{ path = \"...\" }`), git (`{ git = \"<url>\", rev/tag/branch = \"...\" }`), tarball (`{ version = \"...\", url = \"...\", checksum = \"...\" }`), native (`{ native = \"z\", system = true }`, plus `version` constraints and `from` image titles), or alias (`{ alias = \"@uefi/prelude\", version = \"0.2.2\" }`)."),
        "workspace" => Some("Monorepo members: `members = [\"alpha\", \"beta\"]` or globs like `[\"crates/*\"]`."),
        "permissions" => Some("Security ceiling: an array of capability strings the package and its dependencies may use."),
        "keywords" => Some("Search keywords: an array of up to 12 lowercase/digit/hyphen tags, 24 characters each, mirroring npm keywords."),
        "registries" => Some("Scoped registry overrides keyed by scope, e.g. `registries: { \"@acme\": { url = \"...\" } }`."),
        "artifacts" => Some("One bare OCI repo ref for the version's artifact image, e.g. `artifacts: \"ghcr.io/org/sqlite3\"`. No tags, no digests; the digest is asserted out-of-band at publish time."),
        "rustBridgeArtifacts" => Some("One bare OCI repo ref for prebuilt Rust bridge images, e.g. `rustBridgeArtifacts: \"ghcr.io/org/rust-bridge\"`. The index digest is pinned in `Project.deplock` under `rust.artifactDigest`. Without a matching artifact rnx builds the bridge locally with Cargo."),
        "shims" => Some("Path to the project's shim file, e.g. `shims: \"src/shims.rnx\"`. The file may import Rust types and functions with `from rust \"crate::path\"`; those imports are harvested into the Rust bridge at `rnx lock` and validated against rustdoc."),
        "license" => Some("SPDX license id for the package, e.g. `license: \"MIT\"`. Must match the LICENSE file at the package root."),
        "native" => Some("Final-consumer re-pin of transitive native sources: `native: { zlib: { system: true } }` overrides the author's declaration. Root only; member and dependency tables are ignored."),
        "tasks" => Some("Author-local task runner: `tasks: { check: [\"rnx check\", \"rnx lint\"] }`. Metatasks run other tasks with `strategy: serial | parallel` and `on-failure: stop | continue`. Never ships, never runs on consumers."),
        "bindgen" => Some("Bindgen driver: shared `headers`, `prefix`/`skip` sets, and per-output titles consumed by `rnx task bindgen`. Author-local; only the generated files ship."),
        "profiles" => Some("Per-invocation build settings. `default` holds shared values; named profiles `dev`, `debug`, `release`, `bench`, `test`, `run`, `check`, and `repl` override only the fields they set. Precedence: CLI flag, then env var, then named profile, then `default`, then built-in."),
        _ if section.starts_with("registries.") => Some("Scoped registry override for `@scope/*`: same fields as `[registry]` plus optional `ca_cert`."),
        _ => None,
    }
}

pub fn manifest_field_doc(section: &str, key: &str) -> Option<&'static str> {
    match (section, key) {
        ("project", "name") => Some("Package name, used for imports and packaging."),
        ("project", "version") => Some("Package version as `major.minor.patch`."),
        ("project", "description") => Some("One-line package summary shown by `rnx doc`."),
        ("project", "engine") => Some("Minimum toolchain requirement, e.g. `>=0.4.0`."),
        ("project", "targets") => Some("Built-in target triples the package supports; `--target` must be one of them."),
        (_, "shims") => Some("Shim file path relative to the project root; its `from rust` imports feed the Rust bridge harvest."),
        ("entries", "main") => Some("Main entry file, defaults to `src/main.rnx`."),
        ("entries", "lib") => Some("Library entry file for `import \"pkg\"` consumers."),
        ("entries", "cabi") => Some("C surface file: only its `export fn` declarations become C symbols in `rnx build --lib`."),
        ("entries", "docs") => Some("Guides folder collected at pack time, at most one nesting level."),
        ("entries", "bins") => Some("Named tool entry files, one shim per entry."),
        ("registry", "url") => Some("Default registry URL for unscoped packages."),
        ("registry", "token_env") => Some("Env var holding the default registry auth token."),
        ("registry", "ca_cert") => Some("Custom root CA for the registry (enterprise proxy/VPN)."),
        ("workspace", "members") => Some("Member package paths, strings or `\"dir/*\"` globs."),
        (_, "path") => Some("Local path dependency; must contain its own `Project.config`."),
        (_, "git") => Some("Git URL dependency; requires one of `rev`, `tag`, or `branch`."),
        (_, "rev") => Some("Pinned tag or commit for a git dependency."),
        (_, "tag") => Some("Git tag for a git dependency (stored as the pinned ref)."),
        (_, "branch") => Some("Git branch for a git dependency (moving target)."),
        ("native", "system") => Some("Consumer re-pin: `true` takes the host library, `false` takes the bundled OCI blob."),
        ("native", "version") => Some("Consumer re-pin of the version constraint: host library version for `system: true`, declaring-package version for bundled sources."),
        ("native", "from") => Some("Consumer re-pin of the OCI image title for a bundled native dependency."),
        (_, "version") => Some("Semver requirement, e.g. `\"^3.45.0\"` or `{ version = \"1.5.5\", url = \"...\" }`."),
        (_, "url") => Some("Direct tarball URL, paired with `version` and optional `checksum`."),
        (_, "checksum") => Some("Expected `sha256:...` digest of a tarball URL dependency."),
        (_, "native") => Some("System native library dependency; links `-l<lib>` and records `native:<lib>` in the lockfile."),
        (_, "system") => Some("Whether a native dependency comes from the host system (`true`) or a vendored path."),
        (_, "from") => Some("OCI image title for a bundled native dependency; selects the blob by title from the package's own `artifacts` image and implies `system: false`."),
        (_, "link") => Some("Linkage preference for the dependency: `static`, `dynamic`, or `auto` (default `auto`; `dynamic` needs a native dependency)."),
        (_, "license") => Some("SPDX license id for the package, e.g. `MIT` or `Apache-2.0`. Must match the LICENSE file."),
        ("tasks", _) => Some("Author-local task: a step array, `{ steps, matrix }`, or a `{ tasks, strategy, on-failure }` metatask."),
        ("bindgen", "headers") => Some("C headers the driver feeds the bindgen generator."),
        ("bindgen", "outputs") => Some("Output directories mapping to `{ title, target }`; titles become OCI titles."),
        ("dependencies", _) => Some("Semver, path, git, tarball, or native dependency (see `rnx doc` manifest reference)."),
        _ => None,
    }
}

pub fn validate_manifest_text(text: &str, root: Option<&Path>) -> Vec<ManifestIssue> {
    let module = match Parser::parse_module(text) {
        Ok(m) => m,
        Err(d) => {
            return vec![ManifestIssue {
                line: d.span.map(|s| span_line(text, s.start)).unwrap_or(0),
                error: true,
                code: d.code,
                message: d.message,
            }];
        }
    };
    let host = ConfigTarget::host();
    let mut merged = validate_manifest_for_target(text, root, &module, host.clone());
    let host_len = merged.len();
    let mut seen_targets = vec![(host.os.clone(), host.arch.clone(), host.env.clone())];
    for descriptor in sysroot::target::Target::all() {
        let Some(target) = crate::native::triple_target(&descriptor.triple) else {
            continue;
        };
        let target_key = (target.os.clone(), target.arch.clone(), target.env.clone());
        if seen_targets.contains(&target_key) {
            continue;
        }
        seen_targets.push(target_key);
        for issue in validate_manifest_for_target(text, root, &module, target) {
            if merged[..host_len].iter().any(|h| {
                h.line == issue.line
                    && h.error == issue.error
                    && h.code.as_str() == issue.code.as_str()
                    && h.message == issue.message
            }) {
                continue;
            }
            merged.push(ManifestIssue {
                message: format!("[target {}] {}", descriptor.triple, issue.message),
                ..issue
            });
        }
    }
    merged
}

fn validate_manifest_for_target(
    text: &str,
    root: Option<&Path>,
    module: &crate::ast::Module,
    target: ConfigTarget,
) -> Vec<ManifestIssue> {
    let mut out = Vec::new();
    let value = match eval_module(module, target) {
        Ok(v) => v,
        Err(d) => {
            out.push(ManifestIssue {
                line: d.span.map(|s| span_line(text, s.start)).unwrap_or(0),
                error: true,
                code: d.code,
                message: d.message,
            });
            return out;
        }
    };
    let top = match &value {
        ConfigValue::Object(_) => &value,
        _ => {
            out.push(ManifestIssue {
                line: 0,
                error: true,
                code: Code::E108,
                message: "configuration `export default` must be an object".to_string(),
            });
            return out;
        }
    };
    for (key, _) in object_fields(top) {
        if !TOP_LEVEL_KEYS.contains(&key.as_str()) {
            if key == "entry" {
                out.push(ManifestIssue {
                    line: field_line(text, &module, &[], &key),
                    error: true,
                    code: Code::E108,
                    message: "`entry` was removed, use `entries.main`".to_string(),
                });
            } else if key == "edition" {
                out.push(ManifestIssue {
                    line: field_line(text, &module, &[], &key),
                    error: true,
                    code: Code::E108,
                    message: "`edition` was removed, engine range only".to_string(),
                });
            } else {
                out.push(ManifestIssue {
                    line: field_line(text, &module, &[], &key),
                    error: false,
                    code: Code::W201,
                    message: format!("unrecognized field `{key}`, it is ignored"),
                });
            }
        }
    }
    match obj_get(top, "capabilities") {
        Some(ConfigValue::Array(items)) => {
            for item in items {
                match item {
                    ConfigValue::String(name) => {
                        if name.parse::<sysroot::target::Capability>().is_err() {
                            out.push(ManifestIssue {
                                line: field_line(text, &module, &[], "capabilities"),
                                error: true,
                                code: Code::E108,
                                message: format!("unknown capability `{name}`"),
                            });
                        }
                    }
                    _ => out.push(ManifestIssue {
                        line: field_line(text, &module, &[], "capabilities"),
                        error: true,
                        code: Code::E108,
                        message: "field `capabilities` must be an array of strings".to_string(),
                    }),
                }
            }
        }
        Some(_) => out.push(ManifestIssue {
            line: field_line(text, &module, &[], "capabilities"),
            error: true,
            code: Code::E108,
            message: "field `capabilities` must be an array of strings".to_string(),
        }),
        None => {}
    }
    if let Some(profiles) = obj_get(top, "profiles") {
        for message in diagnose_profiles(profiles) {
            out.push(ManifestIssue {
                line: field_line(text, &module, &[], "profiles"),
                error: true,
                code: Code::E108,
                message,
            });
        }
    }
    match obj_get(top, "project") {
        None => out.push(ManifestIssue {
            line: 0,
            error: true,
            code: Code::E108,
            message: "missing `project` object".to_string(),
        }),
        Some(p) => {
            let obj = match p {
                ConfigValue::Object(_) => p,
                _ => {
                    out.push(ManifestIssue {
                        line: 0,
                        error: true,
                        code: Code::E108,
                        message: "field `project` must be an object".to_string(),
                    });
                    return out;
                }
            };
            for (key, _) in object_fields(obj) {
                if !PROJECT_KEYS.contains(&key.as_str()) {
                    if key == "entry" {
                        out.push(ManifestIssue {
                            line: field_line(text, &module, &["project"], &key),
                            error: true,
                            code: Code::E108,
                            message: "`entry` was removed, use `entries.main`".to_string(),
                        });
                    } else if key == "edition" {
                        out.push(ManifestIssue {
                            line: field_line(text, &module, &["project"], &key),
                            error: true,
                            code: Code::E108,
                            message: "`edition` was removed, engine range only".to_string(),
                        });
                    } else {
                        out.push(ManifestIssue {
                            line: field_line(text, &module, &["project"], &key),
                            error: false,
                            code: Code::W201,
                            message: format!("unrecognized field `project.{key}`, it is ignored"),
                        });
                    }
                }
            }
            match obj_get(obj, "name") {
                Some(ConfigValue::String(s)) if is_package_name(s) => {}
                Some(ConfigValue::String(s)) => out.push(ManifestIssue {
                    line: 0,
                    error: true,
                    code: Code::E108,
                    message: format!(
                        "field `project.name` must be a package name (`name` or `@scope/name`, lowercase letters, digits, hyphens), got `{s}`"
                    ),
                }),
                _ => out.push(ManifestIssue {
                    line: 0,
                    error: true,
                    code: Code::E108,
                    message: "field `project.name` must be a non-empty string".to_string(),
                }),
            }
            match obj_get(obj, "version") {
                Some(ConfigValue::String(s)) if is_version_shape(s) => {}
                Some(ConfigValue::String(s)) => out.push(ManifestIssue {
                    line: 0,
                    error: false,
                    code: Code::W201,
                    message: format!("version `{s}` should be `major.minor.patch`"),
                }),
                _ => out.push(ManifestIssue {
                    line: 0,
                    error: true,
                    code: Code::E108,
                    message: "field `project.version` must be a string".to_string(),
                }),
            }
            match obj_get(obj, "targets") {
                Some(ConfigValue::Array(items)) => {
                    for item in items {
                        match item {
                            ConfigValue::String(triple) => {
                                if let Err(e) = sysroot::target::Target::parse(triple) {
                                    out.push(ManifestIssue {
                                        line: field_line(text, &module, &["project"], "targets"),
                                        error: true,
                                        code: Code::E108,
                                        message: format!("field `project.targets`: {e}"),
                                    });
                                }
                            }
                            _ => out.push(ManifestIssue {
                                line: field_line(text, &module, &["project"], "targets"),
                                error: true,
                                code: Code::E108,
                                message: "field `project.targets` must be an array of strings"
                                    .to_string(),
                            }),
                        }
                    }
                }
                Some(_) => out.push(ManifestIssue {
                    line: field_line(text, &module, &["project"], "targets"),
                    error: true,
                    code: Code::E108,
                    message: "field `project.targets` must be an array of strings".to_string(),
                }),
                None => {}
            }
            if let Some(root) = root {
                let entries_val = obj_get(top, "entries");
                let main: &str = match entries_val.and_then(|e| obj_get(e, "main")) {
                    Some(ConfigValue::String(s)) => s,
                    _ => DEFAULT_ENTRY,
                };
                if !root.join(main).is_file() {
                    let lib_ok = matches!(
                        entries_val.and_then(|e| obj_get(e, "lib")),
                        Some(ConfigValue::String(l)) if root.join(l).is_file()
                    );
                    if lib_ok {
                        out.push(ManifestIssue {
                            line: 0,
                            error: false,
                            code: Code::W201,
                            message: format!("entries.main `{main}` does not exist"),
                        });
                    } else {
                        out.push(ManifestIssue {
                            line: 0,
                            error: true,
                            code: Code::E108,
                            message: format!("entries.main `{main}` does not exist"),
                        });
                    }
                }
                if let Some(ConfigValue::Object(items)) =
                    entries_val.and_then(|e| obj_get(e, "bins"))
                {
                    let mut names: Vec<&str> =
                        items.iter().map(|(k, _)| k.as_str()).collect();
                    names.sort();
                    for name in names {
                        let target = items
                            .iter()
                            .find(|(k, _)| k == name)
                            .map(|(_, v)| v);
                        if let Some(ConfigValue::String(p)) = target
                            && !root.join(p).is_file()
                        {
                            out.push(ManifestIssue {
                                line: 0,
                                error: true,
                                code: Code::E108,
                                message: format!(
                                    "entries.bins.{name} target `{p}` does not exist"
                                ),
                            });
                        }
                    }
                }
                if let Some(ConfigValue::String(c)) =
                    entries_val.and_then(|e| obj_get(e, "cabi"))
                    && !root.join(c).is_file()
                {
                    out.push(ManifestIssue {
                        line: 0,
                        error: true,
                        code: Code::E108,
                        message: format!("entries.cabi path `{c}` does not exist"),
                    });
                }
                if let Some(ConfigValue::String(d)) =
                    entries_val.and_then(|e| obj_get(e, "docs"))
                {
                    let dir = root.join(d);
                    if !dir.is_dir() {
                        out.push(ManifestIssue {
                            line: 0,
                            error: true,
                            code: Code::E108,
                            message: format!("entries.docs folder `{d}` does not exist"),
                        });
                    } else if let Some(deep) = doc_too_deep(&dir, &dir) {
                        out.push(ManifestIssue {
                            line: 0,
                            error: true,
                            code: Code::E108,
                            message: format!(
                                "entries.docs allows at most one nesting level (`{deep}` is too deep)"
                            ),
                        });
                    }
                }
            }
        }
    }
    if let Some(e) = obj_get(top, "entries") {
        match e {
            ConfigValue::Object(_) => {
                for (key, _) in object_fields(e) {
                    if !ENTRIES_KEYS.contains(&key.as_str()) {
                        out.push(ManifestIssue {
                            line: 0,
                            error: false,
                            code: Code::W201,
                            message: format!("unrecognized field `entries.{key}`, it is ignored"),
                        });
                    }
                }
                for key in ["main", "lib", "cabi", "docs"] {
                    if let Some(v) = obj_get(e, key)
                        && !matches!(v, ConfigValue::String(_))
                    {
                        out.push(ManifestIssue {
                            line: 0,
                            error: true,
                            code: Code::E108,
                            message: format!("field `entries.{key}` must be a string"),
                        });
                    }
                }
                match obj_get(e, "bins") {
                    Some(ConfigValue::Object(items)) => {
                        for (k, v) in items {
                            if !matches!(v, ConfigValue::String(_)) {
                                out.push(ManifestIssue {
                                    line: 0,
                                    error: true,
                                    code: Code::E108,
                                    message: format!("field `entries.bins.{k}` must be a string"),
                                });
                            }
                        }
                    }
                    Some(_) => out.push(ManifestIssue {
                        line: 0,
                        error: true,
                        code: Code::E108,
                        message: "field `entries.bins` must be an object".to_string(),
                    }),
                    None => {}
                }
            }
            _ => out.push(ManifestIssue {
                line: 0,
                error: true,
                code: Code::E108,
                message: "field `entries` must be an object".to_string(),
            }),
        }
    }
    let mut native_froms: Vec<(&str, &str)> = Vec::new();
    if let Some(ConfigValue::Object(deps)) = obj_get(top, "dependencies") {
        for (key, val) in deps {
            match check_dependency(key, val) {
                Ok(DepProbe::NativeFrom(title)) => native_froms.push((key, title)),
                Ok(DepProbe::Path(path)) => {
                    if let Some(root) = root {
                        let dir = root.join(path);
                        if !dir.join(MANIFEST_FILE).is_file() {
                            out.push(ManifestIssue {
                                line: 0,
                                error: false,
                                code: Code::W201,
                                message: format!(
                                    "dependency `{key}`: `{}` has no Project.config",
                                    dir.display()
                                ),
                            });
                        }
                    }
                }
                Ok(DepProbe::Other) => {}
                Err(msg) => out.push(ManifestIssue {
                    line: 0,
                    error: true,
                    code: Code::E108,
                    message: msg,
                }),
            }
            if let ConfigValue::Object(fields) = val {
                for (sub, _) in fields {
                    if !DEP_KEYS.contains(&sub.as_str()) {
                        out.push(ManifestIssue {
                            line: 0,
                            error: false,
                            code: Code::W201,
                            message: format!("unrecognized field `{key}.{sub}`, it is ignored"),
                        });
                    }
                }
            }
        }
    } else if obj_get(top, "dependencies").is_some() {
        out.push(ManifestIssue {
            line: 0,
            error: true,
            code: Code::E108,
            message: "field `dependencies` must be an object".to_string(),
        });
    }
    if let Some(kw) = obj_get(top, "keywords") {
        match kw {
            ConfigValue::Array(items) => {
                for item in items {
                    match item {
                        ConfigValue::String(s) => {
                            if let Err(msg) = check_keyword(s) {
                                out.push(ManifestIssue {
                                    line: 0,
                                    error: true,
                                    code: Code::E108,
                                    message: format!("field `keywords`: {msg}"),
                                });
                            }
                        }
                        _ => out.push(ManifestIssue {
                            line: 0,
                            error: true,
                            code: Code::E108,
                            message: "field `keywords` must be strings".to_string(),
                        }),
                    }
                }
                if items.len() > MAX_KEYWORDS {
                    out.push(ManifestIssue {
                        line: 0,
                        error: true,
                        code: Code::E108,
                        message: format!(
                            "field `keywords` holds {} entries, at most {MAX_KEYWORDS} allowed",
                            items.len()
                        ),
                    });
                }
            }
            _ => out.push(ManifestIssue {
                line: 0,
                error: true,
                code: Code::E108,
                message: "field `keywords` must be an array".to_string(),
            }),
        }
    }
    if let Some(w) = obj_get(top, "workspace") {
        let obj = match w {
            ConfigValue::Object(_) => w,
            _ => {
                out.push(ManifestIssue {
                    line: 0,
                    error: true,
                    code: Code::E108,
                    message: "field `workspace` must be an object".to_string(),
                });
                return out;
            }
        };
        for (key, _) in object_fields(obj) {
            if !WORKSPACE_KEYS.contains(&key.as_str()) {
                out.push(ManifestIssue {
                    line: 0,
                    error: false,
                    code: Code::W201,
                    message: format!("unrecognized field `workspace.{key}`, it is ignored"),
                });
            }
        }
        if let (Some(root), Some(ConfigValue::Array(members))) = (root, obj_get(obj, "members")) {
            for member in members {
                if let ConfigValue::String(pattern) = member {
                    let base = pattern.strip_suffix("/*").unwrap_or(pattern);
                    if !root.join(base).is_dir() {
                        out.push(ManifestIssue {
                            line: 0,
                            error: false,
                            code: Code::W201,
                            message: format!("workspace member `{pattern}` not found"),
                        });
                    }
                }
            }
        }
    }
    if let Some(reg) = obj_get(top, "registry") {
        if let Err(msg) = check_registry_table(reg) {
            out.push(ManifestIssue { line: 0, error: true, code: Code::E108, message: format!("registry: {msg}") });
        }
        if let ConfigValue::Object(fields) = reg {
            for (key, _) in fields {
                if !REGISTRY_KEYS.contains(&key.as_str()) {
                    out.push(ManifestIssue {
                        line: 0,
                        error: false,
                        code: Code::W201,
                        message: format!("unrecognized field `registry.{key}`, it is ignored"),
                    });
                }
            }
        }
    }
    if let Some(ConfigValue::Object(entries)) = obj_get(top, "registries") {
        for (scope, table) in entries {
            if let Err(msg) = check_registry_table(table) {
                out.push(ManifestIssue { line: 0, error: true, code: Code::E108, message: format!("registries.{scope}: {msg}") });
            }
            if let ConfigValue::Object(fields) = table {
                for (key, _) in fields {
                    if !REGISTRY_KEYS.contains(&key.as_str()) {
                        out.push(ManifestIssue {
                            line: 0,
                            error: false,
                            code: Code::W201,
                            message: format!("unrecognized field `registries.{scope}.{key}`, it is ignored"),
                        });
                    }
                }
            }
        }
    } else if obj_get(top, "registries").is_some() {
        out.push(ManifestIssue {
            line: 0,
            error: true,
            code: Code::E108,
            message: "field `registries` must be an object".to_string(),
        });
    }
    if let Some(a) = obj_get(top, "artifacts")
        && let Err(msg) = check_artifact_decl(a)
    {
        out.push(ManifestIssue { line: 0, error: true, code: Code::E108, message: msg });
    }
    if let Some(a) = obj_get(top, "rustBridgeArtifacts")
        && let Err(msg) = check_artifact_decl(a)
    {
        out.push(ManifestIssue {
            line: 0,
            error: true,
            code: Code::E108,
            message: format!("field `rustBridgeArtifacts`: {msg}"),
        });
    }
    if let Some(l) = obj_get(top, "license") {
        match l {
            ConfigValue::String(s) if crate::license::is_known_spdx(s) => {}
            ConfigValue::String(s) => out.push(ManifestIssue {
                line: 0,
                error: true,
                code: Code::E108,
                message: format!(
                    "field `license` `{s}` is not a known SPDX id (expected one of {})",
                    crate::license::KNOWN_SPDX.join(", ")
                ),
            }),
            _ => out.push(ManifestIssue {
                line: 0,
                error: true,
                code: Code::E108,
                message: "field `license` must be a string".to_string(),
            }),
        }
    }
    if let Some(n) = obj_get(top, "native") {
        match n {
            ConfigValue::Object(entries) => {
                for (k, v) in entries {
                    if let Err(msg) = check_native_pin(k, v) {
                        out.push(ManifestIssue { line: 0, error: true, code: Code::E108, message: msg });
                    }
                }
            }
            _ => out.push(ManifestIssue {
                line: 0,
                error: true,
                code: Code::E108,
                message: "field `native` must be an object".to_string(),
            }),
        }
    }
    if let Some(t) = obj_get(top, "tasks") {
        match t {
            ConfigValue::Object(entries) => {
                for (k, v) in entries {
                    if k == "bindgen" {
                        out.push(ManifestIssue {
                            line: 0,
                            error: true,
                            code: Code::E108,
                            message: "task `bindgen` is reserved for the bindgen driver (declare `bindgen: { ... }` instead)".to_string(),
                        });
                    } else if let Err(msg) = check_task_def(k, v) {
                        out.push(ManifestIssue { line: 0, error: true, code: Code::E108, message: msg });
                    }
                }
            }
            _ => out.push(ManifestIssue {
                line: 0,
                error: true,
                code: Code::E108,
                message: "field `tasks` must be an object".to_string(),
            }),
        }
    }
    if let Some(b) = obj_get(top, "bindgen")
        && let Err(msg) = check_bindgen_driver(b)
    {
        out.push(ManifestIssue { line: 0, error: true, code: Code::E108, message: msg });
    }
    if obj_get(top, "artifacts").is_none() {
        for (key, title) in native_froms {
            out.push(ManifestIssue {
                line: 0,
                error: true,
                code: Code::E108,
                message: format!("dependency `{key}`: `from: \"{title}\"` names a title in the package's own `artifacts` image (declare `artifacts: \"host/org/repo\"` first)"),
            });
        }
    }
    out
}

fn doc_too_deep(dir: &Path, base: &Path) -> Option<String> {
    let mut paths: Vec<PathBuf> = std::fs::read_dir(dir)
        .ok()?
        .flatten()
        .map(|e| e.path())
        .collect();
    paths.sort();
    for path in paths {
        if path.is_dir() {
            if let Some(hit) = doc_too_deep(&path, base) {
                return Some(hit);
            }
        } else if path.is_file() {
            if let Ok(rel) = path.strip_prefix(base)
                && rel.components().count() > 2
            {
                return Some(rel.to_string_lossy().replace('\\', "/"));
            }
        }
    }
    None
}

fn object_fields(v: &ConfigValue) -> &[(String, ConfigValue)] {
    match v {
        ConfigValue::Object(fields) => fields,
        _ => &[],
    }
}

fn field_line(
    text: &str,
    module: &crate::ast::Module,
    path: &[&str],
    key: &str,
) -> usize {
    for decl in module.decls.iter() {
        if let crate::ast::Decl::ExportDefault(d) = &decl.node {
            if let Some(line) = find_key_line(&d.expr, path, key) {
                return span_line(text, line);
            }
        }
    }
    0
}

fn find_key_line(e: &crate::ast::Spanned<crate::ast::Expr>, path: &[&str], key: &str) -> Option<u32> {
    use crate::ast::{Expr, MapEntry, RecordEntry};
    let entries: Vec<(&str, &crate::ast::Spanned<crate::ast::Expr>)> = match &e.node {
        Expr::Record(fields) => fields
            .iter()
            .filter_map(|f| match f {
                RecordEntry::Field(k, v) => Some((&**k, v)),
                RecordEntry::Spread(_) => None,
            })
            .collect(),
        Expr::MapLiteral(entries) => entries
            .iter()
            .filter_map(|f| match f {
                MapEntry::Field(k, v) => Some((&**k, v)),
                MapEntry::Spread(_) => None,
            })
            .collect(),
        _ => return None,
    };
    for (k, v) in entries {
        if path.is_empty() {
            if k == key {
                return Some(v.span.start);
            }
        } else if k == path[0] {
            if path.len() == 1 {
                return find_key_line(v, &[], key);
            }
            return find_key_line(v, &path[1..], key);
        }
    }
    None
}
pub fn format_manifest_text(text: &str) -> Result<String, String> {
    crate::fmt::format_source(text).map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::eval::{ConfigTarget, ConfigValue, eval_module};

    fn target() -> ConfigTarget {
        ConfigTarget {
            os: "linux".to_string(),
            arch: "x86_64".to_string(),
            env: "gnu".to_string(),
        }
    }

    fn parse(text: &str) -> ProjectConfig {
        parse_config(text).unwrap_or_else(|e| panic!("parse failed: {e}\n---\n{text}"))
    }

    #[test]
    fn load_from_dir_cache_hit_shares_allocation() {
        let dir = crate::scratch::dir("pcfg-cache-arc");
        std::fs::write(
            dir.join(MANIFEST_FILE),
            "export default {\n    project: { name: \"demo\", version: \"0.1.0\" }\n}\n",
        )
        .unwrap();
        let first = ProjectConfig::load_from_dir(&dir).unwrap().unwrap();
        let second = ProjectConfig::load_from_dir(&dir).unwrap().unwrap();
        assert!(Arc::ptr_eq(&first, &second));
        assert_eq!(first.name, "demo");
    }

    #[test]
    fn load_from_dir_workspace_only_manifest_has_no_package_config() {
        let dir = crate::scratch::dir("pcfg-workspace-only");
        std::fs::write(
            dir.join(MANIFEST_FILE),
            "export default {\n    workspace: { members: [\"alpha\"] }\n}\n",
        )
        .unwrap();
        assert!(ProjectConfig::load_from_dir(&dir).unwrap().is_none());
        let manifest = load_manifest(&dir).unwrap().unwrap();
        assert!(manifest.project.is_none());
        assert!(manifest.workspace.is_some());
    }

    fn write_project(dir: &Path, name: &str) {
        std::fs::create_dir_all(dir).unwrap();
        std::fs::write(
            dir.join(MANIFEST_FILE),
            format!(
                "export default {{\n    project: {{ name: \"{name}\", version: \"0.1.0\" }}\n}}\n"
            ),
        )
        .unwrap();
    }

    #[test]
    fn workspace_root_wins_for_members_but_not_nested_projects() {
        let ws = crate::scratch::dir("pcfg-ws-scope");
        std::fs::create_dir_all(&ws).unwrap();
        std::fs::write(
            ws.join(MANIFEST_FILE),
            "export default {\n    workspace: { members: [\"alpha\"] }\n}\n",
        )
        .unwrap();
        let alpha = ws.join("alpha");
        write_project(&alpha, "alpha");
        let alpha_src = alpha.join("src");
        std::fs::create_dir_all(&alpha_src).unwrap();
        let demo = alpha.join("examples").join("demo");
        write_project(&demo, "demo");
        let demo_src = demo.join("src");
        std::fs::create_dir_all(&demo_src).unwrap();
        let canon = |p: &Path| std::fs::canonicalize(p).unwrap();
        assert_eq!(find_workspace_root(&ws), Some(canon(&ws)));
        assert_eq!(find_workspace_root(&alpha), Some(canon(&ws)));
        assert_eq!(find_workspace_root(&alpha_src), Some(canon(&ws)));
        assert_eq!(find_workspace_root(&demo), Some(canon(&demo)));
        assert_eq!(find_workspace_root(&demo_src), Some(canon(&demo)));
        assert_eq!(
            find_workspace_root_strict(&demo),
            Some(canon(&ws))
        );
    }

    #[test]
    fn workspace_root_wins_for_glob_members_but_not_nested_projects() {
        let ws = crate::scratch::dir("pcfg-ws-glob-scope");
        std::fs::create_dir_all(&ws).unwrap();
        std::fs::write(
            ws.join(MANIFEST_FILE),
            "export default {\n    workspace: { members: [\"crates/*\"] }\n}\n",
        )
        .unwrap();
        let one = ws.join("crates").join("one");
        write_project(&one, "one");
        let tool = one.join("tool");
        write_project(&tool, "tool");
        let canon = |p: &Path| std::fs::canonicalize(p).unwrap();
        assert_eq!(find_workspace_root(&one), Some(canon(&ws)));
        assert_eq!(find_workspace_root(&tool), Some(canon(&tool)));
    }

    #[test]
    fn load_from_dir_missing_project_and_workspace_errors() {
        let dir = crate::scratch::dir("pcfg-no-project");
        std::fs::write(
            dir.join(MANIFEST_FILE),
            "export default {\n    entries: { main: \"src/app.rnx\" }\n}\n",
        )
        .unwrap();
        let err = ProjectConfig::load_from_dir(&dir).unwrap_err();
        assert!(err.message.contains("missing `project` object"), "{}", err.message);
    }

    #[test]
    fn package_names_accept_optional_scope() {
        for ok in ["colony", "http-lite", "@std/fs", "@rovelstars/argparse"] {
            assert!(is_package_name(ok), "{ok}");
        }
        for bad in ["", "@std/", "@/fs", "@Std/fs", "@std/Fs", "has space", "@a/b/c"] {
            assert!(!is_package_name(bad), "{bad}");
        }
    }

    #[test]
    fn parses_project_with_comments_and_inline_objects() {
        let c = parse(
            "// sample manifest\n\
             export default {\n\
                 project: {\n\
                     name: \"demo\", // core fields\n\
                     version: \"0.1.0\"\n\
                 },\n\
                 entries: {\n\
                     main: \"src/app.rnx\" // trailing comment\n\
                 },\n\
                 dependencies: {\n\
                     physics_2d: { path: \"../physics_2d\" },\n\
                     helper: \"libs/helper\"\n\
                 }\n\
             }\n",
        );
        assert_eq!(c.name, "demo");
        assert_eq!(c.version, "0.1.0");
        assert_eq!(c.entries.main, "src/app.rnx");
        assert_eq!(
            c.main_path(Path::new("/root")),
            Path::new("/root/src/app.rnx")
        );
        assert_eq!(
            c.dependencies["physics_2d"],
            DependencySpec::Path {
                path: PathBuf::from("../physics_2d"),
                link: crate::license::LinkPreference::Auto,
            }
        );
        assert_eq!(
            c.dependencies["helper"],
            DependencySpec::Path {
                path: PathBuf::from("libs/helper"),
                link: crate::license::LinkPreference::Auto,
            }
        );
    }

    #[test]
    fn entry_defaults_and_unknown_keys_are_ignored() {
        let c = parse(
            "export default {\n\
                 project: { name: \"demo\", version: \"0.1.0\" },\n\
                 extra_thing: 1\n\
             }\n",
        );
        assert_eq!(c.entries.main, DEFAULT_ENTRY);
        assert_eq!(c.entries.lib, None);
        assert_eq!(c.entries.docs, None);
        assert!(c.entries.bins.is_empty());
        assert!(c.dependencies.is_empty());
        assert_eq!(c.permissions, None);
        assert!(c.keywords.is_empty());
    }

    #[test]
    fn parses_entries_lib_docs_and_bins() {
        let c = parse(
            "export default {\n\
                 project: { name: \"demo\", version: \"0.1.0\" },\n\
                 entries: {\n\
                     main: \"src/main.rnx\",\n\
                     lib: \"src/lib.rnx\",\n\
                     docs: \"docs/\",\n\
                     bins: { tool: \"src/bin/tool.rnx\" }\n\
                 }\n\
             }\n",
        );
        assert_eq!(c.entries.main, "src/main.rnx");
        assert_eq!(c.entries.lib.as_deref(), Some("src/lib.rnx"));
        assert_eq!(c.entries.docs.as_deref(), Some("docs/"));
        assert_eq!(
            c.entries.bins.get("tool").map(String::as_str),
            Some("src/bin/tool.rnx")
        );
        let root = Path::new("/root");
        assert_eq!(c.main_path(root), Path::new("/root/src/main.rnx"));
        assert_eq!(c.lib_path(root), Some(Path::new("/root/src/lib.rnx").to_path_buf()));
        assert_eq!(
            c.bin_path(root, "tool"),
            Some(Path::new("/root/src/bin/tool.rnx").to_path_buf())
        );
        assert_eq!(c.bin_path(root, "missing"), None);
    }

    #[test]
    fn parses_entries_cabi_and_roundtrips() {
        let c = parse(
            "export default {\n\
                 project: { name: \"demo\", version: \"0.1.0\" },\n\
                 entries: {\n\
                     main: \"src/main.rnx\",\n\
                     cabi: \"src/cabi.rnx\"\n\
                 }\n\
             }\n",
        );
        assert_eq!(c.entries.cabi.as_deref(), Some("src/cabi.rnx"));
        assert_eq!(c.entries.lib, None);
        let root = Path::new("/root");
        assert_eq!(
            c.cabi_path(root),
            Some(Path::new("/root/src/cabi.rnx").to_path_buf())
        );
        let text = manifest_to_rnx(&Manifest {
            project: Some(Arc::new(c.clone())),
            workspace: None,
        });
        assert!(text.contains("cabi: \"src/cabi.rnx\""), "{text}");
        let back = parse_config(&text).unwrap();
        assert_eq!(back.entries.cabi.as_deref(), Some("src/cabi.rnx"));
    }

    #[test]
    fn entry_and_edition_are_hard_errors() {
        let e = parse_config(
            "export default {\n\
                 project: { name: \"demo\", version: \"0.1.0\", entry: \"src/main.rnx\" }\n\
             }\n",
        )
        .unwrap_err();
        assert!(e.contains("`entry` was removed"), "{e}");
        let e = parse_config(
            "export default {\n\
                 project: { name: \"demo\", version: \"0.1.0\", edition: \"2026\" }\n\
             }\n",
        )
        .unwrap_err();
        assert!(e.contains("`edition` was removed"), "{e}");
        for text in [
            "export default {\n    project: { name: \"a\", version: \"0.1.0\", entry: \"src/main.rnx\" }\n}\n",
            "export default {\n    project: { name: \"a\", version: \"0.1.0\", edition: \"2026\" }\n}\n",
        ] {
            let issues = validate_manifest_text(text, None);
            assert!(
                issues.iter().any(|i| i.error && i.code == Code::E108 && i.message.contains("was removed")),
                "{issues:?}"
            );
        }
    }

    #[test]
    fn sandbox_key_falls_back_to_ignored_unknown_key() {
        let text = "export default {\n    project: { name: \"a\", version: \"0.1.0\" },\n    sandbox: \"strict\"\n}\n";
        let issues = validate_manifest_text(text, None);
        assert!(
            issues.iter().any(|i| !i.error
                && i.code == Code::W201
                && i.message.contains("`sandbox`")),
            "{issues:?}"
        );
    }

    #[test]
    fn parses_git_semver_and_native_deps() {
        let c = parse(
            "export default {\n\
                 project: { name: \"demo\", version: \"0.1.0\" },\n\
                 dependencies: {\n\
                     algo: { git: \"https://github.com/example/algo\", branch: \"main\" },\n\
                     json: \"^1.2.0\",\n\
                     zlib: { native: \"z\", system: true },\n\
                     vendored: { native: \"gui\", path: \"./native\" }\n\
                 }\n\
             }\n",
        );
        assert_eq!(
            c.dependencies["algo"],
            DependencySpec::Git {
                git: "https://github.com/example/algo".to_string(),
                rev: "main".to_string(),
                link: crate::license::LinkPreference::Auto,
            }
        );
        assert_eq!(
            c.dependencies["json"],
            DependencySpec::Semver { version: "^1.2.0".to_string(), link: crate::license::LinkPreference::Auto }
        );
        assert_eq!(
            c.dependencies["zlib"],
            DependencySpec::Native { lib: "z".to_string(), system: true, path: None, version: None, from: None, link: crate::license::LinkPreference::Auto }
        );
        assert_eq!(
            c.dependencies["vendored"],
            DependencySpec::Native {
                lib: "gui".to_string(),
                system: false,
                path: Some(PathBuf::from("./native")),
                version: None,
                from: None,
                link: crate::license::LinkPreference::Auto,
            }
        );
    }

    #[test]
    fn rejects_native_mixed_with_other_sources() {
        let e = parse_config(
            "export default {\n\
                 project: { name: \"demo\", version: \"0.1.0\" },\n\
                 dependencies: { zlib: { native: \"z\", git: \"https://example.com/z\" } }\n\
             }\n",
        )
        .unwrap_err();
        assert!(e.contains("must not mix"), "{e}");
    }

    #[test]
    fn native_version_and_from_parse_and_round_trip() {
        let c = parse(
            "export default {\n\
                 project: { name: \"demo\", version: \"0.1.0\" },\n\
                 artifacts: \"ghcr.io/org/demo\",\n\
                 dependencies: {\n\
                     zlib: { native: \"z\", system: true, version: \">=1.2.0\" },\n\
                     codec: { native: \"codec\", from: \"libcodec.so\" }\n\
                 }\n\
             }\n",
        );
        assert_eq!(
            c.dependencies["zlib"],
            DependencySpec::Native {
                lib: "z".to_string(),
                system: true,
                path: None,
                version: Some(">=1.2.0".to_string()),
                from: None,
                link: crate::license::LinkPreference::Auto,
            }
        );
        assert_eq!(
            c.dependencies["codec"],
            DependencySpec::Native {
                lib: "codec".to_string(),
                system: false,
                path: None,
                version: None,
                from: Some("libcodec.so".to_string()),
                link: crate::license::LinkPreference::Auto,
            }
        );
        let m = parse_manifest(
            "export default {\n\
                 project: { name: \"demo\", version: \"0.1.0\" },\n\
                 artifacts: \"ghcr.io/org/demo\",\n\
                 dependencies: { codec: { native: \"codec\", from: \"libcodec.so\" } }\n\
             }\n",
        )
        .unwrap();
        let out = manifest_to_rnx(&Manifest { project: m.0.clone().map(Arc::new), workspace: m.1.clone() });
        assert!(out.contains("from:"), "{out}");
        let again = parse_manifest(&out).unwrap().0.unwrap();
        assert_eq!(again.dependencies, m.0.unwrap().dependencies);
    }

    #[test]
    fn native_rejects_bad_source_combinations() {
        for (text, needle) in [
            (
                "export default {\n    project: { name: \"demo\", version: \"0.1.0\" },\n    artifacts: \"ghcr.io/org/demo\",\n    dependencies: { z: { native: \"z\", system: true, from: \"libz.so\" } }\n}\n",
                "cannot combine",
            ),
            (
                "export default {\n    project: { name: \"demo\", version: \"0.1.0\" },\n    dependencies: { z: { native: \"z\", system: true, path: \"./z\" } }\n}\n",
                "cannot combine",
            ),
            (
                "export default {\n    project: { name: \"demo\", version: \"0.1.0\" },\n    dependencies: { z: { native: \"z\", path: \"./z\", version: \"^1.0.0\" } }\n}\n",
                "cannot combine",
            ),
            (
                "export default {\n    project: { name: \"demo\", version: \"0.1.0\" },\n    dependencies: { z: { native: \"z\", path: \"./z\", from: \"libz.so\" } }\n}\n",
                "cannot combine",
            ),
            (
                "export default {\n    project: { name: \"demo\", version: \"0.1.0\" },\n    dependencies: { z: { native: \"z\", system: true, version: \"nonsense!!\" } }\n}\n",
                "not a valid range",
            ),
            (
                "export default {\n    project: { name: \"demo\", version: \"0.1.0\" },\n    dependencies: { z: { native: \"z\", from: \"libz.so\" } }\n}\n",
                "own `artifacts` image",
            ),
        ] {
            let e = parse_config(text).unwrap_err();
            assert!(e.contains(needle), "{e} for {text}");
            let issues = validate_manifest_text(text, None);
            assert!(
                issues.iter().any(|i| i.error && i.code == Code::E108),
                "{issues:?} for {text}"
            );
        }
    }

    #[test]
    fn native_pins_parse_and_reject_bad_shapes() {
        let c = parse(
            "export default {\n\
                 project: { name: \"demo\", version: \"0.1.0\" },\n\
                 dependencies: { zlib: { native: \"z\", system: true } },\n\
                 native: { zlib: { system: true, version: \">=1.2.0\" } }\n\
             }\n",
        );
        assert_eq!(
            c.native_pins["zlib"],
            NativePin { system: true, version: Some(">=1.2.0".to_string()), from: None }
        );
        for (text, needle) in [
            (
                "export default {\n    project: { name: \"demo\", version: \"0.1.0\" },\n    native: { zlib: { version: \"^1.0.0\" } }\n}\n",
                "missing required field `system`",
            ),
            (
                "export default {\n    project: { name: \"demo\", version: \"0.1.0\" },\n    native: { zlib: { system: \"yes\" } }\n}\n",
                "must be a boolean",
            ),
            (
                "export default {\n    project: { name: \"demo\", version: \"0.1.0\" },\n    native: { zlib: { system: true, from: \"libz.so\" } }\n}\n",
                "cannot combine",
            ),
            (
                "export default {\n    project: { name: \"demo\", version: \"0.1.0\" },\n    native: { zlib: \"system\" }\n}\n",
                "must be an object",
            ),
            (
                "export default {\n    project: { name: \"demo\", version: \"0.1.0\" },\n    native: [\"zlib\"]\n}\n",
                "must be an object",
            ),
        ] {
            let e = parse_config(text).unwrap_err();
            assert!(e.contains(needle), "{e} for {text}");
            let issues = validate_manifest_text(text, None);
            assert!(
                issues.iter().any(|i| i.error && i.code == Code::E108),
                "{issues:?} for {text}"
            );
        }
    }

    #[test]
    fn tasks_parse_refs_bodies_and_meta() {
        let c = parse(
            "export default {\n\
                 project: { name: \"demo\", version: \"0.1.0\" },\n\
                 tasks: {\n\
                     check: { steps: [{ shell: \"rnx check\" }, { shell: \"rnx lint\" }] },\n\
                     matrix: { steps: [{ shell: \"rnx build --target x\" }], matrix: [\"x86_64-unknown-linux-gnu\"] },\n\
                     icons: { file: \"tools/icons.rnx\", export: true, description: \"Render icons\", runs_in: \"project\", inputs: [\"assets/*\"], outputs: [\"build/icons/*\"] },\n\
                     all: { tasks: [\"check\", \"matrix\", \"@std/app#bundle\"], strategy: \"parallel\", on_failure: \"continue\" }\n\
                 }\n\
             }\n",
        );
        assert_eq!(
            c.tasks["check"],
            TaskDef::Steps {
                meta: TaskMeta::default(),
                steps: vec![
                    TaskStep::Shell("rnx check".to_string()),
                    TaskStep::Shell("rnx lint".to_string()),
                ],
                matrix: Vec::new(),
            }
        );
        assert_eq!(
            c.tasks["matrix"],
            TaskDef::Steps {
                meta: TaskMeta::default(),
                steps: vec![TaskStep::Shell("rnx build --target x".to_string())],
                matrix: vec!["x86_64-unknown-linux-gnu".to_string()],
            }
        );
        assert_eq!(
            c.tasks["icons"],
            TaskDef::File {
                meta: TaskMeta {
                    export: true,
                    runs_in: RunsIn::Project,
                    description: Some("Render icons".to_string()),
                    inputs: vec!["assets/*".to_string()],
                    outputs: vec!["build/icons/*".to_string()],
                },
                path: "tools/icons.rnx".to_string(),
            }
        );
        assert_eq!(
            c.tasks["all"],
            TaskDef::Group {
                meta: TaskMeta::default(),
                tasks: vec![
                    TaskRef::Local("check".to_string()),
                    TaskRef::Local("matrix".to_string()),
                    TaskRef::Imported {
                        package: "@std/app".to_string(),
                        task: "bundle".to_string(),
                    },
                ],
                strategy: TaskStrategy::Parallel,
                on_failure: TaskOnFailure::Continue,
            }
        );
        let m = parse_manifest(
            "export default {\n\
                 project: { name: \"demo\", version: \"0.1.0\" },\n\
                 tasks: { check: { steps: [{ shell: \"rnx check\" }] }, all: [\"check\"] }\n\
             }\n",
        )
        .unwrap();
        let out = manifest_to_rnx(&Manifest { project: m.0.clone().map(Arc::new), workspace: m.1.clone() });
        assert!(out.contains("tasks:"), "{out}");
        let again = parse_manifest(&out).unwrap().0.unwrap();
        assert_eq!(again.tasks, m.0.unwrap().tasks);
        for (text, needle) in [
            (
                "export default {\n    project: { name: \"demo\", version: \"0.1.0\" },\n    tasks: { bindgen: [\"x\"] }\n}\n",
                "reserved",
            ),
            (
                "export default {\n    project: { name: \"demo\", version: \"0.1.0\" },\n    tasks: { bad: { steps: [{ shell: \"ok\" }], tasks: [\"ok\"] } }\n}\n",
                "exactly one of",
            ),
            (
                "export default {\n    project: { name: \"demo\", version: \"0.1.0\" },\n    tasks: { bad: { tasks: [\"x\"], strategy: \"sideways\" } }\n}\n",
                "must be `serial` or `parallel`",
            ),
            (
                "export default {\n    project: { name: \"demo\", version: \"0.1.0\" },\n    tasks: { bad: { tasks: [] } }\n}\n",
                "must not be empty",
            ),
            (
                "export default {\n    project: { name: \"demo\", version: \"0.1.0\" },\n    tasks: { bad: { steps: [{ shell: \"ok\" }], matrix: [\"nope\"] } }\n}\n",
                "must be arch-vendor-os-env triples",
            ),
            (
                "export default {\n    project: { name: \"demo\", version: \"0.1.0\" },\n    tasks: [\"x\"]\n}\n",
                "must be an object",
            ),
            (
                "export default {\n    project: { name: \"demo\", version: \"0.1.0\" },\n    tasks: { bad: { steps: [\"ok\"] } }\n}\n",
                "a command must be",
            ),
            (
                "export default {\n    project: { name: \"demo\", version: \"0.1.0\" },\n    tasks: { bad: { file: \"a.rnx\", export: true } }\n}\n",
                "needs a `description`",
            ),
            (
                "export default {\n    project: { name: \"demo\", version: \"0.1.0\" },\n    tasks: { bad: { file: \"../a.rnx\" } }\n}\n",
                "must be relative",
            ),
            (
                "export default {\n    project: { name: \"demo\", version: \"0.1.0\" },\n    tasks: { bad: { tasks: [\"#x\"] } }\n}\n",
                "not a task reference",
            ),
            (
                "export default {\n    project: { name: \"demo\", version: \"0.1.0\" },\n    tasks: { bad: { tasks: [\"self#x\"] } }\n}\n",
                "is not a package",
            ),
        ] {
            let e = parse_config(text).unwrap_err();
            assert!(e.contains(needle), "{e} for {text}");
            let issues = validate_manifest_text(text, None);
            assert!(
                issues.iter().any(|i| i.error && i.code == Code::E108),
                "{issues:?} for {text}"
            );
        }
    }

    #[test]
    fn bindgen_driver_parses_and_round_trips() {
        let c = parse(
            "export default {\n\
                 project: { name: \"demo\", version: \"0.1.0\" },\n\
                 bindgen: {\n\
                     headers: [\"include/foo.h\"],\n\
                     include: [\"include\"],\n\
                     prefix: [\"foo_\"],\n\
                     skip: [\"foo_debug\"],\n\
                     native_lib: \"foo\",\n\
                     upstream: \"foo-src\",\n\
                     outputs: { \"src/gen\": { title: \"foo.rnx\", target: \"x86_64-unknown-linux-gnu\" } }\n\
                 }\n\
             }\n",
        );
        let driver = c.bindgen.unwrap();
        assert_eq!(driver.headers, vec!["include/foo.h".to_string()]);
        assert_eq!(driver.native_lib.as_deref(), Some("foo"));
        assert_eq!(
            driver.outputs["src/gen"],
            BindgenOutputDecl { title: "foo.rnx".to_string(), target: Some("x86_64-unknown-linux-gnu".to_string()) }
        );
        assert_eq!(driver.case, None);
        assert!(driver.rename.is_empty());
        for (text, needle) in [
            (
                "export default {\n    project: { name: \"demo\", version: \"0.1.0\" },\n    bindgen: { outputs: { \"x\": { title: \"a.rnx\" } } }\n}\n",
                "missing required field `headers`",
            ),
            (
                "export default {\n    project: { name: \"demo\", version: \"0.1.0\" },\n    bindgen: { headers: [], outputs: { \"x\": { title: \"a.rnx\" } } }\n}\n",
                "at least one header",
            ),
            (
                "export default {\n    project: { name: \"demo\", version: \"0.1.0\" },\n    bindgen: { headers: [\"a.h\"], outputs: {} }\n}\n",
                "at least one output",
            ),
            (
                "export default {\n    project: { name: \"demo\", version: \"0.1.0\" },\n    bindgen: { headers: [\"a.h\"], outputs: { \"x\": { title: \"../evil.rnx\" } } }\n}\n",
                "must be a plain filename",
            ),
        ] {
            let e = parse_config(text).unwrap_err();
            assert!(e.contains(needle), "{e} for {text}");
            let issues = validate_manifest_text(text, None);
            assert!(
                issues.iter().any(|i| i.error && i.code == Code::E108),
                "{issues:?} for {text}"
            );
        }
    }

    #[test]
    fn bindgen_driver_case_and_rename_parse_and_round_trip() {
        let c = parse(
            "export default {\n\
                 project: { name: \"demo\", version: \"0.1.0\" },\n\
                 bindgen: {\n\
                     headers: [\"include/foo.h\"],\n\
                     case: \"camel\",\n\
                     rename: [\"foo_open=openDb\"],\n\
                     native_lib: \"foo\",\n\
                     outputs: { \"src/gen\": { title: \"foo.rnx\" } }\n\
                 }\n\
             }\n",
        );
        let driver = c.bindgen.unwrap();
        assert_eq!(driver.case.as_deref(), Some("camel"));
        assert_eq!(driver.rename, vec!["foo_open=openDb".to_string()]);
        let rendered = super::bindgen_driver_to_rnx(&driver);
        assert!(rendered.contains("case: \"camel\""), "{rendered}");
        assert!(rendered.contains("rename: [\"foo_open=openDb\"]"), "{rendered}");
        for (text, needle) in [
            (
                "export default {\n    project: { name: \"demo\", version: \"0.1.0\" },\n    bindgen: { headers: [\"a.h\"], case: \"snake\", outputs: { \"x\": { title: \"a.rnx\" } } }\n}\n",
                "bad case mode",
            ),
            (
                "export default {\n    project: { name: \"demo\", version: \"0.1.0\" },\n    bindgen: { headers: [\"a.h\"], rename: [\"oops\"], outputs: { \"x\": { title: \"a.rnx\" } } }\n}\n",
                "bad rename",
            ),
        ] {
            let e = parse_config(text).unwrap_err();
            assert!(e.contains(needle), "{e} for {text}");
        }
    }

    #[test]
    fn evaluates_spread_and_conditionals() {
        let module = Parser::parse_module(
            "const commonDeps = { json: \"1.2.0\" }\n\
             export default {\n\
                 project: { name: \"demo\", version: \"0.1.0\" },\n\
                 dependencies: {\n\
                     ...commonDeps,\n\
                     zlib: target.os == \"windows\" ? { native: \"zlibstatic\", system: true } : { native: \"z\", system: true },\n\
                     gui: switch (target.arch) { case \"aarch64\": { native: \"gui_arm\" } default: { native: \"gui_x86\" } }\n\
                 },\n\
                 permissions: [{ perm: \"fs:read:/data\", reason: \"fixtures\" }, \"net:http:https://example.com\"]\n\
             }\n",
        )
        .unwrap();
        let v = eval_module(&module, target()).unwrap();
        let c = parse_manifest(
            "const commonDeps = { json: \"1.2.0\" }\n\
             export default {\n\
                 project: { name: \"demo\", version: \"0.1.0\" },\n\
                 dependencies: {\n\
                     ...commonDeps,\n\
                     zlib: target.os == \"windows\" ? { native: \"zlibstatic\", system: true } : { native: \"z\", system: true },\n\
                     gui: switch (target.arch) { case \"aarch64\": { native: \"gui_arm\" } default: { native: \"gui_x86\" } }\n\
                 },\n\
                 permissions: [{ perm: \"fs:read:/data\", reason: \"fixtures\" }, \"net:http:https://example.com\"]\n\
             }\n",
        )
        .unwrap()
        .0
        .unwrap();
        assert_eq!(v.get("project").and_then(|p| p.get("name")), Some(&ConfigValue::String("demo".to_string())));
        assert_eq!(
            c.dependencies["json"],
            DependencySpec::Semver { version: "1.2.0".to_string(), link: crate::license::LinkPreference::Auto }
        );
        assert_eq!(
            c.dependencies["zlib"],
            DependencySpec::Native { lib: "z".to_string(), system: true, path: None, version: None, from: None, link: crate::license::LinkPreference::Auto }
        );
        assert_eq!(
            c.dependencies["gui"],
            DependencySpec::Native { lib: "gui_x86".to_string(), system: false, path: None, version: None, from: None, link: crate::license::LinkPreference::Auto }
        );
        assert_eq!(c.permissions, Some(vec![PermissionDecl { perm: "fs:read:/data".to_string(), reason: Some("fixtures".to_string()) }, PermissionDecl { perm: "net:http:https://example.com".to_string(), reason: None }]));
    }

    #[test]
    fn manifest_round_trips_through_serializer() {
        let text = "export default {\n\
             project: { name: \"demo\", version: \"0.1.0\" },\n\
             entries: { main: \"src/app.rnx\", bins: { tool: \"src/bin/tool.rnx\" } },\n\
             dependencies: { helper: \"libs/helper\", zlib: { native: \"z\", system: true } },\n\
             permissions: [{ perm: \"fs:read:/data\", reason: \"seed data\" }, \"term:write\"]\n\
         }\n";
        let m = parse_manifest(text).unwrap();
        let out = manifest_to_rnx(&Manifest { project: m.0.clone().map(Arc::new), workspace: m.1.clone() });
        assert!(!out.contains("entry:"), "{out}");
        assert!(!out.contains("edition"), "{out}");
        let again = parse_manifest(&out).unwrap();
        let (first, second) = (again.0.unwrap(), m.0.unwrap());
        assert_eq!(first.entries, second.entries);
        assert_eq!(first.dependencies, second.dependencies);
        assert_eq!(first.permissions, second.permissions);
        assert_eq!(
            first.permissions,
            Some(vec![
                PermissionDecl {
                    perm: "fs:read:/data".to_string(),
                    reason: Some("seed data".to_string())
                },
                PermissionDecl { perm: "term:write".to_string(), reason: None }
            ])
        );
    }

    #[test]
    fn registry_tables_parse_token_env_and_ca_cert() {
        let c = parse(
            "export default {\n\
             project: { name: \"demo\", version: \"0.1.0\" },\n\
             registry: { url: \"https://default.internal\", token_env: \"RNX_TOKEN\", ca_cert: \"corp.pem\" },\n\
             registries: { \"@acme\": { url: \"https://acme.internal\", token_env: \"ACME_TOKEN\" } }\n\
         }\n",
        );
        let reg = c.registry.expect("default registry parses");
        assert_eq!(reg.url, "https://default.internal");
        assert_eq!(reg.token_env.as_deref(), Some("RNX_TOKEN"));
        assert_eq!(reg.ca_cert.as_deref(), Some("corp.pem"));
        let scoped = c.registries.get("@acme").expect("scoped override parses");
        assert_eq!(scoped.url, "https://acme.internal");
        assert_eq!(scoped.token_env.as_deref(), Some("ACME_TOKEN"));
        assert_eq!(scoped.ca_cert, None);
    }

    #[test]
    fn publish_manifest_keeps_registry_keys_for_the_server_gate() {
        let m = parse_manifest(
            "export default {\n\
             project: { name: \"demo\", version: \"0.1.0\" },\n\
             registry: { url: \"https://default.internal\", token_env: \"RNX_TOKEN\" },\n\
             registries: { \"@acme\": { url: \"https://acme.internal\" } }\n\
         }\n",
        )
        .unwrap();
        let out = manifest_to_rnx_for_publish(&Manifest { project: m.0.map(Arc::new), workspace: m.1 });
        assert!(out.contains("token_env"), "{out}");
        assert!(out.contains("registries"), "{out}");
        let again = parse_manifest(&out).unwrap().0.expect("publish output reparses");
        assert_eq!(again.registry.expect("registry survives").token_env.as_deref(), Some("RNX_TOKEN"));
        assert!(again.registries.contains_key("@acme"));
    }

    #[test]
    fn permissions_accept_strings_tables_and_mixed() {
        let c = parse(
            "export default {\n\
                 project: { name: \"demo\", version: \"0.1.0\" },\n\
                 permissions: [\"term:write\", { perm: \"fs:read:/data\", reason: \"seed\" }]\n\
             }\n",
        );
        assert_eq!(
            c.permissions,
            Some(vec![
                PermissionDecl { perm: "term:write".to_string(), reason: None },
                PermissionDecl {
                    perm: "fs:read:/data".to_string(),
                    reason: Some("seed".to_string())
                }
            ])
        );
        let bare = parse(
            "export default {\n\
                 project: { name: \"demo\", version: \"0.1.0\" },\n\
                 permissions: { allowed: [\"fs:delegated\"] }\n\
             }\n",
        );
        assert_eq!(
            bare.permissions,
            Some(vec![PermissionDecl { perm: "fs:delegated".to_string(), reason: None }])
        );
    }

    #[test]
    fn permissions_reject_bad_perm_and_non_string_reason() {
        for (text, needle) in [
            (
                "export default {\n    project: { name: \"demo\", version: \"0.1.0\" },\n    permissions: [\"bogus:cap\"]\n}\n",
                "invalid permission",
            ),
            (
                "export default {\n    project: { name: \"demo\", version: \"0.1.0\" },\n    permissions: [{ perm: \"fs:read\", reason: \"x\" }]\n}\n",
                "invalid permission",
            ),
            (
                "export default {\n    project: { name: \"demo\", version: \"0.1.0\" },\n    permissions: [{ perm: \"term:write\", reason: 7 }]\n}\n",
                "must be a string",
            ),
            (
                "export default {\n    project: { name: \"demo\", version: \"0.1.0\" },\n    permissions: [{ reason: \"x\" }]\n}\n",
                "missing required field `perm`",
            ),
            (
                "export default {\n    project: { name: \"demo\", version: \"0.1.0\" },\n    permissions: [42]\n}\n",
                "must be strings or",
            ),
            (
                "export default {\n    project: { name: \"demo\", version: \"0.1.0\" },\n    permissions: { allowed: [{ perm: \"term:write\" }] }\n}\n",
                "must be strings",
            ),
        ] {
            let e = parse_config(text).unwrap_err();
            assert!(e.contains(needle), "{e} for {text}");
        }
    }

    #[test]
    fn permissions_reject_retired_spellings_with_migration_hint() {
        for (old, hint) in [
            ("sys:exec:git", "process:spawn:git"),
            ("unsafe:ffi", "c-ffi:<library>"),
            ("unsafe:raw_memory", "raw-pointers"),
            ("env:dump", "env:read:*"),
            ("fs:read:/tmp/*.txt", "<dir>/**"),
        ] {
            let text = format!(
                "export default {{\n    project: {{ name: \"demo\", version: \"0.1.0\" }},\n    permissions: [\"{old}\"]\n}}\n"
            );
            let e = parse_config(&text).unwrap_err();
            assert!(e.contains("invalid permission"), "{e}");
            assert!(e.contains(hint), "{e} for {old}");
        }
    }

    #[test]
    fn keywords_parse_and_round_trip() {
        let c = parse(
            "export default {\n\
                 project: { name: \"demo\", version: \"0.1.0\" },\n\
                 keywords: [\"http\", \"cli-2\", \"json5\"]\n\
             }\n",
        );
        assert_eq!(c.keywords, vec!["http".to_string(), "cli-2".to_string(), "json5".to_string()]);
        let m = parse_manifest(
            "export default {\n\
                 project: { name: \"demo\", version: \"0.1.0\" },\n\
                 keywords: [\"http\", \"cli-2\"]\n\
             }\n",
        )
        .unwrap();
        let out = manifest_to_rnx(&Manifest { project: m.0.clone().map(Arc::new), workspace: m.1.clone() });
        assert!(out.contains("keywords:"), "{out}");
        let again = parse_manifest(&out).unwrap().0.unwrap();
        assert_eq!(again.keywords, vec!["http".to_string(), "cli-2".to_string()]);
    }

    #[test]
    fn keywords_default_to_empty() {
        let c = parse("export default {\n    project: { name: \"demo\", version: \"0.1.0\" }\n}\n");
        assert!(c.keywords.is_empty());
    }

    #[test]
    fn keywords_reject_bad_shapes() {
        for (text, needle) in [
            (
                "export default {\n    project: { name: \"demo\", version: \"0.1.0\" },\n    keywords: [\"ok\", \"Bad\"]\n}\n",
                "lowercase",
            ),
            (
                "export default {\n    project: { name: \"demo\", version: \"0.1.0\" },\n    keywords: [\"has space\"]\n}\n",
                "lowercase",
            ),
            (
                "export default {\n    project: { name: \"demo\", version: \"0.1.0\" },\n    keywords: [\"under_score\"]\n}\n",
                "lowercase",
            ),
            (
                "export default {\n    project: { name: \"demo\", version: \"0.1.0\" },\n    keywords: [\"\"]\n}\n",
                "must not be empty",
            ),
            (
                "export default {\n    project: { name: \"demo\", version: \"0.1.0\" },\n    keywords: [\"aaaaaaaaaaaaaaaaaaaaaaaaa\"]\n}\n",
                "exceeds 24",
            ),
            (
                "export default {\n    project: { name: \"demo\", version: \"0.1.0\" },\n    keywords: [\"ok\", 7]\n}\n",
                "must be strings",
            ),
            (
                "export default {\n    project: { name: \"demo\", version: \"0.1.0\" },\n    keywords: \"http\"\n}\n",
                "must be an array",
            ),
        ] {
            let e = parse_config(text).unwrap_err();
            assert!(e.contains(needle), "{e} for {text}");
            let issues = validate_manifest_text(text, None);
            assert!(
                issues.iter().any(|i| i.error && i.code == Code::E108),
                "{issues:?} for {text}"
            );
        }
    }

    #[test]
    fn keywords_reject_too_many() {
        let words: Vec<String> = (0..13).map(|i| format!("kw-{i}")).collect();
        let list = words.iter().map(|w| format!("\"{w}\"")).collect::<Vec<_>>().join(", ");
        let text = format!(
            "export default {{\n    project: {{ name: \"demo\", version: \"0.1.0\" }},\n    keywords: [{list}]\n}}\n"
        );
        let e = parse_config(&text).unwrap_err();
        assert!(e.contains("at most 12"), "{e}");
        let issues = validate_manifest_text(&text, None);
        assert!(
            issues.iter().any(|i| i.error && i.code == Code::E108 && i.message.contains("at most 12")),
            "{issues:?}"
        );
    }

    #[test]
    fn artifacts_accept_single_bare_repo_string() {
        let c = parse(
            "export default {\n\
                 project: { name: \"demo\", version: \"0.1.0\" },\n\
                 artifacts: \"ghcr.io/org/sqlite3\"\n\
             }\n",
        );
        assert_eq!(c.artifacts.as_deref(), Some("ghcr.io/org/sqlite3"));
        let m = parse_manifest(
            "export default {\n\
                 project: { name: \"demo\", version: \"0.1.0\" },\n\
                 artifacts: \"ghcr.io/org/sqlite3\"\n\
             }\n",
        )
        .unwrap();
        let out = manifest_to_rnx(&Manifest { project: m.0.clone().map(Arc::new), workspace: m.1.clone() });
        assert!(out.contains("artifacts:"), "{out}");
        let again = parse_manifest(&out).unwrap().0.unwrap();
        assert_eq!(again.artifacts.as_deref(), Some("ghcr.io/org/sqlite3"));
    }

    #[test]
    fn rust_bridge_artifacts_round_trip_and_reject_digests() {
        let text = "export default {\n\
                 project: { name: \"demo\", version: \"0.1.0\" },\n\
                 rustBridgeArtifacts: \"ghcr.io/org/rust-bridge\"\n\
             }\n";
        let config = parse(text);
        assert_eq!(
            config.rust_bridge_artifacts.as_deref(),
            Some("ghcr.io/org/rust-bridge")
        );
        let manifest = parse_manifest(text).unwrap();
        let out = manifest_to_rnx(&Manifest {
            project: manifest.0.clone().map(Arc::new),
            workspace: manifest.1.clone(),
        });
        assert!(out.contains("rustBridgeArtifacts:"), "{out}");
        let again = parse_manifest(&out).unwrap().0.unwrap();
        assert_eq!(
            again.rust_bridge_artifacts.as_deref(),
            Some("ghcr.io/org/rust-bridge")
        );
        let bad = "export default {\n\
                 project: { name: \"demo\", version: \"0.1.0\" },\n\
                 rustBridgeArtifacts: \"ghcr.io/org/rust-bridge@sha256:aaaa\"\n\
             }\n";
        assert!(parse_config(bad).is_err());
    }

    #[test]
    fn artifacts_default_to_none() {
        let c = parse("export default {\n    project: { name: \"demo\", version: \"0.1.0\" }\n}\n");
        assert_eq!(c.artifacts, None);
    }

    #[test]
    fn artifacts_reject_digest_bearing_and_keyed_tables() {
        for (text, needle) in [
            (
                "export default {\n    project: { name: \"demo\", version: \"0.1.0\" },\n    artifacts: \"ghcr.io/org/sqlite3@sha256:abc\"\n}\n",
                "bare OCI repo ref",
            ),
            (
                "export default {\n    project: { name: \"demo\", version: \"0.1.0\" },\n    artifacts: \"ghcr.io/org/sqlite3:0.3.0\"\n}\n",
                "bare OCI repo ref",
            ),
            (
                "export default {\n    project: { name: \"demo\", version: \"0.1.0\" },\n    artifacts: { native: { ref: \"ghcr.io/org/codec:0.3.0\", digest: \"sha256:abc\" } }\n}\n",
                "keyed `artifacts` tables are rejected",
            ),
            (
                "export default {\n    project: { name: \"demo\", version: \"0.1.0\" },\n    artifacts: 7\n}\n",
                "bare OCI repo ref",
            ),
        ] {
            let e = parse_config(text).unwrap_err();
            assert!(e.contains(needle), "{e} for {text}");
            let issues = validate_manifest_text(text, None);
            assert!(
                issues.iter().any(|i| i.error && i.code == Code::E108),
                "{issues:?} for {text}"
            );
        }
    }

    #[test]
    fn link_defaults_to_auto_and_round_trips() {
        let c = parse(
            "export default {\n\
                 project: { name: \"demo\", version: \"0.1.0\" },\n\
                 dependencies: { zlib: { native: \"z\", system: true } }\n\
             }\n",
        );
        assert_eq!(
            c.dependencies["zlib"],
            DependencySpec::Native {
                lib: "z".to_string(),
                system: true,
                path: None,
                version: None,
                from: None,
                link: crate::license::LinkPreference::Auto,
            }
        );
        let c = parse(
            "export default {\n\
                 project: { name: \"demo\", version: \"0.1.0\" },\n\
                 artifacts: \"ghcr.io/org/demo\",\n\
                 dependencies: { codec: { native: \"codec\", from: \"libcodec.so\", link: \"static\" } }\n\
             }\n",
        );
        assert_eq!(
            c.dependencies["codec"],
            DependencySpec::Native {
                lib: "codec".to_string(),
                system: false,
                path: None,
                version: None,
                from: Some("libcodec.so".to_string()),
                link: crate::license::LinkPreference::Static,
            }
        );
        let m = parse_manifest(
            "export default {\n\
                 project: { name: \"demo\", version: \"0.1.0\" },\n\
                 artifacts: \"ghcr.io/org/demo\",\n\
                 dependencies: { codec: { native: \"codec\", from: \"libcodec.so\", link: \"static\" } }\n\
             }\n",
        )
        .unwrap();
        let out = manifest_to_rnx(&Manifest { project: m.0.clone().map(Arc::new), workspace: m.1.clone() });
        assert!(out.contains("link:"), "{out}");
        let again = parse_manifest(&out).unwrap().0.unwrap();
        assert_eq!(again.dependencies, m.0.unwrap().dependencies);
    }

    #[test]
    fn link_rejects_unknown_values_and_dynamic_on_source_deps() {
        for (text, needle) in [
            (
                "export default {\n    project: { name: \"demo\", version: \"0.1.0\" },\n    artifacts: \"ghcr.io/org/demo\",\n    dependencies: { z: { native: \"z\", from: \"libz.so\", link: \"shared\" } }\n}\n",
                "invalid `link` value",
            ),
            (
                "export default {\n    project: { name: \"demo\", version: \"0.1.0\" },\n    dependencies: { z: { native: \"z\", system: true, link: 7 } }\n}\n",
                "`link` must be a string",
            ),
            (
                "export default {\n    project: { name: \"demo\", version: \"0.1.0\" },\n    dependencies: { dep: { path: \"../dep\", link: \"dynamic\" } }\n}\n",
                "needs a native dependency",
            ),
            (
                "export default {\n    project: { name: \"demo\", version: \"0.1.0\" },\n    dependencies: { dep: { version: \"^1.0.0\", link: \"dynamic\" } }\n}\n",
                "needs a native dependency",
            ),
        ] {
            let e = parse_config(text).unwrap_err();
            assert!(e.contains(needle), "{e} for {text}");
            let issues = validate_manifest_text(text, None);
            assert!(
                issues.iter().any(|i| i.error && i.code == Code::E108),
                "{issues:?} for {text}"
            );
        }
    }

    #[test]
    fn license_accepts_known_spdx_and_rejects_unknown() {
        let c = parse(
            "export default {\n    project: { name: \"demo\", version: \"0.1.0\" },\n    license: \"Apache-2.0\"\n}\n",
        );
        assert_eq!(c.license.as_deref(), Some("Apache-2.0"));
        let m = parse_manifest(
            "export default {\n    project: { name: \"demo\", version: \"0.1.0\" },\n    license: \"MIT\"\n}\n",
        )
        .unwrap();
        let out = manifest_to_rnx(&Manifest { project: m.0.clone().map(Arc::new), workspace: m.1.clone() });
        assert!(out.contains("license:"), "{out}");
        let again = parse_manifest(&out).unwrap().0.unwrap();
        assert_eq!(again.license.as_deref(), Some("MIT"));
        for (text, needle) in [
            (
                "export default {\n    project: { name: \"demo\", version: \"0.1.0\" },\n    license: \"GPL-2.0\"\n}\n",
                "not a known SPDX",
            ),
            (
                "export default {\n    project: { name: \"demo\", version: \"0.1.0\" },\n    license: 7\n}\n",
                "must be a string",
            ),
        ] {
            let e = parse_config(text).unwrap_err();
            assert!(e.contains(needle), "{e} for {text}");
            let issues = validate_manifest_text(text, None);
            assert!(
                issues.iter().any(|i| i.error && i.code == Code::E108),
                "{issues:?} for {text}"
            );
        }
    }

    fn manifest_with_profiles(body: &str) -> String {
        format!(
            "export default {{\n    project: {{ name: \"demo\", version: \"0.1.0\" }},\n    profiles: {{\n{body}\n    }}\n}}\n"
        )
    }

    #[test]
    fn parses_all_profile_names_and_settings() {
        let text = manifest_with_profiles(concat!(
            "        default: { lto: \"fat\", jobs: 4, memory_cap: 1024 },\n",
            "        dev: { lto: \"off\", opt_level: 0, debug: true, native_prefer: \"system\", diagnostics: { backtrace: \"full\", max_frames: 4, max_frames_full: 16 } },\n",
            "        debug: { debug: true },\n",
            "        release: { lto: \"thin\" },\n",
            "        bench: {},\n",
            "        test: {},\n",
            "        run: {},\n",
            "        check: {},\n",
            "        repl: {}"
        ));
        let c = parse(&text);
        assert_eq!(c.profiles.default.lto, Some(LtoMode::Fat));
        assert_eq!(c.profiles.default.jobs, Some(4));
        assert_eq!(c.profiles.default.memory_cap, Some(1024));
        for name in PROFILE_NAMES {
            assert!(
                *name == "default" || c.profiles.modes.contains_key(*name),
                "missing profile {name}"
            );
        }
        let dev = &c.profiles.modes["dev"];
        assert_eq!(dev.lto, Some(LtoMode::Off));
        assert_eq!(dev.opt_level, Some(0));
        assert_eq!(dev.native_prefer, Some(NativePrefer::System));
        let diag = dev.diagnostics.as_ref().unwrap();
        assert_eq!(diag.backtrace, Some(BacktraceMode::Full));
        assert_eq!(diag.max_frames, Some(4));
        assert_eq!(diag.max_frames_full, Some(16));
        assert!(c.profiles.modes["bench"].lto.is_none());
    }

    #[test]
    fn accepts_auto_as_alias_for_none_and_serializes_as_none() {
        let text = manifest_with_profiles("        release: { native_prefer: \"auto\" }");
        let c = parse(&text);
        assert_eq!(c.profiles.modes["release"].native_prefer, Some(NativePrefer::None));
        let out = manifest_to_rnx(&Manifest { project: Some(Arc::new(c.clone())), workspace: None });
        assert!(out.contains("native_prefer: \"none\""), "{out}");
        assert!(!out.contains("native_prefer: \"auto\""), "{out}");
        let back = parse_config(&out).unwrap();
        assert_eq!(back.profiles.modes["release"].native_prefer, Some(NativePrefer::None));
    }

    #[test]
    fn missing_profiles_block_parses_empty() {
        let c = parse(
            "export default {\n    project: { name: \"demo\", version: \"0.1.0\" }\n}\n",
        );
        assert_eq!(c.profiles, Profiles::default());
    }

    #[test]
    fn rejects_bad_profiles_with_e108() {
        let cases = [
            (
                "profiles: { prod: {} }",
                "unknown profile 'prod'",
            ),
            (
                "profiles: { dev: { ltoz: 1 } }",
                "unknown key 'ltoz'",
            ),
            (
                "profiles: { release: { lto: \"wide\" } }",
                "expected 'off', 'thin', or 'fat'",
            ),
            (
                "profiles: { test: { opt_level: 2 } }",
                "expected 0 or 1",
            ),
            (
                "profiles: { test: { jobs: 0 } }",
                "expected a positive integer",
            ),
            (
                "profiles: 7",
                "field 'profiles' must be an object",
            ),
            (
                "profiles: { dev: { native_prefer: \"magic\" } }",
                "expected 'none', 'system', or 'bundled'",
            ),
        ];
        for (fragment, needle) in cases {
            let text = format!(
                "export default {{\n    project: {{ name: \"demo\", version: \"0.1.0\" }},\n    {fragment}\n}}\n"
            );
            let err = parse_config(&text).unwrap_err();
            assert!(err.contains(needle), "{err} for {text}");
            let issues = validate_manifest_text(&text, None);
            assert!(
                issues.iter().any(|i| {
                    i.error && i.code == Code::E108 && i.message.contains(needle)
                }),
                "{issues:?} for {text}"
            );
        }
        let text = manifest_with_profiles("        prod: {}");
        let err = parse_config(&text).unwrap_err();
        assert!(
            err.contains("default, dev, debug, release, bench, test, run, check, repl"),
            "{err}"
        );
        let text = manifest_with_profiles("        dev: { diagnostics: { frames: 2 } }");
        let err = parse_config(&text).unwrap_err();
        assert!(err.contains("expected one of backtrace, max_frames, max_frames_full"), "{err}");
    }

    #[test]
    fn profiles_round_trip_with_sorted_keys() {
        let text = manifest_with_profiles(concat!(
            "        release: { lto: \"thin\", jobs: 2 },\n",
            "        default: { lto: \"fat\", diagnostics: { backtrace: \"on\", max_frames: 5 } },\n",
            "        dev: { opt_level: 0, debug: true }"
        ));
        let c = parse(&text);
        let out = manifest_to_rnx(&Manifest { project: Some(Arc::new(c.clone())), workspace: None });
        let default_pos = out.find("\"default\":").unwrap();
        let dev_pos = out.find("dev:").unwrap();
        let release_pos = out.find("release:").unwrap();
        assert!(default_pos < dev_pos && dev_pos < release_pos, "{out}");
        let back = parse_config(&out).unwrap();
        assert_eq!(back.profiles, c.profiles);
    }

    #[test]
    fn resolve_merges_layers_and_overrides() {
        let text = manifest_with_profiles(concat!(
            "        default: { lto: \"fat\", jobs: 4, opt_level: 1 },\n",
            "        release: { lto: \"thin\" },\n",
            "        dev: { lto: \"off\", debug: true }"
        ));
        let c = parse(&text);
        let overrides = crate::config::resolve::CliOverrides::default();
        let release = c.resolve("release", &overrides).unwrap();
        assert_eq!(release.lto(), LtoMode::Thin);
        assert_eq!(release.jobs(), Some(4));
        assert_eq!(release.source("lto"), crate::config::resolve::SettingSource::ModeProfile);
        assert_eq!(release.source("jobs"), crate::config::resolve::SettingSource::DefaultProfile);
        let dev = c.resolve("dev", &overrides).unwrap();
        assert_eq!(dev.lto(), LtoMode::Off);
        assert!(dev.debug());
        let bench = c.resolve("bench", &overrides).unwrap();
        assert_eq!(bench.lto(), LtoMode::Fat);
        let overrides = crate::config::resolve::CliOverrides {
            opt_level: Some(0),
            lto_disable: Some(true),
            ..Default::default()
        };
        let forced = c.resolve("release", &overrides).unwrap();
        assert_eq!(forced.opt_level(), 0);
        assert_eq!(forced.lto(), LtoMode::Off);
    }

    #[test]
    fn resolve_ignores_conflicting_environment() {
        unsafe {
            std::env::set_var("RNX_RUST_LTO_MODE", "fat");
            std::env::set_var("RNX_BACKTRACE", "full");
        }
        let c = parse(
            "export default {\n    project: { name: \"demo\", version: \"0.1.0\" }\n}\n",
        );
        let overrides = crate::config::resolve::CliOverrides::default();
        let resolved = c.resolve("release", &overrides).unwrap();
        assert_eq!(resolved.lto(), LtoMode::Thin);
        assert_eq!(resolved.backtrace(), BacktraceMode::Auto);
        assert_eq!(
            resolved.fingerprint(),
            crate::config::resolve::ResolvedConfig::default().fingerprint()
        );
        unsafe {
            std::env::remove_var("RNX_RUST_LTO_MODE");
            std::env::remove_var("RNX_BACKTRACE");
        }
    }

    #[test]
    fn rust_opaque_paths_round_trip() {
        let text = concat!(
            "export default {\n",
            "    project: { name: \"demo\", version: \"0.1.0\" },\n",
            "    dependencies: { vello_cpu: { rust: \"0.4\", opaquePaths: { Rect: \"crate::vello_cpu::Rect\", BlendMode: \"crate::vello_cpu::BlendMode\" } } }\n",
            "}\n",
        );
        let c = parse(text);
        let Some(DependencySpec::Rust { opaque_paths, .. }) = c.dependencies.get("vello_cpu") else {
            panic!("vello_cpu is a Rust dependency");
        };
        let expected: BTreeMap<String, String> = [
            ("BlendMode".to_string(), "crate::vello_cpu::BlendMode".to_string()),
            ("Rect".to_string(), "crate::vello_cpu::Rect".to_string()),
        ]
        .into_iter()
        .collect();
        assert_eq!(opaque_paths, &expected);
        let out = manifest_to_rnx(&Manifest { project: Some(Arc::new(c.clone())), workspace: None });
        assert!(
            out.contains("opaquePaths: { BlendMode: \"crate::vello_cpu::BlendMode\", Rect: \"crate::vello_cpu::Rect\" }"),
            "{out}"
        );
        let back = parse_config(&out).unwrap();
        assert_eq!(back.dependencies, c.dependencies);
    }

    #[test]
    fn rust_opaque_paths_reject_non_string_values() {
        let text = concat!(
            "export default { project: { name: \"demo\", version: \"0.1.0\" }, ",
            "dependencies: { vello_cpu: { rust: \"0.4\", opaquePaths: { Rect: 1 } } } }\n",
        );
        let err = parse_config(text).unwrap_err();
        assert!(err.contains("opaquePaths.Rect") && err.contains("must be a string"), "{err}");
    }

    #[test]
    fn rust_opaque_constructors_round_trip() {
        let text = concat!(
            "export default {\n",
            "    project: { name: \"demo\", version: \"0.1.0\" },\n",
            "    dependencies: { vello_cpu: { rust: \"0.4\", opaquePaths: { Rect: \"crate::vello_cpu::Rect\" }, ",
            "opaqueConstructors: { Rect: { new: \"fn(x0: f64, y0: f64, x1: f64, y1: f64) -> Self\" } } } }\n",
            "}\n",
        );
        let c = parse(text);
        let Some(DependencySpec::Rust { opaque_constructors, .. }) = c.dependencies.get("vello_cpu") else {
            panic!("vello_cpu is a Rust dependency");
        };
        let expected: BTreeMap<String, BTreeMap<String, String>> = [(
            "Rect".to_string(),
            [("new".to_string(), "fn(x0: f64, y0: f64, x1: f64, y1: f64) -> Self".to_string())]
                .into_iter()
                .collect(),
        )]
        .into_iter()
        .collect();
        assert_eq!(opaque_constructors, &expected);
        let out = manifest_to_rnx(&Manifest { project: Some(Arc::new(c.clone())), workspace: None });
        assert!(
            out.contains("opaqueConstructors: { Rect: { new: \"fn(x0: f64, y0: f64, x1: f64, y1: f64) -> Self\" } }"),
            "{out}"
        );
        let back = parse_config(&out).unwrap();
        assert_eq!(back.dependencies, c.dependencies);
    }

    #[test]
    fn rust_opaque_constructors_reject_unsupported_parameter_type() {
        let text = concat!(
            "export default { project: { name: \"demo\", version: \"0.1.0\" }, ",
            "dependencies: { vello_cpu: { rust: \"0.4\", opaqueConstructors: { Rect: { new: \"fn(x: i32) -> Self\" } } } } }\n",
        );
        let err = parse_config(text).unwrap_err();
        assert!(
            err.contains("opaqueConstructors.Rect.new")
                && err.contains("unsupported parameter type `i32`")
                && err.contains("expected f64"),
            "{err}"
        );
    }
}

#[cfg(test)]
mod patch_tests {
    use super::*;

    fn cfg(patch: &str) -> String {
        format!(
            "export default {{\n    project: {{ name: \"p\", version: \"0.1.0\" }},\n    patch: {patch}\n}}\n"
        )
    }

    #[test]
    fn parses_path_git_and_oci_sources() {
        let c = parse_config(&cfg(
            "{ vendor: { path: \"vendor\" }, wrappers: { oci: \"ttl.sh/rnx-wrappers:1h\" } }",
        ))
        .unwrap();
        let patch = c.patch.unwrap();
        assert!(matches!(
            patch.vendor,
            Some(PatchSource::Path { path, subdir: None }) if path == PathBuf::from("vendor")
        ));
        assert!(matches!(
            patch.wrappers,
            Some(PatchSource::Oci { oci, subdir: None }) if oci == "ttl.sh/rnx-wrappers:1h"
        ));

        let c = parse_config(&cfg(
            "{ vendor: { git: \"https://example.com/vendor\", rev: \"abc\", subdir: \"tree\" } }",
        ))
        .unwrap();
        let patch = c.patch.unwrap();
        assert!(matches!(
            patch.vendor,
            Some(PatchSource::Git { git, rev, subdir: Some(subdir) })
                if git == "https://example.com/vendor" && rev == "abc" && subdir == PathBuf::from("tree")
        ));
    }

    #[test]
    fn rejects_ambiguous_or_incomplete_sources() {
        let e = parse_config(&cfg(
            "{ vendor: { path: \"vendor\", git: \"https://example.com/vendor\", rev: \"abc\" } }",
        ))
        .unwrap_err();
        assert!(e.contains("exactly one of `path`, `git`, or `oci`"), "{e}");

        let e = parse_config(&cfg("{ wrappers: { git: \"https://example.com/wrappers\" } }"))
            .unwrap_err();
        assert!(e.contains("needs one of `rev`, `tag`, or `branch`"), "{e}");

        let e = parse_config(&cfg("{ vendor: { path: \"vendor\", wat: \"no\" } }")).unwrap_err();
        assert!(e.contains("not a patch field"), "{e}");
    }

    #[test]
    fn rust_main_class_round_trips() {
        let text = "export default { project: { name: \"probe\", version: \"0.1.0\" }, dependencies: { winit: { rust: \"0.30\", main_class: \"EventLoopBuilder\" } } }";
        let config = parse_config(text).unwrap();
        let Some(DependencySpec::Rust { main_class, .. }) = config.dependencies.get("winit") else {
            panic!("winit is a Rust dependency");
        };
        assert_eq!(main_class.as_deref(), Some("EventLoopBuilder"));
        let dep = dep_to_rnx(&config.dependencies["winit"]);
        assert!(dep.contains("main_class: \"EventLoopBuilder\""), "{dep}");
        let again = parse_config(&format!("export default {{ project: {{ name: \"probe\", version: \"0.1.0\" }}, dependencies: {{ winit: {dep} }} }}")).unwrap();
        assert!(matches!(again.dependencies.get("winit"), Some(DependencySpec::Rust { main_class: Some(name), .. }) if name == "EventLoopBuilder"));
    }
}
