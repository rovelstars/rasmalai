use std::path::{Path, PathBuf};
use std::process::Command;

const FIB10: &str = "fn Fib(n: Int): Int {\n    if n < 2 {\n        return n;\n    }\n    return Fib(n - 1) + Fib(n - 2);\n}\n\nfn Main(): Int {\n    return Fib(10);\n}\n";
const FIB12: &str = "fn Fib(n: Int): Int {\n    if n < 2 {\n        return n;\n    }\n    return Fib(n - 1) + Fib(n - 2);\n}\n\nfn Main(): Int {\n    return Fib(12);\n}\n";

fn rnx() -> String {
    env!("CARGO_BIN_EXE_rnx").to_string()
}

fn run_timed(src: &Path) -> (std::process::Output, String) {
    let out = Command::new(rnx())
        .arg("run")
        .arg("--time-passes")
        .arg(src)
        .output()
        .unwrap();
    let stderr = String::from_utf8(out.stderr.clone()).unwrap();
    (out, stderr)
}

fn run_timed_scheduling(src: &Path, jobs: &str, memory_cap: &str) -> (std::process::Output, String) {
    let out = Command::new(rnx())
        .arg("run")
        .arg("--time-passes")
        .arg("--jobs")
        .arg(jobs)
        .arg("--memory-cap")
        .arg(memory_cap)
        .arg(src)
        .output()
        .unwrap();
    let stderr = String::from_utf8(out.stderr.clone()).unwrap();
    (out, stderr)
}

fn copy_tree(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for entry in std::fs::read_dir(from).unwrap().flatten() {
        let path = entry.path();
        let dest = to.join(entry.file_name());
        if path.is_dir() {
            copy_tree(&path, &dest);
        } else {
            std::fs::copy(&path, &dest).unwrap();
        }
    }
}

fn cache_bins(dir: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let mut stack = vec![dir.join(".rnx-cache").join("run-lir")];
    while let Some(cur) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&cur) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                stack.push(path);
            } else if path.extension().is_some_and(|e| e == "bin") {
                out.push(path);
            }
        }
    }
    out.sort();
    out
}

#[test]
fn warm_run_skips_frontend_and_opt() {
    let dir = crate::scratch::dir("run-lir-warm");
    let src = dir.join("main.rnx");
    std::fs::write(&src, FIB10).unwrap();

    let (first, first_err) = run_timed(&src);
    assert_eq!(first.status.code(), Some(55), "{first_err}");
    assert!(first_err.contains("lir_cache_miss"), "{first_err}");
    assert!(!cache_bins(&dir).is_empty(), "cache entry missing");

    let (second, second_err) = run_timed(&src);
    assert_eq!(second.status.code(), Some(55), "{second_err}");
    assert!(
        second_err.contains("note: lir_cache_hit = 1"),
        "second run did not report a cache hit:\n{second_err}"
    );
    assert!(!second_err.contains("lir_cache_miss"), "{second_err}");
}

#[test]
fn same_sources_at_a_different_path_hit_the_shared_cache() {
    let first_dir = crate::scratch::dir("run-lir-path-a");
    let first_src = first_dir.join("main.rnx");
    std::fs::write(&first_src, FIB10).unwrap();

    let (first, first_err) = run_timed(&first_src);
    assert_eq!(first.status.code(), Some(55), "{first_err}");
    assert!(first_err.contains("lir_cache_miss"), "{first_err}");
    let bins = cache_bins(&first_dir);
    assert!(!bins.is_empty(), "cache entry missing");

    let second_dir = crate::scratch::dir("run-lir-path-b");
    let second_src = second_dir.join("main.rnx");
    std::fs::write(&second_src, FIB10).unwrap();
    copy_tree(
        &first_dir.join(".rnx-cache").join("run-lir"),
        &second_dir.join(".rnx-cache").join("run-lir"),
    );

    let (second, second_err) = run_timed_scheduling(&second_src, "1", "64MB");
    assert_eq!(second.status.code(), Some(55), "{second_err}");
    assert!(
        second_err.contains("note: lir_cache_hit = 1"),
        "different absolute path or scheduling options missed the cache:\n{second_err}"
    );

    std::fs::write(&second_src, FIB12).unwrap();
    let (changed, changed_err) = run_timed_scheduling(&second_src, "1", "64MB");
    assert_eq!(changed.status.code(), Some(144), "{changed_err}");
    assert!(!changed_err.contains("lir_cache_hit"), "{changed_err}");
}

const DIV_ZERO: &str = "fn Main(): Int {\n    let z: Int = 0;\n    return 10 / z;\n}\n";

#[test]
fn cross_checkout_hit_rebases_diagnostic_paths() {
    let first_dir = crate::scratch::dir("run-lir-rebase-a");
    let first_src = first_dir.join("main.rnx");
    std::fs::write(&first_src, DIV_ZERO).unwrap();

    let (first, first_err) = run_timed(&first_src);
    assert_eq!(first.status.code(), Some(1), "{first_err}");
    assert!(first_err.contains("lir_cache_miss"), "{first_err}");
    assert!(
        first_err.contains(&first_src.to_string_lossy().into_owned()),
        "first run diagnostic did not name its own checkout:\n{first_err}"
    );

    let second_dir = crate::scratch::dir("run-lir-rebase-b");
    let second_src = second_dir.join("main.rnx");
    std::fs::write(&second_src, DIV_ZERO).unwrap();
    copy_tree(
        &first_dir.join(".rnx-cache").join("run-lir"),
        &second_dir.join(".rnx-cache").join("run-lir"),
    );

    let (second, second_err) = run_timed_scheduling(&second_src, "1", "64MB");
    assert_eq!(second.status.code(), Some(1), "{second_err}");
    assert!(
        second_err.contains("note: lir_cache_hit = 1"),
        "cross-checkout run did not hit the shared cache:\n{second_err}"
    );
    let second_text = second_src.to_string_lossy().into_owned();
    let first_text = first_src.to_string_lossy().into_owned();
    assert!(
        !second_err.contains(&first_text),
        "diagnostic still points at the first checkout:\n{second_err}"
    );
    let frame = second_err
        .lines()
        .find(|line| line.contains("#0"))
        .unwrap_or_else(|| panic!("no stack frame in:\n{second_err}"));
    assert!(
        frame.contains(&second_text),
        "stack frame was not rebased to the second checkout: {frame}"
    );
}

#[test]
fn stale_source_recomputes_and_corrupt_entry_falls_back() {
    let dir = crate::scratch::dir("run-lir-stale");
    let src = dir.join("main.rnx");
    std::fs::write(&src, FIB10).unwrap();

    let (first, first_err) = run_timed(&src);
    assert_eq!(first.status.code(), Some(55), "{first_err}");

    std::fs::write(&src, FIB12).unwrap();
    let (stale, stale_err) = run_timed(&src);
    assert_eq!(stale.status.code(), Some(144), "{stale_err}");
    assert!(!stale_err.contains("lir_cache_hit"), "{stale_err}");

    let bins = cache_bins(&dir);
    assert!(!bins.is_empty(), "cache entry missing");
    for bin in &bins {
        std::fs::write(bin, b"garbage-not-a-lir-cache-entry").unwrap();
    }
    let (recovered, recovered_err) = run_timed(&src);
    assert_eq!(recovered.status.code(), Some(144), "{recovered_err}");
    assert!(!recovered_err.contains("lir_cache_hit"), "{recovered_err}");

    let (warm, warm_err) = run_timed(&src);
    assert_eq!(warm.status.code(), Some(144), "{warm_err}");
    assert!(warm_err.contains("note: lir_cache_hit = 1"), "{warm_err}");
}
