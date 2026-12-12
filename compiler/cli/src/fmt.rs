use std::path::{Path, PathBuf};

pub struct FmtOutcome {
    pub code: i32,
    pub stdout: String,
    pub stderr: String,
}

fn skip_dir(name: &str) -> bool {
    name == "target" || name == ".git" || name == ".rnx" || name.starts_with('.')
}

fn is_manifest_name(path: &Path) -> bool {
    path.file_name()
        .is_some_and(|n| n == frontend::project::MANIFEST_FILE)
}

fn is_lock_name(path: &Path) -> bool {
    path.file_name()
        .is_some_and(|n| n == frontend::deplock::LOCK_FILE)
}

fn walk(dir: &Path, out: &mut Vec<PathBuf>) {
    let entries = match std::fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(_) => return,
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            if !skip_dir(&entry.file_name().to_string_lossy()) {
                walk(&path, out);
            }
        } else if path.extension().is_some_and(|ext| ext == "rnx")
            || is_manifest_name(&path)
            || is_lock_name(&path)
        {
            out.push(path);
        }
    }
}

pub fn discover(root: &Path) -> Vec<PathBuf> {
    let mut files = Vec::new();
    if root.is_file() {
        if root.extension().is_some_and(|ext| ext == "rnx")
            || is_manifest_name(root)
            || is_lock_name(root)
        {
            files.push(root.to_path_buf());
        }
        return files;
    }
    walk(root, &mut files);
    files.sort();
    files
}

fn format_file(path: &Path, src: &str) -> Result<String, String> {
    if is_manifest_name(path) {
        return frontend::project::format_manifest_text(src);
    }
    if is_lock_name(path) {
        return match frontend::deplock::ProjectDepLock::parse(src) {
            Ok(lock) => Ok(lock.to_rnx()),
            Err(msg) => Err(msg),
        };
    }
    frontend::fmt::format_source(src)
}

fn myers_ops<'a>(a: &[&'a str], b: &[&'a str]) -> Vec<(char, &'a str)> {
    let n = a.len() as i32;
    let m = b.len() as i32;
    let max = n + m;
    if max == 0 {
        return Vec::new();
    }
    let width = (2 * max + 1) as usize;
    let off = max as usize;
    let mut v = vec![0i32; width];
    let mut trace: Vec<Vec<i32>> = Vec::new();
    let mut found_d = -1i32;
    'outer: for d in 0..=max {
        trace.push(v.clone());
        let mut k = -d;
        while k <= d {
            let idx = (k as isize + off as isize) as usize;
            let mut x = if k == -d || (k != d && v[idx - 1] < v[idx + 1]) {
                v[idx + 1]
            } else {
                v[idx - 1] + 1
            };
            let mut y = x - k;
            while x < n && y < m && a[x as usize] == b[y as usize] {
                x += 1;
                y += 1;
            }
            v[idx] = x;
            if x >= n && y >= m {
                found_d = d;
                break 'outer;
            }
            k += 2;
        }
    }
    debug_assert!(found_d >= 0);
    let mut ops: Vec<(char, &'a str)> = Vec::new();
    let (mut x, mut y) = (n, m);
    for d in (0..trace.len()).rev() {
        let vv = &trace[d];
        let k = x - y;
        let idx = (k as isize + off as isize) as usize;
        let prev_k = if k == -(d as i32) || (k != d as i32 && vv[idx - 1] <= vv[idx + 1]) {
            k + 1
        } else {
            k - 1
        };
        let prev_idx = (prev_k as isize + off as isize) as usize;
        let prev_x = vv[prev_idx];
        let prev_y = prev_x - prev_k;
        while x > prev_x && y > prev_y {
            ops.push((' ', a[(x - 1) as usize]));
            x -= 1;
            y -= 1;
        }
        if (d as i32) == 0 {
            break;
        }
        if x == prev_x {
            ops.push(('+', b[(y - 1) as usize]));
            y -= 1;
        } else {
            ops.push(('-', a[(x - 1) as usize]));
            x -= 1;
        }
    }
    ops.reverse();
    ops
}

pub fn unified_diff(path: &Path, old: &str, new: &str) -> String {
    let a: Vec<&str> = old.lines().collect();
    let b: Vec<&str> = new.lines().collect();
    let name = path.display().to_string();
    if a.len() as u64 * b.len() as u64 > 4_000_000 {
        let mut out = format!("--- {name}\n+++ {name}\n");
        for line in &a {
            out.push('-');
            out.push_str(line);
            out.push('\n');
        }
        for line in &b {
            out.push('+');
            out.push_str(line);
            out.push('\n');
        }
        return out;
    }
    let ops = myers_ops(&a, &b);
    let first = ops.iter().position(|(c, _)| *c != ' ').unwrap_or(0);
    let last = ops.iter().rposition(|(c, _)| *c != ' ').unwrap_or(0);
    let lo = first.saturating_sub(3);
    let hi = (last + 4).min(ops.len());
    let mut old_start = 0usize;
    let mut new_start = 0usize;
    for (c, _) in ops.iter().take(lo) {
        match c {
            ' ' => {
                old_start += 1;
                new_start += 1;
            }
            '-' => old_start += 1,
            '+' => new_start += 1,
            _ => {}
        }
    }
    let (mut old_n, mut new_n) = (0usize, 0usize);
    for (c, _) in ops.iter().take(hi).skip(lo) {
        match c {
            ' ' => {
                old_n += 1;
                new_n += 1;
            }
            '-' => old_n += 1,
            '+' => new_n += 1,
            _ => {}
        }
    }
    let mut out = format!("--- {name}\n+++ {name}\n");
    out.push_str(&format!(
        "@@ -{},{} +{},{} @@\n",
        old_start + 1,
        old_n,
        new_start + 1,
        new_n
    ));
    for (c, line) in ops.iter().take(hi).skip(lo) {
        out.push(*c);
        out.push_str(line);
        out.push('\n');
    }
    out
}

pub fn run_fmt(paths: &[PathBuf], check: bool, diff: bool) -> FmtOutcome {
    let mut stdout = String::new();
    let mut stderr = String::new();
    let mut files = Vec::new();
    for path in paths {
        if !path.exists() {
            stderr.push_str(&format!("path not found: {}\n", path.display()));
            return FmtOutcome {
                code: 1,
                stdout,
                stderr,
            };
        }
        files.extend(discover(path));
    }
    enum FileResult {
        ReadError(String),
        FormatError(String),
        Unchanged,
        Changed { formatted: String, diff: String },
    }
    let results: Vec<FileResult> = {
        use rayon::prelude::*;
        files
            .par_iter()
            .map(|path| {
                let src = match std::fs::read_to_string(path) {
                    Ok(src) => src,
                    Err(e) => return FileResult::ReadError(e.to_string()),
                };
                let formatted = match format_file(path, &src) {
                    Ok(formatted) => formatted,
                    Err(e) => return FileResult::FormatError(e),
                };
                if formatted == src {
                    FileResult::Unchanged
                } else {
                    FileResult::Changed {
                        diff: if diff { unified_diff(path, &src, &formatted) } else { String::new() },
                        formatted: if check || diff { String::new() } else { formatted },
                    }
                }
            })
            .collect()
    };
    let mut changed = 0usize;
    let mut failed = false;
    for (path, result) in files.iter().zip(results) {
        match result {
            FileResult::ReadError(e) => {
                stderr.push_str(&format!("cannot read {}: {e}\n", path.display()));
                failed = true;
            }
            FileResult::FormatError(e) => {
                stderr.push_str(&format!("cannot format {}: {e}\n", path.display()));
                failed = true;
            }
            FileResult::Unchanged => {}
            FileResult::Changed { formatted, diff: file_diff } => {
                changed += 1;
                if check {
                    stderr.push_str(&format!("unformatted: {}\n", path.display()));
                }
                if diff {
                    stdout.push_str(&file_diff);
                }
                if !check && !diff && let Err(e) = std::fs::write(path, &formatted) {
                    stderr.push_str(&format!("cannot write {}: {e}\n", path.display()));
                    failed = true;
                }
            }
        }
    }
    if failed {
        return FmtOutcome {
            code: 1,
            stdout,
            stderr,
        };
    }
    if check {
        return FmtOutcome {
            code: i32::from(changed > 0),
            stdout,
            stderr,
        };
    }
    if diff {
        return FmtOutcome {
            code: 0,
            stdout,
            stderr,
        };
    }
    if changed == 0 {
        stdout.push_str("All files already formatted\n");
    } else {
        stdout.push_str(&format!("Formatted {changed} files\n"));
    }
    FmtOutcome {
        code: 0,
        stdout,
        stderr,
    }
}
