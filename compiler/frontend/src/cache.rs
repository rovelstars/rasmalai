use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};

pub const PROJECT_CACHE_DIR: &str = ".rnx-cache";
pub const DEFAULT_RETENTION_BYTES: u64 = 2 * 1024 * 1024 * 1024;
pub const DEFAULT_GLOBAL_BUDGET_BYTES: u64 = 16 * 1024 * 1024 * 1024;
pub const DEFAULT_STORE_BUDGET_BYTES: u64 = 8 * 1024 * 1024 * 1024;
pub const DEFAULT_PROJECT_BUDGET_BYTES: u64 = 1024 * 1024 * 1024;
pub const DEFAULT_FREE_FLOOR_BYTES: u64 = 10 * 1024 * 1024 * 1024;
pub const DEFAULT_PROJECT_GRACE_SECS: u64 = 30 * 24 * 60 * 60;
pub const ACTIVITY_THROTTLE_SECS: u64 = 15 * 60;
pub const SNAPSHOT_TTL_SECS: u64 = 60 * 60;
const MIN_POOL_CAP_BYTES: u64 = 64 * 1024 * 1024;

#[cfg(unix)]
fn statvfs_pair(dir: &Path) -> Option<(u64, u64)> {
    let mut anchor = if dir.is_file() {
        dir.parent().unwrap_or_else(|| Path::new("."))
    } else {
        dir
    };
    loop {
        if anchor.exists() {
            break;
        }
        match anchor.parent() {
            Some(parent) if parent != anchor => anchor = parent,
            _ => break,
        }
    }
    let cstr = std::ffi::CString::new(anchor.as_os_str().as_encoded_bytes()).ok()?;
    let mut stat: libc::statvfs = unsafe { std::mem::zeroed() };
    if unsafe { libc::statvfs(cstr.as_ptr(), &mut stat) } != 0 {
        return None;
    }
    let free = (stat.f_bavail as u64).checked_mul(stat.f_frsize as u64)?;
    let total = (stat.f_blocks as u64).checked_mul(stat.f_frsize as u64)?;
    Some((free, total))
}

pub fn filesystem_free_bytes(dir: &Path) -> Option<u64> {
    #[cfg(unix)]
    {
        statvfs_pair(dir).map(|(free, _)| free)
    }
    #[cfg(not(unix))]
    {
        let _ = dir;
        None
    }
}

pub fn filesystem_total_bytes(dir: &Path) -> Option<u64> {
    #[cfg(unix)]
    {
        statvfs_pair(dir).map(|(_, total)| total)
    }
    #[cfg(not(unix))]
    {
        let _ = dir;
        None
    }
}

pub fn parse_cache_bytes(text: &str) -> Option<u64> {
    let text = text.trim();
    if text.is_empty() {
        return None;
    }
    let (digits, mult) = [
        ("KiB", 1024u64),
        ("MiB", 1024 * 1024),
        ("GiB", 1024 * 1024 * 1024),
        ("KB", 1024),
        ("MB", 1024 * 1024),
        ("GB", 1024 * 1024 * 1024),
    ]
    .iter()
    .find_map(|(suffix, mult)| {
        text.strip_suffix(suffix)
            .map(|head| (head.trim(), *mult))
    })
    .unwrap_or((text, 1));
    if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    digits.parse::<u64>().ok()?.checked_mul(mult)
}

fn env_cache_bytes(name: &str) -> Option<u64> {
    std::env::var(name).ok().and_then(|v| parse_cache_bytes(&v))
}

fn pool_share_percent(pool: &str) -> u64 {
    match pool {
        "rust-bridge-target" => 30,
        "bridge-wrappers" => 20,
        "bridge-surfaces" => 10,
        "bridge-builds" => 8,
        "products" => 8,
        "objects" => 8,
        "registry" => 8,
        "artifacts" => 4,
        "store" | "sysroots" => 0,
        _ => 4,
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CachePolicy {
    pub global_budget_bytes: u64,
    pub low_watermark_bytes: u64,
    pub high_watermark_bytes: u64,
    pub free_floor_bytes: u64,
    pub free_bytes: Option<u64>,
    pub total_bytes: Option<u64>,
    pub store_budget_bytes: u64,
    pub project_budget_bytes: u64,
    pub project_grace_secs: u64,
    pub auto_gc_enabled: bool,
    pub snapshot_ttl_secs: u64,
}

impl CachePolicy {
    pub fn resolve(
        global_budget_bytes: u64,
        store_budget_bytes: u64,
        project_budget_bytes: u64,
        free_floor_override: Option<u64>,
        free_bytes: Option<u64>,
        total_bytes: Option<u64>,
    ) -> Self {
        let free_floor_bytes = free_floor_override.unwrap_or_else(|| match total_bytes {
            Some(total) if total > 0 => {
                DEFAULT_FREE_FLOOR_BYTES
                    .max(total / 10)
                    .min(total / 2)
            }
            _ => DEFAULT_FREE_FLOOR_BYTES,
        });
        Self {
            global_budget_bytes,
            low_watermark_bytes: ((global_budget_bytes as u128 * 70) / 100) as u64,
            high_watermark_bytes: ((global_budget_bytes as u128 * 85) / 100) as u64,
            free_floor_bytes,
            free_bytes,
            total_bytes,
            store_budget_bytes,
            project_budget_bytes,
            project_grace_secs: DEFAULT_PROJECT_GRACE_SECS,
            auto_gc_enabled: true,
            snapshot_ttl_secs: SNAPSHOT_TTL_SECS,
        }
    }

    pub fn from_env_for_dir(dir: &Path) -> Self {
        let mut policy = Self::resolve(
            env_cache_bytes("RNX_CACHE_MAX_BYTES").unwrap_or(DEFAULT_GLOBAL_BUDGET_BYTES),
            env_cache_bytes("RNX_CACHE_STORE_MAX_BYTES").unwrap_or(DEFAULT_STORE_BUDGET_BYTES),
            env_cache_bytes("RNX_CACHE_PROJECT_MAX_BYTES")
                .unwrap_or(DEFAULT_PROJECT_BUDGET_BYTES),
            env_cache_bytes("RNX_CACHE_FREE_FLOOR_BYTES"),
            filesystem_free_bytes(dir),
            filesystem_total_bytes(dir),
        );
        if let Some(grace) = env_cache_bytes("RNX_CACHE_ORPHAN_GRACE_SECS") {
            policy.project_grace_secs = grace;
        }
        if let Ok(value) = std::env::var("RNX_CACHE_AUTO_GC") {
            let value = value.trim();
            policy.auto_gc_enabled =
                !(value == "0" || value.eq_ignore_ascii_case("false"));
        }
        policy
    }

    pub fn from_env() -> Self {
        Self::from_env_for_dir(&global_cache_dir())
    }

    pub fn effective_global_budget(&self) -> u64 {
        match self.free_bytes {
            Some(free) if free > self.free_floor_bytes => {
                self.global_budget_bytes.min(free - self.free_floor_bytes)
            }
            Some(_) => 0,
            None => self.global_budget_bytes,
        }
    }

    pub fn under_free_floor(&self) -> bool {
        self.free_bytes.is_some_and(|free| free < self.free_floor_bytes)
    }

    pub fn needs_gc(&self, usage_bytes: u64) -> bool {
        usage_bytes > self.high_watermark_bytes || self.under_free_floor()
    }

    fn share_of(&self, pool: &str, base: u64) -> u64 {
        let share = pool_share_percent(pool);
        ((base as u128 * share as u128) / 100) as u64
    }

    fn clamp_to_free(&self, base: u64) -> u64 {
        match self.free_bytes {
            Some(_) => base.min(self.effective_global_budget()).max(MIN_POOL_CAP_BYTES),
            None => base,
        }
    }

    pub fn pool_cap(&self, pool: &str) -> u64 {
        if pool == "store" || pool == "sysroots" {
            return self.clamp_to_free(self.store_budget_bytes);
        }
        if pool == PROJECT_CACHE_DIR || pool == "project" {
            return self.clamp_to_free(self.project_budget_bytes);
        }
        self.clamp_to_free(self.share_of(pool, self.effective_global_budget()))
    }

    pub fn pool_target(&self, pool: &str) -> u64 {
        if pool == "store" || pool == "sysroots" {
            return self.clamp_to_free(self.store_budget_bytes);
        }
        if pool == PROJECT_CACHE_DIR || pool == "project" {
            return self.clamp_to_free(self.project_budget_bytes);
        }
        let base = self
            .low_watermark_bytes
            .min(self.effective_global_budget());
        self.clamp_to_free(self.share_of(pool, base))
    }
}

pub fn pool_cap_for_dir(dir: &Path, policy: &CachePolicy) -> u64 {
    let global = global_cache_dir();
    if let Ok(rel) = dir.strip_prefix(&global)
        && let Some(first) = rel.components().next()
        && let Some(name) = first.as_os_str().to_str()
    {
        return policy.pool_cap(name);
    }
    if dir
        .components()
        .any(|c| c.as_os_str() == PROJECT_CACHE_DIR)
    {
        return policy.pool_cap(PROJECT_CACHE_DIR);
    }
    for component in dir.components().rev() {
        if let Some(name) = component.as_os_str().to_str()
            && pool_share_percent(name) > 0
        {
            return policy.pool_cap(name);
        }
        if let Some(name) = component.as_os_str().to_str()
            && (name == "store" || name == "sysroots")
        {
            return policy.pool_cap(name);
        }
    }
    policy.pool_cap("other")
}

pub fn effective_cap(dir: &Path, requested: Option<u64>) -> u64 {
    let policy = CachePolicy::from_env_for_dir(dir);
    match requested {
        Some(value) => policy.clamp_to_free(value),
        None => pool_cap_for_dir(dir, &policy),
    }
}

pub fn unix_now_secs() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn secs_of(time: std::time::SystemTime) -> u64 {
    time.duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn time_of(secs: u64) -> std::time::SystemTime {
    std::time::UNIX_EPOCH + std::time::Duration::from_secs(secs)
}

pub fn global_cache_dir() -> PathBuf {
    sysroot::store::cache_root()
}

pub fn project_cache_dir(root: &Path) -> PathBuf {
    root.join(PROJECT_CACHE_DIR)
}

pub fn fingerprint_hex(parts: &[&[u8]]) -> String {
    let mut hasher = Sha256::new();
    for part in parts {
        let len = (part.len() as u64).to_le_bytes();
        hasher.update(len);
        hasher.update(part);
    }
    hex_encode(&hasher.finalize())
}

pub const CACHE_KEY_FORMAT: u32 = 2;
// Bump by hand whenever lowering or LIR-emission logic changes what a lowered
// module contains for the same inputs. Old entries simply never hit again
// because their key differs; no migration is needed.
pub const LOWERED_MODULE_CACHE_LOGIC_VERSION: u32 = 1;

pub fn scheduling_free_fingerprint(fingerprint: &str) -> String {
    let mut out = String::with_capacity(fingerprint.len());
    for line in fingerprint.split_inclusive('\n') {
        if line.starts_with("jobs=") || line.starts_with("memory_cap=") {
            continue;
        }
        out.push_str(line);
    }
    out
}

pub fn output_config_fingerprint() -> String {
    scheduling_free_fingerprint(&crate::config::resolve::current().fingerprint())
}

pub fn key_rel_path(root: &Path, path: &Path) -> String {
    let slash = |p: &Path| p.to_string_lossy().replace('\\', "/");
    if let Ok(rel) = path.strip_prefix(root) {
        let text = slash(rel);
        let text = text.strip_prefix("./").unwrap_or(&text).to_string();
        if !text.is_empty() {
            return text;
        }
    }
    if let (Ok(root), Ok(path)) = (root.canonicalize(), path.canonicalize())
        && let Ok(rel) = path.strip_prefix(&root)
    {
        let text = slash(rel);
        if !text.is_empty() {
            return text;
        }
    }
    if path.is_relative() {
        let text = slash(path);
        let text = text.strip_prefix("./").unwrap_or(&text).to_string();
        if !text.is_empty() {
            return text;
        }
    }
    path.file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| slash(path))
}

pub use sysroot::cow::{clone_or_copy, CloneOrCopy};

pub(crate) fn clone_or_copy_with(
    src: &Path,
    dst: &Path,
    allow_reflink: bool,
) -> std::io::Result<CloneOrCopy> {
    sysroot::cow::clone_or_copy_with(src, dst, allow_reflink)
}

fn hex_encode(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        out.push(char::from_digit((b >> 4) as u32, 16).unwrap_or('0'));
        out.push(char::from_digit((b & 0xf) as u32, 16).unwrap_or('0'));
    }
    out
}

pub fn stdlib_sources_digest() -> Vec<u8> {
    let key = stdlib_digest_key();
    if let Some(hit) = stdlib_digest_memo()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .as_ref()
        .and_then(|(k, d)| (k == &key).then(|| d.clone()))
    {
        return hit;
    }
    let digest = stdlib_sources_digest_uncached();
    *stdlib_digest_memo()
        .lock()
        .unwrap_or_else(|e| e.into_inner()) = Some((key, digest.clone()));
    digest
}

fn stdlib_digest_memo() -> &'static std::sync::Mutex<Option<(StdlibDigestKey, Vec<u8>)>> {
    static MEMO: std::sync::OnceLock<std::sync::Mutex<Option<(StdlibDigestKey, Vec<u8>)>>> =
        std::sync::OnceLock::new();
    MEMO.get_or_init(|| std::sync::Mutex::new(None))
}

#[cfg(test)]
fn reset_stdlib_digest_memo() {
    *stdlib_digest_memo().lock().unwrap_or_else(|e| e.into_inner()) = None;
}

#[derive(Clone, PartialEq, Eq)]
struct StdlibDigestKey {
    pin_path: PathBuf,
    pin_bytes: Option<Vec<u8>>,
    stamp: Vec<u8>,
    local_modules: Vec<(String, Option<PathBuf>)>,
}

fn stdlib_meta_stamp(files: &[(String, String, u64, u64, u64)]) -> Vec<u8> {
    let mut hasher = Sha256::new();
    hasher.update(&(files.len() as u64).to_le_bytes());
    for (pkg, rel, len, secs, nanos) in files {
        hasher.update(&(pkg.len() as u64).to_le_bytes());
        hasher.update(pkg.as_bytes());
        hasher.update(&(rel.len() as u64).to_le_bytes());
        hasher.update(rel.as_bytes());
        hasher.update(&len.to_le_bytes());
        hasher.update(&secs.to_le_bytes());
        hasher.update(&nanos.to_le_bytes());
    }
    hasher.finalize().to_vec()
}

fn is_stdlib_digest_source(path: &Path) -> bool {
    path.file_name().is_some_and(|n| n == "Project.config")
        || path.extension().is_some_and(|e| e == "rnx")
}

fn is_generated_dir(path: &Path) -> bool {
    path.file_name()
        .is_some_and(|n| n == "target" || n == ".git" || n == ".rnx-cache")
}

pub fn stdlib_source_dirs() -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    if let Some(pin) = crate::stdlib_seed::read_std_pin() {
        for (full, version) in &pin.packages {
            if let Some(dir) = crate::fetch::find_cached_package_dir(&pin.registry, full, version) {
                dirs.push(dir);
            }
        }
    } else {
        let anchor = local_stdlib_anchor();
        for name in stdlib::MODULES {
            if let Some(dir) = resolve_local_module(name, &anchor) {
                dirs.push(dir);
            }
        }
    }
    dirs
}

fn stdlib_digest_key() -> StdlibDigestKey {
    let pin_path = crate::stdlib_seed::std_pin_path();
    let pin_bytes = std::fs::read(&pin_path).ok();
    let mut files = Vec::new();
    let mut local_modules = Vec::new();
    if let Some(pin) = pin_bytes
        .as_ref()
        .and_then(|_| crate::stdlib_seed::read_std_pin())
    {
        for (full, version) in &pin.packages {
            let Some(dir) = crate::fetch::find_cached_package_dir(&pin.registry, full, version)
            else {
                continue;
            };
            collect_cached_meta(&dir, &dir, full, false, &mut files);
        }
    } else {
        let anchor = local_stdlib_anchor();
        for name in stdlib::MODULES {
            let dir = resolve_local_module(name, &anchor);
            if let Some(dir) = &dir {
                collect_cached_meta(dir, dir, name, true, &mut files);
            }
            local_modules.push((name.to_string(), dir));
        }
    }
    files.sort();
    let stamp = stdlib_meta_stamp(&files);
    StdlibDigestKey {
        pin_path,
        pin_bytes,
        stamp,
        local_modules,
    }
}

fn local_stdlib_anchor() -> PathBuf {
    std::env::current_dir()
        .map(|cwd| crate::fetch::cache_anchor(&cwd))
        .unwrap_or_else(|_| PathBuf::from("."))
}

fn resolve_local_module(name: &str, anchor: &Path) -> Option<PathBuf> {
    if let Some(dir) = crate::fetch::local_override_dir(&format!("@std/{name}"), anchor) {
        return Some(dir);
    }
    if let Some((top, _)) = name.split_once('/')
        && let Some(dir) = crate::fetch::local_override_dir(&format!("@std/{top}"), anchor)
    {
        return Some(dir);
    }
    let dir = crate::fetch::find_stdlib_checkout(anchor)?.join(name);
    dir.is_dir().then_some(dir)
}

fn is_build_dir(path: &Path) -> bool {
    path.file_name()
        .is_some_and(|n| n == "target" || n == ".git" || n == ".rnx-cache")
}

fn collect_cached_meta(
    root: &Path,
    dir: &Path,
    pkg: &str,
    skip_build_dirs: bool,
    out: &mut Vec<(String, String, u64, u64, u64)>,
) {
    let _ = skip_build_dirs;
    let entries = match std::fs::read_dir(dir) {
        Ok(e) => e,
        Err(_) => return,
    };
    let mut items: Vec<(PathBuf, std::fs::FileType)> = entries
        .flatten()
        .filter_map(|e| e.file_type().ok().map(|t| (e.path(), t)))
        .collect();
    items.sort_by(|a, b| a.0.cmp(&b.0));
    for (path, file_type) in items {
        if file_type.is_symlink() {
            continue;
        }
        if file_type.is_dir() {
            if is_generated_dir(&path) || is_build_dir(&path) {
                continue;
            }
            collect_cached_meta(root, &path, pkg, skip_build_dirs, out);
        } else if file_type.is_file() && is_stdlib_digest_source(&path) {
            let meta = match std::fs::symlink_metadata(&path) {
                Ok(m) => m,
                Err(_) => continue,
            };
            let rel = match path.strip_prefix(root) {
                Ok(r) => r.to_string_lossy().replace('\\', "/"),
                Err(_) => continue,
            };
            let (secs, nanos) = meta
                .modified()
                .ok()
                .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                .map(|d| (d.as_secs(), u64::from(d.subsec_nanos())))
                .unwrap_or((0, 0));
            out.push((pkg.to_string(), rel, meta.len(), secs, nanos));
        }
    }
}

fn stdlib_sources_digest_uncached() -> Vec<u8> {
    let mut hasher = Sha256::new();
    match crate::stdlib_seed::read_std_pin() {
        Some(pin) => {
            hasher.update(&(pin.registry.len() as u64).to_le_bytes());
            hasher.update(pin.registry.as_bytes());
            for (full, version) in &pin.packages {
                hasher.update(&(full.len() as u64).to_le_bytes());
                hasher.update(full.as_bytes());
                hasher.update(&(version.len() as u64).to_le_bytes());
                hasher.update(version.as_bytes());
                let dir = match crate::fetch::find_cached_package_dir(&pin.registry, full, version) {
                    Some(dir) => dir,
                    None => {
                        hasher.update(&0u64.to_le_bytes());
                        continue;
                    }
                };
                hash_cached_package(&mut hasher, &dir, false);
            }
        }
        None => {
            let anchor = local_stdlib_anchor();
            for name in stdlib::MODULES {
                hasher.update(&(name.len() as u64).to_le_bytes());
                hasher.update(name.as_bytes());
                match resolve_local_module(name, &anchor) {
                    Some(dir) => hash_cached_package(&mut hasher, &dir, true),
                    None => {
                        hasher.update(&0u64.to_le_bytes());
                    }
                }
            }
        }
    }
    hasher.finalize().to_vec()
}

fn hash_cached_package(hasher: &mut Sha256, dir: &Path, skip_build_dirs: bool) {
    let mut files: Vec<(String, Vec<u8>)> = Vec::new();
    collect_cached_files(dir, dir, skip_build_dirs, &mut files);
    files.sort_by(|a, b| a.0.cmp(&b.0));
    hasher.update(&(files.len() as u64).to_le_bytes());
    for (rel, bytes) in &files {
        hasher.update(&(rel.len() as u64).to_le_bytes());
        hasher.update(rel.as_bytes());
        hasher.update(&(bytes.len() as u64).to_le_bytes());
        hasher.update(bytes);
    }
}

fn collect_cached_files(
    root: &Path,
    dir: &Path,
    skip_build_dirs: bool,
    out: &mut Vec<(String, Vec<u8>)>,
) {
    let _ = skip_build_dirs;
    let entries = match std::fs::read_dir(dir) {
        Ok(e) => e,
        Err(_) => return,
    };
    let mut items: Vec<(PathBuf, std::fs::FileType)> = entries
        .flatten()
        .filter_map(|e| e.file_type().ok().map(|t| (e.path(), t)))
        .collect();
    items.sort_by(|a, b| a.0.cmp(&b.0));
    for (path, file_type) in items {
        if file_type.is_symlink() {
            continue;
        }
        if file_type.is_dir() {
            if is_generated_dir(&path) || is_build_dir(&path) {
                continue;
            }
            collect_cached_files(root, &path, skip_build_dirs, out);
        } else if file_type.is_file() && is_stdlib_digest_source(&path) {
            let rel = match path.strip_prefix(root) {
                Ok(r) => r.to_string_lossy().replace('\\', "/"),
                Err(_) => continue,
            };
            out.push((rel, std::fs::read(&path).unwrap_or_default()));
        }
    }
}

pub fn toolchain_parts(
    release: bool,
    opt_level: u8,
    target_triple: Option<&str>,
    host_triple: &str,
    debug: bool,
    rnx_version: &str,
    runtime_hash: &str,
    llvm_version: &str,
) -> Vec<Vec<u8>> {
    toolchain_parts_with_logic_version(
        release,
        opt_level,
        target_triple,
        host_triple,
        debug,
        rnx_version,
        runtime_hash,
        llvm_version,
        LOWERED_MODULE_CACHE_LOGIC_VERSION,
    )
}

fn toolchain_parts_with_logic_version(
    release: bool,
    opt_level: u8,
    target_triple: Option<&str>,
    host_triple: &str,
    debug: bool,
    rnx_version: &str,
    runtime_hash: &str,
    llvm_version: &str,
    lowered_module_cache_logic_version: u32,
) -> Vec<Vec<u8>> {
    vec![
        format!("rnx-cache-key-v{CACHE_KEY_FORMAT}").into_bytes(),
        format!("lowered-module-logic-v{lowered_module_cache_logic_version}").into_bytes(),
        format!(
            "release={release} opt={opt_level} debug={debug} target={}",
            target_triple.unwrap_or(host_triple)
        )
        .into_bytes(),
        rnx_version.as_bytes().to_vec(),
        llvm_version.as_bytes().to_vec(),
        format!("rt-{runtime_hash}").into_bytes(),
        format!(
            "profile={} resolved={}",
            crate::config::resolve::current().profile(),
            output_config_fingerprint()
        )
        .into_bytes(),
        stdlib_sources_digest(),
    ]
}

fn collect_rnx(dir: &Path, out: &mut Vec<PathBuf>) {
    let entries = match std::fs::read_dir(dir) {
        Ok(e) => e,
        Err(_) => return,
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let meta = match std::fs::symlink_metadata(&path) {
            Ok(m) => m,
            Err(_) => continue,
        };
        if meta.file_type().is_symlink() {
            continue;
        }
        if meta.file_type().is_dir() {
            let skip = path
                .file_name()
                .is_some_and(|n| n == "target" || n == ".git" || n == ".rnx-cache");
            if !skip {
                collect_rnx(&path, out);
            }
        } else if meta.file_type().is_file() && path.extension().is_some_and(|e| e == "rnx") {
            out.push(path);
        }
    }
}

const FILE_DIGEST_MEMO_MAX_BYTES: usize = 8 * 1024 * 1024;
const FILE_DIGEST_MEMO_MAX_ENTRIES: usize = 4096;

type FileDigestKey = (PathBuf, u64, std::time::SystemTime);

struct FileDigestEntry {
    rel: String,
    digest: Vec<u8>,
    bytes: std::sync::Arc<[u8]>,
    seq: u64,
}

struct FileDigestMemo {
    entries: std::collections::BTreeMap<FileDigestKey, FileDigestEntry>,
    retained_bytes: usize,
    next_seq: u64,
    max_bytes: usize,
    max_entries: usize,
}

impl FileDigestMemo {
    fn new(max_bytes: usize, max_entries: usize) -> Self {
        Self {
            entries: std::collections::BTreeMap::new(),
            retained_bytes: 0,
            next_seq: 0,
            max_bytes,
            max_entries,
        }
    }

    fn get(&mut self, key: &FileDigestKey) -> Option<(String, Vec<u8>, std::sync::Arc<[u8]>)> {
        self.next_seq = self.next_seq.saturating_add(1);
        let entry = self.entries.get_mut(key)?;
        entry.seq = self.next_seq;
        Some((entry.rel.clone(), entry.digest.clone(), entry.bytes.clone()))
    }

    fn insert(
        &mut self,
        key: FileDigestKey,
        rel: String,
        digest: Vec<u8>,
        bytes: std::sync::Arc<[u8]>,
    ) {
        if self.max_entries == 0 || bytes.len() > self.max_bytes {
            return;
        }
        if let Some(old) = self.entries.remove(&key) {
            self.retained_bytes = self.retained_bytes.saturating_sub(old.bytes.len());
        }
        self.next_seq = self.next_seq.saturating_add(1);
        let seq = self.next_seq;
        self.retained_bytes += bytes.len();
        self.entries.insert(
            key,
            FileDigestEntry {
                rel,
                digest,
                bytes,
                seq,
            },
        );
        while self.retained_bytes > self.max_bytes || self.entries.len() > self.max_entries {
            let victim = self
                .entries
                .iter()
                .min_by(|a, b| a.1.seq.cmp(&b.1.seq).then_with(|| a.0.cmp(b.0)))
                .map(|(k, _)| k.clone());
            let Some(victim) = victim else {
                break;
            };
            if let Some(old) = self.entries.remove(&victim) {
                self.retained_bytes = self.retained_bytes.saturating_sub(old.bytes.len());
            }
        }
    }
}

fn file_digest_memo() -> &'static std::sync::Mutex<FileDigestMemo> {
    static MEMO: std::sync::OnceLock<std::sync::Mutex<FileDigestMemo>> =
        std::sync::OnceLock::new();
    MEMO.get_or_init(|| {
        std::sync::Mutex::new(FileDigestMemo::new(
            FILE_DIGEST_MEMO_MAX_BYTES,
            FILE_DIGEST_MEMO_MAX_ENTRIES,
        ))
    })
}

#[cfg(test)]
fn reset_file_digest_memo() {
    *file_digest_memo().lock().unwrap_or_else(|e| e.into_inner()) = FileDigestMemo::new(
        FILE_DIGEST_MEMO_MAX_BYTES,
        FILE_DIGEST_MEMO_MAX_ENTRIES,
    );
}

#[cfg(test)]
fn file_digest_retained_bytes() -> usize {
    file_digest_memo()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .retained_bytes
}

#[cfg(test)]
fn file_digest_entry_count() -> usize {
    file_digest_memo()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .entries
        .len()
}

fn entry_digest(rel: &str, bytes: &[u8]) -> Vec<u8> {
    let rel_bytes = rel.as_bytes();
    let mut entry = Sha256::new();
    entry.update(&(rel_bytes.len() as u64).to_le_bytes());
    entry.update(rel_bytes);
    entry.update(&(bytes.len() as u64).to_le_bytes());
    entry.update(bytes);
    entry.finalize().to_vec()
}

pub fn hash_src_tree_files(root: &Path) -> (Vec<u8>, Vec<(String, Vec<u8>)>) {
    let mut found = Vec::new();
    collect_rnx(root, &mut found);
    let mut rels: Vec<(String, Vec<u8>, std::sync::Arc<[u8]>)> = Vec::new();
    for path in found {
        let rel = match path.strip_prefix(root) {
            Ok(r) => r.to_string_lossy().replace('\\', "/"),
            Err(_) => continue,
        };
        let meta = std::fs::metadata(&path).ok();
        let key = meta.as_ref().map(|m| {
            (
                path.clone(),
                m.len(),
                m.modified().unwrap_or(std::time::SystemTime::UNIX_EPOCH),
            )
        });
        let cached = key.as_ref().and_then(|k| {
            file_digest_memo()
                .lock()
                .ok()
                .and_then(|mut memo| memo.get(k))
        });
        let (digest, bytes): (Vec<u8>, std::sync::Arc<[u8]>) = match cached {
            Some((cached_rel, digest, bytes)) if cached_rel == rel => (digest, bytes),
            // The digest covers rel, which the key does not, so a hit from a different root needs a recompute.
            Some((_, _, bytes)) => {
                let digest = entry_digest(&rel, &bytes);
                if let Some(k) = &key {
                    if let Ok(mut memo) = file_digest_memo().lock() {
                        memo.insert(k.clone(), rel.clone(), digest.clone(), bytes.clone());
                    }
                }
                (digest, bytes)
            }
            None => {
                let raw = std::fs::read(&path).unwrap_or_default();
                let bytes: std::sync::Arc<[u8]> = raw.into();
                let digest = entry_digest(&rel, &bytes);
                if let Some(k) = &key {
                    if let Ok(mut memo) = file_digest_memo().lock() {
                        memo.insert(k.clone(), rel.clone(), digest.clone(), bytes.clone());
                    }
                }
                (digest, bytes)
            }
        };
        rels.push((rel, digest, bytes));
    }
    rels.sort_by(|a, b| a.0.cmp(&b.0));
    let mut files = Vec::with_capacity(rels.len());
    let mut hasher = Sha256::new();
    for (rel, digest, bytes) in &rels {
        let rel_bytes = rel.as_bytes();
        hasher.update(&(rel_bytes.len() as u64).to_le_bytes());
        hasher.update(rel_bytes);
        hasher.update(&(bytes.len() as u64).to_le_bytes());
        hasher.update(bytes.as_ref());
        files.push((rel.clone(), digest.clone()));
    }
    (hasher.finalize().to_vec(), files)
}

pub fn hash_src_tree(root: &Path) -> Vec<u8> {
    hash_src_tree_files(root).0
}

pub fn project_deps_dir(root: &Path) -> PathBuf {
    project_cache_dir(root).join("deps")
}

fn walk_bin_files(dir: &Path, out: &mut Vec<PathBuf>) {
    let entries = match std::fs::read_dir(dir) {
        Ok(e) => e,
        Err(_) => return,
    };
    let mut paths: Vec<PathBuf> = entries.flatten().map(|e| e.path()).collect();
    paths.sort();
    for path in paths {
        let meta = match std::fs::symlink_metadata(&path) {
            Ok(m) => m,
            Err(_) => continue,
        };
        if meta.file_type().is_symlink() {
            continue;
        }
        if meta.file_type().is_dir() {
            walk_bin_files(&path, out);
        } else if meta.file_type().is_file() && path.extension().is_some_and(|e| e == "bin") {
            out.push(path);
        }
    }
}

pub fn cache_usage_bytes(dir: &Path) -> u64 {
    let mut total = 0u64;
    let mut seen: std::collections::BTreeSet<(u64, u64)> = std::collections::BTreeSet::new();
    let mut stack = vec![dir.to_path_buf()];
    while let Some(cur) = stack.pop() {
        let entries = match std::fs::read_dir(&cur) {
            Ok(e) => e,
            Err(_) => continue,
        };
        for entry in entries.flatten() {
            let ft = match entry.file_type() {
                Ok(ft) => ft,
                Err(_) => continue,
            };
            if ft.is_symlink() {
                continue;
            }
            if ft.is_dir() {
                stack.push(entry.path());
            } else if ft.is_file()
                && entry.path().extension().is_some_and(|e| e == "bin")
            {
                if let Ok(meta) = entry.metadata()
                    && count_inode_once(&mut seen, &meta)
                {
                    total += meta.len();
                }
            }
        }
    }
    total
}

/// Total bytes under the project cache directory (`.rnx-cache/`), counting
/// every file once per inode. This includes subdirectories such as `build/`
/// that the `.bin`-only `cache_usage_bytes` deliberately ignores.
pub fn project_usage_bytes(root: &Path) -> u64 {
    dir_usage_bytes(&project_cache_dir(root))
}

#[cfg(unix)]
fn count_inode_once(seen: &mut std::collections::BTreeSet<(u64, u64)>, meta: &std::fs::Metadata) -> bool {
    use std::os::unix::fs::MetadataExt;
    if meta.nlink() <= 1 {
        return true;
    }
    seen.insert((meta.dev(), meta.ino()))
}

#[cfg(not(unix))]
fn count_inode_once(_seen: &mut std::collections::BTreeSet<(u64, u64)>, _meta: &std::fs::Metadata) -> bool {
    true
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ActivityEntry {
    pub last_used_secs: u64,
    pub bytes: u64,
}

pub fn activity_index_path(root: &Path) -> PathBuf {
    root.join("index").join("activity.tsv")
}

pub fn snapshot_path(root: &Path) -> PathBuf {
    root.join("index").join("status.json")
}

pub fn project_registry_path(global: &Path) -> PathBuf {
    global.join("index").join("projects.tsv")
}

fn clean_rel(rel: &str) -> Option<String> {
    if rel.is_empty()
        || rel.starts_with('/')
        || rel.chars().any(|c| c.is_control())
        || rel.split('/').any(|c| c == "..")
    {
        return None;
    }
    Some(rel.replace('\\', "/"))
}

fn rel_slash(root: &Path, path: &Path) -> Option<String> {
    let rel = path.strip_prefix(root).ok()?;
    let text = rel.to_string_lossy().replace('\\', "/");
    clean_rel(&text)
}

fn touch_memo() -> &'static std::sync::Mutex<std::collections::BTreeMap<(PathBuf, String), u64>> {
    static MEMO: std::sync::OnceLock<
        std::sync::Mutex<std::collections::BTreeMap<(PathBuf, String), u64>>,
    > = std::sync::OnceLock::new();
    MEMO.get_or_init(|| std::sync::Mutex::new(std::collections::BTreeMap::new()))
}

fn memo_recent(root: &Path, rel: &str, now_secs: u64, index_path: &Path) -> bool {
    if !index_path.is_file() {
        return false;
    }
    let memo = touch_memo().lock().unwrap_or_else(|e| e.into_inner());
    match memo.get(&(root.to_path_buf(), rel.to_string())) {
        Some(&seen) => now_secs >= seen && now_secs - seen < ACTIVITY_THROTTLE_SECS,
        None => false,
    }
}

fn memo_store(root: &Path, rel: &str, now_secs: u64) {
    let mut memo = touch_memo().lock().unwrap_or_else(|e| e.into_inner());
    if memo.len() > 100_000 {
        memo.clear();
    }
    memo.insert((root.to_path_buf(), rel.to_string()), now_secs);
}

fn write_index_atomic(path: &Path, text: &str) -> bool {
    let Some(parent) = path.parent() else {
        return false;
    };
    if std::fs::create_dir_all(parent).is_err() {
        return false;
    }
    let file_name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| "index".to_string());
    let tmp = parent.join(format!(".tmp-{file_name}-{}", std::process::id()));
    if std::fs::write(&tmp, text).is_err() {
        let _ = std::fs::remove_file(&tmp);
        return false;
    }
    if std::fs::rename(&tmp, path).is_err() {
        let _ = std::fs::remove_file(&tmp);
        return false;
    }
    true
}

pub fn read_activity_index(root: &Path) -> std::collections::BTreeMap<String, ActivityEntry> {
    let mut out = std::collections::BTreeMap::new();
    let Ok(text) = std::fs::read_to_string(activity_index_path(root)) else {
        return out;
    };
    for line in text.lines() {
        let mut parts = line.splitn(3, '\t');
        let (Some(secs), Some(bytes), Some(rel)) = (parts.next(), parts.next(), parts.next())
        else {
            continue;
        };
        let (Ok(secs), Ok(bytes), Some(rel)) = (
            secs.parse::<u64>(),
            bytes.parse::<u64>(),
            clean_rel(rel),
        ) else {
            continue;
        };
        out.insert(
            rel,
            ActivityEntry {
                last_used_secs: secs,
                bytes,
            },
        );
    }
    out
}

fn write_activity_index(
    root: &Path,
    index: &std::collections::BTreeMap<String, ActivityEntry>,
) -> bool {
    let mut text = String::new();
    for (rel, entry) in index {
        text.push_str(&format!(
            "{}\t{}\t{}\n",
            entry.last_used_secs, entry.bytes, rel
        ));
    }
    write_index_atomic(&activity_index_path(root), &text)
}

pub fn touch_activity(root: &Path, rel: &str, bytes: u64, now_secs: u64) -> bool {
    let Some(rel) = clean_rel(rel) else {
        return false;
    };
    let index_path = activity_index_path(root);
    if memo_recent(root, &rel, now_secs, &index_path) {
        return false;
    }
    let mut index = read_activity_index(root);
    if let Some(entry) = index.get(&rel)
        && now_secs >= entry.last_used_secs
        && now_secs - entry.last_used_secs < ACTIVITY_THROTTLE_SECS
    {
        memo_store(root, &rel, entry.last_used_secs);
        return false;
    }
    index.insert(
        rel.clone(),
        ActivityEntry {
            last_used_secs: now_secs,
            bytes,
        },
    );
    if write_activity_index(root, &index) {
        memo_store(root, &rel, now_secs);
        true
    } else {
        false
    }
}

pub fn touch_activity_now(root: &Path, rel: &str, bytes: u64) -> bool {
    touch_activity(root, rel, bytes, unix_now_secs())
}

pub fn reconcile_activity_index(root: &Path) -> usize {
    let mut index = read_activity_index(root);
    let before = index.len();
    index.retain(|rel, _| std::fs::symlink_metadata(root.join(rel)).is_ok());
    let dropped = before.saturating_sub(index.len());
    if dropped > 0 {
        let _ = write_activity_index(root, &index);
    }
    dropped
}

pub fn last_used_secs(
    path: &Path,
    root: &Path,
    index: &std::collections::BTreeMap<String, ActivityEntry>,
) -> u64 {
    let mut secs = std::fs::symlink_metadata(path)
        .and_then(|m| m.modified())
        .map(secs_of)
        .unwrap_or(0);
    if let Some(rel) = rel_slash(root, path)
        && let Some(entry) = index.get(&rel)
    {
        secs = secs.max(entry.last_used_secs);
    }
    secs
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CacheSnapshot {
    pub generated_at_secs: u64,
    pub usage: GlobalCacheUsage,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SnapshotSource {
    Snapshot,
    Scan,
}

pub fn read_snapshot(root: &Path) -> Option<CacheSnapshot> {
    let text = std::fs::read_to_string(snapshot_path(root)).ok()?;
    let value: serde_json::Value = serde_json::from_str(&text).ok()?;
    let generated_at_secs = value.get("generated_at_secs")?.as_u64()?;
    let mut usage = GlobalCacheUsage {
        bin_bytes: value.get("bin_bytes").and_then(|v| v.as_u64()).unwrap_or(0),
        buckets: std::collections::BTreeMap::new(),
    };
    if let Some(buckets) = value.get("buckets").and_then(|v| v.as_object()) {
        for (name, bucket) in buckets {
            let field = |key: &str| {
                bucket
                    .get(key)
                    .and_then(|v| v.as_u64())
                    .unwrap_or(0)
            };
            let files = bucket
                .get("product_files")
                .and_then(|v| v.as_u64())
                .unwrap_or(0);
            usage.buckets.insert(
                name.clone(),
                CacheBucketUsage {
                    all_bytes: field("all_bytes"),
                    bin_bytes: field("bin_bytes"),
                    object_bytes: field("object_bytes"),
                    product_files: files as usize,
                    product_bytes: field("product_bytes"),
                },
            );
        }
    }
    Some(CacheSnapshot {
        generated_at_secs,
        usage,
    })
}

pub fn write_snapshot(root: &Path, usage: &GlobalCacheUsage, now_secs: u64) -> bool {
    let mut buckets = serde_json::Map::new();
    for (name, bucket) in &usage.buckets {
        buckets.insert(
            name.clone(),
            serde_json::json!({
                "all_bytes": bucket.all_bytes,
                "bin_bytes": bucket.bin_bytes,
                "object_bytes": bucket.object_bytes,
                "product_files": bucket.product_files,
                "product_bytes": bucket.product_bytes,
            }),
        );
    }
    let value = serde_json::json!({
        "generated_at_secs": now_secs,
        "bin_bytes": usage.bin_bytes,
        "buckets": buckets,
    });
    write_index_atomic(&snapshot_path(root), &value.to_string())
}

pub fn global_cache_usage_cached(
    root: &Path,
    reconcile: bool,
    ttl_secs: u64,
    now_secs: u64,
) -> (GlobalCacheUsage, SnapshotSource, u64) {
    if !reconcile
        && let Some(snapshot) = read_snapshot(root)
        && now_secs.saturating_sub(snapshot.generated_at_secs) <= ttl_secs
    {
        let generated = snapshot.generated_at_secs;
        return (snapshot.usage, SnapshotSource::Snapshot, generated);
    }
    let usage = global_cache_usage_scan(root);
    let _ = write_snapshot(root, &usage, now_secs);
    if reconcile {
        let _ = reconcile_activity_index(root);
    }
    (usage, SnapshotSource::Scan, now_secs)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProjectRecord {
    pub root: PathBuf,
    pub last_seen_secs: u64,
    pub known_bytes: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProjectCacheCandidate {
    pub record: ProjectRecord,
    pub cache_dir: PathBuf,
    pub cache_modified_secs: u64,
}

pub fn read_project_registry(global: &Path) -> Vec<ProjectRecord> {
    let mut by_root: std::collections::BTreeMap<PathBuf, ProjectRecord> =
        std::collections::BTreeMap::new();
    let Ok(text) = std::fs::read_to_string(project_registry_path(global)) else {
        return Vec::new();
    };
    for line in text.lines() {
        let mut parts = line.splitn(3, '\t');
        let (Some(secs), Some(bytes), Some(root)) =
            (parts.next(), parts.next(), parts.next())
        else {
            continue;
        };
        let (Ok(secs), Ok(bytes)) = (secs.parse::<u64>(), bytes.parse::<u64>()) else {
            continue;
        };
        if root.is_empty() || root.chars().any(|c| c.is_control()) {
            continue;
        }
        let root = PathBuf::from(root);
        by_root.insert(
            root.clone(),
            ProjectRecord {
                root,
                last_seen_secs: secs,
                known_bytes: bytes,
            },
        );
    }
    by_root.into_values().collect()
}

fn write_project_registry(global: &Path, records: &[ProjectRecord]) -> bool {
    let mut sorted: Vec<&ProjectRecord> = records.iter().collect();
    sorted.sort_by(|a, b| a.root.cmp(&b.root));
    let mut text = String::new();
    for record in sorted {
        text.push_str(&format!(
            "{}\t{}\t{}\n",
            record.last_seen_secs,
            record.known_bytes,
            record.root.to_string_lossy()
        ));
    }
    write_index_atomic(&project_registry_path(global), &text)
}

pub fn register_project(
    global: &Path,
    project_root: &Path,
    known_bytes: Option<u64>,
    now_secs: u64,
) -> bool {
    let root_text = project_root.to_string_lossy().into_owned();
    if root_text.is_empty() || root_text.chars().any(|c| c.is_control()) {
        return false;
    }
    let memo_rel = format!("project:{root_text}");
    let registry_path = project_registry_path(global);
    if known_bytes.is_none() && memo_recent(global, &memo_rel, now_secs, &registry_path) {
        return false;
    }
    let mut records = read_project_registry(global);
    if let Some(existing) = records.iter_mut().find(|r| r.root == project_root) {
        if known_bytes.is_none()
            && now_secs >= existing.last_seen_secs
            && now_secs - existing.last_seen_secs < ACTIVITY_THROTTLE_SECS
        {
            memo_store(global, &memo_rel, existing.last_seen_secs);
            return false;
        }
        existing.last_seen_secs = now_secs;
        if let Some(bytes) = known_bytes {
            existing.known_bytes = bytes;
        }
    } else {
        records.push(ProjectRecord {
            root: project_root.to_path_buf(),
            last_seen_secs: now_secs,
            known_bytes: known_bytes.unwrap_or(0),
        });
    }
    if write_project_registry(global, &records) {
        memo_store(global, &memo_rel, now_secs);
        true
    } else {
        false
    }
}

pub fn unregister_project(global: &Path, project_root: &Path) -> bool {
    let records = read_project_registry(global);
    let before = records.len();
    let kept: Vec<ProjectRecord> = records
        .into_iter()
        .filter(|r| r.root != project_root)
        .collect();
    if kept.len() == before {
        return false;
    }
    write_project_registry(global, &kept)
}

fn same_root(a: &Path, b: &Path) -> bool {
    if let (Ok(ca), Ok(cb)) = (a.canonicalize(), b.canonicalize()) {
        return ca == cb;
    }
    let text = |p: &Path| {
        p.to_string_lossy()
            .trim_end_matches('/')
            .to_string()
    };
    text(a) == text(b)
}

pub fn orphaned_project_caches(
    global: &Path,
    now_secs: u64,
    grace_secs: u64,
    current_root: Option<&Path>,
) -> Vec<ProjectCacheCandidate> {
    let mut out = Vec::new();
    for record in read_project_registry(global) {
        if current_root.is_some_and(|current| same_root(&record.root, current)) {
            continue;
        }
        if now_secs.saturating_sub(record.last_seen_secs) <= grace_secs {
            continue;
        }
        let cache_dir = project_cache_dir(&record.root);
        let Ok(meta) = std::fs::symlink_metadata(&cache_dir) else {
            continue;
        };
        if meta.file_type().is_symlink() || !meta.is_dir() {
            continue;
        }
        let cache_modified_secs = meta.modified().map(secs_of).unwrap_or(0);
        if now_secs.saturating_sub(cache_modified_secs) <= grace_secs {
            continue;
        }
        out.push(ProjectCacheCandidate {
            record,
            cache_dir,
            cache_modified_secs,
        });
    }
    out.sort_by(|a, b| a.record.root.cmp(&b.record.root));
    out
}

pub fn prune_orphaned_project_caches(
    global: &Path,
    now_secs: u64,
    grace_secs: u64,
    current_root: Option<&Path>,
    dry_run: bool,
) -> Vec<ProjectCacheCandidate> {
    let roots: Vec<PathBuf> = current_root
        .map(|root| vec![root.to_path_buf()])
        .unwrap_or_default();
    prune_orphaned_project_caches_bounded(
        global,
        now_secs,
        grace_secs,
        &roots,
        dry_run,
        usize::MAX,
    )
}

pub fn prune_orphaned_project_caches_bounded(
    global: &Path,
    now_secs: u64,
    grace_secs: u64,
    current_roots: &[PathBuf],
    dry_run: bool,
    max_removals: usize,
) -> Vec<ProjectCacheCandidate> {
    let candidates: Vec<ProjectCacheCandidate> = orphaned_project_caches(
        global,
        now_secs,
        grace_secs,
        None,
    )
    .into_iter()
    .filter(|candidate| {
        !current_roots
            .iter()
            .any(|root| same_root(&candidate.record.root, root))
    })
    .collect();
    if dry_run {
        return candidates.into_iter().take(max_removals).collect();
    }
    let mut removed = Vec::new();
    for candidate in candidates {
        if removed.len() >= max_removals {
            break;
        }
        let Ok(meta) = std::fs::symlink_metadata(&candidate.cache_dir) else {
            continue;
        };
        if meta.file_type().is_symlink() || !meta.is_dir() {
            continue;
        }
        let modified = meta.modified().map(secs_of).unwrap_or(0);
        if modified != candidate.cache_modified_secs
            || now_secs.saturating_sub(modified) <= grace_secs
        {
            continue;
        }
        if std::fs::remove_dir_all(&candidate.cache_dir).is_ok() {
            let _ = unregister_project(global, &candidate.record.root);
            removed.push(candidate);
        }
    }
    removed
}

fn path_under(base: &Path, path: &Path) -> bool {
    if path == base || path.starts_with(base) {
        return true;
    }
    if let (Ok(base), Ok(path)) = (base.canonicalize(), path.canonicalize()) {
        return path == base || path.starts_with(&base);
    }
    false
}

fn is_temp_root(path: &Path) -> bool {
    if path_under(&std::env::temp_dir(), path) {
        return true;
    }
    #[cfg(unix)]
    {
        for prefix in ["/tmp", "/var/tmp", "/private/tmp"] {
            if path_under(Path::new(prefix), path) {
                return true;
            }
        }
    }
    false
}

// Temp roots are test fixtures; registering them would leave dead entries in
// a real registry after the fixture is deleted.
pub fn register_project_root(
    global: &Path,
    project_root: &Path,
    known_bytes: Option<u64>,
    now_secs: u64,
) -> bool {
    if project_root.as_os_str().is_empty() || is_temp_root(project_root) {
        return false;
    }
    let root = project_root
        .canonicalize()
        .unwrap_or_else(|_| project_root.to_path_buf());
    if !root.is_absolute() || is_temp_root(&root) || path_under(global, &root) {
        return false;
    }
    register_project(global, &root, known_bytes, now_secs)
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct BoundedPruneOutcome {
    pub freed_bytes: u64,
    pub deleted_files: usize,
    pub examined_files: usize,
}

fn collect_files_by_ext(dir: &Path, ext: Option<&str>, out: &mut Vec<PathBuf>) {
    let mut stack = vec![dir.to_path_buf()];
    while let Some(cur) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&cur) else {
            continue;
        };
        let mut items: Vec<PathBuf> = entries.flatten().map(|entry| entry.path()).collect();
        items.sort();
        for path in items {
            let Ok(meta) = std::fs::symlink_metadata(&path) else {
                continue;
            };
            let file_type = meta.file_type();
            if file_type.is_symlink() {
                continue;
            }
            if file_type.is_dir() {
                stack.push(path);
            } else if file_type.is_file()
                && ext.map_or(true, |want| {
                    path.extension().is_some_and(|have| have == want)
                })
            {
                out.push(path);
            }
        }
    }
}

fn prune_files_bounded(
    dir: &Path,
    activity_root: &Path,
    ext: Option<&str>,
    keep_bytes: u64,
    min_age_secs: u64,
    max_deleted: usize,
    max_freed_bytes: u64,
    now_secs: u64,
) -> BoundedPruneOutcome {
    let mut paths = Vec::new();
    collect_files_by_ext(dir, ext, &mut paths);
    let examined_files = paths.len();
    let index = read_activity_index(activity_root);
    let mut files: Vec<(u64, u64, PathBuf)> = Vec::with_capacity(paths.len());
    for path in paths {
        let Ok(meta) = std::fs::metadata(&path) else {
            continue;
        };
        if !meta.is_file() {
            continue;
        }
        let age = now_secs.saturating_sub(last_used_secs(&path, activity_root, &index));
        files.push((age, meta.len(), path));
    }
    files.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.2.cmp(&b.2)));
    let mut total: u64 = files.iter().map(|(_, len, _)| *len).sum();
    let mut outcome = BoundedPruneOutcome {
        freed_bytes: 0,
        deleted_files: 0,
        examined_files,
    };
    for (age, len, path) in files {
        if total <= keep_bytes
            || outcome.deleted_files >= max_deleted
            || outcome.freed_bytes >= max_freed_bytes
        {
            break;
        }
        if age < min_age_secs {
            break;
        }
        if std::fs::remove_file(&path).is_ok() {
            total = total.saturating_sub(len);
            outcome.freed_bytes += len;
            outcome.deleted_files += 1;
        }
    }
    outcome
}

pub fn prune_lru_bounded(
    dir: &Path,
    keep_bytes: u64,
    min_age_secs: u64,
    max_deleted: usize,
    max_freed_bytes: u64,
    now_secs: u64,
) -> BoundedPruneOutcome {
    prune_files_bounded(
        dir,
        dir,
        Some("bin"),
        keep_bytes,
        min_age_secs,
        max_deleted,
        max_freed_bytes,
        now_secs,
    )
}

#[cfg(unix)]
pub(crate) struct AutoGcLock {
    fd: i32,
}

#[cfg(unix)]
impl AutoGcLock {
    pub(crate) fn try_acquire(global: &Path) -> Option<Self> {
        let dir = global.join("index");
        std::fs::create_dir_all(&dir).ok()?;
        let path = dir.join("auto-gc.lock");
        let cstr = std::ffi::CString::new(path.as_os_str().as_encoded_bytes()).ok()?;
        let fd = unsafe { libc::open(cstr.as_ptr(), libc::O_CREAT | libc::O_RDWR, 0o600) };
        if fd < 0 {
            return None;
        }
        if unsafe { libc::flock(fd, libc::LOCK_EX | libc::LOCK_NB) } != 0 {
            unsafe { libc::close(fd) };
            return None;
        }
        Some(Self { fd })
    }
}

#[cfg(unix)]
impl Drop for AutoGcLock {
    fn drop(&mut self) {
        unsafe {
            libc::flock(self.fd, libc::LOCK_UN);
            libc::close(self.fd);
        }
    }
}

#[cfg(not(unix))]
pub(crate) struct AutoGcLock;

#[cfg(not(unix))]
impl AutoGcLock {
    pub(crate) fn try_acquire(_global: &Path) -> Option<Self> {
        None
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AutoGcSkip {
    Disabled,
    NoSnapshot,
    UnderWatermark,
    Contended,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct AutoGcOutcome {
    pub ran: bool,
    pub skip: Option<AutoGcSkip>,
    pub freed_bytes: u64,
    pub deleted_files: usize,
    pub removed_projects: usize,
}

const AUTO_GC_GRACE_SECS: u64 = 60 * 60;
const AUTO_GC_MAX_FILES_PER_POOL: usize = 32;
const AUTO_GC_MAX_FREED_PER_POOL_BYTES: u64 = 256 * 1024 * 1024;
const AUTO_GC_MAX_ORPHAN_PROJECTS: usize = 4;

fn adjust_snapshot_after_gc(
    global: &Path,
    products: &BoundedPruneOutcome,
    objects: &BoundedPruneOutcome,
    now_secs: u64,
) -> bool {
    if products.freed_bytes == 0 && objects.freed_bytes == 0 {
        return false;
    }
    let Some(mut snapshot) = read_snapshot(global) else {
        return false;
    };
    if let Some(bucket) = snapshot
        .usage
        .buckets
        .get_mut(crate::products::PRODUCTS_DIR)
    {
        bucket.all_bytes = bucket.all_bytes.saturating_sub(products.freed_bytes);
        bucket.bin_bytes = bucket.bin_bytes.saturating_sub(products.freed_bytes);
        bucket.product_bytes = bucket.product_bytes.saturating_sub(products.freed_bytes);
        bucket.product_files = bucket
            .product_files
            .saturating_sub(products.deleted_files);
    }
    if let Some(bucket) = snapshot
        .usage
        .buckets
        .get_mut(crate::products::GLOBAL_OBJECTS_DIR)
    {
        bucket.all_bytes = bucket.all_bytes.saturating_sub(objects.freed_bytes);
        bucket.object_bytes = bucket.object_bytes.saturating_sub(objects.freed_bytes);
    }
    snapshot.usage.bin_bytes = snapshot
        .usage
        .bin_bytes
        .saturating_sub(products.freed_bytes);
    snapshot.generated_at_secs = now_secs;
    write_snapshot(global, &snapshot.usage, now_secs)
}

// Without a fresh snapshot the hot path stays a statvfs check; scanning here
// would put a full-tree walk on every build and run.
pub fn opportunistic_auto_gc(
    global: &Path,
    policy: &CachePolicy,
    current_roots: &[PathBuf],
    now_secs: u64,
) -> AutoGcOutcome {
    if !policy.auto_gc_enabled {
        return AutoGcOutcome {
            skip: Some(AutoGcSkip::Disabled),
            ..Default::default()
        };
    }
    let snapshot = read_snapshot(global)
        .filter(|s| now_secs.saturating_sub(s.generated_at_secs) <= policy.snapshot_ttl_secs);
    let needs = match &snapshot {
        Some(snapshot) => {
            let total: u64 = snapshot.usage.buckets.values().map(|b| b.all_bytes).sum();
            policy.needs_gc(total)
        }
        None => policy.under_free_floor(),
    };
    if !needs {
        let skip = if snapshot.is_some() {
            AutoGcSkip::UnderWatermark
        } else {
            AutoGcSkip::NoSnapshot
        };
        return AutoGcOutcome {
            skip: Some(skip),
            ..Default::default()
        };
    }
    let Some(_lock) = AutoGcLock::try_acquire(global) else {
        return AutoGcOutcome {
            skip: Some(AutoGcSkip::Contended),
            ..Default::default()
        };
    };
    let mut outcome = AutoGcOutcome {
        ran: true,
        ..Default::default()
    };
    let products = prune_files_bounded(
        &global.join(crate::products::PRODUCTS_DIR),
        global,
        Some("bin"),
        policy.pool_target("products"),
        AUTO_GC_GRACE_SECS,
        AUTO_GC_MAX_FILES_PER_POOL,
        AUTO_GC_MAX_FREED_PER_POOL_BYTES,
        now_secs,
    );
    outcome.freed_bytes = outcome.freed_bytes.saturating_add(products.freed_bytes);
    outcome.deleted_files += products.deleted_files;
    let objects = prune_files_bounded(
        &global.join(crate::products::GLOBAL_OBJECTS_DIR),
        global,
        Some("o"),
        policy.pool_target("objects"),
        AUTO_GC_GRACE_SECS,
        AUTO_GC_MAX_FILES_PER_POOL,
        AUTO_GC_MAX_FREED_PER_POOL_BYTES,
        now_secs,
    );
    outcome.freed_bytes = outcome.freed_bytes.saturating_add(objects.freed_bytes);
    outcome.deleted_files += objects.deleted_files;
    let project_target = policy.pool_target("project");
    let mut seen: Vec<PathBuf> = Vec::new();
    for root in current_roots {
        if seen.iter().any(|known| same_root(known, root)) {
            continue;
        }
        seen.push(root.clone());
        let cache_dir = project_cache_dir(root);
        let pruned = prune_files_bounded(
            &cache_dir,
            &cache_dir,
            Some("bin"),
            project_target,
            AUTO_GC_GRACE_SECS,
            AUTO_GC_MAX_FILES_PER_POOL,
            AUTO_GC_MAX_FREED_PER_POOL_BYTES,
            now_secs,
        );
        outcome.freed_bytes = outcome.freed_bytes.saturating_add(pruned.freed_bytes);
        outcome.deleted_files += pruned.deleted_files;
    }
    let removed = prune_orphaned_project_caches_bounded(
        global,
        now_secs,
        policy.project_grace_secs,
        current_roots,
        false,
        AUTO_GC_MAX_ORPHAN_PROJECTS,
    );
    outcome.removed_projects = removed.len();
    let _ = adjust_snapshot_after_gc(global, &products, &objects, now_secs);
    outcome
}

pub fn auto_gc_at_completion(global: &Path, current_roots: &[PathBuf]) -> AutoGcOutcome {
    let now_secs = unix_now_secs();
    for root in current_roots {
        register_project_root(global, root, None, now_secs);
    }
    let policy = CachePolicy::from_env_for_dir(global);
    opportunistic_auto_gc(global, &policy, current_roots, now_secs)
}

pub fn prune_lru(dir: &Path, keep_bytes: u64) -> std::io::Result<u64> {
    let mut paths = Vec::new();
    walk_bin_files(dir, &mut paths);
    let index = read_activity_index(dir);
    let now_secs = unix_now_secs();
    let mut files: Vec<(u64, u64, PathBuf)> = Vec::new();
    for path in paths {
        let meta = match std::fs::metadata(&path) {
            Ok(m) => m,
            Err(_) => continue,
        };
        let age = now_secs.saturating_sub(last_used_secs(&path, dir, &index));
        files.push((age, meta.len(), path));
    }
    files.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.2.cmp(&b.2)));
    let mut total: u64 = files.iter().map(|(_, len, _)| len).sum();
    let mut freed = 0;
    for (_, len, path) in files {
        if total <= keep_bytes {
            break;
        }
        if std::fs::remove_file(&path).is_ok() {
            total -= len;
            freed += len;
        }
    }
    Ok(freed)
}

pub fn dir_usage_bytes(dir: &Path) -> u64 {
    let mut total = 0u64;
    let mut seen: std::collections::BTreeSet<(u64, u64)> = std::collections::BTreeSet::new();
    let mut stack = vec![dir.to_path_buf()];
    while let Some(cur) = stack.pop() {
        let entries = match std::fs::read_dir(&cur) {
            Ok(e) => e,
            Err(_) => continue,
        };
        for entry in entries.flatten() {
            let ft = match entry.file_type() {
                Ok(ft) => ft,
                Err(_) => continue,
            };
            if ft.is_symlink() {
                continue;
            }
            if ft.is_dir() {
                stack.push(entry.path());
            } else if ft.is_file() {
                if let Ok(meta) = entry.metadata()
                    && count_inode_once(&mut seen, &meta)
                {
                    total += meta.len();
                }
            }
        }
    }
    total
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CacheBucketUsage {
    pub all_bytes: u64,
    pub bin_bytes: u64,
    pub object_bytes: u64,
    pub product_files: usize,
    pub product_bytes: u64,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct GlobalCacheUsage {
    pub bin_bytes: u64,
    pub buckets: std::collections::BTreeMap<String, CacheBucketUsage>,
}

pub fn global_cache_usage_scan(root: &Path) -> GlobalCacheUsage {
    let mut out = GlobalCacheUsage::default();
    let mut seen: std::collections::BTreeSet<(u64, u64)> = std::collections::BTreeSet::new();
    let mut stack: Vec<(PathBuf, Option<String>)> = vec![(root.to_path_buf(), None)];
    while let Some((dir, bucket)) = stack.pop() {
        let entries = match std::fs::read_dir(&dir) {
            Ok(e) => e,
            Err(_) => continue,
        };
        for entry in entries.flatten() {
            let ft = match entry.file_type() {
                Ok(ft) => ft,
                Err(_) => continue,
            };
            if ft.is_symlink() {
                continue;
            }
            let name = entry.file_name();
            if ft.is_dir() {
                let key = match &bucket {
                    Some(k) => k.clone(),
                    None => name.to_string_lossy().into_owned(),
                };
                stack.push((entry.path(), Some(key)));
                continue;
            }
            if !ft.is_file() {
                continue;
            }
            let Ok(meta) = entry.metadata() else {
                continue;
            };
            if !count_inode_once(&mut seen, &meta) {
                continue;
            }
            let len = meta.len();
            let path = entry.path();
            let ext_bin = path.extension().is_some_and(|e| e == "bin");
            if ext_bin {
                out.bin_bytes += len;
            }
            let Some(key) = &bucket else { continue };
            let b = out.buckets.entry(key.clone()).or_default();
            b.all_bytes += len;
            if ext_bin {
                b.bin_bytes += len;
                if name.to_string_lossy().starts_with(crate::products::PRODUCT_PREFIX) {
                    b.product_files += 1;
                    b.product_bytes += len;
                }
            }
            if path.extension().is_some_and(|e| e == "o") {
                b.object_bytes += len;
            }
        }
    }
    out
}

pub fn tree_timestamp(path: &Path) -> std::time::SystemTime {
    let mut newest = std::time::SystemTime::UNIX_EPOCH;
    let mut stack = vec![path.to_path_buf()];
    while let Some(current) = stack.pop() {
        let meta = match std::fs::symlink_metadata(&current) {
            Ok(m) => m,
            Err(_) => continue,
        };
        if meta.file_type().is_symlink() {
            continue;
        }
        if meta.file_type().is_file()
            && let Ok(time) = meta.modified()
            && time > newest
        {
            newest = time;
        }
        if meta.file_type().is_dir()
            && let Ok(entries) = std::fs::read_dir(&current)
        {
            stack.extend(entries.flatten().map(|entry| entry.path()));
        }
    }
    newest
}

pub struct LruGroup {
    pub name: String,
    pub paths: Vec<(PathBuf, u64)>,
    pub last_used: std::time::SystemTime,
}

pub fn prune_lru_groups(groups: Vec<LruGroup>, total_bytes: u64, keep_bytes: u64) -> u64 {
    let mut ordered: Vec<LruGroup> = groups;
    let global = global_cache_dir();
    let index = read_activity_index(&global);
    if !index.is_empty() {
        for group in &mut ordered {
            for (path, _) in &group.paths {
                if let Some(rel) = rel_slash(&global, path)
                    && let Some(entry) = index.get(&rel)
                {
                    let used = time_of(entry.last_used_secs);
                    if used > group.last_used {
                        group.last_used = used;
                    }
                }
            }
        }
    }
    ordered.sort_by(|a, b| a.last_used.cmp(&b.last_used).then_with(|| a.name.cmp(&b.name)));
    let mut remaining = total_bytes;
    let mut freed = 0;
    let mut swept_parents: std::collections::BTreeSet<PathBuf> = std::collections::BTreeSet::new();
    for group in &ordered {
        for (path, _) in &group.paths {
            if let Some(parent) = path.parent() {
                swept_parents.insert(parent.to_path_buf());
            }
        }
    }
    for parent in &swept_parents {
        crate::cache_gc::sweep_trash(parent);
    }
    for group in ordered {
        if remaining <= keep_bytes {
            break;
        }
        let mut group_freed = 0;
        for (path, bytes) in group.paths {
            let Some(parent) = path.parent() else { continue };
            let trash = parent.join(crate::cache_gc::GC_TRASH_DIR);
            if crate::cache_gc::remove_path_via_trash(&path, &trash) {
                group_freed += bytes;
            }
        }
        if group_freed > 0 {
            remaining = remaining.saturating_sub(group_freed);
            freed += group_freed;
        }
    }
    freed
}

pub fn clean_dir(dir: &Path) -> std::io::Result<u64> {
    let mut freed = 0;
    let entries = match std::fs::read_dir(dir) {
        Ok(e) => e,
        Err(_) => return Ok(0),
    };
    let mut paths: Vec<PathBuf> = entries.flatten().map(|e| e.path()).collect();
    paths.sort();
    for path in paths {
        let meta = match std::fs::symlink_metadata(&path) {
            Ok(m) => m,
            Err(_) => continue,
        };
        let file_type = meta.file_type();
        if file_type.is_symlink() {
            let _ = std::fs::remove_file(&path);
        } else if file_type.is_dir() {
            let len = dir_usage_bytes(&path);
            if std::fs::remove_dir_all(&path).is_ok() {
                freed += len;
            }
        } else {
            let len = meta.len();
            if std::fs::remove_file(&path).is_ok() {
                freed += len;
            }
        }
    }
    Ok(freed)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scheduling_free_fingerprint_drops_jobs_and_memory_cap() {
        let fp = "profile=default\njobs=8\nmemory_cap=4294967296\nopt_level=2\n";
        assert_eq!(
            scheduling_free_fingerprint(fp),
            "profile=default\nopt_level=2\n"
        );
        assert_eq!(scheduling_free_fingerprint("opt_level=2\n"), "opt_level=2\n");
        assert_eq!(scheduling_free_fingerprint(""), "");
    }

    #[test]
    fn key_rel_path_is_root_relative() {
        let root = Path::new("/tmp/checkout-a");
        assert_eq!(
            key_rel_path(root, Path::new("/tmp/checkout-a/src/main.rnx")),
            "src/main.rnx"
        );
        assert_eq!(
            key_rel_path(Path::new("/tmp/checkout-b"), Path::new("/tmp/checkout-b/src/main.rnx")),
            "src/main.rnx"
        );
        assert_eq!(
            key_rel_path(root, Path::new("src/main.rnx")),
            "src/main.rnx"
        );
        assert_eq!(
            key_rel_path(root, Path::new("/elsewhere/main.rnx")),
            "main.rnx"
        );
    }

    #[test]
    fn clone_or_copy_fallback_copies_bytes_and_permissions() {
        let dir = std::env::temp_dir().join(format!("rnx-cow-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let src = dir.join("src.bin");
        let dst = dir.join("dst.bin");
        std::fs::write(&src, b"payload-bytes").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&src, std::fs::Permissions::from_mode(0o751)).unwrap();
        }
        let outcome = clone_or_copy_with(&src, &dst, false).unwrap();
        assert_eq!(outcome, CloneOrCopy::Copied);
        assert_eq!(std::fs::read(&dst).unwrap(), b"payload-bytes");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(
                std::fs::metadata(&dst).unwrap().permissions().mode() & 0o777,
                0o751
            );
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn clone_or_copy_with_reflink_delivers_the_same_bytes() {
        let dir = std::env::temp_dir().join(format!("rnx-cow-reflink-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let src = dir.join("src.bin");
        let dst = dir.join("dst.bin");
        let payload = vec![b'x'; 1024 * 64];
        std::fs::write(&src, &payload).unwrap();
        let outcome = clone_or_copy_with(&src, &dst, true).unwrap();
        eprintln!("clone_or_copy outcome: {outcome:?}");
        assert!(
            matches!(outcome, CloneOrCopy::Reflinked | CloneOrCopy::Copied),
            "{outcome:?}"
        );
        assert_eq!(std::fs::read(&dst).unwrap(), payload);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn fingerprint_is_stable_and_length_prefixed() {
        let a = fingerprint_hex(&[b"ab", b"c"]);
        let b = fingerprint_hex(&[b"a", b"bc"]);
        assert_eq!(a.len(), 64);
        assert_ne!(a, b);
        assert_eq!(a, fingerprint_hex(&[b"ab", b"c"]));
    }

    #[test]
    fn toolchain_parts_track_profile_and_toolchain() {
        let (_guard, _dir) = crate::fetch::testkit::isolate_cache("toolparts");
        let base = toolchain_parts(false, 1, None, "x86_64-unknown-linux-gnu", false, "0.1.0", "rt", "llvm23");
        assert_eq!(
            base,
            toolchain_parts(false, 1, None, "x86_64-unknown-linux-gnu", false, "0.1.0", "rt", "llvm23")
        );
        assert_ne!(
            base,
            toolchain_parts(true, 1, None, "x86_64-unknown-linux-gnu", false, "0.1.0", "rt", "llvm23")
        );
        assert_ne!(
            base,
            toolchain_parts(false, 0, None, "x86_64-unknown-linux-gnu", false, "0.1.0", "rt", "llvm23")
        );
        assert_ne!(
            base,
            toolchain_parts(false, 1, None, "x86_64-unknown-linux-gnu", true, "0.1.0", "rt", "llvm23")
        );
        assert_ne!(
            base,
            toolchain_parts(false, 1, None, "aarch64-unknown-linux-gnu", false, "0.1.0", "rt", "llvm23")
        );
        assert_ne!(
            base,
            toolchain_parts(
                false,
                1,
                Some("aarch64-unknown-linux-gnu"),
                "x86_64-unknown-linux-gnu",
                false,
                "0.1.0",
                "rt",
                "llvm23"
            )
        );
        assert_ne!(
            base,
            toolchain_parts(false, 1, None, "x86_64-unknown-linux-gnu", false, "0.1.1", "rt", "llvm23")
        );
        assert_ne!(
            base,
            toolchain_parts(false, 1, None, "x86_64-unknown-linux-gnu", false, "0.1.0", "other", "llvm23")
        );
        assert_ne!(
            base,
            toolchain_parts(false, 1, None, "x86_64-unknown-linux-gnu", false, "0.1.0", "rt", "llvm22")
        );
        assert_eq!(base.last().cloned().unwrap_or_default(), stdlib_sources_digest());
    }

    #[test]
    fn lowered_module_logic_version_changes_cache_key() {
        let (_guard, _dir) = crate::fetch::testkit::isolate_cache("logicver");
        let current = toolchain_parts_with_logic_version(
            false,
            1,
            None,
            "x86_64-unknown-linux-gnu",
            false,
            "0.1.0",
            "rt",
            "llvm23",
            LOWERED_MODULE_CACHE_LOGIC_VERSION,
        );
        let bumped = toolchain_parts_with_logic_version(
            false,
            1,
            None,
            "x86_64-unknown-linux-gnu",
            false,
            "0.1.0",
            "rt",
            "llvm23",
            LOWERED_MODULE_CACHE_LOGIC_VERSION + 1,
        );
        assert_eq!(
            current,
            toolchain_parts_with_logic_version(
                false,
                1,
                None,
                "x86_64-unknown-linux-gnu",
                false,
                "0.1.0",
                "rt",
                "llvm23",
                LOWERED_MODULE_CACHE_LOGIC_VERSION,
            )
        );
        assert_eq!(
            current,
            toolchain_parts(false, 1, None, "x86_64-unknown-linux-gnu", false, "0.1.0", "rt", "llvm23")
        );
        assert_ne!(current, bumped);
        let key = |parts: &[Vec<u8>]| {
            fingerprint_hex(&parts.iter().map(|p| p.as_slice()).collect::<Vec<&[u8]>>())
        };
        assert_ne!(key(&current), key(&bumped));
        assert!(current.iter().any(|part| {
            part == format!("lowered-module-logic-v{LOWERED_MODULE_CACHE_LOGIC_VERSION}")
                .as_bytes()
        }));
    }

    #[test]
    fn stdlib_sources_digest_is_stable() {
        let (_guard, _dir) = crate::fetch::testkit::isolate_cache("digeststable");
        let first = stdlib_sources_digest();
        assert_eq!(first.len(), 32);
        assert_eq!(stdlib_sources_digest(), first);
    }

    #[test]
    fn stdlib_digest_tracks_pin_and_cache_bytes() {
        use crate::fetch::testkit;
        use std::collections::BTreeMap;

        let (_guard, _dir) = testkit::isolate_cache("digestpin");
        let empty = stdlib_sources_digest();
        let pin = env!("CARGO_PKG_VERSION");
        let mut chunks = BTreeMap::new();
        let mut nodes = Vec::new();
        for full in crate::stdlib_seed::std_package_names() {
            let (manifest, pairs, digest, _pc, _main) = testkit::fixture_tree(&full, pin);
            nodes.push(testkit::node_json(&full, pin, &digest, false));
            chunks.insert(format!("{full}@{pin}"), (manifest, pairs));
        }
        let body = testkit::resolve_json_static(&nodes);
        let server = testkit::MockRegistry::start_dynamic(chunks, move |_| body.clone());
        let cfg = testkit::registry_cfg(&server.base);
        let report =
            crate::stdlib_seed::seed_stdlib_cache(Some(&cfg), &BTreeMap::new()).unwrap();
        let seeded = stdlib_sources_digest();
        assert_eq!(seeded.len(), 32);
        assert_ne!(empty, seeded);
        assert_eq!(stdlib_sources_digest(), seeded);
        let (first_full, first_version) = report.packages.first().cloned().unwrap();
        let dir = crate::fetch::find_cached_package_dir(&report.registry, &first_full, &first_version)
            .expect("seeded package is cached");
        let target = dir.join("src").join("main.rnx");
        assert!(target.is_file());
        let mut bytes = std::fs::read(&target).unwrap();
        bytes.extend_from_slice(b"\n");
        std::fs::write(&target, &bytes).unwrap();
        assert_ne!(stdlib_sources_digest(), seeded);
    }

    fn write_vendor_module(root: &Path, name: &str, body: &str) -> PathBuf {
        let dir = root.join(name);
        std::fs::create_dir_all(dir.join("src")).unwrap();
        let manifest = format!(
            "export default {{\n    project: {{\n        name: \"@std/{name}\",\n        version: \"{}\"\n    }}\n}}\n",
            env!("CARGO_PKG_VERSION")
        );
        std::fs::write(dir.join(crate::project::MANIFEST_FILE), manifest).unwrap();
        std::fs::write(dir.join("src").join("lib.rnx"), body).unwrap();
        dir
    }

    #[test]
    fn vendored_stdlib_edit_changes_digest() {
        use crate::fetch::testkit;

        let (_guard, _dir) = testkit::isolate_cache("digestvendor");
        let tree = crate::scratch::dir("vendor");
        let prelude = write_vendor_module(
            &tree,
            "prelude",
            "export fn stub(): Int { return 1; }\n",
        );
        let _vendor = testkit::set_vendor_dir(&tree);
        reset_stdlib_digest_memo();
        let first = stdlib_sources_digest();
        assert_eq!(first.len(), 32);
        assert_eq!(stdlib_sources_digest(), first);

        std::fs::write(
            prelude.join("src").join("lib.rnx"),
            "export fn stub(): Int { return 2; }\n",
        )
        .unwrap();
        reset_stdlib_digest_memo();
        assert_ne!(stdlib_sources_digest(), first);
    }

    #[test]
    fn vendored_stdlib_digest_ignores_build_output() {
        use crate::fetch::testkit;

        let (_guard, _dir) = testkit::isolate_cache("digestvendorbuild");
        let tree = crate::scratch::dir("vendor");
        let prelude = write_vendor_module(
            &tree,
            "prelude",
            "export fn stub(): Int { return 1; }\n",
        );
        let _vendor = testkit::set_vendor_dir(&tree);
        reset_stdlib_digest_memo();
        let first = stdlib_sources_digest();

        for dir in [".rnx-cache", "target"] {
            let nested = prelude.join(dir).join("junk");
            std::fs::create_dir_all(&nested).unwrap();
            std::fs::write(nested.join("product.bin"), b"built").unwrap();
        }
        reset_stdlib_digest_memo();
        assert_eq!(stdlib_sources_digest(), first);
    }

    #[test]
    fn vendored_stdlib_digest_ignores_generated_rnx_but_tracks_sources() {
        use crate::fetch::testkit;

        let (_guard, _dir) = testkit::isolate_cache("digestvendorgen");
        let tree = crate::scratch::dir("vendor");
        let prelude = write_vendor_module(
            &tree,
            "prelude",
            "export fn stub(): Int { return 1; }\n",
        );
        let _vendor = testkit::set_vendor_dir(&tree);
        reset_stdlib_digest_memo();
        let first = stdlib_sources_digest();

        for rel in ["wrappers/target/junk.rnx", "target/junk.rnx"] {
            let path = prelude.join(rel);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(&path, "fn Junk(): Int { return 9; }\n").unwrap();
        }
        std::fs::write(prelude.join("notes.txt"), "ignored").unwrap();
        reset_stdlib_digest_memo();
        assert_eq!(stdlib_sources_digest(), first);

        std::fs::write(
            prelude.join("src").join("lib.rnx"),
            "export fn stub(): Int { return 12345; }\n",
        )
        .unwrap();
        reset_stdlib_digest_memo();
        assert_ne!(stdlib_sources_digest(), first);
    }

    #[test]
    fn temp_vendor_tree_hashes_without_registry() {
        use crate::fetch::testkit;

        let (_guard, cache) = testkit::isolate_cache("digestvendorlocal");
        let tree = crate::scratch::dir("vendor");
        write_vendor_module(&tree, "prelude", "export fn stub(): Int { return 1; }\n");
        write_vendor_module(&tree, "foundation", "export fn other(): Int { return 2; }\n");
        let _vendor = testkit::set_vendor_dir(&tree);

        assert!(crate::stdlib_seed::read_std_pin().is_none());
        reset_stdlib_digest_memo();
        let first = stdlib_sources_digest();
        assert_eq!(stdlib_sources_digest(), first);
        assert!(crate::fetch::scan_cache_have().is_empty());
        assert!(std::fs::read_dir(&cache).unwrap().next().is_none());

        let resolved = crate::fetch::local_override_dir("@std/prelude", &local_stdlib_anchor())
            .expect("temp tree resolves prelude");
        assert_eq!(resolved, tree.join("prelude"));
    }

    #[test]
    fn pinned_digest_ignores_vendor_sources() {
        use crate::fetch::testkit;
        use std::collections::BTreeMap;

        let (_guard, _dir) = testkit::isolate_cache("digestpinnedvendor");
        let pin = env!("CARGO_PKG_VERSION");
        let mut chunks = BTreeMap::new();
        let mut nodes = Vec::new();
        for full in crate::stdlib_seed::std_package_names() {
            let (manifest, pairs, digest, _pc, _main) = testkit::fixture_tree(&full, pin);
            nodes.push(testkit::node_json(&full, pin, &digest, false));
            chunks.insert(format!("{full}@{pin}"), (manifest, pairs));
        }
        let body = testkit::resolve_json_static(&nodes);
        let server = testkit::MockRegistry::start_dynamic(chunks, move |_| body.clone());
        let cfg = testkit::registry_cfg(&server.base);
        crate::stdlib_seed::seed_stdlib_cache(Some(&cfg), &BTreeMap::new()).unwrap();
        reset_stdlib_digest_memo();
        let pinned = stdlib_sources_digest();

        let tree = crate::scratch::dir("pinned-vendor");
        write_vendor_module(&tree, "prelude", "export fn stub(): Int { return 9; }\n");
        let _vendor = testkit::set_vendor_dir(&tree);
        reset_stdlib_digest_memo();
        assert_eq!(stdlib_sources_digest(), pinned);
        assert_eq!(stdlib_sources_digest(), pinned);
    }

    #[test]
    fn src_tree_hash_covers_sources_only() {
        let dir = crate::scratch::dir("src");
        std::fs::create_dir_all(dir.join("src")).unwrap();
        std::fs::write(dir.join("src").join("main.rnx"), "fn Main(): Int { return 0; }\n").unwrap();
        let first = hash_src_tree(&dir);
        assert_eq!(first.len(), 32);
        assert_eq!(hash_src_tree(&dir), first);
        std::fs::write(dir.join("notes.txt"), "ignored").unwrap();
        std::fs::write(dir.join("src").join("notes.txt"), "ignored").unwrap();
        assert_eq!(hash_src_tree(&dir), first);
        std::fs::write(dir.join("src").join("main.rnx"), "fn Main(): Int { return 1; }\n").unwrap();
        assert_ne!(hash_src_tree(&dir), first);
    }

    #[test]
    fn src_tree_hash_skips_build_dirs() {
        let dir = crate::scratch::dir("src");
        std::fs::create_dir_all(dir.join("src")).unwrap();
        std::fs::write(dir.join("src").join("main.rnx"), "fn Main(): Int { return 0; }\n").unwrap();
        let first = hash_src_tree(&dir);
        for skipped in ["target", ".git", ".rnx-cache"] {
            let nested = dir.join("src").join(skipped);
            std::fs::create_dir_all(&nested).unwrap();
            std::fs::write(nested.join("junk.rnx"), "fn Junk(): Int { return 9; }\n").unwrap();
        }
        assert_eq!(hash_src_tree(&dir), first);
    }

    fn src_tree_fixture(dir: &Path) {
        let _ = std::fs::remove_dir_all(dir);
        std::fs::create_dir_all(dir.join("src").join("lib")).unwrap();
        std::fs::write(dir.join("src").join("main.rnx"), "fn Main(): Int { return 0; }\n").unwrap();
        std::fs::write(dir.join("src").join("lib").join("util.rnx"), "fn Util(): Int { return 1; }\n")
            .unwrap();
        std::fs::write(dir.join("src").join("notes.txt"), "ignored").unwrap();
        std::fs::write(dir.join("notes.txt"), "ignored").unwrap();
    }

    fn file_entry<'a>(files: &'a [(String, Vec<u8>)], rel: &str) -> &'a Vec<u8> {
        files
            .iter()
            .find(|(r, _)| r == rel)
            .map(|(_, h)| h)
            .expect("expected per-file entry")
    }

    #[test]
    fn src_tree_files_digest_matches_fold() {
        let dir = crate::scratch::dir("src-files");
        src_tree_fixture(&dir);
        let (digest, files) = hash_src_tree_files(&dir);
        assert_eq!(digest.len(), 32);
        assert_eq!(digest, hash_src_tree(&dir));
        let mut expected = Sha256::new();
        for name in ["src/lib/util.rnx", "src/main.rnx"] {
            let bytes = std::fs::read(dir.join(name)).unwrap();
            let rel = name.as_bytes();
            expected.update(&(rel.len() as u64).to_le_bytes());
            expected.update(rel);
            expected.update(&(bytes.len() as u64).to_le_bytes());
            expected.update(&bytes);
        }
        assert_eq!(digest, expected.finalize().to_vec());
        let rels: Vec<&str> = files.iter().map(|(r, _)| r.as_str()).collect();
        assert_eq!(rels, vec!["src/lib/util.rnx", "src/main.rnx"]);
        for (_, h) in &files {
            assert_eq!(h.len(), 32);
        }
        for (rel, h) in &files {
            let bytes = std::fs::read(dir.join(rel)).unwrap();
            let mut entry = Sha256::new();
            let rel_bytes = rel.as_bytes();
            entry.update(&(rel_bytes.len() as u64).to_le_bytes());
            entry.update(rel_bytes);
            entry.update(&(bytes.len() as u64).to_le_bytes());
            entry.update(&bytes);
            assert_eq!(h, &entry.finalize().to_vec());
        }
    }

    #[test]
    fn src_tree_files_edit_changes_single_entry() {
        let dir = crate::scratch::dir("src-files-edit");
        src_tree_fixture(&dir);
        let (before_digest, before_files) = hash_src_tree_files(&dir);
        std::fs::write(dir.join("src").join("lib").join("util.rnx"), "fn Util(): Int { return 2; }\n")
            .unwrap();
        let (after_digest, after_files) = hash_src_tree_files(&dir);
        assert_ne!(before_digest, after_digest);
        assert_eq!(before_files.len(), 2);
        assert_eq!(after_files.len(), 2);
        assert_eq!(
            file_entry(&before_files, "src/main.rnx"),
            file_entry(&after_files, "src/main.rnx")
        );
        assert_ne!(
            file_entry(&before_files, "src/lib/util.rnx"),
            file_entry(&after_files, "src/lib/util.rnx")
        );
    }

    #[test]
    fn src_tree_files_ignores_non_rnx() {
        let dir = crate::scratch::dir("src-files-ignore");
        src_tree_fixture(&dir);
        let (before_digest, before_files) = hash_src_tree_files(&dir);
        std::fs::write(dir.join("src").join("extra.txt"), "ignored").unwrap();
        std::fs::write(dir.join("README.md"), "ignored").unwrap();
        let (after_digest, after_files) = hash_src_tree_files(&dir);
        assert_eq!(before_digest, after_digest);
        assert_eq!(before_files, after_files);
        assert!(after_files.iter().all(|(r, _)| r.ends_with(".rnx")));
    }

    #[cfg(unix)]
    #[test]
    fn src_tree_files_skips_symlinks() {
        use std::os::unix::fs::symlink;
        let dir = crate::scratch::dir("src-files-link");
        src_tree_fixture(&dir);
        let (before_digest, before_files) = hash_src_tree_files(&dir);
        symlink(dir.join("src").join("main.rnx"), dir.join("src").join("alias.rnx")).unwrap();
        let (after_digest, after_files) = hash_src_tree_files(&dir);
        assert_eq!(before_digest, after_digest);
        assert_eq!(before_files, after_files);
    }

    #[test]
    fn src_tree_files_cover_sibling_imports_outside_src() {
        let dir = crate::scratch::dir("src");
        std::fs::write(dir.join("main.rnx"), "import { helper } from \"./m2\";\nfn Main(): Int { return helper(); }\n").unwrap();
        std::fs::write(dir.join("m2.rnx"), "export fn helper(): Int { return 1; }\n").unwrap();
        let (before_digest, before_files) = hash_src_tree_files(&dir);
        let rels: Vec<&str> = before_files.iter().map(|(r, _)| r.as_str()).collect();
        assert!(rels.contains(&"main.rnx"), "{rels:?}");
        assert!(rels.contains(&"m2.rnx"), "{rels:?}");
        assert_eq!(before_digest, hash_src_tree(&dir));
        std::fs::write(dir.join("m2.rnx"), "export fn helper(): Int { return 2; }\n").unwrap();
        let (after_digest, after_files) = hash_src_tree_files(&dir);
        assert_ne!(before_digest, after_digest);
        assert_eq!(
            file_entry(&before_files, "main.rnx"),
            file_entry(&after_files, "main.rnx")
        );
        assert_ne!(
            file_entry(&before_files, "m2.rnx"),
            file_entry(&after_files, "m2.rnx")
        );
    }

    #[test]
    fn src_tree_files_cover_lib_imports_outside_src_at_depth() {
        let dir = crate::scratch::dir("src");
        std::fs::create_dir_all(dir.join("src").join("a").join("b")).unwrap();
        std::fs::create_dir_all(dir.join("lib")).unwrap();
        std::fs::write(dir.join("src").join("main.rnx"), "fn Main(): Int { return 0; }\n").unwrap();
        std::fs::write(dir.join("src").join("a").join("b").join("deep.rnx"), "fn Deep(): Int { return 1; }\n").unwrap();
        std::fs::write(dir.join("lib").join("m2.rnx"), "export fn helper(): Int { return 1; }\n").unwrap();
        let (before_digest, before_files) = hash_src_tree_files(&dir);
        let rels: Vec<&str> = before_files.iter().map(|(r, _)| r.as_str()).collect();
        assert!(rels.contains(&"src/main.rnx"), "{rels:?}");
        assert!(rels.contains(&"src/a/b/deep.rnx"), "{rels:?}");
        assert!(rels.contains(&"lib/m2.rnx"), "{rels:?}");
        assert!(rels.windows(2).all(|w| w[0] < w[1]), "{rels:?}");
        std::fs::write(dir.join("lib").join("m2.rnx"), "export fn helper(): Int { return 2; }\n").unwrap();
        let (after_digest, _) = hash_src_tree_files(&dir);
        assert_ne!(before_digest, after_digest);
        std::fs::write(dir.join("src").join("a").join("b").join("deep.rnx"), "fn Deep(): Int { return 2; }\n").unwrap();
        let (third_digest, _) = hash_src_tree_files(&dir);
        assert_ne!(after_digest, third_digest);
    }

    fn memo_key(name: &str) -> FileDigestKey {
        (PathBuf::from(name), 3, std::time::SystemTime::UNIX_EPOCH)
    }

    fn memo_bytes(fill: u8, len: usize) -> std::sync::Arc<[u8]> {
        vec![fill; len].into()
    }

    #[test]
    fn file_digest_memo_evicts_least_recently_used_over_byte_cap() {
        let mut memo = FileDigestMemo::new(10, 100);
        for name in ["a", "b", "c"] {
            memo.insert(
                memo_key(name),
                format!("{name}.rnx"),
                vec![1; 32],
                memo_bytes(b'x', 3),
            );
        }
        assert_eq!(memo.retained_bytes, 9);
        assert!(memo.get(&memo_key("a")).is_some());
        memo.insert(memo_key("d"), "d.rnx".to_string(), vec![1; 32], memo_bytes(b'x', 3));
        assert_eq!(memo.retained_bytes, 9);
        assert_eq!(memo.entries.len(), 3);
        assert!(memo.get(&memo_key("b")).is_none());
        assert!(memo.get(&memo_key("a")).is_some());
        assert!(memo.get(&memo_key("c")).is_some());
        assert!(memo.get(&memo_key("d")).is_some());
        memo.insert(
            memo_key("big"),
            "big.rnx".to_string(),
            vec![1; 32],
            memo_bytes(b'x', 11),
        );
        assert!(memo.get(&memo_key("big")).is_none());
        assert_eq!(memo.entries.len(), 3);
    }

    #[test]
    fn file_digest_memo_caps_entry_count() {
        let mut memo = FileDigestMemo::new(1 << 20, 2);
        for name in ["a", "b", "c"] {
            memo.insert(
                memo_key(name),
                format!("{name}.rnx"),
                vec![1; 32],
                memo_bytes(b'x', 1),
            );
        }
        assert_eq!(memo.entries.len(), 2);
        assert!(memo.get(&memo_key("a")).is_none());
        assert!(memo.get(&memo_key("b")).is_some());
        assert!(memo.get(&memo_key("c")).is_some());
    }

    #[test]
    fn src_tree_files_memo_invalidates_on_mtime_change() {
        let dir = crate::scratch::dir("src-memo-invalidate");
        std::fs::create_dir_all(dir.join("src")).unwrap();
        let path = dir.join("src").join("main.rnx");
        timed_file(&path, b"fn Main(): Int { return 0; }\n", 100);
        let (before_digest, before_files) = hash_src_tree_files(&dir);
        timed_file(&path, b"fn Main(): Int { return 1; }\n", 200);
        let (after_digest, after_files) = hash_src_tree_files(&dir);
        assert_ne!(before_digest, after_digest);
        assert_ne!(
            file_entry(&before_files, "src/main.rnx"),
            file_entry(&after_files, "src/main.rnx")
        );
    }

    #[test]
    fn src_tree_files_digest_depends_on_rel_not_only_path() {
        let dir = crate::scratch::dir("src-rel");
        src_tree_fixture(&dir);
        let (_, files) = hash_src_tree_files(&dir);
        let (_, sub_files) = hash_src_tree_files(&dir.join("src"));
        for rel in ["main.rnx", "lib/util.rnx"] {
            let bytes = std::fs::read(dir.join("src").join(rel)).unwrap();
            assert_eq!(file_entry(&sub_files, rel), &entry_digest(rel, &bytes));
        }
        assert_ne!(
            file_entry(&files, "src/main.rnx"),
            file_entry(&sub_files, "main.rnx")
        );
    }

    #[test]
    fn src_tree_files_digest_stays_correct_when_memo_evicts() {
        reset_file_digest_memo();
        let dir = crate::scratch::dir("src-memo-bound");
        std::fs::create_dir_all(dir.join("src")).unwrap();
        for i in 0..10u8 {
            std::fs::write(
                dir.join("src").join(format!("f{i}.rnx")),
                vec![b'a' + i; 1024 * 1024],
            )
            .unwrap();
        }
        let (first_digest, first_files) = hash_src_tree_files(&dir);
        assert_eq!(first_files.len(), 10);
        assert!(file_digest_retained_bytes() <= FILE_DIGEST_MEMO_MAX_BYTES);
        assert!(file_digest_entry_count() <= FILE_DIGEST_MEMO_MAX_ENTRIES);
        let (second_digest, second_files) = hash_src_tree_files(&dir);
        assert_eq!(first_digest, second_digest);
        assert_eq!(first_files, second_files);
        assert!(file_digest_retained_bytes() <= FILE_DIGEST_MEMO_MAX_BYTES);
        assert!(file_digest_entry_count() <= FILE_DIGEST_MEMO_MAX_ENTRIES);
    }

    #[test]
    fn prune_and_clean_roundtrip() {
        let dir = crate::scratch::dir("cache");
        std::fs::write(dir.join("aaa.bin"), b"hello world").unwrap();
        assert_eq!(cache_usage_bytes(&dir), 11);
        assert_eq!(prune_lru(&dir, 100).unwrap(), 0);
        assert_eq!(cache_usage_bytes(&dir), 11);
        assert_eq!(prune_lru(&dir, 6).unwrap(), 11);
        assert_eq!(cache_usage_bytes(&dir), 0);
        std::fs::write(dir.join("ccc.bin"), b"hello").unwrap();
        assert_eq!(clean_dir(&dir).unwrap(), 5);
        assert_eq!(cache_usage_bytes(&dir), 0);
    }

    #[test]
    fn clean_dir_removes_nested_children() {
        let dir = crate::scratch::dir("clean-nested");
        std::fs::write(dir.join("top.bin"), b"12345").unwrap();
        let deep = dir.join("objects").join("a").join("b");
        std::fs::create_dir_all(&deep).unwrap();
        std::fs::write(deep.join("product.bin"), b"1234567").unwrap();
        let deps = dir.join("deps").join("pkg");
        std::fs::create_dir_all(&deps).unwrap();
        std::fs::write(deps.join("notes.txt"), b"abc").unwrap();
        std::fs::create_dir_all(dir.join("empty").join("nested")).unwrap();
        let outside = crate::scratch::dir("clean-outside");
        std::fs::write(outside.join("keep.txt"), b"keep-outside").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::symlink;
            symlink(outside.join("keep.txt"), dir.join("link-to-file")).unwrap();
            symlink(&*outside, dir.join("link-to-dir")).unwrap();
        }
        assert_eq!(clean_dir(&dir).unwrap(), 5 + 7 + 3);
        assert!(dir.is_dir());
        assert!(std::fs::read_dir(&dir).unwrap().next().is_none());
        assert_eq!(
            std::fs::read(outside.join("keep.txt")).unwrap(),
            b"keep-outside"
        );
        assert_eq!(clean_dir(&dir).unwrap(), 0);
    }

    #[test]
    fn clean_dir_missing_dir_is_noop() {
        let dir = crate::scratch::dir("clean-missing");
        assert_eq!(clean_dir(&dir.join("nope")).unwrap(), 0);
    }

    #[test]
    fn nested_bin_files_count_toward_lru() {
        let dir = crate::scratch::dir("cache");
        let deep = dir.join("deps").join("pkg").join("1.0.0").join("tool");
        std::fs::create_dir_all(&deep).unwrap();
        std::fs::write(deep.join("product.bin"), b"1234567").unwrap();
        std::fs::write(dir.join("top.bin"), b"abc").unwrap();
        std::fs::write(dir.join("notes.txt"), b"ignored").unwrap();
        std::fs::create_dir_all(dir.join("empty")).unwrap();
        assert_eq!(cache_usage_bytes(&dir), 10);
        let freed = prune_lru(&dir, 5).unwrap();
        let rest = cache_usage_bytes(&dir);
        assert!(rest <= 5, "usage after prune is {rest}");
        assert_eq!(freed + rest, 10);
    }

    fn timed_file(path: &Path, bytes: &[u8], secs: u64) {
        std::fs::write(path, bytes).unwrap();
        let file = std::fs::File::options().write(true).open(path).unwrap();
        let time = std::time::UNIX_EPOCH + std::time::Duration::from_secs(secs);
        file.set_times(std::fs::FileTimes::new().set_accessed(time).set_modified(time)).unwrap();
    }

    #[test]
    fn global_cache_usage_scan_buckets_by_first_component() {
        let dir = crate::scratch::dir("global-usage-scan");
        let store = dir.join("store").join("pkg");
        let products = dir.join("products");
        let objects = dir.join("objects");
        std::fs::create_dir_all(&store).unwrap();
        std::fs::create_dir_all(&products).unwrap();
        std::fs::create_dir_all(&objects).unwrap();
        std::fs::write(store.join("payload.txt"), b"12345").unwrap();
        std::fs::write(store.join("blob.bin"), b"123").unwrap();
        std::fs::write(products.join("product-a.bin"), b"1234567").unwrap();
        std::fs::write(products.join("other.bin"), b"12").unwrap();
        std::fs::write(objects.join("x.o"), b"1234").unwrap();
        std::fs::write(dir.join("top.bin"), b"1").unwrap();
        let usage = global_cache_usage_scan(&dir);
        assert_eq!(usage.bin_bytes, 3 + 7 + 2 + 1);
        assert_eq!(usage.buckets["store"].all_bytes, 8);
        assert_eq!(usage.buckets["store"].bin_bytes, 3);
        assert_eq!(usage.buckets["products"].product_files, 1);
        assert_eq!(usage.buckets["products"].product_bytes, 7);
        assert_eq!(usage.buckets["objects"].object_bytes, 4);
        assert_eq!(cache_usage_bytes(&dir), usage.bin_bytes);
        assert_eq!(dir_usage_bytes(&store), 8);
    }

    #[cfg(unix)]
    #[test]
    fn dir_and_global_usage_count_hardlinks_once() {
        let dir = crate::scratch::dir("hardlink-usage");
        let bucket = dir.join("bridge-wrappers");
        std::fs::create_dir_all(bucket.join("a")).unwrap();
        std::fs::create_dir_all(bucket.join("b")).unwrap();
        std::fs::write(bucket.join("a").join("blob.bin"), b"1234567890").unwrap();
        std::fs::hard_link(
            bucket.join("a").join("blob.bin"),
            bucket.join("b").join("blob.bin"),
        )
        .unwrap();
        assert_eq!(dir_usage_bytes(&bucket), 10);
        assert_eq!(cache_usage_bytes(&bucket), 10);
        let usage = global_cache_usage_scan(&dir);
        assert_eq!(usage.bin_bytes, 10);
        assert_eq!(usage.buckets["bridge-wrappers"].all_bytes, 10);
    }

    #[test]
    fn project_usage_bytes_includes_build_dir() {
        let root = crate::scratch::dir("project-usage");
        let build = project_cache_dir(root.as_ref()).join("build");
        std::fs::create_dir_all(&build).unwrap();
        std::fs::write(build.join("out.o"), b"1234567").unwrap();
        std::fs::write(project_cache_dir(root.as_ref()).join("x.bin"), b"123").unwrap();
        assert_eq!(project_usage_bytes(root.as_ref()), 10);
        assert_eq!(cache_usage_bytes(&project_cache_dir(root.as_ref())), 3);
    }

    #[test]
    fn dir_usage_bytes_and_tree_timestamp_walk_nested_files() {
        let dir = crate::scratch::dir("tree-usage");
        let nested = dir.join("a").join("b");
        std::fs::create_dir_all(&nested).unwrap();
        timed_file(&nested.join("file"), b"1234", 50);
        timed_file(&dir.join("other"), b"xy", 20);
        assert_eq!(dir_usage_bytes(&dir), 6);
        assert_eq!(tree_timestamp(&dir), std::time::UNIX_EPOCH + std::time::Duration::from_secs(50));
    }

    #[test]
    fn prune_lru_groups_removes_oldest_groups_first() {
        let dir = crate::scratch::dir("group-lru");
        let old = dir.join("old");
        let new = dir.join("new");
        std::fs::create_dir_all(&old).unwrap();
        std::fs::create_dir_all(&new).unwrap();
        timed_file(&old.join("payload"), b"1234567", 10);
        timed_file(&new.join("payload"), b"abc", 20);
        let old_size = dir_usage_bytes(&old);
        let new_size = dir_usage_bytes(&new);
        let groups = vec![
            LruGroup {
                name: "new".to_string(),
                paths: vec![(new.clone(), new_size)],
                last_used: tree_timestamp(&new),
            },
            LruGroup {
                name: "old".to_string(),
                paths: vec![(old.clone(), old_size)],
                last_used: tree_timestamp(&old),
            },
        ];
        let freed = prune_lru_groups(groups, old_size + new_size, new_size);
        assert_eq!(freed, old_size);
        assert!(!old.exists());
        assert!(new.join("payload").is_file());
    }

    #[test]
    fn prune_lru_groups_keeps_groups_excluded_by_the_caller() {
        let dir = crate::scratch::dir("group-lru-keep");
        let pinned = dir.join("pinned");
        std::fs::create_dir_all(&pinned).unwrap();
        timed_file(&pinned.join("payload"), b"12345", 1);
        let bytes = dir_usage_bytes(&pinned);
        assert_eq!(prune_lru_groups(Vec::new(), bytes, 0), 0);
        assert!(pinned.join("payload").is_file());
        let groups = vec![LruGroup {
            name: "pinned".to_string(),
            paths: vec![(pinned.clone(), bytes)],
            last_used: tree_timestamp(&pinned),
        }];
        assert_eq!(prune_lru_groups(groups, bytes, bytes), 0);
        assert!(pinned.join("payload").is_file());
        let groups = vec![LruGroup {
            name: "pinned".to_string(),
            paths: vec![(pinned.clone(), bytes)],
            last_used: tree_timestamp(&pinned),
        }];
        assert_eq!(prune_lru_groups(groups, bytes, 0), bytes);
        assert!(!pinned.exists());
    }

    const GIB: u64 = 1024 * 1024 * 1024;

    #[test]
    fn cache_policy_shares_one_global_budget() {
        let policy = CachePolicy::resolve(
            16 * GIB,
            8 * GIB,
            GIB,
            None,
            Some(100 * GIB),
            Some(200 * GIB),
        );
        assert_eq!(policy.free_floor_bytes, 20 * GIB);
        assert_eq!(policy.effective_global_budget(), 16 * GIB);
        assert_eq!(policy.pool_cap("rust-bridge-target"), 16 * GIB * 30 / 100);
        assert_eq!(policy.pool_cap("products"), 16 * GIB * 8 / 100);
        assert_eq!(policy.pool_cap("store"), 8 * GIB);
        assert_eq!(policy.pool_cap("project"), GIB);
        assert_eq!(
            policy.pool_target("rust-bridge-target"),
            (16 * GIB * 70 / 100) * 30 / 100
        );
        assert!(!policy.needs_gc(policy.high_watermark_bytes));
        assert!(policy.needs_gc(policy.high_watermark_bytes + 1));
        let shared: u64 = [
            "rust-bridge-target",
            "bridge-wrappers",
            "bridge-surfaces",
            "bridge-builds",
            "products",
            "objects",
            "registry",
            "artifacts",
            "other",
        ]
        .iter()
        .map(|pool| policy.pool_cap(pool))
        .sum();
        assert!(shared <= 16 * GIB && shared > 16 * GIB - 100);
    }

    #[test]
    fn cache_policy_clamps_below_free_floor() {
        let policy = CachePolicy::resolve(
            16 * GIB,
            8 * GIB,
            GIB,
            None,
            Some(25 * GIB),
            Some(200 * GIB),
        );
        assert_eq!(policy.effective_global_budget(), 5 * GIB);
        assert_eq!(policy.pool_cap("rust-bridge-target"), 5 * GIB * 30 / 100);
        assert!(!policy.under_free_floor());
        let emergency = CachePolicy::resolve(
            16 * GIB,
            8 * GIB,
            GIB,
            None,
            Some(5 * GIB),
            Some(200 * GIB),
        );
        assert!(emergency.under_free_floor());
        assert_eq!(emergency.effective_global_budget(), 0);
        assert!(emergency.needs_gc(0));
        assert_eq!(emergency.pool_cap("products"), MIN_POOL_CAP_BYTES);
        let override_floor = CachePolicy::resolve(
            16 * GIB,
            8 * GIB,
            GIB,
            Some(3 * GIB),
            Some(4 * GIB),
            Some(200 * GIB),
        );
        assert_eq!(override_floor.effective_global_budget(), GIB);
    }

    #[test]
    fn cache_bytes_parse_accepts_plain_and_suffixed_sizes() {
        assert_eq!(parse_cache_bytes("1024"), Some(1024));
        assert_eq!(parse_cache_bytes("2GiB"), Some(2 * GIB));
        assert_eq!(parse_cache_bytes("512MiB"), Some(512 * GIB / 1024));
        assert_eq!(parse_cache_bytes(" 3KiB "), Some(3072));
        assert_eq!(parse_cache_bytes(""), None);
        assert_eq!(parse_cache_bytes("-1"), None);
        assert_eq!(parse_cache_bytes("12x"), None);
        assert_eq!(parse_cache_bytes("99999999999999999999GiB"), None);
    }

    #[test]
    fn pool_cap_for_dir_uses_the_shared_policy() {
        let (_guard, _dir) = crate::fetch::testkit::isolate_cache("poolcapdir");
        let policy = CachePolicy::resolve(16 * GIB, 8 * GIB, GIB, None, None, None);
        let global = global_cache_dir();
        assert_eq!(
            pool_cap_for_dir(&global.join("products").join("x"), &policy),
            policy.pool_cap("products")
        );
        assert_eq!(
            pool_cap_for_dir(&global.join("rust-bridge-target"), &policy),
            policy.pool_cap("rust-bridge-target")
        );
        assert_eq!(
            pool_cap_for_dir(&global.join("store"), &policy),
            policy.pool_cap("store")
        );
        assert_eq!(
            pool_cap_for_dir(&Path::new("/tmp/example").join(".rnx-cache"), &policy),
            GIB
        );
    }

    fn set_file_times(path: &Path, accessed_secs: u64, modified_secs: u64) {
        let file = std::fs::File::options().write(true).open(path).unwrap();
        let atime = std::time::UNIX_EPOCH + std::time::Duration::from_secs(accessed_secs);
        let mtime = std::time::UNIX_EPOCH + std::time::Duration::from_secs(modified_secs);
        file.set_times(std::fs::FileTimes::new().set_accessed(atime).set_modified(mtime))
            .unwrap();
    }

    fn set_dir_modified(path: &Path, secs: u64) {
        let file = std::fs::File::open(path).unwrap();
        let time = std::time::UNIX_EPOCH + std::time::Duration::from_secs(secs);
        file.set_times(std::fs::FileTimes::new().set_modified(time))
            .unwrap();
    }

    #[test]
    fn activity_touch_overrides_mtime_and_atime_for_prune() {
        let dir = crate::scratch::dir("activity-prune");
        let a = dir.join("a.bin");
        let b = dir.join("b.bin");
        timed_file(&a, b"0123456789", 1000);
        timed_file(&b, b"0123456789", 2000);
        set_file_times(&a, unix_now_secs() + 100_000, 1000);
        let future = unix_now_secs() + 10_000;
        assert!(touch_activity(&dir, "b.bin", 10, future));
        assert!(!touch_activity(&dir, "b.bin", 10, future));
        let index = read_activity_index(&dir);
        assert_eq!(index["b.bin"].last_used_secs, future);
        assert_eq!(index["b.bin"].bytes, 10);
        assert_eq!(prune_lru(&dir, 10).unwrap(), 10);
        assert!(!a.exists());
        assert!(b.is_file());
    }

    #[test]
    fn activity_reconcile_drops_missing_files() {
        let dir = crate::scratch::dir("activity-reconcile");
        std::fs::write(dir.join("a.bin"), b"a").unwrap();
        std::fs::write(dir.join("b.bin"), b"b").unwrap();
        assert!(touch_activity(&dir, "a.bin", 1, 5000));
        assert!(touch_activity(&dir, "b.bin", 1, 5000));
        std::fs::remove_file(dir.join("b.bin")).unwrap();
        assert_eq!(reconcile_activity_index(&dir), 1);
        let keys: Vec<String> = read_activity_index(&dir).into_keys().collect();
        assert_eq!(keys, vec!["a.bin".to_string()]);
        assert_eq!(reconcile_activity_index(&dir), 0);
    }

    #[test]
    fn tree_timestamp_ignores_atime() {
        let dir = crate::scratch::dir("tree-atime");
        let path = dir.join("file");
        std::fs::write(&path, b"data").unwrap();
        set_file_times(&path, 999_999, 50);
        assert_eq!(
            tree_timestamp(&dir),
            std::time::UNIX_EPOCH + std::time::Duration::from_secs(50)
        );
    }

    #[test]
    fn snapshot_fast_path_skips_rescan_until_reconcile_or_ttl() {
        let dir = crate::scratch::dir("snapshot-cache");
        let store = dir.join("store");
        std::fs::create_dir_all(&store).unwrap();
        std::fs::write(store.join("blob.bin"), b"123").unwrap();
        let (first, source, generated) = global_cache_usage_cached(&dir, false, 3600, 1000);
        assert_eq!(source, SnapshotSource::Scan);
        assert_eq!(generated, 1000);
        assert_eq!(first.bin_bytes, 3);
        std::fs::write(store.join("big.bin"), vec![b'x'; 100]).unwrap();
        let (second, source, generated) = global_cache_usage_cached(&dir, false, 3600, 1100);
        assert_eq!(source, SnapshotSource::Snapshot);
        assert_eq!(generated, 1000);
        assert_eq!(second, first);
        let (third, source, _) = global_cache_usage_cached(&dir, true, 3600, 1200);
        assert_eq!(source, SnapshotSource::Scan);
        assert_eq!(third.bin_bytes, 103);
        let (fourth, source, _) = global_cache_usage_cached(&dir, false, 3600, 1200 + 3601);
        assert_eq!(source, SnapshotSource::Scan);
        assert_eq!(fourth.bin_bytes, 103);
    }

    #[test]
    fn project_registry_orphan_sweep_respects_grace_current_and_fresh_cache() {
        let global = crate::scratch::dir("projreg-global");
        let proj_a = crate::scratch::dir("projreg-a");
        let proj_b = crate::scratch::dir("projreg-b");
        let proj_c = crate::scratch::dir("projreg-c");
        for proj in [&proj_a, &proj_b, &proj_c] {
            std::fs::create_dir_all(proj.join(".rnx-cache").join("objects")).unwrap();
            std::fs::write(proj.join(".rnx-cache").join("objects").join("x.bin"), b"12345")
                .unwrap();
        }
        set_dir_modified(&proj_a.join(".rnx-cache"), 1000);
        set_dir_modified(&proj_c.join(".rnx-cache"), 1000);
        assert!(register_project(&global, &proj_a, Some(5), 1000));
        assert!(!register_project(&global, &proj_a, None, 1100));
        assert!(register_project(&global, &proj_b, Some(5), 5000));
        assert!(register_project(&global, &proj_c, Some(5), 1000));
        let roots: Vec<PathBuf> = read_project_registry(&global)
            .iter()
            .map(|r| r.root.clone())
            .collect();
        assert_eq!(roots.len(), 3);
        assert!(roots.windows(2).all(|w| w[0] < w[1]));
        let candidates = orphaned_project_caches(&global, 5000, 100, Some(&proj_c));
        assert_eq!(candidates.len(), 1);
        assert_eq!(candidates[0].record.root, proj_a.to_path_buf());
        let listed = prune_orphaned_project_caches(&global, 5000, 100, Some(&proj_c), true);
        assert_eq!(listed.len(), 1);
        assert!(proj_a.join(".rnx-cache").is_dir());
        let removed = prune_orphaned_project_caches(&global, 5000, 100, Some(&proj_c), false);
        assert_eq!(removed.len(), 1);
        assert!(!proj_a.join(".rnx-cache").exists());
        assert!(proj_b.join(".rnx-cache").is_dir());
        assert!(proj_c.join(".rnx-cache").is_dir());
        assert_eq!(read_project_registry(&global).len(), 2);
    }

    fn small_auto_gc_policy(_now_secs: u64) -> CachePolicy {
        let mut policy = CachePolicy::resolve(10 * 1024 * 1024, 1024 * 1024, 1024 * 1024, None, None, None);
        policy.snapshot_ttl_secs = 3600;
        policy.project_grace_secs = 100;
        policy
    }

    fn auto_gc_usage(products_bytes: u64, objects_bytes: u64) -> GlobalCacheUsage {
        let mut usage = GlobalCacheUsage {
            bin_bytes: products_bytes,
            buckets: std::collections::BTreeMap::new(),
        };
        usage.buckets.insert(
            crate::products::PRODUCTS_DIR.to_string(),
            CacheBucketUsage {
                all_bytes: products_bytes,
                bin_bytes: products_bytes,
                product_bytes: products_bytes,
                product_files: 40,
                ..Default::default()
            },
        );
        usage.buckets.insert(
            crate::products::GLOBAL_OBJECTS_DIR.to_string(),
            CacheBucketUsage {
                all_bytes: objects_bytes,
                object_bytes: objects_bytes,
                ..Default::default()
            },
        );
        usage
    }

    #[test]
    fn auto_gc_disabled_and_no_snapshot_skip_without_touching_files() {
        let global = crate::scratch::dir("autogc-skip-global");
        let products = global.join(crate::products::PRODUCTS_DIR);
        std::fs::create_dir_all(&products).unwrap();
        let now = unix_now_secs();
        let old = products.join("product-old.bin");
        timed_file(&old, &vec![b'x'; 1024 * 1024], now - 7200);
        let mut policy = small_auto_gc_policy(now);
        policy.auto_gc_enabled = false;
        let outcome = opportunistic_auto_gc(&global, &policy, &[], now);
        assert_eq!(outcome.skip, Some(AutoGcSkip::Disabled));
        assert!(!outcome.ran);
        assert!(old.is_file());
        policy.auto_gc_enabled = true;
        let outcome = opportunistic_auto_gc(&global, &policy, &[], now);
        assert_eq!(outcome.skip, Some(AutoGcSkip::NoSnapshot));
        assert!(!outcome.ran);
        assert!(old.is_file());
        assert!(!snapshot_path(&global).exists());
        assert!(!global.join("index").join("auto-gc.lock").exists());
    }

    #[test]
    fn auto_gc_under_watermark_skips() {
        let global = crate::scratch::dir("autogc-under-global");
        let products = global.join(crate::products::PRODUCTS_DIR);
        std::fs::create_dir_all(&products).unwrap();
        let now = unix_now_secs();
        let old = products.join("product-old.bin");
        timed_file(&old, &vec![b'x'; 1024], now - 7200);
        assert!(write_snapshot(&global, &auto_gc_usage(1024, 0), now));
        let policy = small_auto_gc_policy(now);
        let outcome = opportunistic_auto_gc(&global, &policy, &[], now);
        assert_eq!(outcome.skip, Some(AutoGcSkip::UnderWatermark));
        assert!(old.is_file());
    }

    #[test]
    fn auto_gc_sweeps_old_files_bounded_and_adjusts_snapshot() {
        let global = crate::scratch::dir("autogc-sweep-global");
        let now = unix_now_secs();
        let products = global.join(crate::products::PRODUCTS_DIR);
        let objects = global.join(crate::products::GLOBAL_OBJECTS_DIR);
        std::fs::create_dir_all(&products).unwrap();
        std::fs::create_dir_all(&objects).unwrap();
        for i in 0..40 {
            let path = products.join(format!("product-{i:02}.bin"));
            timed_file(&path, &vec![b'x'; 1024 * 1024], now - 7200 - i);
        }
        let fresh = products.join("product-fresh.bin");
        timed_file(&fresh, &vec![b'y'; 1024 * 1024], now);
        for i in 0..10 {
            timed_file(
                &objects.join(format!("old-{i}.o")),
                &vec![b'z'; 256 * 1024],
                now - 7200 - i,
            );
        }
        assert!(write_snapshot(
            &global,
            &auto_gc_usage(41 * 1024 * 1024, 10 * 256 * 1024),
            now
        ));
        let orphan = crate::scratch::dir("autogc-orphan");
        let current = crate::scratch::dir("autogc-current");
        for proj in [&orphan, &current] {
            std::fs::create_dir_all(proj.join(".rnx-cache").join("objects")).unwrap();
            std::fs::write(
                proj.join(".rnx-cache").join("objects").join("x.bin"),
                b"12345",
            )
            .unwrap();
            set_dir_modified(&proj.join(".rnx-cache"), now - 5000);
        }
        assert!(register_project(&global, &orphan, Some(5), now - 5000));
        assert!(register_project(&global, &current, Some(5), now - 5000));
        let policy = small_auto_gc_policy(now);
        let outcome = opportunistic_auto_gc(
            &global,
            &policy,
            &[current.to_path_buf()],
            now,
        );
        assert!(outcome.ran, "{outcome:?}");
        assert_eq!(outcome.skip, None);
        assert_eq!(outcome.deleted_files, 32 + 8);
        assert_eq!(outcome.freed_bytes, 32 * 1024 * 1024 + 8 * 256 * 1024);
        assert_eq!(outcome.removed_projects, 1);
        assert!(!orphan.join(".rnx-cache").exists());
        assert!(current.join(".rnx-cache").is_dir());
        assert!(fresh.is_file());
        let remaining: Vec<PathBuf> = std::fs::read_dir(&products)
            .unwrap()
            .flatten()
            .map(|entry| entry.path())
            .collect();
        assert_eq!(remaining.len(), 9);
        let snapshot = read_snapshot(&global).expect("snapshot adjusted");
        assert_eq!(snapshot.generated_at_secs, now);
        let bucket = &snapshot.usage.buckets[crate::products::PRODUCTS_DIR];
        assert_eq!(bucket.all_bytes, 41 * 1024 * 1024 - 32 * 1024 * 1024);
        assert_eq!(
            snapshot.usage.buckets[crate::products::GLOBAL_OBJECTS_DIR].object_bytes,
            2 * 256 * 1024
        );
    }

    #[test]
    fn auto_gc_grace_protects_recent_files() {
        let global = crate::scratch::dir("autogc-grace-global");
        let now = unix_now_secs();
        let products = global.join(crate::products::PRODUCTS_DIR);
        std::fs::create_dir_all(&products).unwrap();
        timed_file(&products.join("product-old.bin"), &vec![b'x'; 1024 * 1024], now - 7200);
        let fresh = products.join("product-fresh.bin");
        timed_file(&fresh, &vec![b'y'; 1024 * 1024], now);
        assert!(write_snapshot(
            &global,
            &auto_gc_usage(20 * 1024 * 1024, 0),
            now
        ));
        let policy = small_auto_gc_policy(now);
        let outcome = opportunistic_auto_gc(&global, &policy, &[], now);
        assert!(outcome.ran, "{outcome:?}");
        assert_eq!(outcome.deleted_files, 1);
        assert!(fresh.is_file());
    }

    #[test]
    fn auto_gc_stale_snapshot_still_sweeps_under_free_floor() {
        let global = crate::scratch::dir("autogc-floor-global");
        let now = unix_now_secs();
        let products = global.join(crate::products::PRODUCTS_DIR);
        std::fs::create_dir_all(&products).unwrap();
        let blob = vec![b'x'; 32 * 1024 * 1024];
        for i in 0..3 {
            timed_file(
                &products.join(format!("product-old-{i}.bin")),
                &blob,
                now - 7200 - i,
            );
        }
        let old = products.join("product-old-2.bin");
        assert!(write_snapshot(&global, &auto_gc_usage(1024, 0), now - 10_000));
        let mut policy = CachePolicy::resolve(
            10 * 1024 * 1024,
            1024 * 1024,
            1024 * 1024,
            Some(10 * 1024 * 1024),
            Some(1024 * 1024),
            Some(100 * 1024 * 1024),
        );
        policy.snapshot_ttl_secs = 3600;
        assert!(policy.under_free_floor());
        let outcome = opportunistic_auto_gc(&global, &policy, &[], now);
        assert!(outcome.ran, "{outcome:?}");
        assert_eq!(outcome.deleted_files, 1);
        assert!(!old.exists());
    }

    #[cfg(unix)]
    #[test]
    fn auto_gc_skips_when_lock_is_contended() {
        let global = crate::scratch::dir("autogc-lock-global");
        let now = unix_now_secs();
        let products = global.join(crate::products::PRODUCTS_DIR);
        std::fs::create_dir_all(&products).unwrap();
        let old = products.join("product-old.bin");
        timed_file(&old, &vec![b'x'; 1024 * 1024], now - 7200);
        assert!(write_snapshot(
            &global,
            &auto_gc_usage(20 * 1024 * 1024, 0),
            now
        ));
        let held = AutoGcLock::try_acquire(&global).expect("lock acquired");
        let policy = small_auto_gc_policy(now);
        let outcome = opportunistic_auto_gc(&global, &policy, &[], now);
        assert_eq!(outcome.skip, Some(AutoGcSkip::Contended));
        assert!(old.is_file());
        drop(held);
        assert!(AutoGcLock::try_acquire(&global).is_some());
    }

    #[test]
    fn prune_lru_bounded_caps_deletions() {
        let dir = crate::scratch::dir("bounded-prune");
        let now = unix_now_secs();
        for i in 0..5u64 {
            timed_file(
                &dir.join(format!("f{i}.bin")),
                &vec![b'x'; 100],
                now - 7200 - i,
            );
        }
        let outcome = prune_lru_bounded(&dir, 0, 3600, 2, 10_000, now);
        assert_eq!(outcome.deleted_files, 2);
        assert_eq!(outcome.freed_bytes, 200);
        assert_eq!(outcome.examined_files, 5);
        let fresh = dir.join("fresh.bin");
        timed_file(&fresh, &vec![b'y'; 100], now);
        let outcome = prune_lru_bounded(&dir, 0, 3600, 10, 10_000, now);
        assert_eq!(outcome.deleted_files, 3);
        assert!(fresh.is_file());
    }

    #[test]
    fn register_project_root_skips_temp_and_global_roots() {
        let global = crate::scratch::dir("regroot-global");
        let temp_root = std::env::temp_dir().join("rnx-test-registered-project");
        assert!(!register_project_root(&global, &temp_root, None, 1000));
        assert!(read_project_registry(&global).is_empty());
        let inside = global.join("project-inside");
        assert!(!register_project_root(&global, &inside, None, 1000));
        let real = Path::new("/home/someone/example-project");
        assert!(register_project_root(&global, real, None, 1000));
        assert!(!register_project_root(&global, real, None, 1100));
        let records = read_project_registry(&global);
        assert_eq!(records.len(), 1);
        assert_eq!(records[0].root, real);
    }
}
