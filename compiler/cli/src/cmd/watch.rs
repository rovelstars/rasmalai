use std::path::PathBuf;
use std::time::{Duration, Instant};

pub(super) fn run_watch(
    execute: Vec<String>,
    watch_paths: Vec<PathBuf>,
    debounce_ms: Option<u64>,
    clear: bool,
    once: bool,
) {
    let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    let roots: Vec<PathBuf> = if watch_paths.is_empty() {
        vec![frontend::project::find_project_root(&cwd).unwrap_or(cwd)]
    } else {
        watch_paths
    };
    for root in &roots {
        if !root.exists() {
            eprintln!("error: watch path `{}` does not exist", root.display());
            std::process::exit(2);
        }
    }
    let commands: Vec<String> = if execute.is_empty() {
        vec![format!(
            "\"{}\" build",
            std::env::current_exe()
                .map(|p| p.display().to_string())
                .unwrap_or_else(|_| "rnx".to_string())
        )]
    } else {
        execute
    };
    let debounce = debounce_ms
        .map(Duration::from_millis)
        .unwrap_or(cli::watcher::DEBOUNCE);
    if once {
        std::process::exit(run_chain(&commands, clear, None));
    }
    let mut watchers = Vec::new();
    for root in &roots {
        match cli::watcher::Watcher::new_tree(root) {
            Ok(w) => watchers.push(w),
            Err(e) => {
                eprintln!("error: {e}");
                std::process::exit(1);
            }
        }
    }
    println!(
        "watching {}",
        roots
            .iter()
            .map(|r| r.display().to_string())
            .collect::<Vec<_>>()
            .join(", ")
    );
    let _ = run_chain(&commands, clear, None);
    loop {
        // Events that arrived while the chain ran are still queued in the
        // watchers; consume one as the next change instead of draining.
        let changed =
            take_pending(&mut watchers).or_else(|| wait_for_change(&mut watchers, debounce));
        match changed {
            Some(first) => {
                println!("change detected: {}", first.display());
                let _ = run_chain(&commands, clear, Some(&first));
            }
            None => {
                eprintln!("warning: file watcher stopped; exiting");
                std::process::exit(1);
            }
        }
    }
}

fn run_chain(commands: &[String], clear: bool, changed: Option<&std::path::Path>) -> i32 {
    if clear {
        print!("\x1b[2J\x1b[H");
        use std::io::Write;
        let _ = std::io::stdout().flush();
    }
    for command in commands {
        println!("$ {command}");
        let mut cmd = std::process::Command::new(cli::task::shell_program());
        cmd.arg(cli::task::shell_flag()).arg(command);
        cmd.env("RNX_WATCH", "1");
        if let Some(path) = changed {
            cmd.env("RNX_WATCH_CHANGED", path.display().to_string());
        }
        match cmd.status() {
            Ok(status) if status.success() => {}
            Ok(status) => return status.code().unwrap_or(1),
            Err(e) => {
                eprintln!("error: cannot run `{command}`: {e}");
                return 1;
            }
        }
    }
    0
}

fn take_pending(watchers: &mut [cli::watcher::Watcher]) -> Option<PathBuf> {
    for w in watchers.iter_mut() {
        let set = w.poll_set(Duration::from_millis(1));
        if let Some(first) = set.into_iter().next() {
            return Some(first);
        }
    }
    None
}

fn wait_for_change(watchers: &mut [cli::watcher::Watcher], debounce: Duration) -> Option<PathBuf> {
    let slice = Duration::from_millis(10);
    let mut quiet_since: Option<Instant> = None;
    let mut first: Option<PathBuf> = None;
    loop {
        if watchers.iter().any(|w| !w.alive()) {
            return None;
        }
        let mut found: Option<PathBuf> = None;
        for w in watchers.iter_mut() {
            let set = w.poll_set(slice);
            if found.is_none() {
                found = set.into_iter().next();
            }
        }
        match found {
            Some(path) => {
                if first.is_none() {
                    first = Some(path);
                }
                quiet_since = Some(Instant::now());
                if debounce.is_zero() {
                    return first;
                }
            }
            None => {
                if let Some(seen) = quiet_since
                    && seen.elapsed() >= debounce
                {
                    return first;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::wait_for_change;

    #[test]
    fn wait_returns_first_changed_path() {
        let dir = crate::scratch::dir("watch-wait");
        std::fs::write(dir.join("a.txt"), "one").unwrap();
        let mut watcher = cli::watcher::Watcher::new_tree(&dir).unwrap();
        std::thread::sleep(std::time::Duration::from_millis(50));
        watcher.drain();
        std::fs::write(dir.join("a.txt"), "two").unwrap();
        let changed = wait_for_change(
            std::slice::from_mut(&mut watcher),
            std::time::Duration::from_millis(30),
        )
        .unwrap();
        assert!(changed.ends_with("a.txt"), "{}", changed.display());
    }
}
