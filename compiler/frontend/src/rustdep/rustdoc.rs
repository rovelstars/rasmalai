use crate::checksum::Sha256;
use crate::rustdep::abi;
use crate::rustdep::bridge::{self, BridgeFiles, BridgeInputs};
use crate::rustdep::build_layout::{publish_dir, replace_call_aliases, staging_path};
use crate::rustdep::docs::{self, RnxTy, RustItem, RustItemKind, TraitDef, TypeShape};
use crate::rustdep::graph::{BRIDGE_ABI_VERSION, RustGraphRequest};
use crate::rustdep::toolchain::ToolchainInfo;
use crate::rustdep::wrapper;
use diagnostics::{Code, Diagnostic};
use std::collections::{BTreeMap, BTreeSet};
use std::io::Read as _;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::SystemTime;

struct PreparedModule {
    lowered: abi::ModuleLowering,
    all_fns: Vec<abi::BridgeFn>,
    all_items: Vec<RustItem>,
    unsupported: Vec<abi::UnsupportedItem>,
    legacy_unsupported: Vec<wrapper::UnsupportedItem>,
}

fn import_alias(line: &str) -> Option<String> {
    line.rsplit_once(" as ")
        .map(|(_, alias)| alias.trim().to_string())
}

fn capitalize(word: &str) -> String {
    let mut chars = word.chars();
    match chars.next() {
        None => String::new(),
        Some(first) => first.to_uppercase().collect::<String>() + chars.as_str(),
    }
}

fn unclaimed_owner_fns<'a>(
    all_fns: &'a [abi::BridgeFn],
    claimed_fn_symbols: &BTreeSet<String>,
    emitted_class_names: &BTreeSet<String>,
) -> Vec<&'a abi::BridgeFn> {
    all_fns
        .iter()
        .filter(|function| {
            function.owner.as_ref().is_some_and(|owner| {
                !claimed_fn_symbols.contains(&function.symbol)
                    && !emitted_class_names.contains(owner)
            })
        })
        .collect()
}

pub(crate) fn suppressed_struct_names(
    group_structs: &BTreeMap<String, abi::StructInfo>,
) -> BTreeSet<String> {
    group_structs
        .values()
        .filter(|struct_info| {
            !struct_info.generic_args.is_empty()
                && !struct_info.rnx_name.ends_with(
                    &struct_info
                        .generic_args
                        .iter()
                        .map(|arg| arg.rsplit("::").next().unwrap_or(arg).to_string())
                        .collect::<String>(),
                )
        })
        .map(|struct_info| struct_info.rnx_name.clone())
        .collect()
}

pub(crate) fn class_opaque_emitted(
    info: &abi::OpaqueInfo,
    facades: &BTreeSet<String>,
    referenced: &BTreeSet<String>,
    group_structs: &BTreeMap<String, abi::StructInfo>,
    global_referenced: &BTreeSet<String>,
) -> bool {
    let suppressed = suppressed_struct_names(group_structs);
    class_opaque_emitted_precomputed(info, facades, referenced, &suppressed, global_referenced)
}

pub(crate) fn class_opaque_emitted_precomputed(
    info: &abi::OpaqueInfo,
    facades: &BTreeSet<String>,
    referenced: &BTreeSet<String>,
    suppressed_structs: &BTreeSet<String>,
    global_referenced: &BTreeSet<String>,
) -> bool {
    if info.from_config {
        return true;
    }
    if !facades.contains(&info.facade_name) && !referenced.contains(&info.rnx_name) {
        return false;
    }
    let struct_suppresses = suppressed_structs.contains(&info.rnx_name);
    if !struct_suppresses {
        return true;
    }
    if info.facade_name == info.rnx_name || info.generic_types.is_empty() {
        return false;
    }
    match abi::facade_suffix(info) {
        Some(suffix) => {
            let specialized = format!("{}{suffix}", info.facade_name);
            referenced.contains(&specialized) || global_referenced.contains(&specialized)
        }
        None => false,
    }
}

fn declaration_ref_tokens(source: &str) -> BTreeSet<String> {
    source
        .split(|ch: char| !ch.is_ascii_alphanumeric() && ch != '_')
        .filter(|token| !token.is_empty())
        .map(str::to_string)
        .collect()
}

pub(crate) fn opaque_belongs_to_group(
    info: &abi::OpaqueInfo,
    group: &[String],
    group_paths: &[Vec<String>],
) -> bool {
    if group.len() == 1 && info.module_path.len() == 2 {
        return true;
    }
    let best = group_paths
        .iter()
        .filter(|path| info.module_path.starts_with(path))
        .max_by_key(|path| path.len());
    best.is_some_and(|path| path.as_slice() == group)
}

fn view_types_in_source(source: &str) -> BTreeSet<String> {
    const VIEWS: [&str; 7] = [
        "ByteBuffer",
        "UInt8View",
        "UInt16View",
        "UInt32View",
        "UInt64View",
        "Float32View",
        "Float64View",
    ];
    let tokens: BTreeSet<&str> = source
        .split(|c: char| !c.is_ascii_alphanumeric() && c != '_')
        .filter(|token| !token.is_empty())
        .collect();
    VIEWS
        .iter()
        .filter(|view| tokens.contains(*view))
        .map(|view| view.to_string())
        .collect()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MediaRustdocTarget {
    pub rnx_name: &'static str,
    pub cargo_name: &'static str,
    pub crate_ident: &'static str,
    pub version: &'static str,
    pub features: &'static [&'static str],
    pub default_features: bool,
}

pub const MEDIA_WRAPPER_CARGO_NAME: &str = "media-rust";

pub const MEDIA_RUSTDOC_TARGETS: &[MediaRustdocTarget] = &[
    MediaRustdocTarget {
        rnx_name: "rfd",
        cargo_name: "rfd",
        crate_ident: "rfd",
        version: "0.18",
        features: &["xdg-portal"],
        default_features: false,
    },
    MediaRustdocTarget {
        rnx_name: "rodio",
        cargo_name: "rodio",
        crate_ident: "rodio",
        version: "0.23",
        features: &[],
        default_features: true,
    },
    MediaRustdocTarget {
        rnx_name: "nokhwa",
        cargo_name: "nokhwa",
        crate_ident: "nokhwa",
        version: "0.10",
        features: &["decoding", "input-v4l", "output-threaded"],
        default_features: false,
    },
    MediaRustdocTarget {
        rnx_name: "ffmpeg",
        cargo_name: "ffmpeg-next",
        crate_ident: "ffmpeg_next",
        version: "9",
        features: &["codec", "format", "software-resampling", "software-scaling"],
        default_features: false,
    },
];

fn normalized_crate_name(name: &str) -> String {
    name.replace('-', "_")
}

impl MediaRustdocTarget {
    pub fn json_names(&self) -> [String; 2] {
        [
            format!("{}.json", self.cargo_name),
            format!("{}.json", normalized_crate_name(self.cargo_name)),
        ]
    }

    fn matches_any(&self, names: &BTreeSet<String>) -> bool {
        [self.rnx_name, self.cargo_name, self.crate_ident]
            .iter()
            .any(|candidate| names.contains(&normalized_crate_name(candidate)))
    }

    pub fn rustdoc_command(&self, manifest: &Path, host: &str) -> String {
        format!(
            "RUSTC_BOOTSTRAP=1 cargo rustdoc -p {} --manifest-path {} --target {} -- -Z unstable-options --output-format json",
            self.cargo_name,
            manifest.display(),
            host
        )
    }
}

pub fn declared_media_rustdoc_targets(requests: &[RustGraphRequest]) -> Vec<MediaRustdocTarget> {
    let declared: BTreeSet<String> = requests
        .iter()
        .flat_map(|request| [request.name.as_str(), request.cargo_name.as_str()])
        .map(normalized_crate_name)
        .collect();
    MEDIA_RUSTDOC_TARGETS
        .iter()
        .copied()
        .filter(|target| target.matches_any(&declared))
        .collect()
}

pub fn media_wrapper_rustdoc_targets(requests: &[RustGraphRequest]) -> Vec<MediaRustdocTarget> {
    let wrapper_declared = requests.iter().any(|request| {
        normalized_crate_name(&request.cargo_name)
            == normalized_crate_name(MEDIA_WRAPPER_CARGO_NAME)
    });
    if wrapper_declared {
        MEDIA_RUSTDOC_TARGETS.to_vec()
    } else {
        Vec::new()
    }
}

pub fn declared_media_modules(requests: &[RustGraphRequest]) -> BTreeSet<String> {
    requests
        .iter()
        .filter(|request| {
            MEDIA_RUSTDOC_TARGETS.iter().any(|target| {
                request.cargo_name == target.cargo_name || request.name == target.rnx_name
            })
        })
        .map(|request| request.name.clone())
        .collect()
}

pub fn missing_media_rustdoc_json(
    doc_dir: &Path,
    targets: &[MediaRustdocTarget],
) -> Vec<MediaRustdocTarget> {
    targets
        .iter()
        .copied()
        .filter(|target| {
            target
                .json_names()
                .iter()
                .all(|name| !doc_dir.join(name).is_file())
        })
        .collect()
}

pub fn media_rustdoc_missing_diagnostic(
    missing: &[MediaRustdocTarget],
    doc_dir: &Path,
    manifest: &Path,
    host: &str,
) -> Diagnostic {
    let names: Vec<&str> = missing.iter().map(|target| target.cargo_name).collect();
    let commands: Vec<String> = missing
        .iter()
        .map(|target| target.rustdoc_command(manifest, host))
        .collect();
    Diagnostic::new(
        Code::E108,
        format!(
            "rustdoc JSON for {} is missing from {}",
            names.join(", "),
            doc_dir.display()
        ),
    )
    .with_hint(format!(
        "generate it with the bridge target directory set: {}",
        commands.join("; ")
    ))
}

fn exported_fn_names(body: &str) -> Vec<String> {
    body.lines()
        .filter_map(|line| line.trim_start().strip_prefix("export fn "))
        .filter_map(|rest| rest.split('(').next())
        .map(str::trim)
        .filter(|name| !name.is_empty())
        .map(str::to_string)
        .collect()
}

pub fn wrappers_root() -> PathBuf {
    crate::cache::global_cache_dir().join("bridge-wrappers")
}

pub const WRAPPER_PRUNE_GRACE_SECS: u64 = 60 * 60;
pub const WRAPPER_PRUNE_MAX_DIRS: usize = 32;
pub const WRAPPER_PRUNE_MAX_FREED_BYTES: u64 = 256 * 1024 * 1024;
pub const WRAPPER_PRUNE_STATE_TTL_SECS: u64 = 60 * 60;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WrapperPrunePolicy {
    pub keep_bytes: u64,
    pub grace_secs: u64,
    pub max_dirs: usize,
    pub max_freed_bytes: u64,
    pub now_secs: u64,
    pub protected_names: BTreeSet<String>,
}

impl WrapperPrunePolicy {
    pub fn new(keep_bytes: u64, now_secs: u64) -> Self {
        Self {
            keep_bytes,
            grace_secs: WRAPPER_PRUNE_GRACE_SECS,
            max_dirs: WRAPPER_PRUNE_MAX_DIRS,
            max_freed_bytes: WRAPPER_PRUNE_MAX_FREED_BYTES,
            now_secs,
            protected_names: BTreeSet::new(),
        }
    }

    fn low_watermark(&self) -> u64 {
        self.keep_bytes.saturating_sub(self.keep_bytes / 4)
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct WrapperPruneOutcome {
    pub scanned_bytes: u64,
    pub total_bytes: u64,
    pub freed_bytes: u64,
    pub removed_dirs: usize,
    pub skipped_fresh_state: bool,
    pub skipped_disabled: bool,
    pub skipped_contended: bool,
    pub skipped_test_global: bool,
}

fn wrapper_family_roots_at(global: &Path) -> [(&'static str, PathBuf); 3] {
    [
        ("bridge-wrappers", global.join("bridge-wrappers")),
        ("bridge-surfaces", global.join("bridge-surfaces")),
        ("bridge-builds", global.join("bridge-builds")),
    ]
}

fn wrapper_family_roots() -> [(&'static str, PathBuf); 3] {
    wrapper_family_roots_at(&crate::cache::global_cache_dir())
}

fn wrapper_prune_suppressed_for_test_global(global: &Path) -> bool {
    let under_test = cfg!(test) || std::env::var_os("NEXTEST").is_some();
    let scratch = global.components().any(|component| {
        component
            .as_os_str()
            .to_string_lossy()
            .starts_with("rnx-test-")
    });
    under_test && !scratch && !global.starts_with(std::env::temp_dir())
}

fn leased_wrapper_names(global: &Path, now_secs: u64) -> BTreeSet<String> {
    crate::cache_gc::collect_lease_keys(&crate::cache_gc::lease_dir(global), now_secs)
}

/// Removes the oldest content-addressed wrapper directories until each store
/// fits `keep_bytes`, bounded per call by `WrapperPrunePolicy` defaults. A
/// directory younger than the grace period is counted in the total but never
/// removed, so a build that staged its symlinks moments ago keeps its target.
pub fn prune_wrappers_cache(keep_bytes: u64) -> u64 {
    let global = crate::cache::global_cache_dir();
    let now_secs = crate::cache::unix_now_secs();
    let protected_names = leased_wrapper_names(&global, now_secs);
    let mut freed = 0u64;
    for (_, root) in wrapper_family_roots() {
        let mut policy = WrapperPrunePolicy::new(keep_bytes, now_secs);
        policy.protected_names = protected_names.clone();
        freed = freed.saturating_add(prune_wrappers_at_policy(&root, &policy).freed_bytes);
    }
    freed
}

pub fn auto_prune_wrappers_cache_at(
    global: &Path,
    env_policy: &crate::cache::CachePolicy,
    now_secs: u64,
) -> WrapperPruneOutcome {
    let mut outcome = WrapperPruneOutcome::default();
    if !env_policy.auto_gc_enabled {
        outcome.skipped_disabled = true;
        return outcome;
    }
    if wrapper_prune_suppressed_for_test_global(global) {
        outcome.skipped_test_global = true;
        return outcome;
    }
    let Some(_lock) = crate::cache::AutoGcLock::try_acquire(global) else {
        outcome.skipped_contended = true;
        return outcome;
    };
    let protected_names = leased_wrapper_names(global, now_secs);
    let mut all_skipped = true;
    for (pool, root) in wrapper_family_roots_at(global) {
        let mut policy = WrapperPrunePolicy::new(env_policy.pool_target(pool), now_secs);
        policy.protected_names = protected_names.clone();
        let part = prune_wrappers_at_policy(&root, &policy);
        all_skipped &= part.skipped_fresh_state;
        outcome.scanned_bytes = outcome.scanned_bytes.saturating_add(part.scanned_bytes);
        outcome.total_bytes = outcome.total_bytes.saturating_add(part.total_bytes);
        outcome.freed_bytes = outcome.freed_bytes.saturating_add(part.freed_bytes);
        outcome.removed_dirs += part.removed_dirs;
    }
    outcome.skipped_fresh_state = all_skipped;
    outcome
}

pub fn auto_prune_wrappers_cache() -> WrapperPruneOutcome {
    let global = crate::cache::global_cache_dir();
    let env_policy = crate::cache::CachePolicy::from_env_for_dir(&global);
    auto_prune_wrappers_cache_at(&global, &env_policy, crate::cache::unix_now_secs())
}

fn prune_wrappers_at(root: &Path, keep_bytes: u64) -> u64 {
    let policy = WrapperPrunePolicy::new(keep_bytes, crate::cache::unix_now_secs());
    prune_wrappers_at_policy(root, &policy).freed_bytes
}

fn wrapper_prune_state_path(root: &Path) -> PathBuf {
    root.join(".prune-state")
}

fn wrapper_prune_state_fresh(root: &Path, policy: &WrapperPrunePolicy) -> bool {
    let Ok(text) = std::fs::read_to_string(wrapper_prune_state_path(root)) else {
        return false;
    };
    let mut parts = text.trim().split('\t');
    if parts.next() != Some("v1") {
        return false;
    }
    let checked = parts.next().and_then(|v| v.parse::<u64>().ok());
    let total = parts.next().and_then(|v| v.parse::<u64>().ok());
    let keep = parts.next().and_then(|v| v.parse::<u64>().ok());
    match (checked, total, keep) {
        (Some(checked), Some(total), Some(keep)) => {
            keep == policy.keep_bytes
                && total <= policy.keep_bytes
                && policy.now_secs.saturating_sub(checked) <= WRAPPER_PRUNE_STATE_TTL_SECS
        }
        _ => false,
    }
}

fn write_wrapper_prune_state(root: &Path, policy: &WrapperPrunePolicy, total_bytes: u64) {
    let text = format!(
        "v1\t{}\t{}\t{}\n",
        policy.now_secs, total_bytes, policy.keep_bytes
    );
    crate::cache_gc::write_text_atomic(&wrapper_prune_state_path(root), &text);
}

fn system_time_secs(time: SystemTime) -> u64 {
    time.duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn dir_stats_single_pass(path: &Path) -> (u64, u64) {
    let mut total = 0u64;
    let mut newest = 0u64;
    let mut stack = vec![path.to_path_buf()];
    while let Some(cur) = stack.pop() {
        let Ok(meta) = std::fs::symlink_metadata(&cur) else {
            continue;
        };
        if meta.file_type().is_symlink() {
            continue;
        }
        if meta.is_file() {
            total = total.saturating_add(meta.len());
            if let Ok(time) = meta.modified() {
                newest = newest.max(system_time_secs(time));
            }
        } else if meta.is_dir() {
            if let Ok(entries) = std::fs::read_dir(&cur) {
                for entry in entries.flatten() {
                    stack.push(entry.path());
                }
            }
        }
    }
    (total, newest)
}

fn remove_dir_via_trash(path: &Path, root: &Path) -> bool {
    use std::sync::atomic::{AtomicU64, Ordering};
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let trash = root.join(crate::cache_gc::GC_TRASH_DIR);
    if std::fs::create_dir_all(&trash).is_err() {
        return false;
    }
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| "entry".to_string());
    let tag = format!(
        "{}-{}-{}",
        NEXT.fetch_add(1, Ordering::Relaxed),
        std::process::id(),
        name
    );
    let staged = trash.join(tag);
    if std::fs::symlink_metadata(&staged).is_ok() {
        return false;
    }
    if std::fs::rename(path, &staged).is_err() {
        return false;
    }
    std::fs::remove_dir_all(&staged).is_ok()
}

fn is_reserved_store_entry(name: &str) -> bool {
    name.starts_with('.') || name.starts_with('_') || name == "blobs"
}

pub fn prune_wrappers_at_policy(root: &Path, policy: &WrapperPrunePolicy) -> WrapperPruneOutcome {
    let mut outcome = WrapperPruneOutcome::default();
    if wrapper_prune_state_fresh(root, policy) {
        outcome.skipped_fresh_state = true;
        return outcome;
    }
    let Ok(entries) = std::fs::read_dir(root) else {
        return outcome;
    };
    let swept = crate::cache_gc::sweep_trash(root);
    outcome.freed_bytes = swept.freed_bytes;
    outcome.removed_dirs = swept.removed_count;
    let mut paths: Vec<PathBuf> = entries.flatten().map(|entry| entry.path()).collect();
    paths.sort();
    let mut groups: Vec<(PathBuf, u64, u64)> = Vec::new();
    let mut total = 0u64;
    for path in paths {
        let Some(name) = path.file_name().map(|n| n.to_string_lossy().into_owned()) else {
            continue;
        };
        if is_reserved_store_entry(&name) {
            continue;
        }
        let Ok(meta) = std::fs::symlink_metadata(&path) else {
            continue;
        };
        if meta.file_type().is_symlink() || !meta.is_dir() {
            continue;
        }
        let (bytes, newest) = dir_stats_single_pass(&path);
        total = total.saturating_add(bytes);
        groups.push((path, bytes, newest));
    }
    outcome.scanned_bytes = total;
    outcome.total_bytes = total;
    if total <= policy.keep_bytes {
        write_wrapper_prune_state(root, policy, total);
        return outcome;
    }
    groups.sort_by(|a, b| a.2.cmp(&b.2).then_with(|| a.0.cmp(&b.0)));
    let target = policy.low_watermark();
    let mut scan_freed = 0u64;
    let mut removed = 0usize;
    for (path, bytes, newest) in &groups {
        if total.saturating_sub(scan_freed) <= target {
            break;
        }
        if removed >= policy.max_dirs {
            break;
        }
        if removed > 0 && scan_freed >= policy.max_freed_bytes {
            break;
        }
        let protected = path
            .file_name()
            .map(|name| {
                policy
                    .protected_names
                    .contains(&name.to_string_lossy().into_owned())
            })
            .unwrap_or(false);
        if protected {
            continue;
        }
        if policy.now_secs.saturating_sub(*newest) <= policy.grace_secs {
            break;
        }
        if remove_dir_via_trash(path, root) {
            scan_freed = scan_freed.saturating_add(*bytes);
            removed += 1;
        }
    }
    outcome.freed_bytes = outcome.freed_bytes.saturating_add(scan_freed);
    outcome.removed_dirs += removed;
    outcome.total_bytes = total.saturating_sub(scan_freed);
    write_wrapper_prune_state(root, policy, outcome.total_bytes);
    outcome
}

fn wrapper_blob_path(store: &Path, hash: &str) -> PathBuf {
    let shard = hash.get(..2).unwrap_or("00");
    store.join("blobs").join(shard).join(hash)
}

fn ensure_wrapper_blob(store: &Path, source: &str) -> Option<PathBuf> {
    let hash = Sha256::hexdigest(source.as_bytes());
    let blob = wrapper_blob_path(store, &hash);
    if blob.is_file() {
        let valid = std::fs::metadata(&blob)
            .ok()
            .and_then(|meta| usize::try_from(meta.len()).ok())
            == Some(source.len())
            && std::fs::read(&blob)
                .ok()
                .is_some_and(|bytes| Sha256::hexdigest(&bytes) == hash);
        if valid {
            return Some(blob);
        }
        std::fs::remove_file(&blob).ok();
    }
    let parent = blob.parent()?;
    std::fs::create_dir_all(parent).ok()?;
    let staged = staging_path(parent, &hash);
    if std::fs::write(&staged, source).is_err() {
        std::fs::remove_file(&staged).ok();
        return None;
    }
    if std::fs::rename(&staged, &blob).is_err() {
        std::fs::remove_file(&staged).ok();
        return blob.is_file().then_some(blob);
    }
    Some(blob)
}

fn link_blob_or_write(blob: Option<&Path>, target: &Path, source: &str) -> std::io::Result<()> {
    if target.exists() {
        std::fs::remove_file(target)?;
    }
    if let Some(blob) = blob
        && std::fs::hard_link(blob, target).is_ok()
    {
        return Ok(());
    }
    std::fs::write(target, source)
}

fn wrappers_digest(generated: &[(PathBuf, String)]) -> String {
    let mut material = format!(
        "abi:{BRIDGE_ABI_VERSION}|gen:{}\n",
        crate::rustdep::graph::GENERATION_SEQUENCE
    );
    for (path, source) in generated {
        material.push_str(&format!(
            "path:{}\nbytes:{}\n{source}\n",
            path.display(),
            source.len()
        ));
    }
    Sha256::hexdigest(material.as_bytes())
}

fn stage_generated(
    generated: &[(PathBuf, String)],
    digest: &str,
    roots: &[&Path],
) -> Result<(), Diagnostic> {
    crate::cache_gc::lease_key(digest);
    let store = wrappers_root();
    let global = store.join(digest);
    if !global.is_dir() {
        let staged = staging_path(&store, &format!(".{digest}"));
        std::fs::create_dir_all(&staged).map_err(|e| {
            Diagnostic::new(
                Code::E108,
                format!("cannot create global wrapper staging directory: {e}"),
            )
        })?;
        for (relative, source) in generated {
            let target = staged.join(relative);
            if let Some(parent) = target.parent() {
                std::fs::create_dir_all(parent).map_err(|e| {
                    Diagnostic::new(
                        Code::E108,
                        format!("cannot create {}: {e}", parent.display()),
                    )
                })?;
            }
            let blob = ensure_wrapper_blob(&store, source);
            link_blob_or_write(blob.as_deref(), &target, source).map_err(|e| {
                Diagnostic::new(
                    Code::E108,
                    format!("cannot write {}: {e}", target.display()),
                )
            })?;
        }
        publish_dir(&staged, &global)?;
    }
    for root in roots {
        for (relative, source) in generated {
            let target = root.join(relative);
            std::fs::remove_file(&target).ok();
            if let Some(parent) = target.parent() {
                std::fs::create_dir_all(parent).map_err(|e| {
                    Diagnostic::new(
                        Code::E108,
                        format!("cannot create {}: {e}", parent.display()),
                    )
                })?;
            }
            let linked = {
                #[cfg(unix)]
                {
                    std::os::unix::fs::symlink(global.join(relative), &target).is_ok()
                }
                #[cfg(windows)]
                {
                    std::os::windows::fs::symlink_file(global.join(relative), &target).is_ok()
                }
                #[cfg(not(any(unix, windows)))]
                {
                    false
                }
            };
            if !linked {
                std::fs::write(&target, source).map_err(|e| {
                    Diagnostic::new(
                        Code::E108,
                        format!("cannot write {}: {e}", target.display()),
                    )
                })?;
            }
        }
    }
    Ok(())
}

struct RouteMemoEntry {
    key: String,
    pinned: Vec<std::sync::Arc<serde_json::Value>>,
    routes: (
        BTreeMap<Vec<String>, Vec<String>>,
        BTreeMap<Vec<String>, Vec<String>>,
    ),
}

fn route_memo() -> &'static std::sync::Mutex<Vec<RouteMemoEntry>> {
    static MEMO: std::sync::OnceLock<std::sync::Mutex<Vec<RouteMemoEntry>>> =
        std::sync::OnceLock::new();
    MEMO.get_or_init(|| std::sync::Mutex::new(Vec::new()))
}

/// `docs::pub_use_routes_resolved` memoized per process. The key is the
/// declared crate's rustdoc text hash plus the names and identities of
/// the normal/evidence documents; `pinned` keeps those `Arc<Value>`s
/// alive for as long as the entry is retained so a pointer in the key
/// can never be recycled by a different document. This only dedupes
/// repeated route-evidence work inside one `rnx` invocation.
fn pub_use_routes_cached(
    declared_crate: &str,
    text: &str,
    normal_docs: &[(&str, &serde_json::Value)],
    evidence_docs: &[(&str, &serde_json::Value)],
    pinned: Vec<std::sync::Arc<serde_json::Value>>,
) -> (
    BTreeMap<Vec<String>, Vec<String>>,
    BTreeMap<Vec<String>, Vec<String>>,
) {
    let mut key = format!(
        "{declared_crate}|{}|",
        crate::checksum::Sha256::hexdigest(text.as_bytes())
    );
    for (name, value) in normal_docs {
        key.push_str(&format!("n:{name}@{:p};", *value));
    }
    key.push('|');
    for (name, value) in evidence_docs {
        key.push_str(&format!("e:{name}@{:p};", *value));
    }
    {
        let memo = route_memo().lock().unwrap_or_else(|e| e.into_inner());
        if let Some(entry) = memo.iter().find(|entry| entry.key == key) {
            return entry.routes.clone();
        }
    }
    let routes = docs::pub_use_routes_resolved(declared_crate, normal_docs, evidence_docs);
    let mut memo = route_memo().lock().unwrap_or_else(|e| e.into_inner());
    if memo.len() >= 16 {
        memo.clear();
    }
    memo.push(RouteMemoEntry {
        key,
        pinned,
        routes: routes.clone(),
    });
    routes
}

fn rustdoc_request_result(
    request: &RustGraphRequest,
    text: &str,
    external_values: &BTreeMap<String, std::sync::Arc<serde_json::Value>>,
    external_alias_maps: &BTreeMap<String, std::sync::Arc<docs::AliasMap>>,
    external_paths: &BTreeMap<String, std::sync::Arc<BTreeMap<String, Vec<String>>>>,
    external_parsed: &BTreeMap<String, std::sync::Arc<Vec<RustItem>>>,
    bitflags_by_module: &BTreeMap<String, BTreeSet<String>>,
    external_values_by_module: &BTreeMap<String, BTreeSet<String>>,
    monomorphs_by_module: &BTreeMap<String, BTreeMap<String, Vec<String>>>,
    referenced_precomputed: &BTreeMap<String, BTreeMap<String, String>>,
    direct_crates: &BTreeSet<String>,
    evidence_values: &BTreeMap<String, std::sync::Arc<serde_json::Value>>,
) -> Result<
    (
        String,
        Vec<RustItem>,
        Vec<TraitDef>,
        BTreeMap<String, Vec<String>>,
        Vec<docs::DroppedItem>,
    ),
    Diagnostic,
> {
    {
        let parse_error = |e: String| {
            Diagnostic::new(
                Code::E108,
                format!("cannot parse rustdoc JSON for `{}`: {e}", request.name),
            )
        };
        let (mut items, dropped) =
            docs::parse_rustdoc_json_with_dropped(text).map_err(parse_error)?;
        let raw_root_arc = docs::rustdoc_value_cached(text).ok();
        let raw_root: &serde_json::Value = raw_root_arc
            .as_deref()
            .unwrap_or(&serde_json::Value::Null);
        if let Some(names) = bitflags_by_module.get(&request.name) {
            if !names.is_empty() {
                if let Some(index) = raw_root.get("index").and_then(serde_json::Value::as_object) {
                    let raw_impls = docs::BitflagsIndex::build(index);
                    docs::promote_declared_bitflags_indexed(index, &raw_impls, names, &mut items);
                }
            }
        }
        let declared_crate = request.cargo_name.replace('-', "_");
        let mut merged: BTreeSet<String> = items.iter().map(|item| item.name.clone()).collect();
        let mut merged_pairs: BTreeSet<(String, Vec<String>)> = items
            .iter()
            .map(|item| (item.name.clone(), item.rust_def_path.clone()))
            .collect();
        let local_aliases: BTreeSet<String> = items
            .iter()
            .filter(|item| item.kind == RustItemKind::TypeAlias)
            .map(|item| item.name.clone())
            .collect();
        let referenced = referenced_precomputed.clone();
        let mut route_docs: Vec<(&str, &serde_json::Value)> =
            vec![(declared_crate.as_str(), raw_root)];
        for (name, value) in external_values {
            route_docs.push((name.as_str(), value.as_ref()));
        }
        let evidence_docs: Vec<(&str, &serde_json::Value)> = route_docs
            .iter()
            .map(|(name, value)| {
                let fallback: &serde_json::Value = value;
                (
                    *name,
                    evidence_values
                        .get(*name)
                        .map(|arc| arc.as_ref())
                        .unwrap_or(fallback),
                )
            })
            .collect();
        let mut pinned: Vec<std::sync::Arc<serde_json::Value>> = external_values
            .values()
            .cloned()
            .chain(evidence_values.values().cloned())
            .collect();
        if let Some(arc) = &raw_root_arc {
            pinned.push(arc.clone());
        }
        let (routes, route_evidence) = pub_use_routes_cached(
            &declared_crate,
            text,
            &route_docs,
            &evidence_docs,
            pinned,
        );
        let own_alias_map = docs::alias_map_from_value(raw_root);
        let mut effective_referenced = referenced.clone();
        for (crate_name, kinds) in docs::referenced_external_kinds_value(raw_root) {
            let entry = effective_referenced.entry(crate_name).or_default();
            for (name, kind) in kinds {
                entry.entry(name).or_insert(kind);
            }
        }
        for (crate_name, wanted) in &effective_referenced {
            if wanted.is_empty() {
                continue;
            }
            if matches!(crate_name.as_str(), "std" | "core" | "alloc")
                || crate_name == &declared_crate
            {
                continue;
            }
            let Some(ext_arc) = external_parsed.get(crate_name) else {
                continue;
            };
            let ext_items: &[RustItem] = ext_arc.as_slice();
            let ext_root: Option<&serde_json::Value> =
                external_values.get(crate_name).map(|value| value.as_ref());
            let bitflags_names = bitflags_by_module.get(&request.name);
            let ext_index: Option<&serde_json::Map<String, serde_json::Value>> =
                match (bitflags_names, ext_root) {
                    (Some(names), Some(root)) if !names.is_empty() => {
                        root.get("index").and_then(serde_json::Value::as_object)
                    }
                    _ => None,
                };
            let ext_impls = ext_index.map(docs::BitflagsIndex::build);
            if let Some(map) = external_alias_maps.get(crate_name) {
                let skip_names = docs::defined_type_names(&items);
                for item in &mut items {
                    docs::resolve_item_aliases_from_map(item, map, &skip_names);
                }
            }
            let ext_skip_names = docs::defined_type_names(ext_items);
            let mut routed_overrides: BTreeMap<String, Vec<String>> = BTreeMap::new();
            if !routes.is_empty() {
                let empty_def: BTreeMap<String, Vec<String>> = BTreeMap::new();
                let ext_def = external_paths
                    .get(crate_name)
                    .map(|map| map.as_ref())
                    .unwrap_or(&empty_def);
                let prefix = format!("{crate_name}:");
                for item in ext_items {
                    let key_id = if item.owner.is_some() {
                        item.owner_id.as_deref().unwrap_or(item.item_id.as_str())
                    } else {
                        item.item_id.as_str()
                    };
                    let raw = key_id.strip_prefix(&prefix).unwrap_or(key_id);
                    let Some(key) = ext_def.get(raw) else {
                        continue;
                    };
                    if let Some(route) = routes.get(key) {
                        let mut routed = vec![request.name.clone()];
                        routed.extend(route.iter().cloned());
                        routed_overrides.insert(key_id.to_string(), routed);
                    }
                }
            }
            let routed_of = |item: &RustItem| -> Option<&Vec<String>> {
                let key_id = if item.owner.is_some() {
                    item.owner_id.as_deref().unwrap_or(item.item_id.as_str())
                } else {
                    item.item_id.as_str()
                };
                routed_overrides.get(key_id)
            };
            let mut evidence_overrides: BTreeMap<String, Vec<String>> = BTreeMap::new();
            if !route_evidence.is_empty() {
                let empty_def: BTreeMap<String, Vec<String>> = BTreeMap::new();
                let ext_def = external_paths
                    .get(crate_name)
                    .map(|map| map.as_ref())
                    .unwrap_or(&empty_def);
                let prefix = format!("{crate_name}:");
                for item in ext_items {
                    let key_id = if item.owner.is_some() {
                        item.owner_id.as_deref().unwrap_or(item.item_id.as_str())
                    } else {
                        item.item_id.as_str()
                    };
                    let raw = key_id.strip_prefix(&prefix).unwrap_or(key_id);
                    let Some(key) = ext_def.get(raw) else {
                        continue;
                    };
                    if let Some(route) = route_evidence.get(key) {
                        let mut routed = vec![request.name.clone()];
                        routed.extend(route.iter().cloned());
                        evidence_overrides.insert(key_id.to_string(), routed);
                    }
                }
            }
            let routed_evidence_of = |item: &RustItem| -> Option<&Vec<String>> {
                let key_id = if item.owner.is_some() {
                    item.owner_id.as_deref().unwrap_or(item.item_id.as_str())
                } else {
                    item.item_id.as_str()
                };
                evidence_overrides
                    .get(key_id)
                    .or_else(|| routed_overrides.get(key_id))
            };
            let materialize = |item: &RustItem| -> RustItem {
                let mut owned = item.clone();
                if let (Some(names), Some(index), Some(impls)) =
                    (bitflags_names, ext_index, ext_impls.as_ref())
                {
                    docs::promote_declared_bitflags_indexed(
                        index,
                        impls,
                        names,
                        std::slice::from_mut(&mut owned),
                    );
                }
                docs::resolve_item_aliases_from_map(&mut owned, &own_alias_map, &ext_skip_names);
                docs::mark_external_items(std::slice::from_mut(&mut owned), crate_name);
                if let Some(routed) = routed_of(item) {
                    owned.routed_path = routed.clone();
                }
                owned
            };
            let mut value_items: BTreeMap<String, std::borrow::Cow<'_, RustItem>> = BTreeMap::new();
            for item in ext_items
                .iter()
                .filter(|item| item.owner.is_none() && item.reachable)
                .filter(|item| {
                    matches!(
                        &item.shape,
                        Some(docs::TypeShape::Struct { .. })
                            | Some(docs::TypeShape::BitFlags { .. })
                            | Some(docs::TypeShape::Enum { .. })
                    )
                })
            {
                let cow = match (bitflags_names, ext_index, ext_impls.as_ref()) {
                    (Some(names), Some(index), Some(impls)) if names.contains(&item.name) => {
                        let mut owned = item.clone();
                        docs::promote_declared_bitflags_indexed(
                            index,
                            impls,
                            names,
                            std::slice::from_mut(&mut owned),
                        );
                        std::borrow::Cow::Owned(owned)
                    }
                    _ => std::borrow::Cow::Borrowed(item),
                };
                value_items.insert(item.name.clone(), cow);
            }
            let alias_items: BTreeMap<String, &RustItem> = ext_items
                .iter()
                .filter(|item| {
                    item.owner.is_none() && item.reachable && item.kind == RustItemKind::TypeAlias
                })
                .map(|item| (item.name.clone(), item))
                .collect();
            let mut ext_wanted: BTreeMap<String, String> = wanted.clone();
            let preexisting_wanted = referenced.get(crate_name).cloned().unwrap_or_default();
            ext_wanted.retain(|name, _| {
                preexisting_wanted.contains_key(name)
                    || value_items.get(name).is_some_and(|item| {
                        routed_evidence_of(item).is_some_and(|routed| {
                            !routed.is_empty()
                                && !(routed.len() > 1 && direct_crates.contains(&routed[1]))
                        })
                    })
                    || alias_items.get(name).is_some_and(|item| {
                        routed_evidence_of(item).is_some_and(|routed| {
                            !routed.is_empty()
                                && !(routed.len() > 1 && direct_crates.contains(&routed[1]))
                        })
                    })
            });
            if ext_wanted.is_empty() {
                continue;
            }
            if let Some(names) = external_values_by_module.get(&request.name) {
                for name in names {
                    if ext_wanted.contains_key(name) {
                        continue;
                    }
                    if let Some(item) = value_items.get(name) {
                        let kind = if matches!(item.shape, Some(docs::TypeShape::Enum { .. })) {
                            "enum"
                        } else {
                            "struct"
                        };
                        ext_wanted.insert(name.clone(), kind.to_string());
                    }
                }
            }
            let mut worklist: Vec<String> = ext_wanted.keys().cloned().collect();
            let mut visited_wanted: BTreeSet<String> = ext_wanted.keys().cloned().collect();
            while let Some(name) = worklist.pop() {
                let Some(item) = value_items.get(&name) else {
                    continue;
                };
                let mut deps = Vec::new();
                match &item.shape {
                    Some(docs::TypeShape::Struct {
                        fields,
                        all_public: true,
                        ..
                    }) => {
                        for (_, ty) in fields {
                            collect_named_type_names(ty, &mut deps);
                        }
                    }
                    Some(docs::TypeShape::BitFlags { bits, .. }) => {
                        collect_named_type_names(bits, &mut deps);
                    }
                    Some(docs::TypeShape::Enum { variants, .. }) => {
                        for (_, fields) in variants {
                            for ty in fields {
                                collect_named_type_names(ty, &mut deps);
                            }
                        }
                    }
                    _ => {}
                }
                for other in ext_items
                    .iter()
                    .filter(|item| item.owner.as_deref() == Some(name.as_str()) && item.reachable)
                {
                    if let Some(sig) = &other.typed_signature {
                        for (_, ty) in &sig.params {
                            collect_named_type_names(ty, &mut deps);
                        }
                        if let Some(result) = &sig.result {
                            collect_named_type_names(result, &mut deps);
                        }
                    }
                }
                for dep in deps {
                    if !visited_wanted.insert(dep.clone()) {
                        continue;
                    }
                    let Some(dep_item) = value_items.get(&dep) else {
                        continue;
                    };
                    let marked_def_len = if dep_item.rust_def_path.first().map(String::as_str)
                        == Some(docs::EXTERNAL_PREFIX)
                    {
                        dep_item.rust_def_path.len()
                    } else {
                        dep_item.rust_def_path.len() + 2
                    };
                    let pub_nameable =
                        dep_item.reachable && (!dep_item.path.is_empty() || marked_def_len == 3);
                    if !pub_nameable {
                        continue;
                    }
                    let dep_kind = if matches!(dep_item.shape, Some(docs::TypeShape::Enum { .. })) {
                        "enum"
                    } else {
                        "struct"
                    };
                    ext_wanted.insert(dep.clone(), dep_kind.to_string());
                    worklist.push(dep);
                }
            }
            for (name, kind) in ext_wanted.clone() {
                if kind != "type_alias" {
                    continue;
                }
                let Some(alias_item) = alias_items.get(&name).copied() else {
                    continue;
                };
                if items.iter().any(|local| {
                    local.owner.is_none() && local.name == name && local.shape.is_some()
                }) {
                    continue;
                }
                let Some(target_text) = alias_item.alias_target.as_deref() else {
                    continue;
                };
                let Some((target_name, target_args)) = parse_alias_target(target_text) else {
                    continue;
                };
                if target_name == name {
                    continue;
                }
                let target_def = ext_items
                    .iter()
                    .chain(external_parsed.values().flat_map(|parsed| parsed.iter()))
                    .find(|item| {
                        item.owner.is_none()
                            && item.reachable
                            && item.name == target_name
                            && item.shape.is_some()
                    });
                let Some(target_def) = target_def else {
                    continue;
                };
                let (params, shape) = match &target_def.shape {
                    Some(docs::TypeShape::Struct {
                        type_params,
                        fields,
                        all_public,
                    }) => {
                        let mut fields = fields.clone();
                        for (_, ty) in fields.iter_mut() {
                            substitute_type_params(ty, type_params, &target_args);
                        }
                        (
                            type_params.clone(),
                            Some(docs::TypeShape::Struct {
                                type_params: Vec::new(),
                                fields,
                                all_public: *all_public,
                            }),
                        )
                    }
                    Some(docs::TypeShape::Enum {
                        type_params,
                        variants,
                        field_names,
                    }) => {
                        let mut variants = variants.clone();
                        for (_, fields) in variants.iter_mut() {
                            for ty in fields.iter_mut() {
                                substitute_type_params(ty, type_params, &target_args);
                            }
                        }
                        (
                            type_params.clone(),
                            Some(docs::TypeShape::Enum {
                                type_params: Vec::new(),
                                variants,
                                field_names: field_names.clone(),
                            }),
                        )
                    }
                    Some(docs::TypeShape::BitFlags {
                        type_params,
                        bits,
                        flags,
                    }) => {
                        let mut bits = bits.clone();
                        substitute_type_params(&mut bits, type_params, &target_args);
                        (
                            type_params.clone(),
                            Some(docs::TypeShape::BitFlags {
                                type_params: Vec::new(),
                                bits,
                                flags: flags.clone(),
                            }),
                        )
                    }
                    None => continue,
                };
                if !params.is_empty() && target_args.len() < params.len() {
                    continue;
                }
                let Some(shape) = shape else { continue };
                let mut owned = materialize(alias_item);
                owned.kind = target_def.kind;
                owned.type_params = Vec::new();
                owned.fn_type_params = Vec::new();
                owned.shape = Some(shape);
                if owned.doc.is_empty() {
                    owned.doc = target_def.doc.clone();
                }
                let pair = (owned.name.clone(), owned.rust_def_path.clone());
                if merged_pairs.insert(pair) {
                    merged.insert(owned.name.clone());
                    items.push(owned);
                }
            }
            for (name, kind) in &ext_wanted {
                if kind != "enum" {
                    continue;
                }
                let Some(item) = value_items.get(name) else {
                    continue;
                };
                if let Some(docs::TypeShape::Enum { variants, .. }) = &item.shape {
                    let supported = variants
                        .iter()
                        .all(|(_, fields)| fields.iter().all(external_field_supported));
                    if !supported {
                        continue;
                    }
                }
                let aliased_here = items
                    .iter()
                    .any(|local| alias_targets_type(local, &item.name));
                let owned = materialize(item);
                let pair = (owned.name.clone(), owned.rust_def_path.clone());
                if aliased_here || merged_pairs.insert(pair) {
                    merged.insert(owned.name.clone());
                    items.push(owned);
                }
            }
            let mut known: BTreeSet<String> = merged.clone();
            for name in [
                "String",
                "Vec",
                "Option",
                "Result",
                "Box",
                "Cow",
                "Arc",
                "Rc",
                "PathBuf",
                "OsString",
                "Duration",
                "NonZero",
                "NonZeroU8",
                "NonZeroU16",
                "NonZeroU32",
                "NonZeroU64",
                "NonZeroUsize",
                "NonZeroI8",
                "NonZeroI16",
                "NonZeroI32",
                "NonZeroI64",
                "NonZeroIsize",
            ] {
                known.insert(name.to_string());
            }
            let mut alias_merges: BTreeSet<String> = BTreeSet::new();
            loop {
                let mut progress = false;
                for (name, kind) in &ext_wanted {
                    if kind != "struct" {
                        continue;
                    }
                    let Some(found) = value_items.get(name) else {
                        continue;
                    };
                    let mut item = materialize(found);
                    if merged_pairs.contains(&(name.clone(), item.rust_def_path.clone()))
                        && !local_aliases.contains(name)
                    {
                        continue;
                    }
                    let mut promote_to_opaque = false;
                    let mut deferred = false;
                    let (type_params, deps, supported) = match &item.shape {
                        Some(docs::TypeShape::Struct {
                            type_params,
                            fields,
                            all_public: true,
                        }) => {
                            let mut deps = Vec::new();
                            for (_, ty) in fields {
                                collect_named_type_names(ty, &mut deps);
                            }
                            let fields_supported =
                                fields.iter().all(|(_, ty)| external_field_supported(ty));
                            let unresolved = deps
                                .iter()
                                .any(|dep| !known.contains(dep) && !type_params.contains(dep));
                            if !fields_supported && type_params.is_empty() {
                                promote_to_opaque = true;
                                (type_params.clone(), Vec::new(), true)
                            } else if unresolved && type_params.is_empty() {
                                deferred = true;
                                (type_params.clone(), Vec::new(), false)
                            } else {
                                let kept = deps
                                    .into_iter()
                                    .filter(|dep| known.contains(dep) || type_params.contains(dep))
                                    .collect();
                                (type_params.clone(), kept, true)
                            }
                        }
                        Some(docs::TypeShape::Struct {
                            type_params,
                            all_public: false,
                            ..
                        }) => {
                            let pub_ok = !item
                                .rust_def_path
                                .iter()
                                .any(|part| part == "platform_impl");
                            let ok =
                                pub_ok && type_params.is_empty() && item.generic_lifetimes <= 1;
                            (type_params.clone(), Vec::new(), ok)
                        }
                        Some(docs::TypeShape::BitFlags {
                            type_params, bits, ..
                        }) => {
                            let mut deps = Vec::new();
                            collect_named_type_names(bits, &mut deps);
                            (type_params.clone(), deps, external_field_supported(bits))
                        }
                        _ => continue,
                    };
                    if promote_to_opaque {
                        item.shape = Some(docs::TypeShape::Struct {
                            type_params: type_params.clone(),
                            fields: Vec::new(),
                            all_public: false,
                        });
                    }
                    if !deferred
                        && supported
                        && deps
                            .iter()
                            .all(|dep| known.contains(dep) || type_params.contains(dep))
                    {
                        let inserted =
                            merged_pairs.insert((name.clone(), item.rust_def_path.clone()));
                        if inserted {
                            merged.insert(name.clone());
                        }
                        if inserted
                            || local_aliases.contains(name) && alias_merges.insert(name.clone())
                        {
                            items.push(item);
                            known.insert(name.clone());
                            progress |= inserted;
                        }
                    }
                }
                if !progress {
                    break;
                }
            }
            for (name, kind) in &ext_wanted {
                if kind != "struct" {
                    continue;
                }
                let Some(found) = value_items.get(name) else {
                    continue;
                };
                let mut item = materialize(found);
                if merged_pairs.contains(&(name.clone(), item.rust_def_path.clone())) {
                    continue;
                }
                if let Some(docs::TypeShape::Struct {
                    type_params,
                    all_public: true,
                    ..
                }) = &item.shape
                {
                    let type_params = type_params.clone();
                    item.shape = Some(docs::TypeShape::Struct {
                        type_params,
                        fields: Vec::new(),
                        all_public: false,
                    });
                } else {
                    continue;
                }
                if merged_pairs.insert((name.clone(), item.rust_def_path.clone())) {
                    merged.insert(name.clone());
                    items.push(item);
                }
            }
            fn mentions_iterator(ty: &RnxTy) -> bool {
                match ty {
                    RnxTy::Iterator(_) => true,
                    RnxTy::Slice(inner)
                    | RnxTy::Vec(inner)
                    | RnxTy::Option(inner)
                    | RnxTy::Future(inner)
                    | RnxTy::Ref { inner, .. }
                    | RnxTy::Ptr { inner, .. } => mentions_iterator(inner),
                    RnxTy::Array(inner, _) => mentions_iterator(inner),
                    RnxTy::Result(ok, err) => mentions_iterator(ok) || mentions_iterator(err),
                    RnxTy::Tuple(items) => items.iter().any(mentions_iterator),
                    RnxTy::Named { path, args } => {
                        matches!(path.last().map(String::as_str), Some("Iter" | "IterNames"))
                            || args.iter().any(mentions_iterator)
                    }
                    RnxTy::Assoc {
                        self_ty,
                        trait_args,
                        args,
                        ..
                    } => {
                        mentions_iterator(self_ty)
                            || trait_args.iter().any(mentions_iterator)
                            || args.iter().any(mentions_iterator)
                    }
                    RnxTy::ImplTrait { traits, target, .. } => {
                        traits
                            .iter()
                            .flat_map(|b| b.args.iter())
                            .any(|arg| mentions_iterator(arg))
                            || mentions_iterator(target)
                    }
                    RnxTy::Callback { inputs, output, .. } => {
                        inputs.iter().any(mentions_iterator)
                            || output.as_ref().is_some_and(|ty| mentions_iterator(ty))
                    }
                    _ => false,
                }
            }
            for borrowed in ext_items {
                if !borrowed.reachable {
                    continue;
                }
                if !matches!(borrowed.kind, RustItemKind::Function | RustItemKind::Method) {
                    continue;
                }
                let Some(owner) = &borrowed.owner else {
                    continue;
                };
                if !merged.contains(owner) {
                    continue;
                }
                let item = materialize(borrowed);
                if item.typed_signature.as_ref().is_some_and(|sig| {
                    sig.params.iter().any(|(_, ty)| mentions_iterator(ty))
                        || sig.result.as_ref().is_some_and(|ty| mentions_iterator(ty))
                }) {
                    continue;
                }
                if items.iter().any(|local| {
                    local.owner.as_deref() == Some(owner.as_str())
                        && local.name == item.name
                        && local.signature == item.signature
                }) {
                    continue;
                }
                items.push(item);
            }
        }
        let (module_traits, mut defaults) =
            docs::parse_trait_defs_and_defaults_from_value((*raw_root).clone())
                .map_err(parse_error)?;
        for (name, types) in monomorphs_by_module
            .get(&request.name)
            .into_iter()
            .flatten()
        {
            defaults
                .entry(name.clone())
                .or_insert_with(|| types.clone());
        }
        return Ok((
            request.name.clone(),
            items,
            module_traits,
            defaults,
            dropped,
        ));
    }
}

fn timing_enabled() -> bool {
    std::sync::OnceLock::new()
        .get_or_init(|| std::env::var_os("RNX_TIMING").is_some())
        .clone()
}

fn timing_point(label: &str, started: std::time::Instant) {
    if timing_enabled() {
        eprintln!(
            "[rnx-timing] {label}: {:.3}s",
            started.elapsed().as_secs_f64()
        );
    }
}

const RUSTDOC_CACHE_VERSION: u32 = 2;

fn rustdoc_cache_dir() -> PathBuf {
    wrappers_root().join("_rustdoc")
}

struct LockPackage {
    name: String,
    source: Option<String>,
    checksum: Option<String>,
}

fn parse_lock_packages(lock_text: &str) -> Vec<LockPackage> {
    let mut out = Vec::new();
    for block in lock_text.split("[[package]]").skip(1) {
        let mut pkg = LockPackage {
            name: String::new(),
            source: None,
            checksum: None,
        };
        for line in block.lines() {
            let trimmed = line.trim();
            if trimmed.starts_with('[') {
                break;
            }
            let Some((field, value)) = trimmed.split_once(" = ") else {
                continue;
            };
            let value = value.trim().trim_matches('"');
            match field.trim() {
                "name" => pkg.name = value.to_string(),
                "source" => pkg.source = Some(value.to_string()),
                "checksum" => pkg.checksum = Some(value.to_string()),
                _ => {}
            }
        }
        if !pkg.name.is_empty() {
            out.push(pkg);
        }
    }
    out
}

fn rustdoc_cacheable(packages: &[LockPackage], package: &str) -> bool {
    let wanted = normalized_crate_name(package);
    let mut any = false;
    for pkg in packages {
        if normalized_crate_name(&pkg.name) != wanted {
            continue;
        }
        any = true;
        let pinned = pkg.checksum.is_some()
            || pkg
                .source
                .as_deref()
                .is_some_and(|source| source.starts_with("git+"));
        if !pinned {
            return false;
        }
    }
    any
}

/// Material hashed into every `_rustdoc` cache fingerprint. Only inputs
/// that can change the JSON `cargo rustdoc -p <package>` produces belong
/// here: the declared requests (crate, source, version requirement,
/// features, default-features) and the bridge ABI version. Profile, LTO
/// mode, codegen units, used symbols, and native trace are deliberately
/// excluded so `rnx lock` and `rnx build` (any `--lto` value) share one
/// rustdoc cache entry. Resolved versions and checksums enter through the
/// canonical lock digest in `rustdoc_cache_fingerprint`, `rustc` and the
/// target host (which fixes the `cfg` attributes) are hashed alongside,
/// and path-dependency manifests enter through `path_manifest_digest`.
fn rustdoc_cache_material(inputs: &BridgeInputs) -> String {
    let mut requests: Vec<&RustGraphRequest> = inputs.requests.iter().collect();
    requests.sort_by(|a, b| a.cargo_name.cmp(&b.cargo_name).then_with(|| a.name.cmp(&b.name)));
    let mut material = format!("abi:{BRIDGE_ABI_VERSION}\n");
    for request in requests {
        let mut features = request.features.clone();
        features.sort();
        features.dedup();
        material.push_str(&format!(
            "{}|{}|{}|{}|{}\n",
            request.cargo_name,
            request.source.describe(),
            request.version.as_deref().unwrap_or(""),
            features.join(","),
            if request.default_features { "default" } else { "no-default" },
        ));
    }
    material
}

fn rustdoc_cache_fingerprint(
    material: &str,
    rustc_version: &str,
    host: &str,
    package: &str,
    lock_bytes: &[u8],
    path_manifest_digest: &str,
) -> String {
    let mut h = Sha256::new();
    h.update(format!(
        "rustdoc-cache:{RUSTDOC_CACHE_VERSION}\nmaterial:{material}\nrustc:{rustc_version}\nhost:{host}\npkg:{}\npath-manifests:{path_manifest_digest}\n",
        normalized_crate_name(package),
    ).as_bytes());
    h.update(crate::rustdep::graph::canonical_lock_digest(material, lock_bytes).as_bytes());
    crate::checksum::hex_of(&h.finish())
}

const RUSTDOC_CACHE_GZIP_MIN_BYTES: usize = 4096;
const RUSTDOC_CACHE_GZIP_LEVEL: u32 = 6;

fn rustdoc_cache_plain_path(dir: &Path, fingerprint: &str) -> PathBuf {
    dir.join(format!("{fingerprint}.json"))
}

fn rustdoc_cache_gzip_path(dir: &Path, fingerprint: &str) -> PathBuf {
    dir.join(format!("{fingerprint}.json.gz"))
}

fn rustdoc_cache_blob_path(dir: &Path, hash: &str) -> PathBuf {
    let shard = hash.get(..2).unwrap_or("00");
    dir.join("blobs")
        .join(shard)
        .join(format!("{hash}.json.gz"))
}

fn gzip_compress_deterministic(data: &[u8]) -> Option<Vec<u8>> {
    use std::io::Write as _;
    let mut encoder = flate2::GzBuilder::new().mtime(0).write(
        Vec::new(),
        flate2::Compression::new(RUSTDOC_CACHE_GZIP_LEVEL),
    );
    encoder.write_all(data).ok()?;
    encoder.finish().ok()
}

fn gzip_decompress(data: &[u8]) -> Option<Vec<u8>> {
    let mut decoder = flate2::read::GzDecoder::new(data);
    let mut out = Vec::new();
    decoder.read_to_end(&mut out).ok()?;
    Some(out)
}

fn publish_cache_file(staged: &Path, target: &Path) -> bool {
    std::fs::remove_file(target).ok();
    if std::fs::rename(staged, target).is_ok() {
        true
    } else {
        std::fs::remove_file(staged).ok();
        false
    }
}

fn ensure_rustdoc_blob(dir: &Path, hash: &str, gz_bytes: &[u8]) -> Option<PathBuf> {
    let blob = rustdoc_cache_blob_path(dir, hash);
    if blob.is_file() {
        return Some(blob);
    }
    let parent = blob.parent()?;
    std::fs::create_dir_all(parent).ok()?;
    let staged = staging_path(parent, hash);
    if std::fs::write(&staged, gz_bytes).is_err() {
        std::fs::remove_file(&staged).ok();
        return None;
    }
    if std::fs::rename(&staged, &blob).is_err() {
        std::fs::remove_file(&staged).ok();
        return blob.is_file().then_some(blob);
    }
    Some(blob)
}

fn rustdoc_cache_load(dir: &Path, fingerprint: &str) -> Option<String> {
    if let Ok(bytes) = std::fs::read(rustdoc_cache_gzip_path(dir, fingerprint))
        && let Some(raw) = gzip_decompress(&bytes)
        && let Ok(text) = String::from_utf8(raw)
    {
        return Some(text);
    }
    std::fs::read_to_string(rustdoc_cache_plain_path(dir, fingerprint)).ok()
}

fn rustdoc_cache_store(dir: &Path, fingerprint: &str, text: &str) {
    if std::fs::create_dir_all(dir).is_err() {
        return;
    }
    let plain_path = rustdoc_cache_plain_path(dir, fingerprint);
    let gz_path = rustdoc_cache_gzip_path(dir, fingerprint);
    let mut fallback_bytes: Option<Vec<u8>> = None;
    let blob = if text.len() >= RUSTDOC_CACHE_GZIP_MIN_BYTES {
        let hash = Sha256::hexdigest(text.as_bytes());
        let blob_path = rustdoc_cache_blob_path(dir, &hash);
        if blob_path.is_file() {
            Some((hash, blob_path))
        } else {
            match gzip_compress_deterministic(text.as_bytes()).filter(|gz| gz.len() < text.len()) {
                Some(gz) => {
                    let ensured = ensure_rustdoc_blob(dir, &hash, &gz);
                    fallback_bytes = Some(gz);
                    ensured.map(|path| (hash, path))
                }
                None => None,
            }
        }
    } else {
        None
    };
    if let Some((hash, blob)) = &blob {
        let staged = staging_path(dir, fingerprint);
        let shard = hash.get(..2).unwrap_or("00");
        let rel_target = format!("blobs/{shard}/{hash}.json.gz");
        #[cfg(unix)]
        let linked = std::os::unix::fs::symlink(&rel_target, &staged).is_ok()
            || std::fs::hard_link(blob, &staged).is_ok();
        #[cfg(windows)]
        let linked = std::os::windows::fs::symlink_file(&rel_target, &staged).is_ok()
            || std::fs::hard_link(blob, &staged).is_ok();
        #[cfg(not(any(unix, windows)))]
        let linked = std::fs::hard_link(blob, &staged).is_ok();
        let staged_ok = linked
            || match &fallback_bytes {
                Some(bytes) => std::fs::write(&staged, bytes).is_ok(),
                None => gzip_compress_deterministic(text.as_bytes())
                    .is_some_and(|bytes| std::fs::write(&staged, &bytes).is_ok()),
            };
        if staged_ok && publish_cache_file(&staged, &gz_path) {
            std::fs::remove_file(&plain_path).ok();
        }
        std::fs::remove_file(&staged).ok();
        return;
    }
    let staged = staging_path(dir, fingerprint);
    if std::fs::write(&staged, text).is_ok() && publish_cache_file(&staged, &plain_path) {
        std::fs::remove_file(&gz_path).ok();
    }
    std::fs::remove_file(&staged).ok();
}

fn rustdoc_hidden_cache_dir() -> PathBuf {
    rustdoc_cache_dir().join("hidden")
}

fn rustdoc_hidden_cache_fingerprint(
    material: &str,
    rustc_version: &str,
    host: &str,
    package: &str,
    lock_bytes: &[u8],
    path_manifest_digest: &str,
) -> String {
    let mut h = Sha256::new();
    h.update(format!(
        "rustdoc-cache-hidden:2\nmaterial:{material}\nrustc:{rustc_version}\nhost:{host}\npkg:{}\npath-manifests:{path_manifest_digest}\ndocument-hidden-items:true\n",
        normalized_crate_name(package),
    ).as_bytes());
    h.update(crate::rustdep::graph::canonical_lock_digest(material, lock_bytes).as_bytes());
    crate::checksum::hex_of(&h.finish())
}

fn generate_hidden_rustdoc(
    cargo: &Path,
    manifest: &Path,
    hidden_target_dir: &Path,
    host: &str,
    crate_name: &str,
    jobs: usize,
) -> Option<String> {
    let doc_dir = hidden_target_dir.join(host).join("doc");
    let mut packages = vec![crate_name.to_string()];
    let hyphenated = crate_name.replace('_', "-");
    if hyphenated != crate_name {
        packages.push(hyphenated);
    }
    for package in &packages {
        let mut cmd = Command::new(cargo);
        cmd.arg("rustdoc")
            .arg("-p")
            .arg(package)
            .arg("--manifest-path")
            .arg(manifest)
            .arg("--target")
            .arg(host);
        if jobs > 1 && std::env::var_os("CARGO_BUILD_JOBS").is_none() {
            cmd.arg("--jobs").arg(jobs.to_string());
        }
        cmd.arg("--")
            .arg("-Z")
            .arg("unstable-options")
            .arg("--output-format")
            .arg("json")
            .arg("--document-hidden-items")
            .env("RUSTC_BOOTSTRAP", "1")
            .env("CARGO_TARGET_DIR", hidden_target_dir)
            .env("CARGO_INCREMENTAL", "0");
        let Ok(output) = cmd.output() else { continue };
        if !output.status.success() {
            continue;
        }
        for candidate in [
            crate_name.to_string(),
            format!("{}.json", normalized_crate_name(crate_name)),
            format!("{crate_name}.json"),
        ] {
            let file = if candidate.ends_with(".json") {
                candidate
            } else {
                format!("{candidate}.json")
            };
            if let Ok(text) = std::fs::read_to_string(doc_dir.join(&file)) {
                return Some(text);
            }
        }
    }
    None
}

fn generate_hidden_rustdocs(
    cargo: &Path,
    manifest: &Path,
    hidden_target_dir: &Path,
    host: &str,
    packages: &[(String, String)],
    jobs: usize,
) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    if packages.is_empty() {
        return out;
    }
    let doc_dir = hidden_target_dir.join(host).join("doc");
    let mut cmd = Command::new(cargo);
    cmd.arg("rustdoc");
    for (_, package) in packages {
        cmd.arg("-p").arg(package);
    }
    cmd.arg("--manifest-path")
        .arg(manifest)
        .arg("--target")
        .arg(host);
    if jobs > 1 && std::env::var_os("CARGO_BUILD_JOBS").is_none() {
        cmd.arg("--jobs").arg(jobs.to_string());
    }
    cmd.arg("--")
        .arg("-Z")
        .arg("unstable-options")
        .arg("--output-format")
        .arg("json")
        .arg("--document-hidden-items")
        .env("RUSTC_BOOTSTRAP", "1")
        .env("CARGO_TARGET_DIR", hidden_target_dir)
        .env("CARGO_INCREMENTAL", "0");
    if let Ok(output) = cmd.output() {
        if output.status.success() {
            for (crate_name, _) in packages {
                for candidate in [
                    crate_name.to_string(),
                    format!("{}.json", normalized_crate_name(crate_name)),
                    format!("{crate_name}.json"),
                ] {
                    let file = if candidate.ends_with(".json") {
                        candidate
                    } else {
                        format!("{candidate}.json")
                    };
                    if let Ok(text) = std::fs::read_to_string(doc_dir.join(&file)) {
                        out.insert(crate_name.clone(), text);
                        break;
                    }
                }
            }
            return out;
        }
    }
    for (crate_name, _) in packages {
        if let Some(text) =
            generate_hidden_rustdoc(cargo, manifest, hidden_target_dir, host, crate_name, jobs)
        {
            out.insert(crate_name.clone(), text);
        }
    }
    out
}

fn install_rustdoc_cache_hit(
    cache_dir: &Path,
    fingerprint: &str,
    doc_dir: &Path,
    package: &str,
) -> bool {
    let Some(text) = rustdoc_cache_load(cache_dir, fingerprint) else {
        return false;
    };
    if std::fs::create_dir_all(doc_dir).is_err() {
        return false;
    }
    let mut names = vec![format!("{package}.json")];
    let underscored = format!("{}.json", normalized_crate_name(package));
    if underscored != names[0] {
        names.push(underscored);
    }
    let mut installed = false;
    for name in names {
        let staged = staging_path(doc_dir, fingerprint);
        if std::fs::write(&staged, &text).is_ok() {
            installed |= std::fs::rename(&staged, doc_dir.join(&name)).is_ok();
            std::fs::remove_file(&staged).ok();
        }
    }
    installed
}

pub fn generate_rustdoc_json(
    root: &Path,
    key: &str,
    inputs: &BridgeInputs,
    files: &BridgeFiles,
    toolchain: &ToolchainInfo,
) -> Result<
    (
        BTreeMap<String, Vec<RustItem>>,
        BTreeMap<String, Vec<TraitDef>>,
        BTreeMap<String, BTreeMap<String, Vec<String>>>,
        BTreeMap<String, Vec<docs::DroppedItem>>,
    ),
    Diagnostic,
> {
    let package_key = bridge::bridge_package_key(inputs);
    crate::cache_gc::lease_keys(&[key.to_string(), package_key.clone()]);
    let mut all = BTreeMap::new();
    let mut all_traits = BTreeMap::new();
    let mut all_defaults = BTreeMap::new();
    let target_dir = bridge::bridge_target_dir(root, key);
    std::fs::create_dir_all(&target_dir).map_err(|e| {
        Diagnostic::new(
            Code::E108,
            format!("cannot create Rust bridge target directory: {e}"),
        )
    })?;
    // Cargo rustdoc truncates and rewrites the shared doc JSON files in this
    // target directory, so generation and reads of those files must not
    // overlap another process's rustdoc run.
    let _rustdoc_lock =
        crate::cache_gc::acquire_blocking_lock_file(&target_dir.join(".bridge-rustdoc.lock"))
            .ok_or_else(|| {
                Diagnostic::new(
                    Code::E108,
                    "cannot lock Rust bridge rustdoc target".to_string(),
                )
            })?;
    let doc_dir = target_dir.join(&toolchain.host).join("doc");
    let declared_media = declared_media_rustdoc_targets(&inputs.requests);
    let jobs = inputs.effective_jobs();
    let read_doc = |cargo_name: &str| -> Option<String> {
        let candidates = [
            format!("{cargo_name}.json"),
            format!("{}.json", cargo_name.replace('-', "_")),
        ];
        candidates
            .iter()
            .find_map(|name| std::fs::read_to_string(doc_dir.join(name)).ok())
    };
    let cache_dir = rustdoc_cache_dir();
    let lock_prep_started = std::time::Instant::now();
    let lock_bytes: Option<Vec<u8>> = std::fs::read(files.dir.join("Cargo.lock")).ok();
    let lock_packages: Vec<LockPackage> = lock_bytes
        .as_deref()
        .map(|bytes| parse_lock_packages(&String::from_utf8_lossy(bytes)))
        .unwrap_or_default();
    let direct_path_names: BTreeSet<String> = inputs
        .requests
        .iter()
        .filter(|request| matches!(request.source, crate::project::RustSource::Path { .. }))
        .map(|request| normalized_crate_name(&request.cargo_name))
        .collect();
    let bridge_name = normalized_crate_name(&bridge::bridge_package_name(&package_key));
    let has_transitive_path = lock_packages.iter().any(|pkg| {
        pkg.source.is_none()
            && pkg.checksum.is_none()
            && normalized_crate_name(&pkg.name) != bridge_name
            && !direct_path_names.contains(&normalized_crate_name(&pkg.name))
    });
    let path_manifest_digest: Option<String> = if has_transitive_path {
        None
    } else {
        let mut material = String::new();
        let mut readable = true;
        let mut path_requests: Vec<&RustGraphRequest> = inputs
            .requests
            .iter()
            .filter(|request| matches!(request.source, crate::project::RustSource::Path { .. }))
            .collect();
        path_requests.sort_by(|a, b| a.cargo_name.cmp(&b.cargo_name));
        for request in path_requests {
            let crate::project::RustSource::Path { path } = &request.source else {
                continue;
            };
            match std::fs::read(request.root.join(path).join("Cargo.toml")) {
                Ok(bytes) => {
                    material.push_str(&format!("{}:{}:", path.display(), bytes.len()));
                    material.push_str(&crate::checksum::Sha256::hexdigest(&bytes));
                    material.push('\n');
                }
                Err(_) => {
                    readable = false;
                    break;
                }
            }
        }
        readable.then(|| crate::checksum::Sha256::hexdigest(material.as_bytes()))
    };
    timing_point("rustdoc lock+fingerprint-prep", lock_prep_started);
    let rustdoc_material = rustdoc_cache_material(inputs);
    let rustdoc_fingerprint = |package: &str| -> Option<String> {
        let lock_bytes = lock_bytes.as_ref()?;
        let digest = path_manifest_digest.as_ref()?;
        if !rustdoc_cacheable(&lock_packages, package) {
            return None;
        }
        Some(rustdoc_cache_fingerprint(
            &rustdoc_material,
            &toolchain.rustc,
            &toolchain.host,
            package,
            lock_bytes,
            digest,
        ))
    };
    let canonical_package = |package: &str| -> String {
        let wanted = normalized_crate_name(package);
        lock_packages
            .iter()
            .find(|pkg| normalized_crate_name(&pkg.name) == wanted)
            .map(|pkg| pkg.name.clone())
            .unwrap_or_else(|| package.to_string())
    };
    let run_rustdoc_packages =
        |packages: &[String], isolated_dir: &Path| -> Result<std::process::Output, Diagnostic> {
            let mut cmd = Command::new(&toolchain.cargo_path);
            cmd.arg("rustdoc")
                .arg("--manifest-path")
                .arg(&files.manifest_path)
                .arg("--target")
                .arg(&toolchain.host);
            for package in packages {
                cmd.arg("-p").arg(canonical_package(package));
            }
            if jobs > 1 && std::env::var_os("CARGO_BUILD_JOBS").is_none() {
                cmd.arg("--jobs").arg(jobs.to_string());
            }
            cmd.arg("--")
                .arg("-Z")
                .arg("unstable-options")
                .arg("--output-format")
                .arg("json")
                .env("RUSTC_BOOTSTRAP", "1")
                .env("CARGO_TARGET_DIR", isolated_dir)
                .env("CARGO_INCREMENTAL", "0");
            cmd.output()
                .map_err(|e| Diagnostic::new(Code::E108, format!("cannot run cargo rustdoc: {e}")))
        };
    let run_rustdoc =
        |package: &str, isolated_dir: &Path| -> Result<std::process::Output, Diagnostic> {
            run_rustdoc_packages(&[package.to_string()], isolated_dir)
        };
    let run_rustdoc_many = |packages: &[String],
                            label: &str|
     -> Result<Vec<(String, std::process::Output)>, Diagnostic> {
        let started = std::time::Instant::now();
        let mut unique: Vec<String> = Vec::new();
        let mut seen: BTreeSet<String> = BTreeSet::new();
        for package in packages {
            if seen.insert(normalized_crate_name(package)) {
                unique.push(package.clone());
            }
        }
        if unique.len() > 1 {
            if let Ok(output) = run_rustdoc_packages(&unique, &target_dir) {
                if output.status.success() {
                    timing_point(&format!("rustdoc {label} ({})", unique.len()), started);
                    let status = output.status;
                    return Ok(unique
                        .into_iter()
                        .map(|package| {
                            (
                                package,
                                std::process::Output {
                                    status,
                                    stdout: Vec::new(),
                                    stderr: Vec::new(),
                                },
                            )
                        })
                        .collect());
                }
            }
        }
        let mut out = Vec::new();
        for package in &unique {
            out.push((package.clone(), run_rustdoc(package, &target_dir)?));
        }
        timing_point(&format!("rustdoc {label} ({})", unique.len()), started);
        Ok(out)
    };
    let mut generated_declared: BTreeSet<String> = BTreeSet::new();
    let mut batch_packages: Vec<String> = Vec::new();
    for request in &inputs.requests {
        batch_packages.push(request.cargo_name.clone());
    }
    for target in &declared_media {
        let package = target.cargo_name.to_string();
        if !batch_packages.contains(&package) {
            batch_packages.push(package);
        }
    }
    if !batch_packages.is_empty() {
        let install_started = std::time::Instant::now();
        let mut spawn_packages: Vec<String> = Vec::new();
        for package in &batch_packages {
            let hit = rustdoc_fingerprint(package)
                .is_some_and(|fp| install_rustdoc_cache_hit(&cache_dir, &fp, &doc_dir, package));
            if !hit {
                spawn_packages.push(package.clone());
            }
        }
        timing_point(
            &format!("rustdoc cache-install declared ({})", batch_packages.len()),
            install_started,
        );
        if !spawn_packages.is_empty() {
            let outputs = run_rustdoc_many(&spawn_packages, "declared+media")?;
            for (package, output) in &outputs {
                if !output.status.success() && read_doc(package).is_none() {
                    return Err(Diagnostic::new(
                        Code::E108,
                        format!(
                            "cargo rustdoc failed for `{package}`: {}",
                            String::from_utf8_lossy(&output.stderr).trim()
                        ),
                    ));
                }
            }
            let store_started = std::time::Instant::now();
            for package in &spawn_packages {
                if let Some(fp) = rustdoc_fingerprint(package)
                    && let Some(text) = read_doc(package)
                {
                    rustdoc_cache_store(&cache_dir, &fp, &text);
                }
            }
            timing_point(
                &format!("rustdoc cache-store declared ({})", spawn_packages.len()),
                store_started,
            );
        }
        for package in &batch_packages {
            if read_doc(package).is_some() {
                generated_declared.insert(normalized_crate_name(package));
            }
        }
    }
    let missing_media = missing_media_rustdoc_json(&doc_dir, &declared_media);
    if let Some(target) = missing_media.first() {
        return Err(media_rustdoc_missing_diagnostic(
            std::slice::from_ref(target),
            &doc_dir,
            &files.manifest_path,
            &toolchain.host,
        ));
    }
    let referenced_started = std::time::Instant::now();
    let mut external_names: Vec<String> = Vec::new();
    let mut referenced_by_request: BTreeMap<String, BTreeMap<String, BTreeMap<String, String>>> =
        BTreeMap::new();
    for request in &inputs.requests {
        let Some(text) = read_doc(&request.cargo_name) else {
            continue;
        };
        let referenced = docs::referenced_external_values(&text);
        referenced_by_request.insert(request.name.clone(), referenced.clone());
        for crate_name in docs::referenced_external_crates(&text) {
            if !external_names.contains(&crate_name) {
                external_names.push(crate_name);
            }
        }
        for (crate_name, wanted) in referenced {
            if wanted.is_empty() || matches!(crate_name.as_str(), "std" | "core" | "alloc") {
                continue;
            }
            if !external_names.contains(&crate_name) {
                external_names.push(crate_name);
            }
        }
    }
    timing_point(
        &format!("rustdoc referenced-scan requests={}", inputs.requests.len()),
        referenced_started,
    );
    if !external_names.is_empty() {
        let install_started = std::time::Instant::now();
        let mut spawn_external: Vec<String> = Vec::new();
        for package in &external_names {
            if generated_declared.contains(&normalized_crate_name(package))
                && read_doc(package).is_some()
            {
                continue;
            }
            let hit = rustdoc_fingerprint(package)
                .is_some_and(|fp| install_rustdoc_cache_hit(&cache_dir, &fp, &doc_dir, package));
            if !hit {
                spawn_external.push(package.clone());
            }
        }
        timing_point(
            &format!("rustdoc cache-install external ({})", external_names.len()),
            install_started,
        );
        if !spawn_external.is_empty() {
            let _ = run_rustdoc_many(&spawn_external, "external")?;
        }
    }
    let external_read_started = std::time::Instant::now();
    let mut external_texts: BTreeMap<String, Option<String>> = BTreeMap::new();
    for crate_name in &external_names {
        let text = read_doc(crate_name).or_else(|| {
            generate_external_rustdoc(
                &toolchain.cargo_path,
                &files.manifest_path,
                &target_dir,
                &toolchain.host,
                crate_name,
            )
        });
        if let (Some(fp), Some(text)) = (rustdoc_fingerprint(crate_name), &text) {
            rustdoc_cache_store(&cache_dir, &fp, text);
        }
        external_texts.insert(crate_name.clone(), text);
    }
    timing_point(
        &format!(
            "rustdoc external-read+store crates={}",
            external_names.len()
        ),
        external_read_started,
    );
    let external_parse_started = std::time::Instant::now();
    let external_entries: Vec<(&String, &Option<String>)> = external_texts.iter().collect();
    let external_workers = bridge_worker_count(jobs, external_entries.len().max(1));
    let external_parsed: BTreeMap<String, std::sync::Arc<Vec<RustItem>>> = if external_workers > 1 {
        let pool = rayon::ThreadPoolBuilder::new()
            .num_threads(external_workers)
            .build();
        match pool {
            Ok(pool) => {
                use rayon::prelude::*;
                pool.install(|| {
                    external_entries
                        .par_iter()
                        .filter_map(|(crate_name, text)| {
                            let text = text.as_ref()?;
                            let items = docs::parse_rustdoc_json(text).ok()?;
                            Some((crate_name.to_string(), std::sync::Arc::new(items)))
                        })
                        .collect()
                })
            }
            Err(_) => {
                let mut parsed: BTreeMap<String, std::sync::Arc<Vec<RustItem>>> = BTreeMap::new();
                for (crate_name, text) in &external_entries {
                    if let Some(text) = text {
                        if let Ok(items) = docs::parse_rustdoc_json(text) {
                            parsed.insert(crate_name.to_string(), std::sync::Arc::new(items));
                        }
                    }
                }
                parsed
            }
        }
    } else {
        let mut parsed: BTreeMap<String, std::sync::Arc<Vec<RustItem>>> = BTreeMap::new();
        for (crate_name, text) in &external_entries {
            if let Some(text) = text {
                if let Ok(items) = docs::parse_rustdoc_json(text) {
                    parsed.insert(crate_name.to_string(), std::sync::Arc::new(items));
                }
            }
        }
        parsed
    };
    timing_point(
        &format!("rustdoc external-parse crates={}", external_entries.len()),
        external_parse_started,
    );
    let external_shared_started = std::time::Instant::now();
    let mut external_values: BTreeMap<String, std::sync::Arc<serde_json::Value>> = BTreeMap::new();
    let mut external_alias_maps: BTreeMap<String, std::sync::Arc<docs::AliasMap>> = BTreeMap::new();
    let mut external_paths: BTreeMap<String, std::sync::Arc<BTreeMap<String, Vec<String>>>> =
        BTreeMap::new();
    for (crate_name, text) in &external_texts {
        let Some(text) = text else { continue };
        let Ok(value) = docs::rustdoc_value_cached(text) else {
            continue;
        };
        external_alias_maps.insert(
            crate_name.clone(),
            std::sync::Arc::new(docs::alias_map_from_value(&value)),
        );
        let mut def: BTreeMap<String, Vec<String>> = BTreeMap::new();
        if let Some(paths) = value.get("paths").and_then(serde_json::Value::as_object) {
            for (id, entry) in paths {
                let segments: Vec<String> = entry
                    .get("path")
                    .and_then(serde_json::Value::as_array)
                    .into_iter()
                    .flatten()
                    .filter_map(serde_json::Value::as_str)
                    .map(str::to_string)
                    .collect();
                if !segments.is_empty() {
                    def.insert(id.clone(), segments);
                }
            }
        }
        external_paths.insert(crate_name.clone(), std::sync::Arc::new(def));
        external_values.insert(crate_name.clone(), value);
    }
    drop(external_texts);
    timing_point(
        &format!("rustdoc external-shared crates={}", external_values.len()),
        external_shared_started,
    );
    let request_read_started = std::time::Instant::now();
    let bitflags_by_module = inputs.bitflags_by_module();
    let external_values_by_module = inputs.external_values_by_module();
    let monomorphs_by_module = inputs.monomorphs_by_module();
    let request_texts: Vec<Option<String>> = inputs
        .requests
        .iter()
        .map(|request| read_doc(&request.cargo_name))
        .collect();
    timing_point(
        &format!("rustdoc request-reads ({})", inputs.requests.len()),
        request_read_started,
    );
    let direct_crates: BTreeSet<String> = inputs
        .requests
        .iter()
        .map(|request| request.cargo_name.replace('-', "_"))
        .collect();
    let evidence_started = std::time::Instant::now();
    let mut evidence_values: BTreeMap<String, std::sync::Arc<serde_json::Value>> = BTreeMap::new();
    {
        let mut normal_values: BTreeMap<String, std::sync::Arc<serde_json::Value>> =
            external_values.clone();
        for (request, text) in inputs.requests.iter().zip(request_texts.iter()) {
            let Some(text) = text else { continue };
            if let Ok(value) = docs::rustdoc_value_cached(text) {
                normal_values.insert(request.cargo_name.replace('-', "_"), value);
            }
        }
        let hidden_dir = rustdoc_hidden_cache_dir();
        let hidden_target_dir = target_dir.join("_route_evidence");
        let hidden_fp = |package: &str| -> Option<String> {
            let lock_bytes = lock_bytes.as_ref()?;
            let digest = path_manifest_digest.as_ref()?;
            if !rustdoc_cacheable(&lock_packages, package) {
                return None;
            }
            Some(rustdoc_hidden_cache_fingerprint(
                &rustdoc_material,
                &toolchain.rustc,
                &toolchain.host,
                package,
                lock_bytes,
                digest,
            ))
        };
        let mut failed: BTreeSet<String> = BTreeSet::new();
        for iteration in 0..8 {
            let mixed: Vec<(String, std::sync::Arc<serde_json::Value>)> = normal_values
                .iter()
                .map(|(name, value)| {
                    (
                        name.clone(),
                        evidence_values
                            .get(name)
                            .cloned()
                            .unwrap_or_else(|| value.clone()),
                    )
                })
                .collect();
            let mixed_refs: Vec<(&str, &serde_json::Value)> = mixed
                .iter()
                .map(|(name, value)| (name.as_str(), value.as_ref()))
                .collect();
            let pruned = docs::pruned_glob_target_crates(&mixed_refs, iteration > 0);
            let wanted: Vec<String> = pruned
                .into_iter()
                .filter(|name| !matches!(name.as_str(), "std" | "core" | "alloc" | "proc_macro"))
                .filter(|name| {
                    normal_values.contains_key(name)
                        && !evidence_values.contains_key(name)
                        && !failed.contains(name)
                })
                .collect();
            if wanted.is_empty() {
                break;
            }
            let wanted_started = std::time::Instant::now();
            let mut hidden_texts: BTreeMap<String, String> = BTreeMap::new();
            let mut hidden_misses: Vec<(String, String)> = Vec::new();
            for crate_name in &wanted {
                match hidden_fp(crate_name).and_then(|fp| rustdoc_cache_load(&hidden_dir, &fp)) {
                    Some(text) => {
                        hidden_texts.insert(crate_name.clone(), text);
                    }
                    None => hidden_misses.push((crate_name.clone(), canonical_package(crate_name))),
                }
            }
            hidden_texts.extend(generate_hidden_rustdocs(
                &toolchain.cargo_path,
                &files.manifest_path,
                &hidden_target_dir,
                &toolchain.host,
                &hidden_misses,
                jobs,
            ));
            for crate_name in &wanted {
                match hidden_texts.get(crate_name) {
                    Some(text) => {
                        if let Some(fp) = hidden_fp(crate_name) {
                            rustdoc_cache_store(&hidden_dir, &fp, text);
                        }
                        match docs::rustdoc_value_cached(text) {
                            Ok(value) => {
                                evidence_values.insert(crate_name.clone(), value);
                            }
                            Err(_) => {
                                failed.insert(crate_name.clone());
                            }
                        }
                    }
                    None => {
                        failed.insert(crate_name.clone());
                    }
                }
            }
            timing_point(
                &format!(
                    "rustdoc route-evidence hidden iter={iteration} crates={}",
                    wanted.len()
                ),
                wanted_started,
            );
        }
    }
    timing_point(
        &format!(
            "rustdoc route-evidence total crates={}",
            evidence_values.len()
        ),
        evidence_started,
    );
    let evidence_values = &evidence_values;
    let doc_workers = bridge_worker_count(jobs, inputs.requests.len().max(1));
    let parse_started = std::time::Instant::now();
    let results: Vec<
        Result<
            (
                String,
                Vec<RustItem>,
                Vec<TraitDef>,
                BTreeMap<String, Vec<String>>,
                Vec<docs::DroppedItem>,
            ),
            Diagnostic,
        >,
    > = if doc_workers > 1 && inputs.requests.len() > 1 {
        let pool = rayon::ThreadPoolBuilder::new()
            .num_threads(doc_workers)
            .build();
        match pool {
            Ok(pool) => {
                use rayon::prelude::*;
                let external_values = &external_values;
                let external_alias_maps = &external_alias_maps;
                let external_paths = &external_paths;
                let external_parsed = &external_parsed;
                let bitflags_by_module = &bitflags_by_module;
                let external_values_by_module = &external_values_by_module;
                let monomorphs_by_module = &monomorphs_by_module;
                let referenced_by_request = &referenced_by_request;
                let direct_crates = &direct_crates;
                pool.install(|| {
                    inputs
                        .requests
                        .par_iter()
                        .zip(request_texts.par_iter())
                        .map(|(request, text)| match text {
                            Some(text) => {
                                let empty_referenced: BTreeMap<String, BTreeMap<String, String>> =
                                    BTreeMap::new();
                                let referenced = referenced_by_request
                                    .get(&request.name)
                                    .unwrap_or(&empty_referenced);
                                rustdoc_request_result(
                                    request,
                                    text,
                                    external_values,
                                    external_alias_maps,
                                    external_paths,
                                    &external_parsed,
                                    bitflags_by_module,
                                    external_values_by_module,
                                    monomorphs_by_module,
                                    referenced,
                                    &direct_crates,
                                    evidence_values,
                                )
                            }
                            None => Err(Diagnostic::new(
                                Code::E108,
                                format!(
                                    "cannot read rustdoc JSON for `{}` in {}",
                                    request.cargo_name,
                                    doc_dir.display()
                                ),
                            )),
                        })
                        .collect()
                })
            }
            Err(_) => Vec::new(),
        }
    } else {
        Vec::new()
    };
    let results = if results.len() == inputs.requests.len() {
        results
    } else {
        inputs
            .requests
            .iter()
            .zip(request_texts.iter())
            .map(|(request, text)| match text {
                Some(text) => {
                    let empty_referenced: BTreeMap<String, BTreeMap<String, String>> =
                        BTreeMap::new();
                    let referenced = referenced_by_request
                        .get(&request.name)
                        .unwrap_or(&empty_referenced);
                    rustdoc_request_result(
                        request,
                        text,
                        &external_values,
                        &external_alias_maps,
                        &external_paths,
                        &external_parsed,
                        &bitflags_by_module,
                        &external_values_by_module,
                        &monomorphs_by_module,
                        referenced,
                        &direct_crates,
                        evidence_values,
                    )
                }
                None => Err(Diagnostic::new(
                    Code::E108,
                    format!(
                        "cannot read rustdoc JSON for `{}` in {}",
                        request.cargo_name,
                        doc_dir.display()
                    ),
                )),
            })
            .collect()
    };
    drop(request_texts);
    drop(external_values);
    drop(external_alias_maps);
    drop(external_paths);
    timing_point(
        &format!(
            "rustdoc parse+merge requests={} workers={doc_workers}",
            inputs.requests.len()
        ),
        parse_started,
    );
    let traits_started = std::time::Instant::now();
    let mut declared_traits: BTreeMap<String, Vec<TraitDef>> = BTreeMap::new();
    let mut dropped_by_module: BTreeMap<String, Vec<docs::DroppedItem>> = BTreeMap::new();
    for result in results {
        let (name, items, module_traits, defaults, dropped) = result?;
        let declared_crate = inputs
            .requests
            .iter()
            .find(|request| request.name == name)
            .map(|request| request.cargo_name.replace('-', "_"))
            .unwrap_or_else(|| name.clone());
        declared_traits.insert(declared_crate, module_traits.clone());
        all.insert(name.clone(), items);
        all_traits.insert(name.clone(), module_traits);
        all_defaults.insert(name.clone(), defaults);
        if !dropped.is_empty() {
            dropped_by_module.insert(name, dropped);
        }
    }
    for (module, module_traits) in &mut all_traits {
        let declared_crate = inputs
            .requests
            .iter()
            .find(|request| request.name == *module)
            .map(|request| request.cargo_name.replace('-', "_"))
            .unwrap_or_else(|| module.clone());
        for (crate_name, defs) in &declared_traits {
            if crate_name == &declared_crate {
                continue;
            }
            for def in defs {
                if module_traits.iter().any(|local| local.name == def.name) {
                    continue;
                }
                let mut borrowed = def.clone();
                borrowed.crate_name = Some(crate_name.clone());
                module_traits.push(borrowed);
            }
        }
    }
    timing_point("rustdoc traits-merge", traits_started);
    Ok((all, all_traits, all_defaults, dropped_by_module))
}

fn generate_external_rustdoc(
    cargo: &Path,
    manifest: &Path,
    target_dir: &Path,
    host: &str,
    crate_name: &str,
) -> Option<String> {
    let doc_dir = target_dir.join(host).join("doc");
    let mut packages = Vec::new();
    let hyphenated = crate_name.replace('_', "-");
    if hyphenated != crate_name {
        packages.push(hyphenated);
    }
    for package in &packages {
        let Ok(output) = Command::new(cargo)
            .arg("rustdoc")
            .arg("-p")
            .arg(package)
            .arg("--manifest-path")
            .arg(manifest)
            .arg("--target")
            .arg(host)
            .arg("--")
            .arg("-Z")
            .arg("unstable-options")
            .arg("--output-format")
            .arg("json")
            .env("RUSTC_BOOTSTRAP", "1")
            .env("CARGO_TARGET_DIR", target_dir)
            .env("CARGO_INCREMENTAL", "0")
            .output()
        else {
            continue;
        };
        if !output.status.success() {
            continue;
        }
        if let Ok(text) = std::fs::read_to_string(doc_dir.join(format!("{crate_name}.json"))) {
            return Some(text);
        }
    }
    None
}

fn collect_named_type_names(ty: &docs::RnxTy, out: &mut Vec<String>) {
    match ty {
        docs::RnxTy::Named { path, args } => {
            if let Some(name) = path.last() {
                out.push(name.clone());
            }
            for arg in args {
                collect_named_type_names(arg, out);
            }
        }
        docs::RnxTy::Ref { inner, .. }
        | docs::RnxTy::Ptr { inner, .. }
        | docs::RnxTy::Option(inner)
        | docs::RnxTy::Vec(inner)
        | docs::RnxTy::Slice(inner)
        | docs::RnxTy::Future(inner)
        | docs::RnxTy::Iterator(inner)
        | docs::RnxTy::Array(inner, _) => collect_named_type_names(inner, out),
        docs::RnxTy::Result(ok, err) => {
            collect_named_type_names(ok, out);
            collect_named_type_names(err, out);
        }
        docs::RnxTy::Tuple(items) => {
            for item in items {
                collect_named_type_names(item, out);
            }
        }
        _ => {}
    }
}

fn external_field_supported(ty: &RnxTy) -> bool {
    match ty {
        RnxTy::Named { path, args } => {
            if path.last().map(String::as_str) == Some("Cow") {
                return args.iter().all(external_field_supported);
            }
            args.iter().all(external_field_supported)
        }
        RnxTy::Array(inner, _) => external_field_supported(inner),
        RnxTy::Option(inner)
        | RnxTy::Vec(inner)
        | RnxTy::Slice(inner)
        | RnxTy::Ref { inner, .. }
        | RnxTy::Ptr { inner, .. }
        | RnxTy::Iterator(inner)
        | RnxTy::Future(inner) => external_field_supported(inner),
        RnxTy::Result(ok, err) => external_field_supported(ok) && external_field_supported(err),
        RnxTy::Tuple(items) => items.iter().all(external_field_supported),
        RnxTy::Callback { inputs, output, .. } => {
            inputs.iter().all(external_field_supported)
                && output
                    .as_ref()
                    .is_none_or(|ty| external_field_supported(ty))
        }
        RnxTy::ImplTrait { traits, target, .. } => {
            traits
                .iter()
                .flat_map(|b| b.args.iter())
                .any(|arg| external_field_supported(arg))
                || external_field_supported(target)
        }
        _ => true,
    }
}

fn substitute_type_params(ty: &mut RnxTy, params: &[String], args: &[RnxTy]) {
    if let RnxTy::Named { path, args: _ } = ty {
        if path.len() == 1 {
            if let Some(index) = params.iter().position(|param| param == &path[0]) {
                if let Some(replacement) = args.get(index) {
                    *ty = replacement.clone();
                    return;
                }
            }
        }
    }
    match ty {
        RnxTy::Named { args: inner, .. } => {
            for arg in inner.iter_mut() {
                substitute_type_params(arg, params, args);
            }
        }
        RnxTy::Slice(inner)
        | RnxTy::Vec(inner)
        | RnxTy::Option(inner)
        | RnxTy::Future(inner)
        | RnxTy::Iterator(inner)
        | RnxTy::Ref { inner, .. }
        | RnxTy::Ptr { inner, .. } => substitute_type_params(inner, params, args),
        RnxTy::Array(inner, _) => substitute_type_params(inner, params, args),
        RnxTy::Result(ok, err) => {
            substitute_type_params(ok, params, args);
            substitute_type_params(err, params, args);
        }
        RnxTy::Tuple(items) => {
            for item in items.iter_mut() {
                substitute_type_params(item, params, args);
            }
        }
        RnxTy::Callback { inputs, output, .. } => {
            for input in inputs.iter_mut() {
                substitute_type_params(input, params, args);
            }
            if let Some(output) = output.as_mut() {
                substitute_type_params(output, params, args);
            }
        }
        RnxTy::Assoc {
            self_ty,
            trait_args,
            args: assoc_args,
            ..
        } => {
            substitute_type_params(self_ty, params, args);
            for arg in trait_args.iter_mut() {
                substitute_type_params(arg, params, args);
            }
            for arg in assoc_args.iter_mut() {
                substitute_type_params(arg, params, args);
            }
        }
        RnxTy::ImplTrait { traits, target, .. } => {
            for bound in traits.iter_mut() {
                for arg in bound.args.iter_mut() {
                    substitute_type_params(arg, params, args);
                }
            }
            substitute_type_params(target, params, args);
        }
        _ => {}
    }
}

fn parse_alias_target(text: &str) -> Option<(String, Vec<RnxTy>)> {
    let (head, args_text) = match text.split_once('<') {
        Some((head, rest)) => (head, Some(rest.trim_end_matches('>').to_string())),
        None => (text, None),
    };
    let target_name = head.trim().rsplit("::").next()?.trim().to_string();
    if target_name.is_empty() {
        return None;
    }
    let mut args = Vec::new();
    if let Some(inner) = args_text {
        let mut depth = 0usize;
        let mut parts: Vec<String> = Vec::new();
        let mut current = String::new();
        for ch in inner.chars() {
            match ch {
                '<' => {
                    depth += 1;
                    current.push(ch);
                }
                '>' => {
                    depth = depth.saturating_sub(1);
                    current.push(ch);
                }
                ',' if depth == 0 => {
                    parts.push(std::mem::take(&mut current));
                }
                _ => current.push(ch),
            }
        }
        if !current.trim().is_empty() {
            parts.push(current);
        }
        for part in parts {
            let part = part.trim();
            if part.is_empty() {
                return None;
            }
            let path: Vec<String> = part
                .split("::")
                .map(|segment| segment.trim().to_string())
                .collect();
            if path.iter().any(|segment| segment.is_empty()) {
                return None;
            }
            args.push(RnxTy::Named {
                path,
                args: Vec::new(),
            });
        }
    }
    Some((target_name, args))
}

fn alias_targets_type(local: &RustItem, name: &str) -> bool {
    local.kind == RustItemKind::TypeAlias
        && local.name == name
        && local.alias_target.as_deref().is_some_and(|target| {
            target
                .split('<')
                .next()
                .unwrap_or(target)
                .trim()
                .rsplit("::")
                .next()
                == Some(name)
        })
}

fn abi_items_for_module(module: &str, items: &[RustItem]) -> Vec<RustItem> {
    let mut out: Vec<RustItem> = items.to_vec();
    if module == "parley" {
        out.retain(|item| item.name != "StyleProperty" || item.shape.is_none());
        out.extend(docs::style_value_items());
        out.extend(docs::grapheme_value_items());
    }
    out.push(docs::range_value_item());
    out
}

fn reconcile_module_items(
    module: &str,
    items: &[RustItem],
    fn_names: &[String],
    unsupported: &mut Vec<abi::UnsupportedItem>,
    legacy_unsupported: &[wrapper::UnsupportedItem],
) {
    for item in items {
        if !item.reachable {
            continue;
        }
        if !matches!(item.kind, RustItemKind::Function | RustItemKind::Method) {
            continue;
        }
        if unsupported.iter().any(|entry| entry.name == item.name)
            || legacy_unsupported
                .iter()
                .any(|entry| entry.name == item.name)
        {
            continue;
        }
        let expected = docs::rnx_function_name(&item.name);
        let found = fn_names.iter().any(|name| {
            name == &expected
                || name.starts_with(&expected)
                || (item.name == "new" && name == "create")
        });
        if found {
            continue;
        }
        let mut module_path = vec![module.to_string()];
        module_path.extend(item.path.iter().cloned());
        unsupported.push(abi::UnsupportedItem {
            module_path,
            name: item.name.clone(),
            reason: "reachable item produced no generated fn (owner class missing, no monomorph binding, or signature does not lower)".to_string(),
        });
    }
}

fn style_exclusions_for_module(module: &str) -> Vec<abi::UnsupportedItem> {
    if module != "parley" {
        return Vec::new();
    }
    docs::style_value_exclusions()
        .into_iter()
        .map(|(name, reason)| abi::UnsupportedItem {
            module_path: Vec::new(),
            name,
            reason: format!("enum variant does not lower: {reason}"),
        })
        .collect()
}

pub fn stable_wrappers_dir(root: &Path) -> PathBuf {
    bridge::bridge_dir(root, "wrappers")
}

fn valid_build_digest(digest: &str) -> bool {
    // A marker is cache data another process can rewrite. Without this check an
    // absolute path or a parent component escapes the global build store.
    !digest.is_empty()
        && digest != "."
        && digest != ".."
        && !digest.contains('/')
        && !digest.contains('\\')
        && !Path::new(digest).is_absolute()
}

pub fn wrapper_path(root: &Path, module: &str) -> Option<PathBuf> {
    wrapper_path_in(root, &crate::rustdep::build_layout::builds_root(), module)
}

struct WrapperLayoutFingerprint {
    dir: PathBuf,
    dir_modified: Option<SystemTime>,
    marker_modified: Option<SystemTime>,
    marker_len: Option<u64>,
}

struct WrapperLayoutCache {
    base_modified: Option<SystemTime>,
    fingerprints: Vec<WrapperLayoutFingerprint>,
    digests: Vec<String>,
}

fn wrapper_layout_fingerprint(dir: &Path) -> WrapperLayoutFingerprint {
    let marker_meta = std::fs::metadata(dir.join("wrapper-layout")).ok();
    WrapperLayoutFingerprint {
        dir: dir.to_path_buf(),
        dir_modified: std::fs::metadata(dir).and_then(|meta| meta.modified()).ok(),
        marker_modified: marker_meta.as_ref().and_then(|meta| meta.modified().ok()),
        marker_len: marker_meta.as_ref().map(|meta| meta.len()),
    }
}

// Markers are rewritten in place by layout generation, so the fingerprint
// covers each marker's mtime/size, not just the cache-root directory.
fn wrapper_layout_cache_current(cache: &WrapperLayoutCache, base: &Path) -> bool {
    let base_modified = std::fs::metadata(base)
        .and_then(|meta| meta.modified())
        .ok();
    if base_modified != cache.base_modified {
        return false;
    }
    cache.fingerprints.iter().all(|saved| {
        let now = wrapper_layout_fingerprint(&saved.dir);
        now.dir_modified == saved.dir_modified
            && now.marker_modified == saved.marker_modified
            && now.marker_len == saved.marker_len
    })
}

fn cached_wrapper_digests(root: &Path, builds: &Path) -> Vec<String> {
    static CACHE: std::sync::OnceLock<
        std::sync::Mutex<BTreeMap<(PathBuf, PathBuf), WrapperLayoutCache>>,
    > = std::sync::OnceLock::new();
    let cache_map = CACHE.get_or_init(|| std::sync::Mutex::new(BTreeMap::new()));
    let base = root.join(bridge::CACHE_ROOT);
    let key = (root.to_path_buf(), builds.to_path_buf());
    let mut guard = cache_map
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    if let Some(cached) = guard.get(&key)
        && wrapper_layout_cache_current(cached, &base)
    {
        return cached.digests.clone();
    }
    let mut dirs: Vec<PathBuf> = std::fs::read_dir(&base)
        .ok()
        .into_iter()
        .flatten()
        .filter_map(|entry| entry.ok())
        .map(|entry| entry.path())
        .collect();
    dirs.sort();
    let fingerprints: Vec<WrapperLayoutFingerprint> = dirs
        .iter()
        .map(|dir| wrapper_layout_fingerprint(dir))
        .collect();
    let mut layouts: Vec<(SystemTime, PathBuf)> = fingerprints
        .iter()
        .filter(|saved| saved.dir.join("wrapper-layout").is_file())
        .map(|saved| {
            (
                saved.marker_modified.unwrap_or(SystemTime::UNIX_EPOCH),
                saved.dir.join("wrapper-layout"),
            )
        })
        .collect();
    layouts.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| b.1.cmp(&a.1)));
    let mut digests = Vec::new();
    for (_, layout) in layouts {
        let Ok(text) = std::fs::read_to_string(layout) else {
            continue;
        };
        let digest = text.trim();
        if valid_build_digest(digest) {
            digests.push(digest.to_string());
        }
    }
    let base_modified = std::fs::metadata(&base)
        .and_then(|meta| meta.modified())
        .ok();
    guard.insert(
        key,
        WrapperLayoutCache {
            base_modified,
            fingerprints,
            digests: digests.clone(),
        },
    );
    digests
}

/// Generated wrappers are merged into one `bridge.rnx` per build digest. The
/// per-module files are thin shims into that merged file and are the only
/// resolvable form: raw `bridge-wrappers/<digest>/<module>.rnx` fragments call
/// names declared in sibling modules without importing them, so loading one as
/// a module fails with `E108` on an unrelated symbol.
fn wrapper_path_in(root: &Path, builds: &Path, module: &str) -> Option<PathBuf> {
    let file = format!("{module}.rnx");
    for digest in cached_wrapper_digests(root, builds) {
        let shim = builds.join(&digest).join(&file);
        if shim.is_file()
            && crate::rustdep::build_layout::build_generation_current(&builds.join(&digest))
        {
            return Some(shim);
        }
    }
    None
}

pub fn generate_wrappers(
    root: &Path,
    key: &str,
    items: &BTreeMap<String, Vec<RustItem>>,
    traits: &BTreeMap<String, Vec<TraitDef>>,
    monomorphs: &BTreeMap<String, Vec<Vec<String>>>,
) -> Result<BTreeMap<String, PathBuf>, Diagnostic> {
    Ok(generate_wrappers_with_digest(root, key, items, traits, monomorphs)?.0)
}

pub fn generate_wrappers_with_digest(
    root: &Path,
    key: &str,
    items: &BTreeMap<String, Vec<RustItem>>,
    traits: &BTreeMap<String, Vec<TraitDef>>,
    monomorphs: &BTreeMap<String, Vec<Vec<String>>>,
) -> Result<(BTreeMap<String, PathBuf>, String), Diagnostic> {
    generate_wrappers_with_digest_promise(
        root,
        key,
        items,
        traits,
        monomorphs,
        false,
        false,
        None,
        &BTreeMap::new(),
        &BTreeMap::new(),
    )
}

fn canonicalize_enum_ty(
    ty: &mut crate::rustdep::docs::RnxTy,
    names: &std::collections::BTreeMap<String, String>,
    preserved: &mut std::collections::BTreeSet<String>,
) {
    use crate::rustdep::docs::RnxTy;
    match ty {
        RnxTy::Named { path, args } => {
            if let Some(last) = path.last()
                && !last.starts_with("Tuple_")
                && let Some(canonical) = names.get(last)
            {
                preserved.insert(canonical.clone());
                *path = vec![canonical.clone()];
            }
            for arg in args {
                canonicalize_enum_ty(arg, names, preserved);
            }
        }
        RnxTy::Slice(inner)
        | RnxTy::Array(inner, _)
        | RnxTy::Vec(inner)
        | RnxTy::Option(inner)
        | RnxTy::Future(inner)
        | RnxTy::Iterator(inner)
        | RnxTy::Ref { inner, .. }
        | RnxTy::Ptr { inner, .. } => canonicalize_enum_ty(inner, names, preserved),
        RnxTy::Result(ok, err) => {
            canonicalize_enum_ty(ok, names, preserved);
            canonicalize_enum_ty(err, names, preserved);
        }
        RnxTy::Tuple(items) => items
            .iter_mut()
            .for_each(|item| canonicalize_enum_ty(item, names, preserved)),
        RnxTy::Callback { inputs, output, .. } => {
            inputs
                .iter_mut()
                .for_each(|item| canonicalize_enum_ty(item, names, preserved));
            if let Some(output) = output {
                canonicalize_enum_ty(output, names, preserved);
            }
        }
        RnxTy::ImplTrait { traits, target, .. } => {
            for bound in traits.iter_mut() {
                for arg in bound.args.iter_mut() {
                    canonicalize_enum_ty(arg, names, preserved);
                }
            }
            canonicalize_enum_ty(target, names, preserved);
        }
        _ => {}
    }
}

fn canonicalize_enum_variants(
    info: &mut crate::rustdep::abi::EnumInfo,
    canonical: &str,
    names: &std::collections::BTreeMap<String, String>,
    preserved: &mut std::collections::BTreeSet<String>,
) {
    for (_, fields) in info.variants.iter_mut() {
        for ty in fields {
            canonicalize_enum_ty(ty, names, preserved);
        }
    }
    info.rnx_name = canonical.to_string();
}

pub fn generate_wrappers_with_digest_promise(
    root: &Path,
    key: &str,
    items: &BTreeMap<String, Vec<RustItem>>,
    traits: &BTreeMap<String, Vec<TraitDef>>,
    monomorphs: &BTreeMap<String, Vec<Vec<String>>>,
    async_promise: bool,
    native_trace: bool,
    main_class: Option<&str>,
    externals: &BTreeMap<String, BTreeMap<String, String>>,
    constructors: &BTreeMap<String, crate::project::OpaqueConstructors>,
) -> Result<(BTreeMap<String, PathBuf>, String), Diagnostic> {
    let (paths, digest, _) = generate_wrappers_with_digest_promise_methods(
        root,
        key,
        items,
        traits,
        monomorphs,
        async_promise,
        native_trace,
        main_class,
        externals,
        constructors,
        &BTreeMap::new(),
        &BTreeSet::new(),
        &BTreeMap::new(),
    )?;
    Ok((paths, digest))
}

pub(crate) struct PreparedWorkspace {
    pub(crate) module_order: Vec<String>,
    pub(crate) resolved_items: BTreeMap<String, Vec<RustItem>>,
    pub(crate) resolved_externals: BTreeMap<String, BTreeMap<String, String>>,
    pub(crate) shared_args: BTreeMap<String, BTreeSet<Vec<crate::rustdep::docs::RnxTy>>>,
    pub(crate) workspace_structs: BTreeMap<String, crate::rustdep::abi::StructInfo>,
    pub(crate) workspace_enums: BTreeMap<String, crate::rustdep::abi::EnumInfo>,
    pub(crate) canonical_structs: BTreeMap<String, crate::rustdep::abi::StructInfo>,
    pub(crate) needed: BTreeSet<String>,
    pub(crate) local_canonical: BTreeMap<String, String>,
    pub(crate) registry: crate::rustdep::registry::WorkspaceRegistry,
    pub(crate) preserved: BTreeSet<String>,
}

#[allow(dead_code)]
pub struct BridgeLowering {
    pub(crate) prepared: PreparedWorkspace,
    pub(crate) snapshot: abi::AbiSnapshot,
    pub(crate) modules: BTreeMap<String, LoweredModuleCore>,
}

pub struct LoweredModuleCore {
    pub(crate) lowered: abi::ModuleLowering,
    pub(crate) legacy: Vec<wrapper::CExport>,
    pub(crate) legacy_missing: Vec<wrapper::UnsupportedItem>,
    pub(crate) unsupported: Vec<abi::UnsupportedItem>,
    pub(crate) async_shim: bool,
}

fn struct_path_crate_and_base(rust_path: &str) -> Option<(String, String)> {
    let stripped = rust_path.strip_prefix("crate::").unwrap_or(rust_path);
    let stripped = stripped
        .strip_prefix(&format!("{}::", crate::rustdep::docs::EXTERNAL_PREFIX))
        .unwrap_or(stripped);
    let base_path = stripped.split('<').next().unwrap_or(stripped);
    let first = base_path.split("::").next()?;
    let last = base_path.rsplit("::").next()?;
    if first.is_empty() || last.is_empty() {
        return None;
    }
    Some((first.to_string(), last.to_string()))
}

fn canonical_name_for_struct_path(rust_path: &str) -> Option<String> {
    let (krate, last) = struct_path_crate_and_base(rust_path)?;
    Some(format!(
        "{}{}",
        crate::rustdep::registry::canonical_tag(&krate),
        crate::rustdep::docs::rnx_type_name(&last)
    ))
}

fn normalized_struct_identity(rust_path: &str) -> String {
    let stripped = rust_path.strip_prefix("crate::").unwrap_or(rust_path);
    let stripped = stripped
        .strip_prefix(&format!("{}::", crate::rustdep::docs::EXTERNAL_PREFIX))
        .unwrap_or(stripped);
    stripped.split('<').next().unwrap_or(stripped).to_string()
}

fn rust_path_segments(rust_path: &str) -> Vec<String> {
    let base = rust_path.split('<').next().unwrap_or(rust_path);
    let base = base.strip_prefix("crate::").unwrap_or(base);
    let base = base
        .strip_prefix(&format!("{}::", crate::rustdep::docs::EXTERNAL_PREFIX))
        .unwrap_or(base);
    base.split("::")
        .filter(|part| !part.is_empty())
        .map(str::to_string)
        .collect()
}

fn collect_struct_field_rust_paths(info: &abi::StructInfo, out: &mut BTreeSet<String>) {
    fn kind_paths(kind: &abi::StructFieldKind, out: &mut BTreeSet<String>) {
        match kind {
            abi::StructFieldKind::Opaque { rust_path }
            | abi::StructFieldKind::BorrowedOpaque { rust_path } => {
                out.insert(rust_path.clone());
            }
            abi::StructFieldKind::Struct { rust_path, fields }
            | abi::StructFieldKind::BorrowedStruct { rust_path, fields } => {
                out.insert(rust_path.clone());
                for field in fields {
                    kind_paths(&field.kind, out);
                }
            }
            abi::StructFieldKind::Optional { inner } => kind_paths(inner, out),
            abi::StructFieldKind::Tuple { fields } => {
                for field in fields {
                    kind_paths(&field.kind, out);
                }
            }
            abi::StructFieldKind::PayloadSlice { elem, .. } => kind_paths(elem, out),
            _ => {}
        }
    }
    for field in &info.fields {
        kind_paths(&field.kind, out);
    }
}

fn prepare_workspace(
    items: &BTreeMap<String, Vec<RustItem>>,
    traits: &BTreeMap<String, Vec<TraitDef>>,
    externals: &BTreeMap<String, BTreeMap<String, String>>,
    module_crates: &BTreeMap<String, String>,
) -> PreparedWorkspace {
    let mut registry =
        crate::rustdep::registry::WorkspaceRegistry::build(items, traits, module_crates, externals);
    abi::set_type_identities(registry.type_identities());
    let mut resolved_items: BTreeMap<String, Vec<RustItem>> = items.clone();
    let mut resolved_externals = externals.clone();
    let module_order = registry.module_order(items);
    let local_names = registry.canonical_by_local();
    let mut preserved: BTreeSet<String> = BTreeSet::new();
    let mut workspace_enums: BTreeMap<String, crate::rustdep::abi::EnumInfo> = BTreeMap::new();
    let mut value_names_by_module: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    for module in &module_order {
        let module_items = resolved_items
            .get(module)
            .expect("module in registry order");
        let name_counts: BTreeMap<String, usize> = module_items
            .iter()
            .filter(|item| item.reachable && matches!(item.shape, Some(TypeShape::Enum { .. })))
            .fold(BTreeMap::new(), |mut out, item| {
                *out.entry(item.name.clone()).or_insert(0) += 1;
                out
            });
        for item in module_items
            .iter()
            .filter(|item| item.reachable && matches!(item.shape, Some(TypeShape::Enum { .. })))
        {
            let crate_name = crate::rustdep::docs::item_external_crate(item)
                .map(|name| name.replace('-', "_"))
                .unwrap_or_else(|| {
                    module_crates
                        .get(module)
                        .cloned()
                        .unwrap_or_else(|| module.clone())
                        .replace('-', "_")
                });
            let prefix = crate::rustdep::registry::canonical_tag(&crate_name);
            for info in abi::collect_enums(module, std::slice::from_ref(item)).into_values() {
                let canonical = format!("{prefix}{}", info.rnx_name);
                let mut canonicalized = info.clone();
                canonicalize_enum_variants(
                    &mut canonicalized,
                    &canonical,
                    &local_names,
                    &mut preserved,
                );
                workspace_enums.entry(canonical).or_insert(canonicalized);
                if name_counts.get(&item.name).copied().unwrap_or(0) == 1 {
                    value_names_by_module
                        .entry(module.clone())
                        .or_default()
                        .insert(item.name.clone());
                }
            }
        }
    }
    for (module, names) in value_names_by_module {
        registry.mark_value_enums(&module, &names);
    }
    let mut substitutions_by_module: BTreeMap<String, BTreeMap<Vec<String>, String>> =
        BTreeMap::new();
    for module in &module_order {
        let module_items = resolved_items
            .get_mut(module)
            .expect("module in registry order");
        for item in module_items
            .iter()
            .filter(|item| crate::rustdep::docs::item_external_crate(item).is_some())
        {
            registry.promote_reexport(module, item);
        }
        let substitutions = registry.collect_borrows(module, module_items);
        crate::rustdep::registry::apply_substitutions(module_items, &substitutions);
        let mut visited_enums: BTreeSet<String> = BTreeSet::new();
        loop {
            let entries = registry.borrowed_entries(module);
            let mut progressed = false;
            for entry in entries
                .iter()
                .filter(|entry| entry.is_enum && entry.is_value && entry.owner_module != *module)
            {
                if !visited_enums.insert(entry.name.clone()) {
                    continue;
                }
                progressed = true;
                let Some(info) = workspace_enums.get(&entry.name) else {
                    continue;
                };
                let mut names = BTreeSet::new();
                for (_, fields) in &info.variants {
                    for ty in fields {
                        crate::rustdep::registry::collect_ty_local_names(ty, &mut names);
                    }
                }
                for name in names {
                    registry.borrow_payload_name(module, &name);
                }
            }
            if !progressed {
                break;
            }
        }
        let dyn_targets: Vec<(String, usize, bool)> = module_items
            .iter()
            .filter_map(|item| {
                let sig = item.typed_signature.as_ref()?;
                let has_self = sig.params.first().is_some_and(|(name, _)| name == "self");
                let mut targets = Vec::new();
                for (index, (param_name, ty)) in sig.params.iter().enumerate() {
                    if item
                        .type_params
                        .iter()
                        .chain(item.fn_type_params.iter())
                        .any(|param| param == param_name)
                    {
                        continue;
                    }
                    let mut trait_names = BTreeSet::new();
                    abi::collect_impl_trait_names(ty, &mut trait_names);
                    if !trait_names.is_empty() {
                        targets.push((item.name.clone(), index, has_self));
                    }
                }
                Some(targets)
            })
            .flatten()
            .collect();
        for (item_name, index, has_self) in dyn_targets {
            for value in abi::call_site_hint_values(&item_name, index, has_self) {
                let last = value.rsplit("::").next().unwrap_or(&value);
                registry.borrow_payload_name(module, last);
            }
        }
        let borrowed = registry.borrowed_externals(module);
        if !borrowed.is_empty() {
            resolved_externals
                .entry(module.clone())
                .or_default()
                .extend(borrowed);
        }
        substitutions_by_module.insert(module.clone(), substitutions);
    }
    for module in &module_order {
        let entries: Vec<crate::rustdep::registry::BorrowedType> =
            registry.borrowed_entries(module);
        let substitutions = substitutions_by_module
            .get(module)
            .cloned()
            .unwrap_or_default();
        let module_items = resolved_items
            .get_mut(module)
            .expect("module in registry order");
        for entry in entries
            .iter()
            .filter(|entry| entry.is_value && !entry.is_enum && entry.owner_module != *module)
        {
            let preserved_routed = module_items
                .iter()
                .filter(|item| {
                    crate::rustdep::docs::item_external_crate(item).is_some()
                        && item.name == entry.local_name
                        && !item.routed_path.is_empty()
                })
                .map(|item| item.routed_path.clone())
                .next();
            module_items.retain(|item| {
                !(crate::rustdep::docs::item_external_crate(item).is_some()
                    && item.name == entry.local_name)
            });
            if let Some((_, owner)) = registry.canonical_item(&entry.name, items) {
                let mut imported = owner.clone();
                if imported.routed_path.is_empty()
                    && let Some(routed) = preserved_routed
                {
                    imported.routed_path = routed;
                }
                imported.name = entry.name.clone();
                imported.path = vec![entry.name.clone()];
                let borrower_root = module.split('/').next().unwrap_or(module);
                let owner_root = entry
                    .owner_module
                    .split('/')
                    .next()
                    .unwrap_or(&entry.owner_module);
                if owner_root != borrower_root
                    && imported.rust_def_path.first().map(String::as_str)
                        != Some(crate::rustdep::docs::EXTERNAL_PREFIX)
                {
                    if imported.rust_def_path.first().map(String::as_str) != Some(owner_root) {
                        imported.rust_def_path.insert(0, owner_root.to_string());
                    }
                    imported
                        .rust_def_path
                        .insert(0, crate::rustdep::docs::EXTERNAL_PREFIX.to_string());
                }
                crate::rustdep::registry::apply_substitutions(
                    std::slice::from_mut(&mut imported),
                    &substitutions,
                );
                module_items.push(imported);
            }
        }
    }
    for module in &module_order {
        let module_items = resolved_items
            .get_mut(module)
            .expect("module in registry order");
        let substitutions = registry.collect_borrows(module, module_items);
        crate::rustdep::registry::apply_substitutions(module_items, &substitutions);
        let borrowed = registry.borrowed_externals(module);
        if !borrowed.is_empty() {
            resolved_externals
                .entry(module.clone())
                .or_default()
                .extend(borrowed);
        }
    }
    let mut shared_args: BTreeMap<String, BTreeSet<Vec<crate::rustdep::docs::RnxTy>>> =
        BTreeMap::new();
    for module_items in resolved_items.values() {
        for item in module_items {
            if let Some(sig) = &item.typed_signature {
                for (_, ty) in &sig.params {
                    abi::collect_named_args(ty, &mut shared_args);
                }
                if let Some(result) = &sig.result {
                    abi::collect_named_args(result, &mut shared_args);
                }
            }
        }
    }
    abi::set_seeded_bitflags(abi::bitflags_registry(&resolved_items, &local_names));
    let mut per_module_structs: Vec<BTreeMap<String, crate::rustdep::abi::StructInfo>> = Vec::new();
    for module in &module_order {
        let module_items = resolved_items
            .get(module)
            .expect("module in registry order");
        let enums = abi::collect_enums(module, module_items);
        let structs = abi::collect_structs_with_shared_args(
            module,
            module_items,
            &[],
            &enums,
            &BTreeMap::new(),
            &shared_args,
        )
        .0;
        per_module_structs.push(structs);
    }
    let mut paths_by_base: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    for structs in &per_module_structs {
        let mut seen: BTreeSet<(String, String)> = BTreeSet::new();
        for info in structs.values() {
            if !seen.insert((info.rust_path.clone(), info.rnx_name.clone())) {
                continue;
            }
            if let Some((_, base)) = struct_path_crate_and_base(&info.rust_path) {
                paths_by_base
                    .entry(base)
                    .or_default()
                    .insert(normalized_struct_identity(&info.rust_path));
            }
        }
    }
    let ambiguous_bases: BTreeSet<String> = paths_by_base
        .iter()
        .filter(|(_, paths)| paths.len() > 1)
        .map(|(base, _)| base.clone())
        .collect();
    let mut workspace_structs: BTreeMap<String, crate::rustdep::abi::StructInfo> = BTreeMap::new();
    for structs in per_module_structs {
        for (name, info) in structs {
            let base = struct_path_crate_and_base(&info.rust_path).map(|(_, base)| base);
            if base.as_deref() == Some(name.as_str())
                && base.is_some_and(|base| ambiguous_bases.contains(&base))
            {
                continue;
            }
            workspace_structs.entry(name).or_insert(info);
        }
    }
    let borrowed_canonicals: BTreeSet<String> = registry
        .borrowed()
        .iter()
        .flat_map(|(module, entries)| {
            entries
                .values()
                .filter(move |entry| entry.owner_module != *module)
                .map(|entry| entry.name.clone())
        })
        .collect();
    let mut all_struct_aliases: BTreeMap<String, crate::rustdep::abi::StructInfo> = BTreeMap::new();
    for (canonical, local) in registry.value_aliases() {
        if ambiguous_bases.contains(&local) {
            let mut roots: BTreeMap<String, crate::rustdep::abi::StructInfo> = BTreeMap::new();
            let mut same_shape: BTreeMap<String, crate::rustdep::abi::StructInfo> = BTreeMap::new();
            let mut shape_contents: BTreeSet<String> = BTreeSet::new();
            for info in workspace_structs.values() {
                let Some((_, base)) = struct_path_crate_and_base(&info.rust_path) else {
                    continue;
                };
                if base != local {
                    continue;
                }
                shape_contents.insert(format!("{:?}{:?}", info.fields, info.generic_args));
                same_shape
                    .entry(normalized_struct_identity(&info.rust_path))
                    .or_insert_with(|| info.clone());
                if canonical_name_for_struct_path(&info.rust_path).as_deref()
                    == Some(canonical.as_str())
                {
                    roots
                        .entry(normalized_struct_identity(&info.rust_path))
                        .or_insert_with(|| info.clone());
                }
            }
            let root = if roots.len() == 1 {
                roots.into_values().next()
            } else if roots.is_empty() && shape_contents.len() == 1 {
                let tag = canonical.strip_suffix(local.as_str()).unwrap_or("");
                let tagged: Vec<&crate::rustdep::abi::StructInfo> = same_shape
                    .values()
                    .filter(|info| {
                        let identity = normalized_struct_identity(&info.rust_path);
                        identity
                            .split("::")
                            .any(|segment| crate::rustdep::docs::rnx_type_name(segment) == tag)
                    })
                    .collect();
                if tagged.len() == 1 {
                    tagged.into_iter().next().cloned()
                } else if same_shape.len() == 1 {
                    same_shape.into_values().next()
                } else {
                    None
                }
            } else {
                None
            };
            if let Some(info) = root {
                let mut aliased = info;
                aliased.rnx_name = canonical.clone();
                all_struct_aliases.insert(canonical, aliased);
                continue;
            }
        }
        if let Some(info) = workspace_structs.get(&local).cloned() {
            let mut aliased = info;
            aliased.rnx_name = canonical.clone();
            all_struct_aliases.insert(canonical, aliased);
            continue;
        }
        for (key, info) in &workspace_structs {
            let Some(suffix) = key.strip_prefix(local.as_str()) else {
                continue;
            };
            if suffix.is_empty()
                || !suffix
                    .chars()
                    .next()
                    .is_some_and(|ch| ch.is_ascii_uppercase())
            {
                continue;
            }
            let mut aliased = info.clone();
            aliased.rnx_name = format!("{canonical}{suffix}");
            all_struct_aliases
                .entry(format!("{canonical}{suffix}"))
                .or_insert(aliased);
        }
    }
    let mut needed = borrowed_canonicals.clone();
    for enum_name in &borrowed_canonicals {
        if let Some(info) = workspace_enums.get(enum_name) {
            let mut names = BTreeSet::new();
            for (_, fields) in &info.variants {
                for ty in fields {
                    crate::rustdep::registry::collect_ty_local_names(ty, &mut names);
                }
            }
            for name in names {
                if all_struct_aliases.contains_key(&name) {
                    needed.insert(name);
                } else {
                    needed.extend(
                        all_struct_aliases
                            .keys()
                            .filter(|key| key.starts_with(&name))
                            .cloned(),
                    );
                }
            }
        }
    }
    let canonical_structs: BTreeMap<String, crate::rustdep::abi::StructInfo> = all_struct_aliases
        .into_iter()
        .filter(|(name, _)| needed.contains(name))
        .collect();
    for module in &module_order {
        for info in workspace_structs.values().chain(canonical_structs.values()) {
            let mut rust_paths = BTreeSet::new();
            collect_struct_field_rust_paths(info, &mut rust_paths);
            for rust_path in rust_paths {
                let segments = rust_path_segments(&rust_path);
                let Some(last) = segments.last() else {
                    continue;
                };
                let base = crate::rustdep::docs::rnx_type_name(last);
                let collides = (0..segments.len().saturating_sub(1)).any(|start| {
                    registry.has_local_type_with_different_path(module, &base, &segments[start..])
                });
                if !collides {
                    continue;
                }
                let owner_hint = info
                    .module_path
                    .first()
                    .filter(|root| module_order.contains(root))
                    .cloned()
                    .unwrap_or_else(|| info.module_path.first().cloned().unwrap_or_default());
                for start in 0..segments.len().saturating_sub(1) {
                    if registry.borrow(module, &segments[start..]).is_some() {
                        break;
                    }
                    if !owner_hint.is_empty()
                        && registry
                            .register_external_path(&owner_hint, &segments[start..])
                            .is_some()
                        && registry.borrow(module, &segments[start..]).is_some()
                    {
                        break;
                    }
                }
            }
        }
        let borrowed = registry.borrowed_externals(module);
        if !borrowed.is_empty() {
            resolved_externals
                .entry(module.clone())
                .or_default()
                .extend(borrowed);
        }
    }
    PreparedWorkspace {
        module_order,
        resolved_items,
        resolved_externals,
        shared_args,
        workspace_structs,
        workspace_enums,
        canonical_structs,
        needed,
        local_canonical: local_names,
        registry,
        preserved,
    }
}

fn add_config_method_enums(
    module_enums: &mut BTreeMap<String, abi::EnumInfo>,
    workspace_enums: &BTreeMap<String, abi::EnumInfo>,
    module_externals: &BTreeMap<String, String>,
    module_methods: &crate::project::OpaqueMethods,
) {
    for (_, methods) in module_methods {
        for signature in methods.values() {
            let Ok(parsed) = abi::parse_method_signature(signature) else {
                continue;
            };
            let result_name = match &parsed.result {
                abi::MethodResult::Opaque { type_name }
                | abi::MethodResult::Optional { type_name, .. } => type_name.clone(),
                _ => continue,
            };
            if result_name == "Self" || result_name == "String" {
                continue;
            }
            let Some(path) = module_externals.get(&result_name) else {
                continue;
            };
            for (name, info) in workspace_enums {
                if abi::same_rust_type_path_strict(path, &info.rust_path) {
                    module_enums
                        .entry(name.clone())
                        .or_insert_with(|| info.clone());
                }
            }
        }
    }
}

fn bridge_worker_count(jobs: usize, module_count: usize) -> usize {
    if jobs <= 1 || module_count < 2 {
        return 1;
    }
    // Each worker clones a module's items and builds its lowered module;
    // four concurrent workers bound that peak to a few hundred MiB.
    jobs.min(4).max(1)
}

#[allow(clippy::too_many_arguments)]
pub fn lower_bridge_workspace(
    items: &BTreeMap<String, Vec<RustItem>>,
    traits: &BTreeMap<String, Vec<TraitDef>>,
    monomorphs: &BTreeMap<String, Vec<Vec<String>>>,
    async_promise: bool,
    native_trace: bool,
    main_class: Option<&str>,
    externals: &BTreeMap<String, BTreeMap<String, String>>,
    constructors: &BTreeMap<String, crate::project::OpaqueConstructors>,
    methods: &BTreeMap<String, crate::project::OpaqueMethods>,
    media_modules: &BTreeSet<String>,
    module_crates: &BTreeMap<String, String>,
    jobs: usize,
) -> BridgeLowering {
    let prepare_started = std::time::Instant::now();
    let prepared = prepare_workspace(items, traits, externals, module_crates);
    timing_point(
        &format!(
            "layout wrappers prepare_workspace modules={}",
            prepared.module_order.len()
        ),
        prepare_started,
    );
    let snapshot = abi::AbiSnapshot {
        media_modules: std::sync::Arc::new(media_modules.clone()),
        call_site_hints: std::sync::Arc::new(abi::call_site_hints_snapshot()),
        type_identities: std::sync::Arc::new(abi::type_identities_snapshot()),
        seeded_bitflags: abi::seeded_bitflags_snapshot(),
        generated_roots: std::sync::Arc::new(
            module_crates
                .keys()
                .cloned()
                .chain(module_crates.values().cloned())
                .chain(externals.keys().cloned())
                .collect(),
        ),
    };
    let lower_started = std::time::Instant::now();
    let workers = bridge_worker_count(jobs, prepared.module_order.len());
    let pool = if workers > 1 {
        rayon::ThreadPoolBuilder::new()
            .num_threads(workers)
            .build()
            .ok()
    } else {
        None
    };
    let mut modules: BTreeMap<String, LoweredModuleCore> = BTreeMap::new();
    for chunk in prepared.module_order.chunks(workers.max(1)) {
        let mut lowered_chunk: Vec<(usize, String, LoweredModuleCore)> = match &pool {
            Some(pool) => {
                use rayon::prelude::*;
                let snapshot_ref = &snapshot;
                pool.install(|| {
                    chunk
                        .par_iter()
                        .enumerate()
                        .map(|(index, module)| {
                            abi::install_abi_snapshot(snapshot_ref);
                            (
                                index,
                                module.clone(),
                                lower_one_module_core(
                                    module,
                                    &prepared,
                                    traits,
                                    monomorphs,
                                    constructors,
                                    methods,
                                    media_modules,
                                    async_promise,
                                    native_trace,
                                    main_class,
                                ),
                            )
                        })
                        .collect()
                })
            }
            None => chunk
                .iter()
                .enumerate()
                .map(|(index, module)| {
                    (
                        index,
                        module.clone(),
                        lower_one_module_core(
                            module,
                            &prepared,
                            traits,
                            monomorphs,
                            constructors,
                            methods,
                            media_modules,
                            async_promise,
                            native_trace,
                            main_class,
                        ),
                    )
                })
                .collect(),
        };
        lowered_chunk.sort_by_key(|(index, _, _)| *index);
        for (_, module, core) in lowered_chunk {
            modules.insert(module, core);
        }
    }
    timing_point(
        &format!(
            "layout wrappers lower modules={} workers={workers}",
            modules.len()
        ),
        lower_started,
    );
    BridgeLowering {
        prepared,
        snapshot,
        modules,
    }
}

#[allow(clippy::too_many_arguments)]
fn lower_one_module_core(
    module: &str,
    prepared: &PreparedWorkspace,
    traits: &BTreeMap<String, Vec<TraitDef>>,
    monomorphs: &BTreeMap<String, Vec<Vec<String>>>,
    constructors: &BTreeMap<String, crate::project::OpaqueConstructors>,
    methods: &BTreeMap<String, crate::project::OpaqueMethods>,
    media_modules: &BTreeSet<String>,
    async_promise: bool,
    native_trace: bool,
    main_class: Option<&str>,
) -> LoweredModuleCore {
    let no_externals: BTreeMap<String, String> = BTreeMap::new();
    let empty_monomorphs: Vec<Vec<String>> = Vec::new();
    let items = prepared
        .resolved_items
        .get(module)
        .expect("module in registry order");
    let untyped: Vec<&RustItem> = items
        .iter()
        .filter(|item| item.typed_signature.is_none())
        .collect();
    let monomorphs = monomorphs
        .get(module)
        .map(Vec::as_slice)
        .unwrap_or(&empty_monomorphs);
    let module_externals = prepared
        .resolved_externals
        .get(module)
        .unwrap_or(&no_externals);
    let no_constructors: crate::project::OpaqueConstructors = BTreeMap::new();
    let module_constructors = constructors.get(module).unwrap_or(&no_constructors);
    let no_methods: crate::project::OpaqueMethods = BTreeMap::new();
    let module_methods = methods.get(module).unwrap_or(&no_methods);
    let abi_items = abi_items_for_module(module, items);
    let module_traits = traits.get(module).map(Vec::as_slice).unwrap_or(&[]);
    let mut module_enums: BTreeMap<String, abi::EnumInfo> = prepared
        .registry
        .borrowed_entries(module)
        .into_iter()
        .filter(|entry| entry.is_enum && entry.is_value)
        .filter_map(|entry| {
            prepared
                .workspace_enums
                .get(&entry.name)
                .cloned()
                .map(|info| (entry.name.clone(), info))
        })
        .collect();
    add_config_method_enums(
        &mut module_enums,
        &prepared.workspace_enums,
        module_externals,
        module_methods,
    );
    {
        fn collect_field_paths(field: &abi::StructField, out: &mut BTreeSet<String>) {
            match &field.kind {
                abi::StructFieldKind::Opaque { rust_path }
                | abi::StructFieldKind::BorrowedOpaque { rust_path } => {
                    out.insert(rust_path.clone());
                }
                abi::StructFieldKind::Optional { inner } => {
                    let inner_field = abi::StructField {
                        name: String::new(),
                        rnx_type: String::new(),
                        slot: field.slot,
                        kind: (**inner).clone(),
                    };
                    collect_field_paths(&inner_field, out);
                }
                abi::StructFieldKind::Struct { fields, .. }
                | abi::StructFieldKind::BorrowedStruct { fields, .. }
                | abi::StructFieldKind::Tuple { fields } => {
                    for inner in fields {
                        collect_field_paths(inner, out);
                    }
                }
                _ => {}
            }
        }
        let mut field_paths: BTreeSet<String> = BTreeSet::new();
        for info in prepared.workspace_structs.values() {
            for field in &info.fields {
                collect_field_paths(field, &mut field_paths);
            }
        }
        for (name, info) in &prepared.workspace_enums {
            if field_paths
                .iter()
                .any(|path| abi::same_rust_type_path_strict(&info.rust_path, path))
            {
                module_enums
                    .entry(name.clone())
                    .or_insert_with(|| info.clone());
            }
        }
    }
    let external_names: BTreeSet<String> = items
        .iter()
        .filter(|item| crate::rustdep::docs::item_external_crate(item).is_some())
        .map(|item| item.name.clone())
        .collect();
    let local_aliases: BTreeMap<String, String> = prepared
        .local_canonical
        .iter()
        .filter(|(local, canonical)| {
            !external_names.contains(*local) && prepared.needed.contains(*canonical)
        })
        .map(|(local, canonical)| (local.clone(), canonical.clone()))
        .collect();
    let extra_declared: BTreeSet<String> = local_aliases.values().cloned().collect();
    let mut lowered = abi::lower_module_with_shared_enums(
        module,
        &abi_items,
        module_traits,
        monomorphs,
        async_promise,
        native_trace,
        main_class,
        module_externals,
        module_constructors,
        module_methods,
        media_modules,
        &prepared.shared_args,
        &prepared.workspace_structs,
        &module_enums,
        &extra_declared,
        &local_aliases,
        &prepared.canonical_structs,
    );
    let async_shim = lowered.async_shim;
    let mut unsupported = std::mem::take(&mut lowered.unsupported);
    unsupported.extend(style_exclusions_for_module(module));
    let (legacy, legacy_missing) = wrapper::exports_from_items_with_promise(
        module,
        &untyped.into_iter().cloned().collect::<Vec<_>>(),
        monomorphs,
        async_promise,
    );
    let mut fn_names: Vec<String> = lowered.fns.iter().map(|f| f.rnx_name.clone()).collect();
    fn_names.extend(legacy.iter().map(|export| export.rnx_name.clone()));
    reconcile_module_items(module, items, &fn_names, &mut unsupported, &legacy_missing);
    LoweredModuleCore {
        lowered,
        legacy,
        legacy_missing,
        unsupported,
        async_shim,
    }
}

fn prepared_module_from_core(
    module: &str,
    core: LoweredModuleCore,
    prepared: &PreparedWorkspace,
) -> PreparedModule {
    let LoweredModuleCore {
        mut lowered,
        legacy,
        legacy_missing,
        unsupported,
        async_shim: _,
    } = core;
    let bridge_fns = std::mem::take(&mut lowered.fns);
    let mut all_fns: Vec<abi::BridgeFn> = bridge_fns;
    for export in &legacy {
        all_fns.push(abi::BridgeFn {
            symbol: export.symbol.clone(),
            rnx_name: export.rnx_name.clone(),
            module_path: export.module_path.clone(),
            owner: None,
            doc: export.doc.clone(),
            bridge_code: wrapper::bridge_c_exports(&[export.clone()]),
            import_line: wrapper::native_import_line(&export),
            wrapper_body: wrapper::wrapper_fn_source(&export),
            keep_symbols: vec![
                export
                    .rust_call
                    .rsplit("::")
                    .next()
                    .unwrap_or("")
                    .to_string(),
            ],
            buffer_types: wrapper::buffer_types(export).into_iter().collect(),
            needs_plain_fn: false,
            needs_async_shim: false,
            is_static: false,
            facade_params: Vec::new(),
            facade_type_params: BTreeMap::new(),
            facade_result_type_param: None,
            facade_result_type: "Void".to_string(),
            native_alias: export.alias.clone(),
            native_args: Vec::new(),
            prelude_lines: Vec::new(),
            tuple_result: None,
            is_async_promise: false,
        });
    }
    let items = prepared
        .resolved_items
        .get(module)
        .expect("module in registry order");
    let all_items: Vec<RustItem> = abi_items_for_module(module, items)
        .into_iter()
        .filter(|item| !item.routed_path.is_empty())
        .collect();
    PreparedModule {
        lowered,
        all_fns,
        all_items,
        unsupported,
        legacy_unsupported: legacy_missing,
    }
}

pub fn generate_wrappers_with_digest_promise_methods(
    root: &Path,
    key: &str,
    items: &BTreeMap<String, Vec<RustItem>>,
    traits: &BTreeMap<String, Vec<TraitDef>>,
    monomorphs: &BTreeMap<String, Vec<Vec<String>>>,
    async_promise: bool,
    native_trace: bool,
    main_class: Option<&str>,
    externals: &BTreeMap<String, BTreeMap<String, String>>,
    constructors: &BTreeMap<String, crate::project::OpaqueConstructors>,
    methods: &BTreeMap<String, crate::project::OpaqueMethods>,
    media_modules: &BTreeSet<String>,
    module_crates: &BTreeMap<String, String>,
) -> Result<(BTreeMap<String, PathBuf>, String, BTreeSet<String>), Diagnostic> {
    let jobs = crate::config::resolve::current().jobs().unwrap_or_else(|| {
        std::thread::available_parallelism()
            .map(|n| n.get())
            .unwrap_or(4)
    });
    generate_wrappers_with_digest_promise_methods_jobs(
        root,
        key,
        items,
        traits,
        monomorphs,
        async_promise,
        native_trace,
        main_class,
        externals,
        constructors,
        methods,
        media_modules,
        module_crates,
        jobs,
    )
}

pub fn generate_wrappers_with_lowering(
    root: &Path,
    key: &str,
    lowering: BridgeLowering,
    native_trace: bool,
) -> Result<(BTreeMap<String, PathBuf>, String, BTreeSet<String>), Diagnostic> {
    let dir = bridge::bridge_dir(root, key).join("wrappers");
    let stable_dir = stable_wrappers_dir(root);
    for target in [&dir, &stable_dir] {
        std::fs::create_dir_all(target).map_err(|e| {
            Diagnostic::new(
                Code::E108,
                format!("cannot create {}: {e}", target.display()),
            )
        })?;
    }
    let BridgeLowering {
        mut prepared,
        snapshot: _,
        modules,
    } = lowering;
    let mut preserved = std::mem::take(&mut prepared.preserved);
    let prepared_modules: BTreeMap<String, PreparedModule> = modules
        .into_iter()
        .map(|(module, core)| {
            let entry = prepared_module_from_core(&module, core, &prepared);
            (module, entry)
        })
        .collect();
    let finish_started = std::time::Instant::now();
    let out = finish_wrappers(
        root,
        key,
        prepared_modules,
        native_trace,
        &prepared.registry,
        &mut preserved,
    );
    timing_point("layout wrappers finish", finish_started);
    out
}

pub fn generate_wrappers_with_digest_promise_methods_jobs(
    root: &Path,
    key: &str,
    items: &BTreeMap<String, Vec<RustItem>>,
    traits: &BTreeMap<String, Vec<TraitDef>>,
    monomorphs: &BTreeMap<String, Vec<Vec<String>>>,
    async_promise: bool,
    native_trace: bool,
    main_class: Option<&str>,
    externals: &BTreeMap<String, BTreeMap<String, String>>,
    constructors: &BTreeMap<String, crate::project::OpaqueConstructors>,
    methods: &BTreeMap<String, crate::project::OpaqueMethods>,
    media_modules: &BTreeSet<String>,
    module_crates: &BTreeMap<String, String>,
    jobs: usize,
) -> Result<(BTreeMap<String, PathBuf>, String, BTreeSet<String>), Diagnostic> {
    let lowering = lower_bridge_workspace(
        items,
        traits,
        monomorphs,
        async_promise,
        native_trace,
        main_class,
        externals,
        constructors,
        methods,
        media_modules,
        module_crates,
        jobs,
    );
    generate_wrappers_with_lowering(root, key, lowering, native_trace)
}

fn emit_one_module(
    dir: &Path,
    alias_modules: &BTreeMap<String, BTreeSet<String>>,
    reexports: &BTreeMap<String, BTreeMap<Vec<String>, Vec<String>>>,
    native_trace: bool,
    module: String,
    mut entry: PreparedModule,
) -> (
    Vec<(PathBuf, String)>,
    Vec<(String, PathBuf)>,
    Vec<(String, (String, Vec<String>))>,
) {
    let mut generated: Vec<(PathBuf, String)> = Vec::new();
    let mut paths_local: Vec<(String, PathBuf)> = Vec::new();
    let mut manifest_local: Vec<(String, (String, Vec<String>))> = Vec::new();
    let tag: String = module.split('_').map(capitalize).collect();
    let mut renamed_aliases: BTreeMap<String, String> = BTreeMap::new();
    for function in &mut entry.all_fns {
        let Some(alias) = import_alias(&function.import_line) else {
            continue;
        };
        if alias_modules
            .get(&alias)
            .is_some_and(|owners| owners.len() > 1)
        {
            let renamed = format!("{alias}{tag}");
            renamed_aliases.insert(alias.clone(), renamed.clone());
            function.import_line = function
                .import_line
                .replace(&format!("as {alias}"), &format!("as {renamed}"));
            function.wrapper_body = function
                .wrapper_body
                .replace(&format!("{alias}("), &format!("{renamed}("));
            if function.native_alias == alias {
                function.native_alias = renamed.clone();
            }
        }
    }
    for info in entry.lowered.opaques.values_mut() {
        if let Some(function) = entry.all_fns.iter().find(|function| {
            function.rnx_name == info.destroy_alias && !function.native_alias.is_empty()
        }) {
            info.destroy_alias = function.native_alias.clone();
        } else if let Some(renamed) = renamed_aliases.get(&info.destroy_alias) {
            info.destroy_alias = renamed.clone();
        } else if alias_modules
            .get(&info.destroy_alias)
            .is_some_and(|owners| owners.len() > 1)
        {
            info.destroy_alias = format!("{}{}", info.destroy_alias, tag);
        }
    }
    let PreparedModule {
        lowered,
        all_fns,
        all_items,
        mut unsupported,
        legacy_unsupported,
    } = entry;
    unsupported.extend(abi::facade_specialization_unsupported(&lowered.opaques));
    let mut groups: BTreeMap<Vec<String>, Vec<abi::BridgeFn>> = BTreeMap::new();
    for item in &all_fns {
        groups
            .entry(item.module_path.clone())
            .or_default()
            .push(item.clone());
    }
    groups.entry(vec![module.clone()]).or_default();
    for info in lowered.structs.values() {
        if info.module_path.len() > 1
            && info.module_path.first().map(String::as_str) == Some(module.as_str())
        {
            groups.entry(info.module_path.clone()).or_default();
        }
    }
    for info in lowered.enums.values() {
        if info.module_path.len() > 1
            && info.module_path.first().map(String::as_str) == Some(module.as_str())
        {
            groups.entry(info.module_path.clone()).or_default();
        }
    }
    for info in lowered.opaques.values() {
        if info.module_path.len() > 1
            && info.module_path.first().map(String::as_str) == Some(module.as_str())
        {
            groups.entry(info.module_path.clone()).or_default();
        }
    }
    let group_paths: Vec<Vec<String>> = groups.keys().cloned().collect();
    let declarations_full =
        abi::type_declarations(&lowered.structs, &lowered.enums, &lowered.opaques);
    let base_view_types = view_types_in_source(&declarations_full);
    let declarations_base = declarations_full
        .strip_prefix("// Generated by rnx from rustdoc JSON. Do not edit.\n")
        .unwrap_or(&declarations_full)
        .to_string();
    let mut destroy_imports: BTreeMap<String, String> = BTreeMap::new();
    let mut lowered_aliases_all: BTreeMap<String, String> = BTreeMap::new();
    let mut owner_index: BTreeMap<String, Vec<usize>> = BTreeMap::new();
    let mut create_tokens: BTreeSet<String> = BTreeSet::new();
    for (index, function) in all_fns.iter().enumerate() {
        if function.symbol.ends_with("_destroy") {
            destroy_imports.insert(function.symbol.clone(), function.import_line.clone());
            if let Some(alias) = import_alias(&function.import_line) {
                lowered_aliases_all.insert(function.rnx_name.clone(), alias);
            }
        }
        if let Some(owner) = &function.owner {
            owner_index.entry(owner.clone()).or_default().push(index);
        }
        if function.rnx_name == "create"
            && function
                .owner
                .as_deref()
                .is_some_and(|owner| owner.ends_with("Impl"))
        {
            create_tokens.extend(
                function
                    .wrapper_body
                    .split(|ch: char| !ch.is_ascii_alphanumeric() && ch != '_')
                    .map(str::to_string),
            );
        }
    }
    let mut opaques_by_name: BTreeMap<String, Vec<(String, String)>> = BTreeMap::new();
    for info in lowered.opaques.values() {
        opaques_by_name
            .entry(info.rnx_name.clone())
            .or_default()
            .push((info.rnx_name.clone(), info.facade_name.clone()));
        opaques_by_name
            .entry(info.facade_name.clone())
            .or_default()
            .push((info.rnx_name.clone(), info.facade_name.clone()));
    }
    let mut emitted_config_facades: BTreeSet<String> = BTreeSet::new();
    let mut claimed_fn_symbols: BTreeSet<String> = BTreeSet::new();
    let mut emitted_class_names: BTreeSet<String> = BTreeSet::new();
    let declaration_tokens = declaration_ref_tokens(&declarations_full);
    let global_referenced: BTreeSet<String> = all_fns
        .iter()
        .flat_map(|item| {
            item.wrapper_body
                .split(|ch: char| !ch.is_ascii_alphanumeric() && ch != '_')
        })
        .map(str::to_string)
        .chain(declaration_tokens.iter().cloned())
        .collect();
    let suppressed_structs = suppressed_struct_names(&lowered.structs);
    let missing_known =
        abi::missing_handle_known(&lowered.structs, &lowered.enums, &lowered.opaques);
    let missing_field_refs = abi::missing_handle_field_references(&lowered.structs);
    let mut opaque_groups: BTreeMap<String, (bool, Option<Vec<String>>)> = BTreeMap::new();
    for (key, info) in lowered.opaques.iter() {
        let best = group_paths
            .iter()
            .filter(|path| info.module_path.starts_with(path))
            .max_by_key(|path| path.len())
            .cloned();
        opaque_groups.insert(key.clone(), (info.module_path.len() == 2, best));
    }
    struct ItemDeclared {
        candidates: Vec<String>,
        canonical_str: Option<String>,
        canonical_from_opaque: Option<String>,
        routed_last: Option<String>,
        routed_is_def_last: bool,
    }
    fn insert_suffixes(
        index: &mut BTreeMap<Vec<String>, BTreeSet<String>>,
        exact: &mut BTreeMap<Vec<String>, BTreeSet<String>>,
        key: &str,
        segs: &[String],
        raw_module: &[String],
    ) {
        for start in 0..segs.len() {
            index
                .entry(segs[start..].to_vec())
                .or_default()
                .insert(key.to_string());
        }
        exact
            .entry(raw_module.to_vec())
            .or_default()
            .insert(key.to_string());
    }
    fn matched_keys(
        index: &BTreeMap<Vec<String>, BTreeSet<String>>,
        exact: &BTreeMap<Vec<String>, BTreeSet<String>>,
        cand_segs: &[Vec<String>],
        pub_parts: &[String],
    ) -> BTreeSet<String> {
        let mut keys: BTreeSet<String> = BTreeSet::new();
        for cand in cand_segs {
            for start in 0..cand.len() {
                if let Some(set) = index.get::<[String]>(&cand[start..]) {
                    keys.extend(set.iter().cloned());
                }
            }
        }
        if let Some(set) = exact.get(pub_parts) {
            keys.extend(set.iter().cloned());
        }
        keys
    }
    let mut struct_index: BTreeMap<Vec<String>, BTreeSet<String>> = BTreeMap::new();
    let mut struct_exact: BTreeMap<Vec<String>, BTreeSet<String>> = BTreeMap::new();
    for (key, info) in lowered.structs.iter() {
        insert_suffixes(
            &mut struct_index,
            &mut struct_exact,
            key,
            &abi::normalized_match_segments(&info.rust_path),
            &info.module_path,
        );
        insert_suffixes(
            &mut struct_index,
            &mut struct_exact,
            key,
            &abi::normalized_match_segments(&info.module_path.join("::")),
            &info.module_path,
        );
    }
    let mut enum_index: BTreeMap<Vec<String>, BTreeSet<String>> = BTreeMap::new();
    let mut enum_exact: BTreeMap<Vec<String>, BTreeSet<String>> = BTreeMap::new();
    for (key, info) in lowered.enums.iter() {
        insert_suffixes(
            &mut enum_index,
            &mut enum_exact,
            key,
            &abi::normalized_match_segments(&info.rust_path),
            &info.module_path,
        );
        insert_suffixes(
            &mut enum_index,
            &mut enum_exact,
            key,
            &abi::normalized_match_segments(&info.module_path.join("::")),
            &info.module_path,
        );
    }
    let mut opaque_index: BTreeMap<Vec<String>, BTreeSet<String>> = BTreeMap::new();
    let mut opaque_exact: BTreeMap<Vec<String>, BTreeSet<String>> = BTreeMap::new();
    for (key, info) in lowered.opaques.iter() {
        insert_suffixes(
            &mut opaque_index,
            &mut opaque_exact,
            key,
            &abi::normalized_match_segments(&info.rust_path),
            &info.module_path,
        );
        insert_suffixes(
            &mut opaque_index,
            &mut opaque_exact,
            key,
            &abi::normalized_match_segments(&info.module_path.join("::")),
            &info.module_path,
        );
    }
    let mut opaque_emitted_by_name: BTreeMap<String, String> = BTreeMap::new();
    let mut opaques_by_rnx: BTreeMap<String, Vec<&abi::OpaqueInfo>> = BTreeMap::new();
    for info in lowered.opaques.values() {
        let emitted = if info.facade_name.is_empty() {
            info.rnx_name.clone()
        } else {
            info.facade_name.clone()
        };
        opaque_emitted_by_name
            .entry(info.rnx_name.clone())
            .or_insert_with(|| emitted.clone());
        opaque_emitted_by_name
            .entry(info.facade_name.clone())
            .or_insert_with(|| emitted.clone());
        opaques_by_rnx
            .entry(info.rnx_name.clone())
            .or_default()
            .push(info);
    }
    let mut item_declared: Vec<ItemDeclared> = Vec::with_capacity(all_items.len());
    for item in all_items.iter() {
        let def_last = item
            .rust_def_path
            .iter()
            .filter(|part| part.as_str() != crate::rustdep::docs::EXTERNAL_PREFIX)
            .last();
        let mut pub_parts = item.routed_path.clone();
        if pub_parts.last().is_some_and(|last| def_last == Some(last)) {
        } else if pub_parts.last() != Some(&item.name) {
            pub_parts.push(item.name.clone());
        }
        let mut candidate_strs: Vec<String> = vec![
            format!("crate::{}", pub_parts.join("::")),
            pub_parts.join("::"),
        ];
        let defining: Vec<String> = item
            .rust_def_path
            .iter()
            .filter(|part| part.as_str() != crate::rustdep::docs::EXTERNAL_PREFIX)
            .cloned()
            .collect();
        if !defining.is_empty() {
            candidate_strs.push(format!("crate::{}", defining.join("::")));
            candidate_strs.push(defining.join("::"));
        }
        let cand_segs: Vec<Vec<String>> = candidate_strs
            .iter()
            .map(|c| abi::normalized_match_segments(c))
            .collect();
        let mut candidates: Vec<String> = Vec::new();
        for key in matched_keys(&struct_index, &struct_exact, &cand_segs, &pub_parts) {
            let name = &lowered.structs[&key].rnx_name;
            if !candidates.contains(name) {
                candidates.push(name.clone());
            }
        }
        for key in matched_keys(&enum_index, &enum_exact, &cand_segs, &pub_parts) {
            let name = &lowered.enums[&key].rnx_name;
            if !candidates.contains(name) {
                candidates.push(name.clone());
            }
        }
        for key in matched_keys(&opaque_index, &opaque_exact, &cand_segs, &pub_parts) {
            let info = &lowered.opaques[&key];
            for candidate in [&info.rnx_name, &info.facade_name] {
                if !candidate.is_empty() && !candidates.contains(candidate) {
                    candidates.push(candidate.clone());
                }
            }
        }
        let (canonical_str, canonical_from_opaque) = match (defining.first(), defining.last()) {
            (Some(first), Some(last)) => {
                let tag = crate::rustdep::registry::canonical_tag(first);
                let last_name = crate::rustdep::docs::rnx_type_name(last);
                let canonical = format!("{tag}{last_name}");
                let from_opaque = opaque_emitted_by_name.get(&canonical).cloned().or_else(|| {
                    opaques_by_rnx.get(&last_name).and_then(|infos| {
                        infos
                            .iter()
                            .find(|info| info.facade_name.starts_with(&tag))
                            .map(|info| {
                                if info.facade_name.is_empty() {
                                    info.rnx_name.clone()
                                } else {
                                    info.facade_name.clone()
                                }
                            })
                    })
                });
                (Some(canonical), from_opaque)
            }
            _ => (None, None),
        };
        let routed_last = item.routed_path.last().cloned();
        let routed_is_def_last = routed_last.is_some() && def_last == routed_last.as_ref();
        item_declared.push(ItemDeclared {
            candidates,
            canonical_str,
            canonical_from_opaque,
            routed_last,
            routed_is_def_last,
        });
    }
    for (group, fns) in groups {
        let declared_fns: &[abi::BridgeFn] = if group.len() == 1 { &all_fns } else { &fns };
        let mut facades: BTreeSet<String> = lowered
            .opaques
            .iter()
            .filter(|(key, _)| {
                let (two, best) = opaque_groups.get(key.as_str()).unwrap();
                (*two && group.len() == 1) || best.as_deref() == Some(group.as_slice())
            })
            .map(|(_, info)| info.facade_name.clone())
            .collect();
        if group.len() == 1 {
            for info in lowered.opaques.values() {
                if global_referenced.contains(&info.rnx_name)
                    || global_referenced.contains(&info.facade_name)
                {
                    facades.insert(info.facade_name.clone());
                }
            }
        }
        let mut referenced: BTreeSet<String> = create_tokens.clone();
        referenced.extend(
            fns.iter()
                .flat_map(|item| {
                    item.wrapper_body
                        .split(|ch: char| !ch.is_ascii_alphanumeric() && ch != '_')
                })
                .map(str::to_string),
        );
        referenced.extend(declaration_tokens.iter().cloned());
        let class_opaques: BTreeMap<String, abi::OpaqueInfo> = lowered
            .opaques
            .iter()
            .filter(|(_, info)| {
                class_opaque_emitted_precomputed(
                    info,
                    &facades,
                    &referenced,
                    &suppressed_structs,
                    &global_referenced,
                )
            })
            .map(|(key, info)| (key.clone(), info.clone()))
            .collect();
        for info in class_opaques.values().filter(|info| info.from_config) {
            emitted_config_facades.insert(info.facade_name.clone());
        }
        let class_names: BTreeSet<String> = class_opaques
            .values()
            .flat_map(|info| [info.rnx_name.clone(), info.facade_name.clone()])
            .collect();
        let mut seen_methods: BTreeSet<(String, String)> = BTreeSet::new();
        let mut candidate_idx: Vec<usize> = Vec::new();
        for name in &class_names {
            if let Some(indices) = owner_index.get(name) {
                candidate_idx.extend(indices.iter().copied());
            }
        }
        candidate_idx.sort_unstable();
        let class_fns: Vec<abi::BridgeFn> = candidate_idx
            .into_iter()
            .filter_map(|index| {
                let item = &all_fns[index];
                seen_methods
                    .insert((
                        item.owner.clone().unwrap_or_default(),
                        item.rnx_name.clone(),
                    ))
                    .then(|| item.clone())
            })
            .collect();
        for function in &class_fns {
            claimed_fn_symbols.insert(function.symbol.clone());
        }
        for name in &class_names {
            emitted_class_names.insert(name.clone());
        }
        let classes =
            abi::class_declarations(&class_opaques, &class_fns, &lowered.enums, &lowered.structs);
        let mut imports: BTreeMap<String, String> = BTreeMap::new();
        for item in declared_fns {
            imports.insert(item.symbol.clone(), item.import_line.clone());
        }
        for item in &class_fns {
            imports.insert(item.symbol.clone(), item.import_line.clone());
        }
        for (symbol, import_line) in &destroy_imports {
            imports.insert(symbol.clone(), import_line.clone());
        }
        for info in class_opaques.values() {
            if info.destroy_symbol.is_empty()
                || info.destroy_alias.is_empty()
                || imports.contains_key(&info.destroy_symbol)
                || !classes.contains(&format!("{}(", info.destroy_alias))
            {
                continue;
            }
            let defined = imports
                .values()
                .any(|line| import_alias(line).as_deref() == Some(info.destroy_alias.as_str()));
            if !defined {
                imports.insert(
                    info.destroy_symbol.clone(),
                    format!(
                        "    fn {}(handle: Int): Void as {}",
                        info.destroy_symbol, info.destroy_alias
                    ),
                );
            }
        }
        let root_group = group.len() == 1 && group[0] == module;
        let relative: Vec<&String> = if root_group {
            Vec::new()
        } else {
            group.iter().collect()
        };
        let file_name = match relative.last() {
            Some(last) => format!("{last}.rnx"),
            None => format!("{module}.rnx"),
        };
        let mut source = String::from("// Generated by rnx from rustdoc JSON. Do not edit.\n");
        let mut buffer_types: BTreeSet<String> = BTreeSet::new();
        for item in declared_fns {
            for ty in &item.buffer_types {
                buffer_types.insert(ty.clone());
            }
        }
        for view in base_view_types
            .iter()
            .cloned()
            .chain(view_types_in_source(&classes))
        {
            buffer_types.insert(view);
        }
        if !buffer_types.is_empty() {
            let names: Vec<&String> = buffer_types.iter().collect();
            let joined: Vec<&str> = names.iter().map(|s| s.as_str()).collect();
            source.push_str(&format!(
                "import {{ {} }} from \"@std/bytes\";\n\n",
                joined.join(", ")
            ));
        }
        if declared_fns.iter().any(|item| item.is_async_promise) {
            source.push_str("import { Promise } from \"@std/async\";\n\n");
        }
        if native_trace {
            source.push_str("import { fn __rnx_async_reject(reason: String, error: Int): Int } from runtime \"core\";\n");
            source.push_str("import {\n    fn __rnx_error_record_message(handle: Int): String,\n    fn __rnx_error_take_last(): Int,\n} from runtime \"sync\";\n\n");
        }
        if !imports.is_empty() {
            let items: Vec<&String> = imports.values().collect();
            source.push_str("import {\n");
            for (index, line) in items.iter().enumerate() {
                source.push_str(line);
                if index + 1 < items.len() {
                    source.push(',');
                }
                source.push('\n');
            }
            source.push_str("} from native \"rnx_rust_bridge\"\n\n");
        }
        source.push_str(&declarations_base);
        source.push_str(&abi::tuple_result_declarations(declared_fns));
        source.push_str(&abi::missing_handle_declarations_precomputed(
            &missing_known,
            &missing_field_refs,
            declared_fns,
        ));
        source.push_str(&classes);
        for item in &fns {
            if item.owner.is_none() && !item.wrapper_body.is_empty() {
                source.push_str(&item.wrapper_body);
                source.push('\n');
            }
        }
        let plain: Vec<&str> = fns
            .iter()
            .filter(|f| f.owner.is_none() && f.needs_plain_fn)
            .map(|f| f.rnx_name.as_str())
            .collect();
        if !plain.is_empty() {
            source.push_str(&format!("export {{ {} }}\n\n", plain.join(", ")));
        }
        if let Some(names) = reexports.get(&module).and_then(|groups| groups.get(&group)) {
            source.push_str(&format!("export {{ {} }}\n\n", names.join(", ")));
        }
        let parent = relative
            .iter()
            .take(relative.len().saturating_sub(1))
            .fold(dir.to_path_buf(), |p, s| p.join(s));
        let path = parent.join(&file_name);
        let module_key = if relative.is_empty() {
            module.clone()
        } else {
            relative
                .iter()
                .map(|part| part.as_str())
                .collect::<Vec<_>>()
                .join("/")
        };
        let mut types: BTreeSet<String> =
            crate::rustdep::build_layout::declared_type_names(&source);
        let owner_name = module_key
            .rsplit('/')
            .next()
            .unwrap_or(&module_key)
            .to_string();
        if let Some(infos) = opaques_by_name.get(&owner_name) {
            for (rnx_name, facade_name) in infos {
                types.insert(rnx_name.clone());
                types.insert(facade_name.clone());
            }
        }
        let source_types: BTreeSet<String> = types.clone();
        for (item_index, item) in all_items.iter().enumerate() {
            if !item.reachable || item.owner.is_some() || item.routed_path.is_empty() {
                continue;
            }
            let pre = &item_declared[item_index];
            let canonical_declared = pre.canonical_from_opaque.clone().or_else(|| {
                pre.canonical_str
                    .as_ref()
                    .filter(|canonical| source_types.contains(*canonical))
                    .cloned()
            });
            let mut declared_candidates = pre.candidates.clone();
            if let Some(canonical) = &canonical_declared
                && !declared_candidates.contains(canonical)
            {
                declared_candidates.push(canonical.clone());
            }
            let declared = declared_candidates
                .iter()
                .find(|candidate| source_types.contains(*candidate))
                .cloned()
                .or_else(|| declared_candidates.into_iter().next());
            if let Some(declared) = declared {
                let mut locals = vec![item.name.clone()];
                if let Some(last) = &pre.routed_last
                    && declared != *last
                    && pre.routed_is_def_last
                {
                    locals.push(last.clone());
                }
                for local in locals {
                    if local != declared {
                        types.insert(format!("{local}={declared}"));
                    }
                }
            }
        }
        let types: Vec<String> = types.into_iter().collect();
        manifest_local.push((module_key, (module.clone(), types)));
        let mut combined_aliases = lowered_aliases_all.clone();
        combined_aliases.extend(renamed_aliases.clone());
        source = replace_call_aliases(source, &combined_aliases);
        let relative_path = path.strip_prefix(&dir).unwrap_or(&path).to_path_buf();
        generated.push((relative_path, source));
        if group.len() == 1 {
            paths_local.push((module.clone(), path));
        }
    }
    for function in unclaimed_owner_fns(&all_fns, &claimed_fn_symbols, &emitted_class_names) {
        let owner = function.owner.as_deref().unwrap_or_default();
        if unsupported
            .iter()
            .any(|entry| entry.name == function.rnx_name)
        {
            continue;
        }
        unsupported.push(abi::UnsupportedItem {
            module_path: vec![module.clone()],
            name: function.rnx_name.clone(),
            reason: format!(
                "owner class `{owner}` was not emitted for method `{}`",
                function.rnx_name
            ),
        });
    }
    for info in lowered.opaques.values().filter(|info| info.from_config) {
        if !emitted_config_facades.contains(&info.facade_name) {
            unsupported.push(abi::UnsupportedItem {
                module_path: vec![module.clone()],
                name: info.rnx_name.clone(),
                reason: "config-declared opaque class was suppressed during wrapper emission"
                    .to_string(),
            });
        }
    }
    if !unsupported.is_empty() || !legacy_unsupported.is_empty() {
        let mut text = String::from("Exported Rust items that rnx cannot wrap yet:\n\n");
        for item in unsupported {
            text.push_str(&format!(
                "- {}::{}: {}\n",
                item.module_path.join("::"),
                item.name,
                item.reason
            ));
        }
        for item in legacy_unsupported {
            text.push_str(&format!(
                "- {}::{}: {}\n",
                item.module_path.join("::"),
                item.name,
                item.reason
            ));
        }
        generated.push((PathBuf::from(format!("{module}.unsupported.md")), text));
    }
    (generated, paths_local, manifest_local)
}

fn finish_wrappers(
    root: &Path,
    key: &str,
    mut prepared: BTreeMap<String, PreparedModule>,
    native_trace: bool,
    registry: &crate::rustdep::registry::WorkspaceRegistry,
    preserved: &mut BTreeSet<String>,
) -> Result<(BTreeMap<String, PathBuf>, String, BTreeSet<String>), Diagnostic> {
    let dir = bridge::bridge_dir(root, key).join("wrappers");
    let stable_dir = stable_wrappers_dir(root);
    let mut alias_modules: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    for (module, entry) in &prepared {
        for function in &entry.all_fns {
            if let Some(alias) = import_alias(&function.import_line) {
                alias_modules
                    .entry(alias)
                    .or_default()
                    .insert(module.clone());
            }
        }
    }
    let finish_started = std::time::Instant::now();
    let mut exported_cache: BTreeMap<String, Vec<Vec<String>>> = BTreeMap::new();
    for (module, entry) in &prepared {
        exported_cache.insert(
            module.clone(),
            entry
                .all_fns
                .iter()
                .map(|function| exported_fn_names(&function.wrapper_body))
                .collect(),
        );
    }
    let mut export_owners: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    for (module, names_by_fn) in &exported_cache {
        for names in names_by_fn {
            for name in names {
                export_owners
                    .entry(name.clone())
                    .or_default()
                    .insert(module.clone());
            }
        }
    }
    let mut reexports: BTreeMap<String, BTreeMap<Vec<String>, Vec<String>>> = BTreeMap::new();
    for (module, entry) in prepared.iter_mut() {
        let tag: String = module.split('_').map(capitalize).collect();
        let cached_names = exported_cache.get(module).cloned().unwrap_or_default();
        for (index, function) in entry.all_fns.iter_mut().enumerate() {
            let fn_names = cached_names.get(index).cloned().unwrap_or_default();
            for name in fn_names {
                if !export_owners
                    .get(&name)
                    .is_some_and(|owners| owners.len() > 1)
                {
                    continue;
                }
                let renamed = format!("{name}{tag}");
                function.wrapper_body = function.wrapper_body.replace(
                    &format!("export fn {name}("),
                    &format!("export fn {renamed}("),
                );
                reexports
                    .entry(module.clone())
                    .or_default()
                    .entry(function.module_path.clone())
                    .or_default()
                    .push(format!("{renamed} as {name}"));
            }
        }
    }
    timing_point(
        "layout wrappers finish prepass (exports/reexports)",
        finish_started,
    );
    let emit_started = std::time::Instant::now();
    let mut paths = BTreeMap::new();
    let mut generated: Vec<(PathBuf, String)> = Vec::new();
    let mut manifest: BTreeMap<String, (String, Vec<String>)> = BTreeMap::new();
    let entries: Vec<(String, PreparedModule)> = prepared.into_iter().collect();
    let snapshot = abi::AbiSnapshot {
        media_modules: std::sync::Arc::new(abi::media_modules_snapshot()),
        call_site_hints: std::sync::Arc::new(abi::call_site_hints_snapshot()),
        type_identities: std::sync::Arc::new(abi::type_identities_snapshot()),
        generated_roots: std::sync::Arc::new(abi::generated_roots_snapshot()),
        seeded_bitflags: abi::seeded_bitflags_snapshot(),
    };
    let workers = bridge_worker_count(
        crate::config::resolve::current().jobs().unwrap_or_else(|| {
            std::thread::available_parallelism()
                .map(|n| n.get())
                .unwrap_or(4)
        }),
        entries.len(),
    );
    let dir_ref = &dir;
    let alias_ref = &alias_modules;
    let reexports_ref = &reexports;
    let emit_results: Vec<(
        Vec<(PathBuf, String)>,
        Vec<(String, PathBuf)>,
        Vec<(String, (String, Vec<String>))>,
    )> = if workers > 1 {
        use rayon::prelude::*;
        match rayon::ThreadPoolBuilder::new().num_threads(workers).build() {
            Ok(pool) => pool.install(|| {
                let snapshot_ref = &snapshot;
                entries
                    .into_par_iter()
                    .map(|(module, entry)| {
                        abi::install_abi_snapshot(snapshot_ref);
                        emit_one_module(
                            dir_ref,
                            alias_ref,
                            reexports_ref,
                            native_trace,
                            module,
                            entry,
                        )
                    })
                    .collect()
            }),
            Err(_) => entries
                .into_iter()
                .map(|(module, entry)| {
                    emit_one_module(
                        dir_ref,
                        alias_ref,
                        reexports_ref,
                        native_trace,
                        module,
                        entry,
                    )
                })
                .collect(),
        }
    } else {
        entries
            .into_iter()
            .map(|(module, entry)| {
                emit_one_module(
                    dir_ref,
                    alias_ref,
                    reexports_ref,
                    native_trace,
                    module,
                    entry,
                )
            })
            .collect()
    };
    for (chunk_generated, paths_l, manifest_l) in emit_results {
        generated.extend(chunk_generated);
        for (key, value) in paths_l {
            paths.insert(key, value);
        }
        for (key, value) in manifest_l {
            manifest.insert(key, value);
        }
    }
    generated.push((
        PathBuf::from("_manifest.tsv"),
        manifest
            .into_iter()
            .map(|(module, (owner, types))| format!("{module}\t{owner}\t{}\n", types.join(",")))
            .collect(),
    ));
    timing_point("layout wrappers finish emit modules", emit_started);
    let stage_started = std::time::Instant::now();
    let digest = wrappers_digest(&generated);
    stage_generated(&generated, &digest, &[&dir, &stable_dir])?;
    timing_point(
        &format!(
            "layout wrappers finish digest+stage files={}",
            generated.len()
        ),
        stage_started,
    );
    for entries in registry.borrowed().values() {
        for entry in entries
            .values()
            .filter(|entry| entry.is_enum && entry.is_value)
        {
            preserved.insert(entry.name.clone());
        }
    }
    Ok((paths, digest, preserved.clone()))
}

pub fn c_exports(
    items: &BTreeMap<String, Vec<RustItem>>,
    traits: &BTreeMap<String, Vec<TraitDef>>,
    monomorphs: &BTreeMap<String, Vec<Vec<String>>>,
    used_symbols: Option<&BTreeSet<String>>,
) -> (String, Vec<String>, Vec<abi::UnsupportedItem>) {
    c_exports_with_promise(
        items,
        traits,
        monomorphs,
        used_symbols,
        false,
        false,
        None,
        &BTreeMap::new(),
        &BTreeMap::new(),
        &BTreeSet::new(),
    )
}

pub fn c_exports_with_promise(
    items: &BTreeMap<String, Vec<RustItem>>,
    traits: &BTreeMap<String, Vec<TraitDef>>,
    monomorphs: &BTreeMap<String, Vec<Vec<String>>>,
    used_symbols: Option<&BTreeSet<String>>,
    async_promise: bool,
    native_trace: bool,
    main_class: Option<&str>,
    externals: &BTreeMap<String, BTreeMap<String, String>>,
    constructors: &BTreeMap<String, crate::project::OpaqueConstructors>,
    media_modules: &BTreeSet<String>,
) -> (String, Vec<String>, Vec<abi::UnsupportedItem>) {
    c_exports_with_promise_methods(
        items,
        traits,
        monomorphs,
        used_symbols,
        async_promise,
        native_trace,
        main_class,
        externals,
        constructors,
        &BTreeMap::new(),
        media_modules,
        &BTreeMap::new(),
    )
}

#[derive(Clone, Default)]
struct AhoCorasick {
    edges: Vec<Vec<(u8, usize)>>,
    fail: Vec<usize>,
    output: Vec<Vec<usize>>,
}

impl AhoCorasick {
    fn transition(&self, state: usize, byte: u8) -> Option<usize> {
        self.edges[state]
            .binary_search_by_key(&byte, |(edge, _)| *edge)
            .ok()
            .map(|at| self.edges[state][at].1)
    }

    fn build(patterns: &[String]) -> Self {
        let mut ac = AhoCorasick {
            edges: vec![Vec::new()],
            fail: vec![0],
            output: vec![Vec::new()],
        };
        for (index, pattern) in patterns.iter().enumerate() {
            if pattern.is_empty() {
                continue;
            }
            let mut state = 0usize;
            for byte in pattern.bytes() {
                let child = match ac.transition(state, byte) {
                    Some(child) => child,
                    None => {
                        let child = ac.edges.len();
                        ac.edges.push(Vec::new());
                        ac.fail.push(0);
                        ac.output.push(Vec::new());
                        let at = ac.edges[state]
                            .binary_search_by_key(&byte, |(edge, _)| *edge)
                            .unwrap_or_else(|at| at);
                        ac.edges[state].insert(at, (byte, child));
                        child
                    }
                };
                state = child;
            }
            ac.output[state].push(index);
        }
        let mut queue: std::collections::VecDeque<usize> = std::collections::VecDeque::new();
        for (_, child) in ac.edges[0].clone() {
            ac.fail[child] = 0;
            queue.push_back(child);
        }
        while let Some(state) = queue.pop_front() {
            let fail_outputs = ac.output[ac.fail[state]].clone();
            ac.output[state].extend(fail_outputs);
            for (byte, child) in ac.edges[state].clone() {
                let mut fallback = ac.fail[state];
                while fallback != 0 && ac.transition(fallback, byte).is_none() {
                    fallback = ac.fail[fallback];
                }
                ac.fail[child] = ac.transition(fallback, byte).unwrap_or(0);
                queue.push_back(child);
            }
        }
        ac
    }

    fn present(&self, code: &str) -> BTreeSet<usize> {
        let mut found = BTreeSet::new();
        if self.edges.is_empty() {
            return found;
        }
        let mut state = 0usize;
        for byte in code.bytes() {
            while state != 0 && self.transition(state, byte).is_none() {
                state = self.fail[state];
            }
            state = self.transition(state, byte).unwrap_or(0);
            found.extend(self.output[state].iter().copied());
        }
        found
    }
}

fn build_routed_needles(
    routed_roots_by_module: &BTreeMap<String, BTreeSet<String>>,
    known_roots: &BTreeSet<String>,
) -> Vec<(String, String)> {
    let mut out = Vec::new();
    for (module, routed_roots) in routed_roots_by_module {
        for root in known_roots {
            if root == module
                || matches!(
                    root.as_str(),
                    "std" | "core" | "alloc" | "crate" | "self" | "Self"
                )
            {
                continue;
            }
            if routed_roots.contains(root) {
                continue;
            }
            out.push((module.clone(), root.clone()));
        }
    }
    out
}

#[derive(Clone)]
struct FullSurfaceRules {
    generic_paths: BTreeSet<String>,
    enum_variants: BTreeMap<String, BTreeSet<String>>,
    assoc_names: BTreeMap<String, BTreeSet<String>>,
    default_impls: BTreeSet<String>,
    default_impl_paths_available: bool,
    generic_bounds: BTreeMap<String, (usize, Vec<Vec<String>>)>,
    fn_bounds: BTreeMap<String, (usize, Vec<Vec<String>>)>,
    struct_fields_by_path: BTreeMap<String, BTreeSet<String>>,
    trait_paths: BTreeSet<String>,
    trait_names: BTreeSet<String>,
    generic_trait_leaves: BTreeSet<String>,
    private_segments: BTreeSet<(String, String)>,
    known_roots: BTreeSet<String>,
    routed_roots_by_module: BTreeMap<String, BTreeSet<String>>,
    declared_roots: BTreeSet<String>,
    defined_impls: BTreeSet<String>,
    type_paths_by_leaf: BTreeMap<String, BTreeSet<String>>,
    fn_any_bounds: BTreeMap<String, Vec<String>>,
    fn_names: BTreeSet<String>,
    generic_leaves: BTreeSet<String>,
    impl_traits_by_leaf: BTreeMap<String, BTreeSet<String>>,
    blanket_traits: BTreeSet<String>,
    string_blanket_traits: BTreeSet<String>,
    struct_field_types: BTreeMap<String, BTreeSet<String>>,
    method_param_leaves: BTreeMap<(String, String), BTreeSet<(Vec<String>, Vec<Vec<String>>)>>,
    enum_variant_payload_leaf: BTreeMap<(String, String), String>,
    literal_field_expected_leaf: BTreeMap<String, String>,
    canonical_paths: BTreeMap<String, String>,
    method_return_types: BTreeMap<(String, String), ValType>,
    struct_field_val_types: BTreeMap<String, ValType>,
    enum_variant_payload_types: BTreeMap<(String, String), ValType>,
    enum_variant_field_types: BTreeMap<(String, String, String), ValType>,
    known_enum_paths: BTreeSet<String>,
    accessors_by_path: BTreeMap<String, BTreeSet<String>>,
    call_site_hints: BTreeMap<String, BTreeSet<Vec<String>>>,
    canonical_path_values: BTreeSet<String>,
    accessor_owner_by_leaf_method: BTreeMap<(String, String), String>,
    generic_path_ac: AhoCorasick,
    generic_bound_ac: AhoCorasick,
    fn_any_bound_ac: AhoCorasick,
    fn_bound_ac: AhoCorasick,
    enum_variant_ac: AhoCorasick,
    generic_leaf_ac: AhoCorasick,
    routed_needles: Vec<(String, String)>,
    routed_ac: AhoCorasick,
}

impl FullSurfaceRules {
    fn refresh_routed(&mut self) {
        self.routed_needles = build_routed_needles(&self.routed_roots_by_module, &self.known_roots);
        let needles: Vec<String> = self
            .routed_needles
            .iter()
            .map(|(module, root)| format!("crate::{module}::{root}::"))
            .collect();
        self.routed_ac = AhoCorasick::build(&needles);
    }
}

fn param_type_leaf(ty: &docs::RnxTy) -> String {
    match ty {
        docs::RnxTy::Str => "str".to_string(),
        docs::RnxTy::Named { path, .. } => path.last().cloned().unwrap_or_default(),
        docs::RnxTy::Ref { inner, .. } | docs::RnxTy::Ptr { inner, .. } => param_type_leaf(inner),
        docs::RnxTy::Option(inner)
        | docs::RnxTy::Vec(inner)
        | docs::RnxTy::Slice(inner)
        | docs::RnxTy::Future(inner)
        | docs::RnxTy::Iterator(inner) => param_type_leaf(inner),
        docs::RnxTy::Result(ok, _) => param_type_leaf(ok),
        docs::RnxTy::ImplTrait { target, .. } => param_type_leaf(target),
        docs::RnxTy::Assoc { name, .. } => name.clone(),
        docs::RnxTy::Array(inner, _) => param_type_leaf(inner),
        _ => String::new(),
    }
}

fn paren_stack_before(code: &str, upto: usize) -> Vec<usize> {
    let bytes = code.as_bytes();
    let mut stack: Vec<usize> = Vec::new();
    let mut index = 0usize;
    let mut in_string = false;
    let mut escaped = false;
    while index < upto && index < bytes.len() {
        let ch = bytes[index] as char;
        if in_string {
            if escaped {
                escaped = false;
            } else if ch == '\\' {
                escaped = true;
            } else if ch == '"' {
                in_string = false;
            }
        } else if ch == '"' {
            in_string = true;
        } else if ch == '(' {
            stack.push(index);
        } else if ch == ')' {
            stack.pop();
        }
        index += 1;
    }
    stack
}

fn type_result_paths(ty: &docs::RnxTy) -> (BTreeSet<String>, BTreeSet<String>) {
    match ty {
        docs::RnxTy::Named { path, args } => {
            let joined = path.join("::");
            let leaf = path.last().cloned().unwrap_or_default();
            if matches!(leaf.as_str(), "Iterator" | "Vec" | "IntoIterator") {
                if let Some(first) = args.first() {
                    let (inner, _) = type_result_paths(first);
                    return (inner.clone(), inner);
                }
            }
            if path.is_empty() {
                (BTreeSet::new(), BTreeSet::new())
            } else {
                (BTreeSet::from([joined]), BTreeSet::new())
            }
        }
        docs::RnxTy::Iterator(inner)
        | docs::RnxTy::Vec(inner)
        | docs::RnxTy::Slice(inner)
        | docs::RnxTy::Future(inner) => {
            let (inner_paths, _) = type_result_paths(inner);
            (inner_paths.clone(), inner_paths)
        }
        docs::RnxTy::Option(inner) => (type_result_paths(inner).0, BTreeSet::new()),
        docs::RnxTy::Result(ok, _) => type_result_paths(ok),
        docs::RnxTy::Ref { inner, .. } | docs::RnxTy::Ptr { inner, .. } => type_result_paths(inner),
        docs::RnxTy::Array(inner, _) => {
            let (inner_paths, _) = type_result_paths(inner);
            (inner_paths.clone(), inner_paths)
        }
        docs::RnxTy::Tuple(items) => items.first().map(type_result_paths).unwrap_or_default(),
        docs::RnxTy::Assoc { self_ty, .. } => type_result_paths(self_ty),
        docs::RnxTy::ImplTrait { target, .. } => type_result_paths(target),
        _ => (BTreeSet::new(), BTreeSet::new()),
    }
}

fn collapse_repeated_path_segments(path: &str) -> String {
    let mut segments: Vec<&str> = Vec::new();
    for segment in path.split("::") {
        if segments.last() != Some(&segment) {
            segments.push(segment);
        }
    }
    segments.join("::")
}

fn normalize_type_path(path: &str) -> String {
    let trimmed = path.trim().trim_start_matches(':');
    let no_generics = match trimmed.find('<') {
        Some(at) => &trimmed[..at],
        None => trimmed,
    };
    let no_crate = no_generics.strip_prefix("crate::").unwrap_or(no_generics);
    no_crate.trim().trim_end_matches(':').to_string()
}

fn type_path_leaf(path: &str) -> String {
    normalize_type_path(path)
        .rsplit("::")
        .next()
        .unwrap_or("")
        .to_string()
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum ValType {
    Nominal { path: String, args: Vec<ValType> },
    Ref(Box<ValType>),
    Ptr(Box<ValType>),
    Vec(Box<ValType>),
    Slice(Box<ValType>),
    Option(Box<ValType>),
    Result(Box<ValType>, Box<ValType>),
    Iter(Box<ValType>),
    Tuple(Vec<ValType>),
    Primitive(String),
    Unknown,
}

fn merge_types(known: &ValType, fallback: &ValType) -> ValType {
    match (known, fallback) {
        (ValType::Unknown, other) => other.clone(),
        (ValType::Vec(a), ValType::Vec(b)) => ValType::Vec(Box::new(merge_types(a, b))),
        (ValType::Slice(a), ValType::Slice(b)) => ValType::Slice(Box::new(merge_types(a, b))),
        (ValType::Option(a), ValType::Option(b)) => ValType::Option(Box::new(merge_types(a, b))),
        (ValType::Result(a1, a2), ValType::Result(b1, b2)) => {
            ValType::Result(Box::new(merge_types(a1, b1)), Box::new(merge_types(a2, b2)))
        }
        (ValType::Iter(a), ValType::Iter(b)) => ValType::Iter(Box::new(merge_types(a, b))),
        (ValType::Ref(a), ValType::Ref(b)) => ValType::Ref(Box::new(merge_types(a, b))),
        (ValType::Ptr(a), ValType::Ptr(b)) => ValType::Ptr(Box::new(merge_types(a, b))),
        (ValType::Tuple(a), ValType::Tuple(b)) if a.len() == b.len() => ValType::Tuple(
            a.iter()
                .zip(b.iter())
                .map(|(x, y)| merge_types(x, y))
                .collect(),
        ),
        (other, _) => other.clone(),
    }
}

fn rnx_primitive(ty: &RnxTy) -> Option<&'static str> {
    match ty {
        RnxTy::I8 => Some("i8"),
        RnxTy::I16 => Some("i16"),
        RnxTy::I32 => Some("i32"),
        RnxTy::I64 => Some("i64"),
        RnxTy::Isize => Some("isize"),
        RnxTy::U8 => Some("u8"),
        RnxTy::U16 => Some("u16"),
        RnxTy::U32 => Some("u32"),
        RnxTy::U64 => Some("u64"),
        RnxTy::Usize => Some("usize"),
        RnxTy::Bool => Some("bool"),
        RnxTy::F32 => Some("f32"),
        RnxTy::F64 => Some("f64"),
        RnxTy::Char => Some("char"),
        RnxTy::Str => Some("str"),
        _ => None,
    }
}

fn val_type_from_rnx(ty: &RnxTy, canon: &BTreeMap<String, String>) -> ValType {
    match ty {
        RnxTy::Named { path, args } => {
            let joined = path.join("::");
            let canonical = canon.get(&joined).cloned().unwrap_or(joined);
            let vals: Vec<ValType> = args
                .iter()
                .map(|arg| val_type_from_rnx(arg, canon))
                .collect();
            match canonical.as_str() {
                "Vec" | "std::vec::Vec" | "alloc::vec::Vec" => {
                    ValType::Vec(Box::new(vals.first().cloned().unwrap_or(ValType::Unknown)))
                }
                "Option" | "std::option::Option" | "core::option::Option" => {
                    ValType::Option(Box::new(vals.first().cloned().unwrap_or(ValType::Unknown)))
                }
                "Result" | "std::result::Result" | "core::result::Result" => ValType::Result(
                    Box::new(vals.first().cloned().unwrap_or(ValType::Unknown)),
                    Box::new(vals.get(1).cloned().unwrap_or(ValType::Unknown)),
                ),
                "Iterator" | "core::iter::Iterator" | "std::iter::Iterator" => {
                    ValType::Iter(Box::new(vals.first().cloned().unwrap_or(ValType::Unknown)))
                }
                _ => ValType::Nominal {
                    path: canonical,
                    args: vals,
                },
            }
        }
        RnxTy::Ref { inner, .. } => ValType::Ref(Box::new(val_type_from_rnx(inner, canon))),
        RnxTy::Ptr { inner, .. } => ValType::Ptr(Box::new(val_type_from_rnx(inner, canon))),
        RnxTy::Vec(inner) => ValType::Vec(Box::new(val_type_from_rnx(inner, canon))),
        RnxTy::Slice(inner) => ValType::Slice(Box::new(val_type_from_rnx(inner, canon))),
        RnxTy::Option(inner) => ValType::Option(Box::new(val_type_from_rnx(inner, canon))),
        RnxTy::Result(ok, err) => ValType::Result(
            Box::new(val_type_from_rnx(ok, canon)),
            Box::new(val_type_from_rnx(err, canon)),
        ),
        RnxTy::Tuple(items) => ValType::Tuple(
            items
                .iter()
                .map(|item| val_type_from_rnx(item, canon))
                .collect(),
        ),
        RnxTy::Iterator(inner) => ValType::Iter(Box::new(val_type_from_rnx(inner, canon))),
        RnxTy::ImplTrait { target, .. } => val_type_from_rnx(target, canon),
        RnxTy::Assoc { name, .. } => ValType::Nominal {
            path: name.clone(),
            args: Vec::new(),
        },
        other => rnx_primitive(other)
            .map(|name| ValType::Primitive(name.to_string()))
            .unwrap_or(ValType::Unknown),
    }
}

fn bounds_by_param(item: &RustItem) -> BTreeMap<String, Vec<String>> {
    let mut out: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for (param, traits) in &item.trait_bounds {
        out.entry(param.clone())
            .or_default()
            .extend(traits.iter().cloned());
    }
    for (param, traits) in &item.impl_bounds {
        out.entry(param.clone())
            .or_default()
            .extend(traits.iter().cloned());
    }
    for traits in out.values_mut() {
        traits.sort();
        traits.dedup();
    }
    out
}

fn validator_path_candidates(item: &RustItem, module: &str) -> Vec<Vec<String>> {
    let def: Vec<String> = item
        .rust_def_path
        .iter()
        .filter(|part| part.as_str() != docs::EXTERNAL_PREFIX)
        .cloned()
        .collect();
    let mut candidates = vec![def.clone(), item.routed_path.clone()];
    let clean_path: Vec<String> = item
        .path
        .iter()
        .filter(|part| part.as_str() != docs::EXTERNAL_PREFIX)
        .cloned()
        .collect();
    let module_root = module.split('/').next().unwrap_or(module);
    candidates.push(vec![module_root.to_string(), item.name.clone()]);
    if !clean_path.is_empty() {
        if def.first().is_some_and(|first| first != &clean_path[0]) {
            let mut with_def_root = vec![def[0].clone()];
            with_def_root.extend(clean_path.iter().cloned());
            candidates.push(with_def_root);
        }
        if clean_path
            .first()
            .is_some_and(|first| first.as_str() != module_root)
            && (docs::item_external_crate(item).is_none() || clean_path.len() < 2)
        {
            let mut with_module = vec![module_root.to_string()];
            with_module.extend(clean_path.iter().cloned());
            candidates.push(with_module);
        }
    }
    if def.len() >= 2
        && def
            .first()
            .is_some_and(|first| first.as_str() != module_root)
    {
        let mut with_module = def.clone();
        with_module.insert(0, module_root.to_string());
        candidates.push(with_module);
    }
    candidates
        .into_iter()
        .map(|candidate| {
            crate::rustdep::abi::public_rust_path(candidate.join("::"))
                .split("::")
                .filter(|part| !part.is_empty())
                .map(str::to_string)
                .collect()
        })
        .collect()
}

fn ty_has_impl_trait(ty: &docs::RnxTy) -> bool {
    match ty {
        docs::RnxTy::ImplTrait { .. } => true,
        docs::RnxTy::Named { args, .. } => args.iter().any(ty_has_impl_trait),
        docs::RnxTy::Ref { inner, .. } | docs::RnxTy::Ptr { inner, .. } => ty_has_impl_trait(inner),
        docs::RnxTy::Option(inner)
        | docs::RnxTy::Vec(inner)
        | docs::RnxTy::Slice(inner)
        | docs::RnxTy::Future(inner)
        | docs::RnxTy::Iterator(inner)
        | docs::RnxTy::Array(inner, _) => ty_has_impl_trait(inner),
        docs::RnxTy::Result(ok, err) => ty_has_impl_trait(ok) || ty_has_impl_trait(err),
        docs::RnxTy::Tuple(items) => items.iter().any(ty_has_impl_trait),
        docs::RnxTy::Callback { inputs, output, .. } => {
            inputs.iter().any(ty_has_impl_trait)
                || output.as_ref().is_some_and(|ty| ty_has_impl_trait(ty))
        }
        docs::RnxTy::Assoc {
            self_ty,
            trait_path,
            trait_args,
            args,
            ..
        } => {
            matches!(trait_path.last().map(String::as_str), Some("Into" | "From"))
                || ty_has_impl_trait(self_ty)
                || trait_args.iter().any(ty_has_impl_trait)
                || args.iter().any(ty_has_impl_trait)
        }
        _ => false,
    }
}

fn shape_type_params(item: &RustItem) -> Vec<String> {
    match &item.shape {
        Some(docs::TypeShape::Struct { type_params, .. }) => type_params.clone(),
        Some(docs::TypeShape::Enum { type_params, .. }) => type_params.clone(),
        _ => Vec::new(),
    }
}

fn full_surface_rules(
    items: &BTreeMap<String, Vec<RustItem>>,
    traits: &BTreeMap<String, Vec<TraitDef>>,
    defined_impls: BTreeSet<String>,
) -> FullSurfaceRules {
    let mut generic_paths: BTreeSet<String> = BTreeSet::new();
    let mut accessor_pairs: Vec<(String, String)> = Vec::new();
    let mut fn_names: BTreeSet<String> = BTreeSet::new();
    let mut impl_traits_by_leaf: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    let mut enum_variants: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    let mut assoc_names: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    let mut default_impls: BTreeSet<String> = BTreeSet::new();
    let mut generic_bounds: BTreeMap<String, (usize, Vec<Vec<String>>)> = BTreeMap::new();
    let mut fn_bounds: BTreeMap<String, (usize, Vec<Vec<String>>)> = BTreeMap::new();
    let mut fn_any_bounds: BTreeMap<String, Vec<String>> = BTreeMap::new();
    let mut struct_fields: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    let mut struct_fields_by_path: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    let mut struct_field_types: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    let mut struct_field_rnx_types: BTreeMap<String, RnxTy> = BTreeMap::new();
    let mut enum_payload_rnx_types: BTreeMap<(String, String), RnxTy> = BTreeMap::new();
    let mut enum_field_rnx_types: BTreeMap<(String, String, String), RnxTy> = BTreeMap::new();
    let mut method_param_leaves: BTreeMap<
        (String, String),
        BTreeSet<(Vec<String>, Vec<Vec<String>>)>,
    > = BTreeMap::new();
    let mut literal_field_expected_leaf: BTreeMap<String, String> = BTreeMap::new();
    let mut enum_variant_payload_leaf: BTreeMap<(String, String), String> = BTreeMap::new();
    let has_path_defaults = items.values().flatten().any(|item| !item.default_impl_paths.is_empty());
    if has_path_defaults {
        for item in items.values().flatten() {
            default_impls.extend(item.default_impl_paths.iter().cloned());
        }
    }
    let mut owner_param_bounds: BTreeMap<(String, String), BTreeSet<String>> = BTreeMap::new();
    let mut trait_paths: BTreeSet<String> = BTreeSet::new();
    let mut trait_names: BTreeSet<String> = BTreeSet::new();
    let mut generic_trait_leaves: BTreeSet<String> = BTreeSet::new();
    let mut private_segments: BTreeSet<(String, String)> = BTreeSet::from([
        ("core".to_string(), "adapters".to_string()),
        ("core".to_string(), "sources".to_string()),
        ("alloc".to_string(), "into_iter".to_string()),
        ("std".to_string(), "adapters".to_string()),
        ("std".to_string(), "sources".to_string()),
        ("std".to_string(), "into_iter".to_string()),
    ]);
    let mut known_roots: BTreeSet<String> = [
        "std".to_string(),
        "core".to_string(),
        "alloc".to_string(),
        "crate".to_string(),
        "self".to_string(),
        "Self".to_string(),
    ]
    .into_iter()
    .collect();
    let mut routed_roots_by_module: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    for trait_defs in traits.values() {
        for def in trait_defs {
            trait_names.insert(def.name.clone());
            if !def.type_params.is_empty()
                && def.type_param_defaults.iter().any(|default| {
                    matches!(default, None | Some(RnxTy::Unsupported(_)))
                })
            {
                generic_trait_leaves.insert(def.name.clone());
            }
            if def.path.len() >= 2 {
                let joined = def.path.join("::");
                trait_paths.insert(joined.clone());
                trait_paths.insert(format!("crate::{joined}"));
            }
            if !def.rust_path.is_empty() {
                trait_paths.insert(def.rust_path.clone());
            }
        }
    }
    let mut public_segment_pairs: BTreeSet<(String, String)> = BTreeSet::new();
    for item in items.values().flatten() {
        for path in [&item.path, &item.routed_path] {
            for window in path.windows(2) {
                public_segment_pairs.insert((window[0].clone(), window[1].clone()));
            }
        }
        if item.kind == docs::RustItemKind::Module {
            for path in [&item.path, &item.routed_path] {
                if let Some(root) = path.first() {
                    for segment in path.iter().skip(1) {
                        public_segment_pairs.insert((root.clone(), segment.clone()));
                    }
                }
            }
        }
    }
    for (module, module_items) in items.iter() {
        known_roots.insert(module.split('/').next().unwrap_or(module).to_string());
        routed_roots_by_module.entry(module.clone()).or_default();
        for item in module_items {
            if let Some(trait_path) = &item.impl_trait {
                if let Some(leaf) = trait_path.rsplit("::").next() {
                    trait_names.insert(leaf.to_string());
                }
            }
            if item.routed_path.len() > 2 && item.routed_path[0] == *module {
                routed_roots_by_module
                    .entry(module.clone())
                    .or_default()
                    .insert(item.routed_path[1].clone());
            }
            let def: Vec<String> = item
                .rust_def_path
                .iter()
                .filter(|part| part.as_str() != docs::EXTERNAL_PREFIX)
                .cloned()
                .collect();
            if let Some(root) = def.first() {
                if item.rust_def_path.first().map(String::as_str) == Some(docs::EXTERNAL_PREFIX) {
                    known_roots.insert(root.clone());
                }
            }
            if item.kind == docs::RustItemKind::Trait && item.owner.is_none() {
                trait_names.insert(item.name.clone());
                for candidate in validator_path_candidates(item, module) {
                    if candidate.len() >= 2 {
                        let joined = candidate.join("::");
                        trait_paths.insert(joined.clone());
                        trait_paths.insert(format!("crate::{joined}"));
                    }
                }
                if def.len() >= 2 {
                    let joined = def.join("::");
                    trait_paths.insert(joined.clone());
                    trait_paths.insert(format!("crate::{joined}"));
                }
            }
            if def.len() > 2 {
                let public_segments: BTreeSet<&str> = item
                    .routed_path
                    .iter()
                    .map(String::as_str)
                    .chain(item.path.iter().map(String::as_str))
                    .collect();
                for segment in &def[1..def.len() - 1] {
                    if !public_segments.contains(segment.as_str())
                        && !public_segment_pairs.contains(&(def[0].clone(), segment.clone()))
                    {
                        private_segments.insert((def[0].clone(), segment.clone()));
                    }
                }
            }
        }
    }
    for module_items in items.values() {
        for item in module_items {
            if let Some(owner) = &item.owner {
                for (param, traits) in bounds_by_param(item) {
                    owner_param_bounds
                        .entry((owner.clone(), param))
                        .or_default()
                        .extend(traits);
                }
            }
        }
    }
    for (module, module_items) in items.iter() {
        for item in module_items {
            if item.owner.is_none() {
                if let Some(docs::TypeShape::Enum { variants, .. }) = &item.shape {
                    enum_variants
                        .entry(item.name.clone())
                        .or_default()
                        .extend(variants.iter().map(|(name, _)| name.clone()));
                    for (variant_name, payloads) in variants {
                        if payloads.len() == 1 {
                            let leaf = param_type_leaf(&payloads[0]);
                            if !leaf.is_empty() {
                                enum_variant_payload_leaf
                                    .insert((item.name.clone(), variant_name.clone()), leaf);
                                enum_payload_rnx_types.insert(
                                    (item.name.clone(), variant_name.clone()),
                                    payloads[0].clone(),
                                );
                            }
                        }
                    }
                    if let Some(docs::TypeShape::Enum {
                        variants,
                        field_names,
                        ..
                    }) = &item.shape
                    {
                        for (variant_name, payloads) in variants {
                            if let Some(names) = field_names.get(variant_name) {
                                for (field_index, field_name) in names.iter().enumerate() {
                                    let Some(field_ty) = payloads.get(field_index) else {
                                        continue;
                                    };
                                    enum_field_rnx_types.insert(
                                        (
                                            item.name.clone(),
                                            variant_name.clone(),
                                            field_name.clone(),
                                        ),
                                        field_ty.clone(),
                                    );
                                    let leaf = param_type_leaf(field_ty);
                                    if leaf.is_empty() {
                                        continue;
                                    }
                                    for candidate in validator_path_candidates(item, module) {
                                        if candidate.len() >= 2 {
                                            let joined = candidate.join("::");
                                            for key in [joined.clone(), format!("crate::{joined}")]
                                            {
                                                literal_field_expected_leaf.insert(
                                                    format!("{key}::{variant_name}::{field_name}"),
                                                    leaf.clone(),
                                                );
                                            }
                                        }
                                    }
                                    let leaf_key =
                                        format!("{}::{variant_name}::{field_name}", item.name);
                                    match literal_field_expected_leaf.get(&leaf_key) {
                                        Some(existing) if existing != &leaf => {
                                            literal_field_expected_leaf
                                                .insert(leaf_key, "?".to_string());
                                        }
                                        Some(_) => {}
                                        None => {
                                            literal_field_expected_leaf
                                                .insert(leaf_key, leaf.clone());
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
                if let Some(docs::TypeShape::Struct {
                    fields, all_public, ..
                }) = &item.shape
                {
                    struct_fields
                        .entry(item.name.clone())
                        .or_default()
                        .extend(fields.iter().map(|(name, _)| name.clone()));
                    let public_fields: Vec<&(String, RnxTy)> = if *all_public {
                        fields.iter().collect()
                    } else {
                        Vec::new()
                    };
                    for candidate in validator_path_candidates(item, module) {
                        if candidate.len() >= 2 {
                            let joined = candidate.join("::");
                            for key in [joined.clone(), format!("crate::{joined}")] {
                                struct_fields_by_path
                                    .entry(key.clone())
                                    .or_default()
                                    .extend(public_fields.iter().map(|(name, _)| name.clone()));
                                for (field_name, field_ty) in public_fields.iter().copied() {
                                    struct_field_rnx_types
                                        .insert(format!("{key}::{field_name}"), field_ty.clone());
                                    let (field_paths, _) = type_result_paths(field_ty);
                                    if !field_paths.is_empty() {
                                        struct_field_types
                                            .entry(format!("{key}::{field_name}"))
                                            .or_default()
                                            .extend(
                                                field_paths.iter().map(|p| normalize_type_path(p)),
                                            );
                                    }
                                    let expected_leaf = param_type_leaf(field_ty);
                                    if !expected_leaf.is_empty() {
                                        literal_field_expected_leaf.insert(
                                            format!("{key}::{field_name}"),
                                            expected_leaf.clone(),
                                        );
                                        let leaf_key = format!("{}::{field_name}", item.name);
                                        match literal_field_expected_leaf.get(&leaf_key) {
                                            Some(existing) if existing != &expected_leaf => {
                                                literal_field_expected_leaf
                                                    .insert(leaf_key, "?".to_string());
                                            }
                                            Some(_) => {}
                                            None => {
                                                literal_field_expected_leaf
                                                    .insert(leaf_key, expected_leaf);
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
                let mut shape_params = shape_type_params(item);
                if shape_params.is_empty() {
                    shape_params = item
                        .type_params
                        .iter()
                        .filter(|param| !param.starts_with('\''))
                        .cloned()
                        .collect();
                }
                let generic = !shape_params.is_empty();
                if generic
                    && matches!(
                        item.shape,
                        Some(docs::TypeShape::Struct { .. }) | Some(docs::TypeShape::Enum { .. })
                    )
                {
                    let own_bounds = bounds_by_param(item);
                    let ordered_bounds: Vec<Vec<String>> = shape_params
                        .iter()
                        .map(|param| {
                            let mut traits: BTreeSet<String> = own_bounds
                                .get(param)
                                .cloned()
                                .unwrap_or_default()
                                .into_iter()
                                .collect();
                            if let Some(extra) =
                                owner_param_bounds.get(&(item.name.clone(), param.clone()))
                            {
                                traits.extend(extra.iter().cloned());
                            }
                            traits.into_iter().collect()
                        })
                        .collect();
                    for candidate in validator_path_candidates(item, module) {
                        if candidate.len() >= 2 {
                            let joined = candidate.join("::");
                            generic_paths.insert(joined.clone());
                            generic_paths.insert(format!("crate::{joined}"));
                            generic_bounds.insert(
                                joined.clone(),
                                (item.generic_lifetimes, ordered_bounds.clone()),
                            );
                            generic_bounds.insert(
                                format!("crate::{joined}"),
                                (item.generic_lifetimes, ordered_bounds.clone()),
                            );
                        }
                    }
                }
            }
            let turbofish_params: &[String] = if item.owner.is_some() {
                &item.fn_type_params
            } else {
                &item.type_params
            };
            if !turbofish_params.is_empty() {
                let own_bounds = bounds_by_param(item);
                let ordered: Vec<Vec<String>> = turbofish_params
                    .iter()
                    .map(|param| own_bounds.get(param).cloned().unwrap_or_default())
                    .collect();
                fn_bounds.insert(item.name.clone(), (item.generic_lifetimes, ordered));
            }
            {
                let mut any_bounds: Vec<String> =
                    bounds_by_param(item).into_values().flatten().collect();
                if item.typed_signature.as_ref().is_some_and(|sig| {
                    sig.params.iter().any(|(_, ty)| ty_has_impl_trait(ty))
                        || sig.result.as_ref().is_some_and(|ty| ty_has_impl_trait(ty))
                }) {
                    any_bounds.push("Into".to_string());
                }
                if item
                    .signature
                    .as_deref()
                    .is_some_and(|sig| sig.contains("impl "))
                {
                    any_bounds.push("Into".to_string());
                }
                if !any_bounds.is_empty() {
                    let entry = fn_any_bounds.entry(item.name.clone()).or_default();
                    for bound in any_bounds {
                        if !entry.contains(&bound) {
                            entry.push(bound);
                        }
                    }
                }
                if item.is_generic {
                    let any_bounds: Vec<String> =
                        bounds_by_param(item).into_values().flatten().collect();
                    if !any_bounds.is_empty() {
                        fn_any_bounds.entry(item.name.clone()).or_insert(any_bounds);
                    }
                }
            }
            if let Some(owner) = &item.owner {
                if let Some(sig) = &item.typed_signature {
                    let param_leaves: Vec<String> = sig
                        .params
                        .iter()
                        .map(|(_, ty)| param_type_leaf(ty))
                        .collect();
                    let param_bounds_map = bounds_by_param(item);
                    let mut param_bounds: Vec<Vec<String>> = sig
                        .params
                        .iter()
                        .map(|(param_name, ty)| {
                            let leaf = param_type_leaf(ty);
                            param_bounds_map
                                .get(param_name)
                                .or_else(|| param_bounds_map.get(&leaf))
                                .cloned()
                                .unwrap_or_default()
                        })
                        .collect();
                    for ((bound_param, bound_trait), _) in &item.trait_bound_args {
                        if let Some(param_index) = sig.params.iter().position(|(param_name, ty)| {
                            param_name == bound_param || param_type_leaf(ty) == *bound_param
                        }) {
                            if !param_bounds[param_index].contains(bound_trait) {
                                param_bounds[param_index].push(bound_trait.clone());
                            }
                        }
                    }
                    if let Some(sig_text) = &item.signature {
                        for (param_index, (param_name, _)) in sig.params.iter().enumerate() {
                            if !param_bounds[param_index].is_empty() || param_name.len() != 1 {
                                continue;
                            }
                            let needle = format!("{param_name}:");
                            let mut search_sig = 0usize;
                            while let Some(found) = sig_text[search_sig..].find(&needle) {
                                let at = search_sig + found;
                                let before_ok = at == 0 || {
                                    let ch = sig_text.as_bytes()[at - 1] as char;
                                    ch.is_whitespace() || matches!(ch, '<' | '(' | ',')
                                };
                                if !before_ok {
                                    search_sig = at + needle.len();
                                    continue;
                                }
                                let rest = &sig_text[at + needle.len()..];
                                let mut traits: Vec<String> = Vec::new();
                                let mut depth = 0i32;
                                let mut segment = String::new();
                                let mut flush = |segment: &mut String, traits: &mut Vec<String>| {
                                    let trimmed = segment.trim();
                                    let token = trimmed
                                        .split(|ch: char| {
                                            !(ch.is_ascii_alphanumeric() || ch == '_' || ch == ':')
                                        })
                                        .next()
                                        .unwrap_or("");
                                    if !token.is_empty() {
                                        traits.push(token.to_string());
                                    }
                                    segment.clear();
                                };
                                for ch in rest.chars() {
                                    match ch {
                                        '<' => {
                                            depth += 1;
                                            segment.push(ch);
                                        }
                                        '>' => {
                                            if depth == 0 {
                                                break;
                                            }
                                            depth -= 1;
                                            segment.push(ch);
                                        }
                                        '+' if depth == 0 => flush(&mut segment, &mut traits),
                                        ',' | ')' if depth == 0 => break,
                                        _ => segment.push(ch),
                                    }
                                }
                                flush(&mut segment, &mut traits);
                                if !traits.is_empty() {
                                    param_bounds[param_index] = traits;
                                }
                                break;
                            }
                        }
                    }
                    if param_leaves.iter().any(|leaf| !leaf.is_empty()) {
                        method_param_leaves
                            .entry((type_path_leaf(owner), item.name.clone()))
                            .or_default()
                            .insert((param_leaves, param_bounds));
                    }
                }
                assoc_names
                    .entry(owner.clone())
                    .or_default()
                    .insert(item.name.clone());
                let self_only = item
                    .typed_signature
                    .as_ref()
                    .is_some_and(|sig| sig.params.len() == 1 && sig.params[0].0 == "self");
                if self_only {
                    accessor_pairs.push((owner.clone(), item.name.clone()));
                }
            }
            if item.owner.is_none() && item.kind == docs::RustItemKind::Function {
                fn_names.insert(item.name.clone());
                if let Some(last) = item.path.last() {
                    fn_names.insert(last.clone());
                }
                if let Some(last) = item.routed_path.last() {
                    fn_names.insert(last.clone());
                }
            }
            for (trait_name, ty) in item.trait_impls.iter() {
                if trait_name.rsplit("::").next() == Some("Default") && !has_path_defaults {
                    default_impls.insert(ty.rsplit("::").next().unwrap_or(ty).to_string());
                }
                let leaf = ty
                    .rsplit("::")
                    .next()
                    .unwrap_or(ty)
                    .split('<')
                    .next()
                    .unwrap_or(ty)
                    .to_string();
                impl_traits_by_leaf.entry(leaf).or_default().insert(
                    trait_name
                        .rsplit("::")
                        .next()
                        .unwrap_or(trait_name)
                        .to_string(),
                );
            }
        }
    }
    accessor_pairs.retain(|(owner, method)| {
        !struct_fields
            .get(owner)
            .is_some_and(|fields| fields.contains(method))
    });
    accessor_pairs.sort();
    accessor_pairs.dedup();
    let mut canonical_paths: BTreeMap<String, String> = BTreeMap::new();
    let mut canonical_leaf_paths: BTreeMap<String, String> = BTreeMap::new();
    for (module, module_items) in items.iter() {
        for item in module_items {
            if item.owner.is_some()
                || !matches!(
                    item.kind,
                    docs::RustItemKind::Struct
                        | docs::RustItemKind::Enum
                        | docs::RustItemKind::TypeAlias
                )
            {
                continue;
            }
            let def: Vec<String> = item
                .rust_def_path
                .iter()
                .filter(|part| part.as_str() != docs::EXTERNAL_PREFIX)
                .cloned()
                .collect();
            let canonical = if item.kind == docs::RustItemKind::TypeAlias {
                item.alias_target
                    .as_deref()
                    .map(normalize_type_path)
                    .filter(|path| !path.is_empty())
                    .unwrap_or_else(|| def.join("::"))
            } else {
                def.join("::")
            };
            if canonical.is_empty() {
                continue;
            }
            canonical_leaf_paths
                .entry(item.name.clone())
                .or_insert_with(|| canonical.clone());
            for candidate in validator_path_candidates(item, module) {
                if candidate.len() >= 2 {
                    canonical_paths
                        .entry(candidate.join("::"))
                        .or_insert_with(|| canonical.clone());
                }
            }
            if item.kind == docs::RustItemKind::TypeAlias {
                canonical_paths
                    .entry(canonical.clone())
                    .or_insert_with(|| canonical.clone());
            }
        }
    }
    let mut method_return_types: BTreeMap<(String, String), ValType> = BTreeMap::new();
    for module_items in items.values() {
        for item in module_items {
            let (Some(owner), Some(sig)) = (&item.owner, &item.typed_signature) else {
                continue;
            };
            let Some(result) = &sig.result else { continue };
            let owner_path = canonical_leaf_paths
                .get(owner)
                .cloned()
                .unwrap_or_else(|| owner.clone());
            let value = val_type_from_rnx(result, &canonical_paths);
            method_return_types.insert((owner_path, item.name.clone()), value.clone());
            method_return_types.insert((owner.clone(), item.name.clone()), value);
        }
    }
    let struct_field_val_types = struct_field_rnx_types
        .into_iter()
        .map(|(key, ty)| (key, val_type_from_rnx(&ty, &canonical_paths)))
        .collect();
    let enum_variant_payload_types = enum_payload_rnx_types
        .into_iter()
        .map(|(key, ty)| (key, val_type_from_rnx(&ty, &canonical_paths)))
        .collect();
    let enum_variant_field_types = enum_field_rnx_types
        .into_iter()
        .map(|(key, ty)| (key, val_type_from_rnx(&ty, &canonical_paths)))
        .collect();
    let mut accessors_by_path: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    let mut method_prefixes: BTreeMap<(String, String), BTreeSet<Vec<String>>> = BTreeMap::new();
    let mut ownerless_by_name: BTreeMap<String, Vec<(&String, &RustItem)>> = BTreeMap::new();
    for (module, module_items) in items.iter() {
        for item in module_items {
            if let Some(owner) = &item.owner {
                let def: Vec<String> = item
                    .rust_def_path
                    .iter()
                    .filter(|part| part.as_str() != docs::EXTERNAL_PREFIX)
                    .cloned()
                    .collect();
                if def.len() > 1 {
                    method_prefixes
                        .entry((owner.clone(), item.name.clone()))
                        .or_default()
                        .insert(def[..def.len() - 1].to_vec());
                }
            } else {
                ownerless_by_name
                    .entry(item.name.clone())
                    .or_default()
                    .push((module, item));
            }
        }
    }
    let empty_prefixes: BTreeSet<Vec<String>> = BTreeSet::new();
    for (owner, method) in &accessor_pairs {
        let owner_prefixes = method_prefixes
            .get(&(owner.clone(), method.clone()))
            .unwrap_or(&empty_prefixes);
        if let Some(candidates) = ownerless_by_name.get(owner) {
            for (module, item) in candidates {
                let def: Vec<String> = item
                    .rust_def_path
                    .iter()
                    .filter(|part| part.as_str() != docs::EXTERNAL_PREFIX)
                    .cloned()
                    .collect();
                if !owner_prefixes.is_empty()
                    && !owner_prefixes
                        .iter()
                        .any(|prefix| prefix == &def || prefix.starts_with(&def))
                {
                    continue;
                }
                for candidate in validator_path_candidates(item, module) {
                    if candidate.len() >= 2 {
                        let joined = candidate.join("::");
                        accessors_by_path
                            .entry(joined.clone())
                            .or_default()
                            .insert(method.clone());
                        accessors_by_path
                            .entry(format!("crate::{joined}"))
                            .or_default()
                            .insert(method.clone());
                    }
                }
                if def.len() >= 2 {
                    accessors_by_path
                        .entry(def.join("::"))
                        .or_default()
                        .insert(method.clone());
                }
            }
        }
    }
    let mut known_enum_paths: BTreeSet<String> = BTreeSet::new();
    for (module, module_items) in items.iter() {
        for item in module_items {
            if item.owner.is_some() || item.kind != docs::RustItemKind::Enum {
                continue;
            }
            let def: Vec<String> = item
                .rust_def_path
                .iter()
                .filter(|part| part.as_str() != docs::EXTERNAL_PREFIX)
                .cloned()
                .collect();
            let canonical = def.join("::");
            for candidate in validator_path_candidates(item, module) {
                if candidate.len() >= 2 {
                    let joined = candidate.join("::");
                    known_enum_paths.insert(joined.clone());
                    known_enum_paths.insert(format!("crate::{joined}"));
                    if canonical_paths
                        .get(&joined)
                        .is_some_and(|value| value == &canonical)
                    {
                        known_enum_paths.insert(canonical.clone());
                    }
                }
            }
        }
    }
    let raw_blanket_traits: BTreeSet<String> =
        impl_traits_by_leaf.get("*").cloned().unwrap_or_default();
    let mut trait_def_by_name: BTreeMap<&str, &TraitDef> = BTreeMap::new();
    for def in traits.values().flat_map(|defs| defs.iter()) {
        trait_def_by_name.entry(def.name.as_str()).or_insert(def);
    }
    const SCALAR_SAFE_TRAITS: [&str; 16] = [
        "Send",
        "Sync",
        "Sized",
        "Unpin",
        "Static",
        "Clone",
        "Copy",
        "Debug",
        "Default",
        "PartialEq",
        "Eq",
        "PartialOrd",
        "Ord",
        "Hash",
        "Display",
        "ToString",
    ];
    const STRING_SAFE_TRAITS: [&str; 22] = [
        "Send",
        "Sync",
        "Sized",
        "Unpin",
        "Static",
        "Clone",
        "Copy",
        "Debug",
        "Default",
        "PartialEq",
        "Eq",
        "PartialOrd",
        "Ord",
        "Hash",
        "Display",
        "ToString",
        "AsRef",
        "AsMut",
        "From",
        "Into",
        "Deref",
        "DerefMut",
    ];
    let blanket_traits: BTreeSet<String> = raw_blanket_traits
        .iter()
        .filter(|name| {
            let def = trait_def_by_name.get(name.as_str()).copied();
            match def {
                Some(def) => def
                    .supertraits
                    .iter()
                    .all(|bound| SCALAR_SAFE_TRAITS.contains(&bound.short_name().as_str())),
                None => true,
            }
        })
        .cloned()
        .collect();
    let string_blanket_traits: BTreeSet<String> = raw_blanket_traits
        .iter()
        .filter(|name| {
            let def = trait_def_by_name.get(name.as_str()).copied();
            match def {
                Some(def) => def
                    .supertraits
                    .iter()
                    .all(|bound| STRING_SAFE_TRAITS.contains(&bound.short_name().as_str())),
                None => true,
            }
        })
        .cloned()
        .collect();
    let generic_leaves: BTreeSet<String> = {
        let mut leaves: BTreeSet<String> =
            BTreeSet::from(["PhantomData".to_string(), "Arc".to_string()]);
        for path in &generic_paths {
            if let Some(last) = path.rsplit("::").next() {
                leaves.insert(last.to_string());
            }
        }
        leaves
    };
    let canonical_path_values: BTreeSet<String> = canonical_paths.values().cloned().collect();
    let mut accessor_owner_by_leaf_method: BTreeMap<(String, String), String> = BTreeMap::new();
    for (owner, method) in &accessor_pairs {
        accessor_owner_by_leaf_method
            .entry((type_path_leaf(owner), method.clone()))
            .or_insert_with(|| owner.clone());
    }
    let generic_path_ac = AhoCorasick::build(&generic_paths.iter().cloned().collect::<Vec<_>>());
    let generic_bound_ac = AhoCorasick::build(&generic_bounds.keys().cloned().collect::<Vec<_>>());
    let fn_any_bound_ac = AhoCorasick::build(
        &fn_any_bounds
            .keys()
            .map(|method| format!("{method}::<"))
            .collect::<Vec<_>>(),
    );
    let fn_bound_ac = AhoCorasick::build(
        &fn_bounds
            .keys()
            .map(|method| format!("{method}::<"))
            .collect::<Vec<_>>(),
    );
    let enum_variant_ac = AhoCorasick::build(
        &enum_variants
            .keys()
            .map(|name| format!("{name}::"))
            .collect::<Vec<_>>(),
    );
    let generic_leaf_ac = AhoCorasick::build(
        &generic_leaves
            .iter()
            .map(|leaf| format!("::{leaf}"))
            .collect::<Vec<_>>(),
    );
    let routed_needles = build_routed_needles(&routed_roots_by_module, &known_roots);
    let routed_ac = AhoCorasick::build(
        &routed_needles
            .iter()
            .map(|(module, root)| format!("crate::{module}::{root}::"))
            .collect::<Vec<_>>(),
    );
    FullSurfaceRules {
        generic_paths,
        enum_variants,
        assoc_names,
        default_impls,
        default_impl_paths_available: has_path_defaults,
        generic_bounds,
        fn_bounds,
        trait_paths,
        trait_names,
        generic_trait_leaves,
        private_segments,
        known_roots,
        routed_roots_by_module,
        declared_roots: items
            .keys()
            .map(|module| module.split('/').next().unwrap_or(module).to_string())
            .collect(),
        defined_impls,
        fn_any_bounds,
        fn_names,
        generic_leaves,
        impl_traits_by_leaf,
        blanket_traits,
        string_blanket_traits,
        struct_field_types,
        method_param_leaves,
        enum_variant_payload_leaf,
        literal_field_expected_leaf,
        canonical_paths,
        method_return_types,
        struct_field_val_types,
        enum_variant_payload_types,
        enum_variant_field_types,
        known_enum_paths,
        accessors_by_path,
        call_site_hints: abi::call_site_hints_snapshot(),
        canonical_path_values,
        accessor_owner_by_leaf_method,
        generic_path_ac,
        generic_bound_ac,
        fn_any_bound_ac,
        fn_bound_ac,
        enum_variant_ac,
        generic_leaf_ac,
        routed_needles,
        routed_ac,
        struct_fields_by_path: {
            let mut paths = struct_fields_by_path;
            for key in [
                "Range",
                "core::ops::Range",
                "std::ops::Range",
                "crate::Range",
                "crate::core::ops::Range",
                "crate::std::ops::Range",
            ] {
                paths
                    .entry(key.to_string())
                    .or_default()
                    .extend(["start".to_string(), "end".to_string()]);
            }
            paths
        },
        type_paths_by_leaf: {
            let mut by_leaf: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
            for (module, module_items) in items.iter() {
                for item in module_items {
                    let std_root_kind = matches!(
                        item.kind,
                        docs::RustItemKind::Struct | docs::RustItemKind::Enum
                    ) && item
                        .rust_def_path
                        .first()
                        .is_some_and(|root| matches!(root.as_str(), "std" | "core" | "alloc"));
                    if item.owner.is_none()
                        && (matches!(
                            item.shape,
                            Some(docs::TypeShape::Struct { .. })
                                | Some(docs::TypeShape::Enum { .. })
                                | Some(docs::TypeShape::BitFlags { .. })
                        ) || std_root_kind)
                    {
                        for candidate in validator_path_candidates(item, module) {
                            if candidate.len() >= 2 {
                                let joined = candidate.join("::");
                                let entry = by_leaf.entry(item.name.clone()).or_default();
                                entry.insert(joined.clone());
                                entry.insert(format!("crate::{joined}"));
                            }
                        }
                    }
                }
            }
            by_leaf
        },
    }
}

fn word_at(code: &str, start: usize) -> &str {
    let bytes = code.as_bytes();
    let mut end = start;
    while end < bytes.len() && (bytes[end].is_ascii_alphanumeric() || bytes[end] == b'_') {
        end += 1;
    }
    &code[start..end]
}

fn parse_generic_args(code: &str, open: usize) -> Option<Vec<String>> {
    let bytes = code.as_bytes();
    if bytes.get(open) != Some(&b'<') {
        return None;
    }
    let mut depth = 0usize;
    let mut args: Vec<String> = Vec::new();
    let mut current = String::new();
    let mut index = open;
    while index < bytes.len() {
        let ch = bytes[index] as char;
        match ch {
            '<' => {
                depth += 1;
                if depth > 1 {
                    current.push(ch);
                }
            }
            '>' => {
                depth -= 1;
                if depth == 0 {
                    if !current.trim().is_empty() || !args.is_empty() {
                        args.push(current.trim().to_string());
                    }
                    return Some(args);
                }
                current.push(ch);
            }
            ',' if depth == 1 => {
                args.push(current.trim().to_string());
                current = String::new();
            }
            _ => {
                if depth >= 1 {
                    current.push(ch);
                }
            }
        }
        index += 1;
    }
    None
}

pub(crate) fn scalar_trait_supported(scalar: &str, trait_name: &str) -> bool {
    let short = trait_name.rsplit("::").next().unwrap_or(trait_name);
    if matches!(
        short,
        "Send" | "Sync" | "Sized" | "Unpin" | "Static" | "Clone" | "Copy" | "Debug"
            | "Default" | "PartialEq" | "Eq" | "PartialOrd" | "Ord" | "Hash" | "Display"
            | "ToString"
    ) {
        return true;
    }
    match scalar {
        "i8" | "i16" | "i32" | "i64" | "i128" | "isize" | "u8" | "u16" | "u32" | "u64"
        | "u128" | "usize" => matches!(
            short,
            "Add" | "Sub" | "Mul" | "Div" | "Rem" | "Neg" | "Not" | "BitAnd" | "BitOr"
                | "BitXor" | "Shl" | "Shr" | "AddAssign" | "SubAssign" | "MulAssign"
                | "DivAssign" | "RemAssign" | "BitAndAssign" | "BitOrAssign" | "BitXorAssign"
                | "ShlAssign" | "ShrAssign"
        ),
        "f32" | "f64" => matches!(
            short,
            "Add" | "Sub" | "Mul" | "Div" | "Rem" | "Neg" | "AddAssign" | "SubAssign"
                | "MulAssign" | "DivAssign" | "RemAssign"
        ),
        "bool" => matches!(short, "Not" | "BitAnd" | "BitOr" | "BitXor"),
        "String" => matches!(short, "From" | "Into" | "AsRef" | "Deref" | "Add"),
        _ => false,
    }
}

fn scalar_bound_supported(scalar: &str, trait_name: &str, rules: &FullSurfaceRules) -> bool {
    let short = trait_name.rsplit("::").next().unwrap_or(trait_name);
    scalar_trait_supported(scalar, trait_name)
        || (scalar == "String" && rules.string_blanket_traits.contains(short))
}

fn placeholder_bound_violation(
    args: &[String],
    lifetimes: usize,
    bounds: &[Vec<String>],
    rules: &FullSurfaceRules,
) -> Option<String> {
    const SCALARS: [&str; 16] = [
        "i8", "i16", "i32", "i64", "i128", "isize", "u8", "u16", "u32", "u64", "u128", "usize",
        "f32", "f64", "bool", "String",
    ];
    const SCALAR_SAFE: [&str; 17] = [
        "Send",
        "Sync",
        "Sized",
        "Unpin",
        "Static",
        "Clone",
        "Copy",
        "Debug",
        "Default",
        "PartialEq",
        "Eq",
        "PartialOrd",
        "Ord",
        "Hash",
        "Display",
        "ToString",
        "Debug",
    ];
    let _ = lifetimes;
    let typed_args: Vec<&String> = args
        .iter()
        .filter(|arg| !arg.trim().starts_with('\''))
        .collect();
    for (param_index, arg) in typed_args.iter().enumerate() {
        let name = arg.trim();
        if !SCALARS.contains(&name) {
            continue;
        }
        let Some(param_bounds) = bounds.get(param_index) else {
            continue;
        };
        if let Some(trait_name) = param_bounds.iter().find(|trait_name| {
            let short = trait_name.rsplit("::").next().unwrap_or(trait_name);
            !SCALAR_SAFE.contains(&short)
                && !rules.blanket_traits.contains(short)
                && !scalar_bound_supported(name, trait_name, rules)
        }) {
            return Some(format!(
                "scalar `{name}` cannot satisfy bound `{trait_name}`"
            ));
        }
    }
    None
}

fn parse_path_token_at(code: &str, start: usize) -> (String, usize) {
    let bytes = code.as_bytes();
    let mut end = start;
    while end < bytes.len()
        && (bytes[end].is_ascii_alphanumeric() || bytes[end] == b'_' || bytes[end] == b':')
    {
        end += 1;
    }
    (code[start..end].trim_end_matches(':').to_string(), end)
}

fn skip_balanced(code: &str, mut index: usize, open: u8, close: u8) -> usize {
    let bytes = code.as_bytes();
    let mut depth = 0usize;
    while index < bytes.len() {
        if bytes[index] == open {
            depth += 1;
        } else if bytes[index] == close {
            depth -= 1;
            if depth == 0 {
                return index + 1;
            }
        }
        index += 1;
    }
    index
}

fn strip_generic_groups(path: &str) -> String {
    let mut out = String::new();
    let bytes = path.as_bytes();
    let mut index = 0usize;
    while index < bytes.len() {
        if bytes[index] == b'<' {
            index = skip_balanced(path, index, b'<', b'>');
        } else {
            out.push(bytes[index] as char);
            index += 1;
        }
    }
    out
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum TokKind {
    Ident,
    Lifetime,
    Literal,
    Punct,
}

#[derive(Clone, Debug)]
struct Token {
    text: String,
    kind: TokKind,
}

fn tokenize_surface(code: &str) -> Vec<Token> {
    let bytes = code.as_bytes();
    let mut out = Vec::with_capacity(code.len() / 8 + 1);
    let mut index = 0usize;
    while index < bytes.len() {
        let ch = bytes[index] as char;
        if ch.is_whitespace() {
            index += 1;
            continue;
        }
        if ch == '/' && bytes.get(index + 1) == Some(&b'/') {
            index += 2;
            while index < bytes.len() && bytes[index] != b'\n' {
                index += 1;
            }
            continue;
        }
        if ch == '/' && bytes.get(index + 1) == Some(&b'*') {
            index += 2;
            let mut depth = 1usize;
            while index < bytes.len() && depth > 0 {
                if bytes[index] == b'/' && bytes.get(index + 1) == Some(&b'*') {
                    depth += 1;
                    index += 2;
                } else if bytes[index] == b'*' && bytes.get(index + 1) == Some(&b'/') {
                    depth -= 1;
                    index += 2;
                } else {
                    index += 1;
                }
            }
            continue;
        }
        if ch == '"' {
            let start = index;
            index += 1;
            let mut escaped = false;
            while index < bytes.len() {
                let current = bytes[index] as char;
                if escaped {
                    escaped = false;
                } else if current == '\\' {
                    escaped = true;
                } else if current == '"' {
                    index += 1;
                    break;
                }
                index += 1;
            }
            out.push(Token {
                text: code[start..index].to_string(),
                kind: TokKind::Literal,
            });
            continue;
        }
        if ch == '\'' {
            if bytes.get(index + 2) == Some(&b'\'')
                && bytes
                    .get(index + 1)
                    .is_some_and(|byte| byte.is_ascii_alphanumeric() || *byte == b'_')
            {
                let start = index;
                index += 3;
                out.push(Token {
                    text: code[start..index].to_string(),
                    kind: TokKind::Literal,
                });
                continue;
            }
            if bytes
                .get(index + 1)
                .is_some_and(|byte| byte.is_ascii_alphanumeric() || *byte == b'_')
            {
                let start = index;
                index += 1;
                while index < bytes.len()
                    && (bytes[index].is_ascii_alphanumeric() || bytes[index] == b'_')
                {
                    index += 1;
                }
                out.push(Token {
                    text: code[start..index].to_string(),
                    kind: TokKind::Lifetime,
                });
                continue;
            }
            out.push(Token {
                text: "'".to_string(),
                kind: TokKind::Punct,
            });
            index += 1;
            continue;
        }
        if ch.is_ascii_alphabetic() || ch == '_' {
            let start = index;
            while index < bytes.len()
                && (bytes[index].is_ascii_alphanumeric() || bytes[index] == b'_')
            {
                index += 1;
            }
            out.push(Token {
                text: code[start..index].to_string(),
                kind: TokKind::Ident,
            });
            continue;
        }
        if ch.is_ascii_digit() {
            let start = index;
            while index < bytes.len()
                && (bytes[index].is_ascii_alphanumeric()
                    || bytes[index] == b'_'
                    || bytes[index] == b'.')
            {
                index += 1;
            }
            out.push(Token {
                text: code[start..index].to_string(),
                kind: TokKind::Literal,
            });
            continue;
        }
        let two = if index + 1 < bytes.len() {
            &code[index..index + 2]
        } else {
            ""
        };
        if matches!(
            two,
            "::" | "->"
                | "=>"
                | "&&"
                | "||"
                | "=="
                | "!="
                | "<="
                | ">="
                | "..="
                | ".."
                | "+="
                | "-="
                | "*="
                | "/="
        ) {
            out.push(Token {
                text: two.to_string(),
                kind: TokKind::Punct,
            });
            index += 2;
            continue;
        }
        out.push(Token {
            text: ch.to_string(),
            kind: TokKind::Punct,
        });
        index += 1;
    }
    out
}

fn parse_angle_tokens(
    tokens: &[Token],
    pos: &mut usize,
    canon: &BTreeMap<String, String>,
) -> Vec<ValType> {
    if *pos >= tokens.len() || tokens[*pos].text != "<" {
        return Vec::new();
    }
    *pos += 1;
    let mut args = Vec::new();
    let mut start = *pos;
    let mut depth = 1i32;
    while *pos < tokens.len() && depth > 0 {
        let text = tokens[*pos].text.as_str();
        if text == "<" {
            depth += 1;
        } else if text == ">" {
            depth -= 1;
        }
        if depth == 0 || (text == "," && depth == 1) {
            let slice = &tokens[start..*pos];
            let first_typed = slice
                .iter()
                .position(|token| token.kind == TokKind::Ident && token.text != "const");
            if let Some(at) = first_typed {
                let mut local = 0usize;
                args.push(parse_type_tokens(&slice[at..], &mut local, canon));
            }
            start = *pos + 1;
        }
        *pos += 1;
    }
    args
}

fn parse_type_tokens(
    tokens: &[Token],
    pos: &mut usize,
    canon: &BTreeMap<String, String>,
) -> ValType {
    while *pos < tokens.len()
        && matches!(
            tokens[*pos].text.as_str(),
            "dyn" | "impl" | "mut" | "const" | "for"
        )
    {
        *pos += 1;
    }
    while *pos < tokens.len() && tokens[*pos].kind == TokKind::Lifetime {
        *pos += 1;
    }
    if *pos >= tokens.len() {
        return ValType::Unknown;
    }
    if tokens[*pos].text == "&" {
        *pos += 1;
        while *pos < tokens.len() && matches!(tokens[*pos].text.as_str(), "mut" | "const") {
            *pos += 1;
        }
        while *pos < tokens.len() && tokens[*pos].kind == TokKind::Lifetime {
            *pos += 1;
        }
        return ValType::Ref(Box::new(parse_type_tokens(tokens, pos, canon)));
    }
    if tokens[*pos].text == "*" {
        *pos += 1;
        if *pos < tokens.len() && matches!(tokens[*pos].text.as_str(), "const" | "mut") {
            *pos += 1;
        }
        return ValType::Ptr(Box::new(parse_type_tokens(tokens, pos, canon)));
    }
    if tokens[*pos].text == "(" {
        *pos += 1;
        let mut items = Vec::new();
        while *pos < tokens.len() && tokens[*pos].text != ")" {
            items.push(parse_type_tokens(tokens, pos, canon));
            if *pos < tokens.len() && tokens[*pos].text == "," {
                *pos += 1;
            } else {
                break;
            }
        }
        if *pos < tokens.len() && tokens[*pos].text == ")" {
            *pos += 1;
        }
        return ValType::Tuple(items);
    }
    if tokens[*pos].text == "[" {
        *pos += 1;
        let inner = parse_type_tokens(tokens, pos, canon);
        while *pos < tokens.len() && tokens[*pos].text != "]" {
            if tokens[*pos].text == ";" {
                *pos += 1;
                let _ = parse_type_tokens(tokens, pos, canon);
                break;
            }
            *pos += 1;
        }
        if *pos < tokens.len() && tokens[*pos].text == "]" {
            *pos += 1;
        }
        return ValType::Slice(Box::new(inner));
    }
    if tokens[*pos].text == "::" {
        *pos += 1;
    }
    let mut segments = Vec::new();
    while *pos < tokens.len() && tokens[*pos].kind == TokKind::Ident {
        segments.push(tokens[*pos].text.clone());
        *pos += 1;
        if *pos < tokens.len() && tokens[*pos].text == "::" {
            if *pos + 1 < tokens.len()
                && (tokens[*pos + 1].text == "<" || tokens[*pos + 1].kind == TokKind::Lifetime)
            {
                *pos += 1;
                while *pos < tokens.len() && tokens[*pos].kind == TokKind::Lifetime {
                    *pos += 1;
                }
                if *pos < tokens.len() && tokens[*pos].text == "<" {
                    let _ = parse_angle_tokens(tokens, pos, canon);
                }
            } else {
                *pos += 1;
            }
        } else {
            break;
        }
    }
    let mut args = Vec::new();
    if *pos < tokens.len() && tokens[*pos].text == "<" {
        args = parse_angle_tokens(tokens, pos, canon);
    }
    let joined = segments.join("::");
    if joined.is_empty() || joined == "_" {
        return ValType::Unknown;
    }
    let canonical = canon
        .get(&joined)
        .cloned()
        .unwrap_or_else(|| joined.clone());
    match canonical.as_str() {
        "Vec" | "std::vec::Vec" | "alloc::vec::Vec" => {
            ValType::Vec(Box::new(args.first().cloned().unwrap_or(ValType::Unknown)))
        }
        "Option" | "std::option::Option" | "core::option::Option" => {
            ValType::Option(Box::new(args.first().cloned().unwrap_or(ValType::Unknown)))
        }
        "Result" | "std::result::Result" | "core::result::Result" => ValType::Result(
            Box::new(args.first().cloned().unwrap_or(ValType::Unknown)),
            Box::new(args.get(1).cloned().unwrap_or(ValType::Unknown)),
        ),
        "Iterator" | "core::iter::Iterator" | "std::iter::Iterator" => {
            ValType::Iter(Box::new(args.first().cloned().unwrap_or(ValType::Unknown)))
        }
        _ => match rnx_primitive_name(&canonical) {
            Some(_) => ValType::Primitive(canonical),
            None => ValType::Nominal {
                path: canonical,
                args,
            },
        },
    }
}

fn rnx_primitive_name(name: &str) -> Option<&'static str> {
    match name {
        "i8" => Some("i8"),
        "i16" => Some("i16"),
        "i32" => Some("i32"),
        "i64" => Some("i64"),
        "isize" => Some("isize"),
        "u8" => Some("u8"),
        "u16" => Some("u16"),
        "u32" => Some("u32"),
        "u64" => Some("u64"),
        "u128" => Some("u128"),
        "usize" => Some("usize"),
        "f32" => Some("f32"),
        "f64" => Some("f64"),
        "bool" => Some("bool"),
        "char" => Some("char"),
        "str" => Some("str"),
        _ => None,
    }
}

#[derive(Default)]
struct TypeEnv {
    scopes: Vec<BTreeMap<String, ValType>>,
}

impl TypeEnv {
    fn push(&mut self) {
        self.scopes.push(BTreeMap::new());
    }

    fn pop(&mut self) {
        self.scopes.pop();
    }

    fn insert(&mut self, name: String, ty: ValType) {
        if let Some(scope) = self.scopes.last_mut() {
            scope.insert(name, ty);
        }
    }

    fn merge(&mut self, name: String, ty: ValType) {
        if let Some(scope) = self.scopes.last_mut() {
            scope
                .entry(name)
                .and_modify(|known| *known = merge_types(known, &ty))
                .or_insert(ty);
        }
    }

    fn get(&self, name: &str) -> Option<&ValType> {
        self.scopes.iter().rev().find_map(|scope| scope.get(name))
    }
}

struct SurfaceChecker<'a> {
    rules: &'a FullSurfaceRules,
    tokens: Vec<Token>,
    pos: usize,
    env: TypeEnv,
    local_structs: BTreeMap<String, BTreeMap<String, ValType>>,
    reason: Option<String>,
    pending_closure_item: Option<ValType>,
    last_path: Option<String>,
}

impl<'a> SurfaceChecker<'a> {
    fn new(rules: &'a FullSurfaceRules, code: &str) -> Self {
        Self {
            rules,
            tokens: tokenize_surface(code),
            pos: 0,
            env: TypeEnv::default(),
            local_structs: BTreeMap::new(),
            reason: None,
            pending_closure_item: None,
            last_path: None,
        }
    }

    fn run(mut self) -> Option<String> {
        self.env.push();
        while self.pos < self.tokens.len() && self.reason.is_none() {
            if self.is("struct") || (self.is("pub") && self.nth_is(1, "struct")) {
                self.parse_struct_decl();
            } else if self.is("fn") || (self.is("pub") && self.nth_is(1, "fn")) {
                self.parse_fn();
            } else if matches!(
                self.peek(),
                Some(
                    "impl"
                        | "use"
                        | "static"
                        | "const"
                        | "type"
                        | "mod"
                        | "trait"
                        | "enum"
                        | "union"
                        | "extern"
                        | "pub"
                )
            ) {
                self.skip_item_header();
            } else {
                let _ = self.parse_stmt();
            }
        }
        self.reason
    }

    fn skip_item_header(&mut self) {
        while self.pos < self.tokens.len() {
            if self.is(";") {
                self.bump();
                break;
            }
            if self.is("{") {
                self.bump();
                break;
            }
            self.bump();
        }
    }

    fn peek(&self) -> Option<&str> {
        self.tokens.get(self.pos).map(|token| token.text.as_str())
    }

    fn nth_is(&self, offset: usize, text: &str) -> bool {
        self.tokens
            .get(self.pos + offset)
            .map(|token| token.text.as_str())
            == Some(text)
    }

    fn is(&self, text: &str) -> bool {
        self.peek() == Some(text)
    }

    fn is_ident(&self) -> bool {
        self.tokens
            .get(self.pos)
            .is_some_and(|token| token.kind == TokKind::Ident)
    }

    fn bump(&mut self) {
        if self.pos < self.tokens.len() {
            self.pos += 1;
        }
    }

    fn eat(&mut self, text: &str) -> bool {
        if self.is(text) {
            self.bump();
            true
        } else {
            false
        }
    }

    fn fail(&mut self, reason: String) {
        if self.reason.is_none() {
            self.reason = Some(reason);
        }
    }

    fn canonicalize(&self, path: &str) -> String {
        let trimmed = path.trim().trim_start_matches(':');
        let no_generics = match trimmed.find('<') {
            Some(at) => &trimmed[..at],
            None => trimmed,
        };
        let no_crate = no_generics.strip_prefix("crate::").unwrap_or(no_generics);
        self.rules
            .canonical_paths
            .get(no_crate)
            .cloned()
            .unwrap_or_else(|| no_crate.to_string())
    }

    fn is_known_nominal(&self, path: &str) -> bool {
        let leaf = path.rsplit("::").next().unwrap_or(path);
        self.path_variants(path).iter().any(|candidate| {
            self.rules.struct_fields_by_path.contains_key(candidate)
                || self.rules.known_enum_paths.contains(candidate)
                || self
                    .rules
                    .canonical_path_values
                    .contains(candidate.as_str())
        }) || self.local_structs.contains_key(leaf)
    }

    fn path_variants(&self, path: &str) -> Vec<String> {
        let trimmed = path.trim().trim_start_matches(':');
        let no_generics = trimmed.split('<').next().unwrap_or(trimmed);
        let no_crate = no_generics.strip_prefix("crate::").unwrap_or(no_generics);
        let canonical = self.canonicalize(no_generics);
        let mut out: Vec<String> = Vec::new();
        for candidate in [no_generics, no_crate, canonical.as_str()] {
            if !candidate.is_empty() && !out.iter().any(|existing| existing == candidate) {
                out.push(candidate.to_string());
            }
        }
        out
    }

    fn return_type_for(&self, owner: &str, method: &str) -> Option<ValType> {
        for path in self.path_variants(owner) {
            if let Some(ty) = self
                .rules
                .method_return_types
                .get(&(path, method.to_string()))
            {
                return Some(ty.clone());
            }
        }
        let leaf = owner.rsplit("::").next().unwrap_or(owner);
        self.rules
            .method_return_types
            .get(&(leaf.to_string(), method.to_string()))
            .cloned()
    }

    fn accessor_exact(&self, path: &str, field: &str) -> Option<String> {
        for candidate in self.path_variants(path) {
            if self
                .rules
                .accessors_by_path
                .get(&candidate)
                .is_some_and(|methods| methods.contains(field))
            {
                return Some(candidate);
            }
        }
        None
    }

    fn parse_type_current(&mut self) -> ValType {
        parse_type_tokens(&self.tokens, &mut self.pos, &self.rules.canonical_paths)
    }

    fn parse_angle_args_current(&mut self) -> Vec<ValType> {
        parse_angle_tokens(&self.tokens, &mut self.pos, &self.rules.canonical_paths)
    }

    fn skip_group(&mut self) {
        let Some(open) = self.peek().map(str::to_string) else {
            return;
        };
        let close = match open.as_str() {
            "(" => ")",
            "[" => "]",
            "{" => "}",
            "<" => ">",
            _ => return,
        };
        self.bump();
        let mut depth = 1i32;
        while self.pos < self.tokens.len() && depth > 0 {
            if self.is(&open) {
                depth += 1;
            } else if self.is(close) {
                depth -= 1;
            }
            self.bump();
        }
    }

    fn parse_struct_decl(&mut self) {
        self.eat("pub");
        if !self.eat("struct") || !self.is_ident() {
            return;
        }
        let name = self.peek().unwrap().to_string();
        self.bump();
        while self.pos < self.tokens.len() && !self.is("<") && !self.is("{") && !self.is(";") {
            self.bump();
        }
        if self.is("<") {
            self.skip_group();
        }
        if !self.eat("{") {
            return;
        }
        let mut fields = BTreeMap::new();
        while self.pos < self.tokens.len() && !self.is("}") {
            if self.reason.is_some() {
                break;
            }
            if self.is_ident() {
                let field = self.peek().unwrap().to_string();
                self.bump();
                if self.eat(":") {
                    let ty = self.parse_type_current();
                    fields.insert(field, ty);
                }
            }
            while self.pos < self.tokens.len() && !self.is(",") && !self.is("}") {
                self.bump();
            }
            self.eat(",");
        }
        self.eat("}");
        self.local_structs.insert(name, fields);
    }

    fn parse_fn(&mut self) {
        self.eat("pub");
        if !self.eat("fn") {
            return;
        }
        self.bump();
        while self.pos < self.tokens.len() && !self.is("(") && !self.is("{") && !self.is(";") {
            self.bump();
        }
        if self.is("<") {
            self.skip_group();
        }
        if !self.eat("(") {
            self.skip_to_semi();
            return;
        }
        self.env.push();
        self.parse_params();
        if self.eat("->") {
            let _ = self.parse_type_current();
        }
        if self.eat("{") {
            self.parse_block_body();
        } else {
            self.skip_to_semi();
        }
        self.env.pop();
    }

    fn parse_params(&mut self) {
        while self.pos < self.tokens.len() && !self.is(")") {
            let start = self.pos;
            let mut depth = 0i32;
            let mut colon_at = None;
            while self.pos < self.tokens.len() {
                let text = self.peek().unwrap();
                if matches!(text, "(" | "[" | "{") {
                    depth += 1;
                } else if matches!(text, ")" | "]" | "}") {
                    if depth == 0 && text == ")" {
                        break;
                    }
                    depth -= 1;
                } else if text == "," && depth == 0 {
                    break;
                } else if text == ":" && depth == 0 && colon_at.is_none() {
                    colon_at = Some(self.pos);
                }
                self.bump();
            }
            let slice = self.tokens[start..self.pos].to_vec();
            if let Some(colon) = colon_at {
                let relative_colon = colon - start;
                let name = slice[..relative_colon]
                    .iter()
                    .rev()
                    .find(|token| token.kind == TokKind::Ident)
                    .map(|token| token.text.clone());
                let mut cursor = relative_colon + 1;
                let ty = parse_type_tokens(&slice, &mut cursor, &self.rules.canonical_paths);
                if let Some(name) = name {
                    self.env.insert(name, ty);
                }
            } else if slice.iter().any(|token| token.text == "self") {
                self.env.insert(
                    "self".to_string(),
                    ValType::Nominal {
                        path: "Self".to_string(),
                        args: Vec::new(),
                    },
                );
            }
            self.eat(",");
        }
        self.eat(")");
    }

    fn skip_to_semi(&mut self) {
        let mut depth = 0i32;
        while self.pos < self.tokens.len() {
            let text = self.peek().unwrap();
            if matches!(text, "(" | "[" | "{") {
                depth += 1;
            } else if matches!(text, ")" | "]" | "}") {
                if depth == 0 {
                    break;
                }
                depth -= 1;
            } else if text == ";" && depth == 0 {
                self.bump();
                break;
            }
            self.bump();
        }
    }

    fn parse_block(&mut self) -> ValType {
        if !self.eat("{") {
            return ValType::Unknown;
        }
        self.parse_block_body()
    }

    fn parse_block_body(&mut self) -> ValType {
        self.env.push();
        let mut last = ValType::Unknown;
        while self.pos < self.tokens.len() && !self.is("}") && self.reason.is_none() {
            last = self.parse_stmt();
        }
        self.eat("}");
        self.env.pop();
        last
    }

    fn parse_stmt(&mut self) -> ValType {
        if self.is("let") {
            self.bump();
            self.eat("mut");
            let pattern = self.collect_until_top(&[":", "="]);
            let annotation = if self.eat(":") {
                Some(self.parse_type_current())
            } else {
                None
            };
            if !self.eat("=") {
                self.skip_to_semi();
                return ValType::Unknown;
            }
            let rhs = self.parse_expr();
            let ty = annotation.map(|ann| merge_types(&ann, &rhs)).unwrap_or(rhs);
            self.bind_pattern_tokens(&pattern, &ty, false);
            self.skip_to_semi();
            return ValType::Unknown;
        }
        if self.is("match") {
            return self.parse_match();
        }
        if self.is("if") {
            return self.parse_if();
        }
        if self.is("{") {
            return self.parse_block();
        }
        if self.is("return") {
            self.bump();
            let ty = self.parse_expr();
            self.skip_to_semi();
            return ty;
        }
        let ty = self.parse_expr();
        if self.is("=") {
            self.bump();
            let _ = self.parse_expr();
        }
        self.skip_to_semi();
        ty
    }

    fn collect_until_top(&mut self, stops: &[&str]) -> Vec<Token> {
        let start = self.pos;
        let mut depth = 0i32;
        while self.pos < self.tokens.len() {
            let text = self.peek().unwrap();
            if matches!(text, "(" | "[" | "{") {
                depth += 1;
            } else if matches!(text, ")" | "]" | "}") {
                if depth == 0 {
                    break;
                }
                depth -= 1;
            } else if depth == 0 && stops.contains(&text) {
                break;
            }
            self.bump();
        }
        self.tokens[start..self.pos].to_vec()
    }

    fn parse_expr(&mut self) -> ValType {
        self.parse_unary()
    }

    fn parse_unary(&mut self) -> ValType {
        if self.is("*") {
            self.bump();
            let operand = self.parse_postfix();
            return match operand {
                ValType::Ref(inner) | ValType::Ptr(inner) => *inner,
                _ => ValType::Unknown,
            };
        }
        if self.is("&") {
            self.bump();
            self.eat("mut");
            let operand = self.parse_unary();
            return ValType::Ref(Box::new(operand));
        }
        if self.is("!") {
            self.bump();
            let _ = self.parse_unary();
            return ValType::Unknown;
        }
        self.parse_postfix()
    }

    fn parse_postfix(&mut self) -> ValType {
        let mut ty = self.parse_atom();
        while self.pos < self.tokens.len() && self.reason.is_none() {
            if self.is(".") {
                self.bump();
                if !self.is_ident() {
                    break;
                }
                let name = self.peek().unwrap().to_string();
                self.bump();
                if self.is("::") && self.nth_is(1, "<") {
                    self.bump();
                    let _ = self.parse_angle_args_current();
                }
                if self.is("(") {
                    self.bump();
                    let item = self.iter_item(&ty);
                    let args = self.parse_call_args(Some(item));
                    self.eat(")");
                    ty = self.method_result(&ty, &name, &args);
                } else {
                    ty = self.project_field(&ty, &name);
                }
            } else if self.is("(") {
                self.bump();
                let path = self.last_path.take();
                let args = self.parse_call_args(None);
                self.eat(")");
                ty = match path {
                    Some(path) => self.call_path(&path, &args),
                    None => ValType::Unknown,
                };
            } else if self.is("as") {
                self.bump();
                ty = self.parse_type_current();
            } else if self.is("[") {
                self.bump();
                let _ = self.parse_expr();
                self.eat("]");
                ty = match ty {
                    ValType::Slice(inner) | ValType::Vec(inner) => *inner,
                    _ => ValType::Unknown,
                };
            } else if self.is("?") {
                self.bump();
                ty = self.unwrap_type(&ty);
            } else {
                break;
            }
        }
        ty
    }

    fn parse_call_args(&mut self, item: Option<ValType>) -> Vec<ValType> {
        let mut args = Vec::new();
        while self.pos < self.tokens.len() && !self.is(")") {
            if self.is("|") {
                self.pending_closure_item = item.clone();
            }
            args.push(self.parse_expr());
            if self.is(",") {
                self.bump();
            } else {
                break;
            }
        }
        args
    }

    fn parse_closure(&mut self) -> ValType {
        self.bump();
        let mut params = Vec::new();
        while self.pos < self.tokens.len() && !self.is("|") {
            let start = self.pos;
            let mut depth = 0i32;
            while self.pos < self.tokens.len() {
                let text = self.peek().unwrap();
                if matches!(text, "(" | "[" | "{") {
                    depth += 1;
                } else if matches!(text, ")" | "]" | "}") {
                    depth -= 1;
                } else if (text == "," || text == "|") && depth == 0 {
                    break;
                }
                self.bump();
            }
            params.push(self.tokens[start..self.pos].to_vec());
            if self.is(",") {
                self.bump();
            }
        }
        self.eat("|");
        let item = self.pending_closure_item.take().unwrap_or(ValType::Unknown);
        self.env.push();
        for param in &params {
            self.bind_pattern_tokens(param, &item, false);
        }
        let body = if self.is("{") {
            self.parse_block()
        } else {
            self.parse_expr()
        };
        self.env.pop();
        body
    }

    fn parse_path_current(&mut self) -> String {
        let mut segments = Vec::new();
        self.eat("::");
        while self.pos < self.tokens.len() {
            if self.is_ident() {
                segments.push(self.peek().unwrap().to_string());
                self.bump();
            } else if self.is("::") {
                if self.nth_is(1, "<") {
                    self.bump();
                    let _ = self.parse_angle_args_current();
                } else {
                    self.bump();
                }
            } else if self.is("<") {
                let _ = self.parse_angle_args_current();
            } else {
                break;
            }
        }
        segments.join("::")
    }

    fn parse_atom(&mut self) -> ValType {
        if self.is("(") {
            self.bump();
            let ty = self.parse_expr();
            self.eat(")");
            return ty;
        }
        if self.is("[") {
            self.bump();
            while self.pos < self.tokens.len() && !self.is("]") {
                let _ = self.parse_expr();
                if self.is(",") {
                    self.bump();
                } else {
                    break;
                }
            }
            self.eat("]");
            return ValType::Slice(Box::new(ValType::Unknown));
        }
        if self.is("|") {
            return self.parse_closure();
        }
        if self.is("match") {
            return self.parse_match();
        }
        if self.is("if") {
            return self.parse_if();
        }
        if self.is("{") {
            return self.parse_block();
        }
        if self
            .tokens
            .get(self.pos)
            .is_some_and(|token| token.kind == TokKind::Literal)
        {
            self.bump();
            return ValType::Unknown;
        }
        if self.is_ident() || self.is("::") {
            let path = self.parse_path_current();
            self.last_path = Some(path.clone());
            let struct_literal = self.is("{")
                && (path.contains("::")
                    || path
                        .chars()
                        .next()
                        .is_some_and(|ch| ch.is_ascii_uppercase()))
                && !self.env.get(&path).is_some();
            if struct_literal {
                return self.parse_struct_literal(&path);
            }
            return self.resolve_path_value(&path);
        }
        self.bump();
        ValType::Unknown
    }

    fn resolve_path_value(&self, path: &str) -> ValType {
        if !path.contains("::") {
            if let Some(ty) = self.env.get(path) {
                return ty.clone();
            }
        }
        let canonical = self.canonicalize(path);
        if let Some(name) = rnx_primitive_name(&canonical) {
            return ValType::Primitive(name.to_string());
        }
        if canonical == "true" || canonical == "false" {
            return ValType::Primitive("bool".to_string());
        }
        if self.is_known_nominal(&canonical) {
            return ValType::Nominal {
                path: canonical,
                args: Vec::new(),
            };
        }
        ValType::Unknown
    }

    fn parse_if(&mut self) -> ValType {
        self.bump();
        let _ = self.parse_expr();
        let then_ty = self.parse_block();
        if self.eat("else") {
            if self.is("if") {
                return self.parse_if();
            }
            return self.parse_block();
        }
        then_ty
    }

    fn parse_match(&mut self) -> ValType {
        self.bump();
        let scrutinee = self.parse_expr();
        if !self.eat("{") {
            return ValType::Unknown;
        }
        self.env.push();
        let mut result = ValType::Unknown;
        while self.pos < self.tokens.len() && !self.is("}") && self.reason.is_none() {
            let pattern = self.collect_until_top(&["=>"]);
            self.eat("=>");
            self.bind_match_pattern(&pattern, &scrutinee);
            result = if self.is("{") {
                self.parse_block()
            } else {
                self.parse_expr()
            };
            if self.is(",") {
                self.bump();
            }
        }
        self.eat("}");
        self.env.pop();
        result
    }

    fn canonical_identity(&self, path: &str) -> BTreeSet<String> {
        let mut out = BTreeSet::new();
        for candidate in self.path_variants(path) {
            out.insert(candidate.clone());
            out.insert(self.canonicalize(&candidate));
            if let Some(canonical) = self.rules.canonical_paths.get(&candidate) {
                out.insert(canonical.clone());
            }
        }
        out
    }

    fn validate_pattern_owner(&mut self, pattern_path: &str, scrutinee: &ValType) {
        let ValType::Nominal { path, .. } = self.deref_type(scrutinee) else {
            return;
        };
        if !self.is_known_nominal(&path) {
            return;
        }
        let Some((owner, _)) = pattern_path.rsplit_once("::") else {
            return;
        };
        if owner.is_empty() || !self.is_known_nominal(owner) {
            return;
        }
        let receiver = self.canonical_identity(&path);
        let arm = self.canonical_identity(owner);
        if receiver.intersection(&arm).next().is_none() {
            self.fail(format!(
                "match arm variant `{pattern_path}` does not match receiver `{path}`"
            ));
        }
    }

    fn variant_owner_keys(&self, pattern_path: &str, variant: &str) -> Vec<String> {
        let mut keys: Vec<String> = vec![variant.to_string()];
        if let Some((owner, _)) = pattern_path.rsplit_once("::") {
            for candidate in self.path_variants(owner) {
                if !keys.contains(&candidate) {
                    keys.push(candidate);
                }
            }
            let leaf = owner.rsplit("::").next().unwrap_or(owner);
            if !keys.contains(&leaf.to_string()) {
                keys.push(leaf.to_string());
            }
        }
        keys
    }

    fn variant_payload_type(
        &self,
        pattern_path: &str,
        variant: &str,
        scrutinee: &ValType,
    ) -> ValType {
        for owner in self.variant_owner_keys(pattern_path, variant) {
            if let Some(ty) = self
                .rules
                .enum_variant_payload_types
                .get(&(owner, variant.to_string()))
            {
                return ty.clone();
            }
        }
        match (variant, scrutinee) {
            ("Some", ValType::Option(inner)) => (**inner).clone(),
            ("Ok", ValType::Result(ok, _)) => (**ok).clone(),
            ("Err", ValType::Result(_, err)) => (**err).clone(),
            ("None", _) => ValType::Unknown,
            _ => self.unwrap_type(scrutinee),
        }
    }

    fn bind_match_pattern(&mut self, pattern: &[Token], ty: &ValType) {
        let open = pattern.iter().position(|token| token.text == "(");
        if let Some(open) = open {
            let path_tokens: Vec<&str> = pattern[..open]
                .iter()
                .filter(|token| token.kind == TokKind::Ident)
                .map(|token| token.text.as_str())
                .collect();
            let variant = path_tokens.last().copied().unwrap_or("");
            let parent = path_tokens.iter().rev().nth(1).copied().unwrap_or("");
            if !parent.is_empty()
                && self.rules.enum_variants.contains_key(parent)
                && !self
                    .rules
                    .enum_variants
                    .get(parent)
                    .is_some_and(|variants| variants.contains(variant))
            {
                self.fail(format!(
                    "enum `{parent}` has no variant or associated item `{variant}`"
                ));
            }
            let pattern_path = pattern[..open]
                .iter()
                .filter(|token| token.kind == TokKind::Ident || token.text == "::")
                .map(|token| token.text.as_str())
                .collect::<String>();
            self.validate_pattern_owner(&pattern_path, ty);
            let payload = self.variant_payload_type(&pattern_path, variant, ty);
            let mut depth = 1usize;
            let mut close = open + 1;
            while close < pattern.len() && depth > 0 {
                if pattern[close].text == "(" {
                    depth += 1;
                } else if pattern[close].text == ")" {
                    depth -= 1;
                }
                close += 1;
            }
            let inner = &pattern[open + 1..close.saturating_sub(1)];
            let parts: Vec<&[Token]> = {
                let mut parts = Vec::new();
                let mut start = 0usize;
                let mut part_depth = 0i32;
                for (index, token) in inner.iter().enumerate() {
                    match token.text.as_str() {
                        "(" | "[" | "{" => part_depth += 1,
                        ")" | "]" | "}" => part_depth -= 1,
                        "," if part_depth == 0 => {
                            parts.push(&inner[start..index]);
                            start = index + 1;
                        }
                        _ => {}
                    }
                }
                if start < inner.len() {
                    parts.push(&inner[start..]);
                }
                parts
            };
            if parts.len() > 1 {
                self.bind_pattern_tokens(inner, &payload, true);
            } else if let Some(part) = parts.first() {
                self.bind_match_pattern(part, &payload);
            }
            return;
        }
        if let Some(brace) = pattern.iter().position(|token| token.text == "{") {
            let path_tokens: Vec<&str> = pattern[..brace]
                .iter()
                .filter(|token| token.kind == TokKind::Ident)
                .map(|token| token.text.as_str())
                .collect();
            let variant = path_tokens.last().copied().unwrap_or("");
            let parent = path_tokens.iter().rev().nth(1).copied().unwrap_or("");
            if !parent.is_empty()
                && self.rules.enum_variants.contains_key(parent)
                && !self
                    .rules
                    .enum_variants
                    .get(parent)
                    .is_some_and(|variants| variants.contains(variant))
            {
                self.fail(format!(
                    "enum `{parent}` has no variant or associated item `{variant}`"
                ));
            }
            let pattern_path = pattern[..brace]
                .iter()
                .filter(|token| token.kind == TokKind::Ident || token.text == "::")
                .map(|token| token.text.as_str())
                .collect::<String>();
            self.validate_pattern_owner(&pattern_path, ty);
            let mut index = brace + 1;
            while index < pattern.len() && pattern[index].text != "}" {
                if pattern[index].kind == TokKind::Ident
                    && pattern
                        .get(index + 1)
                        .is_some_and(|token| token.text == ":")
                {
                    let field = pattern[index].text.clone();
                    index += 2;
                    let start = index;
                    while index < pattern.len()
                        && pattern[index].text != ","
                        && pattern[index].text != "}"
                    {
                        index += 1;
                    }
                    let mut payload = ValType::Unknown;
                    for owner in self.variant_owner_keys(&pattern_path, variant) {
                        if let Some(ty) = self.rules.enum_variant_field_types.get(&(
                            owner,
                            variant.to_string(),
                            field.clone(),
                        )) {
                            payload = ty.clone();
                            break;
                        }
                    }
                    self.bind_pattern_tokens(&pattern[start..index], &payload, true);
                } else {
                    index += 1;
                }
            }
            return;
        }
        if pattern.iter().any(|token| token.text == "::") {
            let pattern_path = pattern
                .iter()
                .filter(|token| token.kind == TokKind::Ident || token.text == "::")
                .map(|token| token.text.as_str())
                .collect::<String>();
            self.validate_pattern_owner(&pattern_path, ty);
            return;
        }
        if let Some(token) = pattern.iter().find(|token| {
            token.kind == TokKind::Ident && !matches!(token.text.as_str(), "mut" | "ref" | "_")
        }) {
            self.env.merge(token.text.clone(), ty.clone());
        }
    }

    fn bind_pattern_tokens(&mut self, tokens: &[Token], ty: &ValType, merge: bool) {
        let mut slice = tokens;
        while slice.first().is_some_and(|token| token.text == "mut") {
            slice = &slice[1..];
        }
        if slice.len() >= 2 && slice[0].text == "(" && slice[slice.len() - 1].text == ")" {
            let inner = &slice[1..slice.len() - 1];
            let mut parts: Vec<&[Token]> = Vec::new();
            let mut start = 0usize;
            let mut depth = 0i32;
            for (index, token) in inner.iter().enumerate() {
                match token.text.as_str() {
                    "(" | "[" | "{" => depth += 1,
                    ")" | "]" | "}" => depth -= 1,
                    "," if depth == 0 => {
                        parts.push(&inner[start..index]);
                        start = index + 1;
                    }
                    _ => {}
                }
            }
            if start < inner.len() {
                parts.push(&inner[start..]);
            }
            let elements = match ty {
                ValType::Tuple(items) => items.clone(),
                other => vec![other.clone(); parts.len()],
            };
            for (index, part) in parts.iter().enumerate() {
                let element = elements.get(index).cloned().unwrap_or(ValType::Unknown);
                self.bind_pattern_tokens(part, &element, merge);
            }
            return;
        }
        let name_at = slice
            .iter()
            .position(|token| token.kind == TokKind::Ident && token.text != "mut");
        if let Some(at) = name_at {
            let name = slice[at].text.clone();
            if name == "_" {
                return;
            }
            let bound = if slice.iter().any(|token| token.text == ":") {
                let mut cursor = at + 1;
                parse_type_tokens(slice, &mut cursor, &self.rules.canonical_paths)
            } else if slice.iter().any(|token| token.text == "&") {
                self.unwrap_type(ty)
            } else {
                ty.clone()
            };
            if merge {
                self.env.merge(name, bound);
            } else {
                self.env.insert(name, bound);
            }
        }
    }

    fn parse_struct_literal(&mut self, path: &str) -> ValType {
        self.bump();
        let canonical = self.canonicalize(path);
        let leaf = canonical
            .rsplit("::")
            .next()
            .unwrap_or(&canonical)
            .to_string();
        let parent = canonical.rsplit("::").nth(1).unwrap_or("");
        let is_enum_variant = self.rules.enum_variants.contains_key(parent)
            && self
                .rules
                .enum_variants
                .get(parent)
                .is_some_and(|variants| variants.contains(&leaf));
        if self.rules.enum_variants.contains_key(parent) && !is_enum_variant {
            self.fail(format!(
                "enum `{parent}` has no variant or associated item `{leaf}`"
            ));
        }
        let known_fields: Option<BTreeSet<String>> = self
            .rules
            .struct_fields_by_path
            .get(&canonical)
            .or_else(|| {
                self.rules
                    .struct_fields_by_path
                    .get(&format!("crate::{canonical}"))
            })
            .cloned()
            .or_else(|| {
                self.local_structs
                    .get(&leaf)
                    .map(|fields| fields.keys().cloned().collect())
            });
        while self.pos < self.tokens.len() && !self.is("}") && self.reason.is_none() {
            if self.is("..") {
                self.bump();
                continue;
            }
            if self.is_ident() {
                let field = self.peek().unwrap().to_string();
                self.bump();
                if self.eat(":") {
                    let _ = self.parse_expr();
                    if let Some(fields) = &known_fields {
                        if !fields.contains(&field) && !is_enum_variant {
                            self.fail(format!(
                                "field `{field}` does not exist on the types used here"
                            ));
                        }
                    }
                }
            }
            if self.is(",") {
                self.bump();
            } else {
                break;
            }
        }
        self.eat("}");
        ValType::Nominal {
            path: canonical,
            args: Vec::new(),
        }
    }

    fn deref_type(&self, ty: &ValType) -> ValType {
        match ty {
            ValType::Ref(inner) | ValType::Ptr(inner) => self.deref_type(inner),
            other => other.clone(),
        }
    }

    fn unwrap_type(&self, ty: &ValType) -> ValType {
        match ty {
            ValType::Option(inner)
            | ValType::Iter(inner)
            | ValType::Vec(inner)
            | ValType::Slice(inner)
            | ValType::Ref(inner)
            | ValType::Ptr(inner) => (**inner).clone(),
            ValType::Result(ok, _) => (**ok).clone(),
            _ => ValType::Unknown,
        }
    }

    fn iter_item(&self, ty: &ValType) -> ValType {
        match ty {
            ValType::Iter(inner)
            | ValType::Vec(inner)
            | ValType::Slice(inner)
            | ValType::Option(inner) => (**inner).clone(),
            ValType::Ref(inner) => self.iter_item(inner),
            ValType::Nominal { args, .. } if args.len() == 1 => args[0].clone(),
            _ => ValType::Unknown,
        }
    }

    fn project_field(&mut self, ty: &ValType, field: &str) -> ValType {
        match ty {
            ValType::Ref(inner) | ValType::Ptr(inner) => self.project_field(inner, field),
            ValType::Nominal { path, .. } => {
                let leaf = path.rsplit("::").next().unwrap_or(path).to_string();
                if let Some(fields) = self.local_structs.get(&leaf) {
                    if let Some(field_ty) = fields.get(field) {
                        return field_ty.clone();
                    }
                    self.fail(format!(
                        "field `{field}` does not exist on the types used here"
                    ));
                    return ValType::Unknown;
                }
                for candidate in self.path_variants(path) {
                    if let Some(owner) = self.accessor_exact(&candidate, field) {
                        self.fail(format!(
                            "accessor method `{field}` of `{owner}` is used as a field"
                        ));
                        return ValType::Unknown;
                    }
                    let fields = self.rules.struct_fields_by_path.get(&candidate);
                    if let Some(fields) = fields {
                        if fields.contains(field) {
                            return self
                                .rules
                                .struct_field_val_types
                                .get(&format!("{candidate}::{field}"))
                                .cloned()
                                .or_else(|| {
                                    self.rules
                                        .struct_field_types
                                        .get(&format!("{candidate}::{field}"))
                                        .filter(|paths| paths.len() == 1)
                                        .map(|paths| ValType::Nominal {
                                            path: paths.iter().next().unwrap().clone(),
                                            args: Vec::new(),
                                        })
                                })
                                .unwrap_or(ValType::Unknown);
                        }
                        self.fail(format!(
                            "field `{field}` does not exist on the types used here"
                        ));
                        return ValType::Unknown;
                    }
                    if self.rules.known_enum_paths.contains(&candidate) {
                        self.fail(format!(
                            "field `{field}` does not exist on enum `{candidate}`"
                        ));
                        return ValType::Unknown;
                    }
                }
                if self.is_known_nominal(path)
                    && let Some(owner) = self
                        .rules
                        .accessor_owner_by_leaf_method
                        .get(&(leaf.clone(), field.to_string()))
                {
                    let owner = owner.clone();
                    self.fail(format!(
                        "accessor method `{field}` of `{owner}` is used as a field"
                    ));
                    return ValType::Unknown;
                }
                ValType::Unknown
            }
            ValType::Tuple(items) => field
                .parse::<usize>()
                .ok()
                .and_then(|index| items.get(index).cloned())
                .unwrap_or(ValType::Unknown),
            _ => ValType::Unknown,
        }
    }

    fn method_result(&self, receiver: &ValType, method: &str, args: &[ValType]) -> ValType {
        let item = self.iter_item(receiver);
        match method {
            "into_iter" | "iter" | "iter_mut" => return ValType::Iter(Box::new(item)),
            "enumerate" => {
                return ValType::Iter(Box::new(ValType::Tuple(vec![
                    ValType::Primitive("usize".to_string()),
                    item,
                ])));
            }
            "collect" => return ValType::Vec(Box::new(item)),
            "map" => {
                return ValType::Iter(Box::new(args.first().cloned().unwrap_or(ValType::Unknown)));
            }
            "filter" | "for_each" => return ValType::Iter(Box::new(item)),
            "as_ptr" | "as_mut_ptr" => return ValType::Ptr(Box::new(item)),
            "len" => return ValType::Primitive("usize".to_string()),
            "unwrap" | "expect" => return self.unwrap_type(receiver),
            "clone" | "to_owned" | "to_vec" => return receiver.clone(),
            "addr" | "ptr" | "as_usize" => return ValType::Primitive("usize".to_string()),
            _ => {}
        }
        let base = self.deref_type(receiver);
        if let ValType::Nominal { path, .. } = base {
            if let Some(ty) = self.return_type_for(&path, method) {
                return ty;
            }
        }
        ValType::Unknown
    }

    fn call_path(&self, path: &str, args: &[ValType]) -> ValType {
        let canonical = self.canonicalize(path);
        if matches!(
            canonical.as_str(),
            "std::ptr::read" | "core::ptr::read" | "ptr::read"
        ) {
            return args
                .first()
                .map(|arg| match arg {
                    ValType::Ptr(inner) => (**inner).clone(),
                    other => other.clone(),
                })
                .unwrap_or(ValType::Unknown);
        }
        if canonical.ends_with("::Some") {
            return ValType::Option(Box::new(args.first().cloned().unwrap_or(ValType::Unknown)));
        }
        if canonical.ends_with("::None") {
            return ValType::Option(Box::new(ValType::Unknown));
        }
        if canonical.ends_with("::Ok") {
            return ValType::Result(
                Box::new(args.first().cloned().unwrap_or(ValType::Unknown)),
                Box::new(ValType::Unknown),
            );
        }
        if canonical.ends_with("::Err") {
            return ValType::Result(
                Box::new(ValType::Unknown),
                Box::new(args.first().cloned().unwrap_or(ValType::Unknown)),
            );
        }
        if canonical.ends_with("::from_raw") {
            return args
                .first()
                .map(|arg| match arg {
                    ValType::Ptr(inner) => (**inner).clone(),
                    other => other.clone(),
                })
                .unwrap_or(ValType::Unknown);
        }
        let segments: Vec<&str> = canonical.split("::").collect();
        if segments.len() >= 2 {
            let method = segments[segments.len() - 1].to_string();
            let owner = segments[..segments.len() - 1].join("::");
            if let Some(ty) = self.return_type_for(&owner, &method) {
                return ty;
            }
            if self.is_known_nominal(&owner) {
                return ValType::Nominal {
                    path: owner,
                    args: Vec::new(),
                };
            }
        }
        ValType::Unknown
    }
}

fn innermost_paren_before(code: &str, upto: usize) -> Option<usize> {
    let bytes = code.as_bytes();
    let mut stack: Vec<usize> = Vec::new();
    let mut index = 0usize;
    let mut in_string = false;
    let mut escaped = false;
    while index < upto && index < bytes.len() {
        let ch = bytes[index] as char;
        if in_string {
            if escaped {
                escaped = false;
            } else if ch == '\\' {
                escaped = true;
            } else if ch == '"' {
                in_string = false;
            }
        } else if ch == '"' {
            in_string = true;
        } else if ch == '(' {
            stack.push(index);
        } else if ch == ')' {
            stack.pop();
        }
        index += 1;
    }
    stack.last().copied()
}

fn cast_path_known(valid: &BTreeSet<String>, cast_path: &str) -> bool {
    let normalized = cast_path.trim_start_matches(':');
    let collapsed = collapse_repeated_path_segments(normalized);
    let bare = collapsed.strip_prefix("crate::").unwrap_or(&collapsed);
    if valid.contains(normalized)
        || valid.contains(&format!("crate::{normalized}"))
        || valid.contains(&collapsed)
        || valid.contains(&format!("crate::{collapsed}"))
        || valid.contains(bare)
        || valid.contains(&format!("crate::{bare}"))
    {
        return true;
    }
    let segments: Vec<&str> = normalized
        .split("::")
        .filter(|part| !part.is_empty())
        .collect();
    for start in 0..segments.len().saturating_sub(1) {
        let suffix = segments[start..].join("::");
        if valid.contains(&suffix) || valid.contains(&format!("crate::{suffix}")) {
            return true;
        }
    }
    let cast_segments: Vec<&str> = segments
        .iter()
        .copied()
        .filter(|segment| *segment != "crate")
        .collect();
    if cast_segments.len() >= 2 {
        for valid_path in valid {
            let valid_segments: Vec<&str> = valid_path
                .trim_start_matches(':')
                .split("::")
                .filter(|segment| !segment.is_empty() && *segment != "crate")
                .collect();
            if valid_segments.first() != cast_segments.first()
                || valid_segments.last() != cast_segments.last()
            {
                continue;
            }
            let mut position = 0usize;
            let mut matched = true;
            for segment in &cast_segments {
                while position < valid_segments.len() && valid_segments[position] != *segment {
                    position += 1;
                }
                if position == valid_segments.len() {
                    matched = false;
                    break;
                }
                position += 1;
            }
            if matched {
                return true;
            }
        }
    }
    false
}

fn matching_open_angle(code: &str, close: usize) -> Option<usize> {
    let bytes = code.as_bytes();
    let mut depth = 0usize;
    let mut index = close;
    while index > 0 {
        index -= 1;
        match bytes[index] {
            b'>' => depth += 1,
            b'<' => {
                if depth == 0 {
                    return Some(index);
                }
                depth -= 1;
            }
            _ => {}
        }
    }
    None
}

fn split_type_path_args(text: &str) -> Option<(&str, &str)> {
    let bytes = text.as_bytes();
    let mut open = None;
    let mut depth = 0usize;
    let mut index = 0usize;
    while index < bytes.len() {
        match bytes[index] {
            b'<' => {
                if open.is_none() {
                    open = Some(index);
                }
                depth += 1;
            }
            b'>' => {
                if depth == 0 {
                    return None;
                }
                depth -= 1;
            }
            b'-' if bytes.get(index + 1) == Some(&b'>') => index += 1,
            _ => {}
        }
        index += 1;
    }
    let open = open?;
    if depth != 0 {
        return None;
    }
    let trimmed = text.trim_end();
    if !trimmed.ends_with('>') {
        return None;
    }
    let close = trimmed.len() - 1;
    if close <= open {
        return None;
    }
    let base = trimmed[..open].trim().trim_end_matches("::").trim();
    if base.is_empty() {
        return None;
    }
    Some((base, &trimmed[open + 1..close]))
}

fn path_leaf(path: &str) -> &str {
    let trimmed = path.trim().trim_start_matches("::");
    trimmed.rsplit("::").next().unwrap_or(trimmed).trim()
}

fn scalar_default_leaf(leaf: &str) -> bool {
    matches!(
        leaf,
        "i8" | "i16" | "i32" | "i64" | "i128" | "isize" | "u8" | "u16" | "u32" | "u64"
            | "u128" | "usize" | "f32" | "f64" | "bool" | "char" | "String" | "str"
    )
}

fn leaf_is_generic_path(leaf: &str, rules: &FullSurfaceRules) -> bool {
    rules.generic_paths.iter().any(|path| {
        path == leaf
            || path.ends_with(&format!("::{leaf}"))
            || path.rsplit("::").next() == Some(leaf)
    })
}

fn placeholder_default_args(args: &[String], rules: &FullSurfaceRules, leaf: &str) -> bool {
    leaf_is_generic_path(leaf, rules)
        && args
            .iter()
            .find(|arg| !arg.trim().starts_with('\''))
            .is_some_and(|arg| matches!(arg.trim(), "i32" | "f64"))
}

fn default_impl_known(path: &str, rules: &FullSurfaceRules) -> bool {
    let path = path.trim().trim_start_matches("::");
    let leaf = path_leaf(path);
    if !leaf
        .chars()
        .next()
        .is_some_and(|ch| ch.is_ascii_uppercase())
    {
        return false;
    }
    if !rules.default_impls.is_empty() {
        if rules.default_impl_paths_available {
            return crate::rustdep::docs::default_impl_path_matches(path, &rules.default_impls);
        }
        return rules.default_impls.contains(leaf);
    }
    rules
        .impl_traits_by_leaf
        .get(leaf)
        .is_some_and(|traits| traits.contains("Default"))
}

fn default_arg_type_ok(arg: &str, rules: &FullSurfaceRules) -> bool {
    let mut text = arg.trim();
    if text.is_empty() {
        return false;
    }
    if text.starts_with('\'') {
        return true;
    }
    if text == "()" {
        return true;
    }
    loop {
        let Some(rest) = text.strip_prefix('&') else {
            break;
        };
        let rest = rest.trim_start();
        let rest = if let Some(lifetime) = rest.strip_prefix('\'') {
            let end = lifetime
                .find(|ch: char| ch.is_whitespace() || ch == ',')
                .unwrap_or(lifetime.len());
            rest[1 + end..].trim_start()
        } else {
            rest
        };
        text = rest.strip_prefix("mut ").unwrap_or(rest).trim_start();
        if text.starts_with('\'') {
            return true;
        }
    }
    if text.starts_with('*')
        || text.starts_with("dyn ")
        || text.starts_with("impl ")
        || text.starts_with("fn(")
    {
        return false;
    }
    if let Some((base, args)) = split_type_path_args(text) {
        let leaf = path_leaf(base);
        if !default_impl_known(base, rules) {
            return false;
        }
        let args = split_top_level_commas(args);
        return !args.is_empty()
            && !placeholder_default_args(&args, rules, leaf)
            && args
                .iter()
                .all(|arg| default_arg_type_ok(arg, rules));
    }
    let leaf = path_leaf(text);
    if scalar_default_leaf(leaf) {
        return true;
    }
    default_impl_known(text, rules)
}

fn split_top_level_as(text: &str) -> Option<usize> {
    let bytes = text.as_bytes();
    let mut depth = 0i32;
    let mut index = 0usize;
    while index < bytes.len() {
        match bytes[index] {
            b'<' | b'(' | b'[' => depth += 1,
            b'>' | b')' | b']' => depth -= 1,
            b' ' if depth == 0 && text[index..].starts_with(" as ") => return Some(index),
            _ => {}
        }
        index += 1;
    }
    None
}

fn angle_default_call_is_valid(
    code: &str,
    open: usize,
    close: usize,
    rules: &FullSurfaceRules,
) -> bool {
    let inner = code[open + 1..close].trim();
    if inner.is_empty() {
        return false;
    }
    let before = code[..open].trim_end();
    if let Some(outer) = before.strip_suffix("::") {
        let outer = outer.trim_end();
        let start = outer
            .rfind(|ch: char| !(ch.is_ascii_alphanumeric() || ch == '_' || ch == ':'))
            .map(|index| index + 1)
            .unwrap_or(0);
        let outer_path = &outer[start..];
        let outer_leaf = path_leaf(outer_path);
        if !default_impl_known(outer_path, rules) {
            return false;
        }
        let args = split_top_level_commas(inner);
        return !args.is_empty()
            && !placeholder_default_args(&args, rules, outer_leaf)
            && args
                .iter()
                .all(|arg| default_arg_type_ok(arg, rules));
    }
    if let Some(as_at) = split_top_level_as(inner) {
        let owner = inner[..as_at].trim();
        let trait_path = inner[as_at + 4..].trim();
        return path_leaf(trait_path) == "Default" && default_arg_type_ok(owner, rules);
    }
    default_arg_type_ok(inner, rules)
}

fn split_top_level_commas(text: &str) -> Vec<String> {
    let mut parts: Vec<String> = Vec::new();
    let mut current = String::new();
    let mut depth = 0i32;
    for ch in text.chars() {
        match ch {
            '<' | '(' | '[' => {
                depth += 1;
                current.push(ch);
            }
            '>' | ')' | ']' => {
                depth -= 1;
                current.push(ch);
            }
            ',' if depth == 0 => {
                parts.push(current.trim().to_string());
                current = String::new();
            }
            _ => current.push(ch),
        }
    }
    if !current.trim().is_empty() || !parts.is_empty() {
        parts.push(current.trim().to_string());
    }
    parts
}

fn full_surface_drop_reason(code: &str, rules: &FullSurfaceRules) -> Option<String> {
    if code.contains("MaybeUninit") && code.contains(".as_slice()") {
        return Some(
            "MaybeUninit slice is passed by immutable slice where mutable is required".to_string(),
        );
    }
    if code.contains("$external") {
        return Some("generated code leaks the $external path marker".to_string());
    }
    {
        let mut search = 0usize;
        while let Some(found) = code[search..].find("->") {
            let after_arrow = search + found + 2;
            let rest = code[after_arrow..].trim_start();
            if let Some(after_ref) = rest.strip_prefix('&')
                && !after_ref.starts_with('\'')
            {
                return Some(
                    "generated signature returns a borrowed reference without a lifetime"
                        .to_string(),
                );
            }
            search = after_arrow;
        }
    }
    {
        let mut search = 0usize;
        while let Some(found) = code[search..].find(">::default()") {
            let close = search + found;
            if let Some(open) = matching_open_angle(code, close)
                && !angle_default_call_is_valid(code, open, close, rules)
            {
                return Some(
                    "generic type `::default()` call may not satisfy its Default bounds"
                        .to_string(),
                );
            }
            search = close + 1;
        }
    }
    if !rules.generic_trait_leaves.is_empty() {
        let mut search = 0usize;
        while let Some(found) = code[search..].find(" as ") {
            let path_start = search + found + 4;
            let (path, end) = parse_path_token_at(code, path_start);
            if !path.is_empty() && code[end..].starts_with(">::") {
                let leaf = path.rsplit("::").next().unwrap_or("");
                if rules.generic_trait_leaves.contains(leaf) {
                    return Some(format!(
                        "generic trait `{leaf}` is used without type arguments"
                    ));
                }
            }
            search = path_start;
        }
    }
    let present_generic_paths = rules.generic_path_ac.present(code);
    for (index, path) in rules.generic_paths.iter().enumerate() {
        if !present_generic_paths.contains(&index) {
            continue;
        }
        let mut search = 0usize;
        while let Some(found) = code[search..].find(path.as_str()) {
            let start = search + found;
            let after = start + path.len();
            if code[after..]
                .chars()
                .next()
                .is_some_and(|ch| ch.is_ascii_alphanumeric() || ch == '_')
            {
                search = after;
                continue;
            }
            let rest = code[after..].trim_start();
            if rest.starts_with("::") {
                search = after;
                continue;
            }
            let prev_char = code[..start].chars().rev().find(|ch| !ch.is_whitespace());
            let expression_context = innermost_paren_before(code, start).is_some()
                || matches!(prev_char, Some('=' | '>'));
            let ctor_call = rest.strip_prefix("::").is_some_and(|tail| {
                let segment = word_at(tail, 0);
                if segment.is_empty() {
                    return false;
                }
                if segment == "new" || segment.starts_with("new_") {
                    return true;
                }
                let after_seg = tail[segment.len()..].trim_start();
                segment != "default"
                    && after_seg.starts_with('(')
                    && after_seg[1..]
                        .trim_start()
                        .chars()
                        .next()
                        .is_some_and(|ch| ch != ')')
            });
            let expression_position = rest.starts_with('{')
                || ctor_call
                || (expression_context
                    && rest.strip_prefix("::").is_some_and(|tail| {
                        let segment = word_at(tail, 0);
                        !segment.is_empty()
                    }));
            if !rest.starts_with('<') && !rest.starts_with("::<") && !expression_position {
                return Some(format!(
                    "generic type `{path}` is used without generic arguments"
                ));
            }
            search = after;
        }
    }
    let present_generic_bounds = rules.generic_bound_ac.present(code);
    for (index, (path, (lifetimes, bounds))) in rules.generic_bounds.iter().enumerate() {
        if !present_generic_bounds.contains(&index) {
            continue;
        }
        let mut search = 0usize;
        while let Some(found) = code[search..].find(path.as_str()) {
            let start = search + found;
            let open = start + path.len();
            let open = if code[open..].starts_with("::<") {
                open + 2
            } else if code[open..].starts_with('<') {
                open
            } else {
                search = open;
                continue;
            };
            if let Some(args) = parse_generic_args(code, open) {
                let after_args = if code.as_bytes().get(open) == Some(&b'<') {
                    skip_balanced(code, open, b'<', b'>')
                } else {
                    open
                };
                let literal_or_expr = code[after_args..].trim_start().starts_with('{');
                if !literal_or_expr {
                    if let Some(reason) = placeholder_bound_violation(
                        &args,
                        *lifetimes,
                        bounds,
                        rules,
                    ) {
                        return Some(format!("generic type `{path}`: {reason}"));
                    }
                }
                search = after_args.max(open + 1);
            } else {
                search = open;
            }
        }
    }
    let present_fn_any = rules.fn_any_bound_ac.present(code);
    for (index, (method, bounds)) in rules.fn_any_bounds.iter().enumerate() {
        if !present_fn_any.contains(&index) {
            continue;
        }
        let needle = format!("{method}::<");
        let mut search = 0usize;
        while let Some(found) = code[search..].find(&needle) {
            let start = search + found;
            let open = start + method.len() + 2;
            if let Some(args) = parse_generic_args(code, open) {
                let first_typed = args.iter().find(|arg| !arg.trim().starts_with('\''));
                if let Some(first) = first_typed {
                    let name = first.trim();
                    const SCALARS: [&str; 16] = [
                        "i8", "i16", "i32", "i64", "i128", "isize", "u8", "u16", "u32", "u64",
                        "u128", "usize", "f32", "f64", "bool", "String",
                    ];
                    const SCALAR_SAFE: [&str; 16] = [
                        "Send",
                        "Sync",
                        "Sized",
                        "Unpin",
                        "Static",
                        "Clone",
                        "Copy",
                        "Debug",
                        "Default",
                        "PartialEq",
                        "Eq",
                        "PartialOrd",
                        "Ord",
                        "Hash",
                        "Display",
                        "ToString",
                    ];
                    if SCALARS.contains(&name)
                        && bounds.iter().any(|trait_name| {
                            let short = trait_name.rsplit("::").next().unwrap_or(trait_name);
                            !SCALAR_SAFE.contains(&short)
                                && !rules.blanket_traits.contains(short)
                                && !scalar_bound_supported(name, trait_name, rules)
                        })
                    {
                        return Some(format!(
                            "generic fn `{method}`: scalar `{name}` cannot satisfy its bounds"
                        ));
                    }
                }
            }
            search = open;
        }
    }
    let present_fn_bounds = rules.fn_bound_ac.present(code);
    for (index, (method, (lifetimes, bounds))) in rules.fn_bounds.iter().enumerate() {
        if !present_fn_bounds.contains(&index) {
            continue;
        }
        let needle = format!("{method}::<");
        let mut search = 0usize;
        while let Some(found) = code[search..].find(&needle) {
            let start = search + found;
            let open = start + method.len() + 2;
            if let Some(args) = parse_generic_args(code, open) {
                if let Some(reason) =
                    placeholder_bound_violation(&args, *lifetimes, bounds, rules)
                {
                    return Some(format!("generic fn `{method}`: {reason}"));
                }
                const SCALAR_SAFE: [&str; 16] = [
                    "Send",
                    "Sync",
                    "Sized",
                    "Unpin",
                    "Static",
                    "Clone",
                    "Copy",
                    "Debug",
                    "Default",
                    "PartialEq",
                    "Eq",
                    "PartialOrd",
                    "Ord",
                    "Hash",
                    "Display",
                    "ToString",
                ];
                let typed_args: Vec<&String> = args
                    .iter()
                    .filter(|arg| !arg.trim().starts_with('\''))
                    .collect();
                for (param_index, arg) in typed_args.iter().enumerate() {
                    let Some(param_bounds) = bounds.get(param_index) else {
                        continue;
                    };
                    let leaf = arg
                        .trim()
                        .trim_start_matches("&mut ")
                        .trim_start_matches("& ")
                        .rsplit("::")
                        .next()
                        .unwrap_or(arg.trim())
                        .split('<')
                        .next()
                        .unwrap_or(arg.trim())
                        .trim();
                    let std_range_impls: BTreeSet<String> = if leaf == "Range" {
                        BTreeSet::from([
                            "RangeBounds".to_string(),
                            "Iterator".to_string(),
                            "Clone".to_string(),
                            "Debug".to_string(),
                        ])
                    } else {
                        BTreeSet::new()
                    };
                    let std_impls: BTreeSet<String> = if matches!(leaf, "String" | "str") {
                        BTreeSet::from([
                            "AsRef".to_string(),
                            "Into".to_string(),
                            "From".to_string(),
                            "Deref".to_string(),
                            "Display".to_string(),
                            "Clone".to_string(),
                            "Debug".to_string(),
                        ])
                    } else {
                        BTreeSet::new()
                    };
                    let mut impls = match rules.impl_traits_by_leaf.get(leaf).cloned() {
                        Some(impls) => impls,
                        None if !std_range_impls.is_empty() || !std_impls.is_empty() => {
                            BTreeSet::new()
                        }
                        None => continue,
                    };
                    impls.extend(std_range_impls);
                    impls.extend(std_impls);
                    let impls = &impls;
                    if let Some(trait_name) = param_bounds.iter().find(|trait_name| {
                        let short = trait_name.rsplit("::").next().unwrap_or(trait_name);
                        !SCALAR_SAFE.contains(&short)
                            && !rules.blanket_traits.contains(short)
                            && !impls.contains(short)
                    }) {
                        return Some(format!(
                            "generic fn `{method}`: type `{leaf}` does not implement bound `{trait_name}`"
                        ));
                    }
                }
            }
            search = open;
        }
    }
    if let Some(reason) = SurfaceChecker::new(rules, code).run() {
        return Some(reason);
    }
    let present_enums = rules.enum_variant_ac.present(code);
    for (index, (enum_name, variants)) in rules.enum_variants.iter().enumerate() {
        if !present_enums.contains(&index) {
            continue;
        }
        let needle = format!("{enum_name}::");
        let mut search = 0usize;
        while let Some(found) = code[search..].find(&needle) {
            let start = search + found;
            let segment_start = start + needle.len();
            let segment = word_at(code, segment_start);
            let after_segment = segment_start + segment.len();
            if code[after_segment..].starts_with("::")
                && !segment.is_empty()
                && !variants.contains(segment)
                && !rules
                    .assoc_names
                    .get(enum_name)
                    .is_some_and(|names| names.contains(segment))
            {
                return Some(format!(
                    "enum `{enum_name}` has no variant or associated item `{segment}`"
                ));
            }
            search = segment_start.max(start + 1);
        }
    }
    let present_routed = rules.routed_ac.present(code);
    for (index, (module, root)) in rules.routed_needles.iter().enumerate() {
        if present_routed.contains(&index) {
            return Some(format!("`{module}` does not reexport crate `{root}`"));
        }
    }
    {
        let mut search = 0usize;
        while let Some(found) = code[search..].find("crate::") {
            let start = search + found + 7;
            let root = word_at(code, start);
            if !root.is_empty()
                && root
                    .chars()
                    .next()
                    .is_some_and(|ch| ch.is_ascii_lowercase())
                && !rules.declared_roots.contains(root)
                && !matches!(root, "std" | "core" | "alloc" | "self")
            {
                return Some(format!(
                    "crate root `{root}` has no generated module wrapper"
                ));
            }
            search = start + root.len().max(1);
        }
    }
    {
        let mut search = 0usize;
        while let Some(found) = code[search..].find("Rnx") {
            let start = search + found;
            let name = word_at(code, start);
            if name.ends_with("Impl")
                && name.len() > 4
                && !rules.defined_impls.contains(name)
                && !code.contains(&format!("struct {name}"))
            {
                return Some(format!("handler type `{name}` has no generated definition"));
            }
            search = start + name.len().max(1);
        }
    }
    {
        let mut search = 0usize;
        while let Some(found) = code[search..].find("match ") {
            let at = search + found;
            let scrutinee_start = at + 6;
            let var = word_at(code, scrutinee_start);
            let mut after_var = scrutinee_start + var.len();
            while after_var < code.len() && (code.as_bytes()[after_var] as char).is_whitespace() {
                after_var += 1;
            }
            if !var.is_empty() && code[after_var..].starts_with('{') {
                let needle = format!("({var})");
                let mut binding_payload: Option<String> = None;
                let mut binding_enum: Option<String> = None;
                let mut needle_search = 0usize;
                while let Some(bfound) = code[needle_search..at].find(&needle) {
                    let bat = needle_search + bfound;
                    let before = code[..bat].trim_end();
                    if before.ends_with("::") || before.contains("::") {
                        if let Some(colons) = before.rfind("::") {
                            let variant = word_at(before, colons + 2);
                            if !variant.is_empty() && colons + 2 + variant.len() == before.len() {
                                let qualifier = &before[..colons];
                                let enum_leaf =
                                    qualifier.rsplit("::").next().unwrap_or("").to_string();
                                if let Some(payload) = rules
                                    .enum_variant_payload_leaf
                                    .get(&(enum_leaf.clone(), variant.to_string()))
                                {
                                    binding_payload = Some(payload.clone());
                                    binding_enum = Some(enum_leaf);
                                }
                            }
                        }
                    }
                    needle_search = bat + needle.len();
                }
                if let (Some(payload_leaf), Some(_enum_leaf)) = (&binding_payload, &binding_enum) {
                    let mut pattern_start = after_var + 1;
                    while pattern_start < code.len()
                        && (code.as_bytes()[pattern_start] as char).is_whitespace()
                    {
                        pattern_start += 1;
                    }
                    let (pattern_path, _) = parse_path_token_at(code, pattern_start);
                    if pattern_path.contains("::") {
                        let parent = pattern_path.rsplit("::").nth(1).unwrap_or("");
                        if rules.enum_variants.contains_key(parent) && parent != payload_leaf {
                            return Some(format!(
                                "match pattern `{pattern_path}` does not match the type `{payload_leaf}` of binding `{var}`"
                            ));
                        }
                    }
                }
            }
            search = at + 6;
        }
    }
    {
        let bytes = code.as_bytes();
        let mut index = 0usize;
        while index + 1 < bytes.len() {
            if bytes[index] == b' ' && bytes[index + 1] == b'{' {
                let mut start = index;
                while start > 0 {
                    let ch = bytes[start - 1] as char;
                    if ch.is_ascii_alphanumeric() || ch == '_' || ch == ':' {
                        start -= 1;
                    } else {
                        break;
                    }
                }
                let literal_path = &code[start..index];
                let leaf = literal_path.rsplit("::").next().unwrap_or("");
                let literal_parent = literal_path.rsplit("::").nth(1).unwrap_or("");
                if literal_path.contains("::")
                    && leaf
                        .chars()
                        .next()
                        .is_some_and(|ch| ch.is_ascii_uppercase())
                    && !literal_parent.is_empty()
                {
                    {
                        let normalized_literal = normalize_type_path(literal_path);
                        let mut field_depth = 0i32;
                        let mut literal_end = code.len();
                        let mut scan = index + 1;
                        let literal_bytes = code.as_bytes();
                        let mut in_string = false;
                        let mut escaped = false;
                        while scan < literal_bytes.len() {
                            let ch = literal_bytes[scan] as char;
                            if in_string {
                                if escaped {
                                    escaped = false;
                                } else if ch == '\\' {
                                    escaped = true;
                                } else if ch == '"' {
                                    in_string = false;
                                }
                            } else if ch == '"' {
                                in_string = true;
                            } else if ch == '{' {
                                field_depth += 1;
                            } else if ch == '}' {
                                field_depth -= 1;
                                if field_depth == 0 {
                                    literal_end = scan;
                                    break;
                                }
                            }
                            scan += 1;
                        }
                        let body = &code[index + 2..literal_end];
                        let mut parts: Vec<String> = Vec::new();
                        let mut current = String::new();
                        let mut depth = 0i32;
                        let mut in_string = false;
                        let mut escaped = false;
                        for ch in body.chars() {
                            if in_string {
                                current.push(ch);
                                if escaped {
                                    escaped = false;
                                } else if ch == '\\' {
                                    escaped = true;
                                } else if ch == '"' {
                                    in_string = false;
                                }
                                continue;
                            }
                            match ch {
                                '"' => {
                                    in_string = true;
                                    current.push(ch);
                                }
                                '(' | '[' | '{' => {
                                    depth += 1;
                                    current.push(ch);
                                }
                                ')' | ']' | '}' => {
                                    depth -= 1;
                                    current.push(ch);
                                }
                                ',' if depth == 0 => {
                                    parts.push(current.trim().to_string());
                                    current = String::new();
                                }
                                _ => current.push(ch),
                            }
                        }
                        if !current.trim().is_empty() {
                            parts.push(current.trim().to_string());
                        }
                        for part in parts {
                            let Some(colon_at) = part.find(':') else {
                                continue;
                            };
                            if part[colon_at..].starts_with("::") {
                                continue;
                            }
                            let field_name = part[..colon_at].trim();
                            let field_expr = part[colon_at + 1..].trim();
                            if field_name.is_empty() || field_name == ".." {
                                continue;
                            }
                            let leaf_key = if rules.enum_variants.contains_key(literal_parent) {
                                format!("{literal_parent}::{leaf}::{field_name}")
                            } else {
                                format!("{leaf}::{field_name}")
                            };
                            let expected = rules
                                .literal_field_expected_leaf
                                .get(&format!("{normalized_literal}::{field_name}"))
                                .or_else(|| {
                                    rules
                                        .literal_field_expected_leaf
                                        .get(&format!("crate::{normalized_literal}::{field_name}"))
                                })
                                .or_else(|| rules.literal_field_expected_leaf.get(&leaf_key))
                                .filter(|value| value.as_str() != "?");

                            if let Some(expected_leaf) = expected {
                                let rendered_string = field_expr.ends_with(".into_owned()")
                                    || field_expr.starts_with("String::");
                                if rendered_string && expected_leaf == "str" {
                                    return Some(format!(
                                        "struct literal field `{field_name}` of `{literal_path}` has mismatched type"
                                    ));
                                }
                            }
                        }
                    }
                    let stack = paren_stack_before(code, start);
                    if let Some(&innermost) = stack.last() {
                        let segment = &code[innermost + 1..start];
                        let nested_or_arm = segment.contains("=>")
                            || segment.contains('{')
                            || segment
                                .split(|ch: char| !(ch.is_ascii_alphanumeric() || ch == '_'))
                                .any(|word| word == "match");
                        let call_word_at = |open_paren: usize| -> &str {
                            let mut word_start = open_paren;
                            while word_start > 0 {
                                let ch = code.as_bytes()[word_start - 1] as char;
                                if ch.is_ascii_alphanumeric() || ch == '_' {
                                    word_start -= 1;
                                } else {
                                    break;
                                }
                            }
                            &code[word_start..open_paren]
                        };
                        let innermost_word = call_word_at(innermost);
                        let wrapper_ctor = matches!(innermost_word, "Some" | "Ok" | "Err");
                        if !wrapper_ctor && !nested_or_arm {
                            for &open_paren in stack.iter().rev() {
                                let call_word = call_word_at(open_paren);
                                if call_word.is_empty() {
                                    continue;
                                }
                                let call_start = open_paren - call_word.len();
                                if !code[..call_start].ends_with("::") {
                                    continue;
                                }
                                let qualifier_end = call_start - 2;
                                let mut qualifier_start = qualifier_end;
                                loop {
                                    if qualifier_start == 0 {
                                        break;
                                    }
                                    let ch = code.as_bytes()[qualifier_start - 1] as char;
                                    if ch.is_ascii_alphanumeric() || ch == '_' || ch == ':' {
                                        qualifier_start -= 1;
                                    } else if ch == '>' {
                                        let mut depth = 0i32;
                                        let mut scan = qualifier_start;
                                        let mut open_at = None;
                                        while scan > 0 {
                                            scan -= 1;
                                            let sch = code.as_bytes()[scan] as char;
                                            if sch == '>' {
                                                depth += 1;
                                            } else if sch == '<' {
                                                depth -= 1;
                                                if depth == 0 {
                                                    open_at = Some(scan);
                                                    break;
                                                }
                                            }
                                        }
                                        match open_at {
                                            Some(open) => qualifier_start = open,
                                            None => break,
                                        }
                                    } else {
                                        break;
                                    }
                                }
                                let qualifier =
                                    strip_generic_groups(&code[qualifier_start..qualifier_end]);
                                if let Some(parent) = qualifier.rsplit("::").nth(1) {
                                    let reexported =
                                        rules.type_paths_by_leaf.get(leaf).is_some_and(|valid| {
                                            valid.iter().any(|path| {
                                                path.contains(&format!("::{parent}::"))
                                                    || path.starts_with(&format!("{parent}::"))
                                                    || path
                                                        .starts_with(&format!("crate::{parent}::"))
                                            })
                                        });
                                    if parent != literal_parent && !reexported {
                                        return Some(format!(
                                            "struct literal `{literal_path}` does not match the enclosing call `{parent}`"
                                        ));
                                    }
                                }
                                break;
                            }
                        }
                    }
                }
            }
            index += 1;
        }
    }
    {
        let mut search = 0usize;
        while let Some(found) = code[search..].find("as *const ") {
            let start = search + found + 10;
            let cast_path = {
                let mut end = 0usize;
                for ch in code[start..].chars() {
                    if ch.is_ascii_alphanumeric() || ch == '_' || ch == ':' {
                        end += ch.len_utf8();
                    } else {
                        break;
                    }
                }
                &code[start..start + end]
            };
            if cast_path.contains("::") {
                let leaf = cast_path.rsplit("::").next().unwrap_or("");
                let cast_parent = cast_path.rsplit("::").nth(1).unwrap_or("");
                if let Some(valid) = rules.type_paths_by_leaf.get(leaf) {
                    let std_root = cast_path
                        .trim_start_matches(':')
                        .split("::")
                        .next()
                        .is_some_and(|root| matches!(root, "std" | "core" | "alloc"));
                    if !std_root && !cast_path_known(valid, cast_path) {
                        return Some(format!(
                            "cast type `{cast_path}` is not a known path for `{leaf}`"
                        ));
                    }
                }
                {
                    let stack = paren_stack_before(code, start);
                    for &open in stack.iter().rev() {
                        let mut word_start = open;
                        while word_start > 0 {
                            let ch = code.as_bytes()[word_start - 1] as char;
                            if ch.is_ascii_alphanumeric() || ch == '_' {
                                word_start -= 1;
                            } else {
                                break;
                            }
                        }
                        let method = &code[word_start..open];
                        if method.is_empty() || !code[..word_start].ends_with("::") {
                            continue;
                        }
                        let qualifier_end = word_start - 2;
                        let mut qualifier_start = qualifier_end;
                        while qualifier_start > 0 {
                            let ch = code.as_bytes()[qualifier_start - 1] as char;
                            if ch.is_ascii_alphanumeric() || ch == '_' || ch == ':' {
                                qualifier_start -= 1;
                            } else {
                                break;
                            }
                        }
                        let qualifier = strip_generic_groups(&code[qualifier_start..qualifier_end]);
                        let owner_leaf = qualifier.rsplit("::").next().unwrap_or("").to_string();
                        let Some(variants) = rules
                            .method_param_leaves
                            .get(&(owner_leaf.clone(), method.to_string()))
                        else {
                            continue;
                        };
                        let mut depth = 0i32;
                        let mut brace_depth = 0i32;
                        let mut commas = 0usize;
                        let mut in_string = false;
                        let mut escaped = false;
                        for ch in code[open + 1..start].chars() {
                            if in_string {
                                if escaped {
                                    escaped = false;
                                } else if ch == '\\' {
                                    escaped = true;
                                } else if ch == '"' {
                                    in_string = false;
                                }
                                continue;
                            }
                            match ch {
                                '"' => in_string = true,
                                '(' => depth += 1,
                                ')' => depth -= 1,
                                '{' => brace_depth += 1,
                                '}' => brace_depth -= 1,
                                ',' if depth == 0 => commas += 1,
                                _ => {}
                            }
                        }
                        let segment_start = code[open..start]
                            .rfind(|ch| ch == ',' || ch == '{')
                            .map(|pos| open + pos + 1)
                            .unwrap_or(open + 1);
                        let segment = &code[segment_start..start];
                        let read_form = segment.contains("ptr::read((");
                        let boxed_form = segment.contains("Box::new(");
                        let reference_form = segment.contains("&*(");
                        let nested_call = paren_stack_before(code, start).iter().any(|&op| {
                            if op <= open {
                                return false;
                            }
                            let mut word_start = op;
                            while word_start > 0 {
                                let ch = code.as_bytes()[word_start - 1] as char;
                                if ch.is_ascii_alphanumeric() || ch == '_' {
                                    word_start -= 1;
                                } else {
                                    break;
                                }
                            }
                            word_start < op
                        });
                        let hint_key = method.replace('_', "").to_lowercase();
                        let hinted = rules
                            .call_site_hints
                            .get(method)
                            .or_else(|| rules.call_site_hints.get(&hint_key))
                            .is_some_and(|hints| {
                                hints
                                    .iter()
                                    .any(|path| path.last().is_some_and(|last| last == leaf))
                            });
                        let fire = !hinted
                            && !variants.is_empty()
                            && variants.iter().all(|(params, bounds)| {
                                let Some(param_leaf) = params.get(commas) else {
                                    return false;
                                };
                                let leaf_matches = |candidate: &str| {
                                    candidate == leaf
                                        || (candidate.starts_with(leaf)
                                            && candidate[leaf.len()..]
                                                .chars()
                                                .next()
                                                .is_some_and(|ch| ch.is_ascii_uppercase()))
                                };
                                if param_leaf.is_empty()
                                    || matches!(param_leaf.as_str(), "Self" | "_" | "T")
                                    || leaf_matches(param_leaf)
                                {
                                    return false;
                                }
                                if commas == 0
                                    && params.first().is_some_and(|first| {
                                        first == &owner_leaf || first == "Self"
                                    })
                                    && params
                                        .get(commas + 1)
                                        .is_some_and(|next| leaf_matches(next))
                                {
                                    return false;
                                }
                                if param_leaf.len() > 1 {
                                    if brace_depth > 0 && reference_form {
                                        return false;
                                    }
                                    if nested_call && (boxed_form || !read_form) {
                                        return false;
                                    }
                                    return param_leaf != leaf;
                                }
                                let Some(param_bounds) = bounds.get(commas) else {
                                    return false;
                                };
                                let cast_impls = rules.impl_traits_by_leaf.get(leaf);
                                param_bounds.iter().any(|trait_name| {
                                    let short =
                                        trait_name.rsplit("::").next().unwrap_or(trait_name);
                                    !matches!(
                                        short,
                                        "Send"
                                            | "Sync"
                                            | "Sized"
                                            | "Unpin"
                                            | "Clone"
                                            | "Copy"
                                            | "Debug"
                                            | "Default"
                                            | "PartialEq"
                                            | "Eq"
                                            | "PartialOrd"
                                            | "Ord"
                                            | "Hash"
                                            | "Display"
                                            | "ToString"
                                    ) && !rules.blanket_traits.contains(short)
                                        && !cast_impls.is_some_and(|impls| impls.contains(short))
                                })
                            });
                        if fire {
                            return Some(format!(
                                "cast type `{cast_path}` does not match the enclosing call"
                            ));
                        }
                        break;
                    }
                }
                let window_start = start.saturating_sub(256);
                let window = &code[window_start..start];
                let mut qualifier_parent: Option<String> = None;
                let mut qualifier_full: Option<String> = None;
                let mut qualifier_method: Option<String> = None;
                let mut qsearch = 0usize;
                while let Some(qfound) = window[qsearch..].find("::") {
                    let method_start = qsearch + qfound + 2;
                    let method = word_at(window, method_start);
                    let after_method = method_start + method.len();
                    if !method.is_empty()
                        && (window[after_method..].trim_start().starts_with('(')
                            || window[after_method..].trim_start().starts_with("::<"))
                    {
                        let mut qualifier_start = qsearch + qfound;
                        while qualifier_start > 0 {
                            let ch = window.as_bytes()[qualifier_start - 1] as char;
                            if ch.is_ascii_alphanumeric() || ch == '_' || ch == ':' {
                                qualifier_start -= 1;
                            } else {
                                break;
                            }
                        }
                        let qualifier = &window[qualifier_start..qsearch + qfound];
                        if qualifier.rsplit("::").next() == Some(leaf) {
                            qualifier_parent = qualifier.rsplit("::").nth(1).map(str::to_string);
                            qualifier_full = Some(qualifier.to_string());
                            qualifier_method = Some(method.to_string());
                        }
                    }
                    qsearch = method_start.max(qsearch + qfound + 1);
                }
                if let Some(parent) = qualifier_parent {
                    let same_type_path = qualifier_full.as_deref().is_some_and(|qualifier| {
                        fn path_segments(path: &str) -> Vec<&str> {
                            path.trim_start_matches(':')
                                .split("::")
                                .filter(|segment| !segment.is_empty() && *segment != "crate")
                                .collect()
                        }
                        fn is_subsequence(short: &[&str], long: &[&str]) -> bool {
                            let mut rest = long.iter();
                            short.iter().all(|segment| rest.by_ref().any(|candidate| candidate == segment))
                        }
                        let cast_segments = path_segments(cast_path);
                        let qualifier_segments = path_segments(qualifier);
                        is_subsequence(&cast_segments, &qualifier_segments)
                            || is_subsequence(&qualifier_segments, &cast_segments)
                    });
                    if parent != cast_parent && !same_type_path {
                        return Some(format!(
                            "cast type `{cast_path}` does not match the enclosing call"
                        ));
                    }
                }
                if qualifier_method
                    .as_deref()
                    .is_some_and(|method| method.starts_with("from_"))
                {
                    if let Some(valid) = rules.type_paths_by_leaf.get(leaf) {
                        let distinct: BTreeSet<&str> = valid
                            .iter()
                            .map(|path| path.strip_prefix("crate::").unwrap_or(path))
                            .collect();
                        if distinct.len() > 1 {
                            return Some(format!(
                                "cast type `{cast_path}` is ambiguous between same-named types in a from_* constructor"
                            ));
                        }
                    }
                }
            }
            search = start + cast_path.len().max(1);
        }
        search = 0usize;
        while let Some(found) = code[search..].find("as *mut ") {
            let start = search + found + 8;
            let cast_path = {
                let mut end = 0usize;
                for ch in code[start..].chars() {
                    if ch.is_ascii_alphanumeric() || ch == '_' || ch == ':' {
                        end += ch.len_utf8();
                    } else {
                        break;
                    }
                }
                &code[start..start + end]
            };
            if cast_path.contains("::") {
                let leaf = cast_path.rsplit("::").next().unwrap_or("");
                if let Some(valid) = rules.type_paths_by_leaf.get(leaf) {
                    let std_root = cast_path
                        .trim_start_matches(':')
                        .split("::")
                        .next()
                        .is_some_and(|root| matches!(root, "std" | "core" | "alloc"));
                    if !std_root && !cast_path_known(valid, cast_path) {
                        return Some(format!(
                            "cast type `{cast_path}` is not a known path for `{leaf}`"
                        ));
                    }
                }
            }
            search = start + cast_path.len().max(1);
        }
    }
    for (root, segment) in &rules.private_segments {
        let needle = format!("{root}::{segment}::");
        if code.contains(&needle) {
            return Some(format!(
                "private module `{segment}` of `{root}` in generated path"
            ));
        }
        let needle = format!("crate::{root}::{segment}::");
        if code.contains(&needle) {
            return Some(format!(
                "private module `{segment}` of `{root}` in generated path"
            ));
        }
        let root_needle = format!("{root}::");
        let segment_needle = format!("::{segment}::");
        let mut search = 0usize;
        while let Some(found) = code[search..].find(&root_needle) {
            let after_root = search + found + root_needle.len();
            let window_end = (after_root + 96).min(code.len());
            let window = &code[after_root..window_end];
            let path_end = window
                .find(|ch| matches!(ch, '<' | '(' | ')' | ';' | ',' | ' ' | '\n'))
                .unwrap_or(window.len());
            if window[..path_end].contains(&segment_needle) {
                return Some(format!(
                    "private module `{segment}` of `{root}` in generated path"
                ));
            }
            search = after_root;
        }
    }
    {
        let mut search = 0usize;
        while let Some(found) = code[search..].find(" as ") {
            let start = search + found + 4;
            let rest = &code[start..];
            if rest.starts_with('*') {
                search = start;
                continue;
            }
            let mut end = 0usize;
            for ch in rest.chars() {
                if ch.is_ascii_alphanumeric() || ch == '_' || ch == ':' {
                    end += ch.len_utf8();
                } else {
                    break;
                }
            }
            let path = &rest[..end];
            if let Some(leaf) = path.rsplit("::").next() {
                if path.contains("::") && rules.trait_names.contains(leaf) {
                    let mut segments: Vec<&str> = path.split("::").collect();
                    let mut known = rules.trait_paths.contains(path)
                        || rules.trait_paths.contains(&format!("crate::{path}"));
                    if !known && segments.len() >= 2 {
                        for root in ["std", "core", "alloc"] {
                            segments[0] = root;
                            let candidate = segments.join("::");
                            if rules.trait_paths.contains(&candidate)
                                || rules.trait_paths.contains(&format!("crate::{candidate}"))
                            {
                                known = true;
                                break;
                            }
                        }
                    }
                    if !known && segments.len() > 3 {
                        for start in 1..segments.len() - 2 {
                            let suffix = segments[start..].join("::");
                            if rules.trait_paths.contains(&suffix)
                                || rules.trait_paths.contains(&format!("crate::{suffix}"))
                            {
                                known = true;
                                break;
                            }
                        }
                    }
                    if !known
                        && matches!(
                            path.split("::").next().unwrap_or(""),
                            "std" | "core" | "alloc"
                        )
                    {
                        let canonical = match leaf {
                            "Default" | "Clone" | "Copy" | "Debug" | "PartialEq" | "Eq"
                            | "PartialOrd" | "Ord" | "Hash" | "Display" | "ToString" | "Into"
                            | "From" | "Iterator" | "IntoIterator" | "Send" | "Sync" | "Sized"
                            | "Unpin" | "AsRef" | "RangeBounds" | "Future" | "Fn" | "FnMut"
                            | "FnOnce" | "Deref" | "DerefMut" => true,
                            _ => false,
                        };
                        known = canonical;
                    }
                    if !known {
                        let body: Vec<&str> = path.split("::").collect();
                        let body: &[&str] = if body.first() == Some(&"crate") {
                            &body[1..]
                        } else {
                            &body[..]
                        };
                        if body.len() == 3
                            && rules.known_roots.contains(body[0])
                            && rules.known_roots.contains(body[1])
                        {
                            known = true;
                        }
                    }
                    if !known {
                        return Some(format!("trait path `{path}` is not a public trait path"));
                    }
                }
            }
            search = start + end.max(1);
        }
    }
    {
        let bytes = code.as_bytes();
        let mut index = 0usize;
        while index < bytes.len() {
            if bytes[index] == b'<' {
                if let Some(args) = parse_generic_args(code, index) {
                    for arg in &args {
                        let mut text = arg.trim();
                        for prefix in ["&mut ", "& ", "dyn ", "mut "] {
                            if let Some(stripped) = text.strip_prefix(prefix) {
                                text = stripped.trim_start();
                            }
                        }
                        if text.starts_with('\'') || text.is_empty() {
                            continue;
                        }
                        let root: String = text
                            .chars()
                            .take_while(|ch| ch.is_ascii_alphanumeric() || *ch == '_')
                            .collect();
                        if root.starts_with(|ch: char| ch.is_ascii_lowercase())
                            && text[root.len()..].starts_with("::")
                            && !rules.known_roots.contains(&root)
                        {
                            return Some(format!(
                                "unknown crate root `{root}` in generic argument"
                            ));
                        }
                    }
                }
            }
            index += 1;
        }
    }
    let mut search = 0usize;
    while let Some(found) = code[search..].find("::default()") {
        let start = search + found;
        if start > 0 && code.as_bytes()[start - 1] == b'>' {
            search = start + "::default()".len();
            continue;
        }
        let bytes = code.as_bytes();
        let mut type_start = start;
        while type_start > 0 {
            let previous = bytes[type_start - 1];
            if previous.is_ascii_alphanumeric() || previous == b'_' || previous == b':' {
                type_start -= 1;
            } else {
                break;
            }
        }
        let type_text = &code[type_start..start];
        let mut type_name = type_text
            .trim_start_matches(':')
            .rsplit("::")
            .next()
            .unwrap_or(type_text);
        if type_name == "Default" && type_text.ends_with("Default") {
            search = start + "::default()".len();
            continue;
        }
        if type_name.is_empty() {
            let before = &code[..start];
            let trimmed = before.trim_end();
            if trimmed.ends_with('>') {
                let mut depth = 0i32;
                let mut scan = trimmed.len();
                let mut open_at = None;
                while scan > 0 {
                    scan -= 1;
                    let ch = trimmed.as_bytes()[scan] as char;
                    if ch == '>' {
                        depth += 1;
                    } else if ch == '<' {
                        depth -= 1;
                        if depth == 0 {
                            open_at = Some(scan);
                            break;
                        }
                    }
                }
                if let Some(open) = open_at {
                    let inside = &trimmed[open + 1..trimmed.len() - 1];
                    if let Some(as_at) = inside.find(" as ") {
                        let owner_path = inside[..as_at].trim();
                        type_name = owner_path.rsplit("::").next().unwrap_or(owner_path);
                    }
                }
            }
        }
        if type_name.is_empty()
            || !type_name
                .chars()
                .next()
                .is_some_and(|ch| ch.is_ascii_uppercase())
        {
            let window_start = start.saturating_sub(160);
            let window = &code[window_start..start];
            let mut index = 0usize;
            let bytes = window.as_bytes();
            while index < bytes.len() {
                if bytes[index].is_ascii_alphabetic() || bytes[index] == b'_' {
                    let word = word_at(window, index);
                    let after = index + word.len();
                    if word
                        .chars()
                        .next()
                        .is_some_and(|ch| ch.is_ascii_uppercase())
                        && (window[after..].starts_with("::<") || window[after..].starts_with("::"))
                    {
                        type_name = word;
                    }
                    index = after.max(index + 1);
                    continue;
                }
                index += 1;
            }
        }
        if !type_name.is_empty()
            && type_name
                .chars()
                .next()
                .is_some_and(|ch| ch.is_ascii_uppercase())
            && !default_impl_known(if type_text.is_empty() { type_name } else { type_text }, rules)
        {
            return Some(format!(
                "type `{type_name}` has no Default impl in the wrapped surface"
            ));
        }
        if !type_name.is_empty()
            && type_name
                .chars()
                .next()
                .is_some_and(|ch| ch.is_ascii_uppercase())
        {
            let window_start = start.saturating_sub(200);
            let window = &code[window_start..start];
            if let Some(found) = window.rfind(type_name) {
                let after = found + type_name.len();
                let rest = &window[after..];
                let args_at = if rest.starts_with("::<") {
                    Some(after + 2)
                } else if rest.starts_with('<') {
                    Some(after)
                } else {
                    None
                };
                if let Some(open) = args_at
                    && let Some(args) = parse_generic_args(code, window_start + open)
                    && let Some(first) = args.iter().find(|arg| !arg.trim().starts_with('\''))
                    && matches!(first.trim(), "i32" | "f64")
                    && rules.generic_paths.iter().any(|path| {
                        path == type_name
                            || path.ends_with(&format!("::{type_name}"))
                            || path.rsplit("::").next() == Some(type_name)
                    })
                {
                    return Some(format!(
                        "generic type `{type_name}` has no Default impl for placeholder argument `{}`",
                        first.trim()
                    ));
                }
            }
        }
        search = start + 1;
    }
    {
        let bytes = code.as_bytes();
        let mut index = 0usize;
        while index < bytes.len() {
            if bytes[index] == b'<' {
                if let Some(args) = parse_generic_args(code, index) {
                    for arg in &args {
                        let mut text = arg.trim();
                        for prefix in ["&mut ", "& ", "dyn ", "mut ", "*const ", "*mut "] {
                            if let Some(stripped) = text.strip_prefix(prefix) {
                                text = stripped.trim_start();
                            }
                        }
                        if text.starts_with('\'') || text.is_empty() {
                            continue;
                        }
                        let ident = word_at(text, 0);
                        if ident.is_empty()
                            || !ident
                                .chars()
                                .next()
                                .is_some_and(|ch| ch.is_ascii_uppercase())
                            || matches!(
                                ident,
                                "Vec" | "Option" | "Result" | "String" | "Box" | "Cow" | "Self"
                            )
                            || ident.starts_with("Rnx")
                        {
                            continue;
                        }
                        let after = &text[ident.len()..];
                        if after.starts_with("::") {
                            continue;
                        }
                        if after.trim_start().starts_with('=') {
                            continue;
                        }
                        if rules.type_paths_by_leaf.contains_key(ident) {
                            return Some(format!(
                                "bare type name `{ident}` in generic argument has no qualifying path"
                            ));
                        }
                    }
                }
            }
            index += 1;
        }
    }
    {
        let bytes = code.as_bytes();
        let mut index = 0usize;
        while index < bytes.len() {
            if !(bytes[index].is_ascii_alphabetic() || bytes[index] == b'_') {
                index += 1;
                continue;
            }
            let mut segments: Vec<&str> = Vec::new();
            let mut cursor = index;
            loop {
                let word = word_at(code, cursor);
                if word.is_empty() {
                    break;
                }
                segments.push(word);
                cursor += word.len();
                if code[cursor..].starts_with("::")
                    && code[cursor + 2..]
                        .chars()
                        .next()
                        .is_some_and(|ch| ch.is_ascii_alphabetic() || ch == '_')
                {
                    cursor += 2;
                    continue;
                }
                break;
            }
            if segments.len() >= 2 {
                let effective: &[&str] =
                    if matches!(segments[0], "mut" | "const") && code[..index].ends_with('*') {
                        &segments[1..]
                    } else {
                        &segments[..]
                    };
                if effective.len() >= 2 {
                    let root = effective[0];
                    let before = &code[..index];
                    let is_cast = before.ends_with("*mut ")
                        || before.ends_with("*const ")
                        || before.ends_with('*');
                    if is_cast
                        && root != "crate"
                        && !rules.known_roots.contains(root)
                        && root
                            .chars()
                            .next()
                            .is_some_and(|ch| ch.is_ascii_lowercase())
                    {
                        let joined = effective.join("::");
                        if !matches!(root, "std" | "core" | "alloc" | "self") {
                            return Some(format!(
                                "cast type `{joined}` starts at unknown crate root `{root}`"
                            ));
                        }
                    }
                }
            }
            if segments.len() >= 3 {
                let qualifier = segments[segments.len() - 2];
                if rules.fn_names.contains(qualifier)
                    && !rules.type_paths_by_leaf.contains_key(qualifier)
                    && !rules.known_roots.contains(qualifier)
                    && !rules.declared_roots.contains(qualifier)
                    && (segments[0] == "crate" || rules.known_roots.contains(segments[0]))
                    && code[cursor..].trim_start().starts_with('(')
                {
                    return Some(format!(
                        "function `{qualifier}` is used as a type qualifier"
                    ));
                }
            }
            index = cursor.max(index + 1);
        }
    }
    {
        let mut search = 0usize;
        while let Some(found) = code[search..]
            .find("::wrap(&")
            .or_else(|| code[search..].find("::wrap(&mut "))
        {
            let at = search + found;
            let window_start = at.saturating_sub(1024);
            let window = &code[window_start..at];
            if let Some(lift_at) = window.rfind("= match ") {
                let arms = &window[lift_at + 8..];
                if let Some(arm_at) = arms.find(" => ") {
                    let variant_path = arms[arm_at + 4..].trim_start();
                    let variant_path = variant_path.split('(').next().unwrap_or(variant_path);
                    let segments: Vec<&str> = variant_path.split("::").collect();
                    if segments.len() >= 2 {
                        let enum_leaf = segments[segments.len() - 2]
                            .split(|ch: char| !(ch.is_ascii_alphanumeric() || ch == '_'))
                            .next()
                            .unwrap_or("");
                        let mut owner_start = at;
                        while owner_start > window_start {
                            let ch = code.as_bytes()[owner_start - 1] as char;
                            if ch.is_ascii_alphanumeric() || ch == '_' || ch == ':' {
                                owner_start -= 1;
                            } else {
                                break;
                            }
                        }
                        let owner = &code[owner_start..at];
                        let owner_leaf = owner.rsplit("::").next().unwrap_or("");
                        if !enum_leaf.is_empty() && owner_leaf != enum_leaf {
                            return Some(format!(
                                "wrap constructor argument is a `{enum_leaf}` enum value, not the `{owner_leaf}` type it expects"
                            ));
                        }
                    }
                }
            }
            search = at + 1;
        }
    }
    let present_generic_leaves = rules.generic_leaf_ac.present(code);
    for (index, leaf) in rules.generic_leaves.iter().enumerate() {
        if !present_generic_leaves.contains(&index) {
            continue;
        }
        let needle = format!("::{leaf}");
        let mut search = 0usize;
        while let Some(found) = code[search..].find(&needle) {
            let found_at = search + found;
            let start = found_at + needle.len();
            search = start;
            let after = code[start..].chars().next();
            if !matches!(after, Some(')' | ';' | ',' | ']')) {
                continue;
            }
            let mut path_start = found_at;
            while path_start > 0 {
                let ch = code.as_bytes()[path_start - 1] as char;
                if ch.is_ascii_alphanumeric() || ch == '_' || ch == ':' {
                    path_start -= 1;
                } else {
                    break;
                }
            }
            let token = code[path_start..start].trim_start_matches(':');
            let token = token.strip_prefix("crate::").unwrap_or(token);
            let generic_match = matches!(leaf.as_str(), "PhantomData" | "Arc")
                || rules.generic_paths.iter().any(|path| {
                    let path = path.strip_prefix("crate::").unwrap_or(path);
                    token == path || token.ends_with(&format!("::{path}"))
                });
            if generic_match {
                return Some(format!(
                    "generic type `{leaf}` is used without generic arguments"
                ));
            }
        }
    }
    None
}

fn surface_rules_for_lowering(
    items: &BTreeMap<String, Vec<RustItem>>,
    traits: &BTreeMap<String, Vec<TraitDef>>,
    modules: &BTreeMap<String, LoweredModuleCore>,
    module_order: &[String],
    external_roots: &BTreeSet<String>,
) -> FullSurfaceRules {
    let build_rules = |impls: BTreeSet<String>| {
        let mut rules = full_surface_rules(items, traits, impls);
        rules.known_roots.extend(external_roots.iter().cloned());
        rules.refresh_routed();
        rules
    };
    let collect_defined = |codes: &[String]| -> BTreeSet<String> {
        let mut defined_impls: BTreeSet<String> = BTreeSet::new();
        for code in codes {
            let mut search = 0usize;
            while let Some(found) = code[search..].find("struct Rnx") {
                let start = search + found + 7;
                let name = word_at(code, start);
                if name.ends_with("Impl") {
                    let needle = format!("for {name}");
                    let mut search_for = 0usize;
                    while let Some(found) = code[search_for..].find(&needle) {
                        let at = search_for + found;
                        let before = &code[..at];
                        let trait_ok = before.rfind("impl ").is_some_and(|impl_at| {
                            let header = &code[impl_at + 5..at];
                            let trait_leaf = header
                                .split(|ch: char| {
                                    !(ch.is_ascii_alphanumeric()
                                        || ch == '_'
                                        || ch == ':'
                                        || ch == '<'
                                        || ch == '>')
                                })
                                .filter(|part| !part.is_empty())
                                .next_back()
                                .unwrap_or("");
                            let trait_leaf = trait_leaf.rsplit("::").next().unwrap_or(trait_leaf);
                            !matches!(trait_leaf, "Send" | "Sync" | "Sized" | "Unpin")
                        });
                        if trait_ok {
                            defined_impls.insert(name.to_string());
                            break;
                        }
                        search_for = at + needle.len();
                    }
                }
                search = start + name.len().max(1);
            }
        }
        defined_impls
    };
    let all_codes: Vec<String> = module_order
        .iter()
        .flat_map(|module| {
            modules
                .get(module)
                .expect("module in registry order")
                .lowered
                .fns
                .iter()
                .map(|f| f.bridge_code.clone())
        })
        .collect();
    let every_impl: BTreeSet<String> = {
        let mut names: BTreeSet<String> = BTreeSet::new();
        for code in &all_codes {
            let mut search = 0usize;
            while let Some(found) = code[search..].find("Rnx") {
                let start = search + found;
                let name = word_at(code, start);
                if name.ends_with("Impl") && name.len() > 4 {
                    names.insert(name.to_string());
                }
                search = start + name.len().max(1);
            }
        }
        names
    };
    let preliminary = build_rules(every_impl);
    let kept_codes: Vec<String> = module_order
        .iter()
        .flat_map(|module| {
            modules
                .get(module)
                .expect("module in registry order")
                .lowered
                .fns
                .iter()
        })
        .filter(|f| full_surface_drop_reason(&f.bridge_code, &preliminary).is_none())
        .map(|f| f.bridge_code.clone())
        .collect();
    let mut rules = preliminary;
    rules.defined_impls = collect_defined(&kept_codes);
    rules
}

#[cfg(test)]
fn text_references_dropped(text: &str, dropped: &BTreeSet<String>) -> bool {
    let bytes = text.as_bytes();
    let mut index = 0usize;
    while index < bytes.len() {
        if bytes[index].is_ascii_alphanumeric() || bytes[index] == b'_' || bytes[index] == b':' {
            let start = index;
            while index < bytes.len()
                && (bytes[index].is_ascii_alphanumeric()
                    || bytes[index] == b'_'
                    || bytes[index] == b':')
            {
                index += 1;
            }
            let token = &text[start..index];
            if dropped.contains(token)
                || dropped.contains(token.rsplit("::").next().unwrap_or(token))
            {
                return true;
            }
        } else {
            index += 1;
        }
    }
    false
}

#[cfg(test)]
fn apply_full_surface_filter(
    modules: &mut BTreeMap<String, LoweredModuleCore>,
    module_order: &[String],
    items: &BTreeMap<String, Vec<RustItem>>,
    traits: &BTreeMap<String, Vec<TraitDef>>,
    external_roots: &BTreeSet<String>,
) {
    let rules = surface_rules_for_lowering(items, traits, modules, module_order, external_roots);
    let mut dropped_symbols: BTreeSet<String> = BTreeSet::new();
    for module in module_order {
        let core = modules.get_mut(module).expect("module in registry order");
        let mut kept = Vec::new();
        for function in std::mem::take(&mut core.lowered.fns) {
            if let Some(reason) = full_surface_drop_reason(&function.bridge_code, &rules) {
                dropped_symbols.insert(function.symbol.clone());
                dropped_symbols.extend(function.keep_symbols.iter().cloned());
                core.unsupported.push(abi::UnsupportedItem {
                    module_path: function.module_path.clone(),
                    name: function.rnx_name.clone(),
                    reason: format!("full-surface drop: {reason}"),
                });
            } else {
                kept.push(function);
            }
        }
        core.lowered.fns = kept;
        let mut kept_legacy = Vec::new();
        for export in std::mem::take(&mut core.legacy) {
            let text = wrapper::bridge_c_exports(std::slice::from_ref(&export));
            if let Some(reason) = full_surface_drop_reason(&text, &rules) {
                dropped_symbols.insert(export.symbol.clone());
                let call_leaf = export.rust_call.rsplit("::").next().unwrap_or("");
                if call_leaf.starts_with("rnx_") {
                    dropped_symbols.insert(call_leaf.to_string());
                }
                core.unsupported.push(abi::UnsupportedItem {
                    module_path: export.module_path.clone(),
                    name: export.rnx_name.clone(),
                    reason: format!("full-surface drop: {reason}"),
                });
            } else {
                kept_legacy.push(export);
            }
        }
        core.legacy = kept_legacy;
    }
    if dropped_symbols.is_empty() {
        return;
    }
    loop {
        let mut changed = false;
        for module in module_order {
            let core = modules.get_mut(module).expect("module in registry order");
            let mut kept = Vec::new();
            for function in std::mem::take(&mut core.lowered.fns) {
                let text = format!(
                    "{}\n{}\n{}",
                    function.bridge_code, function.wrapper_body, function.import_line
                );
                if text_references_dropped(&text, &dropped_symbols) {
                    dropped_symbols.insert(function.symbol.clone());
                    dropped_symbols.extend(function.keep_symbols.iter().cloned());
                    core.unsupported.push(abi::UnsupportedItem {
                        module_path: function.module_path.clone(),
                        name: function.rnx_name.clone(),
                        reason: "full-surface drop: wrapper references a dropped symbol"
                            .to_string(),
                    });
                    changed = true;
                } else {
                    kept.push(function);
                }
            }
            core.lowered.fns = kept;
            let mut kept_legacy = Vec::new();
            for export in std::mem::take(&mut core.legacy) {
                let text = wrapper::wrapper_fn_source(&export);
                if text_references_dropped(&text, &dropped_symbols) {
                    dropped_symbols.insert(export.symbol.clone());
                    let call_leaf = export.rust_call.rsplit("::").next().unwrap_or("");
                    if call_leaf.starts_with("rnx_") {
                        dropped_symbols.insert(call_leaf.to_string());
                    }
                    core.unsupported.push(abi::UnsupportedItem {
                        module_path: export.module_path.clone(),
                        name: export.rnx_name.clone(),
                        reason: "full-surface drop: wrapper references a dropped symbol"
                            .to_string(),
                    });
                    changed = true;
                } else {
                    kept_legacy.push(export);
                }
            }
            core.legacy = kept_legacy;
        }
        if !changed {
            break;
        }
    }
}

fn symbol_matches_module(symbol: &str, module: &str) -> bool {
    let rest = symbol.strip_prefix("rnx_").unwrap_or(symbol);
    let rest = rest.strip_prefix("future_").unwrap_or(rest);
    rest.len() > module.len() && rest.starts_with(module) && rest[module.len()..].starts_with('_')
}

pub fn c_exports_from_lowering(
    lowering: &BridgeLowering,
    items: &BTreeMap<String, Vec<RustItem>>,
    traits: &BTreeMap<String, Vec<TraitDef>>,
    used_symbols: Option<&BTreeSet<String>>,
) -> (String, Vec<String>, Vec<abi::UnsupportedItem>) {
    c_exports_from_lowering_inner(lowering, items, traits, used_symbols, true)
}

/// Symbol set (and unsupported list) `c_exports_from_lowering` would emit,
/// without building or deduplicating the export text. The bridge build
/// asks for the full-surface survivor set this way before filtering its
/// wrappers, instead of paying for a second full text pass.
pub fn c_export_symbols_from_lowering(
    lowering: &BridgeLowering,
    items: &BTreeMap<String, Vec<RustItem>>,
    traits: &BTreeMap<String, Vec<TraitDef>>,
    used_symbols: Option<&BTreeSet<String>>,
) -> (Vec<String>, Vec<abi::UnsupportedItem>) {
    let (_, symbols, unsupported) =
        c_exports_from_lowering_inner(lowering, items, traits, used_symbols, false);
    (symbols, unsupported)
}

fn c_exports_from_lowering_inner(
    lowering: &BridgeLowering,
    items: &BTreeMap<String, Vec<RustItem>>,
    traits: &BTreeMap<String, Vec<TraitDef>>,
    used_symbols: Option<&BTreeSet<String>>,
    collect_text: bool,
) -> (String, Vec<String>, Vec<abi::UnsupportedItem>) {
    let wanted = |symbol: &str| used_symbols.is_none_or(|symbols| symbols.contains(symbol));
    let surface_rules = if used_symbols.is_none() {
        let external_roots: BTreeSet<String> = lowering
            .prepared
            .resolved_externals
            .values()
            .flat_map(|aliases| aliases.values())
            .flat_map(|target| target.split("::").next())
            .filter(|root| !root.is_empty())
            .map(str::to_string)
            .collect();
        Some(surface_rules_for_lowering(
            items,
            traits,
            &lowering.modules,
            &lowering.prepared.module_order,
            &external_roots,
        ))
    } else {
        None
    };
    let mut out = String::new();
    let mut symbols = Vec::new();
    let mut emitted_symbols = BTreeSet::new();
    let mut unsupported = Vec::new();
    let mut async_shim = false;
    for pass in 0..2 {
        for module in &lowering.prepared.module_order {
            let lowered = lowering
                .modules
                .get(module)
                .expect("module in registry order");
            async_shim |= lowered.async_shim;
            for item in &lowered.lowered.fns {
                if (pass == 0) != symbol_matches_module(&item.symbol, module) {
                    continue;
                }
                if let Some(rules) = &surface_rules {
                    if let Some(reason) = full_surface_drop_reason(&item.bridge_code, rules) {
                        unsupported.push(abi::UnsupportedItem {
                            module_path: item.module_path.clone(),
                            name: item.rnx_name.clone(),
                            reason: format!("full-surface drop: {reason}"),
                        });
                        continue;
                    }
                }
                if !wanted(&item.symbol) || !emitted_symbols.insert(item.symbol.clone()) {
                    continue;
                }
                if collect_text {
                    out.push_str("// Generated C ABI exports for rnx wrappers.\n");
                    out.push_str(&item.bridge_code);
                }
                symbols.push(item.symbol.clone());
                for symbol in &item.keep_symbols {
                    if emitted_symbols.insert(symbol.clone()) {
                        symbols.push(symbol.clone());
                    }
                }
            }
            if pass == 1 {
                unsupported.extend(lowered.unsupported.iter().cloned());
                let mut kept_owned: Vec<wrapper::CExport> = Vec::new();
                let legacy_slice: &[wrapper::CExport] = if let Some(rules) = &surface_rules {
                    for export in &lowered.legacy {
                        let text = wrapper::bridge_c_exports(std::slice::from_ref(export));
                        match full_surface_drop_reason(&text, rules) {
                            Some(reason) => unsupported.push(abi::UnsupportedItem {
                                module_path: export.module_path.clone(),
                                name: export.rnx_name.clone(),
                                reason: format!("full-surface drop: {reason}"),
                            }),
                            None => kept_owned.push(export.clone()),
                        }
                    }
                    &kept_owned
                } else if used_symbols.is_some() {
                    kept_owned = lowered
                        .legacy
                        .iter()
                        .filter(|export| wanted(&export.symbol))
                        .cloned()
                        .collect();
                    &kept_owned
                } else {
                    &lowered.legacy
                };
                if collect_text {
                    out.push_str(&wrapper::bridge_c_exports(legacy_slice));
                }
                for export in legacy_slice {
                    symbols.push(export.symbol.clone());
                    symbols.push(
                        export
                            .rust_call
                            .rsplit("::")
                            .next()
                            .unwrap_or("")
                            .to_string(),
                    );
                }
                unsupported.extend(lowered.legacy_missing.iter().map(|item| {
                    abi::UnsupportedItem {
                        module_path: item.module_path.clone(),
                        name: item.name.clone(),
                        reason: item.reason.clone(),
                    }
                }));
            }
        }
    }
    if collect_text && async_shim {
        let shim = "\
struct RnxWaker;

impl std::task::Wake for RnxWaker {
    fn wake(self: std::sync::Arc<Self>) {}
}

fn rnx_block_on<F: core::future::Future>(future: F) -> F::Output {
    let waker = core::task::Waker::from(std::sync::Arc::new(RnxWaker));
    let mut context = core::task::Context::from_waker(&waker);
    let mut future = core::pin::pin!(future);
    loop {
        match future.as_mut().poll(&mut context) {
            core::task::Poll::Ready(value) => return value,
            core::task::Poll::Pending => core::hint::spin_loop(),
        }
    }
}

";
        out = format!("{shim}{out}");
    }
    if !collect_text {
        return (String::new(), symbols, unsupported);
    }
    let out = dedupe_top_level_defs(&out);
    (out, symbols, unsupported)
}

pub fn filter_lowering_exports(lowering: &mut BridgeLowering, symbols: &BTreeSet<String>) {
    for core in lowering.modules.values_mut() {
        // Emitted opaque classes call their destroy import from deinit even
        // when the constructor that creates the type was filtered out, so
        // destroy fns for opaques still present in the lowering stay.
        let destroy_symbols: BTreeSet<&str> = core
            .lowered
            .opaques
            .values()
            .map(|info| info.destroy_symbol.as_str())
            .filter(|symbol| !symbol.is_empty())
            .collect();
        core.lowered
            .fns
            .retain(|function| {
                symbols.contains(&function.symbol)
                    || destroy_symbols.contains(function.symbol.as_str())
            });
        core.legacy
            .retain(|export| symbols.contains(&export.symbol));
        let keep_aliases: BTreeSet<String> = core
            .lowered
            .fns
            .iter()
            .filter_map(|function| {
                function
                    .import_line
                    .rsplit_once(" as ")
                    .map(|(_, alias)| alias.trim().to_string())
            })
            .chain(core.legacy.iter().map(|export| export.alias.clone()))
            .collect();
        abi::prune_unkept_declarations(&mut core.lowered.structs, &keep_aliases);
    }
}

pub fn c_exports_with_promise_methods(
    items: &BTreeMap<String, Vec<RustItem>>,
    traits: &BTreeMap<String, Vec<TraitDef>>,
    monomorphs: &BTreeMap<String, Vec<Vec<String>>>,
    used_symbols: Option<&BTreeSet<String>>,
    async_promise: bool,
    native_trace: bool,
    main_class: Option<&str>,
    externals: &BTreeMap<String, BTreeMap<String, String>>,
    constructors: &BTreeMap<String, crate::project::OpaqueConstructors>,
    methods: &BTreeMap<String, crate::project::OpaqueMethods>,
    media_modules: &BTreeSet<String>,
    module_crates: &BTreeMap<String, String>,
) -> (String, Vec<String>, Vec<abi::UnsupportedItem>) {
    let jobs = crate::config::resolve::current().jobs().unwrap_or_else(|| {
        std::thread::available_parallelism()
            .map(|n| n.get())
            .unwrap_or(4)
    });
    let lowering = lower_bridge_workspace(
        items,
        traits,
        monomorphs,
        async_promise,
        native_trace,
        main_class,
        externals,
        constructors,
        methods,
        media_modules,
        module_crates,
        jobs,
    );
    c_exports_from_lowering(&lowering, items, traits, used_symbols)
}

// Handler-impl generation emits the same vtable and impl structs for every
// module that references a trait, so a full-surface (dev) bridge contains
// duplicate top-level definitions. Rust rejects those, so keep the first
// definition of each struct, enum, static, const, and fn name and drop
// later ones. Impl blocks and other items are always kept.
fn dedupe_top_level_defs(source: &str) -> String {
    let bytes = source.as_bytes();
    let mut seen: std::collections::BTreeSet<String> = std::collections::BTreeSet::new();
    let mut out = String::with_capacity(source.len());
    let mut pos = 0usize;
    let mut copied = 0usize;
    while pos < bytes.len() {
        let Some((name, start, end)) = scan_top_level_item(bytes, pos) else {
            break;
        };
        if let Some(name) = name {
            if !seen.insert(name) {
                out.push_str(&source[copied..start]);
                copied = end;
            }
        }
        pos = end;
    }
    out.push_str(&source[copied..]);
    out
}

fn scan_top_level_item(bytes: &[u8], start: usize) -> Option<(Option<String>, usize, usize)> {
    let mut index = start;
    while index < bytes.len() && bytes[index].is_ascii_whitespace() {
        index += 1;
    }
    if index >= bytes.len() {
        return None;
    }
    let item_start = index;
    let mut depth = 0i32;
    let mut saw_brace = false;
    while index < bytes.len() {
        let byte = bytes[index];
        match byte {
            b'/' if bytes.get(index + 1) == Some(&b'/') => {
                while index < bytes.len() && bytes[index] != b'\n' {
                    index += 1;
                }
            }
            b'/' if bytes.get(index + 1) == Some(&b'*') => {
                index += 2;
                let mut block = 1i32;
                while index < bytes.len() && block > 0 {
                    if bytes[index] == b'/' && bytes.get(index + 1) == Some(&b'*') {
                        block += 1;
                        index += 2;
                    } else if bytes[index] == b'*' && bytes.get(index + 1) == Some(&b'/') {
                        block -= 1;
                        index += 2;
                    } else {
                        index += 1;
                    }
                }
            }
            b'"' => {
                index = skip_rust_string(bytes, index);
            }
            b'\'' => {
                index = skip_rust_char_or_lifetime(bytes, index);
            }
            b'{' => {
                depth += 1;
                saw_brace = true;
                index += 1;
            }
            b'}' => {
                depth -= 1;
                index += 1;
                if saw_brace && depth == 0 {
                    if bytes.get(index) == Some(&b';') {
                        index += 1;
                    }
                    let header = std::str::from_utf8(&bytes[item_start..index]).unwrap_or("");
                    return Some((top_level_def_name(header), item_start, index));
                }
            }
            b';' if depth == 0 && !saw_brace => {
                index += 1;
                let header = std::str::from_utf8(&bytes[item_start..index]).unwrap_or("");
                return Some((top_level_def_name(header), item_start, index));
            }
            _ => {
                index += 1;
            }
        }
    }
    None
}

fn skip_rust_string(bytes: &[u8], start: usize) -> usize {
    let mut index = start + 1;
    while index < bytes.len() {
        match bytes[index] {
            b'\\' => index += 2,
            b'"' => return index + 1,
            _ => index += 1,
        }
    }
    index
}

fn skip_rust_char_or_lifetime(bytes: &[u8], start: usize) -> usize {
    if bytes.get(start + 1) == Some(&b'\\') {
        let mut index = start + 3;
        if bytes.get(index - 1) == Some(&b'x') {
            index = start + 2;
            while index < bytes.len() && bytes[index].is_ascii_hexdigit() {
                index += 1;
            }
        } else if bytes.get(index - 1) == Some(&b'u') {
            if bytes.get(start + 3) == Some(&b'{') {
                index = start + 4;
                while index < bytes.len() && bytes[index] != b'}' {
                    index += 1;
                }
                index += 1;
            }
        }
        if bytes.get(index) == Some(&b'\'') {
            return index + 1;
        }
        return start + 1;
    }
    if bytes.get(start + 2) == Some(&b'\'') {
        return start + 3;
    }
    start + 1
}

fn trait_impl_key(cleaned: &str) -> Option<String> {
    let mut rest = cleaned.trim_start();
    loop {
        if let Some(stripped) = rest.strip_prefix("#[") {
            let end = stripped.find(']')?;
            rest = stripped[end + 1..].trim_start();
        } else {
            break;
        }
    }
    let rest = rest.strip_prefix("pub ").unwrap_or(rest);
    let rest = rest.strip_prefix("unsafe ").unwrap_or(rest);
    if !rest.starts_with("impl") {
        return None;
    }
    let after_impl = &rest["impl".len()..];
    if !after_impl.starts_with(|ch: char| ch.is_whitespace() || ch == '<') {
        return None;
    }
    let header_end = rest.find('{').unwrap_or(rest.len());
    let header = &rest[..header_end];
    if !header.split_whitespace().any(|word| word == "for") {
        return None;
    }
    let normalized: String = header.split_whitespace().collect::<Vec<_>>().join(" ");
    Some(format!("impl:{normalized}"))
}

fn top_level_def_name(header: &str) -> Option<String> {
    let mut cleaned = String::with_capacity(header.len());
    let mut rest = header;
    while !rest.is_empty() {
        if let Some(stripped) = rest.strip_prefix("//") {
            match stripped.find('\n') {
                Some(end) => {
                    cleaned.push('\n');
                    rest = &stripped[end + 1..];
                }
                None => break,
            }
        } else if let Some(stripped) = rest.strip_prefix("/*") {
            match stripped.find("*/") {
                Some(end) => {
                    cleaned.push(' ');
                    rest = &stripped[end + 2..];
                }
                None => break,
            }
        } else {
            let ch = rest.chars().next()?;
            cleaned.push(ch);
            rest = &rest[ch.len_utf8()..];
        }
    }
    if let Some(impl_key) = trait_impl_key(&cleaned) {
        return Some(impl_key);
    }
    let mut words = cleaned.split_whitespace().peekable();
    loop {
        match words.peek().map(|word| word.trim_start_matches('#')) {
            Some(word) if word.starts_with('[') => {
                words.next();
            }
            _ => break,
        }
    }
    let mut tokens: Vec<&str> = Vec::new();
    for word in words {
        let word = word.trim_matches(|ch: char| matches!(ch, '#' | '[' | ']' | '(' | ')'));
        if word.is_empty() {
            continue;
        }
        tokens.push(word);
        if tokens.len() >= 8 {
            break;
        }
    }
    let mut iter = tokens.iter();
    while let Some(word) = iter.next() {
        match *word {
            "pub" | "unsafe" | "async" | "extern" | "\"C\"" => continue,
            "struct" | "enum" | "static" | "const" | "fn" => {
                let name = iter.next()?;
                let name = name.trim_end_matches(|ch: char| matches!(ch, '<' | '{' | ';' | ':'));
                if name.is_empty()
                    || !name.starts_with(|ch: char| ch.is_ascii_alphabetic() || ch == '_')
                {
                    return None;
                }
                return Some(name.to_string());
            }
            _ => return None,
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rustdep::docs::{
        FnSig, RnxTy, RustItemKind, TraitBound, TraitMethodDef, TraitSetKind, TypeShape,
    };

    const CACHE_LOCK: &str = "version = 4\n\n[[package]]\nname = \"rnx_bridge_0123456789abcdef0123\"\nversion = \"0.1.0\"\n\n[[package]]\nname = \"ffmpeg-next\"\nversion = \"9.1.0\"\nsource = \"registry+https://github.com/rust-lang/crates.io-index\"\nchecksum = \"aaaa\"\n\n[[package]]\nname = \"path-pkg\"\nversion = \"0.1.0\"\n\n[[package]]\nname = \"some-git-dep\"\nversion = \"0.2.0\"\nsource = \"git+https://example.com/repo#0123abcd\"\n";

    #[test]
    fn dedupe_top_level_defs_keeps_first_definition_only() {
        let source = "// Generated C ABI exports for rnx wrappers.\n#[repr(C)]\npub struct RnxFooImplVtable {\n    pub x: i64,\n}\n\n// Generated C ABI exports for rnx wrappers.\n#[repr(C)]\npub struct RnxFooImplVtable {\n    pub x: i64,\n}\n\npub struct RnxBar {\n    pub y: i64,\n}\n\nimpl RnxFooImplVtable {\n    pub fn get(&self) -> i64 { self.x }\n}\n\nstatic RNX_FOO: i64 = 1;\n\nstatic RNX_FOO: i64 = 1;\n";
        let out = dedupe_top_level_defs(source);
        assert_eq!(
            out.matches("pub struct RnxFooImplVtable").count(),
            1,
            "{out}"
        );
        assert_eq!(out.matches("pub struct RnxBar").count(), 1, "{out}");
        assert_eq!(out.matches("static RNX_FOO").count(), 1, "{out}");
        assert!(out.contains("impl RnxFooImplVtable"), "{out}");
    }

    #[test]
    fn dedupe_top_level_defs_drops_duplicate_trait_impls_only() {
        let source = "impl std::marker::Send for RnxHandleImpl {}\n\nimpl std::marker::Send for RnxHandleImpl {}\n\nimpl RnxHandleImpl {\n    pub fn get(&self) -> i64 { 1 }\n}\n\nimpl RnxHandleImpl {\n    pub fn set(&self) {}\n}\n";
        let out = dedupe_top_level_defs(source);
        assert_eq!(
            out.matches("impl std::marker::Send for RnxHandleImpl")
                .count(),
            1,
            "{out}"
        );
        assert_eq!(out.matches("impl RnxHandleImpl").count(), 2, "{out}");
    }

    #[test]
    fn rustdoc_cache_only_pins_checksum_and_git_packages() {
        let packages = parse_lock_packages(CACHE_LOCK);
        assert_eq!(packages.len(), 4);
        assert!(rustdoc_cacheable(&packages, "ffmpeg-next"));
        assert!(rustdoc_cacheable(&packages, "ffmpeg_next"));
        assert!(rustdoc_cacheable(&packages, "some-git-dep"));
        assert!(!rustdoc_cacheable(&packages, "path-pkg"));
        assert!(!rustdoc_cacheable(&packages, "missing-dep"));
    }

    fn rustdoc_material_inputs() -> BridgeInputs {
        use crate::rustdep::bridge::{BridgeProfile, LtoMode};
        BridgeInputs {
            requests: vec![RustGraphRequest {
                name: "probe".to_string(),
                cargo_name: "probe".to_string(),
                root: PathBuf::from("/tmp/pkg"),
                source: crate::project::RustSource::CratesIo,
                version: Some("1.0".to_string()),
                features: vec!["trace".to_string()],
                default_features: false,
                async_promise: false,
                main_class: None,
                opaque_paths: BTreeMap::new(),
            }],
            rustc_version: "1.100.1".to_string(),
            llvm_version: "23.1".to_string(),
            host: "x86_64-unknown-linux-gnu".to_string(),
            profile: BridgeProfile::Release,
            lto: LtoMode::Thin,
            used_symbols: vec!["rnx_probe_add".to_string()],
            native_trace: false,
            jobs: 4,
        }
    }

    #[test]
    fn rustdoc_material_ignores_profile_lto_units_and_symbols() {
        use crate::rustdep::bridge::{BridgeProfile, LtoMode};
        let base = rustdoc_cache_material(&rustdoc_material_inputs());
        let mut lock_inputs = rustdoc_material_inputs();
        lock_inputs.profile = BridgeProfile::Dev;
        lock_inputs.lto = LtoMode::Off;
        lock_inputs.used_symbols = Vec::new();
        lock_inputs.jobs = 1;
        lock_inputs.native_trace = true;
        assert_eq!(base, rustdoc_cache_material(&lock_inputs));
        let mut fat = rustdoc_material_inputs();
        fat.lto = LtoMode::Fat;
        assert_eq!(base, rustdoc_cache_material(&fat));
        let mut featured = rustdoc_material_inputs();
        featured.requests[0].features = vec!["other".to_string()];
        assert_ne!(base, rustdoc_cache_material(&featured));
        let mut versioned = rustdoc_material_inputs();
        versioned.requests[0].version = Some("2.0".to_string());
        assert_ne!(base, rustdoc_cache_material(&versioned));
    }

    #[test]
    fn rustdoc_cache_fingerprint_tracks_lock_and_toolchain() {
        let lock = CACHE_LOCK.as_bytes();
        let base = rustdoc_cache_fingerprint(
            "material-a",
            "rustc 1.0",
            "x86_64-unknown-linux-gnu",
            "ffmpeg-next",
            lock,
            "manifests",
        );
        assert_eq!(
            base,
            rustdoc_cache_fingerprint(
                "material-a",
                "rustc 1.0",
                "x86_64-unknown-linux-gnu",
                "ffmpeg_next",
                lock,
                "manifests"
            )
        );
        let changed_lock = CACHE_LOCK.replace("9.1.0", "9.2.0");
        assert_ne!(
            base,
            rustdoc_cache_fingerprint(
                "material-a",
                "rustc 1.0",
                "x86_64-unknown-linux-gnu",
                "ffmpeg-next",
                changed_lock.as_bytes(),
                "manifests"
            )
        );
        assert_ne!(
            base,
            rustdoc_cache_fingerprint(
                "material-b",
                "rustc 1.0",
                "x86_64-unknown-linux-gnu",
                "ffmpeg-next",
                lock,
                "manifests"
            )
        );
        assert_ne!(
            base,
            rustdoc_cache_fingerprint(
                "material-a",
                "rustc 2.0",
                "x86_64-unknown-linux-gnu",
                "ffmpeg-next",
                lock,
                "manifests"
            )
        );
        assert_ne!(
            base,
            rustdoc_cache_fingerprint(
                "material-a",
                "rustc 1.0",
                "x86_64-unknown-linux-gnu",
                "ffmpeg-next",
                lock,
                "other-manifests"
            )
        );
    }

    #[test]
    fn rustdoc_cache_store_installs_a_complete_hit() {
        let cache_dir = crate::scratch::dir("rustdoc-cache-store");
        let doc_dir = crate::scratch::dir("rustdoc-cache-doc");
        let fingerprint = "ab12";
        assert!(!install_rustdoc_cache_hit(
            &cache_dir,
            fingerprint,
            &doc_dir,
            "ffmpeg-next"
        ));
        rustdoc_cache_store(&cache_dir, fingerprint, "{\"crate\":{}}");
        assert_eq!(
            rustdoc_cache_load(&cache_dir, fingerprint).as_deref(),
            Some("{\"crate\":{}}")
        );
        assert!(install_rustdoc_cache_hit(
            &cache_dir,
            fingerprint,
            &doc_dir,
            "ffmpeg-next"
        ));
        assert_eq!(
            std::fs::read_to_string(doc_dir.join("ffmpeg_next.json")).unwrap(),
            "{\"crate\":{}}"
        );
        assert_eq!(
            std::fs::read_to_string(doc_dir.join("ffmpeg-next.json")).unwrap(),
            "{\"crate\":{}}"
        );
    }

    fn count_files_recursive(root: &Path) -> usize {
        let mut count = 0usize;
        let mut stack = vec![root.to_path_buf()];
        while let Some(cur) = stack.pop() {
            let Ok(entries) = std::fs::read_dir(&cur) else {
                continue;
            };
            for entry in entries.flatten() {
                let path = entry.path();
                let Ok(meta) = std::fs::symlink_metadata(&path) else {
                    continue;
                };
                if meta.is_dir() && !meta.file_type().is_symlink() {
                    stack.push(path);
                } else if meta.is_file() {
                    count += 1;
                }
            }
        }
        count
    }

    fn unique_disk_bytes(root: &Path) -> u64 {
        let mut total = 0u64;
        let mut seen_inodes: BTreeSet<(u64, u64)> = BTreeSet::new();
        let mut stack = vec![root.to_path_buf()];
        while let Some(cur) = stack.pop() {
            let Ok(entries) = std::fs::read_dir(&cur) else {
                continue;
            };
            for entry in entries.flatten() {
                let path = entry.path();
                let Ok(meta) = std::fs::symlink_metadata(&path) else {
                    continue;
                };
                if meta.file_type().is_symlink() {
                    continue;
                }
                if meta.is_dir() {
                    stack.push(path);
                } else if meta.is_file() {
                    #[cfg(unix)]
                    {
                        use std::os::unix::fs::MetadataExt;
                        let key = (meta.dev(), meta.ino());
                        if !seen_inodes.insert(key) {
                            continue;
                        }
                    }
                    total = total.saturating_add(meta.len());
                }
            }
        }
        total
    }

    #[test]
    fn rustdoc_cache_gzip_dedupes_identical_content_and_reads_legacy_plain() {
        let cache_dir = crate::scratch::dir("rustdoc-cache-gzip");
        std::fs::create_dir_all(cache_dir.as_ref()).unwrap();
        std::fs::write(cache_dir.join("legacy.json"), "{\"legacy\":true}").unwrap();
        assert_eq!(
            rustdoc_cache_load(cache_dir.as_ref(), "legacy").as_deref(),
            Some("{\"legacy\":true}")
        );

        let chunk = "{\"id\":7,\"name\":\"probe\",\"tags\":[\"alpha\",\"beta\",\"gamma\"]}\n";
        let text = chunk.repeat(2000);
        rustdoc_cache_store(cache_dir.as_ref(), "fp-a", &text);
        rustdoc_cache_store(cache_dir.as_ref(), "fp-b", &text);
        assert_eq!(
            rustdoc_cache_load(cache_dir.as_ref(), "fp-a").as_deref(),
            Some(text.as_str())
        );
        assert_eq!(
            rustdoc_cache_load(cache_dir.as_ref(), "fp-b").as_deref(),
            Some(text.as_str())
        );
        assert!(std::fs::symlink_metadata(cache_dir.join("fp-a.json.gz")).is_ok());
        assert!(std::fs::symlink_metadata(cache_dir.join("fp-b.json.gz")).is_ok());
        assert!(!cache_dir.join("fp-a.json").exists());
        assert_eq!(count_files_recursive(&cache_dir.join("blobs")), 1);
        let hash = Sha256::hexdigest(text.as_bytes());
        let blob = rustdoc_cache_blob_path(cache_dir.as_ref(), &hash);
        let blob_bytes = std::fs::read(&blob).unwrap();
        assert!(
            blob_bytes.len() < text.len() / 4,
            "{} vs {}",
            blob_bytes.len(),
            text.len()
        );
        assert_eq!(
            unique_disk_bytes(cache_dir.as_ref()),
            (blob_bytes.len() as u64) + 15
        );

        let other_dir = crate::scratch::dir("rustdoc-cache-gzip-deterministic");
        rustdoc_cache_store(other_dir.as_ref(), "fp-a", &text);
        let other_blob = rustdoc_cache_blob_path(other_dir.as_ref(), &hash);
        assert_eq!(std::fs::read(&other_blob).unwrap(), blob_bytes);

        rustdoc_cache_store(cache_dir.as_ref(), "fp-small", "{\"crate\":{}}");
        assert!(cache_dir.join("fp-small.json").is_file());
        assert!(!cache_dir.join("fp-small.json.gz").exists());
        assert_eq!(
            rustdoc_cache_load(cache_dir.as_ref(), "fp-small").as_deref(),
            Some("{\"crate\":{}}")
        );
    }

    #[test]
    fn wrapper_blob_dedupes_by_content() {
        let store = crate::scratch::dir("wrapper-blob");
        let source = "export fn probe(): Int { return 1 }\n".repeat(20);
        let first = ensure_wrapper_blob(store.as_ref(), &source).unwrap();
        let second = ensure_wrapper_blob(store.as_ref(), &source).unwrap();
        assert_eq!(first, second);
        let target_a = store.join("a").join("probe.rnx");
        let target_b = store.join("b").join("probe.rnx");
        std::fs::create_dir_all(target_a.parent().unwrap()).unwrap();
        std::fs::create_dir_all(target_b.parent().unwrap()).unwrap();
        link_blob_or_write(Some(&first), &target_a, &source).unwrap();
        link_blob_or_write(Some(&first), &target_b, &source).unwrap();
        assert_eq!(std::fs::read_to_string(&target_a).unwrap(), source);
        assert_eq!(std::fs::read_to_string(&target_b).unwrap(), source);
        assert_eq!(count_files_recursive(&store.join("blobs")), 1);
        let other = ensure_wrapper_blob(store.as_ref(), "different").unwrap();
        assert_ne!(other, first);
        assert_eq!(count_files_recursive(&store.join("blobs")), 2);
    }

    #[test]
    fn local_alias_imports_the_aliased_external_enum() {
        let mut local = crate::rustdep::docs::RustItem::default();
        local.name = "PollType".to_string();
        local.kind = RustItemKind::TypeAlias;
        local.alias_target = Some("wgt::PollType<SubmissionIndex>".to_string());
        assert!(alias_targets_type(&local, "PollType"));
        assert!(!alias_targets_type(&local, "Other"));
        local.kind = RustItemKind::Struct;
        assert!(!alias_targets_type(&local, "PollType"));
    }

    #[test]
    fn wrapper_path_uses_the_merged_shim_not_a_raw_fragment() {
        let root = crate::scratch::dir("wrapper-path-shim");
        let builds = crate::scratch::dir("wrapper-path-builds");
        let key = root.join(bridge::CACHE_ROOT).join("bridge-key");
        std::fs::create_dir_all(&key).unwrap();
        std::fs::write(key.join("wrapper-layout"), "digestA\n").unwrap();
        let shim = builds.join("digestA").join("probe.rnx");
        std::fs::create_dir_all(shim.parent().unwrap()).unwrap();
        crate::rustdep::build_layout::write_build_generation_stamp(shim.parent().unwrap()).unwrap();
        std::fs::write(&shim, "export { AProbe as probe } from \"./bridge.rnx\"\n").unwrap();
        let raw = key.join("wrappers").join("probe.rnx");
        std::fs::create_dir_all(raw.parent().unwrap()).unwrap();
        std::fs::write(&raw, "missingSibling.wrap(0)\n").unwrap();

        let resolved = wrapper_path_in(&root, &builds, "probe").unwrap();
        assert_eq!(resolved, shim);
    }

    #[test]
    fn wrapper_path_skips_a_stale_layout_without_the_shim() {
        let root = crate::scratch::dir("wrapper-path-stale");
        let builds = crate::scratch::dir("wrapper-path-stale-builds");
        let dir = root.join(bridge::CACHE_ROOT);
        std::fs::create_dir_all(dir.join("a-old")).unwrap();
        std::fs::create_dir_all(dir.join("z-new")).unwrap();
        std::fs::write(dir.join("a-old/wrapper-layout"), "digestOld\n").unwrap();
        std::fs::write(dir.join("z-new/wrapper-layout"), "digestNew\n").unwrap();
        let shim = builds.join("digestOld").join("probe.rnx");
        std::fs::create_dir_all(shim.parent().unwrap()).unwrap();
        crate::rustdep::build_layout::write_build_generation_stamp(shim.parent().unwrap()).unwrap();
        std::fs::write(&shim, "export { AProbe as probe } from \"./bridge.rnx\"\n").unwrap();

        let resolved = wrapper_path_in(&root, &builds, "probe").unwrap();
        assert_eq!(resolved, shim);
    }

    #[test]
    fn wrapper_path_index_keeps_order_and_refreshes_on_marker_rewrite() {
        let root = crate::scratch::dir("wrapper-path-index-order");
        let builds = crate::scratch::dir("wrapper-path-index-builds");
        let dir = root.join(bridge::CACHE_ROOT);
        let make_shim = |digest: &str, builds: &Path| {
            let shim = builds.join(digest).join("probe.rnx");
            std::fs::create_dir_all(shim.parent().unwrap()).unwrap();
            crate::rustdep::build_layout::write_build_generation_stamp(shim.parent().unwrap())
                .unwrap();
            std::fs::write(&shim, "export { AProbe as probe } from \"./bridge.rnx\"\n").unwrap();
            shim
        };
        std::fs::create_dir_all(dir.join("a-old")).unwrap();
        std::fs::write(dir.join("a-old/wrapper-layout"), "digestOld\n").unwrap();
        std::fs::create_dir_all(dir.join("z-new")).unwrap();
        std::fs::write(dir.join("z-new/wrapper-layout"), "digestNew\n").unwrap();
        make_shim("digestOld", &builds);
        let new_shim = make_shim("digestNew", &builds);
        assert_eq!(
            wrapper_path_in(&root, &builds, "probe"),
            Some(new_shim.clone())
        );
        assert_eq!(wrapper_path_in(&root, &builds, "probe"), Some(new_shim));

        let rewritten_shim = make_shim("digestNewerLonger", &builds);
        std::fs::write(dir.join("z-new/wrapper-layout"), "digestNewerLonger\n").unwrap();
        assert_eq!(
            wrapper_path_in(&root, &builds, "probe"),
            Some(rewritten_shim)
        );
    }

    #[test]
    fn wrapper_path_rejects_stale_generation_bridge() {
        let root = crate::scratch::dir("wrapper-path-stale-gen");
        let builds = crate::scratch::dir("wrapper-path-stale-gen-builds");
        let key = root.join(bridge::CACHE_ROOT).join("bridge-key");
        std::fs::create_dir_all(&key).unwrap();
        std::fs::write(key.join("wrapper-layout"), "digestStale\n").unwrap();
        let shim = builds.join("digestStale").join("probe.rnx");
        std::fs::create_dir_all(shim.parent().unwrap()).unwrap();
        std::fs::write(
            shim.parent().unwrap().join("_layout-gen"),
            "gen:1\nabi:9\nlayout:8\n",
        )
        .unwrap();
        std::fs::write(&shim, "export { AProbe as probe } from \"./bridge.rnx\"\n").unwrap();
        assert!(wrapper_path_in(&root, &builds, "probe").is_none());

        std::fs::remove_file(shim.parent().unwrap().join("_layout-gen")).unwrap();
        assert!(wrapper_path_in(&root, &builds, "probe").is_none());

        crate::rustdep::build_layout::write_build_generation_stamp(shim.parent().unwrap()).unwrap();
        assert_eq!(wrapper_path_in(&root, &builds, "probe"), Some(shim));
    }

    #[test]
    fn reconcile_reports_reachable_items_without_a_generated_fn() {
        let mut vanished = RustItem::default();
        vanished.name = "vanished_fn".to_string();
        vanished.kind = RustItemKind::Function;
        vanished.reachable = true;
        let mut lowered = RustItem::default();
        lowered.name = "present_fn".to_string();
        lowered.kind = RustItemKind::Method;
        lowered.reachable = true;
        let mut unreachable = RustItem::default();
        unreachable.name = "hidden_fn".to_string();
        unreachable.kind = RustItemKind::Function;
        unreachable.reachable = false;
        let items = vec![vanished, lowered, unreachable];
        let fn_names = vec!["presentFn".to_string()];
        let mut unsupported: Vec<abi::UnsupportedItem> = Vec::new();
        reconcile_module_items("probe", &items, &fn_names, &mut unsupported, &[]);
        assert_eq!(unsupported.len(), 1);
        assert_eq!(unsupported[0].name, "vanished_fn");
        assert!(
            unsupported[0].reason.contains("produced no generated fn"),
            "{}",
            unsupported[0].reason
        );
    }

    #[test]
    fn config_declared_twin_emits_even_when_unreferenced_and_generic_struct_exists() {
        let config_info = abi::OpaqueInfo {
            rnx_name: "Color".to_string(),
            rust_path: "crate::vello::peniko::Color".to_string(),
            module_path: vec!["vello".to_string()],
            destroy_symbol: "rnx_vello_Color_destroy".to_string(),
            destroy_alias: "rustColorDestroy".to_string(),
            doc: String::new(),
            has_default_ctor: false,
            facade_name: "Color".to_string(),
            facade_suffix_override: None,
            variant_index: 0,
            generic_types: Vec::new(),
            type_params: Vec::new(),
            from_config: true,
        };
        let mut plain_info = config_info.clone();
        plain_info.from_config = false;
        let structs: BTreeMap<String, abi::StructInfo> = BTreeMap::from([(
            "Color".to_string(),
            abi::StructInfo {
                rnx_name: "Color".to_string(),
                rust_path: "crate::vello::peniko::Color".to_string(),
                module_path: vec!["vello".to_string()],
                fields: Vec::new(),
                convert: None,
                bitflags: None,
                doc: String::new(),
                generic_args: vec!["Srgb".to_string()],
                has_default_ctor: false,
            },
        )]);
        let empty: BTreeSet<String> = BTreeSet::new();
        assert!(class_opaque_emitted(
            &config_info,
            &empty,
            &empty,
            &structs,
            &empty
        ));
        assert!(!class_opaque_emitted(
            &plain_info,
            &empty,
            &empty,
            &structs,
            &empty
        ));
        let facades: BTreeSet<String> = BTreeSet::from(["Color".to_string()]);
        assert!(!class_opaque_emitted(
            &plain_info,
            &facades,
            &empty,
            &structs,
            &empty
        ));
    }

    #[test]
    fn opaque_referenced_only_by_a_declaration_field_emits_as_class() {
        let info = abi::OpaqueInfo {
            rnx_name: "PaintColor".to_string(),
            rust_path: "peniko::Color".to_string(),
            module_path: vec![
                "foreign".to_string(),
                "wrapper".to_string(),
                "PaintColor".to_string(),
            ],
            destroy_symbol: "rnx_foreign_PaintColor_destroy".to_string(),
            destroy_alias: "rustPaintColorDestroy".to_string(),
            doc: String::new(),
            has_default_ctor: false,
            facade_name: "PaintColor".to_string(),
            facade_suffix_override: None,
            variant_index: 0,
            generic_types: Vec::new(),
            type_params: Vec::new(),
            from_config: false,
        };
        let declarations =
            "pub struct RenderParams {\n    let base_color: PaintColor\n    let width: Int\n}\n";
        let referenced = declaration_ref_tokens(declarations);
        let structs: BTreeMap<String, abi::StructInfo> = BTreeMap::new();
        let empty: BTreeSet<String> = BTreeSet::new();
        assert!(!class_opaque_emitted(
            &info, &empty, &empty, &structs, &empty
        ));
        assert!(class_opaque_emitted(
            &info,
            &empty,
            &referenced,
            &structs,
            &empty
        ));
    }

    #[test]
    fn scalar_facade_class_emits_when_generated_bodies_reference_the_facade_name() {
        let info = abi::OpaqueInfo {
            rnx_name: "PointF32".to_string(),
            rust_path: "crate::geometry::Point<f32>".to_string(),
            module_path: vec!["taffy".to_string()],
            destroy_symbol: "rnx_taffy_PointF32_destroy".to_string(),
            destroy_alias: "rustPointF32Destroy".to_string(),
            doc: String::new(),
            has_default_ctor: false,
            facade_name: "Point".to_string(),
            facade_suffix_override: None,
            variant_index: 0,
            generic_types: vec!["f32".to_string()],
            type_params: Vec::new(),
            from_config: false,
        };
        let structs: BTreeMap<String, abi::StructInfo> = BTreeMap::from([(
            "PointF32".to_string(),
            abi::StructInfo {
                rnx_name: "PointF32".to_string(),
                rust_path: "crate::geometry::Point<f32>".to_string(),
                module_path: vec!["taffy".to_string()],
                fields: Vec::new(),
                convert: None,
                bitflags: None,
                doc: String::new(),
                generic_args: vec!["f32".to_string()],
                has_default_ctor: false,
            },
        )]);
        let facades: BTreeSet<String> = BTreeSet::from(["Point".to_string()]);
        let empty: BTreeSet<String> = BTreeSet::new();
        assert!(!class_opaque_emitted(
            &info, &facades, &empty, &structs, &empty
        ));
        let referenced: BTreeSet<String> = BTreeSet::from(["PointFloat32".to_string()]);
        assert!(class_opaque_emitted(
            &info,
            &facades,
            &empty,
            &structs,
            &referenced
        ));
    }

    #[test]
    fn unclaimed_owner_fns_are_reported() {
        let make = |symbol: &str, rnx_name: &str, owner: Option<&str>| abi::BridgeFn {
            symbol: symbol.to_string(),
            rnx_name: rnx_name.to_string(),
            module_path: vec!["probe".to_string()],
            owner: owner.map(str::to_string),
            doc: String::new(),
            bridge_code: String::new(),
            import_line: String::new(),
            wrapper_body: String::new(),
            keep_symbols: Vec::new(),
            buffer_types: Vec::new(),
            needs_plain_fn: false,
            needs_async_shim: false,
            is_static: false,
            facade_params: Vec::new(),
            facade_type_params: BTreeMap::new(),
            facade_result_type_param: None,
            facade_result_type: "Void".to_string(),
            native_alias: String::new(),
            native_args: Vec::new(),
            prelude_lines: Vec::new(),
            tuple_result: None,
            is_async_promise: false,
        };
        let fns = vec![
            make("sym_claimed", "claimed", Some("Widget")),
            make("sym_lost", "lostMethod", Some("Gadget")),
            make("sym_free", "freeFn", None),
        ];
        let claimed: BTreeSet<String> = BTreeSet::from(["sym_claimed".to_string()]);
        let emitted: BTreeSet<String> = BTreeSet::from(["Widget".to_string()]);
        let lost: Vec<&str> = unclaimed_owner_fns(&fns, &claimed, &emitted)
            .iter()
            .map(|f| f.rnx_name.as_str())
            .collect();
        assert_eq!(lost, vec!["lostMethod"]);
    }

    #[test]
    fn wrapper_path_rejects_unsafe_layout_digests() {
        let root = crate::scratch::dir("wrapper-path-unsafe-digest");
        let builds = crate::scratch::dir("wrapper-path-unsafe-builds");
        let key = root.join(bridge::CACHE_ROOT).join("bridge-key");
        std::fs::create_dir_all(&key).unwrap();
        std::fs::write(key.join("wrapper-layout"), "digest/../escape\n").unwrap();
        let shim = builds.join("escape").join("probe.rnx");
        std::fs::create_dir_all(shim.parent().unwrap()).unwrap();
        std::fs::write(&shim, "export { AProbe as probe } from \"./bridge.rnx\"\n").unwrap();
        assert!(wrapper_path_in(&root, &builds, "probe").is_none());
    }

    #[test]
    fn root_reexported_classes_go_in_the_crate_wrapper() {
        let info = abi::OpaqueInfo {
            rnx_name: "TaffyTree".to_string(),
            rust_path: "crate::TaffyTree".to_string(),
            module_path: vec!["taffy".to_string(), "TaffyTree".to_string()],
            destroy_symbol: String::new(),
            destroy_alias: String::new(),
            doc: String::new(),
            has_default_ctor: false,
            facade_name: "TaffyTree".to_string(),
            facade_suffix_override: None,
            variant_index: 0,
            generic_types: Vec::new(),
            type_params: Vec::new(),
            from_config: false,
        };
        let root = vec!["taffy".to_string()];
        let submodule = vec!["taffy".to_string(), "TaffyTree".to_string()];
        let paths = vec![root.clone(), submodule.clone()];
        assert!(opaque_belongs_to_group(&info, &root, &paths));
        assert!(opaque_belongs_to_group(&info, &submodule, &paths));
    }

    #[test]
    fn submodule_classes_stay_out_of_the_crate_wrapper() {
        let info = abi::OpaqueInfo {
            rnx_name: "ClusterPath".to_string(),
            rust_path: "crate::layout::ClusterPath".to_string(),
            module_path: vec![
                "parley".to_string(),
                "layout".to_string(),
                "ClusterPath".to_string(),
            ],
            destroy_symbol: String::new(),
            destroy_alias: String::new(),
            doc: String::new(),
            has_default_ctor: false,
            facade_name: "ClusterPath".to_string(),
            facade_suffix_override: None,
            variant_index: 0,
            generic_types: Vec::new(),
            type_params: Vec::new(),
            from_config: false,
        };
        let root = vec!["parley".to_string()];
        let submodule = vec!["parley".to_string(), "layout".to_string()];
        let paths = vec![root.clone(), submodule.clone()];
        assert!(!opaque_belongs_to_group(&info, &root, &paths));
        assert!(opaque_belongs_to_group(&info, &submodule, &paths));
    }

    #[test]
    fn async_functions_get_a_block_on_shim() {
        let function = RustItem {
            name: "double".to_string(),
            typed_signature: Some(FnSig {
                params: vec![("value".to_string(), RnxTy::I64)],
                result: Some(RnxTy::I64),
            }),
            shape: None,
            path: Vec::new(),
            owner: None,
            impl_trait: None,
            kind: RustItemKind::Function,
            doc: String::new(),
            signature: None,
            is_generic: false,
            is_async: true,
            type_params: Vec::new(),
            fn_type_params: Vec::new(),
            generic_lifetimes: 0,
            impl_bounds: Vec::new(),
            callback_params: BTreeMap::new(),
            trait_bounds: BTreeMap::new(),
            trait_bound_args: BTreeMap::new(),
            trait_impls: std::sync::Arc::new(std::collections::BTreeSet::new()),
            alias_target: None,
            owner_args: Vec::new(),
            rust_def_path: Vec::new(),
            ..Default::default()
        };
        let mut items = BTreeMap::new();
        items.insert("probe".to_string(), vec![function]);
        let (source, _, _) = c_exports(&items, &BTreeMap::new(), &BTreeMap::new(), None);
        assert!(
            source.contains("impl std::task::Wake for RnxWaker"),
            "{source}"
        );
        assert!(
            source.contains("rnx_block_on(crate::probe::double"),
            "{source}"
        );
    }

    #[test]
    fn c_exports_emits_only_symbols_the_program_uses() {
        let function = RustItem {
            name: "double".to_string(),
            typed_signature: Some(FnSig {
                params: vec![("value".to_string(), RnxTy::I64)],
                result: Some(RnxTy::I64),
            }),
            shape: None,
            path: Vec::new(),
            owner: None,
            impl_trait: None,
            kind: RustItemKind::Function,
            doc: String::new(),
            signature: None,
            is_generic: false,
            is_async: false,
            type_params: Vec::new(),
            fn_type_params: Vec::new(),
            generic_lifetimes: 0,
            impl_bounds: Vec::new(),
            callback_params: BTreeMap::new(),
            trait_bounds: BTreeMap::new(),
            trait_bound_args: BTreeMap::new(),
            trait_impls: std::sync::Arc::new(std::collections::BTreeSet::new()),
            alias_target: None,
            owner_args: Vec::new(),
            rust_def_path: Vec::new(),
            ..Default::default()
        };
        let mut items = BTreeMap::new();
        items.insert("probe".to_string(), vec![function]);
        let (all, _, _) = c_exports(&items, &BTreeMap::new(), &BTreeMap::new(), None);
        assert!(all.contains("rnx_probe_double"), "{all}");
        let empty: BTreeSet<String> = BTreeSet::new();
        let (none, _, _) = c_exports(&items, &BTreeMap::new(), &BTreeMap::new(), Some(&empty));
        assert!(!none.contains("rnx_probe_double"), "{none}");
    }

    fn simple_fn(name: &str) -> RustItem {
        RustItem {
            name: name.to_string(),
            typed_signature: Some(FnSig {
                params: Vec::new(),
                result: Some(RnxTy::I64),
            }),
            kind: RustItemKind::Function,
            reachable: true,
            ..Default::default()
        }
    }

    #[test]
    fn generated_wrappers_contain_only_their_own_module_functions() {
        let root = crate::scratch::dir("wrapper-per-module");
        let mut items = BTreeMap::new();
        items.insert("alpha".to_string(), vec![simple_fn("alpha_only")]);
        items.insert("beta".to_string(), vec![simple_fn("beta_only")]);
        let paths = generate_wrappers(
            &root,
            "per-module",
            &items,
            &BTreeMap::new(),
            &BTreeMap::new(),
        )
        .unwrap();
        let alpha = std::fs::read_to_string(&paths["alpha"]).unwrap();
        let beta = std::fs::read_to_string(&paths["beta"]).unwrap();
        assert!(alpha.contains("alpha_only"), "{alpha}");
        assert!(!alpha.contains("beta_only"), "{alpha}");
        assert!(beta.contains("beta_only"), "{beta}");
        assert!(!beta.contains("alpha_only"), "{beta}");
    }

    #[test]
    fn every_wrapper_declares_crate_types() {
        let root = crate::scratch::dir("wrapper-types-once");
        let nested = RustItem {
            name: "nested_fn".to_string(),
            typed_signature: Some(FnSig {
                params: Vec::new(),
                result: Some(RnxTy::I64),
            }),
            kind: RustItemKind::Function,
            reachable: true,
            path: vec![
                "probe".to_string(),
                "window".to_string(),
                "Widget".to_string(),
            ],
            ..Default::default()
        };
        let plain = simple_fn("root_fn");
        let mut items = BTreeMap::new();
        items.insert("probe".to_string(), vec![nested, plain]);
        let paths = generate_wrappers(
            &root,
            "types-once",
            &items,
            &BTreeMap::new(),
            &BTreeMap::new(),
        )
        .unwrap();
        let root_source = std::fs::read_to_string(&paths["probe"]).unwrap();
        let nested_path = paths["probe"]
            .parent()
            .unwrap()
            .join("probe")
            .join("window.rnx");
        let nested_source = std::fs::read_to_string(nested_path).unwrap();
        assert_eq!(
            root_source.matches("export enum Option").count(),
            1,
            "{root_source}"
        );
        assert!(nested_source.contains("export enum Option"), "{nested_source}");
        assert!(nested_source.contains("nestedFn"), "{nested_source}");
    }

    #[test]
    fn referenced_opaque_is_declared_in_the_group_that_uses_it() {
        let root = crate::scratch::dir("wrapper-referenced-opaque");
        let flags = RustItem {
            name: "Flags".to_string(),
            kind: RustItemKind::Struct,
            path: vec!["probe".to_string(), "Flags".to_string()],
            rust_def_path: vec!["probe".to_string(), "Flags".to_string()],
            shape: Some(TypeShape::Struct {
                type_params: Vec::new(),
                fields: Vec::new(),
                all_public: false,
            }),
            reachable: true,
            ..Default::default()
        };
        let iter_flags = RustItem {
            name: "iter_flags".to_string(),
            typed_signature: Some(FnSig {
                params: Vec::new(),
                result: Some(RnxTy::Named {
                    path: vec![
                        "bitflags".to_string(),
                        "iter".to_string(),
                        "Iter".to_string(),
                    ],
                    args: vec![RnxTy::Named {
                        path: vec!["Flags".to_string()],
                        args: Vec::new(),
                    }],
                }),
            }),
            kind: RustItemKind::Function,
            path: vec!["probe".to_string(), "Flags".to_string()],
            reachable: true,
            ..Default::default()
        };
        let mut items = BTreeMap::new();
        items.insert("probe".to_string(), vec![flags, iter_flags]);
        let paths = generate_wrappers(
            &root,
            "referenced-opaque",
            &items,
            &BTreeMap::new(),
            &BTreeMap::new(),
        )
        .unwrap();
        let mut found = Vec::new();
        for (name, path) in &paths {
            let source = std::fs::read_to_string(path).unwrap();
            if source.contains("class IterFlags") {
                found.push((name.clone(), path.clone()));
            }
        }
        assert!(
            found.iter().any(|(name, _)| name == "probe"),
            "IterFlags not declared in the using group; found={found:?}"
        );
    }

    #[test]
    fn view_types_in_source_finds_struct_field_views() {
        let views = view_types_in_source("pub struct Tree {\n    let nodes: UInt64View\n}\n");
        assert_eq!(views, BTreeSet::from(["UInt64View".to_string()]));
        assert!(view_types_in_source("let x: UInt64ViewExtra").is_empty());
    }

    #[test]
    fn exported_fn_names_reads_only_exported_wrappers() {
        let body =
            "export fn abiVersion(): Int {\n    return 0\n}\n\nfn helper(): Int { return 1 }\n";
        assert_eq!(exported_fn_names(body), vec!["abiVersion"]);
    }

    #[test]
    fn wrapper_cache_prune_keeps_the_newest_directory() {
        use std::time::Duration;
        let dir = crate::scratch::dir("wrapper-prune");
        let old = dir.join("old");
        let new = dir.join("new");
        std::fs::create_dir_all(&old).unwrap();
        std::fs::create_dir_all(&new).unwrap();
        std::fs::write(old.join("probe.rnx"), "old").unwrap();
        std::fs::write(new.join("probe.rnx"), "new").unwrap();
        let time = SystemTime::now() - Duration::from_secs(2 * 24 * 60 * 60);
        std::fs::File::options()
            .write(true)
            .open(old.join("probe.rnx"))
            .unwrap()
            .set_times(
                std::fs::FileTimes::new()
                    .set_accessed(time)
                    .set_modified(time),
            )
            .unwrap();
        let freed = prune_wrappers_at(&dir, 1);
        assert!(freed > 0);
        assert!(!old.exists());
        assert!(new.exists());
    }

    fn write_timed_file(path: &Path, data: &[u8], modified: SystemTime) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, data).unwrap();
        std::fs::File::options()
            .write(true)
            .open(path)
            .unwrap()
            .set_times(
                std::fs::FileTimes::new()
                    .set_accessed(modified)
                    .set_modified(modified),
            )
            .unwrap();
    }

    #[test]
    fn wrapper_prune_counts_young_dirs_but_never_removes_them() {
        use std::time::Duration;
        let dir = crate::scratch::dir("wrapper-prune-young");
        let now = SystemTime::now();
        let old_dir = dir.join("old");
        let young_dir = dir.join("young");
        write_timed_file(
            &old_dir.join("probe.rnx"),
            &vec![b'o'; 100],
            now - Duration::from_secs(2 * 24 * 60 * 60),
        );
        write_timed_file(&young_dir.join("probe.rnx"), &vec![b'y'; 100], now);
        let now_secs = crate::cache::unix_now_secs();
        let policy = WrapperPrunePolicy::new(150, now_secs);
        let outcome = prune_wrappers_at_policy(dir.as_ref(), &policy);
        assert_eq!(outcome.scanned_bytes, 200);
        assert_eq!(outcome.freed_bytes, 100);
        assert_eq!(outcome.total_bytes, 100);
        assert!(!old_dir.exists());
        assert!(young_dir.exists());

        let skipped = prune_wrappers_at_policy(dir.as_ref(), &policy);
        assert!(skipped.skipped_fresh_state);
        assert_eq!(skipped.freed_bytes, 0);
        assert!(young_dir.exists());

        let mut later = policy.clone();
        later.now_secs += WRAPPER_PRUNE_STATE_TTL_SECS + 1;
        let rescanned = prune_wrappers_at_policy(dir.as_ref(), &later);
        assert!(!rescanned.skipped_fresh_state);
        assert_eq!(rescanned.scanned_bytes, 100);
        assert_eq!(rescanned.freed_bytes, 0);
        assert!(young_dir.exists());
    }

    #[test]
    fn wrapper_prune_is_bounded_skips_reserved_and_uses_trash() {
        use std::time::Duration;
        let dir = crate::scratch::dir("wrapper-prune-bounded");
        let now = SystemTime::now();
        for (name, age_days) in [("a-old", 3), ("b-old", 2), ("c-old", 1)] {
            write_timed_file(
                &dir.join(name).join("probe.rnx"),
                &vec![b'x'; 100],
                now - Duration::from_secs(age_days * 24 * 60 * 60),
            );
        }
        let old_time = now - Duration::from_secs(3 * 24 * 60 * 60);
        write_timed_file(
            &dir.join("_rustdoc").join("cached.json"),
            &vec![b'r'; 100],
            old_time,
        );
        write_timed_file(&dir.join("blobs").join("blob"), &vec![b'b'; 100], old_time);
        write_timed_file(
            &dir.join(".stage-temp").join("probe.rnx"),
            &vec![b's'; 100],
            old_time,
        );

        let mut policy = WrapperPrunePolicy::new(1, crate::cache::unix_now_secs());
        policy.max_dirs = 1;
        let outcome = prune_wrappers_at_policy(dir.as_ref(), &policy);
        assert_eq!(outcome.removed_dirs, 1);
        assert_eq!(outcome.freed_bytes, 100);
        assert_eq!(outcome.scanned_bytes, 300);
        assert!(!dir.join("a-old").exists());
        assert!(dir.join("b-old").exists());
        assert!(dir.join("c-old").exists());
        assert!(dir.join("_rustdoc").join("cached.json").is_file());
        assert!(dir.join("blobs").join("blob").is_file());
        assert!(dir.join(".stage-temp").join("probe.rnx").is_file());
        let trash = dir.join(crate::cache_gc::GC_TRASH_DIR);
        assert!(trash.is_dir());
        assert_eq!(count_files_recursive(&trash), 0);

        let next = prune_wrappers_at_policy(dir.as_ref(), &policy);
        assert_eq!(next.removed_dirs, 1);
        assert!(!dir.join("b-old").exists());
        assert!(dir.join("c-old").exists());
    }

    #[test]
    fn wrapper_prune_young_only_over_cap_scans_and_frees_zero() {
        let dir = crate::scratch::dir("wrapper-prune-young-only");
        let young_dir = dir.join("young");
        write_timed_file(
            &young_dir.join("probe.rnx"),
            &vec![b'y'; 100],
            SystemTime::now(),
        );
        let policy = WrapperPrunePolicy::new(1, crate::cache::unix_now_secs());
        let outcome = prune_wrappers_at_policy(dir.as_ref(), &policy);
        assert_eq!(outcome.scanned_bytes, 100);
        assert_eq!(outcome.total_bytes, 100);
        assert_eq!(outcome.freed_bytes, 0);
        assert_eq!(outcome.removed_dirs, 0);
        assert!(young_dir.exists());
    }

    fn small_wrapper_cache_policy() -> crate::cache::CachePolicy {
        crate::cache::CachePolicy::resolve(
            10 * 1024 * 1024,
            1024 * 1024,
            1024 * 1024,
            None,
            None,
            None,
        )
    }

    #[test]
    fn wrapper_auto_prune_at_respects_live_lease_and_is_idempotent() {
        use std::time::Duration;
        let global = crate::scratch::dir("wrapper-auto-lease-global");
        let now = SystemTime::now();
        let now_secs = crate::cache::unix_now_secs();
        let policy = small_wrapper_cache_policy();
        let keep = policy.pool_target("bridge-wrappers");
        assert!(
            keep >= 1000,
            "bridge-wrappers pool target too small: {keep}"
        );
        let protected_bytes = (keep / 4 + 100) as usize;
        let unprotected_bytes = (keep + 100) as usize;
        let protected = global.join("bridge-wrappers").join("protected-old");
        let unprotected = global.join("bridge-wrappers").join("unprotected-old");
        write_timed_file(
            &protected.join("probe.rnx"),
            &vec![b'p'; protected_bytes],
            now - Duration::from_secs(3 * 24 * 60 * 60),
        );
        write_timed_file(
            &unprotected.join("probe.rnx"),
            &vec![b'u'; unprotected_bytes],
            now - Duration::from_secs(2 * 24 * 60 * 60),
        );
        assert!(crate::cache_gc::write_lease_file(
            &crate::cache_gc::lease_dir(global.as_ref()),
            "bridge-lease",
            &["protected-old".to_string()],
            now_secs + 3600,
        ));
        let outcome = auto_prune_wrappers_cache_at(global.as_ref(), &policy, now_secs);
        assert_eq!(outcome.freed_bytes, unprotected_bytes as u64, "{outcome:?}");
        assert_eq!(outcome.removed_dirs, 1, "{outcome:?}");
        assert!(protected.exists());
        assert!(!unprotected.exists());

        let second =
            auto_prune_wrappers_cache_at(global.as_ref(), &policy, crate::cache::unix_now_secs());
        assert_eq!(second.freed_bytes, 0, "{second:?}");
        assert_eq!(second.removed_dirs, 0, "{second:?}");
        assert!(protected.exists());
    }

    #[test]
    fn wrapper_auto_prune_at_opt_out_leaves_old_dirs() {
        use std::time::Duration;
        let global = crate::scratch::dir("wrapper-auto-optout-global");
        let old_dir = global.join("bridge-wrappers").join("old");
        let mut policy = small_wrapper_cache_policy();
        let keep = policy.pool_target("bridge-wrappers");
        assert!(
            keep >= 1000,
            "bridge-wrappers pool target too small: {keep}"
        );
        write_timed_file(
            &old_dir.join("probe.rnx"),
            &vec![b'o'; (keep + 1000) as usize],
            SystemTime::now() - Duration::from_secs(2 * 24 * 60 * 60),
        );
        policy.auto_gc_enabled = false;
        let outcome =
            auto_prune_wrappers_cache_at(global.as_ref(), &policy, crate::cache::unix_now_secs());
        assert!(outcome.skipped_disabled, "{outcome:?}");
        assert_eq!(outcome.freed_bytes, 0);
        assert!(old_dir.exists());
    }

    #[test]
    fn wrapper_auto_prune_at_suppresses_non_temp_global_under_test() {
        let policy = small_wrapper_cache_policy();
        let fake = Path::new("/nonexistent-rnx-wrapper-test-global");
        let outcome = auto_prune_wrappers_cache_at(fake, &policy, crate::cache::unix_now_secs());
        assert!(outcome.skipped_test_global, "{outcome:?}");
        assert_eq!(outcome.freed_bytes, 0);
        assert!(!fake.exists());
    }

    #[cfg(unix)]
    #[test]
    fn wrapper_auto_prune_at_skips_when_lock_contended() {
        use std::time::Duration;
        let global = crate::scratch::dir("wrapper-auto-lock-global");
        let old_dir = global.join("bridge-wrappers").join("old");
        let policy = small_wrapper_cache_policy();
        let keep = policy.pool_target("bridge-wrappers");
        assert!(
            keep >= 1000,
            "bridge-wrappers pool target too small: {keep}"
        );
        let old_bytes = keep + 1000;
        write_timed_file(
            &old_dir.join("probe.rnx"),
            &vec![b'o'; old_bytes as usize],
            SystemTime::now() - Duration::from_secs(2 * 24 * 60 * 60),
        );
        let held = crate::cache::AutoGcLock::try_acquire(global.as_ref()).expect("lock held");
        let outcome =
            auto_prune_wrappers_cache_at(global.as_ref(), &policy, crate::cache::unix_now_secs());
        assert!(outcome.skipped_contended, "{outcome:?}");
        assert!(old_dir.exists());
        drop(held);
        let outcome =
            auto_prune_wrappers_cache_at(global.as_ref(), &policy, crate::cache::unix_now_secs());
        assert_eq!(outcome.freed_bytes, old_bytes, "{outcome:?}");
        assert!(!old_dir.exists());
    }

    #[test]
    fn wrapper_digest_depends_on_content_and_is_stable() {
        let first = vec![(
            PathBuf::from("probe.rnx"),
            "export fn f(): Int { return 1 }".to_string(),
        )];
        let same = first.clone();
        let changed = vec![(
            PathBuf::from("probe.rnx"),
            "export fn f(): Int { return 2 }".to_string(),
        )];
        assert_eq!(wrappers_digest(&first), wrappers_digest(&same));
        assert_ne!(wrappers_digest(&first), wrappers_digest(&changed));
    }

    #[test]
    fn build_digest_validation_rejects_paths_outside_the_store() {
        assert!(valid_build_digest("0123456789abcdef"));
        for bad in [
            "",
            ".",
            "..",
            "../other",
            "/etc/passwd",
            "a/b",
            "a\\b",
            "C:\\tmp",
        ] {
            assert!(!valid_build_digest(bad), "{bad}");
        }
    }

    fn rust_request(name: &str, cargo_name: &str) -> RustGraphRequest {
        RustGraphRequest {
            name: name.to_string(),
            cargo_name: cargo_name.to_string(),
            root: PathBuf::from("/tmp/project"),
            source: crate::project::RustSource::CratesIo,
            version: None,
            features: Vec::new(),
            default_features: true,
            async_promise: false,
            main_class: None,
            opaque_paths: BTreeMap::new(),
        }
    }

    #[test]
    fn declared_media_targets_match_declaration_cargo_and_crate_names() {
        let requests = vec![
            rust_request("ffmpeg", "ffmpeg-next"),
            rust_request("nokhwa", "nokhwa"),
            rust_request("rfd", "rfd"),
            rust_request("media", MEDIA_WRAPPER_CARGO_NAME),
            rust_request("wgpu", "wgpu"),
        ];
        let targets = declared_media_rustdoc_targets(&requests);
        assert_eq!(
            targets
                .iter()
                .map(|target| target.cargo_name)
                .collect::<Vec<_>>(),
            vec!["rfd", "nokhwa", "ffmpeg-next"]
        );

        let by_crate_ident =
            declared_media_rustdoc_targets(&[rust_request("ffmpeg_next", "ffmpeg_next")]);
        assert_eq!(by_crate_ident.len(), 1);
        assert_eq!(by_crate_ident[0].cargo_name, "ffmpeg-next");
        assert!(
            declared_media_rustdoc_targets(&[rust_request("media", MEDIA_WRAPPER_CARGO_NAME)])
                .is_empty()
        );
    }

    #[test]
    fn declared_media_modules_are_resolved_from_requests() {
        let modules = declared_media_modules(&[
            rust_request("wgpu", "wgpu"),
            rust_request("rodio", "rodio"),
            rust_request("ffmpeg", "ffmpeg-next"),
        ]);
        assert_eq!(
            modules,
            BTreeSet::from(["rodio".to_string(), "ffmpeg".to_string()])
        );
    }

    #[test]
    fn media_wrapper_registration_lists_all_transitive_targets() {
        assert!(media_wrapper_rustdoc_targets(&[rust_request("wgpu", "wgpu")]).is_empty());
        let targets =
            media_wrapper_rustdoc_targets(&[rust_request("media", MEDIA_WRAPPER_CARGO_NAME)]);
        assert_eq!(targets.len(), 4);
        assert_eq!(
            targets
                .iter()
                .map(|target| target.cargo_name)
                .collect::<Vec<_>>(),
            vec!["rfd", "rodio", "nokhwa", "ffmpeg-next"]
        );
    }

    #[test]
    fn missing_media_json_accepts_hyphen_and_underscore_filenames() {
        let dir = crate::scratch::dir("media-rustdoc-json");
        std::fs::write(dir.join("rodio.json"), "{}").unwrap();
        std::fs::write(dir.join("ffmpeg_next.json"), "{}").unwrap();
        let missing = missing_media_rustdoc_json(&dir, MEDIA_RUSTDOC_TARGETS);
        assert_eq!(missing.len(), 2);
        assert_eq!(missing[0].cargo_name, "rfd");
        assert_eq!(missing[1].cargo_name, "nokhwa");
        assert!(
            missing_media_rustdoc_json(
                &dir,
                &declared_media_rustdoc_targets(&[rust_request("ffmpeg", "ffmpeg-next")])
            )
            .is_empty()
        );
    }

    #[test]
    fn media_missing_diagnostic_points_at_the_rustdoc_command() {
        let dir = crate::scratch::dir("media-rustdoc-diagnostic");
        let manifest = dir.join("Cargo.toml");
        let diagnostic = media_rustdoc_missing_diagnostic(
            &[MediaRustdocTarget {
                rnx_name: "ffmpeg",
                cargo_name: "ffmpeg-next",
                crate_ident: "ffmpeg_next",
                version: "9",
                features: &[],
                default_features: false,
            }],
            &dir.join("doc"),
            &manifest,
            "x86_64-unknown-linux-gnu",
        );
        assert_eq!(diagnostic.code, Code::E108);
        assert!(
            diagnostic.message.contains("ffmpeg-next"),
            "{}",
            diagnostic.message
        );
        let hint = diagnostic.hint.unwrap_or_default();
        assert!(hint.contains("RUSTC_BOOTSTRAP=1"), "{hint}");
        assert!(hint.contains("cargo rustdoc -p ffmpeg-next"), "{hint}");
        assert!(
            hint.contains("-- -Z unstable-options --output-format json"),
            "{hint}"
        );
        assert!(hint.contains(manifest.to_str().unwrap()), "{hint}");
    }

    #[test]
    fn media_target_registration_matches_the_app_manifest() {
        let manifest = include_str!("../../../stdlib/src/app/Project.config");
        for target in MEDIA_RUSTDOC_TARGETS {
            let line = manifest
                .lines()
                .find(|line| {
                    line.trim_start()
                        .starts_with(&format!("{}:", target.rnx_name))
                })
                .unwrap_or_else(|| panic!("no manifest declaration for {}", target.rnx_name));
            assert!(
                line.contains(&format!("rust: \"{}", target.version)),
                "{line}"
            );
            for feature in target.features {
                assert!(line.contains(&format!("\"{feature}\"")), "{line}");
            }
        }
    }

    fn named(path: &[&str]) -> RnxTy {
        RnxTy::Named {
            path: path.iter().map(|part| part.to_string()).collect(),
            args: Vec::new(),
        }
    }

    fn bridge_fn(symbol: &str, code: &str) -> abi::BridgeFn {
        abi::BridgeFn {
            symbol: symbol.to_string(),
            rnx_name: symbol.trim_start_matches("rnx_").to_string(),
            module_path: vec!["tiny".to_string()],
            owner: None,
            doc: String::new(),
            bridge_code: code.to_string(),
            import_line: format!("native fn {symbol}(x: Int) -> Int;"),
            wrapper_body: format!("export fn {symbol}(x: Int) -> Int {{ native {symbol}(x) }}"),
            keep_symbols: Vec::new(),
            buffer_types: Vec::new(),
            needs_plain_fn: false,
            needs_async_shim: false,
            is_static: false,
            facade_params: Vec::new(),
            facade_type_params: BTreeMap::new(),
            facade_result_type_param: None,
            facade_result_type: "Void".to_string(),
            native_alias: String::new(),
            native_args: Vec::new(),
            prelude_lines: Vec::new(),
            tuple_result: None,
            is_async_promise: false,
        }
    }

    fn lowered_core(fns: Vec<abi::BridgeFn>, legacy: Vec<wrapper::CExport>) -> LoweredModuleCore {
        LoweredModuleCore {
            lowered: abi::ModuleLowering {
                fns,
                unsupported: Vec::new(),
                opaques: BTreeMap::new(),
                enums: BTreeMap::new(),
                structs: BTreeMap::new(),
                async_shim: false,
            },
            legacy,
            legacy_missing: Vec::new(),
            unsupported: Vec::new(),
            async_shim: false,
        }
    }

    fn function(name: &str, params: Vec<(String, RnxTy)>, result: Option<RnxTy>) -> RustItem {
        RustItem {
            name: name.to_string(),
            typed_signature: Some(FnSig { params, result }),
            kind: RustItemKind::Function,
            reachable: true,
            ..Default::default()
        }
    }

    fn value_struct(name: &str, module: &str, fields: Vec<(&str, RnxTy)>) -> RustItem {
        RustItem {
            name: name.to_string(),
            kind: RustItemKind::Struct,
            path: vec![name.to_string()],
            rust_def_path: vec![module.to_string(), name.to_string()],
            shape: Some(TypeShape::Struct {
                type_params: Vec::new(),
                fields: fields
                    .into_iter()
                    .map(|(field, ty)| (field.to_string(), ty))
                    .collect(),
                all_public: true,
            }),
            reachable: true,
            ..Default::default()
        }
    }

    fn opaque_struct(name: &str, module: &str) -> RustItem {
        RustItem {
            name: name.to_string(),
            kind: RustItemKind::Struct,
            path: vec![name.to_string()],
            rust_def_path: vec![module.to_string(), name.to_string()],
            shape: Some(TypeShape::Struct {
                type_params: Vec::new(),
                fields: vec![("handle".to_string(), RnxTy::U64)],
                all_public: false,
            }),
            reachable: true,
            ..Default::default()
        }
    }

    fn value_enum(name: &str, module: &str, variants: Vec<(&str, Vec<RnxTy>)>) -> RustItem {
        RustItem {
            name: name.to_string(),
            kind: RustItemKind::Enum,
            path: vec![name.to_string()],
            rust_def_path: vec![module.to_string(), name.to_string()],
            shape: Some(TypeShape::Enum {
                type_params: Vec::new(),
                variants: variants
                    .into_iter()
                    .map(|(variant, fields)| (variant.to_string(), fields))
                    .collect(),
                field_names: BTreeMap::new(),
            }),
            reachable: true,
            ..Default::default()
        }
    }

    #[test]
    fn shared_enum_payloads_resolve_for_both_result_and_field_borrowers() {
        let root = crate::scratch::dir("shared-enum-payloads");
        let mut items = BTreeMap::new();

        items.insert(
            "raw".to_string(),
            vec![value_struct("RawHandle", "raw", vec![("v", RnxTy::I64)])],
        );
        items.insert(
            "wgpu".to_string(),
            vec![
                value_enum(
                    "RawRawHandle",
                    "wgpu",
                    vec![("Owned", vec![named(&["raw", "RawHandle"])])],
                ),
                value_enum(
                    "SurfaceTarget",
                    "wgpu",
                    vec![("RawHandle", vec![named(&["wgpu", "RawRawHandle"])])],
                ),
                function(
                    "create_surface",
                    vec![("target".to_string(), named(&["wgpu", "SurfaceTarget"]))],
                    None,
                ),
            ],
        );

        items.insert(
            "ui".to_string(),
            vec![
                value_struct("Touch", "ui", vec![("v", RnxTy::I64)]),
                value_enum(
                    "Event",
                    "ui",
                    vec![("Touch", vec![named(&["ui", "Touch"])])],
                ),
            ],
        );
        items.insert(
            "app".to_string(),
            vec![function(
                "process_event",
                vec![("event".to_string(), named(&["ui", "Event"]))],
                None,
            )],
        );

        items.insert(
            "accesskit".to_string(),
            vec![
                value_enum("Action", "accesskit", vec![("Click", Vec::new())]),
                opaque_struct("TreeId", "accesskit"),
                opaque_struct("NodeId", "accesskit"),
                value_struct("Point", "accesskit", vec![("x", RnxTy::F32)]),
                value_struct("TextSelection", "accesskit", vec![("anchor", RnxTy::U64)]),
                value_enum(
                    "ActionData",
                    "accesskit",
                    vec![
                        ("ScrollToPoint", vec![named(&["accesskit", "Point"])]),
                        (
                            "SetTextSelection",
                            vec![named(&["accesskit", "TextSelection"])],
                        ),
                    ],
                ),
                value_struct(
                    "ActionRequest",
                    "accesskit",
                    vec![
                        ("action", named(&["accesskit", "Action"])),
                        ("target_tree", named(&["accesskit", "TreeId"])),
                        ("target_node", named(&["accesskit", "NodeId"])),
                        (
                            "data",
                            RnxTy::Option(Box::new(named(&["accesskit", "ActionData"]))),
                        ),
                    ],
                ),
            ],
        );
        let handler = TraitDef { assoc_types: Vec::new(),
            crate_name: Some("accesskit".to_string()),
            name: "ActionHandler".to_string(),
            path: vec!["ActionHandler".to_string()],
            rust_path: "crate::accesskit::ActionHandler".to_string(),
            type_params: Vec::new(),
            type_param_defaults: Vec::new(),
            lifetimes: 0,
            methods: vec![TraitMethodDef {
                name: "do_action".to_string(),
                sig: FnSig {
                    params: vec![
                        (
                            "self".to_string(),
                            RnxTy::Ref {
                                mutable: true,
                                inner: Box::new(named(&["Self"])),
                            },
                        ),
                        ("request".to_string(), named(&["ActionRequest"])),
                    ],
                    result: None,
                },
                doc: String::new(),
                callback_params: BTreeMap::new(),
                has_body: false,
            }],
            supertraits: Vec::new(),
            doc: String::new(),
        };
        let mut with_handler = function(
            "with_handler",
            vec![("handler".to_string(), named(&["H"]))],
            None,
        );
        with_handler
            .trait_bounds
            .insert("H".to_string(), vec!["ActionHandler".to_string()]);
        let mut request_reexport = value_struct(
            "ActionRequest",
            "accesskit",
            vec![
                ("action", named(&["accesskit", "Action"])),
                ("target_tree", named(&["accesskit", "TreeId"])),
                ("target_node", named(&["accesskit", "NodeId"])),
                (
                    "data",
                    RnxTy::Option(Box::new(named(&["accesskit", "ActionData"]))),
                ),
            ],
        );
        request_reexport.rust_def_path = vec![
            "$external".to_string(),
            "accesskit".to_string(),
            "ActionRequest".to_string(),
        ];
        items.insert(
            "accesskit_winit".to_string(),
            vec![with_handler, request_reexport],
        );
        let traits = BTreeMap::from([("accesskit_winit".to_string(), vec![handler])]);

        let paths = generate_wrappers(
            &root,
            "shared-enum-payloads",
            &items,
            &traits,
            &BTreeMap::new(),
        )
        .unwrap();
        let wgpu = std::fs::read_to_string(&paths["wgpu"]).unwrap();
        assert!(wgpu.contains("RawHandle(RawRawHandle)"), "{wgpu}");
        let app = std::fs::read_to_string(&paths["app"]).unwrap();
        assert!(app.contains("event: UiEvent"), "{app}");
        let host = std::fs::read_to_string(&paths["accesskit_winit"]).unwrap();
        assert!(host.contains("export class ActionRequest"), "{host}");
        assert!(host.contains("doAction: fn(ActionRequest): Void"), "{host}");
        for module in ["wgpu", "app", "accesskit", "accesskit_winit"] {
            let unsupported = root
                .join(".rnx-cache/rust-bridge/wrappers")
                .join(format!("{module}.unsupported.md"));
            if let Ok(text) = std::fs::read_to_string(unsupported) {
                assert!(!text.contains("RawHandle"), "{module}: {text}");
                assert!(!text.contains("do_action"), "{module}: {text}");
            }
        }
    }

    #[test]
    fn borrowed_raw_handle_enum_keeps_the_owner_value_identity_in_the_borrower() {
        let root = crate::scratch::dir("raw-handle-borrow");
        let mut items = BTreeMap::new();
        items.insert(
            "raw_window_handle".to_string(),
            vec![
                opaque_struct("WaylandDisplayHandle", "raw_window_handle"),
                opaque_struct("XlibDisplayHandle", "raw_window_handle"),
                opaque_struct("WaylandWindowHandle", "raw_window_handle"),
                value_enum(
                    "RawDisplayHandle",
                    "raw_window_handle",
                    vec![
                        (
                            "Wayland",
                            vec![named(&["raw_window_handle", "WaylandDisplayHandle"])],
                        ),
                        (
                            "Xlib",
                            vec![named(&["raw_window_handle", "XlibDisplayHandle"])],
                        ),
                    ],
                ),
                value_enum(
                    "RawWindowHandle",
                    "raw_window_handle",
                    vec![(
                        "Wayland",
                        vec![named(&["raw_window_handle", "WaylandWindowHandle"])],
                    )],
                ),
            ],
        );
        items.insert(
            "wgpu".to_string(),
            vec![
                opaque_struct("Surface", "wgpu"),
                value_enum(
                    "SurfaceTargetUnsafe",
                    "wgpu",
                    vec![(
                        "RawHandle",
                        vec![
                            RnxTy::Option(Box::new(named(&[
                                "raw_window_handle",
                                "RawDisplayHandle",
                            ]))),
                            named(&["raw_window_handle", "RawWindowHandle"]),
                        ],
                    )],
                ),
                function(
                    "create_surface_unsafe",
                    vec![(
                        "target".to_string(),
                        named(&["wgpu", "SurfaceTargetUnsafe"]),
                    )],
                    Some(named(&["wgpu", "Surface"])),
                ),
            ],
        );
        let paths = generate_wrappers(
            &root,
            "raw-handle-borrow",
            &items,
            &BTreeMap::new(),
            &BTreeMap::new(),
        )
        .unwrap();
        let wgpu = std::fs::read_to_string(&paths["wgpu"]).unwrap();
        assert!(
            wgpu.contains(
                "RawHandle(RawWindowHandleRawDisplayHandle?, RawWindowHandleRawWindowHandle)"
            ),
            "{wgpu}"
        );
        assert!(!wgpu.contains("class WgpuRawDisplayHandle"), "{wgpu}");
        assert!(!wgpu.contains("class WgpuRawWindowHandle"), "{wgpu}");
        assert!(!wgpu.contains("as RawWindowHandle,"), "{wgpu}");
        assert!(!wgpu.contains("as RawDisplayHandle"), "{wgpu}");
        let raw = std::fs::read_to_string(&paths["raw_window_handle"]).unwrap();
        assert!(
            raw.contains("export enum RawDisplayHandle")
                && raw.contains("Wayland(WaylandDisplayHandle)"),
            "{raw}"
        );
        let unsupported = root.join(".rnx-cache/rust-bridge/wrappers/wgpu.unsupported.md");
        if let Ok(text) = std::fs::read_to_string(&unsupported) {
            assert!(!text.contains("create_surface_unsafe"), "{text}");
        }
    }

    #[test]
    fn parallel_wrapper_generation_matches_sequential_output() {
        let build_items = || {
            let mut items = BTreeMap::new();
            items.insert(
                "wgpu".to_string(),
                vec![
                    opaque_struct("InstanceDescriptor", "wgpu"),
                    opaque_struct("Surface", "wgpu"),
                    function(
                        "create_surface",
                        vec![("desc".to_string(), named(&["wgpu", "InstanceDescriptor"]))],
                        Some(named(&["wgpu", "Surface"])),
                    ),
                ],
            );
            items.insert(
                "winit".to_string(),
                vec![
                    opaque_struct("OwnedDisplayHandle", "winit"),
                    opaque_struct("Window", "winit"),
                    function(
                        "create_window",
                        vec![(
                            "handle".to_string(),
                            named(&["winit", "OwnedDisplayHandle"]),
                        )],
                        Some(named(&["winit", "Window"])),
                    ),
                ],
            );
            items
        };
        abi::set_call_site_hints(BTreeMap::from([(
            "createsurface".to_string(),
            BTreeSet::from([vec!["InstanceDescriptor".to_string()]]),
        )]));
        let root_one = crate::scratch::dir("parallel-det-one");
        let one = generate_wrappers_with_digest_promise_methods_jobs(
            &root_one,
            "det",
            &build_items(),
            &BTreeMap::new(),
            &BTreeMap::new(),
            false,
            false,
            None,
            &BTreeMap::new(),
            &BTreeMap::new(),
            &BTreeMap::new(),
            &BTreeSet::new(),
            &BTreeMap::new(),
            1,
        )
        .unwrap();
        let root_many = crate::scratch::dir("parallel-det-many");
        let many = generate_wrappers_with_digest_promise_methods_jobs(
            &root_many,
            "det",
            &build_items(),
            &BTreeMap::new(),
            &BTreeMap::new(),
            false,
            false,
            None,
            &BTreeMap::new(),
            &BTreeMap::new(),
            &BTreeMap::new(),
            &BTreeSet::new(),
            &BTreeMap::new(),
            8,
        )
        .unwrap();
        abi::set_call_site_hints(BTreeMap::new());
        assert_eq!(
            one.1, many.1,
            "wrapper digests must not depend on worker count"
        );
        let mut files_one: Vec<(String, String)> = one
            .0
            .values()
            .map(|path| {
                let name = path.file_name().unwrap().to_string_lossy().into_owned();
                (name, std::fs::read_to_string(path).unwrap())
            })
            .collect();
        let mut files_many: Vec<(String, String)> = many
            .0
            .values()
            .map(|path| {
                let name = path.file_name().unwrap().to_string_lossy().into_owned();
                (name, std::fs::read_to_string(path).unwrap())
            })
            .collect();
        files_one.sort();
        files_many.sort();
        assert_eq!(files_one, files_many);
    }

    #[test]
    fn dyn_trait_constructor_binds_the_call_site_implementor_across_modules() {
        let root = crate::scratch::dir("dyn-trait-borrow");
        let mut items = BTreeMap::new();
        items.insert(
            "winit".to_string(),
            vec![opaque_struct("OwnedDisplayHandle", "winit")],
        );
        let mut ctor = function(
            "new_with_display_handle",
            vec![(
                "display".to_string(),
                RnxTy::Named {
                    path: vec!["Box".to_string()],
                    args: vec![RnxTy::impl_trait(
                        TraitSetKind::Dyn,
                        vec![TraitBound {
                            path: vec!["HasDisplayHandle".to_string()],
                            args: Vec::new(),
                        }],
                        Vec::new(),
                        None,
                        Box::new(named(&["HasDisplayHandle"])),
                    )],
                },
            )],
            Some(named(&["Self"])),
        );
        ctor.owner = Some("InstanceDescriptor".to_string());
        items.insert(
            "wgpu".to_string(),
            vec![opaque_struct("InstanceDescriptor", "wgpu"), ctor],
        );
        abi::set_call_site_hints(BTreeMap::from([(
            "newwithdisplayhandle".to_string(),
            BTreeSet::from([vec!["OwnedDisplayHandle".to_string()]]),
        )]));
        let paths = generate_wrappers(
            &root,
            "dyn-trait-borrow",
            &items,
            &BTreeMap::new(),
            &BTreeMap::new(),
        );
        abi::set_call_site_hints(BTreeMap::new());
        let paths = paths.unwrap();
        let wgpu = std::fs::read_to_string(&paths["wgpu"]).unwrap();
        let unsupported = std::fs::read_to_string(
            root.join(".rnx-cache/rust-bridge/wrappers/wgpu.unsupported.md"),
        )
        .unwrap_or_default();
        assert!(
            wgpu.contains("newWithDisplayHandle(display: WinitOwnedDisplayHandle)"),
            "{wgpu}\nunsupported: {unsupported}"
        );
    }

    #[test]
    fn c_exports_emit_destroy_for_borrowed_enum_payloads_in_the_borrower() {
        let mut items = BTreeMap::new();
        items.insert(
            "raw_window_handle".to_string(),
            vec![
                opaque_struct("WaylandDisplayHandle", "raw_window_handle"),
                opaque_struct("XlibDisplayHandle", "raw_window_handle"),
                opaque_struct("WaylandWindowHandle", "raw_window_handle"),
                value_enum(
                    "RawDisplayHandle",
                    "raw_window_handle",
                    vec![
                        (
                            "Wayland",
                            vec![named(&["raw_window_handle", "WaylandDisplayHandle"])],
                        ),
                        (
                            "Xlib",
                            vec![named(&["raw_window_handle", "XlibDisplayHandle"])],
                        ),
                    ],
                ),
                value_enum(
                    "RawWindowHandle",
                    "raw_window_handle",
                    vec![(
                        "Wayland",
                        vec![named(&["raw_window_handle", "WaylandWindowHandle"])],
                    )],
                ),
            ],
        );
        items.insert(
            "wgpu".to_string(),
            vec![
                opaque_struct("Surface", "wgpu"),
                value_enum(
                    "SurfaceTargetUnsafe",
                    "wgpu",
                    vec![(
                        "RawHandle",
                        vec![
                            RnxTy::Option(Box::new(named(&[
                                "raw_window_handle",
                                "RawDisplayHandle",
                            ]))),
                            named(&["raw_window_handle", "RawWindowHandle"]),
                        ],
                    )],
                ),
                function(
                    "create_surface_unsafe",
                    vec![(
                        "target".to_string(),
                        named(&["wgpu", "SurfaceTargetUnsafe"]),
                    )],
                    Some(named(&["wgpu", "Surface"])),
                ),
            ],
        );
        let (source, _, _) = c_exports(&items, &BTreeMap::new(), &BTreeMap::new(), None);
        assert!(
            source.contains("fn rnx_wgpu_RawWindowHandleWaylandDisplayHandle_destroy"),
            "{source}"
        );
        assert!(
            source.contains("fn rnx_wgpu_RawWindowHandleWaylandWindowHandle_destroy"),
            "{source}"
        );
        assert!(
            source.contains("fn rnx_wgpu_create_surface_unsafe"),
            "{source}"
        );
    }

    #[test]
    fn borrowed_struct_nested_field_types_are_seeded_into_the_borrower() {
        let mut items = BTreeMap::new();
        items.insert(
            "alpha".to_string(),
            vec![value_struct(
                "Settings",
                "alpha",
                vec![("level", named(&["third", "Level"])), ("count", RnxTy::I64)],
            )],
        );
        items.insert(
            "beta".to_string(),
            vec![
                value_enum("Level", "beta", vec![("Quiet", vec![])]),
                function(
                    "use_settings",
                    vec![("settings".to_string(), named(&["alpha", "Settings"]))],
                    None,
                ),
            ],
        );
        let module_crates = BTreeMap::from([
            ("alpha".to_string(), "alpha".to_string()),
            ("beta".to_string(), "beta".to_string()),
        ]);
        let prepared =
            prepare_workspace(&items, &BTreeMap::new(), &BTreeMap::new(), &module_crates);
        assert_eq!(
            prepared
                .resolved_externals
                .get("beta")
                .and_then(|externals| externals.get("ThirdLevel"))
                .map(String::as_str),
            Some("crate::third::Level"),
            "externals: {:?}",
            prepared.resolved_externals
        );
        let beta_items = &prepared.resolved_items["beta"];
        let settings = beta_items
            .iter()
            .find(|item| item.name == "AlphaSettings")
            .unwrap_or_else(|| {
                panic!("imported AlphaSettings missing from beta items: {beta_items:?}")
            });
        let Some(TypeShape::Struct { fields, .. }) = &settings.shape else {
            panic!("AlphaSettings shape missing: {settings:?}");
        };
        assert_eq!(fields[0].1.ty_text(), "ThirdLevel", "{fields:?}");
        let entry = prepared
            .registry
            .borrowed_entries("beta")
            .into_iter()
            .find(|entry| entry.name == "ThirdLevel")
            .unwrap_or_else(|| panic!("ThirdLevel borrow missing for beta"));
        assert!(!entry.is_value && !entry.is_enum, "{entry:?}");
    }

    #[test]
    fn broadcast_struct_nested_field_types_are_seeded_into_every_module() {
        let mut items = BTreeMap::new();
        items.insert(
            "alpha".to_string(),
            vec![
                value_struct(
                    "Inner",
                    "alpha",
                    vec![("level", named(&["third", "Level"]))],
                ),
                value_struct(
                    "Settings",
                    "alpha",
                    vec![("inner", named(&["alpha", "Inner"])), ("count", RnxTy::I64)],
                ),
            ],
        );
        items.insert(
            "beta".to_string(),
            vec![value_enum("Level", "beta", vec![("Quiet", vec![])])],
        );
        items.insert(
            "gamma".to_string(),
            vec![function(
                "use_settings",
                vec![("settings".to_string(), named(&["alpha", "Settings"]))],
                None,
            )],
        );
        let module_crates = BTreeMap::from([
            ("alpha".to_string(), "alpha".to_string()),
            ("beta".to_string(), "beta".to_string()),
            ("gamma".to_string(), "gamma".to_string()),
        ]);
        let prepared =
            prepare_workspace(&items, &BTreeMap::new(), &BTreeMap::new(), &module_crates);
        assert_eq!(
            prepared
                .resolved_externals
                .get("beta")
                .and_then(|externals| externals.get("ThirdLevel"))
                .map(String::as_str),
            Some("crate::third::Level"),
            "beta externals: {:?}",
            prepared.resolved_externals
        );
        assert!(
            prepared.canonical_structs.contains_key("AlphaSettings"),
            "canonical={:?} needed={:?} workspace={:?} borrowed={:?}",
            prepared.canonical_structs.keys().collect::<Vec<_>>(),
            prepared.needed,
            prepared.workspace_structs.keys().collect::<Vec<_>>(),
            prepared.registry.borrowed()
        );
    }

    #[test]
    fn harvested_external_opaque_shim_exports_local_alias() {
        let mut harvested = opaque_struct("Widget", "gamma");
        harvested.rust_def_path = vec![
            "$external".to_string(),
            "gamma".to_string(),
            "sub".to_string(),
            "Widget".to_string(),
        ];
        harvested.routed_path = vec!["beta".to_string(), "Widget".to_string()];
        let mut items = BTreeMap::new();
        items.insert(
            "beta".to_string(),
            vec![opaque_struct("Widget", "beta"), harvested],
        );
        let module_crates = BTreeMap::from([("beta".to_string(), "beta".to_string())]);
        let root = crate::scratch::dir("harvested-routed-alias-manifest");
        let key = format!("harvested-routed-alias-{}", std::process::id());
        generate_wrappers_with_digest_promise_methods_jobs(
            &root,
            &key,
            &items,
            &BTreeMap::new(),
            &BTreeMap::new(),
            false,
            false,
            None,
            &BTreeMap::new(),
            &BTreeMap::new(),
            &BTreeMap::new(),
            &BTreeSet::new(),
            &module_crates,
            2,
        )
        .unwrap();
        let wrapper_dir = bridge::bridge_dir(&root, &key).join("wrappers");
        let manifest = std::fs::read_to_string(wrapper_dir.join("_manifest.tsv")).unwrap();
        assert!(manifest.contains("Widget="), "manifest: {manifest}");
        let digest = format!("harvested-routed-alias-shim-{}", std::process::id());
        let layout = crate::rustdep::build_layout::generate_build_layout(
            &wrapper_dir,
            &digest,
            None,
            &BTreeSet::new(),
        )
        .unwrap();
        let shim = std::fs::read_to_string(layout.join("beta.rnx")).unwrap();
        assert!(shim.contains("as Widget }"), "shim: {shim}");
    }

    #[test]
    fn borrowed_import_preserves_borrower_routed_alias_in_manifest() {
        let mut owner_widget = value_struct("Widget", "gamma", vec![("handle", RnxTy::U64)]);
        owner_widget.rust_def_path = vec![
            "$external".to_string(),
            "gamma".to_string(),
            "sub".to_string(),
            "Widget".to_string(),
        ];
        let mut routed_widget = owner_widget.clone();
        routed_widget.routed_path = vec!["beta".to_string(), "Widget".to_string()];
        let mut items = BTreeMap::new();
        items.insert("alpha".to_string(), vec![owner_widget]);
        items.insert(
            "beta".to_string(),
            vec![
                routed_widget,
                function(
                    "use_widget",
                    vec![("widget".to_string(), named(&["gamma", "sub", "Widget"]))],
                    None,
                ),
            ],
        );
        let module_crates = BTreeMap::from([
            ("alpha".to_string(), "alpha".to_string()),
            ("beta".to_string(), "beta".to_string()),
        ]);
        let root = crate::scratch::dir("borrowed-routed-alias-manifest");
        let key = format!("borrowed-routed-alias-{}", std::process::id());
        generate_wrappers_with_digest_promise_methods_jobs(
            &root,
            &key,
            &items,
            &BTreeMap::new(),
            &BTreeMap::new(),
            false,
            false,
            None,
            &BTreeMap::new(),
            &BTreeMap::new(),
            &BTreeMap::new(),
            &BTreeSet::new(),
            &module_crates,
            2,
        )
        .unwrap();
        let wrapper_dir = bridge::bridge_dir(&root, &key).join("wrappers");
        let manifest = std::fs::read_to_string(wrapper_dir.join("_manifest.tsv")).unwrap();
        assert!(
            manifest.contains("Widget=GammaWidget"),
            "manifest: {manifest}"
        );
        let digest = format!("borrowed-routed-alias-shim-{}", std::process::id());
        let layout = crate::rustdep::build_layout::generate_build_layout(
            &wrapper_dir,
            &digest,
            None,
            &BTreeSet::new(),
        )
        .unwrap();
        let shim = std::fs::read_to_string(layout.join("beta.rnx")).unwrap();
        assert!(shim.contains("as Widget }"), "shim: {shim}");
    }

    #[test]
    fn routed_struct_referenced_only_by_a_method_signature_is_harvested() {
        let ext_value = serde_json::json!({
            "root": "0:0",
            "index": {
                "0:0": {"id": "0:0", "name": "ext", "visibility": "public",
                    "inner": {"module": {"items": ["0:1", "0:2", "0:3", "0:4"], "is_crate": true}}},
                "0:1": {"id": "0:1", "name": "Rect", "visibility": "public",
                    "inner": {"struct": {"kind": {"plain": {"fields": [], "has_stripped_fields": true}}, "generics": {"params": []}, "impls": ["0:4"]}}},
                "0:2": {"id": "0:2", "name": "RoundedRect", "visibility": "public",
                    "inner": {"struct": {"kind": {"plain": {"fields": [], "has_stripped_fields": true}}, "generics": {"params": []}, "impls": []}}},
                "0:3": {"id": "0:3", "name": "RoundedRectRadii", "visibility": "public",
                    "inner": {"struct": {"kind": {"plain": {"fields": [], "has_stripped_fields": true}}, "generics": {"params": []}, "impls": []}}},
                "0:4": {"id": "0:4", "name": "impl", "visibility": "public",
                    "inner": {"impl": {"trait": null, "for": {"resolved_path": {"path": "Rect", "id": "0:1", "args": null}}, "items": ["0:5"], "generics": {"params": []}, "is_synthetic": false}}},
                "0:5": {"id": "0:5", "name": "to_rounded_rect", "visibility": "public",
                    "inner": {"function": {
                        "sig": {"inputs": [["self", {"generic": "Self"}], ["radii", {"resolved_path": {"path": "RoundedRectRadii", "id": "0:3", "args": null}}]], "output": {"resolved_path": {"path": "RoundedRect", "id": "0:2", "args": null}}, "is_c_variadic": false},
                        "generics": {"params": []},
                        "header": {"is_const": false, "is_unsafe": false, "is_async": false, "abi": "Rust"},
                        "has_body": true
                    }}}
            },
            "paths": {
                "0:0": {"crate_id": 0, "path": ["ext"]},
                "0:1": {"crate_id": 0, "path": ["ext", "Rect"], "kind": "struct"},
                "0:2": {"crate_id": 0, "path": ["ext", "RoundedRect"], "kind": "struct"},
                "0:3": {"crate_id": 0, "path": ["ext", "RoundedRectRadii"], "kind": "struct"}
            },
            "external_crates": {}
        });
        let direct_value = serde_json::json!({
            "root": "0:0",
            "index": {
                "0:0": {"id": "0:0", "name": "direct", "visibility": "public",
                    "inner": {"module": {"items": ["0:1", "0:2"], "is_crate": true}}},
                "0:1": {"id": "0:1", "name": "ext", "visibility": "public",
                    "inner": {"use": {"id": "9:0", "name": "ext", "is_glob": false}}},
                "0:2": {"id": "0:2", "name": "fill_rect", "visibility": "public",
                    "inner": {"function": {
                        "sig": {"inputs": [["rect", {"resolved_path": {"path": "ext::Rect", "id": "9:1", "args": null}}]], "output": null, "is_c_variadic": false},
                        "generics": {"params": []},
                        "header": {"is_const": false, "is_unsafe": false, "is_async": false, "abi": "Rust"},
                        "has_body": true
                    }}}
            },
            "paths": {
                "0:0": {"crate_id": 0, "path": ["direct"]},
                "9:0": {"crate_id": 1, "path": ["ext"], "kind": "module"},
                "9:1": {"crate_id": 1, "path": ["ext", "Rect"], "kind": "struct"}
            },
            "external_crates": {"1": {"name": "ext"}}
        });
        let direct_text = direct_value.to_string();
        let ext_text = ext_value.to_string();
        let ext_items = docs::parse_rustdoc_json(&ext_text).unwrap();
        let mut def_paths: BTreeMap<String, Vec<String>> = BTreeMap::new();
        for (id, entry) in ext_value.get("paths").unwrap().as_object().unwrap() {
            let segments: Vec<String> = entry
                .get("path")
                .unwrap()
                .as_array()
                .unwrap()
                .iter()
                .filter_map(|segment| segment.as_str().map(str::to_string))
                .collect();
            def_paths.insert(id.clone(), segments);
        }
        let external_values =
            BTreeMap::from([("ext".to_string(), std::sync::Arc::new(ext_value.clone()))]);
        let external_alias_maps = BTreeMap::from([(
            "ext".to_string(),
            std::sync::Arc::new(docs::alias_map_from_value(&ext_value)),
        )]);
        let external_paths = BTreeMap::from([("ext".to_string(), std::sync::Arc::new(def_paths))]);
        let external_parsed = BTreeMap::from([("ext".to_string(), std::sync::Arc::new(ext_items))]);
        let referenced = docs::referenced_external_values(&direct_text);
        assert_eq!(
            referenced
                .get("ext")
                .and_then(|kinds| kinds.get("Rect"))
                .map(String::as_str),
            Some("struct"),
            "{referenced:?}"
        );
        let request = RustGraphRequest {
            name: "direct".to_string(),
            cargo_name: "direct".to_string(),
            root: PathBuf::new(),
            source: crate::project::RustSource::CratesIo,
            version: None,
            features: Vec::new(),
            default_features: true,
            async_promise: false,
            main_class: None,
            opaque_paths: BTreeMap::new(),
        };
        let (_name, items, _traits, _defaults, _dropped) = rustdoc_request_result(
            &request,
            &direct_text,
            &external_values,
            &external_alias_maps,
            &external_paths,
            &external_parsed,
            &BTreeMap::new(),
            &BTreeMap::new(),
            &BTreeMap::new(),
            &referenced,
            &BTreeSet::from(["direct".to_string()]),
            &BTreeMap::new(),
        )
        .unwrap();
        let names: Vec<&str> = items
            .iter()
            .filter(|item| item.owner.is_none())
            .map(|item| item.name.as_str())
            .collect();
        assert!(names.contains(&"Rect"), "harvested names: {names:?}");
        assert!(
            names.contains(&"RoundedRect"),
            "struct referenced only by a harvested method signature must be harvested: {names:?}"
        );
        assert!(
            names.contains(&"RoundedRectRadii"),
            "method parameter type must be harvested: {names:?}"
        );
    }

    #[test]
    fn aho_corasick_present_matches_substring_search() {
        let patterns: Vec<String> = [
            "crate::png::StreamWriter",
            "png::StreamWriter",
            "StreamWriter",
            "writer",
            "crate::png::",
            "::<",
            "Widget",
            "get",
            "get_",
            "arget",
        ]
        .iter()
        .map(|pattern| pattern.to_string())
        .collect();
        let ac = AhoCorasick::build(&patterns);
        for code in [
            "",
            "let value = *mut crate::png::StreamWriter<'static, Vec<u8>>;",
            "let value = xpng::StreamWriter;",
            "query.set_families::<Vec<String>>(&mut query);",
            "let target = get_widget();",
            "crate::png::StreamWriter::new(writer)",
            "no patterns here",
        ] {
            let expected: BTreeSet<usize> = patterns
                .iter()
                .enumerate()
                .filter(|(_, pattern)| code.contains(pattern.as_str()))
                .map(|(index, _)| index)
                .collect();
            assert_eq!(ac.present(code), expected, "code: {code}");
        }
        let empty = AhoCorasick::build(&[]);
        assert!(empty.present("anything").is_empty());
        let blank = AhoCorasick::build(&[String::new(), "x".to_string()]);
        assert_eq!(blank.present("xyz"), BTreeSet::from([1]));
    }

    #[test]
    fn validator_scales_with_rule_count_on_generated_shapes() {
        let mut items: BTreeMap<String, Vec<RustItem>> = BTreeMap::new();
        for module_index in 0..100 {
            let module = format!("mod{module_index}");
            let mut module_items = Vec::new();
            for index in 0..50 {
                let name = format!("Widget{index}");
                let mut widget = opaque_struct(&name, &module);
                widget.type_params = vec!["T".to_string()];
                widget.shape = Some(docs::TypeShape::Struct {
                    type_params: vec!["T".to_string()],
                    fields: vec![("x".to_string(), RnxTy::F64)],
                    all_public: true,
                });
                widget.rust_def_path = vec![module.clone(), name.clone()];
                module_items.push(widget);
                let mut red = function(
                    &format!("red{index}"),
                    vec![("self".to_string(), named(&[&name]))],
                    Some(RnxTy::F32),
                );
                red.owner = Some(name.clone());
                red.kind = docs::RustItemKind::Method;
                module_items.push(red);
                module_items.push(value_enum(
                    &format!("Choice{index}"),
                    &module,
                    vec![("A", Vec::new())],
                ));
            }
            items.insert(module, module_items);
        }
        let rules = full_surface_rules(&items, &BTreeMap::new(), BTreeSet::new());
        assert!(
            rules.generic_paths.len() >= 10_000,
            "probe corpus shrank: {}",
            rules.generic_paths.len()
        );
        assert!(
            full_surface_drop_reason("let value = *mut crate::mod3::Widget7;", &rules).is_some()
        );
        assert!(
            full_surface_drop_reason(
                "let value = crate::mod3::Widget7<'static, Vec<u8>>::new(1);",
                &rules
            )
            .is_none()
        );
        let present = rules
            .generic_path_ac
            .present("let value = crate::mod3::Widget7<'static, Vec<u8>>::new(1);");
        assert!(!present.is_empty());
        for index in &present {
            let path = rules.generic_paths.iter().nth(*index).unwrap();
            assert!(
                "let value = crate::mod3::Widget7<'static, Vec<u8>>::new(1);"
                    .contains(path.as_str()),
                "{path}"
            );
        }
    }

    #[test]
    fn full_surface_validator_drops_unsound_generated_code() {
        let mut items = BTreeMap::new();
        let mut generic = opaque_struct("StreamWriter", "png");
        generic.type_params = vec!["W".to_string()];
        generic.shape = Some(docs::TypeShape::Struct {
            type_params: vec!["W".to_string()],
            fields: Vec::new(),
            all_public: false,
        });
        generic.rust_def_path = vec!["png".to_string(), "StreamWriter".to_string()];
        generic
            .trait_bounds
            .insert("W".to_string(), vec!["Write".to_string()]);
        let mut set_families = function(
            "set_families",
            vec![("families".to_string(), named(&["I"]))],
            None,
        );
        set_families.owner = Some("Query".to_string());
        set_families.fn_type_params = vec!["I".to_string()];
        set_families
            .trait_bounds
            .insert("I".to_string(), vec!["IntoIterator".to_string()]);
        let mut color = opaque_struct("Color", "tiny");
        color.shape = Some(docs::TypeShape::Struct {
            type_params: Vec::new(),
            fields: Vec::new(),
            all_public: false,
        });
        let mut red = function(
            "red",
            vec![("self".to_string(), named(&["Color"]))],
            Some(RnxTy::F32),
        );
        red.owner = Some("Color".to_string());
        red.kind = docs::RustItemKind::Method;
        let mut kind_enum = value_enum("CpalErrorKind", "rodio", vec![("DeviceBusy", Vec::new())]);
        kind_enum.shape = Some(docs::TypeShape::Enum {
            type_params: Vec::new(),
            variants: vec![("DeviceBusy".to_string(), Vec::new())],
            field_names: BTreeMap::new(),
        });
        let mut usvg_rect = opaque_struct("Rect", "usvg");
        usvg_rect.shape = Some(docs::TypeShape::Struct {
            type_params: Vec::new(),
            fields: vec![("x".to_string(), RnxTy::F64)],
            all_public: true,
        });
        usvg_rect.rust_def_path = vec!["usvg".to_string(), "Rect".to_string()];
        let mut tiny_rect = opaque_struct("Rect", "tiny");
        tiny_rect.shape = Some(docs::TypeShape::Struct {
            type_params: Vec::new(),
            fields: vec![("x0".to_string(), RnxTy::F64)],
            all_public: true,
        });
        tiny_rect.rust_def_path = vec!["tiny".to_string(), "Rect".to_string()];
        items.insert("usvg".to_string(), vec![usvg_rect]);
        items.insert("tiny2".to_string(), vec![tiny_rect]);
        let mut write_to = function(
            "write_to",
            vec![("writer".to_string(), named(&["W"]))],
            None,
        );
        write_to.owner = Some("BezPath".to_string());
        write_to.fn_type_params = vec!["W".to_string()];
        write_to
            .trait_bounds
            .insert("W".to_string(), vec!["Write".to_string()]);
        let mut set_bind_group = function(
            "set_bind_group",
            vec![("bind_group".to_string(), named(&["BG"]))],
            None,
        );
        set_bind_group.owner = Some("EncodePass".to_string());
        set_bind_group.fn_type_params = vec!["BG".to_string()];
        set_bind_group
            .trait_bounds
            .insert("BG".to_string(), vec!["From".to_string()]);
        items.insert(
            "png".to_string(),
            vec![generic, set_families, set_bind_group, write_to],
        );
        items.insert("tiny".to_string(), vec![color, red]);
        items.insert("rodio".to_string(), vec![kind_enum]);
        let rules = full_surface_rules(&items, &BTreeMap::new(), BTreeSet::new());
        assert!(
            full_surface_drop_reason(
                "let value = <$external::wgpu::Surface<i32>>::default();",
                &rules
            )
            .is_some()
        );
        assert!(
            full_surface_drop_reason("let value = *mut crate::png::StreamWriter;", &rules)
                .is_some()
        );
        assert!(
            full_surface_drop_reason(
                "let value = *mut crate::png::StreamWriter<'static, Vec<u8>>;",
                &rules
            )
            .is_none()
        );
        assert!(
            full_surface_drop_reason(
                "let value = crate::tiny::Color::from_rgba(0.0); let slots = (value.red) as i64;",
                &rules
            )
            .is_some()
        );
        assert!(
            full_surface_drop_reason(
                "let value = crate::tiny::Color::from_rgba(0.0); let slots = value.red() as i64;",
                &rules
            )
            .is_none()
        );
        assert!(
            full_surface_drop_reason(
                "match value { crate::rodio::CpalErrorKind::ErrorKind::DeviceBusy { .. } => 0 }",
                &rules
            )
            .is_some()
        );
        assert!(
            full_surface_drop_reason(
                "let value = crate::rodio::CpalErrorKind::DeviceBusy;",
                &rules
            )
            .is_none()
        );
        assert!(
            full_surface_drop_reason("let value = crate::png::Context::default();", &rules)
                .is_some()
        );
        assert!(
            full_surface_drop_reason(
                "let value = *mut crate::png::StreamWriter<'static, i32>;",
                &rules
            )
            .is_some()
        );
        assert!(
            full_surface_drop_reason("query.set_families::<i32>(&mut query);", &rules).is_some()
        );
        assert!(
            full_surface_drop_reason("query.set_families::<Vec<String>>(&mut query);", &rules)
                .is_none(),
            "{:?}",
            full_surface_drop_reason("query.set_families::<Vec<String>>(&mut query);", &rules)
        );
        assert!(
            full_surface_drop_reason(
                "pass.set_bind_group::<i32>(&mut pass, index as u32, bind_group as i32);",
                &rules
            )
            .is_some()
        );
        assert!(full_surface_drop_reason("let value = *((this as usize) as *const crate::usvg::Rect); *slots.add(0) = (value.x0).to_bits() as i64;", &rules).is_some());
        assert!(full_surface_drop_reason("let value = *((this as usize) as *const crate::usvg::Rect); *slots.add(0) = (value.x).to_bits() as i64;", &rules).is_none());
        let mut shape_trait = function("Shape", Vec::new(), None);
        shape_trait.kind = docs::RustItemKind::Trait;
        shape_trait.rust_def_path = vec![
            "kurbo".to_string(),
            "shape".to_string(),
            "Shape".to_string(),
        ];
        shape_trait.path = vec!["shape".to_string(), "Shape".to_string()];
        let mut tree_path = opaque_struct("Path", "usvg");
        tree_path.rust_def_path = vec!["usvg".to_string(), "tree".to_string(), "Path".to_string()];
        tree_path.path = vec!["Path".to_string()];
        tree_path.routed_path = vec!["usvg".to_string(), "Path".to_string()];
        items.get_mut("tiny").unwrap().push(shape_trait);
        items.insert("kurbo".to_string(), Vec::new());
        items.insert("wgpu".to_string(), Vec::new());
        items.insert("vello".to_string(), Vec::new());
        items.insert("vello_cpu".to_string(), Vec::new());
        items.get_mut("usvg").unwrap().push(tree_path);
        let mut descriptor = opaque_struct("CommandEncoderDescriptor", "wgpu_types");
        descriptor.shape = Some(docs::TypeShape::Struct {
            type_params: vec!["L".to_string()],
            fields: Vec::new(),
            all_public: true,
        });
        descriptor.rust_def_path = vec![
            "wgpu_types".to_string(),
            "CommandEncoderDescriptor".to_string(),
        ];
        descriptor.trait_impls = std::sync::Arc::new(BTreeSet::from([
            (
                "Default".to_string(),
                "CommandEncoderDescriptor".to_string(),
            ),
            ("Brush".to_string(), "*".to_string()),
        ]));
        let mut make_layout = function("make_layout", Vec::new(), None);
        make_layout.owner = Some("Layout".to_string());
        make_layout.fn_type_params = vec!["B".to_string()];
        make_layout
            .trait_bounds
            .insert("B".to_string(), vec!["Brush".to_string()]);
        items.get_mut("tiny").unwrap().push(make_layout);
        items.get_mut("tiny").unwrap().push(descriptor);
        let mut path_el = opaque_struct("PathEl", "kurbo");
        path_el.shape = Some(docs::TypeShape::Struct {
            type_params: Vec::new(),
            fields: Vec::new(),
            all_public: true,
        });
        path_el.rust_def_path = vec![
            "kurbo".to_string(),
            "bezpath".to_string(),
            "PathEl".to_string(),
        ];
        path_el.trait_impls = std::sync::Arc::new(BTreeSet::from([(
            "Clone".to_string(),
            "PathEl".to_string(),
        )]));
        items.get_mut("kurbo").unwrap().push(path_el);
        let mut instance_a = opaque_struct("Instance", "wgpu");
        instance_a.rust_def_path = vec!["wgpu".to_string(), "Instance".to_string()];
        items.get_mut("tiny").unwrap().push(instance_a);
        let mut instance_b = opaque_struct("Instance", "wgpu_core");
        instance_b.rust_def_path = vec![
            "wgpu_core".to_string(),
            "instance".to_string(),
            "Instance".to_string(),
        ];
        items.get_mut("kurbo").unwrap().push(instance_b);
        let mut expand_fn = function("expand_pass", Vec::new(), None);
        expand_fn.path = vec!["expand_interlaced_row".to_string()];
        items.get_mut("png").unwrap().push(expand_fn);
        let output_struct = value_struct("Output", "std", Vec::new());
        items.get_mut("tiny").unwrap().push(output_struct);
        let mut bez_path = value_struct("BezPath", "kurbo", Vec::new());
        bez_path.routed_path = vec![
            "vello".to_string(),
            "kurbo".to_string(),
            "BezPath".to_string(),
        ];
        items.get_mut("vello").unwrap().push(bez_path);
        let mut event_loop = opaque_struct("EventLoop", "winit");
        event_loop.type_params = vec!["T".to_string()];
        event_loop.shape = Some(docs::TypeShape::Struct {
            type_params: vec!["T".to_string()],
            fields: Vec::new(),
            all_public: false,
        });
        event_loop.rust_def_path = vec![
            "winit".to_string(),
            "event_loop".to_string(),
            "EventLoop".to_string(),
        ];
        event_loop.path = vec!["event_loop".to_string(), "EventLoop".to_string()];
        event_loop.routed_path = vec![
            "winit".to_string(),
            "event_loop".to_string(),
            "EventLoop".to_string(),
        ];
        items.insert("winit".to_string(), vec![event_loop]);
        let mut jpeg_decoder = opaque_struct("JpegDecoder", "zune_jpeg");
        jpeg_decoder.type_params = vec!["T".to_string()];
        jpeg_decoder.shape = Some(docs::TypeShape::Struct {
            type_params: vec!["T".to_string()],
            fields: Vec::new(),
            all_public: false,
        });
        jpeg_decoder.rust_def_path = vec!["zune_jpeg".to_string(), "JpegDecoder".to_string()];
        items.insert("zune_jpeg".to_string(), vec![jpeg_decoder]);
        let texture = opaque_struct("Texture", "wgpu");
        items.get_mut("tiny").unwrap().push(texture);
        let command_encoder = opaque_struct("CommandEncoder", "wgpu");
        items.get_mut("tiny").unwrap().push(command_encoder);
        let blend_vello = value_struct("BlendMode", "vello", Vec::new());
        items.get_mut("vello").unwrap().push(blend_vello);
        let blend_cpu = value_struct("BlendMode", "vello_cpu", Vec::new());
        items.get_mut("vello_cpu").unwrap().push(blend_cpu);
        let mut copy_texture = function(
            "copy_texture_to_buffer",
            vec![
                ("self".to_string(), named(&["CommandEncoder"])),
                ("source".to_string(), named(&["TexelCopyTextureInfo"])),
                ("destination".to_string(), named(&["TexelCopyBufferInfo"])),
            ],
            None,
        );
        copy_texture.owner = Some("CommandEncoder".to_string());
        copy_texture.kind = docs::RustItemKind::Method;
        items.get_mut("tiny").unwrap().push(copy_texture);
        let rules = full_surface_rules(&items, &BTreeMap::new(), BTreeSet::new());
        assert!(
            full_surface_drop_reason(
                "let value = <x as crate::vello_cpu::Shape>::area(&x);",
                &rules
            )
            .is_some()
        );
        assert!(
            full_surface_drop_reason(
                "let value = <x as crate::kurbo::shape::Shape>::area(&x);",
                &rules
            )
            .is_none()
        );
        assert!(
            full_surface_drop_reason(
                "let value = <x as crate::vello::kurbo::Shape>::area(&x);",
                &rules
            )
            .is_none(),
            "{:?}",
            full_surface_drop_reason(
                "let value = <x as crate::vello::kurbo::Shape>::area(&x);",
                &rules
            )
        );
        assert!(
            full_surface_drop_reason(
                "let value = *((this as usize) as *const crate::usvg::tree::Path);",
                &rules
            )
            .is_some()
        );
        assert!(
            full_surface_drop_reason(
                "let value = x.from_read::<codec::parameters::Parameters>(&mut x);",
                &rules
            )
            .is_some()
        );
        assert!(
            full_surface_drop_reason(
                "let value = *((this as usize) as *const crate::wgpu_types::Buffer);",
                &rules
            )
            .is_some()
        );
        assert!(
            full_surface_drop_reason(
                "if handle != 0 { drop(Box::from_raw(handle as *mut RnxDecoderImpl)); }",
                &rules
            )
            .is_some()
        );
        assert!(full_surface_drop_reason("let value = crate::resvg::tiny_skia::GradientStop::new(position as f32, usvg::Color { red: 1 });", &rules).is_some());
        assert!(
            full_surface_drop_reason(
                "let value = Box::into_raw(Box::new(usvg::Color { red: 1 }));",
                &rules
            )
            .is_none()
        );
        assert!(full_surface_drop_reason("let value = (parlance::Synthesis::has_variations(&*((this as usize) as *const crate::parley::fontique::Synthesis))) as i64;", &rules).is_some());
        assert!(
            full_surface_drop_reason(
                "let value = wgpu_types::CommandEncoderDescriptor::<i32>::default();",
                &rules
            )
            .is_some()
        );
        assert!(
            full_surface_drop_reason(
                "if handle != 0 { drop(Box::from_raw(handle as *mut codec::Context)); }",
                &rules
            )
            .is_some()
        );
        assert!(full_surface_drop_reason("if handle != 0 { drop(Box::from_raw(handle as *mut core::iter::adapters::chain::Chain<core::iter::sources::once::Once<PathEl>>)); }", &rules).is_some());
        assert!(
            full_surface_drop_reason(
                "let value = crate::png::expand_interlaced_row::expand_pass(data.as_ptr());",
                &rules
            )
            .is_some()
        );
        assert!(
            full_surface_drop_reason(
                "let value = crate::png::expand_pass(data.as_ptr());",
                &rules
            )
            .is_none()
        );
        assert!(
            full_surface_drop_reason(
                "if handle != 0 { drop(Box::from_raw(handle as *mut core::marker::PhantomData)); }",
                &rules
            )
            .is_some()
        );
        assert!(
            full_surface_drop_reason(
                "let value = path.write_to::<crate::kurbo::bezpath::PathEl>(&mut out);",
                &rules
            )
            .is_some()
        );
        assert!(full_surface_drop_reason("let value = crate::tiny::Instance::from_core(std::ptr::read((core_instance as usize) as *const crate::tiny::Instance));", &rules).is_some());
        assert!(
            full_surface_drop_reason(
                "let value = *((this as usize) as *const crate::tiny::Instance);",
                &rules
            )
            .is_none(),
            "{:?}",
            full_surface_drop_reason(
                "let value = *((this as usize) as *const crate::tiny::Instance);",
                &rules
            )
        );
        assert!(full_surface_drop_reason("let mut __lift0 = match tag { 0 => crate::ffmpeg::format::context::Context::Input(x) }; let value = crate::ffmpeg::format::chapter::Chapter::wrap(&__lift0, 0);", &rules).is_some());
        assert!(
            full_surface_drop_reason("let value = x.make_layout::<i32>();", &rules).is_none(),
            "{:?}",
            full_surface_drop_reason("let value = x.make_layout::<i32>();", &rules)
        );
        assert!(
            full_surface_drop_reason(
                "let fut: Box<dyn core::future::Future<Output = crate::tiny::Color>>;",
                &rules
            )
            .is_none(),
            "{:?}",
            full_surface_drop_reason(
                "let fut: Box<dyn core::future::Future<Output = crate::tiny::Color>>;",
                &rules
            )
        );
        assert!(
            full_surface_drop_reason(
                "drop(Box::from_raw(handle as *mut crate::vello::kurbo::BezPath));",
                &rules
            )
            .is_none(),
            "{:?}",
            full_surface_drop_reason(
                "drop(Box::from_raw(handle as *mut crate::vello::kurbo::BezPath));",
                &rules
            )
        );
        assert!(
            full_surface_drop_reason(
                "let value = crate::winit::event_loop::EventLoop::new();",
                &rules
            )
            .is_none(),
            "{:?}",
            full_surface_drop_reason(
                "let value = crate::winit::event_loop::EventLoop::new();",
                &rules
            )
        );
        assert!(
            full_surface_drop_reason(
                "let mut dec = ::zune_jpeg::JpegDecoder::new_with_options(cursor, opts);",
                &rules
            )
            .is_none(),
            "{:?}",
            full_surface_drop_reason(
                "let mut dec = ::zune_jpeg::JpegDecoder::new_with_options(cursor, opts);",
                &rules
            )
        );
        assert!(full_surface_drop_reason("let _ = crate::wgpu::CommandEncoder::copy_texture_to_buffer(&mut x, wgpu_types::TexelCopyTextureInfo::<&crate::wgpu::Texture> { texture: &*((source_texture as usize) as *const crate::wgpu::Texture), mip_level: 0 }, y, z);", &rules).is_none(), "{:?}", full_surface_drop_reason("let _ = crate::wgpu::CommandEncoder::copy_texture_to_buffer(&mut x, wgpu_types::TexelCopyTextureInfo::<&crate::wgpu::Texture> { texture: &*((source_texture as usize) as *const crate::wgpu::Texture), mip_level: 0 }, y, z);", &rules));
        assert!(full_surface_drop_reason("let _ = crate::wgpu::CommandEncoder::copy_texture_to_buffer(&mut x, &*((source_texture as usize) as *const crate::wgpu::Texture));", &rules).is_some());
        assert!(full_surface_drop_reason("let _ = crate::wgpu::CommandEncoder::copy_texture_to_buffer(&mut x, wgpu_types::TexelCopyTextureInfo::<&crate::wgpu::Texture> { texture: std::ptr::read((source_texture as usize) as *const crate::wgpu::Texture), mip_level: 0 }, y, z);", &rules).is_some());
        assert!(full_surface_drop_reason("let __lift0 = match event_tag { 1 => crate::winit::event::WindowEvent::Resized({ let slots = x; crate::winit::dpi::PhysicalSize { width: 0, height: 0 } }) };", &rules).is_none(), "{:?}", full_surface_drop_reason("let __lift0 = match event_tag { 1 => crate::winit::event::WindowEvent::Resized({ let slots = x; crate::winit::dpi::PhysicalSize { width: 0, height: 0 } }) };", &rules));
        assert!(full_surface_drop_reason("let _ = crate::vello_cpu::RenderContext::push_blend_layer(&mut x, crate::vello::peniko::BlendMode { mix: a, compose: b });", &rules).is_none(), "{:?}", full_surface_drop_reason("let _ = crate::vello_cpu::RenderContext::push_blend_layer(&mut x, crate::vello::peniko::BlendMode { mix: a, compose: b });", &rules));
    }

    #[test]
    fn full_surface_accepts_known_concrete_default_calls() {
        let mut instance = opaque_struct("Instance", "wgpu");
        instance.trait_impls = std::sync::Arc::new(BTreeSet::from([(
            "Default".to_string(),
            "Instance".to_string(),
        )]));
        let mut affine = value_struct("Affine", "vello_cpu", vec![("x", RnxTy::F64)]);
        affine.trait_impls = std::sync::Arc::new(BTreeSet::from([(
            "Default".to_string(),
            "Affine".to_string(),
        )]));
        let unknown = value_struct("UnknownAffine", "vello_cpu", vec![("x", RnxTy::F64)]);
        let items: BTreeMap<String, Vec<RustItem>> = BTreeMap::from([
            ("wgpu".to_string(), vec![instance]),
            ("vello_cpu".to_string(), vec![affine, unknown]),
        ]);
        let rules = full_surface_rules(&items, &BTreeMap::new(), BTreeSet::new());
        assert!(
            full_surface_drop_reason("let value = <crate::wgpu::Instance>::default();", &rules)
                .is_none()
        );
        assert!(
            full_surface_drop_reason(
                "let value = crate::vello_cpu::Affine::<crate::vello_cpu::Affine>::default();",
                &rules
            )
            .is_none()
        );
        assert!(
            full_surface_drop_reason(
                "let value = <crate::wgpu::Instance as core::default::Default>::default();",
                &rules
            )
            .is_none()
        );
        assert!(
            full_surface_drop_reason(
                "let value = crate::vello_cpu::Affine::<crate::vello_cpu::UnknownAffine>::default();",
                &rules
            )
            .is_some()
        );
        assert!(
            full_surface_drop_reason("let value = <crate::wgpu::Missing>::default();", &rules)
                .is_some()
        );
    }

    #[test]
    fn full_surface_accepts_scalar_arithmetic_bounds() {
        let mut counting = opaque_struct("Counting", "probe");
        counting.type_params = vec!["T".to_string()];
        counting.rust_def_path = vec!["probe".to_string(), "Counting".to_string()];
        counting.shape = Some(TypeShape::Struct {
            type_params: vec!["T".to_string()],
            fields: Vec::new(),
            all_public: false,
        });
        counting.trait_bounds.insert(
            "T".to_string(),
            vec!["Add".to_string(), "Copy".to_string()],
        );
        let items: BTreeMap<String, Vec<RustItem>> = BTreeMap::from([(
            "probe".to_string(),
            vec![counting],
        )]);
        let rules = full_surface_rules(&items, &BTreeMap::new(), BTreeSet::new());
        assert!(
            full_surface_drop_reason(
                "let value = crate::probe::Counting::<'static, i32>::new(1);",
                &rules
            )
            .is_none(),
            "{:?}",
            full_surface_drop_reason(
                "let value = crate::probe::Counting::<'static, i32>::new(1);",
                &rules
            )
        );
        assert!(
            full_surface_drop_reason(
                "let value = crate::probe::Counting::<'static, f64>::new(1.0);",
                &rules
            )
            .is_none()
        );
    }

    #[test]
    fn full_surface_generic_leaf_checks_the_qualified_path() {
        let mut png_decoder = value_struct("Decoder", "png", vec![("inner", RnxTy::U32)]);
        png_decoder.rust_def_path = vec![
            "png".to_string(),
            "decoder".to_string(),
            "Decoder".to_string(),
        ];
        png_decoder.path = png_decoder.rust_def_path.clone();
        png_decoder.type_params = vec!["R".to_string()];
        png_decoder.shape = Some(TypeShape::Struct {
            type_params: vec!["R".to_string()],
            fields: vec![("inner".to_string(), RnxTy::U32)],
            all_public: true,
        });
        let mut ffmpeg_decoder = opaque_struct("Decoder", "ffmpeg");
        ffmpeg_decoder.rust_def_path = vec![
            "ffmpeg".to_string(),
            "codec".to_string(),
            "decoder".to_string(),
            "Decoder".to_string(),
        ];
        ffmpeg_decoder.path = ffmpeg_decoder.rust_def_path.clone();
        let items: BTreeMap<String, Vec<RustItem>> = BTreeMap::from([
            ("png".to_string(), vec![png_decoder]),
            ("ffmpeg".to_string(), vec![ffmpeg_decoder]),
        ]);
        let rules = full_surface_rules(&items, &BTreeMap::new(), BTreeSet::new());
        let concrete = "let value = *((this as usize) as *const crate::ffmpeg::codec::decoder::Decoder);";
        assert!(
            full_surface_drop_reason(concrete, &rules).is_none(),
            "{:?}",
            full_surface_drop_reason(concrete, &rules)
        );
        let generic = "let value = *((this as usize) as *const crate::png::decoder::Decoder);";
        assert!(
            full_surface_drop_reason(generic, &rules)
                .is_some_and(|reason| reason.starts_with("generic type `"))
        );
    }

    #[test]
    fn full_surface_accepts_public_intermediate_modules() {
        let mut out = value_struct(
            "Output",
            "software",
            vec![("x", RnxTy::U32)],
        );
        out.name = "Context".to_string();
        out.rust_def_path = vec![
            "software".to_string(),
            "scaling".to_string(),
            "context".to_string(),
            "Context".to_string(),
        ];
        out.routed_path = out.rust_def_path.clone();
        let mut module = out.clone();
        module.name = "context".to_string();
        module.kind = docs::RustItemKind::Module;
        module.shape = None;
        module.path = vec![
            "software".to_string(),
            "scaling".to_string(),
            "context".to_string(),
        ];
        module.routed_path = module.path.clone();
        let mut binding = value_struct(
            "BindGroupLayoutEntry",
            "software",
            vec![("binding", RnxTy::U32)],
        );
        binding.rust_def_path = vec![
            "software".to_string(),
            "binding".to_string(),
            "BindGroupLayoutEntry".to_string(),
        ];
        binding.routed_path = vec![
            "software".to_string(),
            "BindGroupLayoutEntry".to_string(),
        ];
        let items: BTreeMap<String, Vec<RustItem>> = BTreeMap::from([(
            "ffmpeg".to_string(),
            vec![out, module, binding],
        )]);
        let rules = full_surface_rules(&items, &BTreeMap::new(), BTreeSet::new());
        assert!(
            full_surface_drop_reason(
                "let value = crate::ffmpeg::software::scaling::context::Context;",
                &rules
            )
            .is_none(),
            "{:?}",
            full_surface_drop_reason(
                "let value = crate::ffmpeg::software::scaling::context::Context;",
                &rules
            )
        );
        assert!(
            full_surface_drop_reason(
                "let value = crate::ffmpeg::software::binding::BindGroupLayoutEntry;",
                &rules
            )
            .is_some()
        );
    }

    #[test]
    fn full_surface_generic_default_drop_only_for_nonscalar_args() {
        let mut logical = value_struct("LogicalPosition", "winit", vec![("x", RnxTy::F64)]);
        logical.trait_impls = std::sync::Arc::new(BTreeSet::from([(
            "Default".to_string(),
            "LogicalPosition".to_string(),
        )]));
        let mut point = value_struct("Point", "winit", vec![("x", RnxTy::F64)]);
        point.trait_impls = std::sync::Arc::new(BTreeSet::from([(
            "Default".to_string(),
            "Point".to_string(),
        )]));
        let items: BTreeMap<String, Vec<RustItem>> = BTreeMap::from([(
            "winit".to_string(),
            vec![logical, point],
        )]);
        let rules = full_surface_rules(&items, &BTreeMap::new(), BTreeSet::new());
        assert!(
            full_surface_drop_reason(
                "let value = crate::winit::dpi::LogicalPosition::<alloc::string::String>::default();",
                &rules
            )
            .is_none()
        );
        assert!(
            full_surface_drop_reason(
                "let value = crate::winit::dpi::LogicalPosition::<f64>::default();",
                &rules
            )
            .is_none()
        );
        assert!(
            full_surface_drop_reason(
                "let value = crate::winit::geometry::Point::<crate::taffy::tree::AxisStaticPosition>::default();",
                &rules
            )
            .is_some()
        );
    }

    fn full_surface_validator_tracks_receiver_types() {
        let mut items: BTreeMap<String, Vec<RustItem>> = BTreeMap::new();
        let mut glyph = value_struct(
            "Glyph",
            "parley",
            vec![
                ("id", RnxTy::U32),
                ("x", RnxTy::F32),
                ("y", RnxTy::F32),
                ("advance", RnxTy::F32),
            ],
        );
        glyph.rust_def_path = vec![
            "parley".to_string(),
            "layout".to_string(),
            "Glyph".to_string(),
        ];
        glyph.routed_path = vec![
            "parley".to_string(),
            "layout".to_string(),
            "Glyph".to_string(),
        ];
        let mut cluster = opaque_struct("Cluster", "parley");
        cluster.rust_def_path = vec![
            "parley".to_string(),
            "layout".to_string(),
            "Cluster".to_string(),
        ];
        cluster.routed_path = vec![
            "parley".to_string(),
            "layout".to_string(),
            "Cluster".to_string(),
        ];
        cluster.shape = Some(TypeShape::Struct {
            type_params: Vec::new(),
            fields: Vec::new(),
            all_public: false,
        });
        let mut glyphs = function(
            "glyphs",
            vec![("self".to_string(), named(&["Cluster"]))],
            Some(RnxTy::Iterator(Box::new(named(&[
                "parley", "layout", "Glyph",
            ])))),
        );
        glyphs.owner = Some("Cluster".to_string());
        glyphs.kind = docs::RustItemKind::Method;
        glyphs.rust_def_path = vec![
            "parley".to_string(),
            "layout".to_string(),
            "Cluster".to_string(),
            "glyphs".to_string(),
        ];
        glyphs.routed_path = glyphs.rust_def_path.clone();
        let mut advance = function(
            "advance",
            vec![("self".to_string(), named(&["Cluster"]))],
            Some(RnxTy::F32),
        );
        advance.owner = Some("Cluster".to_string());
        advance.kind = docs::RustItemKind::Method;
        let mut line_metrics = value_struct(
            "LineMetrics",
            "parley",
            vec![
                ("line_height", RnxTy::F32),
                ("baseline", RnxTy::F32),
                ("advance", RnxTy::F32),
            ],
        );
        line_metrics.rust_def_path = vec![
            "parley".to_string(),
            "layout".to_string(),
            "LineMetrics".to_string(),
        ];
        line_metrics.routed_path = line_metrics.rust_def_path.clone();
        let mut range = value_struct(
            "Range",
            "core",
            vec![("start", RnxTy::Usize), ("end", RnxTy::Usize)],
        );
        range.rust_def_path = vec!["core".to_string(), "ops".to_string(), "Range".to_string()];
        range.routed_path = range.rust_def_path.clone();
        let mut line = opaque_struct("Line", "parley");
        line.rust_def_path = vec![
            "parley".to_string(),
            "layout".to_string(),
            "Line".to_string(),
        ];
        line.routed_path = line.rust_def_path.clone();
        line.shape = Some(TypeShape::Struct {
            type_params: Vec::new(),
            fields: Vec::new(),
            all_public: false,
        });
        let mut metrics = function(
            "metrics",
            vec![("self".to_string(), named(&["Line"]))],
            Some(named(&["parley", "layout", "LineMetrics"])),
        );
        metrics.owner = Some("Line".to_string());
        metrics.kind = docs::RustItemKind::Method;
        metrics.rust_def_path = vec![
            "parley".to_string(),
            "layout".to_string(),
            "Line".to_string(),
            "metrics".to_string(),
        ];
        metrics.routed_path = metrics.rust_def_path.clone();
        let mut text_range = function(
            "text_range",
            vec![("self".to_string(), named(&["Line"]))],
            Some(RnxTy::Named {
                path: vec!["core".to_string(), "ops".to_string(), "Range".to_string()],
                args: vec![RnxTy::Usize],
            }),
        );
        text_range.owner = Some("Line".to_string());
        text_range.kind = docs::RustItemKind::Method;
        text_range.rust_def_path = vec![
            "parley".to_string(),
            "layout".to_string(),
            "Line".to_string(),
            "text_range".to_string(),
        ];
        text_range.routed_path = text_range.rust_def_path.clone();
        let mut end_method = function(
            "end",
            vec![("self".to_string(), named(&["Line"]))],
            Some(RnxTy::Usize),
        );
        end_method.owner = Some("Line".to_string());
        end_method.kind = docs::RustItemKind::Method;
        let mut active = opaque_struct("ActiveEventLoop", "winit");
        active.rust_def_path = vec![
            "winit".to_string(),
            "event_loop".to_string(),
            "ActiveEventLoop".to_string(),
        ];
        active.routed_path = active.rust_def_path.clone();
        let mut exit_method = function(
            "exit",
            vec![("self".to_string(), named(&["ActiveEventLoop"]))],
            None,
        );
        exit_method.owner = Some("ActiveEventLoop".to_string());
        exit_method.kind = docs::RustItemKind::Method;
        items.insert(
            "parley".to_string(),
            vec![
                glyph,
                cluster,
                glyphs,
                advance,
                line_metrics,
                line,
                metrics,
                text_range,
                end_method,
            ],
        );
        items.insert("core".to_string(), vec![range]);
        items.insert("winit".to_string(), vec![active, exit_method]);
        let rules = full_surface_rules(&items, &BTreeMap::new(), BTreeSet::new());
        let cluster_code = "let iter = crate::parley::layout::Cluster::<'static, i32>::glyphs(&*((this as usize) as *const crate::parley::Cluster<'static, i32>)); let value: Vec<_> = iter.collect(); let __items = (value).into_iter().enumerate(); let __vals: Vec<i64> = __items.map(|(_, __item)| { (__item.advance) as i64 }).collect();";
        assert!(
            full_surface_drop_reason(cluster_code, &rules).is_none(),
            "{:?}",
            full_surface_drop_reason(cluster_code, &rules)
        );
        let metrics_code = "let value = std::ptr::read(crate::parley::layout::Line::<'static, i32>::metrics(&*((this as usize) as *const crate::parley::Line<'static, i32>))); *slots.add(0) = ((value.line_height) as f64).to_bits() as i64;";
        assert!(
            full_surface_drop_reason(metrics_code, &rules).is_none(),
            "{:?}",
            full_surface_drop_reason(metrics_code, &rules)
        );
        let range_code = "let value = crate::parley::layout::Line::<'static, i32>::text_range(&*((this as usize) as *const crate::parley::Line<'static, i32>)); *slots.add(1) = (value.end) as i64;";
        assert!(
            full_surface_drop_reason(range_code, &rules).is_none(),
            "{:?}",
            full_surface_drop_reason(range_code, &rules)
        );
        let handler_code = "pub struct RnxApplicationHandlerImpl { vtable: &'static RnxApplicationHandlerImplVtable } fn exiting(&mut self, __a0: &crate::winit::event_loop::ActiveEventLoop) { (self.vtable.exiting)(self.__cb_exiting.ptr() as usize); }";
        assert!(
            full_surface_drop_reason(handler_code, &rules).is_none(),
            "{:?}",
            full_surface_drop_reason(handler_code, &rules)
        );
        let nested_code = "let __out = match tag { 1 => std::option::Option::Some(accesskit::TreeUpdate { nodes: x }), _ => std::option::Option::None };";
        assert!(
            full_surface_drop_reason(nested_code, &rules).is_none(),
            "{:?}",
            full_surface_drop_reason(nested_code, &rules)
        );
        let pattern_code = "let tag: i64 = match value { std::result::Result::Err(__v0) => { match __v0 { crate::winit::raw_window_handle::HandleError::NotSupported { .. } => { 0 } } }, _ => 0 };";
        assert!(
            full_surface_drop_reason(pattern_code, &rules).is_none(),
            "{:?}",
            full_surface_drop_reason(pattern_code, &rules)
        );
        let wrong_receiver = "let value = *((this as usize) as *const crate::parley::layout::Cluster); *slots.add(0) = (value.advance) as i64;";
        assert!(
            full_surface_drop_reason(wrong_receiver, &rules).is_some(),
            "{:?}",
            full_surface_drop_reason(wrong_receiver, &rules)
        );
    }

    #[test]
    fn full_surface_validator_scope_literals_and_variant_regressions() {
        let mut items: BTreeMap<String, Vec<RustItem>> = BTreeMap::new();
        let mut glyph = value_struct("Glyph", "parley", vec![("advance", RnxTy::F32)]);
        glyph.rust_def_path = vec![
            "parley".to_string(),
            "layout".to_string(),
            "Glyph".to_string(),
        ];
        glyph.routed_path = glyph.rust_def_path.clone();
        let mut cluster = opaque_struct("Cluster", "parley");
        cluster.rust_def_path = vec![
            "parley".to_string(),
            "layout".to_string(),
            "Cluster".to_string(),
        ];
        cluster.routed_path = cluster.rust_def_path.clone();
        cluster.shape = Some(TypeShape::Struct {
            type_params: Vec::new(),
            fields: Vec::new(),
            all_public: false,
        });
        let mut advance = function(
            "advance",
            vec![("self".to_string(), named(&["Cluster"]))],
            Some(RnxTy::F32),
        );
        advance.owner = Some("Cluster".to_string());
        advance.kind = docs::RustItemKind::Method;
        let mut other = value_struct("OtherMetrics", "parley", vec![("metrics", RnxTy::F32)]);
        other.rust_def_path = vec!["parley".to_string(), "OtherMetrics".to_string()];
        other.routed_path = other.rust_def_path.clone();
        let mut line = opaque_struct("Line", "parley");
        line.rust_def_path = vec![
            "parley".to_string(),
            "layout".to_string(),
            "Line".to_string(),
        ];
        line.routed_path = line.rust_def_path.clone();
        line.shape = Some(TypeShape::Struct {
            type_params: Vec::new(),
            fields: Vec::new(),
            all_public: false,
        });
        let mut metrics = function(
            "metrics",
            vec![("self".to_string(), named(&["Line"]))],
            None,
        );
        metrics.owner = Some("Line".to_string());
        metrics.kind = docs::RustItemKind::Method;
        let mut tree_update = value_struct(
            "TreeUpdate",
            "accesskit",
            vec![("nodes", named(&["accesskit", "Node"]))],
        );
        tree_update.rust_def_path = vec!["accesskit".to_string(), "TreeUpdate".to_string()];
        tree_update.routed_path = tree_update.rust_def_path.clone();
        let mut handle_error =
            value_enum("HandleError", "winit", vec![("NotSupported", Vec::new())]);
        handle_error.rust_def_path = vec![
            "winit".to_string(),
            "raw_window_handle".to_string(),
            "HandleError".to_string(),
        ];
        handle_error.routed_path = handle_error.rust_def_path.clone();
        items.insert(
            "parley".to_string(),
            vec![glyph, cluster, advance, other, line, metrics],
        );
        items.insert("accesskit".to_string(), vec![tree_update]);
        items.insert("winit".to_string(), vec![handle_error]);
        let rules = full_surface_rules(&items, &BTreeMap::new(), BTreeSet::new());
        let shadowed = "let value = *((this as usize) as *const crate::parley::layout::Cluster); let value = *((this as usize) as *const crate::parley::layout::Glyph); *slots.add(0) = (value.advance) as i64;";
        assert!(
            full_surface_drop_reason(shadowed, &rules).is_none(),
            "{:?}",
            full_surface_drop_reason(shadowed, &rules)
        );
        let colliding = "let value = *((this as usize) as *const crate::parley::OtherMetrics); *slots.add(0) = (value.metrics) as i64;";
        assert!(
            full_surface_drop_reason(colliding, &rules).is_none(),
            "{:?}",
            full_surface_drop_reason(colliding, &rules)
        );
        let bad_literal =
            "let __out = std::option::Option::Some(accesskit::TreeUpdate { bogus: x });";
        assert!(
            full_surface_drop_reason(bad_literal, &rules).is_some(),
            "{:?}",
            full_surface_drop_reason(bad_literal, &rules)
        );
        let good_literal =
            "let __out = std::option::Option::Some(accesskit::TreeUpdate { nodes: x });";
        assert!(
            full_surface_drop_reason(good_literal, &rules).is_none(),
            "{:?}",
            full_surface_drop_reason(good_literal, &rules)
        );
        let bad_variant =
            "match value { crate::winit::raw_window_handle::HandleError::Bogus { .. } => 0 }";
        assert!(
            full_surface_drop_reason(bad_variant, &rules).is_some(),
            "{:?}",
            full_surface_drop_reason(bad_variant, &rules)
        );
        let good_variant = "match value { crate::winit::raw_window_handle::HandleError::NotSupported { .. } => 0 }";
        assert!(
            full_surface_drop_reason(good_variant, &rules).is_none(),
            "{:?}",
            full_surface_drop_reason(good_variant, &rules)
        );
    }

    #[test]
    fn full_surface_validator_drops_bridge_field_and_payload_snippets() {
        let mut items: BTreeMap<String, Vec<RustItem>> = BTreeMap::new();
        let mut color = opaque_struct("Color", "resvg");
        color.rust_def_path = vec!["resvg".into(), "tiny_skia".into(), "Color".into()];
        color.routed_path = color.rust_def_path.clone();
        let mut from_rgba = function(
            "from_rgba",
            vec![
                ("r".into(), RnxTy::F32),
                ("g".into(), RnxTy::F32),
                ("b".into(), RnxTy::F32),
                ("a".into(), RnxTy::F32),
            ],
            Some(RnxTy::Option(Box::new(named(&[
                "resvg",
                "tiny_skia",
                "Color",
            ])))),
        );
        from_rgba.owner = Some("Color".into());
        from_rgba.kind = RustItemKind::Method;
        from_rgba.rust_def_path = vec![
            "resvg".into(),
            "tiny_skia".into(),
            "Color".into(),
            "from_rgba".into(),
        ];
        from_rgba.routed_path = from_rgba.rust_def_path.clone();
        let mut red = function(
            "red",
            vec![("self".into(), named(&["Color"]))],
            Some(RnxTy::F32),
        );
        red.owner = Some("Color".into());
        red.kind = RustItemKind::Method;
        red.rust_def_path = vec![
            "resvg".into(),
            "tiny_skia".into(),
            "Color".into(),
            "red".into(),
        ];
        red.routed_path = red.rust_def_path.clone();
        let mut green = function(
            "green",
            vec![("self".into(), named(&["Color"]))],
            Some(RnxTy::F32),
        );
        green.owner = Some("Color".into());
        green.kind = RustItemKind::Method;
        green.routed_path = from_rgba.rust_def_path.clone();
        let mut try_color = function(
            "try_color",
            vec![("v".into(), RnxTy::F32)],
            Some(RnxTy::Result(
                Box::new(named(&["resvg", "tiny_skia", "Color"])),
                Box::new(RnxTy::Unit),
            )),
        );
        try_color.owner = Some("Color".into());
        try_color.kind = RustItemKind::Method;
        try_color.rust_def_path = vec![
            "resvg".into(),
            "tiny_skia".into(),
            "Color".into(),
            "try_color".into(),
        ];
        try_color.routed_path = try_color.rust_def_path.clone();
        let mut wrapper = value_enum(
            "Wrapper",
            "resvg",
            vec![("Payload", vec![named(&["resvg", "tiny_skia", "Color"])])],
        );
        wrapper.rust_def_path = vec!["resvg".into(), "Wrapper".into()];
        wrapper.routed_path = wrapper.rust_def_path.clone();
        let mut holder = value_enum(
            "Holder",
            "resvg",
            vec![("Named", vec![named(&["resvg", "tiny_skia", "Color"])])],
        );
        if let Some(TypeShape::Enum { field_names, .. }) = &mut holder.shape {
            field_names.insert("Named".into(), vec!["inner".into()]);
        }
        holder.rust_def_path = vec!["resvg".into(), "Holder".into()];
        holder.routed_path = holder.rust_def_path.clone();
        items.insert(
            "resvg".into(),
            vec![color, from_rgba, red, green, try_color, wrapper, holder],
        );

        let mut usvg_rect = value_struct(
            "Rect",
            "usvg",
            vec![
                ("x", RnxTy::F64),
                ("y", RnxTy::F64),
                ("w", RnxTy::F64),
                ("h", RnxTy::F64),
            ],
        );
        usvg_rect.rust_def_path = vec!["usvg".into(), "Rect".into()];
        usvg_rect.routed_path = usvg_rect.rust_def_path.clone();
        items.insert("usvg".into(), vec![usvg_rect]);
        let mut tiny_rect = value_struct(
            "Rect",
            "tiny",
            vec![
                ("x0", RnxTy::F64),
                ("y0", RnxTy::F64),
                ("x1", RnxTy::F64),
                ("y1", RnxTy::F64),
            ],
        );
        tiny_rect.rust_def_path = vec!["tiny_skia".into(), "Rect".into()];
        tiny_rect.routed_path = tiny_rect.rust_def_path.clone();
        items.insert("tiny2".into(), vec![tiny_rect]);

        let mut size = opaque_struct("Size", "usvg");
        size.shape = Some(TypeShape::Struct {
            type_params: Vec::new(),
            fields: vec![("width".into(), RnxTy::F32), ("height".into(), RnxTy::F32)],
            all_public: false,
        });
        size.rust_def_path = vec!["usvg".into(), "Size".into()];
        size.routed_path = size.rust_def_path.clone();
        let mut size_width = function(
            "width",
            vec![("self".into(), named(&["Size"]))],
            Some(RnxTy::F32),
        );
        size_width.owner = Some("Size".into());
        size_width.kind = RustItemKind::Method;
        size_width.routed_path = size.rust_def_path.clone();
        items.get_mut("usvg").unwrap().push(size);
        items.get_mut("usvg").unwrap().push(size_width);

        let texture_format = value_enum("TextureFormat", "wgpu", vec![("R8Unorm", Vec::new())]);
        let features = value_struct(
            "TextureFormatFeatures",
            "wgpu",
            vec![
                ("allowed_usages", named(&["wgpu", "TextureUsages"])),
                ("flags", named(&["wgpu", "TextureFormatFeatureFlags"])),
            ],
        );
        let mut descriptor = value_struct(
            "TextureDescriptor",
            "wgpu",
            vec![(
                "format",
                RnxTy::Option(Box::new(named(&["wgpu", "TextureFormat"]))),
            )],
        );
        descriptor.rust_def_path = vec!["wgpu".into(), "TextureDescriptor".into()];
        descriptor.routed_path = descriptor.rust_def_path.clone();
        items.insert("wgpu".into(), vec![texture_format, features, descriptor]);

        let rules = full_surface_rules(&items, &BTreeMap::new(), BTreeSet::new());
        let color_match = "\
pub unsafe extern \"C\" fn rnx_accesskit_Node_background_color(this: i64, out_slots: i64) -> i64 { \
    let value = crate::resvg::tiny_skia::Color::from_rgba(0.0, 0.0, 0.0, 1.0); \
    let slots = rnx_bytes_data(out_slots as *mut u8) as *mut i64; \
    let tag: i64 = match value { None => 0, Some(__v0) => { *slots.add(0) = (__v0.red) as i64; *slots.add(1) = (__v0.green) as i64; 1 } }; \
    tag \
}";
        assert!(
            full_surface_drop_reason(color_match, &rules).is_some(),
            "color match: {:?}",
            full_surface_drop_reason(color_match, &rules)
        );
        let color_match_valid = color_match
            .replace("(__v0.red)", "(__v0.red())")
            .replace("(__v0.green)", "(__v0.green())");
        assert!(
            full_surface_drop_reason(&color_match_valid, &rules).is_none(),
            "valid color match: {:?}",
            full_surface_drop_reason(&color_match_valid, &rules)
        );

        let result_bad = "let value = crate::resvg::tiny_skia::Color::try_color(0.0); let tag: i64 = match value { Ok(__v0) => { (__v0.red) as i64 }, Err(_) => 0 }; tag";
        assert!(
            full_surface_drop_reason(result_bad, &rules).is_some(),
            "Result Ok payload: {:?}",
            full_surface_drop_reason(result_bad, &rules)
        );
        let result_good = "let value = crate::resvg::tiny_skia::Color::try_color(0.0); let tag: i64 = match value { Ok(__v0) => { (__v0.red()) as i64 }, Err(_) => 0 }; tag";
        assert!(
            full_surface_drop_reason(result_good, &rules).is_none(),
            "valid Result Ok payload: {:?}",
            full_surface_drop_reason(result_good, &rules)
        );
        let tuple_variant_bad = "let value = *((this as usize) as *const crate::resvg::Wrapper); match value { crate::resvg::Wrapper::Payload(__v0) => { (__v0.red) as i64 } }";
        assert!(
            full_surface_drop_reason(tuple_variant_bad, &rules).is_some(),
            "tuple variant payload: {:?}",
            full_surface_drop_reason(tuple_variant_bad, &rules)
        );
        let struct_variant_bad = "let value = *((this as usize) as *const crate::resvg::Holder); match value { crate::resvg::Holder::Named { inner: __v1 } => { (__v1.red) as i64 } }";
        assert!(
            full_surface_drop_reason(struct_variant_bad, &rules).is_some(),
            "struct variant payload: {:?}",
            full_surface_drop_reason(struct_variant_bad, &rules)
        );

        let rect_bad = "let value = *((this as usize) as *const crate::usvg::Rect); *slots.add(0) = (value.x0).to_bits() as i64;";
        assert!(
            full_surface_drop_reason(rect_bad, &rules).is_some(),
            "usvg rect x0: {:?}",
            full_surface_drop_reason(rect_bad, &rules)
        );
        let rect_good = "let value = *((this as usize) as *const crate::usvg::Rect); *slots.add(0) = (value.x).to_bits() as i64;";
        assert!(
            full_surface_drop_reason(rect_good, &rules).is_none(),
            "usvg rect x: {:?}",
            full_surface_drop_reason(rect_good, &rules)
        );

        let size_bad = "let value = *((this as usize) as *const crate::usvg::Size); *slots.add(0) = (value.width).to_bits() as i64;";
        assert!(
            full_surface_drop_reason(size_bad, &rules).is_some(),
            "usvg size width: {:?}",
            full_surface_drop_reason(size_bad, &rules)
        );
        let size_good = "let value = *((this as usize) as *const crate::usvg::Size); *slots.add(0) = (value.width()).to_bits() as i64;";
        assert!(
            full_surface_drop_reason(&size_good, &rules).is_none(),
            "usvg size width(): {:?}",
            full_surface_drop_reason(&size_good, &rules)
        );

        let format_bad = "\
let value = *((this as usize) as *const crate::wgpu::TextureDescriptor); \
match value.format { None => { *slots.add(2) = 0 }, Some(value_format_v) => { *slots.add(2) = 1; *slots.add(3) = (value_format_v.allowed_usages).bits() as i64 } }";
        assert!(
            full_surface_drop_reason(format_bad, &rules).is_some(),
            "texture format fields: {:?}",
            full_surface_drop_reason(format_bad, &rules)
        );
        let format_good = "\
let value = *((this as usize) as *const crate::wgpu::TextureDescriptor); \
match value.format { None => { *slots.add(2) = 0 }, Some(value_format_v) => { *slots.add(2) = 1; match value_format_v { crate::wgpu::TextureFormat::R8Unorm { .. } => { *slots.add(3) = 0 } } } }";
        assert!(
            full_surface_drop_reason(format_good, &rules).is_none(),
            "valid texture format variant: {:?}",
            full_surface_drop_reason(format_good, &rules)
        );
    }

    #[test]
    fn full_surface_validator_drops_wrong_enum_arm_and_private_module() {
        let mut items: BTreeMap<String, Vec<RustItem>> = BTreeMap::new();
        let mut peniko_blend = value_struct("BlendMode", "vello", vec![("x", RnxTy::F32)]);
        peniko_blend.rust_def_path = vec!["vello".into(), "peniko".into(), "BlendMode".into()];
        peniko_blend.routed_path = peniko_blend.rust_def_path.clone();
        items.insert("vello".into(), vec![peniko_blend]);
        let mut tiny_blend = value_enum("BlendMode", "resvg", vec![("Clear", Vec::new())]);
        tiny_blend.rust_def_path = vec!["resvg".into(), "tiny_skia".into(), "BlendMode".into()];
        tiny_blend.routed_path = tiny_blend.rust_def_path.clone();
        items.insert("resvg".into(), vec![tiny_blend]);
        let mut entry = value_struct(
            "BindGroupLayoutEntry",
            "wgpu_types",
            vec![("binding", RnxTy::U32)],
        );
        entry.rust_def_path = vec![
            "wgpu_types".into(),
            "binding".into(),
            "BindGroupLayoutEntry".into(),
        ];
        entry.routed_path = vec!["wgpu_types".into(), "BindGroupLayoutEntry".into()];
        items.insert("wgpu_types".into(), vec![entry]);
        let rules = full_surface_rules(&items, &BTreeMap::new(), BTreeSet::new());
        let wrong_arm = "let value = *((this as usize) as *const crate::vello::peniko::BlendMode); let tag: i64 = match value { crate::resvg::tiny_skia::BlendMode::Clear { .. } => 0 }; tag";
        assert!(
            full_surface_drop_reason(wrong_arm, &rules).is_some(),
            "wrong enum arm: {:?}",
            full_surface_drop_reason(wrong_arm, &rules)
        );
        let right_arm = "let value = *((this as usize) as *const crate::vello::peniko::BlendMode); let tag: i64 = match value { crate::vello::peniko::BlendMode { x: __v } => (__v.x) as i64 }; tag";
        assert!(
            full_surface_drop_reason(right_arm, &rules).is_none(),
            "matching arm: {:?}",
            full_surface_drop_reason(right_arm, &rules)
        );
        let private_path = "let value = wgpu_types::binding::BindGroupLayoutEntry { binding: 0 };";
        assert!(
            full_surface_drop_reason(private_path, &rules).is_some(),
            "private module path: {:?}",
            full_surface_drop_reason(private_path, &rules)
        );
        let public_path = "let value = crate::wgpu_types::BindGroupLayoutEntry { binding: 0 };";
        assert!(
            full_surface_drop_reason(public_path, &rules).is_none(),
            "public module path: {:?}",
            full_surface_drop_reason(public_path, &rules)
        );
    }

    fn full_surface_filter_fixture() -> (
        BTreeMap<String, Vec<RustItem>>,
        BridgeLowering,
        &'static str,
        &'static str,
    ) {
        let mut items: BTreeMap<String, Vec<RustItem>> = BTreeMap::new();
        let color = opaque_struct("Color", "tiny");
        let mut red = function(
            "red",
            vec![("self".into(), named(&["Color"]))],
            Some(RnxTy::F32),
        );
        red.owner = Some("Color".into());
        red.kind = RustItemKind::Method;
        items.insert("tiny".into(), vec![color, red]);
        let no_externals: BTreeMap<String, BTreeMap<String, String>> = BTreeMap::new();
        let no_module_crates: BTreeMap<String, String> = BTreeMap::new();
        let mut lowering = lower_bridge_workspace(
            &items,
            &BTreeMap::new(),
            &BTreeMap::new(),
            false,
            false,
            None,
            &no_externals,
            &BTreeMap::new(),
            &BTreeMap::new(),
            &BTreeSet::new(),
            &no_module_crates,
            1,
        );
        lowering.prepared.module_order = vec!["tiny".to_string()];
        let bad_code =
            "let value = crate::tiny::Color::from_rgba(0.0); let slots = (value.red) as i64;";
        let good_code =
            "let value = crate::tiny::Color::from_rgba(0.0); let slots = value.red() as i64;";
        let bad_legacy = wrapper::CExport {
            symbol: "rnx_bad_legacy".into(),
            rust_call: "$external::tiny::Color::red".into(),
            alias: String::new(),
            rnx_name: "badLegacy".into(),
            module_path: vec!["tiny".into()],
            params: Vec::new(),
            result: Some(wrapper::ParamKind::Scalar(wrapper::AbiType::Int)),
            doc: String::new(),
        };
        let good_legacy = wrapper::CExport {
            symbol: "rnx_good_legacy".into(),
            rust_call: "crate::tiny::Color::red".into(),
            alias: String::new(),
            rnx_name: "goodLegacy".into(),
            module_path: vec!["tiny".into()],
            params: Vec::new(),
            result: Some(wrapper::ParamKind::Scalar(wrapper::AbiType::Int)),
            doc: String::new(),
        };
        lowering.modules.insert(
            "tiny".to_string(),
            lowered_core(
                vec![
                    bridge_fn("rnx_bad_fn", bad_code),
                    bridge_fn("rnx_good_fn", good_code),
                ],
                vec![bad_legacy, good_legacy],
            ),
        );
        (items, lowering, bad_code, good_code)
    }

    #[test]
    fn full_surface_mode_drops_bad_exports_and_wrappers() {
        let (items, mut lowering, bad_code, good_code) = full_surface_filter_fixture();
        let mut modules = BTreeMap::new();
        modules.insert("tiny".to_string(), lowering.modules.remove("tiny").unwrap());
        apply_full_surface_filter(
            &mut modules,
            &["tiny".to_string()],
            &items,
            &BTreeMap::new(),
            &BTreeSet::new(),
        );
        let core = modules.get("tiny").unwrap();
        let fns: Vec<&str> = core.lowered.fns.iter().map(|f| f.symbol.as_str()).collect();
        assert_eq!(
            fns,
            vec!["rnx_good_fn"],
            "lowered fns after filter: {fns:?}"
        );
        let legacy: Vec<&str> = core.legacy.iter().map(|e| e.symbol.as_str()).collect();
        assert_eq!(
            legacy,
            vec!["rnx_good_legacy"],
            "legacy exports after filter: {legacy:?}"
        );
        assert!(core.unsupported.iter().any(|item| item.name == "bad_fn"));
        assert!(core.unsupported.iter().any(|item| item.name == "badLegacy"));
        lowering.modules = modules;
        let (exports, symbols, unsupported) =
            c_exports_from_lowering(&lowering, &items, &BTreeMap::new(), None);
        assert!(!exports.contains(bad_code), "bad export present: {exports}");
        assert!(
            exports.contains(good_code),
            "good export missing: {exports}"
        );
        assert!(
            !symbols
                .iter()
                .any(|symbol| symbol == "rnx_bad_fn" || symbol == "rnx_bad_legacy"),
            "symbols: {symbols:?}"
        );
        assert!(unsupported.iter().any(|item| item.name == "bad_fn"));
        let core = lowering.modules.remove("tiny").unwrap();
        let prepared = prepared_module_from_core("tiny", core, &lowering.prepared);
        let wrapper_symbols: Vec<&str> =
            prepared.all_fns.iter().map(|f| f.symbol.as_str()).collect();
        assert!(
            !wrapper_symbols.iter().any(|symbol| *symbol == "rnx_bad_fn"),
            "wrapper symbols: {wrapper_symbols:?}"
        );
        assert!(
            wrapper_symbols
                .iter()
                .any(|symbol| *symbol == "rnx_good_fn"),
            "wrapper symbols: {wrapper_symbols:?}"
        );
    }

    #[test]
    fn normal_used_symbols_build_keeps_wrappers_and_exports_consistent() {
        let (items, lowering, bad_code, good_code) = full_surface_filter_fixture();
        let used: BTreeSet<String> = [
            "rnx_bad_fn",
            "rnx_good_fn",
            "rnx_bad_legacy",
            "rnx_good_legacy",
        ]
        .into_iter()
        .map(str::to_string)
        .collect();
        let (exports, symbols, unsupported) =
            c_exports_from_lowering(&lowering, &items, &BTreeMap::new(), Some(&used));
        assert!(
            exports.contains(bad_code),
            "normal build dropped a generator-produced fn: {exports}"
        );
        assert!(
            exports.contains(good_code),
            "normal build dropped a valid fn: {exports}"
        );
        assert!(
            !unsupported
                .iter()
                .any(|item| item.name == "bad_fn" || item.name == "badLegacy"),
            "unsupported: {unsupported:?}"
        );
        for symbol in &used {
            assert!(
                symbols.contains(symbol),
                "normal build lost symbol {symbol}: {symbols:?}"
            );
        }
        let core = lowering.modules.get("tiny").unwrap();
        assert_eq!(
            core.lowered.fns.len(),
            2,
            "normal build altered lowered fns"
        );
        let prepared = prepared_module_from_core(
            "tiny",
            lowered_core(core.lowered.fns.clone(), core.legacy.clone()),
            &lowering.prepared,
        );
        let wrapper_symbols: Vec<&str> =
            prepared.all_fns.iter().map(|f| f.symbol.as_str()).collect();
        assert!(
            wrapper_symbols.iter().any(|symbol| *symbol == "rnx_bad_fn"),
            "wrapper symbols: {wrapper_symbols:?}"
        );
        assert!(
            wrapper_symbols
                .iter()
                .any(|symbol| *symbol == "rnx_good_fn"),
            "wrapper symbols: {wrapper_symbols:?}"
        );
    }

    #[test]
    fn filter_lowering_exports_keeps_opaque_destroy_for_emitted_classes() {
        let (_, mut lowering, _, _) = full_surface_filter_fixture();
        let core = lowering.modules.get_mut("tiny").unwrap();
        core.lowered.opaques.insert(
            "Token".to_string(),
            abi::OpaqueInfo {
                rnx_name: "Token".to_string(),
                rust_path: "crate::tiny::Token".to_string(),
                module_path: vec!["tiny".to_string()],
                destroy_symbol: "rnx_tiny_token_destroy".to_string(),
                destroy_alias: "rustTokenDestroy".to_string(),
                doc: String::new(),
                has_default_ctor: false,
                facade_name: "Token".to_string(),
                facade_suffix_override: None,
                variant_index: 0,
                generic_types: Vec::new(),
                type_params: Vec::new(),
                from_config: false,
            },
        );
        core.lowered
            .fns
            .push(bridge_fn("rnx_tiny_token_destroy", "destroy"));
        let kept: BTreeSet<String> = BTreeSet::from(["rnx_good_fn".to_string()]);
        filter_lowering_exports(&mut lowering, &kept);
        let symbols: Vec<&str> = lowering
            .modules["tiny"]
            .lowered
            .fns
            .iter()
            .map(|function| function.symbol.as_str())
            .collect();
        assert!(symbols.contains(&"rnx_good_fn"), "{symbols:?}");
        assert!(
            symbols.contains(&"rnx_tiny_token_destroy"),
            "destroy import must survive filtering: {symbols:?}"
        );
        assert!(!symbols.contains(&"rnx_bad_fn"), "{symbols:?}");
    }
}
