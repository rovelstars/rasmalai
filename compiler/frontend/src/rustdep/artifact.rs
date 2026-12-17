use crate::checksum::{Sha256, hex_of};
use crate::rustdep::bridge::{self, BridgeFiles, BridgeInputs, BridgeProfile, LtoMode};
use crate::rustdep::toolchain::{ToolchainInfo, find_tool};
use diagnostics::{Code, Diagnostic};
use std::path::{Path, PathBuf};
use std::process::Command;

pub const NATIVE_LIB_NAME: &str = "rnx_rust_bridge";

fn timing_enabled() -> bool {
    std::sync::OnceLock::new().get_or_init(|| std::env::var_os("RNX_TIMING").is_some()).clone()
}

fn self_vm_hwm_mb() -> u64 {
    std::fs::read_to_string("/proc/self/status")
        .ok()
        .and_then(|text| text.lines().find_map(|line| line.strip_prefix("VmHWM:").and_then(|rest| rest.trim().strip_suffix(" kB")).and_then(|value| value.trim().parse::<u64>().ok())))
        .map(|kb| kb / 1024)
        .unwrap_or(0)
}

fn timing_point(label: &str, started: std::time::Instant) {
    if timing_enabled() {
        eprintln!("[rnx-timing] {label}: {:.3}s VmHWM_MB={}", started.elapsed().as_secs_f64(), self_vm_hwm_mb());
    }
}

// Cargo locks the shared target directory only while it builds. Another
// bridge build can replace librnx_rust_bridge.a before this process copies it
// into its own key directory, and cache eviction must not touch a tree in use,
// so hold a lock across rustdoc, pruning, build and staging.
#[cfg(unix)]
struct TargetLock {
    fd: i32,
}

#[cfg(unix)]
impl TargetLock {
    fn acquire(dir: &Path) -> Result<Self, Diagnostic> {
        let fd = open_lock_file(dir)?;
        if unsafe { libc::flock(fd, libc::LOCK_EX) } != 0 {
            unsafe { libc::close(fd) };
            return Err(Diagnostic::new(Code::E108, "cannot lock bridge build target".to_string()));
        }
        Ok(Self { fd })
    }

    fn try_acquire(dir: &Path) -> Option<Self> {
        let fd = open_lock_file(dir).ok()?;
        if unsafe { libc::flock(fd, libc::LOCK_EX | libc::LOCK_NB) } != 0 {
            unsafe { libc::close(fd) };
            return None;
        }
        Some(Self { fd })
    }
}

#[cfg(unix)]
fn open_lock_file(dir: &Path) -> Result<i32, Diagnostic> {
    use std::os::unix::ffi::OsStrExt;
    let path = dir.join(".bridge-build.lock");
    let path = std::ffi::CString::new(path.as_os_str().as_bytes())
        .map_err(|e| Diagnostic::new(Code::E108, format!("invalid bridge lock path: {e}")))?;
    let fd = unsafe { libc::open(path.as_ptr(), libc::O_CREAT | libc::O_RDWR, 0o600) };
    if fd < 0 {
        return Err(Diagnostic::new(Code::E108, "cannot open bridge build lock".to_string()));
    }
    Ok(fd)
}

#[cfg(not(unix))]
struct TargetLock;

#[cfg(not(unix))]
impl TargetLock {
    fn acquire(_dir: &Path) -> Result<Self, Diagnostic> {
        Ok(Self)
    }

    fn try_acquire(_dir: &Path) -> Option<Self> {
        None
    }
}

pub fn prune_bridge_cache(root: &Path, protected: Option<&str>, keep_bytes: Option<u64>) -> u64 {
    let target = bridge::bridge_target_root(root);
    let Some(_lock) = TargetLock::try_acquire(&target) else {
        return 0;
    };
    let cap = keep_bytes.unwrap_or_else(|| crate::cache::effective_cap(&target, None));
    let now = crate::cache::unix_now_secs();
    let mut protected_keys = crate::cache_gc::collect_lease_keys(
        &crate::cache_gc::lease_dir(&crate::cache::global_cache_dir()),
        now,
    );
    if let Some(key) = protected {
        protected_keys.insert(key.to_string());
    }
    prune_before_bridge_build(root, &target, &protected_keys, cap, now, true)
}

fn prune_before_bridge_build(
    root: &Path,
    target: &Path,
    protected_keys: &std::collections::BTreeSet<String>,
    cap_bytes: u64,
    now_secs: u64,
    force: bool,
) -> u64 {
    if !force
        && crate::cache_gc::bridge_prune_state_fresh(
            target,
            now_secs,
            crate::cache_gc::BRIDGE_PRUNE_STATE_TTL_SECS,
            cap_bytes,
        )
    {
        return 0;
    }
    let (freed, remaining) = prune_bridge_and_cargo(root, target, protected_keys, cap_bytes, now_secs);
    let _ = crate::cache_gc::write_bridge_prune_state(
        target,
        &crate::cache_gc::BridgePruneState {
            checked_secs: now_secs,
            total_bytes: remaining,
            cap_bytes,
        },
    );
    freed
}

struct PruneGroup {
    paths: Vec<(PathBuf, u64)>,
    last_used: std::time::SystemTime,
}

fn metadata_time(meta: &std::fs::Metadata) -> std::time::SystemTime {
    meta.accessed()
        .or_else(|_| meta.modified())
        .unwrap_or(std::time::SystemTime::UNIX_EPOCH)
}

fn walk_dir_stats(start: &Path, collect_time: bool) -> (u64, std::time::SystemTime) {
    let mut total = 0u64;
    let mut newest = std::time::SystemTime::UNIX_EPOCH;
    let mut seen: std::collections::BTreeSet<(u64, u64)> = std::collections::BTreeSet::new();
    let mut stack = vec![start.to_path_buf()];
    while let Some(cur) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&cur) else { continue };
        for entry in entries.flatten() {
            let Ok(ft) = entry.file_type() else { continue };
            if ft.is_symlink() {
                continue;
            }
            if ft.is_dir() {
                stack.push(entry.path());
            } else if ft.is_file() {
                if let Ok(meta) = entry.metadata() {
                    if collect_time {
                        let time = metadata_time(&meta);
                        if time > newest {
                            newest = time;
                        }
                    }
                    #[cfg(unix)]
                    {
                        use std::os::unix::fs::MetadataExt;
                        if meta.nlink() > 1 && !seen.insert((meta.dev(), meta.ino())) {
                            continue;
                        }
                    }
                    total += meta.len();
                }
            }
        }
    }
    (total, newest)
}

fn subtree_stats(path: &Path) -> (u64, std::time::SystemTime) {
    let Ok(root) = std::fs::symlink_metadata(path) else {
        return (0, std::time::SystemTime::UNIX_EPOCH);
    };
    if root.file_type().is_symlink() {
        if path.is_dir() {
            return (walk_dir_stats(path, false).0, std::time::SystemTime::UNIX_EPOCH);
        }
        return (
            std::fs::metadata(path).map(|m| m.len()).unwrap_or(0),
            std::time::SystemTime::UNIX_EPOCH,
        );
    }
    if root.is_file() {
        return (root.len(), metadata_time(&root));
    }
    if root.is_dir() {
        return walk_dir_stats(path, true);
    }
    (root.len(), std::time::SystemTime::UNIX_EPOCH)
}

fn add_prune_path(
    groups: &mut std::collections::BTreeMap<String, PruneGroup>,
    key: &str,
    path: PathBuf,
    stats: (u64, std::time::SystemTime),
) {
    let group = groups.entry(key.to_string()).or_insert(PruneGroup {
        paths: Vec::new(),
        last_used: std::time::SystemTime::UNIX_EPOCH,
    });
    group.paths.push((path, stats.0));
    if stats.1 > group.last_used {
        group.last_used = stats.1;
    }
}

fn collect_legacy_prune_dirs(target: &Path, groups: &mut std::collections::BTreeMap<String, PruneGroup>) {
    let Ok(entries) = std::fs::read_dir(target) else { return };
    for entry in entries.flatten() {
        let path = entry.path();
        let name = entry.file_name().to_string_lossy().into_owned();
        if bridge::is_bridge_key(&name) && path.is_dir() {
            let stats = subtree_stats(&path);
            add_prune_path(groups, &name, path, stats);
        }
    }
}

fn collect_generated_prune_dirs(root: &Path, groups: &mut std::collections::BTreeMap<String, PruneGroup>) {
    let Ok(entries) = std::fs::read_dir(root.join(crate::rustdep::bridge::CACHE_ROOT)) else { return };
    for entry in entries.flatten() {
        let path = entry.path();
        let name = entry.file_name().to_string_lossy().into_owned();
        if bridge::is_bridge_key(&name) && path.is_dir() {
            let stats = subtree_stats(&path);
            add_prune_path(groups, &name, path, stats);
        }
    }
}

fn prune_shared_output_key(name: &str) -> Option<&str> {
    let rest = name
        .strip_prefix("rnx_bridge_")
        .or_else(|| name.strip_prefix("librnx_bridge_"))?;
    if rest.len() < 20 || !rest.is_char_boundary(20) {
        return None;
    }
    let key = &rest[..20];
    let tail = &rest[20..];
    (bridge::is_bridge_key(key) && (tail.is_empty() || tail.starts_with('-') || tail.starts_with('.')))
        .then_some(key)
}

fn collect_shared_prune_outputs(dir: &Path, top: bool, groups: &mut std::collections::BTreeMap<String, PruneGroup>) {
    let Ok(entries) = std::fs::read_dir(dir) else { return };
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
        if let Some(key) = prune_shared_output_key(&name) {
            let key = key.to_string();
            let stats = if meta.is_dir() {
                subtree_stats(&path)
            } else if meta.is_file() {
                (meta.len(), metadata_time(&meta))
            } else {
                (meta.len(), std::time::SystemTime::UNIX_EPOCH)
            };
            add_prune_path(groups, &key, path, stats);
            continue;
        }
        if meta.is_dir() && !(top && bridge::is_bridge_key(&name)) {
            collect_shared_prune_outputs(&path, false, groups);
        }
    }
}

#[cfg(test)]
fn prune_cache_single_pass(root: &Path, target: &Path, protected: Option<&str>, keep_bytes: u64) -> u64 {
    let protected_keys: std::collections::BTreeSet<String> = protected
        .map(|key| std::collections::BTreeSet::from([key.to_string()]))
        .unwrap_or_default();
    prune_cache_counted(root, target, &protected_keys, keep_bytes, 0, 0).0
}

fn prune_cache_counted(
    root: &Path,
    target: &Path,
    protected_keys: &std::collections::BTreeSet<String>,
    keep_bytes: u64,
    grace_secs: u64,
    now_secs: u64,
) -> (u64, u64) {
    let mut groups: std::collections::BTreeMap<String, PruneGroup> = std::collections::BTreeMap::new();
    collect_legacy_prune_dirs(target, &mut groups);
    collect_generated_prune_dirs(root, &mut groups);
    collect_shared_prune_outputs(target, true, &mut groups);
    let mut entries = Vec::new();
    let mut total: u64 = 0;
    for (name, group) in groups {
        if protected_keys.contains(&name) {
            continue;
        }
        if grace_secs > 0 {
            let used_secs = group
                .last_used
                .duration_since(std::time::SystemTime::UNIX_EPOCH)
                .map(|d| d.as_secs())
                .unwrap_or(0);
            if now_secs.saturating_sub(used_secs) <= grace_secs {
                continue;
            }
        }
        total = total.saturating_add(group.paths.iter().map(|(_, bytes)| bytes).sum::<u64>());
        entries.push(crate::cache::LruGroup {
            name,
            paths: group.paths,
            last_used: group.last_used,
        });
    }
    let freed = crate::cache::prune_lru_groups(entries, total, keep_bytes);
    (freed, total.saturating_sub(freed))
}

fn bridge_profile_dirs(target: &Path) -> Vec<PathBuf> {
    crate::cache_gc::cargo_profile_dirs(target)
}

fn dead_bridge_package_names(
    profiles: &[PathBuf],
    protected_keys: &std::collections::BTreeSet<String>,
) -> std::collections::BTreeSet<String> {
    let mut out: std::collections::BTreeSet<String> = std::collections::BTreeSet::new();
    let consider = |name: &str, out: &mut std::collections::BTreeSet<String>| {
        if let Some(key) = prune_shared_output_key(name)
            && !protected_keys.contains(key)
        {
            out.insert(name.to_string());
        }
    };
    for profile in profiles {
        let Ok(entries) = std::fs::read_dir(profile.join("build")) else {
            continue;
        };
        for entry in entries.flatten() {
            consider(&entry.file_name().to_string_lossy(), &mut out);
        }
        let Ok(entries) = std::fs::read_dir(profile.join("incremental")) else {
            continue;
        };
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            if let Some((prefix, _suffix)) = name.rsplit_once('-') {
                consider(prefix, &mut out);
            }
        }
    }
    out
}

fn bridge_gc_options(
    root: &Path,
    target: &Path,
    profiles: &[PathBuf],
    protected_keys: &std::collections::BTreeSet<String>,
    now_secs: u64,
) -> crate::cache_gc::GcOptions {
    let mut opts = crate::cache_gc::GcOptions::new(now_secs);
    opts.expired_groups = dead_bridge_package_names(profiles, protected_keys);
    for key in protected_keys {
        opts.protected_names.insert(key.clone());
        opts.protected_names.insert(format!("rnx_bridge_{key}"));
        opts.protected_names.insert(format!("librnx_bridge_{key}"));
        opts.protected_paths.push(target.join(key));
        opts.protected_paths.push(root.join(bridge::CACHE_ROOT).join(key));
    }
    opts
}

fn gc_bridge_cargo_profiles(
    root: &Path,
    target: &Path,
    protected_keys: &std::collections::BTreeSet<String>,
    now_secs: u64,
) -> u64 {
    let profiles = bridge_profile_dirs(target);
    let opts = bridge_gc_options(root, target, &profiles, protected_keys, now_secs);
    let mut freed = 0u64;
    for profile in &profiles {
        let report = crate::cache_gc::gc_cargo_profile_under_lock(profile, &opts, false);
        freed = freed.saturating_add(report.freed_bytes);
    }
    freed
}

pub fn plan_bridge_cargo_gc(root: &Path, now_secs: u64) -> Option<crate::cache_gc::GcReport> {
    let target = bridge::bridge_target_root(root);
    if !target.is_dir() {
        return Some(crate::cache_gc::GcReport {
            dry_run: true,
            ..Default::default()
        });
    }
    let _lock = TargetLock::try_acquire(&target)?;
    let protected_keys = crate::cache_gc::collect_lease_keys(
        &crate::cache_gc::lease_dir(&crate::cache::global_cache_dir()),
        now_secs,
    );
    let profiles = bridge_profile_dirs(&target);
    let opts = bridge_gc_options(root, &target, &profiles, &protected_keys, now_secs);
    let mut report = crate::cache_gc::GcReport {
        dry_run: true,
        ..Default::default()
    };
    for profile in &profiles {
        let plan = crate::cache_gc::plan_cargo_gc(profile, &opts);
        report.scanned_bytes = report.scanned_bytes.saturating_add(plan.scanned_bytes);
        report.candidate_count = report.candidate_count.saturating_add(plan.candidates.len());
        report.candidate_bytes = report.candidate_bytes.saturating_add(plan.candidate_bytes);
    }
    Some(report)
}

const BRIDGE_FASTPATH_VERSION: u32 = 1;
const FASTPATH_STATIC_NAME: &str = "librnx_rust_bridge.a";
const FASTPATH_SHARED_NAME: &str = "librnx_rust_bridge.so";
const FASTPATH_INDEX_NAME: &str = "index.tsv";

/// Digest of everything a cached bridge artifact depends on that can be
/// known before rustdoc JSON is loaded: the bridge cache key (ABI, rnx
/// and rustc versions, host, profile, LTO, codegen units, used symbols,
/// native trace, and every request's crate/source/version/features),
/// plus the canonical generated `Cargo.lock` digest (resolved versions,
/// checksums, and the dependency graph, with the generated bridge root
/// package omitted by `canonical_lock_digest` so per-program inferred
/// direct dependencies do not change the digest). Path dependencies bypass
/// the fast path entirely: their source contents are invisible to both
/// inputs, so they always take the full pipeline.
fn bridge_fastpath_digest(
    key: &str,
    inputs: &BridgeInputs,
    files: &BridgeFiles,
) -> Option<String> {
    if inputs
        .requests
        .iter()
        .any(|request| matches!(request.source, crate::project::RustSource::Path { .. }))
    {
        return None;
    }
    let lock_bytes = std::fs::read(files.cargo_lock_path()).ok()?;
    let mut h = Sha256::new();
    h.update(format!("bridge-fastpath:{BRIDGE_FASTPATH_VERSION}\nkey:{key}\n").as_bytes());
    h.update(crate::rustdep::graph::canonical_lock_digest(key, &lock_bytes).as_bytes());
    Some(crate::checksum::hex_of(&h.finish()))
}

fn bridge_fastpath_dir(digest: &str) -> PathBuf {
    crate::rustdep::build_layout::builds_root().join(digest)
}

struct BridgeFastpathIndex {
    sha256: String,
    build_digest: String,
    wrapper_digest: String,
    native_libs: Vec<String>,
    native_lib_paths: Vec<PathBuf>,
}

fn read_bridge_fastpath_index(dir: &Path) -> Option<BridgeFastpathIndex> {
    let text = std::fs::read_to_string(dir.join(FASTPATH_INDEX_NAME)).ok()?;
    let mut index = BridgeFastpathIndex {
        sha256: String::new(),
        build_digest: String::new(),
        wrapper_digest: String::new(),
        native_libs: Vec::new(),
        native_lib_paths: Vec::new(),
    };
    for line in text.lines() {
        if let Some(value) = line.strip_prefix("sha256:") {
            index.sha256 = value.to_string();
        } else if let Some(value) = line.strip_prefix("build:") {
            index.build_digest = value.to_string();
        } else if let Some(value) = line.strip_prefix("wrapper:") {
            index.wrapper_digest = value.to_string();
        } else if let Some(value) = line.strip_prefix("native_lib:") {
            if !value.is_empty() {
                index.native_libs.push(value.to_string());
            }
        } else if let Some(value) = line.strip_prefix("native_lib_path:") {
            if !value.is_empty() {
                index.native_lib_paths.push(PathBuf::from(value));
            }
        }
    }
    if index.sha256.is_empty() || index.build_digest.is_empty() || index.wrapper_digest.is_empty() {
        return None;
    }
    Some(index)
}

fn store_bridge_fastpath(
    digest: &str,
    files: &BridgeFiles,
    artifact: &BridgeArtifact,
    build_digest: &str,
    wrapper_digest: &str,
    surface_digests: &std::collections::BTreeMap<String, String>,
) {
    let root = crate::rustdep::build_layout::builds_root();
    if std::fs::create_dir_all(&root).is_err() {
        return;
    }
    let staged = crate::rustdep::build_layout::staging_path(&root, &format!(".fastpath-{digest}"));
    let sha256 = artifact.sha256.strip_prefix("sha256:").unwrap_or(&artifact.sha256);
    let mut index = format!(
        "v{BRIDGE_FASTPATH_VERSION}\nsha256:{sha256}\nbuild:{build_digest}\nwrapper:{wrapper_digest}\n"
    );
    for (module, surface) in surface_digests {
        index.push_str(&format!("surface:{module}={surface}\n"));
    }
    for lib in &artifact.native_libs {
        index.push_str(&format!("native_lib:{lib}\n"));
    }
    for path in &artifact.native_lib_paths {
        index.push_str(&format!("native_lib_path:{}\n", path.display()));
    }
    let copies: [(PathBuf, &str); 4] = [
        (files.source_path.clone(), "lib.rs"),
        (files.manifest_path.clone(), "Cargo.toml"),
        (artifact.static_path.clone(), FASTPATH_STATIC_NAME),
        (artifact.shared_path.clone(), FASTPATH_SHARED_NAME),
    ];
    let staged_ok = std::fs::create_dir_all(&staged).is_ok()
        && copies
            .iter()
            .all(|(source, name)| std::fs::copy(source, staged.join(name)).is_ok())
        && std::fs::write(staged.join(FASTPATH_INDEX_NAME), index).is_ok();
    if staged_ok {
        let _ = crate::rustdep::build_layout::publish_dir(&staged, &bridge_fastpath_dir(digest));
    }
    let _ = std::fs::remove_dir_all(&staged);
    crate::cache_gc::lease_key(digest);
}

/// Restores a previously built bridge artifact from the fast-path index
/// without loading rustdoc JSON or re-lowering. Returns `None` on any
/// mismatch or missing piece so the caller falls through to the full
/// pipeline.
fn bridge_fastpath_restore(
    root: &Path,
    key: &str,
    files: &BridgeFiles,
    digest: &str,
) -> Option<BridgeArtifact> {
    let dir = bridge_fastpath_dir(digest);
    let index = read_bridge_fastpath_index(&dir)?;
    let staged_static = dir.join(FASTPATH_STATIC_NAME);
    let staged_shared = dir.join(FASTPATH_SHARED_NAME);
    if hash_file(&staged_static).ok()? != index.sha256 {
        return None;
    }
    if !staged_shared.is_file()
        || !crate::rustdep::build_layout::builds_root().join(&index.build_digest).is_dir()
        || !crate::rustdep::build_layout::restore_wrapper_links(root, key, &index.wrapper_digest)
    {
        return None;
    }
    let source = std::fs::read(dir.join("lib.rs")).ok()?;
    let manifest = std::fs::read(dir.join("Cargo.toml")).ok()?;
    bridge::write_if_changed(&files.source_path, &source).ok()?;
    bridge::write_if_changed(&files.manifest_path, &manifest).ok()?;
    let static_path = files.dir.join(FASTPATH_STATIC_NAME);
    let shared_path = files.dir.join(FASTPATH_SHARED_NAME);
    std::fs::copy(&staged_static, &static_path).ok()?;
    std::fs::copy(&staged_shared, &shared_path).ok()?;
    let marker = bridge::bridge_dir(root, key).join("wrapper-layout");
    if let Some(parent) = marker.parent() {
        std::fs::create_dir_all(parent).ok()?;
    }
    std::fs::write(&marker, &index.build_digest).ok()?;
    crate::cache_gc::lease_keys(&[digest.to_string(), index.build_digest.clone(), index.wrapper_digest.clone()]);
    Some(BridgeArtifact {
        static_path,
        shared_path,
        sha256: format!("sha256:{}", index.sha256),
        key: key.to_string(),
        native_libs: index.native_libs,
        native_lib_paths: index.native_lib_paths,
    })
}

/// Cargo only emits `build-script-executed` messages when a build script
/// actually reruns, so a bridge build that reuses cached dependency units
/// would lose their `rustc-link-lib` entries (for example fontconfig).
/// The script outputs persist under `<profile>/build/<pkg>/<hash>/`
/// (`output` on older cargo, `run/stdout` on current cargo); scan them so
/// `native_libs` is complete on every build, cached or not. The target
/// directory is shared between projects, so only build directories for
/// packages in this bridge's `Cargo.lock` contribute.
fn collect_build_script_link_libs(
    profile_target: &Path,
    lock_packages: &std::collections::BTreeSet<String>,
    native_libs: &mut Vec<String>,
    native_lib_paths: &mut Vec<PathBuf>,
) {
    fn build_dir_package(dir: &Path) -> Option<String> {
        let name = dir.file_name()?.to_string_lossy().into_owned();
        if let Some((pkg, hash)) = name.rsplit_once('-')
            && hash.len() >= 8
            && hash.bytes().all(|b| b.is_ascii_hexdigit())
        {
            return Some(pkg.to_string());
        }
        Some(name)
    }
    let build_root = profile_target.join("build");
    let Ok(entries) = std::fs::read_dir(&build_root) else {
        return;
    };
    let mut dirs: Vec<PathBuf> = entries
        .flatten()
        .map(|entry| entry.path())
        .filter(|dir| {
            build_dir_package(dir)
                .is_some_and(|pkg| lock_packages.contains(&pkg))
        })
        .collect();
    dirs.sort();
    let mut outputs: Vec<PathBuf> = Vec::new();
    for dir in &dirs {
        outputs.push(dir.join("output"));
        outputs.push(dir.join("run").join("stdout"));
        if let Ok(hashes) = std::fs::read_dir(dir) {
            for hash in hashes.flatten() {
                let hash_path = hash.path();
                outputs.push(hash_path.join("output"));
                outputs.push(hash_path.join("run").join("stdout"));
                outputs.push(hash_path.join("run").join("root-output"));
            }
        }
    }
    outputs.sort();
    outputs.dedup();
    for output in outputs {
        let Ok(text) = std::fs::read_to_string(&output) else {
            continue;
        };
        for line in text.lines() {
            let line = line.trim();
            if let Some(value) = line.strip_prefix("cargo:rustc-link-lib=") {
                let name = value
                    .strip_prefix("dylib=")
                    .or_else(|| value.strip_prefix("static="))
                    .unwrap_or(value);
                if !name.is_empty() {
                    native_libs.push(name.to_string());
                }
            } else if let Some(value) = line.strip_prefix("cargo:rustc-link-search=native=") {
                let dir = PathBuf::from(value);
                if dir.is_absolute() {
                    native_lib_paths.push(dir);
                }
            }
        }
    }
}

fn bridge_lease_keys(
    key: &str,
    package_key: &str,
    surface_digests: &std::collections::BTreeMap<String, String>,
    build_digest: Option<&str>,
) -> Vec<String> {
    let mut keys: std::collections::BTreeSet<String> =
        surface_digests.values().cloned().collect();
    keys.insert(key.to_string());
    keys.insert(package_key.to_string());
    if let Some(digest) = build_digest {
        keys.insert(digest.to_string());
    }
    keys.into_iter().collect()
}

fn prune_bridge_and_cargo(
    root: &Path,
    target: &Path,
    protected_keys: &std::collections::BTreeSet<String>,
    cap_bytes: u64,
    now_secs: u64,
) -> (u64, u64) {
    let (freed, remaining) = prune_cache_counted(
        root,
        target,
        protected_keys,
        cap_bytes,
        crate::cache_gc::BRIDGE_LEASE_GRACE_SECS,
        now_secs,
    );
    let cargo_freed = gc_bridge_cargo_profiles(root, target, protected_keys, now_secs);
    (
        freed.saturating_add(cargo_freed),
        remaining.saturating_sub(cargo_freed),
    )
}

fn bridge_cargo_envs(
    target_dir: &Path,
    profile: BridgeProfile,
) -> Vec<(&'static str, std::ffi::OsString)> {
    vec![
        ("CARGO_TARGET_DIR", target_dir.as_os_str().to_os_string()),
        (
            "CARGO_INCREMENTAL",
            // Incremental compilation only where outputs are throwaway dev
            // artifacts; release bridge archives stay deterministic.
            std::ffi::OsString::from(if profile == BridgeProfile::Dev {
                "1"
            } else {
                "0"
            }),
        ),
    ]
}

#[cfg(unix)]
impl Drop for TargetLock {
    fn drop(&mut self) {
        unsafe {
            libc::flock(self.fd, libc::LOCK_UN);
            libc::close(self.fd);
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BridgeArtifact {
    pub static_path: PathBuf,
    pub shared_path: PathBuf,
    pub sha256: String,
    pub key: String,
    pub native_libs: Vec<String>,
    pub native_lib_paths: Vec<PathBuf>,
}

fn windows_host_import(source: &Path, target_dir: &Path) -> Result<PathBuf, String> {
    let mut symbols: Vec<&str> = include_str!("../../../runtime/host_exports.txt")
        .lines()
        .map(str::trim)
        .filter(|name| !name.is_empty())
        .collect();
    symbols.sort();
    symbols.dedup();
    if symbols.is_empty() {
        return Err("empty host export list".to_string());
    }
    let def = source.join("rnx_host.def");
    let exports = symbols
        .iter()
        .map(|name| format!("    {name}"))
        .collect::<Vec<_>>()
        .join("\n");
    std::fs::write(&def, format!("LIBRARY rnx.exe\nEXPORTS\n{exports}\n"))
        .map_err(|e| format!("cannot write host import definition: {e}"))?;
    let lib = target_dir.join("rnx_host_import.lib");
    let mut last = String::new();
    for tool in ["dlltool", "x86_64-w64-mingw32-dlltool"] {
        match Command::new(tool)
            .args(["-d"])
            .arg(&def)
            .args(["-D", "rnx.exe", "-l"])
            .arg(&lib)
            .output()
        {
            Ok(out) if out.status.success() => return Ok(lib),
            Ok(out) => last = String::from_utf8_lossy(&out.stderr).trim().to_string(),
            Err(e) => last = e.to_string(),
        }
    }
    Err(format!("no usable dlltool: {last}"))
}

fn rustdoc_external_crates(target_dir: &Path, inputs: &BridgeInputs) -> std::collections::BTreeSet<String> {
    let _rustdoc_lock = crate::cache_gc::acquire_blocking_lock_file(&target_dir.join(".bridge-rustdoc.lock"));
    let mut names = std::collections::BTreeSet::new();
    let doc_dir = target_dir.join(&inputs.host).join("doc");
    for request in &inputs.requests {
        let candidates = [
            format!("{}.json", request.cargo_name),
            format!("{}.json", request.cargo_name.replace('-', "_")),
        ];
        let Some(text) = candidates
            .iter()
            .find_map(|name| std::fs::read_to_string(doc_dir.join(name)).ok())
        else {
            continue;
        };
        let Ok(value) = crate::rustdep::docs::rustdoc_value_cached(&text) else {
            continue;
        };
        let Some(external) = value.get("external_crates").and_then(serde_json::Value::as_object) else {
            continue;
        };
        for info in external.values() {
            if let Some(name) = info.get("name").and_then(serde_json::Value::as_str) {
                names.insert(name.replace('-', "_"));
            }
        }
    }
    names
}

fn target_crate_versions(
    cargo: &Path,
    manifest: &Path,
    host: &str,
    target_dir: &Path,
) -> Result<std::collections::BTreeMap<String, std::collections::BTreeSet<String>>, Diagnostic> {
    let output = Command::new(cargo)
        .arg("metadata")
        .arg("--format-version")
        .arg("1")
        .arg("--filter-platform")
        .arg(host)
        .arg("--manifest-path")
        .arg(manifest)
        .env("CARGO_TARGET_DIR", target_dir)
        .output()
        .map_err(|e| Diagnostic::new(Code::E108, format!("cannot run cargo metadata for the Rust bridge: {e}")))?;
    if !output.status.success() {
        return Err(Diagnostic::new(
            Code::E108,
            format!(
                "cargo metadata failed for the generated Rust bridge: {}",
                String::from_utf8_lossy(&output.stderr).trim()
            ),
        ));
    }
    let value: serde_json::Value = serde_json::from_slice(&output.stdout)
        .map_err(|e| Diagnostic::new(Code::E108, format!("cannot parse cargo metadata for the Rust bridge: {e}")))?;
    let mut versions: std::collections::BTreeMap<String, std::collections::BTreeSet<String>> =
        std::collections::BTreeMap::new();
    if let Some(packages) = value.get("packages").and_then(|value| value.as_array()) {
        for package in packages {
            let Some(name) = package.get("name").and_then(|value| value.as_str()) else { continue };
            let Some(version) = package.get("version").and_then(|value| value.as_str()) else { continue };
            versions
                .entry(name.replace('-', "_"))
                .or_insert_with(std::collections::BTreeSet::new)
                .insert(version.to_string());
        }
    }
    Ok(versions)
}

pub fn build_bridge(
    root: &Path,
    key: &str,
    inputs: &BridgeInputs,
    toolchain: &ToolchainInfo,
) -> Result<BridgeArtifact, Diagnostic> {
    let target_dir = bridge::bridge_target_dir(root, key);
    std::fs::create_dir_all(&target_dir).map_err(|e| {
        Diagnostic::new(Code::E108, format!("cannot create Rust bridge target directory: {e}"))
    })?;
    let package_key = bridge::bridge_package_key(inputs);
    crate::cache_gc::lease_keys(&[key.to_string(), package_key.clone()]);
    let mut lease = crate::cache_gc::LeaseGuard::acquire(
        &crate::cache_gc::lease_dir(&crate::cache::global_cache_dir()),
        &[key.to_string(), package_key.clone()],
        crate::cache::unix_now_secs().saturating_add(crate::cache_gc::LEASE_DEFAULT_TTL_SECS),
    );
    let bridge_started = std::time::Instant::now();
    let files = bridge::generate_bridge(root, key, inputs)
        .map_err(|e| Diagnostic::new(Code::E108, format!("cannot generate Rust bridge: {e}")))?;
    timing_point("rustdoc bridge-generate", bridge_started);
    if !files.cargo_lock_path().is_file() {
        // Resolve the bridge lockfile before cache lookups. Rustdoc cache
        // fingerprints and fast-path digests include the resolved lock, and
        // a fresh bridge directory has none until Cargo runs. Letting Cargo
        // rustdoc create it later turns every fresh app test into a cache
        // miss and re-runs rustdoc for the whole dependency graph.
        let lock_started = std::time::Instant::now();
        let output = Command::new(&toolchain.cargo_path)
            .arg("metadata")
            .arg("--format-version")
            .arg("1")
            .arg("--manifest-path")
            .arg(&files.manifest_path)
            .output()
            .map_err(|e| Diagnostic::new(Code::E108, format!("cannot run cargo metadata for the Rust bridge: {e}")))?;
        if !output.status.success() {
            let err = String::from_utf8_lossy(&output.stderr).trim().to_string();
            return Err(Diagnostic::new(
                Code::E108,
                format!("cargo could not resolve rust dependencies: {}", if err.is_empty() { "non-zero exit status" } else { &err }),
            ));
        }
        timing_point("build cargo-metadata", lock_started);
    }
    if let Some(digest) = bridge_fastpath_digest(key, inputs, &files)
        && let Some(artifact) = bridge_fastpath_restore(root, key, &files, &digest)
    {
        timing_point("build fastpath-hit", bridge_started);
        if let Some(guard) = lease.as_mut() {
            guard.update(
                &[key.to_string(), package_key.clone(), digest],
                crate::cache::unix_now_secs().saturating_add(crate::cache_gc::LEASE_DEFAULT_TTL_SECS),
            );
        }
        return Ok(artifact);
    }
    let (items, traits, defaults, dropped_by_module) = crate::rustdep::rustdoc::generate_rustdoc_json(root, key, inputs, &files, toolchain)?;
    timing_point("build rustdoc-json", bridge_started);
    let opaque_paths: std::collections::BTreeMap<String, String> = inputs
        .opaque_paths_by_module()
        .into_values()
        .flatten()
        .collect();
    let stage_started = std::time::Instant::now();
    let source_tree = crate::rustdep::infer::parse_rnx_source_tree(root);
    if let Some(diagnostic) = crate::rustdep::infer::check_call_site_bindings_with_opaques_tree(
        &source_tree,
        &items,
        &opaque_paths,
    )
    .into_iter()
    .next()
    {
        return Err(diagnostic);
    }
    timing_point("build check-call-site", stage_started);
    let stage_started = std::time::Instant::now();
    let monomorphs = crate::rustdep::infer::infer_monomorphs(&defaults, &items);
    timing_point("build infer-monomorphs", stage_started);
    let stage_started = std::time::Instant::now();
    let monomorphs = crate::rustdep::infer::infer_from_rnx_sources_with_opaques_tree(
        root,
        source_tree,
        &items,
        monomorphs,
        &opaque_paths,
    );
    timing_point("build infer-from-rnx", stage_started);
    let used: Option<std::collections::BTreeSet<String>> = if inputs.used_symbols.is_empty() {
        None
    } else {
        Some(inputs.used_symbols.iter().cloned().collect())
    };
    let externals = inputs.opaque_paths_by_module();
    let constructors = inputs.opaque_constructors_by_module();
    let methods = inputs.opaque_methods_by_module();
    let module_crates: std::collections::BTreeMap<String, String> = inputs
        .requests
        .iter()
        .map(|request| {
            (
                request.name.clone(),
                request.cargo_name.replace('-', "_"),
            )
        })
        .collect();
    let media_modules = crate::rustdep::rustdoc::declared_media_modules(&inputs.requests);
    let jobs = crate::config::resolve::current().jobs().unwrap_or_else(|| std::thread::available_parallelism().map(|n| n.get()).unwrap_or(4));
    let mut lowering = crate::rustdep::rustdoc::lower_bridge_workspace(
        &items,
        &traits,
        &monomorphs,
        inputs.async_promise(),
        inputs.native_trace_enabled(),
        inputs.main_class(),
        &externals,
        &constructors,
        &methods,
        &media_modules,
        &module_crates,
        jobs,
    );
    let stage_started = std::time::Instant::now();
    if let Some(diagnostic) = crate::rustdep::infer::rejected_async_from_lowering(&lowering, &items, used.as_ref(), inputs.async_promise()).into_iter().next() {
        return Err(diagnostic);
    }
    timing_point("build rejected-items", stage_started);
    let stage_started = std::time::Instant::now();
    let (exports, keep_symbols, unsupported) = crate::rustdep::rustdoc::c_exports_from_lowering(&lowering, &items, &traits, used.as_ref());
    let emitted_symbols: std::collections::BTreeSet<String> = keep_symbols.iter().cloned().collect();
    // The Rust archive is filtered to used_symbols, but the .rnx wrappers
    // become the module surface the next build compiles against. Filtering
    // wrappers to the current program's symbols makes that surface shrink
    // under later import changes, and can drop declarations (such as opaque
    // destroy imports) that emitted wrapper classes still reference. Keep
    // the wrapper surface at the full-surface survivors plus used symbols.
    let wrapper_symbols: std::collections::BTreeSet<String> = if used.is_some() {
        let (survivor_symbols, _) = crate::rustdep::rustdoc::c_export_symbols_from_lowering(&lowering, &items, &traits, None);
        let mut wrapper_symbols: std::collections::BTreeSet<String> = survivor_symbols.into_iter().collect();
        wrapper_symbols.extend(emitted_symbols);
        wrapper_symbols
    } else {
        emitted_symbols
    };
    crate::rustdep::rustdoc::filter_lowering_exports(&mut lowering, &wrapper_symbols);
    timing_point("build c-exports", stage_started);
    if !unsupported.is_empty() {
        let wrappers = files.dir.join("wrappers");
        let first = unsupported
            .first()
            .map(|item| format!("{}::{}", item.module_path.join("::"), item.name))
            .unwrap_or_default();
        let diagnostic = Diagnostic::new(
            Code::W110,
            format!(
                "rnx could not wrap {} exported Rust item(s), starting with `{}`; details are under {}",
                unsupported.len(),
                first,
                wrappers.display()
            ),
        )
        .with_file(wrappers.clone())
        .with_hint(format!(
            "open the `.unsupported.md` files under {} and adjust or remove the listed items",
            wrappers.display()
        ));
        let theme = diagnostics::theme::AuraTheme::active();
        let hook = diagnostics::tree_hook::TreeHook {
            title: format!("warning[{}]: {}", diagnostic.code, diagnostic.message),
            location: Some(wrappers.display().to_string()),
            context: Vec::new(),
            pointer_line: 0,
            pointer_col: 0,
            got: None,
            expected: None,
            footer: diagnostic.hint.as_deref().map(|hint| format!("hint: {hint}")),
            footer2: None,
            trace: Vec::new(),
            omitted_frames: 0,
        };
        eprint!("{}", diagnostics::tree_hook::render(&theme, &hook));
    }
    if inputs.used_symbols.is_empty() && !unsupported.is_empty() {
        let wrappers = files.dir.join("wrappers");
        let _ = std::fs::create_dir_all(&wrappers);
        let mut lines: Vec<String> = unsupported
            .iter()
            .map(|item| format!("- {}::{}: {}", item.module_path.join("::"), item.name, item.reason))
            .collect::<std::collections::BTreeSet<_>>()
            .into_iter()
            .collect();
        lines.sort();
        let mut text = String::from("Exported Rust items that rnx cannot wrap yet (full-surface):\n\n");
        text.push_str(&lines.join("\n"));
        text.push('\n');
        let _ = std::fs::write(wrappers.join("full-surface.unsupported.md"), text);
    }
    let source = std::fs::read_to_string(&files.source_path)
        .map_err(|e| Diagnostic::new(Code::E108, format!("cannot read bridge source: {e}")))?;
    let source = if exports.is_empty() { source } else { format!("{source}\n{exports}") };
    let roots = bridge::scan_path_roots(&source);
    let source = if roots.contains("alloc") { bridge::with_alloc_extern(&source) } else { source };
    bridge::write_if_changed(&files.source_path, source.as_bytes())
        .map_err(|e| Diagnostic::new(Code::E108, format!("cannot write bridge source: {e}")))?;
    let mut declared: std::collections::BTreeSet<String> = std::collections::BTreeSet::new();
    for request in &inputs.requests {
        declared.insert(request.name.clone());
        declared.insert(request.name.replace('-', "_"));
        declared.insert(request.cargo_name.clone());
        declared.insert(request.cargo_name.replace('-', "_"));
    }
    let rustdoc_crates = rustdoc_external_crates(&target_dir, inputs);
    let external: std::collections::BTreeSet<String> = roots
        .into_iter()
        .filter(|root| !bridge::is_builtin_crate_root(root))
        .filter(|root| {
            let normalized = root.replace('-', "_");
            rustdoc_crates.contains(&normalized)
        })
        .filter(|root| !declared.contains(&root.replace('-', "_")))
        .collect();
    if !external.is_empty() {
        let lock_text = std::fs::read_to_string(files.cargo_lock_path())
            .map_err(|e| Diagnostic::new(Code::E108, format!("cannot read generated Cargo.lock: {e}")))?;
        let packages = bridge::parse_cargo_lock(&lock_text);
        let target_versions = target_crate_versions(&toolchain.cargo_path, &files.manifest_path, &inputs.host, &target_dir)?;
        let mut extra: std::collections::BTreeMap<String, String> = std::collections::BTreeMap::new();
        for root in &external {
            match bridge::resolve_lock_version(&packages, root, &declared, &target_versions) {
                Ok((name, version)) => {
                    extra.insert(name, version);
                }
                Err(e) if inputs.used_symbols.is_empty() => {
                    eprintln!("[rnx] full-surface: skipping external crate `{root}`: {e}");
                }
                Err(e) => {
                    return Err(Diagnostic::new(Code::E108, e)
                        .with_hint("check the external crate paths emitted by the generated Rust bridge"));
                }
            }
        }
        let manifest = std::fs::read_to_string(&files.manifest_path)
            .map_err(|e| Diagnostic::new(Code::E108, format!("cannot read bridge manifest: {e}")))?;
        let merged = bridge::merge_dependencies(&manifest, &extra);
        bridge::write_if_changed(&files.manifest_path, merged.as_bytes())
            .map_err(|e| Diagnostic::new(Code::E108, format!("cannot write bridge manifest: {e}")))?;
    }
    let stage_started = std::time::Instant::now();
    let surface_digests = crate::rustdep::surface::generate_surfaces(key, &items, &traits, inputs)?;
    if let Some(guard) = lease.as_mut() {
        guard.update(
            &bridge_lease_keys(key, &package_key, &surface_digests, None),
            crate::cache::unix_now_secs().saturating_add(crate::cache_gc::LEASE_DEFAULT_TTL_SECS),
        );
    }
    timing_point("build surfaces", stage_started);
    let stage_started = std::time::Instant::now();
    let wrapper_salt = if used.is_none() {
        "filtered-full".to_string()
    } else {
        crate::rustdep::build_layout::wrapper_surface_salt(&wrapper_symbols)
    };
    let (build_digest, wrapper_digest) = crate::rustdep::build_layout::ensure_layout_with_lowering_full(root, key, &surface_digests, &monomorphs, inputs, &items, &traits, &dropped_by_module, &wrapper_salt, lowering)?;
    if let Some(guard) = lease.as_mut() {
        guard.update(
            &bridge_lease_keys(key, &package_key, &surface_digests, Some(&build_digest)),
            crate::cache::unix_now_secs().saturating_add(crate::cache_gc::LEASE_DEFAULT_TTL_SECS),
        );
    }
    timing_point("build layout-ensure", stage_started);
    // Only the prune, Cargo build and staging need the shared-target lock.
    // Holding it across rustdoc serializes independent bridge builds.
    let _target_lock = TargetLock::acquire(&target_dir)?;
    let cap = crate::cache::effective_cap(&target_dir, None);
    let now_secs = crate::cache::unix_now_secs();
    let mut protected_keys = crate::cache_gc::collect_lease_keys(
        &crate::cache_gc::lease_dir(&crate::cache::global_cache_dir()),
        now_secs,
    );
    protected_keys.insert(key.to_string());
    protected_keys.insert(package_key.clone());
    prune_before_bridge_build(root, &target_dir, &protected_keys, cap, now_secs, false);
    let release = inputs.profile == BridgeProfile::Release;
    let mut command = Command::new(&toolchain.cargo_path);
    command
        .arg("build")
        .arg("--manifest-path")
        .arg(&files.manifest_path)
        .arg("--target")
        .arg(&inputs.host)
        .arg("--message-format=json-render-diagnostics");
    for (env_name, env_value) in bridge_cargo_envs(&target_dir, inputs.profile) {
        command.env(env_name, env_value);
    }
    if release {
        command.arg("--release");
    }
    let mut rustflags = String::new();
    if inputs.lto != LtoMode::Off {
        rustflags.push_str("-Clinker-plugin-lto");
    }
    if inputs.host.contains("apple-darwin") {
        if !rustflags.is_empty() {
            rustflags.push(' ');
        }
        // The bridge defers host runtime symbols such as rnx_panic to the
        // loading executable. Mach-O ld requires that intent to be explicit.
        rustflags.push_str("-Clink-arg=-Wl,-undefined,dynamic_lookup");
    }
    if inputs.host.contains("windows") {
        let import = windows_host_import(&files.dir, &target_dir).map_err(|e| {
            Diagnostic::new(Code::E108, format!("cannot stage Windows host import: {e}"))
        })?;
        if !rustflags.is_empty() {
            rustflags.push(' ');
        }
        rustflags.push_str(&format!("-Clink-arg={}", import.display()));
    }
    if !rustflags.is_empty() {
        command.env("RUSTFLAGS", rustflags);
    }
    let output = command
        .output()
        .map_err(|e| Diagnostic::new(Code::E108, format!("cannot run cargo build: {e}")))?;
    if !output.status.success() {
        let err = String::from_utf8_lossy(&output.stderr).trim().to_string();
        return Err(Diagnostic::new(
            Code::E108,
            format!("cargo could not build the Rust bridge: {}", if err.is_empty() { "non-zero exit status" } else { &err }),
        ));
    }
    let mut native_libs: Vec<String> = Vec::new();
    let mut native_lib_paths: Vec<PathBuf> = Vec::new();
    for line in String::from_utf8_lossy(&output.stdout).lines() {
        let Ok(msg) = serde_json::from_str::<serde_json::Value>(line) else { continue };
        if msg.get("reason").and_then(|r| r.as_str()) != Some("build-script-executed") {
            continue;
        }
        let Some(libs) = msg.get("linked_libs").and_then(|v| v.as_array()) else { continue };
        for lib in libs.iter().filter_map(|v| v.as_str()) {
            if let Some(name) = lib.strip_prefix("dylib=").or_else(|| lib.strip_prefix("static=")) {
                if !name.is_empty() {
                    native_libs.push(name.to_string());
                }
            } else if !lib.is_empty() && !lib.contains('=') {
                native_libs.push(lib.to_string());
            }
        }
        if let Some(paths) = msg.get("linked_paths").and_then(|v| v.as_array()) {
            for path in paths.iter().filter_map(|v| v.as_str()) {
                if let Some(dir) = path.strip_prefix("native=") {
                    let dir = PathBuf::from(dir);
                    if dir.is_absolute() {
                        native_lib_paths.push(dir);
                    }
                }
            }
        }
    }
    let lock_packages: std::collections::BTreeSet<String> = std::fs::read_to_string(files.cargo_lock_path())
        .map(|text| {
            bridge::parse_cargo_lock(&text)
                .iter()
                .map(|pkg| pkg.name.clone())
                .collect()
        })
        .unwrap_or_default();
    collect_build_script_link_libs(
        &target_dir.join(&inputs.host).join(if release { "release" } else { "debug" }),
        &lock_packages,
        &mut native_libs,
        &mut native_lib_paths,
    );
    native_libs.sort();
    native_libs.dedup();
    native_lib_paths.sort();
    native_lib_paths.dedup();
    let profile_dir = if release { "release" } else { "debug" };
    let profile_target = target_dir.join(&inputs.host).join(profile_dir);
    let package = crate::rustdep::bridge::bridge_package_name(&package_key);
    let static_path = profile_target.join(format!("lib{package}.a"));
    let shared_name = if inputs.host.contains("windows") {
        format!("{package}.dll")
    } else if inputs.host.contains("darwin") || inputs.host.contains("macos") {
        format!("lib{package}.dylib")
    } else {
        format!("lib{package}.so")
    };
    let shared_path = profile_target.join(shared_name);
    for path in [&static_path, &shared_path] {
        if !path.is_file() {
            return Err(Diagnostic::new(
                Code::E108,
                format!("cargo built no bridge artifact at {}", path.display()),
            ));
        }
    }
    let staged_static = files.dir.join(format!("lib{NATIVE_LIB_NAME}.a"));
    let (static_path, sha256_hex) = if inputs.lto != LtoMode::Off {
        let digest = copy_and_hash(&static_path, &staged_static).map_err(|e| {
            Diagnostic::new(Code::E108, format!("cannot stage bridge archive: {e}"))
        })?;
        (staged_static, digest)
    } else {
        let filtered = internalize_rust_symbols(&static_path, &files.dir, &keep_symbols)?;
        let digest = hash_file(&filtered).map_err(|e| {
            Diagnostic::new(Code::E108, format!("cannot read bridge artifact: {e}"))
        })?;
        (filtered, digest)
    };
    let bridge_shared = files.dir.join(format!("lib{NATIVE_LIB_NAME}.so"));
    std::fs::copy(&shared_path, &bridge_shared).map_err(|e| {
        Diagnostic::new(Code::E108, format!("cannot stage bridge shared library: {e}"))
    })?;
    let artifact = BridgeArtifact {
        static_path,
        shared_path,
        sha256: format!("sha256:{sha256_hex}"),
        key: key.to_string(),
        native_libs,
        native_lib_paths,
    };
    if let Some(digest) = bridge_fastpath_digest(key, inputs, &files) {
        store_bridge_fastpath(&digest, &files, &artifact, &build_digest, &wrapper_digest, &surface_digests);
    }
    Ok(artifact)
}

const HASH_BUF_BYTES: usize = 64 * 1024;

fn hash_file(path: &Path) -> std::io::Result<String> {
    use std::io::Read;
    let mut input = std::fs::File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; HASH_BUF_BYTES];
    loop {
        let read = input.read(&mut buf)?;
        if read == 0 {
            break;
        }
        hasher.update(&buf[..read]);
    }
    Ok(hex_of(&hasher.finish()))
}

fn copy_and_hash(src: &Path, dst: &Path) -> std::io::Result<String> {
    use std::io::{Read, Write};
    let mut input = std::fs::File::open(src)?;
    let permissions = input.metadata()?.permissions();
    let mut output = std::fs::File::create(dst)?;
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; HASH_BUF_BYTES];
    loop {
        let read = input.read(&mut buf)?;
        if read == 0 {
            break;
        }
        hasher.update(&buf[..read]);
        output.write_all(&buf[..read])?;
    }
    output.set_permissions(permissions)?;
    Ok(hex_of(&hasher.finish()))
}

pub fn fingerprint(artifact: &BridgeArtifact, files: &BridgeFiles) -> String {
    format!("{}:{}:{}", files.manifest_path.display(), artifact.key, artifact.sha256)
}

fn keep_symbol(name: &str, keep_symbols: &[String], referenced: &std::collections::BTreeSet<String>) -> bool {
    if name.contains("__rustc")
        || name.contains("__rust_alloc")
        || name.contains("__rust_dealloc")
        || name.contains("__rust_realloc")
    {
        return false;
    }
    // COMDAT group signature for .data.DW.ref.rust_eh_personality. objcopy
    // localizing it leaves .eh_frame relocations pointing into a discarded
    // group, which lld rejects when the bridge archive is linked.
    if name.starts_with("DW.ref.") {
        return true;
    }
    name.starts_with("rnx_")
        || keep_symbols.iter().any(|symbol| name.ends_with(symbol))
        || referenced.contains(name)
}

fn collect_keep_symbols<'a>(
    listing_text: &'a str,
    keep_symbols: &[String],
    referenced: &std::collections::BTreeSet<String>,
) -> Vec<&'a str> {
    let mut keep: Vec<&'a str> = Vec::new();
    let mut seen: std::collections::BTreeSet<&'a str> = std::collections::BTreeSet::new();
    for line in listing_text.lines() {
        if line.trim_end().ends_with(':') {
            continue;
        }
        let mut fields = line.split_whitespace();
        let Some(name) = fields.next() else {
            continue;
        };
        if !keep_symbol(name, keep_symbols, referenced) {
            continue;
        }
        if fields.next().is_some_and(|kind| kind.len() == 1 && kind.chars().all(|c| c.is_ascii_uppercase()))
            && seen.insert(name)
        {
            keep.push(name);
        }
    }
    keep
}

fn internalize_rust_symbols(
    static_path: &Path,
    dir: &Path,
    keep_symbols: &[String],
) -> Result<PathBuf, Diagnostic> {
    let nm = find_tool("llvm-nm")
        .or_else(|_| find_tool("nm"))
        .map_err(|e| Diagnostic::new(Code::E108, format!("cannot internalize Rust bridge symbols: {e}")))?;
    let objcopy = find_tool("objcopy")
        .or_else(|_| find_tool("llvm-objcopy"))
        .map_err(|e| Diagnostic::new(Code::E108, format!("cannot internalize Rust bridge symbols: {e}")))?;
    let listing = Command::new(&nm)
        .arg("-g")
        .arg("--defined-only")
        .arg("--format=posix")
        .arg(static_path)
        .output()
        .map_err(|e| Diagnostic::new(Code::E108, format!("cannot list bridge symbols: {e}")))?;
    if !listing.status.success() {
        return Err(Diagnostic::new(
            Code::E108,
            format!("cannot list bridge symbols: {}", String::from_utf8_lossy(&listing.stderr).trim()),
        ));
    }
    let referenced_listing = Command::new(&nm)
        .arg("-u")
        .arg("--format=posix")
        .arg(static_path)
        .output()
        .map_err(|e| Diagnostic::new(Code::E108, format!("cannot list undefined bridge symbols: {e}")))?;
    if !referenced_listing.status.success() {
        return Err(Diagnostic::new(
            Code::E108,
            format!("cannot list undefined bridge symbols: {}", String::from_utf8_lossy(&referenced_listing.stderr).trim()),
        ));
    }
    let referenced: std::collections::BTreeSet<String> = String::from_utf8_lossy(&referenced_listing.stdout)
        .lines()
        .filter_map(|line| line.split_whitespace().next().map(str::to_string))
        .collect();
    let listing_text = String::from_utf8_lossy(&listing.stdout);
    let keep = collect_keep_symbols(&listing_text, keep_symbols, &referenced);
    let keep_path = dir.join("keep-symbols.txt");
    std::fs::write(&keep_path, keep.join("\n") + "\n")
        .map_err(|e| Diagnostic::new(Code::E108, format!("cannot write bridge symbol list: {e}")))?;
    let filtered = dir.join("librnx_rust_bridge_internal.a");
    let output = Command::new(&objcopy)
        .arg(format!("--keep-global-symbols={}", keep_path.display()))
        .arg(static_path)
        .arg(&filtered)
        .output()
        .map_err(|e| Diagnostic::new(Code::E108, format!("cannot internalize bridge symbols: {e}")))?;
    if !output.status.success() {
        return Err(Diagnostic::new(
            Code::E108,
            format!("cannot internalize bridge symbols: {}", String::from_utf8_lossy(&output.stderr).trim()),
        ));
    }
    Ok(filtered)
}

#[cfg(test)]
mod tests {
    use super::{
        TargetLock, bridge_cargo_envs, collect_keep_symbols, copy_and_hash, hash_file, keep_symbol,
        prune_before_bridge_build, prune_cache_counted, prune_cache_single_pass,
    };
    use crate::checksum::Sha256;
    use crate::rustdep::bridge::{BridgeFiles, BridgeInputs, BridgeProfile, LtoMode};
    use std::collections::BTreeSet;
    use std::path::{Path, PathBuf};

    #[test]
    fn internalization_keeps_symbols_referenced_by_other_objects() {
        let keep = vec!["rnx_probe_add_numbers".to_string()];
        let referenced: BTreeSet<String> = ["vello_common_helper".to_string()].into_iter().collect();
        assert!(keep_symbol("rnx_probe_add_numbers", &keep, &referenced));
        assert!(keep_symbol("vello_common_helper", &keep, &referenced));
        assert!(!keep_symbol("unused_rust_private", &keep, &referenced));
        assert!(!keep_symbol("__rust_alloc", &keep, &referenced));
        assert!(keep_symbol("DW.ref.rust_eh_personality", &keep, &referenced));
    }

    #[test]
    fn collect_keep_symbols_dedups_and_preserves_order() {
        let keep_symbols = vec!["add_numbers".to_string()];
        let referenced: BTreeSet<String> = ["vello_common_helper".to_string()].into_iter().collect();
        let listing = "archive.o:\n\
            rnx_probe T 0\n\
            unused_rust_private T 0\n\
            rnx_probe T 0\n\
            vello_common_helper T 0\n\
            __rust_alloc T 0\n\
            rnx_lower t 0\n\
            probe_add_numbers T 0\n\
            \n";
        assert_eq!(
            collect_keep_symbols(listing, &keep_symbols, &referenced),
            vec!["rnx_probe", "vello_common_helper", "probe_add_numbers"]
        );
        assert!(collect_keep_symbols("", &keep_symbols, &referenced).is_empty());
        assert!(collect_keep_symbols("archive.o:\n\n", &keep_symbols, &referenced).is_empty());
    }

    #[test]
    fn streaming_hash_matches_one_shot() {
        let dir = crate::scratch::dir("bridge-hash-stream");
        for size in [0usize, 1, 65_535, 65_536, 65_537, 200_001] {
            let bytes: Vec<u8> = (0..size).map(|i| (i % 251) as u8).collect();
            let path = dir.join(format!("blob-{size}"));
            std::fs::write(&path, &bytes).unwrap();
            assert_eq!(hash_file(&path).unwrap(), Sha256::hexdigest(&bytes), "size {size}");
            let staged = dir.join(format!("staged-{size}"));
            assert_eq!(copy_and_hash(&path, &staged).unwrap(), Sha256::hexdigest(&bytes), "size {size}");
            assert_eq!(std::fs::read(&staged).unwrap(), bytes, "size {size}");
        }
    }

    #[cfg(unix)]
    #[test]
    fn copy_and_hash_preserves_permissions() {
        use std::os::unix::fs::PermissionsExt;
        let dir = crate::scratch::dir("bridge-copy-perms");
        let src = dir.join("src.a");
        std::fs::write(&src, b"archive").unwrap();
        std::fs::set_permissions(&src, std::fs::Permissions::from_mode(0o640)).unwrap();
        let dst = dir.join("dst.a");
        copy_and_hash(&src, &dst).unwrap();
        assert_eq!(std::fs::metadata(&dst).unwrap().permissions().mode() & 0o777, 0o640);
    }

    fn timed_file(path: &Path, bytes: &[u8], secs: u64) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, bytes).unwrap();
        let file = std::fs::File::options().write(true).open(path).unwrap();
        let time = std::time::UNIX_EPOCH + std::time::Duration::from_secs(secs);
        file.set_times(std::fs::FileTimes::new().set_accessed(time).set_modified(time)).unwrap();
    }

    fn prune_fixture(base: &Path) -> (std::path::PathBuf, std::path::PathBuf, String, String, String) {
        let root = base.join("root");
        let target = root.join("target-root");
        let old = "aaaaaaaaaaaaaaaaaaaa";
        let current = "bbbbbbbbbbbbbbbbbbbb";
        let shared_key = "cccccccccccccccccccc";
        timed_file(&target.join(old).join("debug").join("deps").join("libserde.rlib"), b"stale", 10);
        timed_file(&target.join(current).join("debug").join("deps").join("librnx.rlib"), b"current", 90);
        let shared = target.join("x86_64-unknown-linux-gnu").join("debug");
        let package = crate::rustdep::bridge::bridge_package_name(shared_key);
        timed_file(&shared.join(format!("lib{package}.a")), b"shared", 20);
        timed_file(&shared.join("deps").join(format!("lib{package}-abc123.rlib")), b"dep", 20);
        timed_file(&target.join("x86_64-unknown-linux-gnu").join("doc").join("serde.json"), b"keep", 1);
        timed_file(&root.join(crate::rustdep::bridge::CACHE_ROOT).join(old).join("Cargo.toml"), b"old manifest", 30);
        timed_file(&root.join(crate::rustdep::bridge::CACHE_ROOT).join(current).join("Cargo.toml"), b"new manifest", 80);
        (root, target, old.to_string(), current.to_string(), shared_key.to_string())
    }

    fn prune_remaining(base: &Path, old: &str, current: &str, shared_key: &str) -> Vec<String> {
        let target = base.join("root").join("target-root");
        let shared = target.join("x86_64-unknown-linux-gnu").join("debug");
        let package = crate::rustdep::bridge::bridge_package_name(shared_key);
        let mut remaining = Vec::new();
        if target.join(old).join("debug").join("deps").join("libserde.rlib").is_file() {
            remaining.push("legacy-old".to_string());
        }
        if target.join(current).join("debug").join("deps").join("librnx.rlib").is_file() {
            remaining.push("legacy-current".to_string());
        }
        if shared.join(format!("lib{package}.a")).is_file() {
            remaining.push("shared-out".to_string());
        }
        if shared.join("deps").join(format!("lib{package}-abc123.rlib")).is_file() {
            remaining.push("shared-dep".to_string());
        }
        if target.join("x86_64-unknown-linux-gnu").join("doc").join("serde.json").is_file() {
            remaining.push("doc".to_string());
        }
        if base.join("root").join(crate::rustdep::bridge::CACHE_ROOT).join(old).join("Cargo.toml").is_file() {
            remaining.push("generated-old".to_string());
        }
        if base.join("root").join(crate::rustdep::bridge::CACHE_ROOT).join(current).join("Cargo.toml").is_file() {
            remaining.push("generated-current".to_string());
        }
        remaining
    }

    #[test]
    fn prune_cache_single_pass_matches_bridge_oracle() {
        let dir_a = crate::scratch::dir("bridge-prune-oracle");
        let (root_a, target_a, old_a, current_a, shared_a) = prune_fixture(dir_a.path());
        let oracle_freed = crate::rustdep::bridge::prune_cache_at(&root_a, &target_a, Some(&current_a), 0);
        let remaining_a = prune_remaining(dir_a.path(), &old_a, &current_a, &shared_a);

        let dir_b = crate::scratch::dir("bridge-prune-single");
        let (root_b, target_b, old_b, current_b, shared_b) = prune_fixture(dir_b.path());
        let single_freed = prune_cache_single_pass(&root_b, &target_b, Some(&current_b), 0);
        let remaining_b = prune_remaining(dir_b.path(), &old_b, &current_b, &shared_b);

        assert_eq!(single_freed, oracle_freed);
        assert_eq!(remaining_b, remaining_a);
        assert_eq!(remaining_b, ["legacy-current", "doc", "generated-current"]);
    }

    #[test]
    fn prune_cache_single_pass_stops_at_cap() {
        let dir = crate::scratch::dir("bridge-prune-single-cap");
        let root = dir.join("root");
        let target = root.join("target-root");
        let older = "aaaaaaaaaaaaaaaaaaaa";
        let newer = "bbbbbbbbbbbbbbbbbbbb";
        timed_file(&target.join(older).join("payload"), b"12345", 10);
        timed_file(&target.join(newer).join("payload"), b"1234567", 20);
        prune_cache_single_pass(&root, &target, None, 7);
        assert!(!target.join(older).exists());
        assert!(target.join(newer).join("payload").is_file());
    }

    fn fastpath_inputs(path_request: bool) -> BridgeInputs {
        BridgeInputs {
            requests: vec![crate::rustdep::graph::RustGraphRequest {
                name: "probe".to_string(),
                cargo_name: "probe".to_string(),
                root: Path::new("/tmp/pkg").to_path_buf(),
                source: if path_request {
                    crate::project::RustSource::Path { path: PathBuf::from("vendor/probe") }
                } else {
                    crate::project::RustSource::CratesIo
                },
                version: Some("1.0".to_string()),
                features: Vec::new(),
                default_features: true,
                async_promise: false,
                main_class: None,
                opaque_paths: std::collections::BTreeMap::new(),
            }],
            rustc_version: "1.100.1".to_string(),
            llvm_version: "23.1".to_string(),
            host: "x86_64-unknown-linux-gnu".to_string(),
            profile: BridgeProfile::Release,
            lto: LtoMode::Off,
            used_symbols: Vec::new(),
            native_trace: false,
            jobs: 0,
        }
    }

    #[test]
    fn bridge_fastpath_digest_bypasses_path_requests_and_tracks_lock() {
        let dir = crate::scratch::dir("bridge-fastpath-digest");
        let files = BridgeFiles {
            dir: dir.path().to_path_buf(),
            manifest_path: dir.path().join("Cargo.toml"),
            source_path: dir.path().join("src/lib.rs"),
        };
        let lock_a = b"[[package]]\nname = \"rnx_bridge_aaaaaaaaaaaaaaaaaaaa\"\nversion = \"0.0.0-aaaaaaaaaaaaaaaaaaaa\"\n";
        std::fs::write(files.cargo_lock_path(), lock_a).unwrap();
        let inputs = fastpath_inputs(false);
        let digest = super::bridge_fastpath_digest("bbbbbbbbbbbbbbbbbbbb", &inputs, &files).unwrap();
        let lock_b = b"[[package]]\nname = \"rnx_bridge_cccccccccccccccccccc\"\nversion = \"0.0.0-cccccccccccccccccccc\"\n";
        std::fs::write(files.cargo_lock_path(), lock_b).unwrap();
        assert_eq!(
            digest,
            super::bridge_fastpath_digest("bbbbbbbbbbbbbbbbbbbb", &inputs, &files).unwrap()
        );
        std::fs::write(files.cargo_lock_path(), b"[[package]]\nname = \"probe\"\nversion = \"2.0\"\n").unwrap();
        assert_ne!(
            digest,
            super::bridge_fastpath_digest("bbbbbbbbbbbbbbbbbbbb", &inputs, &files).unwrap()
        );
        assert!(super::bridge_fastpath_digest("bbbbbbbbbbbbbbbbbbbb", &fastpath_inputs(true), &files).is_none());
    }

    #[test]
    fn collect_build_script_link_libs_reads_persisted_outputs() {
        let dir = crate::scratch::dir("bridge-link-libs");
        let build = dir.path().join("release").join("build").join("yeslogic-fontconfig-sys-0123456789abcdef");
        std::fs::create_dir_all(build.join("run")).unwrap();
        std::fs::write(
            build.join("run").join("stdout"),
            "cargo:rustc-link-lib=dylib=fontconfig\ncargo:rustc-link-search=native=/usr/lib\n",
        )
        .unwrap();
        let other = dir.path().join("release").join("build").join("mozjpeg-sys-0123456789abcdef");
        std::fs::create_dir_all(&other).unwrap();
        std::fs::write(other.join("output"), "cargo:rustc-link-lib=mozjpeg62\n").unwrap();
        let lock_packages: BTreeSet<String> = BTreeSet::from(["yeslogic-fontconfig-sys".to_string()]);
        let mut libs = Vec::new();
        let mut paths = Vec::new();
        super::collect_build_script_link_libs(
            dir.path().join("release").as_path(),
            &lock_packages,
            &mut libs,
            &mut paths,
        );
        assert_eq!(libs, vec!["fontconfig".to_string()]);
        assert_eq!(paths, vec![PathBuf::from("/usr/lib")]);
    }

    #[test]
    fn bridge_cargo_envs_disable_incremental_for_one_shot_builds() {
        let envs = bridge_cargo_envs(Path::new("/tmp/bridge-target"), BridgeProfile::Release);
        assert!(envs.iter().any(|(name, value)| *name == "CARGO_TARGET_DIR" && value == "/tmp/bridge-target"));
        assert!(envs.iter().any(|(name, value)| *name == "CARGO_INCREMENTAL" && value == "0"));
        let dev_envs = bridge_cargo_envs(Path::new("/tmp/bridge-target"), BridgeProfile::Dev);
        assert!(dev_envs.iter().any(|(name, value)| *name == "CARGO_INCREMENTAL" && value == "1"));
    }

    #[test]
    fn prune_before_bridge_build_skips_scan_when_state_fresh_and_force_recounts() {
        let (_guard, _cache_dir) = crate::fetch::testkit::isolate_cache("bridge-prune-state-skip");
        let dir = crate::scratch::dir("bridge-prune-state-skip");
        let root = dir.path().join("root");
        let target = root.join("target-root");
        let old = "aaaaaaaaaaaaaaaaaaaa";
        timed_file(&target.join(old).join("payload"), b"stale", 10);
        assert!(crate::cache_gc::write_bridge_prune_state(
            &target,
            &crate::cache_gc::BridgePruneState {
                checked_secs: 999_000,
                total_bytes: 0,
                cap_bytes: 0,
            },
        ));
        let protected = std::collections::BTreeSet::new();
        let freed = prune_before_bridge_build(&root, &target, &protected, 0, 1_000_000, false);
        assert_eq!(freed, 0);
        assert!(target.join(old).join("payload").is_file());
        let freed_forced = prune_before_bridge_build(&root, &target, &protected, 0, 1_000_000, true);
        assert!(freed_forced > 0);
        assert!(!target.join(old).join("payload").exists());
    }

    #[test]
    fn prune_cache_counted_respects_grace_and_protected_set() {
        let (_guard, _cache_dir) = crate::fetch::testkit::isolate_cache("bridge-prune-counted-grace");
        let dir = crate::scratch::dir("bridge-prune-counted-grace");
        let root = dir.path().join("root");
        let target = root.join("target-root");
        let recent = "aaaaaaaaaaaaaaaaaaaa";
        timed_file(&target.join(recent).join("payload"), b"recent", 999_000);
        let protected = std::collections::BTreeSet::new();
        let (freed, _remaining) = prune_cache_counted(&root, &target, &protected, 0, 3600, 1_000_000);
        assert_eq!(freed, 0);
        assert!(target.join(recent).join("payload").is_file());

        let held = std::collections::BTreeSet::from([recent.to_string()]);
        let (freed, _remaining) = prune_cache_counted(&root, &target, &held, 0, 0, 1_000_000);
        assert_eq!(freed, 0);
        assert!(target.join(recent).join("payload").is_file());

        let (freed, _remaining) = prune_cache_counted(&root, &target, &protected, 0, 0, 1_000_000);
        assert!(freed > 0);
        assert!(!target.join(recent).join("payload").exists());
    }

    #[test]
    fn prune_before_bridge_build_gcs_old_cargo_hash_dirs() {
        let (_guard, _cache_dir) = crate::fetch::testkit::isolate_cache("bridge-prune-cargo-gc");
        let dir = crate::scratch::dir("bridge-prune-cargo-gc");
        let root = dir.path().join("root");
        let target = root.join("target-root");
        let profile = target.join("x86_64-unknown-linux-gnu").join("debug");
        for (hash, secs) in [("hash-oldest", 10), ("hash-old", 20), ("hash-mid", 30), ("hash-newest", 999_000)] {
            timed_file(&profile.join("build").join("serde").join(hash).join("out").join("lib.rlib"), b"payload", secs);
        }
        let dead_key = "aaaaaaaaaaaaaaaaaaaa";
        let current_key = "bbbbbbbbbbbbbbbbbbbb";
        timed_file(
            &profile
                .join("build")
                .join(format!("rnx_bridge_{dead_key}"))
                .join("hash-dead")
                .join("out")
                .join("lib.rlib"),
            b"payload",
            10,
        );
        timed_file(
            &profile
                .join("build")
                .join(format!("rnx_bridge_{current_key}"))
                .join("hash-current")
                .join("out")
                .join("lib.rlib"),
            b"payload",
            10,
        );
        let protected = std::collections::BTreeSet::from([current_key.to_string()]);
        let freed = prune_before_bridge_build(&root, &target, &protected, u64::MAX, 1_000_000, true);
        assert!(freed > 0);
        assert!(!profile.join("build").join("serde").join("hash-oldest").exists());
        assert!(!profile.join("build").join("serde").join("hash-old").exists());
        assert!(profile.join("build").join("serde").join("hash-mid").join("out").join("lib.rlib").is_file());
        assert!(profile.join("build").join("serde").join("hash-newest").join("out").join("lib.rlib").is_file());
        assert!(!profile.join("build").join(format!("rnx_bridge_{dead_key}")).join("hash-dead").exists());
        assert!(profile
            .join("build")
            .join(format!("rnx_bridge_{current_key}"))
            .join("hash-current")
            .join("out")
            .join("lib.rlib")
            .is_file());
    }

    #[test]
    fn bridge_lease_keys_cover_key_surfaces_and_build_digest() {
        let surfaces = std::collections::BTreeMap::from([
            ("serde".to_string(), "surface-b".to_string()),
            ("wgpu".to_string(), "surface-a".to_string()),
            ("taffy".to_string(), "surface-a".to_string()),
        ]);
        assert_eq!(
            super::bridge_lease_keys("bridgekey", "packagekey", &surfaces, Some("builddigest")),
            vec![
                "bridgekey".to_string(),
                "builddigest".to_string(),
                "packagekey".to_string(),
                "surface-a".to_string(),
                "surface-b".to_string()
            ]
        );
        assert_eq!(
            super::bridge_lease_keys("bridgekey", "packagekey", &surfaces, None),
            vec![
                "bridgekey".to_string(),
                "packagekey".to_string(),
                "surface-a".to_string(),
                "surface-b".to_string()
            ]
        );
    }

    #[test]
    fn dead_bridge_package_names_covers_build_and_incremental_dirs() {
        let dir = crate::scratch::dir("dead-bridge-packages");
        let profile = dir.path().join("debug");
        let dead_a = "a".repeat(20);
        let live_b = "b".repeat(20);
        let dead_c = "c".repeat(20);
        std::fs::create_dir_all(profile.join("build").join(format!("rnx_bridge_{dead_a}")).join("hash1")).unwrap();
        std::fs::create_dir_all(profile.join("build").join(format!("rnx_bridge_{live_b}")).join("hash1")).unwrap();
        std::fs::create_dir_all(profile.join("build").join("serde")).unwrap();
        std::fs::create_dir_all(profile.join("incremental").join(format!("rnx_bridge_{dead_c}-0abc1234"))).unwrap();
        std::fs::create_dir_all(profile.join("incremental").join(format!("rnx_bridge_{live_b}-0def5678"))).unwrap();
        let protected = std::collections::BTreeSet::from([live_b.clone()]);
        let dead = super::dead_bridge_package_names(std::slice::from_ref(&profile), &protected);
        assert_eq!(
            dead,
            std::collections::BTreeSet::from([
                format!("rnx_bridge_{dead_a}"),
                format!("rnx_bridge_{dead_c}"),
            ])
        );
    }

    #[test]
    fn plan_bridge_cargo_gc_is_dry_and_skips_when_target_lock_held() {
        let (_guard, _cache_dir) = crate::fetch::testkit::isolate_cache("bridge-plan-cargo-gc");
        let dir = crate::scratch::dir("bridge-plan-cargo-gc");
        let root = dir.path().join("root");
        let target = crate::rustdep::bridge::bridge_target_root(&root);
        let profile = target.join("x86_64-unknown-linux-gnu").join("debug");
        for (hash, secs) in [("hash-oldest", 10), ("hash-old", 20), ("hash-mid", 30), ("hash-newest", 999_000)] {
            timed_file(&profile.join("build").join("serde").join(hash).join("out").join("lib.rlib"), b"payload", secs);
        }
        let report = super::plan_bridge_cargo_gc(&root, 1_000_000).unwrap();
        assert!(report.dry_run);
        assert_eq!(report.candidate_count, 2);
        assert!(report.candidate_bytes > 0 && report.scanned_bytes >= report.candidate_bytes);
        assert!(profile.join("build").join("serde").join("hash-oldest").is_dir());

        let held = TargetLock::acquire(&target).unwrap();
        assert!(super::plan_bridge_cargo_gc(&root, 1_000_000).is_none());
        assert!(profile.join("build").join("serde").join("hash-oldest").is_dir());
        drop(held);
        assert!(super::plan_bridge_cargo_gc(&root, 1_000_000).is_some());
    }

    #[test]
    fn target_lock_excludes_nonblocking_holders() {
        let dir = crate::scratch::dir("bridge-lock");
        let held = TargetLock::acquire(&dir).unwrap();
        assert!(TargetLock::try_acquire(&dir).is_none());
        drop(held);
        assert!(TargetLock::try_acquire(&dir).is_some());
    }
}
