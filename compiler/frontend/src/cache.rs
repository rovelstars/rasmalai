use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};

pub const PROJECT_CACHE_DIR: &str = ".rnx-cache";
pub const DEFAULT_RETENTION_BYTES: u64 = 2 * 1024 * 1024 * 1024;

pub fn filesystem_free_bytes(dir: &Path) -> Option<u64> {
    #[cfg(unix)]
    {
        let anchor = if dir.is_file() {
            dir.parent().unwrap_or_else(|| Path::new("."))
        } else {
            dir
        };
        let cstr = std::ffi::CString::new(anchor.as_os_str().as_encoded_bytes()).ok()?;
        let mut stat: libc::statvfs = unsafe { std::mem::zeroed() };
        if unsafe { libc::statvfs(cstr.as_ptr(), &mut stat) } != 0 {
            return None;
        }
        (stat.f_bavail as u64).checked_mul(stat.f_frsize as u64)
    }
    #[cfg(not(unix))]
    {
        let _ = dir;
        None
    }
}

pub fn effective_cap(dir: &Path, requested: Option<u64>) -> u64 {
    let base = requested.unwrap_or(DEFAULT_RETENTION_BYTES);
    match filesystem_free_bytes(dir) {
        Some(free) => base.min(free / 10).max(64 * 1024 * 1024),
        None => base,
    }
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
    vec![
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
            crate::config::resolve::current().fingerprint()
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

fn file_digest_memo() -> &'static std::sync::Mutex<
    std::collections::BTreeMap<(PathBuf, u64, std::time::SystemTime), (Vec<u8>, std::sync::Arc<[u8]>)>,
> {
    static MEMO: std::sync::OnceLock<
        std::sync::Mutex<
            std::collections::BTreeMap<
                (PathBuf, u64, std::time::SystemTime),
                (Vec<u8>, std::sync::Arc<[u8]>),
            >,
        >,
    > = std::sync::OnceLock::new();
    MEMO.get_or_init(|| std::sync::Mutex::new(std::collections::BTreeMap::new()))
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
                .and_then(|memo| memo.get(k).cloned())
        });
        let (digest, bytes): (Vec<u8>, std::sync::Arc<[u8]>) = match cached {
            Some(v) => v,
            None => {
                let raw = std::fs::read(&path).unwrap_or_default();
                let rel_bytes = rel.as_bytes();
                let mut entry = Sha256::new();
                entry.update(&(rel_bytes.len() as u64).to_le_bytes());
                entry.update(rel_bytes);
                entry.update(&(raw.len() as u64).to_le_bytes());
                entry.update(&raw);
                let digest = entry.finalize().to_vec();
                let bytes: std::sync::Arc<[u8]> = raw.into();
                if let Some(k) = &key {
                    if let Ok(mut memo) = file_digest_memo().lock() {
                        memo.insert(k.clone(), (digest.clone(), bytes.clone()));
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
    let mut files = Vec::new();
    walk_bin_files(dir, &mut files);
    let mut total = 0;
    for path in files {
        total += std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
    }
    total
}

pub fn prune_lru(dir: &Path, keep_bytes: u64) -> std::io::Result<u64> {
    let mut paths = Vec::new();
    walk_bin_files(dir, &mut paths);
    let mut files: Vec<(u64, u64, PathBuf)> = Vec::new();
    for path in paths {
        let meta = match std::fs::metadata(&path) {
            Ok(m) => m,
            Err(_) => continue,
        };
        let age = meta
            .accessed()
            .or_else(|_| meta.modified())
            .ok()
            .and_then(|t| t.elapsed().ok())
            .map(|d| d.as_secs())
            .unwrap_or(0);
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

fn collect_tree_files(dir: &Path, out: &mut Vec<PathBuf>) {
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
            collect_tree_files(&path, out);
        } else if meta.file_type().is_file() {
            out.push(path);
        }
    }
}

pub fn dir_usage_bytes(dir: &Path) -> u64 {
    let mut files = Vec::new();
    collect_tree_files(dir, &mut files);
    files
        .iter()
        .map(|path| std::fs::metadata(path).map(|m| m.len()).unwrap_or(0))
        .sum()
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
            && let Ok(time) = meta.accessed().or_else(|_| meta.modified())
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
    ordered.sort_by(|a, b| a.last_used.cmp(&b.last_used).then_with(|| a.name.cmp(&b.name)));
    let mut remaining = total_bytes;
    let mut freed = 0;
    for group in ordered {
        if remaining <= keep_bytes {
            break;
        }
        let mut group_freed = 0;
        for (path, bytes) in group.paths {
            let meta = match std::fs::symlink_metadata(&path) {
                Ok(m) => m,
                Err(_) => continue,
            };
            let removed = if meta.file_type().is_dir() {
                std::fs::remove_dir_all(&path)
            } else {
                std::fs::remove_file(&path)
            };
            if removed.is_ok() {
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
    for entry in entries.flatten() {
        let path = entry.path();
        if !path.is_file() {
            continue;
        }
        let len = entry.metadata().map(|m| m.len()).unwrap_or(0);
        if std::fs::remove_file(&path).is_ok() {
            freed += len;
        }
    }
    Ok(freed)
}

#[cfg(test)]
mod tests {
    use super::*;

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
}
