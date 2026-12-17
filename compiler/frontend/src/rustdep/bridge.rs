use crate::checksum::Sha256;
use crate::rustdep::graph::{self, BRIDGE_ABI_VERSION, RustGraphRequest};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::time::SystemTime;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BridgeProfile {
    Dev,
    Release,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LtoMode {
    Off,
    Thin,
    Fat,
}

pub struct BridgeInputs {
    pub requests: Vec<RustGraphRequest>,
    pub rustc_version: String,
    pub llvm_version: String,
    pub host: String,
    pub profile: BridgeProfile,
    pub lto: LtoMode,
    /// Native C symbols the compiled rnx program calls. Only these exports
    /// are generated, so the bridge shim stays as small as the program's use
    /// of the Rust API.
    pub used_symbols: Vec<String>,
    pub native_trace: bool,
    pub jobs: usize,
}

impl BridgeInputs {
    pub fn codegen_units(&self) -> usize {
        if self.lto == LtoMode::Fat {
            return 1;
        }
        let jobs = self.effective_jobs();
        if jobs <= 1 {
            return 1;
        }
        let est_unit: u64 = 256 * 1024 * 1024;
        let memory_cap = crate::config::resolve::current().memory_cap().unwrap_or(usize::MAX as u64);
        let by_mem = (memory_cap / est_unit).max(1).min(usize::MAX as u64) as usize;
        jobs.min(by_mem).max(1)
    }

    pub fn effective_jobs(&self) -> usize {
        if self.jobs > 0 {
            return self.jobs;
        }
        if let Some(jobs) = crate::config::resolve::current().jobs() {
            if jobs > 0 {
                return jobs;
            }
        }
        std::thread::available_parallelism().map(|n| n.get()).unwrap_or(4)
    }

    pub fn async_promise(&self) -> bool {
        self.requests.iter().any(|request| request.async_promise)
    }

    pub fn main_class(&self) -> Option<&str> {
        self.requests.iter().find_map(|request| request.main_class.as_deref())
    }

    pub fn opaque_paths_by_module(&self) -> BTreeMap<String, BTreeMap<String, String>> {
        self.requests
            .iter()
            .filter_map(|request| {
                let paths: BTreeMap<String, String> = request
                    .opaque_paths
                    .iter()
                    .filter(|(name, _)| *name != graph::OPAQUE_CONSTRUCTORS_KEY && *name != graph::OPAQUE_METHODS_KEY && *name != graph::BITFLAGS_KEY && *name != graph::EXTERNAL_VALUES_KEY && *name != graph::MONOMORPHS_KEY)
                    .map(|(name, path)| (name.clone(), path.clone()))
                    .collect();
                (!paths.is_empty()).then_some((request.name.clone(), paths))
            })
            .collect()
    }

    pub fn bitflags_by_module(&self) -> BTreeMap<String, std::collections::BTreeSet<String>> {
        self.requests
            .iter()
            .filter_map(|request| {
                let names = request.bitflags();
                (!names.is_empty()).then_some((request.name.clone(), names))
            })
            .collect()
    }

    pub fn external_values_by_module(&self) -> BTreeMap<String, std::collections::BTreeSet<String>> {
        self.requests
            .iter()
            .filter_map(|request| {
                let names = request.external_values();
                (!names.is_empty()).then_some((request.name.clone(), names))
            })
            .collect()
    }

    pub fn monomorphs_by_module(&self) -> BTreeMap<String, BTreeMap<String, Vec<String>>> {
        self.requests
            .iter()
            .filter_map(|request| {
                let monomorphs = request.monomorphs();
                (!monomorphs.is_empty()).then_some((request.name.clone(), monomorphs))
            })
            .collect()
    }

    pub fn opaque_constructors_by_module(&self) -> BTreeMap<String, crate::project::OpaqueConstructors> {
        self.requests
            .iter()
            .filter_map(|request| {
                let constructors = request.opaque_constructors();
                (!constructors.is_empty()).then_some((request.name.clone(), constructors))
            })
            .collect()
    }

    pub fn opaque_methods_by_module(&self) -> BTreeMap<String, crate::project::OpaqueMethods> {
        self.requests
            .iter()
            .filter_map(|request| {
                let methods = request.opaque_methods();
                (!methods.is_empty()).then_some((request.name.clone(), methods))
            })
            .collect()
    }

    pub fn native_trace_enabled(&self) -> bool {
        self.native_trace || native_trace_from_env()
    }
}

fn native_trace_from_env() -> bool {
    match std::env::var("RNX_NATIVE_TRACE").as_deref() {
        Ok("1") | Ok("true") | Ok("TRUE") | Ok("on") | Ok("ON") => true,
        _ => false,
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BridgeFiles {
    pub dir: PathBuf,
    pub manifest_path: PathBuf,
    pub source_path: PathBuf,
}

impl BridgeFiles {
    pub fn cargo_lock_path(&self) -> PathBuf {
        self.dir.join("Cargo.lock")
    }
}

pub const CACHE_ROOT: &str = ".rnx-cache/rust-bridge";

fn bridge_key_material(inputs: &BridgeInputs, include_symbols: bool) -> String {
    let mut material = String::new();
    material.push_str(&format!("abi:{BRIDGE_ABI_VERSION}\n"));
    material.push_str(&format!("rnx:{}\n", env!("CARGO_PKG_VERSION")));
    material.push_str(&format!("rustc:{}\n", inputs.rustc_version));
    material.push_str(&format!("llvm:{}\n", inputs.llvm_version));
    material.push_str(&format!("host:{}\n", inputs.host));
    material.push_str(&format!("profile:{:?}\n", inputs.profile));
    material.push_str(&format!("lto:{:?}\n", inputs.lto));
    material.push_str(&format!("units:{}\n", inputs.codegen_units()));
    material.push_str(&format!("async:{}\n", inputs.async_promise()));
    if inputs.native_trace_enabled() {
        material.push_str("native_trace:true\n");
    }
    if include_symbols {
        material.push_str(&format!("symbols:{}\n", inputs.used_symbols.join(",")));
    }
    let mut requests: Vec<&RustGraphRequest> = inputs.requests.iter().collect();
    requests.sort_by(|a, b| a.name.cmp(&b.name));
    for request in requests {
        material.push_str(&request.descriptor());
        material.push('\n');
    }
    material
}

pub fn bridge_cache_key(inputs: &BridgeInputs) -> String {
    let digest = Sha256::hexdigest(bridge_key_material(inputs, true).as_bytes());
    digest[..20].to_string()
}

/// Package identity excludes `used_symbols`: symbol filtering changes only
/// the generated source in the per-key directory, so Cargo dependency units
/// stay reusable across symbol churn for the same ABI and requests.
pub fn bridge_package_key(inputs: &BridgeInputs) -> String {
    let digest = Sha256::hexdigest(bridge_key_material(inputs, false).as_bytes());
    digest[..20].to_string()
}

pub fn bridge_package_name_for_inputs(inputs: &BridgeInputs) -> String {
    bridge_package_name(&bridge_package_key(inputs))
}

pub fn bridge_dir(root: &Path, key: &str) -> PathBuf {
    root.join(CACHE_ROOT).join(key)
}

pub fn bridge_package_name(key: &str) -> String {
    format!("rnx_bridge_{key}")
}

pub fn bridge_target_base(root: &Path) -> PathBuf {
    if let Some(dir) = std::env::var_os("RNX_RUST_TARGET_ROOT") {
        return PathBuf::from(dir);
    }
    let _ = root;
    crate::cache::global_cache_dir().join("rust-bridge-target")
}

pub fn bridge_target_root(root: &Path) -> PathBuf {
    if std::env::var_os("RNX_RUST_TARGET_ROOT").is_some() {
        return bridge_target_base(root);
    }
    crate::cache_gc::bridge_epoch_root(&bridge_target_base(root))
}

pub fn bridge_target_dir(root: &Path, _key: &str) -> PathBuf {
    bridge_target_root(root)
}

pub fn is_bridge_key(name: &str) -> bool {
    name.len() == 20
        && name.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

fn shared_output_key(name: &str) -> Option<&str> {
    let rest = name
        .strip_prefix("rnx_bridge_")
        .or_else(|| name.strip_prefix("librnx_bridge_"))?;
    if rest.len() < 20 || !rest.is_char_boundary(20) {
        return None;
    }
    let key = &rest[..20];
    let tail = &rest[20..];
    (is_bridge_key(key) && (tail.is_empty() || tail.starts_with('-') || tail.starts_with('.')))
        .then_some(key)
}

struct CacheGroup {
    paths: Vec<(PathBuf, u64)>,
    last_used: SystemTime,
}

fn add_cache_path(groups: &mut BTreeMap<String, CacheGroup>, key: &str, path: PathBuf) {
    let bytes = if path.is_dir() {
        crate::cache::dir_usage_bytes(&path)
    } else {
        std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0)
    };
    let last_used = crate::cache::tree_timestamp(&path);
    let group = groups.entry(key.to_string()).or_insert(CacheGroup {
        paths: Vec::new(),
        last_used: SystemTime::UNIX_EPOCH,
    });
    group.paths.push((path, bytes));
    if last_used > group.last_used {
        group.last_used = last_used;
    }
}

fn collect_legacy_target_dirs(target: &Path, groups: &mut BTreeMap<String, CacheGroup>) {
    let Ok(entries) = std::fs::read_dir(target) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let name = entry.file_name().to_string_lossy().into_owned();
        if is_bridge_key(&name) && path.is_dir() {
            add_cache_path(groups, &name, path);
        }
    }
}

fn collect_generated_dirs(root: &Path, groups: &mut BTreeMap<String, CacheGroup>) {
    let Ok(entries) = std::fs::read_dir(root.join(CACHE_ROOT)) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let name = entry.file_name().to_string_lossy().into_owned();
        if is_bridge_key(&name) && path.is_dir() {
            add_cache_path(groups, &name, path);
        }
    }
}

fn collect_shared_outputs(dir: &Path, top: bool, groups: &mut BTreeMap<String, CacheGroup>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    let mut paths: Vec<PathBuf> = entries.flatten().map(|entry| entry.path()).collect();
    paths.sort();
    for path in paths {
        let Some(name) = path.file_name().map(|n| n.to_string_lossy().into_owned()) else {
            continue;
        };
        let meta = match std::fs::symlink_metadata(&path) {
            Ok(m) => m,
            Err(_) => continue,
        };
        if meta.file_type().is_symlink() {
            continue;
        }
        if let Some(key) = shared_output_key(&name) {
            add_cache_path(groups, key, path);
            continue;
        }
        if meta.file_type().is_dir() && !(top && is_bridge_key(&name)) {
            collect_shared_outputs(&path, false, groups);
        }
    }
}

pub(crate) fn prune_cache_at(root: &Path, target: &Path, protected: Option<&str>, keep_bytes: u64) -> u64 {
    let mut groups: BTreeMap<String, CacheGroup> = BTreeMap::new();
    collect_legacy_target_dirs(target, &mut groups);
    collect_generated_dirs(root, &mut groups);
    collect_shared_outputs(target, true, &mut groups);
    let mut entries = Vec::new();
    let mut total: u64 = 0;
    for (name, group) in groups {
        if protected == Some(name.as_str()) {
            continue;
        }
        total = total.saturating_add(group.paths.iter().map(|(_, bytes)| bytes).sum::<u64>());
        entries.push(crate::cache::LruGroup {
            name,
            paths: group.paths,
            last_used: group.last_used,
        });
    }
    crate::cache::prune_lru_groups(entries, total, keep_bytes)
}

fn crate_ident(name: &str) -> String {
    let ident: String = name
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c.to_ascii_lowercase() } else { '_' })
        .collect();
    if ident.chars().next().is_some_and(|c| c.is_ascii_digit()) {
        format!("_{ident}")
    } else {
        ident
    }
}

fn dependency_line(request: &RustGraphRequest) -> String {
    let mut fields: Vec<String> = Vec::new();
    match &request.source {
        crate::project::RustSource::Git { url, rev } => {
            fields.push(format!("git = {}", toml_string(url)));
            if let Some(rev) = rev {
                fields.push(format!("rev = {}", toml_string(rev)));
            }
        }
        crate::project::RustSource::Registry(name) => {
            fields.push(format!("registry = {}", toml_string(name)));
        }
        crate::project::RustSource::CratesIo => {}
        crate::project::RustSource::Path { path } => {
            let resolved = if path.is_absolute() { path.clone() } else { request.root.join(path) };
            fields.push(format!("path = {}", toml_string(&resolved.to_string_lossy())));
        }
    }
    if let Some(version) = &request.version {
        fields.push(format!("version = {}", toml_string(version)));
    }
    if !request.features.is_empty() {
        let list: Vec<String> = request.features.iter().map(|f| toml_string(f)).collect();
        fields.push(format!("features = [{}]", list.join(", ")));
    }
    if !request.default_features {
        fields.push("default-features = false".to_string());
    }
    format!("{} = {{ {} }}", toml_key(&request.cargo_name), fields.join(", "))
}

fn toml_key(name: &str) -> String {
    let bare = !name.is_empty()
        && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-');
    if bare {
        name.to_string()
    } else {
        toml_string(name)
    }
}

fn toml_string(value: &str) -> String {
    let mut out = String::with_capacity(value.len() + 2);
    out.push('"');
    for ch in value.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct LockPackage {
    pub name: String,
    pub version: String,
    pub dependencies: Vec<String>,
}

fn quoted_value(line: &str) -> Option<&str> {
    line.trim().strip_prefix('"')?.rsplit_once('"').map(|(value, _)| value)
}

pub(crate) fn parse_cargo_lock(text: &str) -> Vec<LockPackage> {
    let mut packages = Vec::new();
    let mut current: Option<LockPackage> = None;
    let mut in_dependencies = false;
    for raw in text.lines() {
        let line = raw.trim();
        if line == "[[package]]" {
            if let Some(package) = current.take()
                && !package.name.is_empty()
                && !package.version.is_empty()
            {
                packages.push(package);
            }
            current = Some(LockPackage { name: String::new(), version: String::new(), dependencies: Vec::new() });
            in_dependencies = false;
            continue;
        }
        let Some(package) = current.as_mut() else { continue };
        if in_dependencies {
            if line.starts_with(']') {
                in_dependencies = false;
            } else if let Some(entry) = quoted_value(line)
                && !entry.is_empty()
            {
                package.dependencies.push(entry.to_string());
            }
            continue;
        }
        if let Some(value) = line.strip_prefix("name = ") {
            if let Some(name) = quoted_value(value) {
                package.name = name.to_string();
            }
        } else if let Some(value) = line.strip_prefix("version = ") {
            if let Some(version) = quoted_value(value) {
                package.version = version.to_string();
            }
        } else if line.starts_with("dependencies = [") {
            in_dependencies = !line.contains(']');
        }
    }
    if let Some(package) = current.take()
        && !package.name.is_empty()
        && !package.version.is_empty()
    {
        packages.push(package);
    }
    packages
}

fn normalized_name(name: &str) -> String {
    name.replace('-', "_")
}

pub(crate) fn resolve_lock_version(
    packages: &[LockPackage],
    root: &str,
    declared: &BTreeSet<String>,
    target_versions: &BTreeMap<String, BTreeSet<String>>,
) -> Result<(String, String), String> {
    let wanted = normalized_name(root);
    let candidates: Vec<&LockPackage> = packages
        .iter()
        .filter(|package| normalized_name(&package.name) == wanted)
        .collect();
    if candidates.is_empty() {
        return Err(format!("Cargo.lock has no version for crate `{root}` referenced by the generated bridge"));
    }
    let names: BTreeSet<&str> = candidates.iter().map(|package| package.name.as_str()).collect();
    if names.len() != 1 {
        let listed: Vec<&str> = names.iter().copied().collect();
        return Err(format!("Cargo.lock has ambiguous package names for crate `{root}`: {}", listed.join(", ")));
    }
    let lock_name = names.iter().next().copied().unwrap_or(root).to_string();
    let versions: BTreeSet<&str> = candidates.iter().map(|package| package.version.as_str()).collect();
    let mut from_declared: BTreeSet<&str> = BTreeSet::new();
    for package in packages {
        let package_name = normalized_name(&package.name);
        if !declared.iter().any(|name| normalized_name(name) == package_name) {
            continue;
        }
        for entry in &package.dependencies {
            let mut fields = entry.split_whitespace();
            let Some(name) = fields.next() else { continue };
            if normalized_name(name) != wanted {
                continue;
            }
            match fields.next() {
                Some(version) if version.as_bytes().first().is_some_and(u8::is_ascii_digit) => {
                    from_declared.insert(version);
                }
                _ => {
                    if versions.len() == 1 {
                        if let Some(version) = versions.iter().next() {
                            from_declared.insert(version);
                        }
                    }
                }
            }
        }
    }
    let chosen = if versions.len() == 1 {
        versions.iter().next().copied()
    } else {
        let active: BTreeSet<&str> = target_versions
            .get(&wanted)
            .map(|set| {
                set.iter()
                    .map(String::as_str)
                    .filter(|version| versions.contains(version))
                    .collect()
            })
            .unwrap_or_default();
        if active.len() == 1 {
            active.iter().next().copied()
        } else if from_declared.len() == 1 {
            from_declared.iter().next().copied()
        } else {
            let listed: Vec<&str> = versions.iter().copied().collect();
            return Err(format!(
                "Cargo.lock lists multiple versions of `{root}` ({}) and the target dependency graph does not select one",
                listed.join(", ")
            ));
        }
    };
    let Some(chosen) = chosen else {
        return Err(format!("Cargo.lock has no usable version for crate `{root}`"));
    };
    Ok((lock_name, chosen.to_string()))
}

fn dependency_pin(name: &str, version: &str) -> String {
    // Inferred externals are already compiled as transitive dependencies of
    // the declared requests. Keep them feature-neutral so adding a direct
    // reference does not unify extra default features and force Cargo to
    // rebuild the whole graph between projects.
    format!(
        "{} = {{ version = {}, default-features = false }}",
        toml_key(name),
        toml_string(version)
    )
}

pub(crate) fn merge_dependencies(manifest: &str, extra: &BTreeMap<String, String>) -> String {
    if extra.is_empty() {
        return manifest.to_string();
    }
    let mut out = String::new();
    let mut entries: Vec<String> = Vec::new();
    let mut in_dependencies = false;
    let mut flushed = false;
    for line in manifest.lines() {
        let trimmed = line.trim();
        if trimmed == "[dependencies]" {
            in_dependencies = true;
            out.push_str(line);
            out.push('\n');
            continue;
        }
        if in_dependencies {
            if trimmed.starts_with('[') && trimmed.ends_with(']') {
                for (name, version) in extra {
                    entries.push(dependency_pin(name, version));
                }
                entries.sort();
                for entry in &entries {
                    out.push_str(entry);
                    out.push('\n');
                }
                out.push('\n');
                in_dependencies = false;
                flushed = true;
                out.push_str(line);
                out.push('\n');
                continue;
            }
            if !trimmed.is_empty() && !trimmed.starts_with('#') {
                entries.push(trimmed.to_string());
            }
            continue;
        }
        out.push_str(line);
        out.push('\n');
    }
    if in_dependencies && !flushed {
        for (name, version) in extra {
            entries.push(dependency_pin(name, version));
        }
        entries.sort();
        for entry in &entries {
            out.push_str(entry);
            out.push('\n');
        }
    }
    out
}

pub fn bridge_manifest(inputs: &BridgeInputs, package_key: &str, full_key: &str) -> String {
    let mut out = String::new();
    out.push_str("# Generated by rnx. Do not edit.\n");
    // Cargo freshness for the root package keys on name+version, not on the
    // manifest path, so the full key rides in the version prerelease tag:
    // same package name reuses dependency units, different symbol sets can
    // never reuse each other's stale archive.
    let version = if is_bridge_key(full_key) {
        format!("0.0.0-{full_key}")
    } else {
        "0.0.0".to_string()
    };
    out.push_str(&format!("[package]\nname = \"{}\"\nversion = \"{version}\"\nedition = \"2021\"\npublish = false\n\n", bridge_package_name(package_key)));
    out.push_str("[lib]\ncrate-type = [\"staticlib\", \"cdylib\"]\n\n");
    out.push_str("[dependencies]\n");
    let mut requests: Vec<&RustGraphRequest> = inputs.requests.iter().collect();
    requests.sort_by(|a, b| a.name.cmp(&b.name));
    for request in requests {
        out.push_str(&dependency_line(request));
        out.push('\n');
    }
    if inputs.requests.iter().any(|request| request.name == "parley") {
        out.push_str("unicode-segmentation = \"1\"\n");
    }
    let panic = if inputs.native_trace_enabled() || inputs.async_promise() {
        "unwind"
    } else {
        "abort"
    };
    out.push_str(&format!("\n[profile.dev]\npanic = \"{panic}\"\n"));
    out.push_str(&format!("\n[profile.release]\npanic = \"{panic}\"\ncodegen-units = {}\n", inputs.codegen_units()));
    match inputs.lto {
        LtoMode::Off => {}
        LtoMode::Thin => out.push_str("lto = \"thin\"\n"),
        LtoMode::Fat => out.push_str("lto = \"fat\"\n"),
    }
    // A cache can live inside another Cargo workspace. Keep the generated
    // project standalone so Cargo never claims it as an undeclared member.
    out.push_str("\n[workspace]\n");
    out
}

const ERROR_BRIDGE_SOURCE: &str = r#"
extern "C" {
    fn rnx_error_ingest(record: *const RnxErrorRecord) -> i64;
    fn rnx_error_stash_last(handle: i64);
}

#[repr(C)]
pub struct RnxForeignStr {
    pub ptr: *const u8,
    pub len: usize,
}

#[repr(C)]
pub struct RnxErrorRecord {
    pub abi: u32,
    pub kind: u32,
    pub origin: u32,
    pub flags: u32,
    pub message: RnxForeignStr,
    pub location: RnxForeignStr,
    pub backtrace: RnxForeignStr,
    pub frame_count: u32,
    pub reserved0: u32,
    pub reserved1: u64,
}

#[cfg(target_pointer_width = "64")]
const _: [(); 80] = [(); std::mem::size_of::<RnxErrorRecord>()];

const RNX_ERR_ABI: u32 = 0x524E_5801;
const RNX_ERR_KIND_PANIC: u32 = 1;
const RNX_ERR_KIND_RUST_ERR: u32 = 2;
const RNX_ERR_ORIGIN_SYNC: u32 = 1;
const RNX_ERR_ORIGIN_FUTURE_POLL: u32 = 2;
const RNX_ERR_FLAG_LOCATION: u32 = 1;
const RNX_ERR_FLAG_BACKTRACE: u32 = 2;
const RNX_ERR_FLAG_TRUNCATED: u32 = 4;
const RNX_ERR_FLAG_CAPTURE_FAILED: u32 = 8;
const RNX_ERR_MAX_MESSAGE: usize = 8192;
const RNX_ERR_MAX_LOCATION: usize = 512;
const RNX_ERR_MAX_BACKTRACE: usize = 32768;
const RNX_ERR_MAX_FRAMES: usize = 64;

struct RnxPanicCell {
    message: String,
    location: String,
    backtrace: String,
    kind: u32,
    origin: u32,
    flags: u32,
    frame_count: u32,
}

thread_local! {
    static RNX_LAST_PANIC: std::cell::RefCell<Option<RnxPanicCell>> = const { std::cell::RefCell::new(None) };
    static RNX_PANIC_GUARD: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

fn rnx_clip(text: String, cap: usize, flags: &mut u32) -> String {
    if text.len() <= cap {
        return text;
    }
    let mut end = cap;
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    *flags |= RNX_ERR_FLAG_TRUNCATED;
    text[..end].to_string()
}

fn rnx_panic_message(info: &std::panic::PanicHookInfo<'_>) -> String {
    if let Some(text) = info.payload().downcast_ref::<&'static str>() {
        (*text).to_string()
    } else if let Some(text) = info.payload().downcast_ref::<String>() {
        text.clone()
    } else {
        format!("{info}")
    }
}

fn rnx_capture_panic(info: &std::panic::PanicHookInfo<'_>, origin: u32) -> RnxPanicCell {
    let mut flags = 0u32;
    let message = rnx_clip(rnx_panic_message(info), RNX_ERR_MAX_MESSAGE, &mut flags);
    let location = match info.location() {
        Some(loc) => {
            flags |= RNX_ERR_FLAG_LOCATION;
            rnx_clip(
                format!("{}:{}:{}", loc.file(), loc.line(), loc.column()),
                RNX_ERR_MAX_LOCATION,
                &mut flags,
            )
        }
        None => String::new(),
    };
    let mut backtrace = String::new();
    let mut frame_count = 0u32;
    // PanicHookInfo::backtrace() is unstable on the supported stable toolchain.
    let captured = match std::backtrace::Backtrace::force_capture() {
        bt if bt.status() == std::backtrace::BacktraceStatus::Captured => Some(bt.to_string()),
        _ => None,
    };
    match captured {
        Some(text) => {
            flags |= RNX_ERR_FLAG_BACKTRACE;
            let lines: Vec<String> = text
                .lines()
                .map(str::trim)
                .filter(|line| !line.is_empty() && !line.starts_with("stack backtrace:"))
                .take(RNX_ERR_MAX_FRAMES)
                .map(|line| line.chars().take(120).collect())
                .collect();
            frame_count = lines.len() as u32;
            backtrace = rnx_clip(lines.join("\n"), RNX_ERR_MAX_BACKTRACE, &mut flags);
        }
        None => flags |= RNX_ERR_FLAG_CAPTURE_FAILED,
    }
    RnxPanicCell {
        message,
        location,
        backtrace,
        kind: RNX_ERR_KIND_PANIC,
        origin,
        flags,
        frame_count,
    }
}

fn rnx_ingest_cell(cell: &RnxPanicCell, message: &str, kind: u32) -> i64 {
    let record = RnxErrorRecord {
        abi: RNX_ERR_ABI,
        kind,
        origin: cell.origin,
        flags: cell.flags,
        message: RnxForeignStr { ptr: message.as_ptr(), len: message.len() },
        location: RnxForeignStr { ptr: cell.location.as_ptr(), len: cell.location.len() },
        backtrace: RnxForeignStr { ptr: cell.backtrace.as_ptr(), len: cell.backtrace.len() },
        frame_count: cell.frame_count,
        reserved0: 0,
        reserved1: 0,
    };
    unsafe { rnx_error_ingest(&record) }
}

fn rnx_ingest_panic(reason: &str) -> i64 {
    let taken = RNX_LAST_PANIC.with(|slot| slot.borrow_mut().take());
    match taken {
        Some(cell) => rnx_ingest_cell(&cell, reason, cell.kind),
        None => {
            let cell = RnxPanicCell {
                message: reason.to_string(),
                location: String::new(),
                backtrace: String::new(),
                kind: RNX_ERR_KIND_PANIC,
                origin: RNX_ERR_ORIGIN_FUTURE_POLL,
                flags: RNX_ERR_FLAG_CAPTURE_FAILED,
                frame_count: 0,
            };
            rnx_ingest_cell(&cell, reason, RNX_ERR_KIND_PANIC)
        }
    }
}

fn rnx_ingest_rust_error(reason: &str) -> i64 {
    let cell = RnxPanicCell {
        message: reason.to_string(),
        location: String::new(),
        backtrace: String::new(),
        kind: RNX_ERR_KIND_RUST_ERR,
        origin: RNX_ERR_ORIGIN_FUTURE_POLL,
        flags: 0,
        frame_count: 0,
    };
    rnx_ingest_cell(&cell, reason, RNX_ERR_KIND_RUST_ERR)
}

fn rnx_ingest_last_sync() -> i64 {
    let taken = RNX_LAST_PANIC.with(|slot| slot.borrow_mut().take());
    let Some(cell) = taken else {
        return 0;
    };
    let message = cell.message.clone();
    let handle = rnx_ingest_cell(&cell, &message, cell.kind);
    if handle > 0 {
        unsafe { rnx_error_stash_last(handle) };
    }
    handle
}
"#;

pub fn bridge_source(inputs: &BridgeInputs) -> String {
    let async_promise = inputs.async_promise();
    let mut out = String::from("//! Generated by rnx. Do not edit.\n");
    out.push_str(
        "extern \"C\" {\n    \
             fn rnx_panic(message: *const u8, len: usize) -> !;\n    \
             fn rnx_bytes_alloc(cap: i64) -> *mut u8;\n    \
             fn rnx_bytes_data(buf: *mut u8) -> *mut u8;\n    \
             fn rnx_bytes_len(buf: *mut u8) -> i64;\n    \
              fn rnx_bytes_free(buf: *mut u8);\n    \
             fn rnx_retain(ptr: *mut u8);\n    \
             fn rnx_closure_invoke_many(ptr: *mut u8, argv: *const u64, argc: usize) -> u64;\n    \
             fn rnx_closure_release(ptr: *mut u8);\n    \
             fn rnx_string_from_utf8(ptr: *const u8, len: usize) -> *mut u8;\n    \
             fn rnx_string_data(s: *const u8) -> *const u8;\n    \
             fn rnx_string_len(s: *const u8) -> i64;\n    \
             fn rnx_release_str(s: *mut u8);\n\
         }\n\n",
    );
    out.push_str(ERROR_BRIDGE_SOURCE);
    out.push_str("static RNX_TRACE_INIT: std::sync::Once = std::sync::Once::new();\n\n");
    if async_promise {
        out.push_str(
            "extern \"C\" {\n    \
                 fn __rnx_future_start(poll_task: i64, done_task: i64, ptr: i64, poll_fn: i64, drop_fn: i64) -> i64;\n    \
                 fn __rnx_future_poll(id: i64) -> i64;\n    \
                 fn __rnx_sched_register(closure: u64) -> i64;\n    \
                 fn __rnx_sched_register3(closure: u64) -> i64;\n    \
                 fn rnx_any_box(tag: u32, payload: u64) -> u64;\n    \
                 fn rnx_any_unbox(any: u64) -> u64;\n    \
                 fn rnx_closure_register(fid: u64, addr: usize);\n    \
                 fn rnx_closure_new(fid: u64, ncaps: usize) -> *mut u8;\n\
             }\n\n\
             #[repr(C)]\n\
             pub struct RnxFutureOutcome { pub flag: i64, pub value: u64, pub error: i64 }\n\n\
             thread_local! { static RNX_FUTURE_POLL: std::cell::Cell<bool> = const { std::cell::Cell::new(false) }; }\n\n\
             const RNX_FUTURE_POLL_FID: u64 = 0xF000_0001;\n\n\
             extern \"C\" fn rnx_future_poll_trampoline(value: u64, _err: u64) -> u64 {\n    \
                 let id = unsafe { rnx_any_unbox(value) };\n    \
                 unsafe { __rnx_future_poll(id as i64) };\n    \
                 0\n\
             }\n\n\
             static RNX_FUTURE_INIT: std::sync::Once = std::sync::Once::new();\n\n\
             fn rnx_future_init() {\n    \
                 RNX_FUTURE_INIT.call_once(|| rnx_bridge_init());\n    \
                 unsafe { rnx_closure_register(RNX_FUTURE_POLL_FID, rnx_future_poll_trampoline as usize) };\n\
             }\n\n\
             fn rnx_future_poll_task() -> i64 {\n    \
                 rnx_future_init();\n    \
                 let ptr = unsafe { rnx_closure_new(RNX_FUTURE_POLL_FID, 0) };\n    \
                 if ptr.is_null() { return -1 }\n    \
                 unsafe { __rnx_sched_register(ptr as u64) }\n\
             }\n\n",
        );
    }
    out.push_str(
        "pub struct RnxCallbackGuard(*mut u8);\n\n\
         impl RnxCallbackGuard {\n    \
             pub fn enter(ctx: i64) -> Self {\n        \
                 let ptr = ctx as *mut u8;\n        \
                 unsafe { rnx_retain(ptr) };\n        \
                 Self(ptr)\n    \
             }\n\
         }\n\n\
         impl Drop for RnxCallbackGuard {\n    \
             fn drop(&mut self) { unsafe { rnx_closure_release(self.0) } }\n\
         }\n\n\
         pub struct RnxPersistentCallback(*mut u8);\n\n\
         unsafe impl Send for RnxPersistentCallback {}\n\
         unsafe impl Sync for RnxPersistentCallback {}\n\n\
         impl RnxPersistentCallback {\n    \
             pub fn new(ctx: i64) -> Self {\n        \
                 let ptr = ctx as *mut u8;\n        \
                 unsafe { rnx_retain(ptr) };\n        \
                 Self(ptr)\n    \
             }\n    \
             pub fn ptr(&self) -> *mut u8 { self.0 }\n\
         }\n\n\
         impl Drop for RnxPersistentCallback {\n    \
             fn drop(&mut self) { unsafe { rnx_closure_release(self.0) } }\n\
         }\n\n\
         thread_local! { static RNX_CALLBACK_CTX: std::cell::Cell<i64> = const { std::cell::Cell::new(0) }; }\n\n\
         pub struct RnxFnPtrGuard(i64);\n\n\
         impl RnxFnPtrGuard {\n    \
             pub fn enter(ctx: i64) -> Self {\n        \
                 Self(RNX_CALLBACK_CTX.with(|cell| cell.replace(ctx)))\n    \
             }\n\
         }\n\n\
         impl Drop for RnxFnPtrGuard {\n    \
             fn drop(&mut self) { RNX_CALLBACK_CTX.with(|cell| cell.set(self.0)); }\n\
         }\n\n\
         pub struct RnxCallArena(std::cell::RefCell<Vec<(*mut (), unsafe fn(*mut ()))>>);\n\n\
         impl RnxCallArena {\n    \
             pub fn new() -> Self { Self(std::cell::RefCell::new(Vec::new())) }\n    \
             pub unsafe fn stash<T>(&self, value: T) -> &T {\n        \
                 unsafe fn drop_val<T>(ptr: *mut ()) { drop(Box::from_raw(ptr as *mut T)); }\n        \
                 let raw = Box::into_raw(Box::new(value));\n        \
                 self.0.borrow_mut().push((raw as *mut (), drop_val::<T>));\n        \
                 &*(raw as *const T)\n    \
             }\n\
         }\n\n\
         impl Drop for RnxCallArena {\n    \
             fn drop(&mut self) {\n        \
                 let mut items = self.0.borrow_mut();\n        \
                 for (ptr, drop_fn) in items.drain(..).rev() {\n            \
                     unsafe { drop_fn(ptr) };\n        \
                 }\n    \
             }\n\
         }\n\n",
    );
    out.push_str("#[no_mangle]\npub extern \"C\" fn rnx_bridge_init() {\n");
    out.push_str("    std::panic::set_hook(Box::new(|info| {\n");
    out.push_str("        if RNX_PANIC_GUARD.with(|g| g.replace(true)) { return; }\n");
    if async_promise {
        out.push_str("        let origin = if RNX_FUTURE_POLL.with(|cell| cell.get()) { RNX_ERR_ORIGIN_FUTURE_POLL } else { RNX_ERR_ORIGIN_SYNC };\n");
    } else {
        out.push_str("        let origin = RNX_ERR_ORIGIN_SYNC;\n");
    }
    out.push_str("        let cell = rnx_capture_panic(info, origin);\n");
    out.push_str("        RNX_LAST_PANIC.with(|slot| { *slot.borrow_mut() = Some(cell); });\n");
    out.push_str("        RNX_PANIC_GUARD.with(|g| g.set(false));\n");
    if async_promise {
        out.push_str("        if RNX_FUTURE_POLL.with(|cell| cell.get()) { return; }\n");
    }
    if !inputs.native_trace_enabled() {
        out.push_str("        let message = format!(\"{info}\");\n");
        out.push_str("        unsafe { rnx_panic(message.as_ptr(), message.len()) };\n");
    }
    out.push_str("    }));\n");
    out.push_str("}\n\n");
    let mut requests: Vec<&RustGraphRequest> = inputs.requests.iter().collect();
    requests.sort_by(|a, b| a.name.cmp(&b.name));
    for request in requests {
        let public_ident = crate_ident(&request.name);
        let crate_ident = crate_ident(&request.cargo_name);
        out.push_str(&format!("pub mod {public_ident} {{\n    #[doc(inline)]\n    pub use ::{crate_ident}::*;\n}}\n\n"));
    }
    out
}

pub(crate) fn is_builtin_crate_root(name: &str) -> bool {
    // Prelude types and primitive method paths are not crate roots. Generated
    // source uses `Box::new` and `str::trim` without a leading `std::`, and a
    // lexical scan would otherwise try to add a `Box` dependency.
    matches!(
        name,
        "std" | "core" | "alloc" | "crate" | "self" | "super"
            | "Box" | "String" | "Vec" | "Option" | "Result" | "Iterator"
            | "Clone" | "Copy" | "Default" | "Send" | "Sync" | "Sized"
            | "Fn" | "FnMut" | "FnOnce" | "Some" | "None" | "Ok" | "Err"
            | "str" | "bool" | "char" | "usize" | "isize"
            | "u8" | "u16" | "u32" | "u64" | "u128"
            | "i8" | "i16" | "i32" | "i64" | "i128"
            | "f32" | "f64"
    )
}

fn is_ident_start(byte: u8) -> bool {
    byte.is_ascii_alphabetic() || byte == b'_'
}

fn is_ident_continue(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || byte == b'_'
}

fn follows_path_segment(bytes: &[u8], start: usize) -> bool {
    if start < 3 || &bytes[start - 2..start] != b"::" {
        return false;
    }
    let previous = bytes[start - 3];
    is_ident_continue(previous) || matches!(previous, b'>' | b')' | b']')
}

pub(crate) fn scan_path_roots(source: &str) -> BTreeSet<String> {
    let bytes = source.as_bytes();
    let mut roots = BTreeSet::new();
    let mut index = 0;
    let mut in_line_comment = false;
    let mut block_depth = 0usize;
    let mut in_string = false;
    let mut escaped = false;
    while index < bytes.len() {
        let byte = bytes[index];
        if in_line_comment {
            if byte == b'\n' {
                in_line_comment = false;
            }
            index += 1;
            continue;
        }
        if block_depth > 0 {
            if byte == b'/' && bytes.get(index + 1) == Some(&b'*') {
                block_depth += 1;
                index += 2;
                continue;
            }
            if byte == b'*' && bytes.get(index + 1) == Some(&b'/') {
                block_depth -= 1;
                index += 2;
                continue;
            }
            index += 1;
            continue;
        }
        if in_string {
            if escaped {
                escaped = false;
            } else if byte == b'\\' {
                escaped = true;
            } else if byte == b'"' {
                in_string = false;
            }
            index += 1;
            continue;
        }
        if byte == b'/' && bytes.get(index + 1) == Some(&b'/') {
            in_line_comment = true;
            index += 2;
            continue;
        }
        if byte == b'/' && bytes.get(index + 1) == Some(&b'*') {
            block_depth = 1;
            index += 2;
            continue;
        }
        if byte == b'"' {
            in_string = true;
            index += 1;
            continue;
        }
        if is_ident_start(byte) {
            let start = index;
            index += 1;
            while index < bytes.len() && is_ident_continue(bytes[index]) {
                index += 1;
            }
            if !follows_path_segment(bytes, start)
                && bytes.get(index) == Some(&b':')
                && bytes.get(index + 1) == Some(&b':')
            {
                roots.insert(source[start..index].to_string());
            }
            continue;
        }
        index += 1;
    }
    roots
}

pub(crate) fn with_alloc_extern(source: &str) -> String {
    if source.contains("extern crate alloc;") {
        return source.to_string();
    }
    const MARKER: &str = "//! Generated by rnx. Do not edit.\n";
    if let Some(rest) = source.strip_prefix(MARKER) {
        format!("{MARKER}extern crate alloc;\n{rest}")
    } else {
        format!("extern crate alloc;\n{source}")
    }
}

pub(crate) fn write_if_changed(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    match std::fs::read(path) {
        Ok(existing) if existing == bytes => Ok(()),
        _ => std::fs::write(path, bytes),
    }
}

pub fn generate_bridge(root: &Path, key: &str, inputs: &BridgeInputs) -> Result<BridgeFiles, String> {
    let dir = bridge_dir(root, key);
    std::fs::create_dir_all(dir.join("src"))
        .map_err(|e| format!("cannot create {}: {e}", dir.display()))?;
    let manifest_path = dir.join("Cargo.toml");
    let source_path = dir.join("src/lib.rs");
    write_if_changed(&manifest_path, bridge_manifest(inputs, &bridge_package_key(inputs), key).as_bytes())
        .map_err(|e| format!("cannot write {}: {e}", manifest_path.display()))?;
    write_if_changed(&source_path, bridge_source(inputs).as_bytes())
        .map_err(|e| format!("cannot write {}: {e}", source_path.display()))?;
    Ok(BridgeFiles { dir, manifest_path, source_path })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::project::RustSource;

    fn request(name: &str) -> RustGraphRequest {
        RustGraphRequest {
            name: name.to_string(),
            cargo_name: name.to_string(),
            root: PathBuf::from("/tmp/pkg"),
            source: RustSource::CratesIo,
            version: Some("1.0".to_string()),
            features: vec!["trace".to_string()],
            default_features: false,
            async_promise: false,
            main_class: None,
            opaque_paths: BTreeMap::new(),
        }
    }

    fn inputs() -> BridgeInputs {
        BridgeInputs {
            requests: vec![request("serde-json"), request("wgpu")],
            rustc_version: "1.100.1".to_string(),
            llvm_version: "23.1".to_string(),
            host: "x86_64-unknown-linux-gnu".to_string(),
            profile: BridgeProfile::Dev,
            lto: LtoMode::Off,
            used_symbols: Vec::new(),
            native_trace: false,
            jobs: 0,
        }
    }

    #[test]
    fn codegen_units_follow_jobs_and_memory() {
        let mut one = inputs();
        one.jobs = 1;
        assert_eq!(one.codegen_units(), 1);
        let mut many = inputs();
        many.jobs = 4;
        assert_eq!(many.codegen_units(), 4);
        let auto = inputs();
        assert!(auto.codegen_units() >= 1);
        let manifest = bridge_manifest(&many, "0123456789abcdef0123", "0123456789abcdef0123");
        assert!(manifest.contains("codegen-units = 4"), "{manifest}");
        let mut fat = inputs();
        fat.jobs = 4;
        fat.lto = LtoMode::Fat;
        assert_eq!(fat.codegen_units(), 1);
        let fat_manifest = bridge_manifest(&fat, "0123456789abcdef0123", "0123456789abcdef0123");
        assert!(fat_manifest.contains("codegen-units = 1"), "{fat_manifest}");
        assert!(fat_manifest.contains("lto = \"fat\""), "{fat_manifest}");
    }

    #[test]
    fn target_dir_is_shared_across_keys() {
        let root = Path::new("/tmp/project");
        assert_eq!(bridge_target_dir(root, "aaaaaaaaaaaaaaaaaaaa"), bridge_target_dir(root, "bbbbbbbbbbbbbbbbbbbb"));
    }

    #[test]
    fn bridge_keys_are_twenty_lowercase_hex_digits() {
        assert!(is_bridge_key("0123456789abcdef0123"));
        assert!(!is_bridge_key("0123456789ABCDEF0123"));
        assert!(!is_bridge_key("0123456789abcdef012"));
        assert!(!is_bridge_key("0123456789abcdef01234"));
        assert!(!is_bridge_key("not-a-bridge-key"));
    }

    #[test]
    fn shared_output_names_resolve_to_their_bridge_key() {
        let key = "0123456789abcdef0123";
        assert_eq!(shared_output_key(&format!("librnx_bridge_{key}.a")), Some(key));
        assert_eq!(shared_output_key(&format!("librnx_bridge_{key}-abc123.rlib")), Some(key));
        assert_eq!(shared_output_key(&format!("rnx_bridge_{key}-abc123")), Some(key));
        assert_eq!(shared_output_key(&format!("librnx_bridge_{key}_extra.a")), None);
        assert_eq!(shared_output_key("libserde.rlib"), None);
    }

    fn timed_file(path: &Path, bytes: &[u8], secs: u64) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, bytes).unwrap();
        let file = std::fs::File::options().write(true).open(path).unwrap();
        let time = std::time::UNIX_EPOCH + std::time::Duration::from_secs(secs);
        file.set_times(std::fs::FileTimes::new().set_accessed(time).set_modified(time)).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn write_if_changed_creates_then_skips_identical_bytes() {
        use std::os::unix::fs::MetadataExt;

        let dir = crate::scratch::dir("bridge-write-if-changed");
        let path = dir.join("lib.rs");
        write_if_changed(&path, b"one").unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), b"one");

        timed_file(&path, b"one", 30);
        let before = std::fs::metadata(&path).unwrap();
        assert_eq!(before.mtime(), 30);
        write_if_changed(&path, b"one").unwrap();
        let after = std::fs::metadata(&path).unwrap();
        assert_eq!(after.ino(), before.ino());
        assert_eq!(after.mtime(), before.mtime());
        assert_eq!(after.mtime_nsec(), before.mtime_nsec());
        assert_eq!(std::fs::read(&path).unwrap(), b"one");

        write_if_changed(&path, b"two").unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), b"two");
        assert_ne!(std::fs::metadata(&path).unwrap().mtime(), 30);
    }

    #[test]
    fn prune_cache_at_removes_stale_key_outputs_and_keeps_the_current_key() {
        let root = crate::scratch::dir("bridge-prune");
        let target = root.join("target-root");
        let old = "aaaaaaaaaaaaaaaaaaaa";
        let current = "bbbbbbbbbbbbbbbbbbbb";
        let shared_key = "cccccccccccccccccccc";
        let old_dir = target.join(old).join("debug").join("deps");
        timed_file(&old_dir.join("libserde.rlib"), b"stale", 10);
        let current_dir = target.join(current).join("debug").join("deps");
        timed_file(&current_dir.join("librnx.rlib"), b"current", 90);
        let shared = target.join("x86_64-unknown-linux-gnu").join("debug");
        let package = bridge_package_name(shared_key);
        let shared_output = shared.join(format!("lib{package}.a"));
        let shared_dep = shared.join("deps").join(format!("lib{package}-abc123.rlib"));
        timed_file(&shared_output, b"shared", 20);
        timed_file(&shared_dep, b"dep", 20);
        timed_file(&target.join("x86_64-unknown-linux-gnu").join("doc").join("serde.json"), b"keep", 1);
        let generated_old = root.join(CACHE_ROOT).join(old);
        timed_file(&generated_old.join("Cargo.toml"), b"old manifest", 30);
        let generated_current = root.join(CACHE_ROOT).join(current);
        timed_file(&generated_current.join("Cargo.toml"), b"new manifest", 80);

        let expected = crate::cache::dir_usage_bytes(&target.join(old))
            + crate::cache::dir_usage_bytes(&generated_old)
            + std::fs::metadata(&shared_output).unwrap().len()
            + std::fs::metadata(&shared_dep).unwrap().len();
        let freed = prune_cache_at(&root, &target, Some(current), 0);
        assert_eq!(freed, expected);
        assert!(!old_dir.exists());
        assert!(!shared_output.exists());
        assert!(!shared_dep.exists());
        assert!(!generated_old.exists());
        assert!(current_dir.join("librnx.rlib").is_file());
        assert!(generated_current.join("Cargo.toml").is_file());
        assert!(target.join("x86_64-unknown-linux-gnu").join("doc").join("serde.json").is_file());
    }

    #[test]
    fn prune_cache_at_stops_once_the_cap_is_met() {
        let root = crate::scratch::dir("bridge-prune-cap");
        let target = root.join("target-root");
        let older = "aaaaaaaaaaaaaaaaaaaa";
        let newer = "bbbbbbbbbbbbbbbbbbbb";
        timed_file(&target.join(older).join("payload"), b"12345", 10);
        timed_file(&target.join(newer).join("payload"), b"1234567", 20);
        prune_cache_at(&root, &target, None, 7);
        assert!(!target.join(older).exists());
        assert!(target.join(newer).join("payload").is_file());
    }

    #[test]
    fn cache_key_is_stable_and_inputs_sensitive() {
        let key = bridge_cache_key(&inputs());
        assert_eq!(key.len(), 20);
        assert_eq!(key, bridge_cache_key(&inputs()));
        let mut changed = inputs();
        changed.llvm_version = "22.1".to_string();
        assert_ne!(key, bridge_cache_key(&changed));
    }

    #[test]
    fn used_symbols_change_the_full_key_but_not_the_package_key() {
        let base = bridge_cache_key(&inputs());
        let package = bridge_package_key(&inputs());
        let mut changed = inputs();
        changed.used_symbols = vec!["rnx_probe_add".to_string()];
        assert_ne!(base, bridge_cache_key(&changed));
        assert_eq!(package, bridge_package_key(&changed));
        let mut rustc_changed = inputs();
        rustc_changed.rustc_version = "1.99.0".to_string();
        assert_ne!(package, bridge_package_key(&rustc_changed));
        let mut host_changed = inputs();
        host_changed.host = "aarch64-unknown-linux-gnu".to_string();
        assert_ne!(package, bridge_package_key(&host_changed));
        let mut profile_changed = inputs();
        profile_changed.profile = BridgeProfile::Release;
        assert_ne!(package, bridge_package_key(&profile_changed));
        let mut lto_changed = inputs();
        lto_changed.lto = LtoMode::Fat;
        assert_ne!(package, bridge_package_key(&lto_changed));
    }

    #[test]
    fn package_key_tracks_every_non_symbol_input() {
        let package = bridge_package_key(&inputs());
        let mut llvm_changed = inputs();
        llvm_changed.llvm_version = "22.1".to_string();
        assert_ne!(package, bridge_package_key(&llvm_changed));
        let mut async_changed = inputs();
        async_changed.requests[0].async_promise = true;
        assert_ne!(package, bridge_package_key(&async_changed));
        let mut trace_changed = inputs();
        trace_changed.native_trace = true;
        assert_ne!(package, bridge_package_key(&trace_changed));
        let mut version_changed = inputs();
        version_changed.requests[0].version = Some("2.0".to_string());
        assert_ne!(package, bridge_package_key(&version_changed));
        let mut features_changed = inputs();
        features_changed.requests[0].features = vec!["other".to_string()];
        assert_ne!(package, bridge_package_key(&features_changed));
        let mut jobs_changed = inputs();
        jobs_changed.jobs = 1;
        assert_ne!(package, bridge_package_key(&jobs_changed));
        let mut lto_changed = inputs();
        lto_changed.lto = LtoMode::Thin;
        assert_ne!(package, bridge_package_key(&lto_changed));
    }

    #[test]
    fn generated_manifest_uses_the_stabilized_package_name() {
        let dir = crate::scratch::dir("bridge-package-name");
        let base = inputs();
        let base_key = bridge_cache_key(&base);
        let first = generate_bridge(dir.path(), &base_key, &base).unwrap();
        let first_manifest = std::fs::read_to_string(&first.manifest_path).unwrap();
        let changed = BridgeInputs { used_symbols: vec!["rnx_probe_add".to_string()], ..inputs() };
        let changed_key = bridge_cache_key(&changed);
        assert_ne!(base_key, changed_key);
        let second = generate_bridge(dir.path(), &changed_key, &changed).unwrap();
        let second_manifest = std::fs::read_to_string(&second.manifest_path).unwrap();
        let package_name = bridge_package_name_for_inputs(&base);
        assert!(first_manifest.contains(&format!("name = \"{package_name}\"")), "{first_manifest}");
        assert!(second_manifest.contains(&format!("name = \"{package_name}\"")), "{second_manifest}");
        assert!(first_manifest.contains(&format!("version = \"0.0.0-{base_key}\"")), "{first_manifest}");
        assert!(second_manifest.contains(&format!("version = \"0.0.0-{changed_key}\"")), "{second_manifest}");
        assert_eq!(
            first_manifest.replace(&format!("0.0.0-{base_key}"), "0.0.0"),
            second_manifest.replace(&format!("0.0.0-{changed_key}"), "0.0.0")
        );
        assert_ne!(first.dir, second.dir);
        assert_eq!(first.dir.file_name().unwrap(), base_key.as_str());
        assert_eq!(second.dir.file_name().unwrap(), changed_key.as_str());
    }

    #[test]
    fn opaque_paths_change_the_cache_key() {
        let base = bridge_cache_key(&inputs());
        let mut changed = inputs();
        changed.requests[0].opaque_paths.insert(
            "Rect".to_string(),
            "crate::vello_cpu::Rect".to_string(),
        );
        let with_rect = bridge_cache_key(&changed);
        assert_ne!(base, with_rect);
        changed.requests[0]
            .opaque_paths
            .insert("Rect".to_string(), "crate::vello_cpu::OtherRect".to_string());
        assert_ne!(with_rect, bridge_cache_key(&changed));
    }

    #[test]
    fn encoded_config_sections_change_the_cache_key() {
        let base = bridge_cache_key(&inputs());
        for (key, value) in [
            (crate::rustdep::graph::BITFLAGS_KEY, "FlagsA,FlagsB"),
            (crate::rustdep::graph::EXTERNAL_VALUES_KEY, "SomeValue"),
            (crate::rustdep::graph::MONOMORPHS_KEY, "Widget<i32>"),
        ] {
            let mut changed = inputs();
            changed.requests[0].opaque_paths.insert(key.to_string(), value.to_string());
            assert_ne!(base, bridge_cache_key(&changed), "{key}");
            changed.requests[0].opaque_paths.insert(key.to_string(), format!("{value}Changed"));
            assert_ne!(bridge_cache_key(&inputs()), bridge_cache_key(&changed), "{key}");
        }
    }

    #[test]
    fn native_trace_flag_only_changes_keys_when_enabled() {
        let off = bridge_cache_key(&inputs());
        let unchanged = BridgeInputs { native_trace: false, ..inputs() };
        assert_eq!(off, bridge_cache_key(&unchanged));
        let enabled = BridgeInputs { native_trace: true, ..inputs() };
        assert_ne!(off, bridge_cache_key(&enabled));
    }

    #[test]
    fn manifest_panic_profile_follows_native_trace() {
        let off = bridge_manifest(&inputs(), "testkey", "testkey");
        assert!(off.contains("panic = \"abort\""), "{off}");
        let enabled = BridgeInputs { native_trace: true, ..inputs() };
        let on = bridge_manifest(&enabled, "testkey", "testkey");
        assert!(on.contains("panic = \"unwind\""), "{on}");
        assert!(!on.contains("panic = \"abort\""), "{on}");
    }

    #[test]
    fn generated_bridge_stashes_sync_error_only_when_enabled() {
        let off = bridge_source(&inputs());
        assert!(!off.contains("RNX_TRACE_INIT.call_once"));
        let enabled = BridgeInputs { native_trace: true, ..inputs() };
        let on = bridge_source(&enabled);
        assert!(on.contains("fn rnx_ingest_last_sync()"), "{on}");
        assert!(on.contains("rnx_error_stash_last(handle)"), "{on}");
        assert!(!on.contains("unsafe { rnx_panic("), "{on}");
    }

    #[test]
    fn manifest_emits_both_artifacts_and_release_lto() {
        let dev = bridge_manifest(&inputs(), "testkey", "testkey");
        assert!(dev.contains("crate-type = [\"staticlib\", \"cdylib\"]"));
        assert!(dev.contains("panic = \"abort\""));
        assert!(dev.contains("serde-json = { version = \"1.0\", features = [\"trace\"], default-features = false }"));
        assert!(!dev.contains("lto = \"fat\""));
        let mut release = inputs();
        release.profile = BridgeProfile::Release;
        release.lto = LtoMode::Fat;
        let text = bridge_manifest(&release, "testkey", "testkey");
        assert!(text.contains("lto = \"fat\""));
    }

    #[test]
    fn source_uses_system_allocator_and_preserves_modules() {
        let text = bridge_source(&inputs());
        assert!(!text.contains("#[global_allocator]"));
        assert!(!text.contains("fn rnx_alloc(size: usize, align: usize)"));
        assert!(text.contains("fn rnx_panic(message: *const u8, len: usize) -> !"));
        assert!(text.contains("fn rnx_bytes_alloc(cap: i64) -> *mut u8"));
        assert!(text.contains("fn rnx_bytes_data(buf: *mut u8) -> *mut u8"));
        assert!(text.contains("fn rnx_bytes_len(buf: *mut u8) -> i64"));
        assert!(text.contains("fn rnx_bytes_free(buf: *mut u8)"));
        assert!(text.contains("fn rnx_closure_invoke_many(ptr: *mut u8, argv: *const u64, argc: usize) -> u64"));
        assert!(text.contains("struct RnxCallbackGuard"));
        assert!(text.contains("struct RnxPersistentCallback"));
        assert!(text.contains("pub fn new(ctx: i64) -> Self"));
        assert!(text.contains("pub fn ptr(&self) -> *mut u8"));
        assert!(text.contains("struct RnxFnPtrGuard"));
        assert!(text.contains("pub mod wgpu {"));
        assert!(text.contains("pub mod serde_json {"));
        assert!(text.contains("pub use ::serde_json::*;"));
    }

    #[test]
    fn generated_bridge_captures_native_error_records() {
        let mut async_inputs = inputs();
        async_inputs.requests[0].async_promise = true;
        let text = bridge_source(&async_inputs);
        assert!(text.contains("pub struct RnxErrorRecord {"));
        assert!(text.contains("const _: [(); 80] = [(); std::mem::size_of::<RnxErrorRecord>()];"));
        assert!(text.contains("fn rnx_error_ingest(record: *const RnxErrorRecord) -> i64;"));
        assert!(text.contains("fn rnx_capture_panic("));
        assert!(text.contains("info.location()"));
        assert!(text.contains("Backtrace::force_capture()"));
        assert!(text.contains("RNX_ERR_FLAG_TRUNCATED"));
        assert!(text.contains("*slot.borrow_mut() = Some(cell);"));
        assert!(text.contains("pub struct RnxFutureOutcome { pub flag: i64, pub value: u64, pub error: i64 }"));
    }

    #[test]
    fn package_alias_keeps_rnx_name_and_cargo_crate_name() {
        let mut inputs = inputs();
        let mut aliased = request("serde");
        aliased.cargo_name = "serde_crate".to_string();
        inputs.requests = vec![aliased];
        let manifest = bridge_manifest(&inputs, "testkey", "testkey");
        let source = bridge_source(&inputs);
        assert!(manifest.contains("serde_crate = { version = \"1.0\""));
        assert!(source.contains("pub mod serde {"));
        assert!(source.contains("pub use ::serde_crate::*;"));
    }

    #[test]
    fn path_request_resolves_against_the_package_root() {
        let mut inputs = inputs();
        let root = PathBuf::from("/tmp/pkg");
        inputs.requests = vec![RustGraphRequest {
            name: "cpu".to_string(),
            cargo_name: "cpu-cabi".to_string(),
            root: root.clone(),
            source: crate::project::RustSource::Path { path: PathBuf::from("wrappers/cpu") },
            version: None,
            features: Vec::new(),
            default_features: true,
            async_promise: false,
            main_class: None,
            opaque_paths: BTreeMap::new(),
        }];
        let manifest = bridge_manifest(&inputs, "testkey", "testkey");
        assert!(manifest.contains("path = \"/tmp/pkg/wrappers/cpu\""), "{manifest}");
        let line = manifest.lines().find(|line| line.starts_with("cpu-cabi = ")).unwrap();
        assert!(!line.contains("version"), "{line}");
    }

    #[test]
    fn git_and_registry_requests_are_emitted() {
        let mut inputs = inputs();
        inputs.requests = vec![RustGraphRequest {
            name: "gfx".to_string(),
            cargo_name: "gfx".to_string(),
            root: PathBuf::from("/tmp/pkg"),
            source: RustSource::Git { url: "https://example.invalid/gfx".to_string(), rev: Some("abc123".to_string()) },
            version: None,
            features: Vec::new(),
            default_features: true,
            async_promise: false,
            main_class: None,
            opaque_paths: BTreeMap::new(),
        }];
        let text = bridge_manifest(&inputs, "testkey", "testkey");
        assert!(text.contains("git = \"https://example.invalid/gfx\""));
        assert!(text.contains("rev = \"abc123\""));
    }

    const SAMPLE_LOCK: &str = r#"# This file is automatically @generated by Cargo.
version = 4

[[package]]
name = "winit"
version = "0.30.0"
source = "registry+https://github.com/rust-lang/crates.io-index"
dependencies = [
 "bitflags 2.13.2",
 "dpi",
 "raw-window-handle 0.6.2",
]

[[package]]
name = "bitflags"
version = "1.3.2"

[[package]]
name = "bitflags"
version = "2.13.2"

[[package]]
name = "dpi"
version = "0.1.2"

[[package]]
name = "raw-window-handle"
version = "0.6.2"

[[package]]
name = "ambiguous"
version = "1.0.0"

[[package]]
name = "ambiguous"
version = "2.0.0"

[[package]]
name = "dup"
version = "1.0.0"

[[package]]
name = "dup"
version = "2.0.0"
"#;

    fn declared() -> BTreeSet<String> {
        ["winit", "accesskit"].into_iter().map(str::to_string).collect()
    }

    #[test]
    fn lock_parser_reads_packages_versions_and_dependency_edges() {
        let packages = parse_cargo_lock(SAMPLE_LOCK);
        assert_eq!(packages.len(), 9);
        assert_eq!(packages[0].name, "winit");
        assert_eq!(packages[0].version, "0.30.0");
        assert_eq!(packages[0].dependencies, vec!["bitflags 2.13.2", "dpi", "raw-window-handle 0.6.2"]);
        assert_eq!(packages[1].version, "1.3.2");
        assert_eq!(packages[2].version, "2.13.2");
        assert!(parse_cargo_lock("version = 4\n").is_empty());
    }

    #[test]
    fn lock_versions_are_selected_from_declared_dependency_edges() {
        let packages = parse_cargo_lock(SAMPLE_LOCK);
        let declared = declared();
        let no_targets = BTreeMap::new();
        assert_eq!(resolve_lock_version(&packages, "bitflags", &declared, &no_targets), Ok(("bitflags".to_string(), "2.13.2".to_string())));
        assert_eq!(resolve_lock_version(&packages, "dpi", &declared, &no_targets), Ok(("dpi".to_string(), "0.1.2".to_string())));
        assert_eq!(
            resolve_lock_version(&packages, "raw_window_handle", &declared, &no_targets),
            Ok(("raw-window-handle".to_string(), "0.6.2".to_string()))
        );
    }

    #[test]
    fn lock_versions_reject_missing_and_ambiguous_crates() {
        let packages = parse_cargo_lock(SAMPLE_LOCK);
        let declared = declared();
        let no_targets = BTreeMap::new();
        assert!(resolve_lock_version(&packages, "missing", &declared, &no_targets).is_err_and(|e| e.contains("no version")));
        let ambiguous = resolve_lock_version(&packages, "ambiguous", &declared, &no_targets).unwrap_err();
        assert!(ambiguous.contains("multiple versions"), "{ambiguous}");
        assert!(ambiguous.contains("1.0.0") && ambiguous.contains("2.0.0"), "{ambiguous}");
    }

    #[test]
    fn target_filtered_versions_select_a_transitive_crate() {
        let packages = parse_cargo_lock(SAMPLE_LOCK);
        let declared = declared();
        let no_targets = BTreeMap::new();
        assert!(resolve_lock_version(&packages, "dup", &declared, &no_targets).is_err_and(|e| e.contains("multiple versions")));
        let targets: BTreeMap<String, BTreeSet<String>> =
            [("dup".to_string(), BTreeSet::from(["2.0.0".to_string()]))].into_iter().collect();
        assert_eq!(
            resolve_lock_version(&packages, "dup", &declared, &targets),
            Ok(("dup".to_string(), "2.0.0".to_string()))
        );
        let multiple: BTreeMap<String, BTreeSet<String>> =
            [("dup".to_string(), BTreeSet::from(["1.0.0".to_string(), "2.0.0".to_string()]))]
                .into_iter()
                .collect();
        assert!(resolve_lock_version(&packages, "dup", &declared, &multiple).is_err_and(|e| e.contains("multiple versions")));
    }

    #[test]
    fn dependency_merge_sorts_all_entries_and_preserves_sections() {
        let manifest = "[package]\nname = \"x\"\n\n[dependencies]\nwinit = \"0.30\"\n\n[profile.dev]\npanic = \"abort\"\n";
        let extra: BTreeMap<String, String> = [
            ("dpi".to_string(), "0.1.2".to_string()),
            ("bitflags".to_string(), "2.13.2".to_string()),
        ]
        .into_iter()
        .collect();
        let merged = merge_dependencies(manifest, &extra);
        assert_eq!(merged.matches("[dependencies]").count(), 1);
        assert!(
            merged.contains(
                "bitflags = { version = \"2.13.2\", default-features = false }\ndpi = { version = \"0.1.2\", default-features = false }\nwinit = \"0.30\"\n"
            ),
            "{merged}"
        );
        assert!(merged.contains("[profile.dev]\npanic = \"abort\"\n"), "{merged}");
        assert_eq!(merge_dependencies(manifest, &BTreeMap::new()), manifest);
    }

    #[test]
    fn source_scan_finds_only_path_roots_outside_comments_and_strings() {
        let source = r#"
// dpi::Ignored::from_line_comment()
/* cursor_icon::Ignored::from_block_comment() */
let text = "smol_str::Ignored::from_string";
pub mod winit { pub use ::winit::*; }
let a = std::ops::Range::default();
let b = dpi::PhysicalSize::new(1, 2);
let c = bitflags::bitflags! {};
let d = crate::winit::dpi::PhysicalPos;
let e = alloc::vec::Vec::<u8>::new();
"#;
        let roots = scan_path_roots(source);
        for expected in ["winit", "std", "dpi", "bitflags", "alloc", "crate"] {
            assert!(roots.contains(expected), "missing {expected}: {roots:?}");
        }
        for absent in ["ops", "Ignored", "smol_str", "cursor_icon", "vec"] {
            assert!(!roots.contains(absent), "unexpected {absent}: {roots:?}");
        }
    }

    #[test]
    fn alloc_extern_is_added_once_after_the_generated_header() {
        let source = "//! Generated by rnx. Do not edit.\nfn main() {}\n";
        assert_eq!(
            with_alloc_extern(source),
            "//! Generated by rnx. Do not edit.\nextern crate alloc;\nfn main() {}\n"
        );
        assert_eq!(with_alloc_extern("extern crate alloc;\nfn main() {}\n"), "extern crate alloc;\nfn main() {}\n");
    }
}
