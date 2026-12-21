const SUM_SRC: &str = "import { blackBox } from \"@std/testing\";\n\nbench \"sum_1000\" {\n    let s = 0;\n    let i = 0;\n    while i < 1000 {\n        s = s + i;\n        i = i + 1;\n    }\n    blackBox(s);\n}\n\nfn Main(): Int {\n    return 0;\n}\n";

const PAIR_SRC: &str = "import { blackBox } from \"@std/testing\";\n\nbench \"fast_op\" {\n    blackBox(1);\n}\n\nbench \"slow_op\" {\n    let s = 0;\n    let i = 0;\n    while i < 100000 {\n        s = s + i;\n        i = i + 1;\n    }\n    blackBox(s);\n}\n\nfn Main(): Int {\n    return 0;\n}\n";

fn manifest(name: &str) -> String {
    format!(
        "export default {{\n    project: {{\n        name: \"{name}\",\n        version: \"0.1.0\"\n    }}\n}}\n"
    )
}

fn write_project(tag: &str, name: &str, src: &str) -> crate::scratch::Scratch {
    let dir = crate::scratch::dir(&format!("bench-{tag}"));
    std::fs::create_dir_all(dir.join("src")).unwrap();
    std::fs::write(dir.join("Project.config"), manifest(name)).unwrap();
    std::fs::write(dir.join("src").join("main.rnx"), src).unwrap();
    dir
}

fn run_bench(dir: &std::path::Path, extra: &[&str]) -> std::process::Output {
    let rnx = env!("CARGO_BIN_EXE_rnx");
    let mut cmd = std::process::Command::new(rnx);
    cmd.arg("bench").current_dir(dir);
    for a in extra {
        cmd.arg(a);
    }
    cmd.output().unwrap()
}

fn line_with<'a>(out: &'a str, name: &str) -> Option<&'a str> {
    out.lines().find(|l| l.starts_with(&format!("bench {name} ")))
}

#[test]
fn test_bench_execution_and_output() {
    let dir = write_project("exec", "b1", SUM_SRC);
    let out = run_bench(&dir, &[]);
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    let stdout = String::from_utf8(out.stdout).unwrap();
    let line = line_with(&stdout, "sum_1000").expect(format!("no line:\n{stdout}").as_str());
    assert!(line.contains("ns/iter"), "bad line: {line}");
    assert!(line.contains("iters]"), "bad line: {line}");
}

#[test]
fn test_bench_filter() {
    let dir = write_project("filter", "b1", PAIR_SRC);
    let out = run_bench(&dir, &["--filter", "fast"]);
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    let stdout = String::from_utf8(out.stdout).unwrap();
    assert!(line_with(&stdout, "fast_op").is_some(), "fast missing:\n{stdout}");
    assert!(line_with(&stdout, "slow_op").is_none(), "slow leaked:\n{stdout}");
}

#[test]
fn test_bench_runs_in_an_optimized_artifact() {
    let dir = write_project("artifact", "b1", SUM_SRC);
    let out = run_bench(&dir, &[]);
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    let stdout = String::from_utf8(out.stdout).unwrap();
    let line = line_with(&stdout, "sum_1000").expect(format!("no line:\n{stdout}").as_str());
    assert!(line.contains("ns/iter"), "bad line: {line}");
    let artifact = dir.join(".rnx-cache").join("build").join("bench").join("b1");
    assert!(artifact.is_file(), "bench must leave an artifact at {}", artifact.display());
}

#[test]
fn test_bench_stripped_in_regular_build() {
    let dir = write_project("strip", "b1", SUM_SRC);
    let rnx = env!("CARGO_BIN_EXE_rnx");
    let build = std::process::Command::new(rnx)
        .arg("build")
        .arg("--release")
        .current_dir(&dir)
        .arg("src/main.rnx")
        .output()
        .unwrap();
    assert!(build.status.success(), "{}", String::from_utf8_lossy(&build.stderr));
    let bin = String::from_utf8_lossy(&build.stdout).lines().rev().find_map(|l| l.strip_prefix("artifact: ")).map(|s| s.trim().trim_end_matches(" (fresh)").to_string()).expect("build prints artifact path");
    let nm = std::process::Command::new("nm").arg(&bin).output().unwrap();
    let text = String::from_utf8_lossy(&nm.stdout).into_owned()
        + &String::from_utf8_lossy(&nm.stderr).into_owned();
    assert!(!text.contains("__rnx_bench_"), "bench symbol leaked:\n{text}");
    let run = std::process::Command::new(&bin).output().unwrap();
    assert_eq!(run.status.code().unwrap(), 0);
}

fn number_after(text: &str, key: &str) -> f64 {
    let start = text.find(key).expect("key missing") + key.len();
    let rest = text[start..].trim_start();
    let end = rest
        .find(|c: char| {
            !(c.is_ascii_digit() || c == '.' || c == '-' || c == 'e' || c == 'E' || c == '+')
        })
        .unwrap_or(rest.len());
    rest[..end].parse::<f64>().expect("number parse")
}

fn fabricated_baseline(name: &str, mean_ns: f64) -> String {
    format!(
        "{{\"schema\":1,\"benches\":[{{\"name\":\"{name}\",\"mean_ns\":{mean_ns},\"sd_ns\":1.0,\"iters\":10}}]}}\n"
    )
}

#[test]
fn test_bench_write_result_then_compare_passes() {
    let dir = write_project("writecompare", "b1", SUM_SRC);
    let baseline_rel = "nested/dir/baseline.json";
    let baseline = dir.join(baseline_rel);
    let out = run_bench(&dir, &["--write-result", baseline_rel]);
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let text = std::fs::read_to_string(&baseline).expect("baseline written into nested dirs");
    assert!(text.contains("\"schema\": 1"), "schema missing:\n{text}");
    assert!(
        text.contains("\"name\": \"sum_1000\""),
        "bench name missing:\n{text}"
    );
    let mean = number_after(&text, "\"mean_ns\":");
    assert!(mean > 0.0, "mean must be positive: {mean}");
    assert!(number_after(&text, "\"sd_ns\":") >= 0.0, "sd:\n{text}");
    assert!(text.contains("\"iters\":"), "iters missing:\n{text}");

    let out = run_bench(
        &dir,
        &["--compare", baseline_rel, "--compare-tolerance-pct", "25"],
    );
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("bench sum_1000 baseline"),
        "compare line missing:\n{stderr}"
    );
    assert!(stderr.contains("current"), "current missing:\n{stderr}");
    assert!(
        stderr.contains("no regressions"),
        "summary missing:\n{stderr}"
    );

    std::fs::write(&baseline, fabricated_baseline("sum_1000", mean * 4.0)).unwrap();
    let out = run_bench(&dir, &["--compare", baseline_rel]);
    assert!(
        out.status.success(),
        "improvement must not fail: {}",
        String::from_utf8_lossy(&out.stderr)
    );
}

#[test]
fn test_bench_compare_regression_fails() {
    let dir = write_project("regress", "b1", SUM_SRC);
    let baseline = dir.join("baseline.json");
    let out = run_bench(&dir, &["--write-result", "baseline.json"]);
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    // Fixed 1ns baseline, not derived from the measured mean: under full-suite
    // load the first measurement can spike >2x, and half of an inflated mean
    // stops being a regression for a quieter second run (observed gate flake).
    std::fs::write(&baseline, fabricated_baseline("sum_1000", 1.0)).unwrap();
    let out = run_bench(&dir, &["--compare", "baseline.json"]);
    assert!(!out.status.success(), "regression must fail");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("bench sum_1000 baseline"),
        "regression line missing:\n{stderr}"
    );
    assert!(
        stderr.contains("regression"),
        "regression marker missing:\n{stderr}"
    );
    assert_eq!(out.status.code(), Some(1));
}

#[test]
fn test_bench_compare_and_write_result_same_file() {
    let dir = write_project("comparewrite", "b1", SUM_SRC);
    let baseline = dir.join("baseline.json");
    std::fs::write(&baseline, fabricated_baseline("sum_1000", 1.0)).unwrap();
    let out = run_bench(
        &dir,
        &[
            "--compare",
            "baseline.json",
            "--write-result",
            "baseline.json",
        ],
    );
    assert!(!out.status.success(), "stale 1ns baseline must regress");
    let text = std::fs::read_to_string(&baseline).unwrap();
    assert!(
        number_after(&text, "\"mean_ns\":") > 10.0,
        "baseline must be rewritten:\n{text}"
    );
}

#[test]
fn test_bench_compare_missing_benches_both_ways() {
    let dir = write_project("missing", "b1", SUM_SRC);
    std::fs::write(
        dir.join("baseline.json"),
        fabricated_baseline("ghost_bench", 123.0),
    )
    .unwrap();
    let out = run_bench(&dir, &["--compare", "baseline.json"]);
    assert!(!out.status.success(), "mismatched bench sets must fail");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("bench ghost_bench"),
        "baseline-only bench missing:\n{stderr}"
    );
    assert!(
        stderr.contains("not run"),
        "not-run diagnostic missing:\n{stderr}"
    );
    assert!(
        stderr.contains("bench sum_1000 not in baseline"),
        "run-only bench missing:\n{stderr}"
    );
}

#[test]
fn test_bench_compare_missing_and_malformed_baseline() {
    let dir = write_project("badbase", "b1", SUM_SRC);
    let out = run_bench(&dir, &["--compare", "does-not-exist.json"]);
    assert_eq!(out.status.code(), Some(1));
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("cannot read baseline"),
        "missing diagnostic:\n{stderr}"
    );
    assert!(!stderr.contains("panic"), "must not panic:\n{stderr}");

    std::fs::write(dir.join("baseline.json"), "not json {\n").unwrap();
    let out = run_bench(&dir, &["--compare", "baseline.json"]);
    assert_eq!(out.status.code(), Some(1));
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("cannot parse baseline"),
        "malformed diagnostic:\n{stderr}"
    );
    assert!(!stderr.contains("panic"), "must not panic:\n{stderr}");

    std::fs::write(dir.join("baseline.json"), "{\"schema\":2,\"benches\":[]}\n").unwrap();
    let out = run_bench(&dir, &["--compare", "baseline.json"]);
    assert_eq!(out.status.code(), Some(1));
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("schema 2 (expected 1)"),
        "schema diagnostic:\n{stderr}"
    );
}

#[test]
fn test_bench_help_lists_baseline_flags() {
    let rnx = env!("CARGO_BIN_EXE_rnx");
    let out = std::process::Command::new(rnx)
        .arg("bench")
        .arg("--help")
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let stdout = String::from_utf8_lossy(&out.stdout);
    for flag in ["--write-result", "--compare", "--compare-tolerance-pct"] {
        assert!(stdout.contains(flag), "{flag} missing from help:\n{stdout}");
    }
}
