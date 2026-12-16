use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

#[cfg(unix)]
use crate::lock_file::try_lock_file;

pub use crate::atomic_write::write_text_atomic;
pub use crate::bridge_epoch::{
    BRIDGE_EPOCH_MARKER, BRIDGE_LEASE_GRACE_SECS, BRIDGE_PRUNE_STATE_FILE,
    BRIDGE_PRUNE_STATE_TTL_SECS, BridgePruneState, bridge_epoch_marker, bridge_epoch_root,
    bridge_prune_state_fresh, bridge_prune_state_path, next_bridge_epoch_name,
    plan_dead_bridge_epochs, read_bridge_epoch, read_bridge_prune_state,
    rotate_bridge_epoch_under_lock, valid_epoch_name, write_bridge_prune_state,
};
pub use crate::lease::{
    LEASE_DEFAULT_TTL_SECS, LeaseGuard, ProcessLeaseRegistry, collect_lease_keys,
    collect_lease_keys_excluding_own_process, lease_dir, lease_key, lease_keys, write_lease_file,
};
pub use crate::lock_file::{LockFd, acquire_blocking_lock_file};

pub const GC_TRASH_DIR: &str = ".trash";
pub const DEFAULT_KEEP_PER_PACKAGE: usize = 2;
pub const DEFAULT_CARGO_GC_GRACE_SECS: u64 = 24 * 60 * 60;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GcOptions {
    pub keep_per_package: usize,
    pub grace_secs: u64,
    pub now_secs: u64,
    pub protected_names: BTreeSet<String>,
    pub protected_paths: Vec<PathBuf>,
    pub expired_groups: BTreeSet<String>,
}

impl GcOptions {
    pub fn new(now_secs: u64) -> Self {
        Self {
            keep_per_package: DEFAULT_KEEP_PER_PACKAGE,
            grace_secs: DEFAULT_CARGO_GC_GRACE_SECS,
            now_secs,
            protected_names: BTreeSet::new(),
            protected_paths: Vec::new(),
            expired_groups: BTreeSet::new(),
        }
    }
}

impl Default for GcOptions {
    fn default() -> Self {
        Self::new(crate::cache::unix_now_secs())
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GcCandidate {
    pub path: PathBuf,
    pub group: String,
    pub bytes: u64,
    pub newest_secs: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GcPlan {
    pub root: PathBuf,
    pub candidates: Vec<GcCandidate>,
    pub candidate_bytes: u64,
    pub scanned_bytes: u64,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct GcReport {
    pub candidate_count: usize,
    pub candidate_bytes: u64,
    pub scanned_bytes: u64,
    pub removed_count: usize,
    pub freed_bytes: u64,
    pub failed_count: usize,
    pub dry_run: bool,
}

fn secs_of(time: std::time::SystemTime) -> u64 {
    time.duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

pub(crate) fn read_dir_sorted(dir: &Path) -> Vec<PathBuf> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut paths: Vec<PathBuf> = entries.flatten().map(|entry| entry.path()).collect();
    paths.sort();
    paths
}

pub(crate) fn is_real_dir(path: &Path) -> bool {
    std::fs::symlink_metadata(path)
        .map(|meta| meta.is_dir() && !meta.file_type().is_symlink())
        .unwrap_or(false)
}

pub(crate) fn tree_stats(path: &Path) -> (u64, u64) {
    let mut total = 0u64;
    let mut newest = 0u64;
    let mut seen: BTreeSet<(u64, u64)> = BTreeSet::new();
    let mut stack = vec![path.to_path_buf()];
    while let Some(cur) = stack.pop() {
        let Ok(meta) = std::fs::symlink_metadata(&cur) else {
            continue;
        };
        if meta.file_type().is_symlink() {
            continue;
        }
        if meta.is_file() {
            newest = newest.max(secs_of(meta.modified().unwrap_or(std::time::SystemTime::UNIX_EPOCH)));
        }
        if meta.is_dir() {
            for child in read_dir_sorted(&cur) {
                stack.push(child);
            }
        } else if meta.is_file()
            && count_tree_inode_once(&mut seen, &meta)
        {
            total += meta.len();
        }
    }
    (total, newest)
}

#[cfg(unix)]
fn count_tree_inode_once(seen: &mut BTreeSet<(u64, u64)>, meta: &std::fs::Metadata) -> bool {
    use std::os::unix::fs::MetadataExt;
    if meta.nlink() <= 1 {
        return true;
    }
    seen.insert((meta.dev(), meta.ino()))
}

#[cfg(not(unix))]
fn count_tree_inode_once(_seen: &mut BTreeSet<(u64, u64)>, _meta: &std::fs::Metadata) -> bool {
    true
}

pub(crate) fn is_protected(path: &Path, root: &Path, opts: &GcOptions) -> bool {
    for protected in &opts.protected_paths {
        if path == protected || path.starts_with(protected) {
            return true;
        }
    }
    let rel = path.strip_prefix(root).unwrap_or(path);
    rel.components().any(|component| {
        component
            .as_os_str()
            .to_str()
            .is_some_and(|name| opts.protected_names.contains(name))
    })
}

fn incremental_group(name: &str) -> String {
    match name.rsplit_once('-') {
        Some((prefix, suffix))
            if !prefix.is_empty()
                && suffix.len() >= 6
                && suffix.bytes().all(|b| b.is_ascii_alphanumeric()) =>
        {
            prefix.to_string()
        }
        _ => name.to_string(),
    }
}

fn finish_plan(root: PathBuf, mut groups: BTreeMap<String, Vec<GcCandidate>>, opts: &GcOptions) -> GcPlan {
    let mut candidates: Vec<GcCandidate> = Vec::new();
    let mut scanned_bytes = 0u64;
    for (group, entries) in groups.iter_mut() {
        for entry in entries.iter() {
            scanned_bytes = scanned_bytes.saturating_add(entry.bytes);
        }
        entries.sort_by(|a, b| b.newest_secs.cmp(&a.newest_secs).then_with(|| a.path.cmp(&b.path)));
        let keep = if opts.expired_groups.contains(group) {
            0
        } else {
            opts.keep_per_package
        };
        for (rank, entry) in entries.iter().enumerate() {
            if rank < keep {
                continue;
            }
            if opts.now_secs.saturating_sub(entry.newest_secs) <= opts.grace_secs {
                continue;
            }
            candidates.push(entry.clone());
        }
    }
    candidates.sort_by(|a, b| a.path.cmp(&b.path).then_with(|| a.group.cmp(&b.group)));
    let candidate_bytes = candidates.iter().fold(0u64, |acc, c| acc.saturating_add(c.bytes));
    GcPlan {
        root,
        candidates,
        candidate_bytes,
        scanned_bytes,
    }
}

pub fn plan_cargo_gc(profile_dir: &Path, opts: &GcOptions) -> GcPlan {
    let mut groups: BTreeMap<String, Vec<GcCandidate>> = BTreeMap::new();
    let build_root = profile_dir.join("build");
    for pkg_path in read_dir_sorted(&build_root) {
        if !is_real_dir(&pkg_path) {
            continue;
        }
        let Some(pkg) = pkg_path.file_name().map(|n| n.to_string_lossy().into_owned()) else {
            continue;
        };
        for hash_path in read_dir_sorted(&pkg_path) {
            if !is_real_dir(&hash_path) || is_protected(&hash_path, profile_dir, opts) {
                if is_real_dir(&hash_path) {
                    let (bytes, newest_secs) = tree_stats(&hash_path);
                    groups.entry(pkg.clone()).or_default().push(GcCandidate {
                        path: hash_path,
                        group: pkg.clone(),
                        bytes,
                        newest_secs,
                    });
                }
                continue;
            }
            let (bytes, newest_secs) = tree_stats(&hash_path);
            groups.entry(pkg.clone()).or_default().push(GcCandidate {
                path: hash_path,
                group: pkg.clone(),
                bytes,
                newest_secs,
            });
        }
    }
    let incremental_root = profile_dir.join("incremental");
    for entry_path in read_dir_sorted(&incremental_root) {
        if !is_real_dir(&entry_path) {
            continue;
        }
        let Some(name) = entry_path.file_name().map(|n| n.to_string_lossy().into_owned()) else {
            continue;
        };
        let group = incremental_group(&name);
        let (bytes, newest_secs) = tree_stats(&entry_path);
        if is_protected(&entry_path, profile_dir, opts) {
            groups.entry(group.clone()).or_default().push(GcCandidate {
                path: entry_path,
                group: group.clone(),
                bytes,
                newest_secs,
            });
            continue;
        }
        groups.entry(group).or_default().push(GcCandidate {
            path: entry_path,
            group: incremental_group(&name),
            bytes,
            newest_secs,
        });
    }
    let mut plan = finish_plan(profile_dir.to_path_buf(), groups, opts);
    plan.candidates
        .retain(|candidate| !is_protected(&candidate.path, profile_dir, opts));
    plan.candidate_bytes = plan.candidates.iter().fold(0u64, |acc, c| acc.saturating_add(c.bytes));
    plan
}

fn sanitize_tag(name: &str) -> String {
    let tag: String = name
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' || c == '.' {
                c
            } else {
                '-'
            }
        })
        .take(120)
        .collect();
    if tag.is_empty() { "entry".to_string() } else { tag }
}

static TRASH_COUNTER: AtomicU64 = AtomicU64::new(0);

pub fn remove_path_via_trash(path: &Path, trash_dir: &Path) -> bool {
    let Ok(meta) = std::fs::symlink_metadata(path) else {
        return false;
    };
    if std::fs::create_dir_all(trash_dir).is_err() {
        return false;
    }
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| "entry".to_string());
    for _ in 0..16 {
        let seq = TRASH_COUNTER.fetch_add(1, Ordering::Relaxed);
        let staged = trash_dir.join(format!("{}-{}-{}", std::process::id(), seq, sanitize_tag(&name)));
        if std::fs::symlink_metadata(&staged).is_ok() {
            continue;
        }
        if std::fs::rename(path, &staged).is_err() {
            return false;
        }
        let removed = if meta.is_dir() && !meta.file_type().is_symlink() {
            std::fs::remove_dir_all(&staged)
        } else {
            std::fs::remove_file(&staged)
        };
        return removed.is_ok();
    }
    false
}

fn remove_via_trash(path: &Path, trash_dir: &Path, tag: &str) -> bool {
    if !is_real_dir(path) {
        return false;
    }
    if std::fs::create_dir_all(trash_dir).is_err() {
        return false;
    }
    let mut staged = trash_dir.join(tag);
    if staged.exists() {
        staged = trash_dir.join(format!("{tag}-{}", std::process::id()));
        if staged.exists() {
            return false;
        }
    }
    if std::fs::rename(path, &staged).is_err() {
        return false;
    }
    if std::fs::remove_dir_all(&staged).is_err() {
        return false;
    }
    true
}

pub fn apply_gc_plan(plan: &GcPlan, dry_run: bool) -> GcReport {
    let mut report = GcReport {
        candidate_count: plan.candidates.len(),
        candidate_bytes: plan.candidate_bytes,
        scanned_bytes: plan.scanned_bytes,
        removed_count: 0,
        freed_bytes: 0,
        failed_count: 0,
        dry_run,
    };
    if dry_run {
        return report;
    }
    let trash_dir = plan.root.join(GC_TRASH_DIR);
    for (index, candidate) in plan.candidates.iter().enumerate() {
        let name = candidate
            .path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| "entry".to_string());
        let tag = format!("{:04}-{}", index, sanitize_tag(&name));
        if remove_via_trash(&candidate.path, &trash_dir, &tag) {
            report.removed_count += 1;
            report.freed_bytes = report.freed_bytes.saturating_add(candidate.bytes);
        } else {
            report.failed_count += 1;
        }
    }
    report
}

pub fn gc_cargo_profile_under_lock(profile_dir: &Path, opts: &GcOptions, dry_run: bool) -> GcReport {
    let plan = plan_cargo_gc(profile_dir, opts);
    apply_gc_plan(&plan, dry_run)
}

pub fn gc_cargo_profile_with_lock_file(
    profile_dir: &Path,
    lock_path: &Path,
    opts: &GcOptions,
    dry_run: bool,
) -> Option<GcReport> {
    #[cfg(unix)]
    {
        let _guard = try_lock_file(lock_path)?;
        Some(gc_cargo_profile_under_lock(profile_dir, opts, dry_run))
    }
    #[cfg(not(unix))]
    {
        let _ = (profile_dir, lock_path, opts, dry_run);
        None
    }
}

fn has_cargo_gc_subtree(dir: &Path) -> bool {
    is_real_dir(&dir.join("build")) || is_real_dir(&dir.join("incremental"))
}

pub fn cargo_profile_dirs(target_root: &Path) -> Vec<PathBuf> {
    let mut out: BTreeSet<PathBuf> = BTreeSet::new();
    if is_real_dir(target_root) && has_cargo_gc_subtree(target_root) {
        out.insert(target_root.to_path_buf());
    }
    for outer in read_dir_sorted(target_root) {
        if !is_real_dir(&outer) {
            continue;
        }
        if has_cargo_gc_subtree(&outer) {
            out.insert(outer.clone());
        }
        for sub in read_dir_sorted(&outer) {
            if is_real_dir(&sub) && has_cargo_gc_subtree(&sub) {
                out.insert(sub);
            }
        }
    }
    out.into_iter().collect()
}

pub fn cargo_target_lock_path(target_root: &Path) -> PathBuf {
    target_root.join(".cargo-lock")
}

pub fn gc_cargo_target_with_lock_file(
    target_root: &Path,
    lock_path: &Path,
    opts: &GcOptions,
    dry_run: bool,
) -> Option<GcReport> {
    #[cfg(unix)]
    {
        let _guard = try_lock_file(lock_path)?;
        let mut report = GcReport {
            dry_run,
            ..Default::default()
        };
        for profile in cargo_profile_dirs(target_root) {
            let plan = plan_cargo_gc(&profile, opts);
            let part = apply_gc_plan(&plan, dry_run);
            report.scanned_bytes = report.scanned_bytes.saturating_add(part.scanned_bytes);
            report.candidate_count = report.candidate_count.saturating_add(part.candidate_count);
            report.candidate_bytes = report.candidate_bytes.saturating_add(part.candidate_bytes);
            report.removed_count = report.removed_count.saturating_add(part.removed_count);
            report.freed_bytes = report.freed_bytes.saturating_add(part.freed_bytes);
            report.failed_count = report.failed_count.saturating_add(part.failed_count);
            if !dry_run {
                let swept = sweep_trash(&profile);
                report.removed_count = report.removed_count.saturating_add(swept.removed_count);
                report.freed_bytes = report.freed_bytes.saturating_add(swept.freed_bytes);
                report.failed_count = report.failed_count.saturating_add(swept.failed_count);
            }
        }
        Some(report)
    }
    #[cfg(not(unix))]
    {
        let _ = (target_root, lock_path, opts, dry_run);
        None
    }
}

pub fn sweep_trash(root: &Path) -> GcReport {
    let trash_dir = root.join(GC_TRASH_DIR);
    let mut report = GcReport::default();
    for path in read_dir_sorted(&trash_dir) {
        let Ok(meta) = std::fs::symlink_metadata(&path) else {
            continue;
        };
        report.candidate_count += 1;
        if meta.file_type().is_symlink() {
            if std::fs::remove_file(&path).is_ok() {
                report.removed_count += 1;
            } else {
                report.failed_count += 1;
            }
            continue;
        }
        let (bytes, _newest) = if meta.is_dir() { tree_stats(&path) } else { (meta.len(), 0) };
        report.candidate_bytes = report.candidate_bytes.saturating_add(bytes);
        let removed = if meta.is_dir() {
            std::fs::remove_dir_all(&path)
        } else {
            std::fs::remove_file(&path)
        };
        if removed.is_ok() {
            report.removed_count += 1;
            report.freed_bytes = report.freed_bytes.saturating_add(bytes);
        } else {
            report.failed_count += 1;
        }
    }
    report
}

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(unix)]
    use crate::lock_file::try_lock_file;

    fn timed_file(path: &Path, bytes: &[u8], secs: u64) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, bytes).unwrap();
        let file = std::fs::File::options().write(true).open(path).unwrap();
        let time = std::time::UNIX_EPOCH + std::time::Duration::from_secs(secs);
        file.set_times(std::fs::FileTimes::new().set_accessed(time).set_modified(time)).unwrap();
    }

    fn opts(now_secs: u64) -> GcOptions {
        let mut opts = GcOptions::new(now_secs);
        opts.keep_per_package = 2;
        opts.grace_secs = 1000;
        opts
    }

    fn cargo_fixture(profile: &Path) {
        let now = 100_000u64;
        for (pkg, hash, age) in [
            ("serde", "hash-oldest", 90_000),
            ("serde", "hash-old", 80_000),
            ("serde", "hash-mid", 70_000),
            ("serde", "hash-newest", 10),
            ("serde", "hash-recent-old", 100),
            ("serde", "hash-recent-third", 200),
            ("wgpu", "only-old", 90_000),
        ] {
            timed_file(
                &profile.join("build").join(pkg).join(hash).join("out").join("lib.rlib"),
                b"payload",
                now - age,
            );
        }
        for (name, age) in [("serde-aaaaaa111111", 90_000), ("serde-bbbbbb222222", 80_000), ("serde-cccccc333333", 10)] {
            timed_file(&profile.join("incremental").join(name).join("session.bin"), b"inc", now - age);
        }
    }

    #[test]
    fn cargo_gc_plan_keeps_newest_and_grace_then_removes_whole_hash_dirs() {
        let dir = crate::scratch::dir("cargo-gc-whole");
        let profile = dir.path().join("target").join("x86_64-unknown-linux-gnu").join("debug");
        cargo_fixture(&profile);
        let plan = plan_cargo_gc(&profile, &opts(100_000));
        let planned: Vec<String> = plan
            .candidates
            .iter()
            .map(|c| c.path.file_name().unwrap().to_string_lossy().into_owned())
            .collect();
        assert_eq!(
            planned,
            ["hash-mid", "hash-old", "hash-oldest", "serde-aaaaaa111111", "serde-bbbbbb222222"]
        );
        assert!(plan.candidate_bytes > 0);
        assert_eq!(plan, plan_cargo_gc(&profile, &opts(100_000)));

        let dry = apply_gc_plan(&plan, true);
        assert_eq!(dry.candidate_count, 5);
        assert_eq!(dry.freed_bytes, 0);
        assert!(profile.join("build").join("serde").join("hash-oldest").is_dir());

        let report = apply_gc_plan(&plan, false);
        assert_eq!(report.removed_count, 5);
        assert_eq!(report.freed_bytes, plan.candidate_bytes);
        assert_eq!(report.failed_count, 0);
        assert!(!profile.join("build").join("serde").join("hash-oldest").exists());
        assert!(!profile.join("build").join("serde").join("hash-old").exists());
        assert!(!profile.join("build").join("serde").join("hash-mid").exists());
        assert!(profile.join("build").join("serde").join("hash-newest").join("out").join("lib.rlib").is_file());
        assert!(profile.join("build").join("serde").join("hash-recent-old").join("out").join("lib.rlib").is_file());
        assert!(profile.join("build").join("serde").join("hash-recent-third").join("out").join("lib.rlib").is_file());
        assert!(profile.join("build").join("wgpu").join("only-old").join("out").join("lib.rlib").is_file());
        let trash = profile.join(GC_TRASH_DIR);
        assert!(trash.is_dir());
        assert_eq!(read_dir_sorted(&trash).len(), 0);
    }

    #[test]
    fn cargo_gc_expired_groups_ignore_keep_count() {
        let dir = crate::scratch::dir("cargo-gc-expired");
        let profile = dir.path().join("profile");
        cargo_fixture(&profile);
        let mut expired = opts(100_000);
        expired.expired_groups.insert("wgpu".to_string());
        let plan = plan_cargo_gc(&profile, &expired);
        assert!(plan
            .candidates
            .iter()
            .any(|c| c.path == profile.join("build").join("wgpu").join("only-old")));
    }

    #[test]
    fn cargo_gc_respects_protected_names_and_paths() {
        let dir = crate::scratch::dir("cargo-gc-protected");
        let profile = dir.path().join("profile");
        cargo_fixture(&profile);
        let mut by_name = opts(100_000);
        by_name.protected_names.insert("serde".to_string());
        let plan = plan_cargo_gc(&profile, &by_name);
        assert!(plan.candidates.iter().all(|c| !c.path.components().any(|comp| comp.as_os_str() == "serde")));
        let mut by_path = opts(100_000);
        by_path.protected_paths.push(profile.join("build").join("serde").join("hash-oldest"));
        let plan = plan_cargo_gc(&profile, &by_path);
        assert!(plan.candidates.iter().all(|c| c.path.file_name().unwrap() != "hash-oldest"));
    }

    #[test]
    fn cargo_gc_skips_symlinked_hash_dirs() {
        let dir = crate::scratch::dir("cargo-gc-symlink");
        let profile = dir.path().join("profile");
        let real = dir.path().join("real");
        timed_file(&real.join("payload"), b"x", 1000);
        std::fs::create_dir_all(profile.join("build").join("pkg")).unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink(&real, profile.join("build").join("pkg").join("hash-link")).unwrap();
        if profile.join("build").join("pkg").join("hash-link").exists() {
            let plan = plan_cargo_gc(&profile, &GcOptions::new(100_000_000));
            assert!(plan.candidates.is_empty());
            assert!(real.join("payload").is_file());
        }
    }

    #[test]
    fn sweep_trash_removes_leftover_staged_dirs() {
        let dir = crate::scratch::dir("cargo-gc-trash");
        let root = dir.path().join("profile");
        timed_file(&root.join(GC_TRASH_DIR).join("0000-leftover").join("out.bin"), b"junk", 1000);
        let report = sweep_trash(&root);
        assert_eq!(report.removed_count, 1);
        assert_eq!(report.freed_bytes, 4);
        assert!(!root.join(GC_TRASH_DIR).join("0000-leftover").exists());
    }

    #[cfg(unix)]
    #[test]
    fn cargo_gc_with_lock_file_skips_when_held() {
        let dir = crate::scratch::dir("cargo-gc-lock");
        let profile = dir.path().join("profile");
        cargo_fixture(&profile);
        let lock_path = dir.path().join(".bridge-build.lock");
        std::fs::create_dir_all(&profile).unwrap();
        let held = try_lock_file(&lock_path).unwrap();
        assert!(gc_cargo_profile_with_lock_file(&profile, &lock_path, &opts(100_000), false).is_none());
        assert!(profile.join("build").join("serde").join("hash-oldest").is_dir());
        drop(held);
        let report = gc_cargo_profile_with_lock_file(&profile, &lock_path, &opts(100_000), false).unwrap();
        assert_eq!(report.removed_count, 5);
        assert!(!profile.join("build").join("serde").join("hash-oldest").exists());
    }

    #[test]
    fn cargo_target_gc_discovers_profiles_and_respects_leases_and_lock() {
        let dir = crate::scratch::dir("cargo-target-gc");
        let target = dir.path().join("target");
        let profile = target.join("x86_64-unknown-linux-gnu").join("debug");
        cargo_fixture(&profile);
        assert_eq!(cargo_profile_dirs(&target), vec![profile.clone()]);

        let leases = lease_dir(dir.path());
        assert!(write_lease_file(&leases, "manual", &["wgpu".to_string()], 200_000));
        let mut opts = opts(100_000);
        opts.protected_names = collect_lease_keys(&leases, 100_000);
        opts.expired_groups.insert("wgpu".to_string());
        let lock_path = cargo_target_lock_path(&target);
        let dry = gc_cargo_target_with_lock_file(&target, &lock_path, &opts, true).unwrap();
        assert!(dry.dry_run);
        assert_eq!(dry.candidate_count, 5);
        assert_eq!(dry.removed_count, 0);
        assert!(dry.scanned_bytes >= dry.candidate_bytes && dry.scanned_bytes > 0);
        assert!(profile.join("build").join("serde").join("hash-oldest").is_dir());

        #[cfg(unix)]
        {
            let held = try_lock_file(&lock_path).unwrap();
            assert!(gc_cargo_target_with_lock_file(&target, &lock_path, &opts, false).is_none());
            assert!(profile.join("build").join("serde").join("hash-oldest").is_dir());
            drop(held);
        }
        let report = gc_cargo_target_with_lock_file(&target, &lock_path, &opts, false).unwrap();
        assert_eq!(report.removed_count, 5);
        assert_eq!(report.freed_bytes, report.candidate_bytes);
        assert!(!profile.join("build").join("serde").join("hash-oldest").exists());
        assert!(!profile.join("incremental").join("serde-aaaaaa111111").exists());
        assert!(profile.join("build").join("serde").join("hash-newest").join("out").join("lib.rlib").is_file());
        assert!(profile.join("build").join("wgpu").join("only-old").join("out").join("lib.rlib").is_file());
        assert_eq!(read_dir_sorted(&profile.join(GC_TRASH_DIR)).len(), 0);
    }

    #[test]
    fn remove_path_via_trash_handles_files_dirs_and_symlinks() {
        let dir = crate::scratch::dir("trash-remove");
        let root = dir.path().join("pool");
        std::fs::create_dir_all(root.join("entry-dir")).unwrap();
        std::fs::write(root.join("entry-dir").join("payload"), b"x").unwrap();
        std::fs::write(root.join("entry-file"), b"y").unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink(root.join("entry-file"), root.join("entry-link")).unwrap();
        let trash = root.join(GC_TRASH_DIR);
        assert!(remove_path_via_trash(&root.join("entry-dir"), &trash));
        assert!(remove_path_via_trash(&root.join("entry-file"), &trash));
        #[cfg(unix)]
        assert!(remove_path_via_trash(&root.join("entry-link"), &trash));
        assert!(!root.join("entry-dir").exists());
        assert!(!root.join("entry-file").exists());
        assert_eq!(read_dir_sorted(&trash).len(), 0);
        assert!(!remove_path_via_trash(&root.join("missing"), &trash));
    }

    #[test]
    fn blocking_lock_file_reacquires_after_drop() {
        let dir = crate::scratch::dir("blocking-lock");
        let path = dir.path().join(".bridge-rustdoc.lock");
        let first = acquire_blocking_lock_file(&path).unwrap();
        drop(first);
        let second = acquire_blocking_lock_file(&path).unwrap();
        drop(second);
        assert!(path.is_file());
    }
}
