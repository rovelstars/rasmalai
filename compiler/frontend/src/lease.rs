use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use crate::atomic_write::write_text_atomic;
use crate::cache_gc::read_dir_sorted;
#[cfg(unix)]
use crate::lock_file::open_lock_path;

pub const LEASE_DEFAULT_TTL_SECS: u64 = 60 * 60;

#[cfg(unix)]
fn lease_file_held(path: &Path) -> bool {
    let Some(fd) = open_lock_path(path, false) else {
        return true;
    };
    let held = unsafe { libc::flock(fd, libc::LOCK_EX | libc::LOCK_NB) } != 0;
    unsafe {
        libc::flock(fd, libc::LOCK_UN);
        libc::close(fd);
    }
    held
}

#[cfg(not(unix))]
fn lease_file_held(_path: &Path) -> bool {
    false
}

pub fn lease_dir(global_root: &Path) -> PathBuf {
    global_root.join("leases")
}

fn lease_token_ok(token: &str) -> bool {
    !token.is_empty() && !token.contains('/') && !token.contains('\\') && !token.chars().any(|c| c.is_control())
}

pub fn collect_lease_keys(dir: &Path, now_secs: u64) -> BTreeSet<String> {
    collect_lease_keys_excluding(dir, now_secs, None)
}

/// Lease keys held by other processes. The current process's own lease files
/// (`build-<pid>-<seq>.lease`, see `LeaseGuard`) are excluded so a prune
/// running in a process that also holds bridge leases can still reclaim
/// stale keys; keys from every other live lease remain protected.
pub fn collect_lease_keys_excluding_own_process(dir: &Path, now_secs: u64) -> BTreeSet<String> {
    collect_lease_keys_excluding(dir, now_secs, Some(std::process::id()))
}

fn lease_file_owner_pid(path: &Path) -> Option<u32> {
    let name = path.file_name()?.to_string_lossy();
    let stem = name.strip_suffix(".lease")?;
    let rest = stem.strip_prefix("build-")?;
    rest.split('-').next()?.parse::<u32>().ok()
}

fn collect_lease_keys_excluding(
    dir: &Path,
    now_secs: u64,
    exclude_pid: Option<u32>,
) -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    for path in read_dir_sorted(dir) {
        if !path.extension().is_some_and(|e| e == "lease") {
            continue;
        }
        if exclude_pid.is_some_and(|pid| lease_file_owner_pid(&path) == Some(pid)) {
            continue;
        }
        let Ok(meta) = std::fs::symlink_metadata(&path) else {
            continue;
        };
        if !meta.is_file() || meta.file_type().is_symlink() {
            continue;
        }
        let Ok(text) = std::fs::read_to_string(&path) else {
            continue;
        };
        let mut expiry: Option<u64> = None;
        let mut keys: Vec<String> = Vec::new();
        for line in text.lines() {
            let line = line.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            if let Some(rest) = line.strip_prefix("expires:") {
                if let Ok(value) = rest.trim().parse::<u64>() {
                    expiry = Some(value);
                }
                continue;
            }
            for token in line.split(|c: char| c == ',' || c.is_whitespace()) {
                if lease_token_ok(token) {
                    keys.push(token.to_string());
                }
            }
        }
        if expiry.is_some_and(|expires| expires <= now_secs) && !lease_file_held(&path) {
            continue;
        }
        out.extend(keys);
    }
    out
}

fn lease_text(keys: &[String], expires_secs: u64) -> String {
    let mut sorted: Vec<String> = keys.iter().filter(|k| lease_token_ok(k)).cloned().collect();
    sorted.sort();
    sorted.dedup();
    let mut text = format!("expires:{expires_secs}\n");
    for key in &sorted {
        text.push_str(key);
        text.push('\n');
    }
    text
}

pub fn write_lease_file(dir: &Path, name: &str, keys: &[String], expires_secs: u64) -> bool {
    if !lease_token_ok(name) || name == "." || name == ".." {
        return false;
    }
    write_text_atomic(&dir.join(format!("{name}.lease")), &lease_text(keys, expires_secs))
}

static LEASE_COUNTER: AtomicU64 = AtomicU64::new(0);

pub struct LeaseGuard {
    path: PathBuf,
    #[cfg(unix)]
    file: Option<std::fs::File>,
}

impl LeaseGuard {
    pub fn acquire(dir: &Path, keys: &[String], expires_secs: u64) -> Option<Self> {
        #[cfg(unix)]
        {
            Self::acquire_unix(dir, keys, expires_secs)
        }
        #[cfg(not(unix))]
        {
            Self::acquire_non_unix(dir, keys, expires_secs)
        }
    }

    #[cfg(unix)]
    fn acquire_unix(dir: &Path, keys: &[String], expires_secs: u64) -> Option<Self> {
        use std::os::unix::io::FromRawFd;
        let seq = LEASE_COUNTER.fetch_add(1, Ordering::Relaxed);
        let path = dir.join(format!("build-{}-{seq}.lease", std::process::id()));
        let fd = open_lock_path(&path, true)?;
        if unsafe { libc::flock(fd, libc::LOCK_EX | libc::LOCK_NB) } != 0 {
            unsafe { libc::close(fd) };
            return None;
        }
        let mut file = unsafe { std::fs::File::from_raw_fd(fd) };
        if !write_lease_into(&mut file, keys, expires_secs) {
            return None;
        }
        Some(Self {
            path,
            file: Some(file),
        })
    }

    #[cfg(not(unix))]
    fn acquire_non_unix(dir: &Path, keys: &[String], expires_secs: u64) -> Option<Self> {
        let seq = LEASE_COUNTER.fetch_add(1, Ordering::Relaxed);
        let name = format!("build-{}-{seq}", std::process::id());
        let path = dir.join(format!("{name}.lease"));
        write_text_atomic(&path, &lease_text(keys, expires_secs)).then_some(Self { path })
    }

    pub fn update(&mut self, keys: &[String], expires_secs: u64) -> bool {
        #[cfg(unix)]
        {
            match self.file.as_mut() {
                Some(file) => write_lease_into(file, keys, expires_secs),
                None => false,
            }
        }
        #[cfg(not(unix))]
        {
            write_text_atomic(&self.path, &lease_text(keys, expires_secs))
        }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }
}

#[cfg(unix)]
fn write_lease_into(file: &mut std::fs::File, keys: &[String], expires_secs: u64) -> bool {
    use std::io::{Seek, SeekFrom, Write};
    let text = lease_text(keys, expires_secs);
    file.seek(SeekFrom::Start(0)).is_ok()
        && file.write_all(text.as_bytes()).is_ok()
        && file.set_len(text.len() as u64).is_ok()
        && file.flush().is_ok()
}

impl Drop for LeaseGuard {
    fn drop(&mut self) {
        #[cfg(unix)]
        if let Some(file) = &self.file {
            use std::os::unix::io::AsRawFd;
            unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_UN) };
        }
        let _ = std::fs::remove_file(&self.path);
    }
}

pub struct ProcessLeaseRegistry {
    dir: PathBuf,
    guard: Option<LeaseGuard>,
    keys: BTreeSet<String>,
}

impl ProcessLeaseRegistry {
    pub fn new(dir: PathBuf) -> Self {
        Self { dir, guard: None, keys: BTreeSet::new() }
    }

    pub fn add(&mut self, keys: &[String]) {
        let fresh: Vec<String> = keys
            .iter()
            .filter(|key| lease_token_ok(key) && !self.keys.contains(*key))
            .cloned()
            .collect();
        if fresh.is_empty() && self.guard.is_some() {
            return;
        }
        self.keys.extend(fresh);
        let all: Vec<String> = self.keys.iter().cloned().collect();
        let expires = crate::cache::unix_now_secs().saturating_add(LEASE_DEFAULT_TTL_SECS);
        match self.guard.as_mut() {
            Some(guard) => {
                guard.update(&all, expires);
            }
            None => {
                self.guard = LeaseGuard::acquire(&self.dir, &all, expires);
            }
        }
    }

    pub fn keys(&self) -> &BTreeSet<String> {
        &self.keys
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }
}

static PROCESS_LEASES: std::sync::OnceLock<std::sync::Mutex<ProcessLeaseRegistry>> = std::sync::OnceLock::new();

pub fn lease_keys(keys: &[String]) {
    if keys.is_empty() {
        return;
    }
    let registry = PROCESS_LEASES.get_or_init(|| {
        std::sync::Mutex::new(ProcessLeaseRegistry::new(lease_dir(&crate::cache::global_cache_dir())))
    });
    registry.lock().unwrap_or_else(|e| e.into_inner()).add(keys);
}

pub fn lease_key(key: &str) {
    lease_keys(&[key.to_string()]);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lease_keys_respect_expiry() {
        let dir = crate::scratch::dir("cargo-gc-leases");
        let leases = lease_dir(dir.path());
        assert!(write_lease_file(&leases, "live", &["aaaaaaaaaaaaaaaaaaaa".to_string()], 2000));
        assert!(write_lease_file(&leases, "dead", &["bbbbbbbbbbbbbbbbbbbb".to_string()], 500));
        let keys = collect_lease_keys(&leases, 1000);
        assert!(keys.contains("aaaaaaaaaaaaaaaaaaaa"));
        assert!(!keys.contains("bbbbbbbbbbbbbbbbbbbb"));
    }

    #[test]
    fn lease_guard_holds_keys_until_dropped_and_removes_its_file() {
        let dir = crate::scratch::dir("lease-guard");
        let leases = lease_dir(dir.path());
        let mut guard = LeaseGuard::acquire(
            &leases,
            &["aaaaaaaaaaaaaaaaaaaa".to_string()],
            500,
        )
        .unwrap();
        #[cfg(unix)]
        assert!(collect_lease_keys(&leases, 100_000).contains("aaaaaaaaaaaaaaaaaaaa"));
        assert!(guard.update(&["bbbbbbbbbbbbbbbbbbbb".to_string()], 500));
        let keys = collect_lease_keys(&leases, 100_000);
        #[cfg(unix)]
        assert!(keys.contains("bbbbbbbbbbbbbbbbbbbb") && !keys.contains("aaaaaaaaaaaaaaaaaaaa"), "{keys:?}");
        #[cfg(not(unix))]
        assert!(keys.is_empty(), "{keys:?}");
        let path = guard.path().to_path_buf();
        assert!(path.is_file());
        drop(guard);
        assert!(!path.exists());
        assert!(collect_lease_keys(&leases, 100_000).is_empty());
    }

    #[test]
    fn process_lease_registry_accumulates_keys_until_dropped() {
        let dir = crate::scratch::dir("process-lease-registry");
        let leases = lease_dir(dir.path());
        let mut registry = ProcessLeaseRegistry::new(leases.clone());
        registry.add(&["aaaaaaaaaaaaaaaaaaaa".to_string(), "bad/key".to_string()]);
        registry.add(&["bbbbbbbbbbbbbbbbbbbb".to_string(), "aaaaaaaaaaaaaaaaaaaa".to_string()]);
        assert_eq!(registry.keys().len(), 2);
        let now = crate::cache::unix_now_secs();
        let collected = collect_lease_keys(&leases, now);
        assert!(collected.contains("aaaaaaaaaaaaaaaaaaaa"), "{collected:?}");
        assert!(collected.contains("bbbbbbbbbbbbbbbbbbbb"), "{collected:?}");
        assert!(!collected.iter().any(|key| key.contains('/')), "{collected:?}");
        drop(registry);
        assert!(collect_lease_keys(&leases, now).is_empty());
    }
}
