#[cfg(unix)]
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use crate::atomic_write::write_text_atomic;
use crate::cache_gc::{
    GcCandidate, GcOptions, GcPlan, is_protected, is_real_dir, read_dir_sorted, tree_stats,
};
#[cfg(unix)]
use crate::lock_file::try_lock_file;

pub const BRIDGE_EPOCH_MARKER: &str = ".bridge-target-epoch";
pub const BRIDGE_PRUNE_STATE_FILE: &str = ".bridge-prune-state";
pub const BRIDGE_LEASE_GRACE_SECS: u64 = 60 * 60;
pub const BRIDGE_PRUNE_STATE_TTL_SECS: u64 = 60 * 60;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BridgePruneState {
    pub checked_secs: u64,
    pub total_bytes: u64,
    pub cap_bytes: u64,
}

pub fn bridge_prune_state_path(target: &Path) -> PathBuf {
    target.join(BRIDGE_PRUNE_STATE_FILE)
}

pub fn read_bridge_prune_state(target: &Path) -> Option<BridgePruneState> {
    let text = std::fs::read_to_string(bridge_prune_state_path(target)).ok()?;
    let mut parts = text.trim().split('\t');
    if parts.next()? != "v1" {
        return None;
    }
    Some(BridgePruneState {
        checked_secs: parts.next()?.parse().ok()?,
        total_bytes: parts.next()?.parse().ok()?,
        cap_bytes: parts.next()?.parse().ok()?,
    })
}

pub fn write_bridge_prune_state(target: &Path, state: &BridgePruneState) -> bool {
    write_text_atomic(
        &bridge_prune_state_path(target),
        &format!("v1\t{}\t{}\t{}\n", state.checked_secs, state.total_bytes, state.cap_bytes),
    )
}

pub fn bridge_prune_state_fresh(target: &Path, now_secs: u64, ttl_secs: u64, cap_bytes: u64) -> bool {
    let Some(state) = read_bridge_prune_state(target) else {
        return false;
    };
    now_secs.saturating_sub(state.checked_secs) <= ttl_secs && state.total_bytes <= cap_bytes
}

pub fn bridge_epoch_marker(base: &Path) -> PathBuf {
    base.join(BRIDGE_EPOCH_MARKER)
}

fn epoch_num(name: &str) -> Option<u64> {
    let suffix = name.strip_prefix("epoch-")?;
    if suffix.is_empty() || !suffix.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    suffix.parse().ok()
}

pub fn valid_epoch_name(name: &str) -> bool {
    epoch_num(name).is_some()
}

pub fn read_bridge_epoch(base: &Path) -> Option<String> {
    let text = std::fs::read_to_string(bridge_epoch_marker(base)).ok()?;
    let name = text.trim().to_string();
    valid_epoch_name(&name).then_some(name)
}

pub fn bridge_epoch_root(base: &Path) -> PathBuf {
    match read_bridge_epoch(base) {
        Some(epoch) => base.join(epoch),
        None => base.to_path_buf(),
    }
}

pub fn next_bridge_epoch_name(base: &Path) -> String {
    let mut max_num: Option<u64> = read_bridge_epoch(base).and_then(|name| epoch_num(&name));
    for path in read_dir_sorted(base) {
        if is_real_dir(&path)
            && let Some(name) = path.file_name().map(|n| n.to_string_lossy().into_owned())
            && let Some(num) = epoch_num(&name)
        {
            max_num = Some(max_num.map(|cur| cur.max(num)).unwrap_or(num));
        }
    }
    match max_num {
        Some(num) => format!("epoch-{}", num.saturating_add(1)),
        None => "epoch-1".to_string(),
    }
}

pub fn rotate_bridge_epoch_under_lock(base: &Path, dry_run: bool) -> Option<PathBuf> {
    if dry_run {
        return Some(base.join(next_bridge_epoch_name(base)));
    }
    // Bridge builds hold only the current epoch root's lock file during the
    // Cargo phase, so rotation must hold that file too, under the base lock
    // that serializes competing rotators, or the marker can swap mid-build.
    #[cfg(unix)]
    {
        let current = bridge_epoch_root(base);
        let lock_paths: BTreeSet<PathBuf> = BTreeSet::from([
            base.join(".bridge-build.lock"),
            current.join(".bridge-build.lock"),
        ]);
        let mut guards = Vec::new();
        for lock_path in &lock_paths {
            guards.push(try_lock_file(lock_path)?);
        }
        let next_root = base.join(next_bridge_epoch_name(base));
        std::fs::create_dir_all(&next_root).ok()?;
        let name = next_root.file_name()?.to_string_lossy().into_owned();
        write_text_atomic(&bridge_epoch_marker(base), &format!("{name}\n")).then_some(next_root)
    }
    #[cfg(not(unix))]
    {
        let _ = base;
        None
    }
}

pub fn plan_dead_bridge_epochs(base: &Path, opts: &GcOptions) -> GcPlan {
    let current = bridge_epoch_root(base);
    let mut entries: Vec<GcCandidate> = Vec::new();
    for path in read_dir_sorted(base) {
        if !is_real_dir(&path) || path == current {
            continue;
        }
        let Some(name) = path.file_name().map(|n| n.to_string_lossy().into_owned()) else {
            continue;
        };
        if epoch_num(&name).is_none() {
            continue;
        }
        let (bytes, newest_secs) = tree_stats(&path);
        entries.push(GcCandidate {
            path,
            group: "epoch".to_string(),
            bytes,
            newest_secs,
        });
    }
    let scanned_bytes = entries.iter().fold(0u64, |acc, c| acc.saturating_add(c.bytes));
    entries.retain(|candidate| {
        !is_protected(&candidate.path, base, opts)
            && opts.now_secs.saturating_sub(candidate.newest_secs) > opts.grace_secs
    });
    entries.sort_by(|a, b| a.path.cmp(&b.path));
    let candidate_bytes = entries.iter().fold(0u64, |acc, c| acc.saturating_add(c.bytes));
    GcPlan {
        root: base.to_path_buf(),
        candidates: entries,
        candidate_bytes,
        scanned_bytes,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cache_gc::{GcOptions, apply_gc_plan};
    #[cfg(unix)]
    use crate::lock_file::try_lock_file;

    fn timed_file(path: &Path, bytes: &[u8], secs: u64) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, bytes).unwrap();
        let file = std::fs::File::options().write(true).open(path).unwrap();
        let time = std::time::UNIX_EPOCH + std::time::Duration::from_secs(secs);
        file.set_times(std::fs::FileTimes::new().set_accessed(time).set_modified(time)).unwrap();
    }

    #[test]
    fn bridge_prune_state_freshness() {
        let dir = crate::scratch::dir("cargo-gc-state");
        let target = dir.path().join("target");
        let state = BridgePruneState {
            checked_secs: 900,
            total_bytes: 50,
            cap_bytes: 100,
        };
        assert!(write_bridge_prune_state(&target, &state));
        assert_eq!(read_bridge_prune_state(&target), Some(state));
        assert!(bridge_prune_state_fresh(&target, 1000, 200, 100));
        assert!(!bridge_prune_state_fresh(&target, 1000, 200, 49));
        assert!(!bridge_prune_state_fresh(&target, 5000, 200, 100));
        std::fs::write(bridge_prune_state_path(&target), b"garbage\n").unwrap();
        assert!(!bridge_prune_state_fresh(&target, 1000, 200, 100));
    }

    #[test]
    fn bridge_epoch_rotation_and_dead_epoch_plan() {
        let dir = crate::scratch::dir("cargo-gc-epoch");
        let base = dir.path().join("rust-bridge-target");
        assert_eq!(bridge_epoch_root(&base), base);
        let dry_next = rotate_bridge_epoch_under_lock(&base, true).unwrap();
        assert_eq!(dry_next, base.join("epoch-1"));
        assert!(!bridge_epoch_marker(&base).exists());
        let first = rotate_bridge_epoch_under_lock(&base, false).unwrap();
        assert_eq!(first, base.join("epoch-1"));
        assert_eq!(bridge_epoch_root(&base), first);
        let second = rotate_bridge_epoch_under_lock(&base, false).unwrap();
        assert_eq!(second, base.join("epoch-2"));
        assert_eq!(bridge_epoch_root(&base), second);

        timed_file(&first.join("payload.bin"), b"old", 1000);
        timed_file(&second.join("payload.bin"), b"current", 1000);
        timed_file(&first.join(".bridge-build.lock"), b"", 1000);
        timed_file(&second.join(".bridge-build.lock"), b"", 1000);
        let recent_epoch = base.join("epoch-3");
        timed_file(&recent_epoch.join("payload.bin"), b"recent", 99_000);
        let mut dead_opts = GcOptions::new(100_000);
        dead_opts.grace_secs = 1000;
        let plan = plan_dead_bridge_epochs(&base, &dead_opts);
        assert_eq!(plan.candidates.len(), 1);
        assert_eq!(plan.candidates[0].path, first);
        let report = apply_gc_plan(&plan, false);
        assert_eq!(report.removed_count, 1);
        assert!(!first.exists());
        assert!(second.join("payload.bin").is_file());
        assert!(recent_epoch.join("payload.bin").is_file());
    }

    #[cfg(unix)]
    #[test]
    fn bridge_epoch_rotation_skips_when_current_epoch_lock_is_held() {
        let dir = crate::scratch::dir("cargo-gc-epoch-held");
        let base = dir.path().join("rust-bridge-target");
        let first = rotate_bridge_epoch_under_lock(&base, false).unwrap();
        assert_eq!(bridge_epoch_root(&base), first);
        let held = try_lock_file(&first.join(".bridge-build.lock")).unwrap();
        assert!(rotate_bridge_epoch_under_lock(&base, false).is_none());
        assert_eq!(bridge_epoch_root(&base), first);
        drop(held);
        let second = rotate_bridge_epoch_under_lock(&base, false).unwrap();
        assert_eq!(second, base.join("epoch-2"));
        assert_eq!(bridge_epoch_root(&base), second);
    }

    #[test]
    fn bridge_epoch_root_rejects_invalid_marker() {
        let dir = crate::scratch::dir("cargo-gc-epoch-invalid");
        let base = dir.path().join("base");
        std::fs::create_dir_all(&base).unwrap();
        std::fs::write(bridge_epoch_marker(&base), b"../evil\n").unwrap();
        assert_eq!(read_bridge_epoch(&base), None);
        assert_eq!(bridge_epoch_root(&base), base);
    }
}
