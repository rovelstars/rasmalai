use notify::{Config, Event, EventKind, RecommendedWatcher, RecursiveMode, Watcher as NotifyWatcher};
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver};
use std::time::{Duration, Instant};

pub const DEBOUNCE: Duration = Duration::from_millis(15);
pub const DEBOUNCE_MAX: Duration = Duration::from_millis(100);
const EMPTY_RETRY: Duration = Duration::from_millis(1);

fn ignored(path: &Path) -> bool {
    let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    if name.is_empty() || name.starts_with('.') || name.starts_with(".#") {
        return true;
    }
    if name.ends_with(".tmp") || name.ends_with('~') || name.ends_with(".swp") {
        return true;
    }
    path.components().any(|c| {
        let s = c.as_os_str().to_string_lossy();
        s == "target" || s == ".git"
    })
}

pub struct Watcher {
    rx: Receiver<Result<Event, notify::Error>>,
    _watcher: RecommendedWatcher,
    watched: BTreeSet<PathBuf>,
    dirs: BTreeSet<PathBuf>,
    tree_root: Option<PathBuf>,
    disconnected: bool,
}

fn tree_relevant(root: &Path, path: &Path) -> Option<PathBuf> {
    let c = canonical(path);
    if !c.starts_with(root) {
        return None;
    }
    if c.components().any(|comp| {
        let s = comp.as_os_str().to_string_lossy();
        s == ".rnx" || s == ".rnx-cache" || s == "target" || s == ".git"
    }) {
        return None;
    }
    Some(c)
}

impl Watcher {
    pub fn new(files: &[PathBuf]) -> Result<Self, String> {
        let watched: BTreeSet<PathBuf> = files
            .iter()
            .filter(|p| !ignored(p) && p.exists())
            .map(|p| canonical(p))
            .collect();
        let mut dirs: BTreeSet<PathBuf> = BTreeSet::new();
        for f in &watched {
            let dir = f.parent().map(|d| d.to_path_buf()).unwrap_or_else(|| PathBuf::from("."));
            dirs.insert(dir);
        }
        let (tx, rx) = mpsc::channel();
        let mut watcher: RecommendedWatcher =
            NotifyWatcher::new(tx, Config::default()).map_err(|e| format!("watch init: {e}"))?;
        for d in &dirs {
            watcher
                .watch(d, RecursiveMode::NonRecursive)
                .map_err(|e| format!("watch {}: {e}", d.display()))?;
        }
        Ok(Watcher {
            rx,
            _watcher: watcher,
            watched,
            dirs,
            tree_root: None,
            disconnected: false,
        })
    }

    pub fn new_tree(root: &Path) -> Result<Self, String> {
        let tree_root = canonical(root);
        let (tx, rx) = mpsc::channel();
        let mut watcher: RecommendedWatcher =
            NotifyWatcher::new(tx, Config::default()).map_err(|e| format!("watch init: {e}"))?;
        watcher
            .watch(&tree_root, RecursiveMode::Recursive)
            .map_err(|e| format!("watch {}: {e}", tree_root.display()))?;
        let mut dirs = BTreeSet::new();
        dirs.insert(tree_root.clone());
        Ok(Watcher {
            rx,
            _watcher: watcher,
            watched: BTreeSet::new(),
            dirs,
            tree_root: Some(tree_root),
            disconnected: false,
        })
    }

    pub fn drain(&mut self) {
        while self.rx.try_recv().is_ok() {}
    }

    pub fn alive(&self) -> bool {
        !self.disconnected
    }

    pub fn set_files(&mut self, files: &[PathBuf]) -> Result<(), String> {
        let watched: BTreeSet<PathBuf> = files
            .iter()
            .filter(|p| !ignored(p) && p.exists())
            .map(|p| canonical(p))
            .collect();
        let mut dirs: BTreeSet<PathBuf> = BTreeSet::new();
        for f in &watched {
            let dir = f.parent().map(|d| d.to_path_buf()).unwrap_or_else(|| PathBuf::from("."));
            dirs.insert(dir);
        }
        // Keep the live watcher. Recreating it here drops events that land
        // between the old subscription ending and the new one starting,
        // which is exactly the window a save produces.
        for dir in self.dirs.difference(&dirs) {
            let _ = self._watcher.unwatch(dir);
        }
        for dir in dirs.difference(&self.dirs) {
            self._watcher
                .watch(dir, RecursiveMode::NonRecursive)
                .map_err(|e| format!("watch {}: {e}", dir.display()))?;
        }
        self.watched = watched;
        self.dirs = dirs;
        self.tree_root = None;
        Ok(())
    }

    fn relevant(&self, ev: &Event) -> Option<PathBuf> {
        match ev.kind {
            EventKind::Modify(_) | EventKind::Create(_) | EventKind::Remove(_) => {}
            _ => return None,
        }
        if let Some(root) = &self.tree_root {
            return ev.paths.iter().find_map(|p| tree_relevant(root, p));
        }
        ev.paths.iter().find_map(|p| {
            let c = canonical(p);
            if self.watched.contains(&c) {
                Some(c)
            } else {
                None
            }
        })
    }

    pub fn poll(&mut self, timeout: Duration) -> Option<PathBuf> {
        self.poll_set(timeout).into_iter().next()
    }

    pub fn poll_set(&mut self, timeout: Duration) -> BTreeSet<PathBuf> {
        let deadline = Instant::now() + timeout;
        let mut pending: BTreeSet<PathBuf> = BTreeSet::new();
        let mut idle_deadline: Option<Instant> = None;
        let mut first_seen: Option<Instant> = None;
        loop {
            let now = Instant::now();
            let limit = idle_deadline.unwrap_or(deadline);
            if now >= limit {
                break;
            }
            let wait = limit.checked_duration_since(now).unwrap_or_default();
            match self.rx.recv_timeout(wait) {
                Ok(Ok(ev)) => {
                    if let Some(p) = self.relevant(&ev) {
                        pending.insert(p);
                        let seen_at = Instant::now();
                        let first = *first_seen.get_or_insert(seen_at);
                        let burst_cap = first + DEBOUNCE_MAX;
                        let quiet = seen_at + DEBOUNCE;
                        idle_deadline = Some(if quiet < burst_cap { quiet } else { burst_cap });
                    }
                }
                Ok(Err(_)) => break,
                Err(mpsc::RecvTimeoutError::Disconnected) => {
                    self.disconnected = true;
                    break;
                }
                Err(mpsc::RecvTimeoutError::Timeout) => break,
            }
        }
        if pending
            .iter()
            .any(|p| std::fs::metadata(p).map(|m| m.len()).unwrap_or(1) == 0)
        {
            std::thread::sleep(EMPTY_RETRY);
        }
        pending
    }
}

fn canonical(p: &Path) -> PathBuf {
    std::fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn debounce_stays_in_adaptive_bounds() {
        assert!(DEBOUNCE >= Duration::from_millis(10), "{DEBOUNCE:?}");
        assert!(DEBOUNCE <= Duration::from_millis(25), "{DEBOUNCE:?}");
        assert!(DEBOUNCE_MAX >= DEBOUNCE, "{DEBOUNCE_MAX:?} < {DEBOUNCE:?}");
        assert!(DEBOUNCE_MAX <= Duration::from_millis(150), "{DEBOUNCE_MAX:?}");
    }

    #[test]
    fn tree_relevant_matches_task_fingerprint_exclusions() {
        let root = Path::new("/proj");
        assert_eq!(tree_relevant(root, Path::new("/proj/src/main.rnx")), Some(PathBuf::from("/proj/src/main.rnx")));
        assert_eq!(tree_relevant(root, Path::new("/proj/new.txt")), Some(PathBuf::from("/proj/new.txt")));
        assert_eq!(tree_relevant(root, Path::new("/proj/.hidden")), Some(PathBuf::from("/proj/.hidden")));
        assert_eq!(tree_relevant(root, Path::new("/proj/target/out.o")), None);
        assert_eq!(tree_relevant(root, Path::new("/proj/.rnx/state")), None);
        assert_eq!(tree_relevant(root, Path::new("/proj/.rnx-cache/x")), None);
        assert_eq!(tree_relevant(root, Path::new("/proj/.git/config")), None);
        assert_eq!(tree_relevant(root, Path::new("/other/src/main.rnx")), None);
    }
}
