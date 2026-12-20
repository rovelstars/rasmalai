use std::path::{Path, PathBuf};

fn artifact_from(stdout: &str) -> Option<PathBuf> {
    for line in stdout.lines() {
        let Some(rest) = line.trim().strip_prefix("artifact: ") else {
            continue;
        };
        let rest = rest.strip_suffix(" (fresh)").unwrap_or(rest);
        let path = match rest.find(" [") {
            Some(i) => &rest[..i],
            None => rest,
        };
        return Some(PathBuf::from(path.trim()));
    }
    None
}

const DEFAULT_COMPARE_TOLERANCE_PCT: f64 = 10.0;

pub(super) fn run_bench(
    package: Option<String>,
    filter: Option<String>,
    jobs: Option<usize>,
    memory_cap: Option<u64>,
    verbose: bool,
    quiet: bool,
    write_result: Option<PathBuf>,
    compare: Option<PathBuf>,
    compare_tolerance_pct: Option<f64>,
) {
    let tolerance = compare_tolerance_pct.unwrap_or(DEFAULT_COMPARE_TOLERANCE_PCT);
    if compare_tolerance_pct.is_some() && compare.is_none() {
        eprintln!("rnx bench: --compare-tolerance-pct requires --compare");
        std::process::exit(2);
    }
    if !tolerance.is_finite() || tolerance < 0.0 {
        eprintln!("rnx bench: --compare-tolerance-pct must be finite and >= 0");
        std::process::exit(2);
    }
    let baseline = match &compare {
        Some(path) => Some(load_baseline(path).unwrap_or_else(|e| {
            eprintln!("rnx bench: {e}");
            std::process::exit(1);
        })),
        None => None,
    };
    let targets = cli::test_targets(package.as_deref()).unwrap_or_else(|e| {
        eprintln!("{e}");
        std::process::exit(1);
    });
    let exe = std::env::current_exe().unwrap_or_else(|e| {
        eprintln!("rnx bench: cannot find the running binary: {e}");
        std::process::exit(1);
    });
    let mut code = 0;
    let mut results: Vec<BenchSample> = Vec::new();
    for (pkg_root, _) in &targets {
        let artifact = match build_harness(
            &exe,
            pkg_root,
            filter.as_deref(),
            jobs,
            memory_cap,
            verbose,
            quiet,
        ) {
            Ok(path) => path,
            Err(message) => {
                eprintln!("{message}");
                std::process::exit(1);
            }
        };
        let (status, mut found) =
            run_artifact(&artifact, pkg_root, verbose, quiet, filter.as_deref());
        results.append(&mut found);
        if status != 0 {
            code = 1;
        }
    }
    if code == 0 && (baseline.is_some() || write_result.is_some()) {
        if results.is_empty()
            && baseline
                .as_ref()
                .map(|b| b.benches.is_empty())
                .unwrap_or(true)
        {
            eprintln!("rnx bench: no benchmark results produced");
            code = 1;
        } else {
            if let Some(base) = &baseline {
                if compare_results(base, &results, compare.as_deref().unwrap(), tolerance) != 0 {
                    code = 1;
                }
            }
            if let Some(path) = &write_result {
                if results.is_empty() {
                    eprintln!(
                        "rnx bench: no benchmark results to write to {}",
                        path.display()
                    );
                    code = 1;
                } else if let Err(e) = write_baseline(path, &results) {
                    eprintln!("rnx bench: {e}");
                    code = 1;
                }
            }
        }
    }
    std::process::exit(code);
}

fn run_artifact(
    artifact: &Path,
    pkg_root: &Path,
    verbose: bool,
    quiet: bool,
    filter: Option<&str>,
) -> (i32, Vec<BenchSample>) {
    use std::io::{BufRead, BufReader, Write};

    let package = frontend::project::load_manifest(pkg_root)
        .ok()
        .flatten()
        .and_then(|m| m.project.map(|p| p.name.clone()))
        .or_else(|| {
            pkg_root
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
        })
        .unwrap_or_else(|| "package".to_string());
    let theme = diagnostics::theme::AuraTheme::active();
    let mut live = cli::term::Live::new(quiet);
    let started = std::time::Instant::now();
    let mut child = match std::process::Command::new(artifact)
        .current_dir(pkg_root)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::inherit())
        .spawn()
    {
        Ok(child) => child,
        Err(e) => {
            eprintln!("rnx bench: cannot run {}: {e}", artifact.display());
            return (1, Vec::new());
        }
    };
    if verbose {
        eprintln!("rnx bench: {}", artifact.display());
    }
    let stdout = match child.stdout.take() {
        Some(pipe) => pipe,
        None => return (1, Vec::new()),
    };
    let mut reader = BufReader::new(stdout);
    let mut buf = String::new();
    let mut current: Option<String>;
    let mut done = 0u64;
    let mut recent: Vec<(String, String)> = Vec::new();
    let mut frame = 0usize;
    let mut saw_result = false;
    let mut samples: Vec<BenchSample> = Vec::new();
    loop {
        buf.clear();
        match reader.read_line(&mut buf) {
            Ok(0) => break,
            Ok(_) => {}
            Err(e) => {
                live.finish();
                eprintln!("rnx bench: cannot read results: {e}");
                let _ = child.wait();
                return (1, samples);
            }
        }
        let line = buf.trim_end_matches(['\n', '\r']).to_string();
        if let Some(name) = line.strip_prefix("  ↻ bench ") {
            current = Some(name.trim().to_string());
            live.set(bench_rows(
                &theme,
                &package,
                done,
                started.elapsed().as_secs_f64() * 1000.0,
                current.as_deref(),
                &recent,
                frame,
            ));
            frame += 1;
            continue;
        }
        if let Some((name, detail)) = parse_bench_line(&line) {
            saw_result = true;
            if let Some(sample) = parse_bench_sample(&line) {
                samples.push(sample);
            }
            done += 1;
            current = None;
            recent.push((name, detail));
            if recent.len() > 4 {
                recent.remove(0);
            }
            live.suspend();
            println!("{}", format_bench_line(&theme, &line));
            let _ = std::io::stdout().flush();
            if live.enabled() {
                live.set(bench_rows(
                    &theme,
                    &package,
                    done,
                    started.elapsed().as_secs_f64() * 1000.0,
                    current.as_deref(),
                    &recent,
                    frame,
                ));
            }
        } else if !line.trim().is_empty() {
            live.suspend();
            println!("{line}");
            let _ = std::io::stdout().flush();
            live.resume();
        }
    }
    let status = child.wait();
    live.finish();
    if !saw_result {
        if status.as_ref().map(|s| s.success()).unwrap_or(false) {
            match filter {
                Some(name) => eprintln!("No bench blocks matched `{name}`."),
                None => eprintln!("No bench blocks found."),
            }
            return (if filter.is_some() { 1 } else { 0 }, samples);
        }
        return (1, samples);
    }
    if !status.map(|s| s.success()).unwrap_or(false) {
        return (1, samples);
    }
    if !quiet {
        eprintln!(
            "{} {} benchmark block{} in {}.",
            theme.paint(diagnostics::theme::AuraColor::Purple, "Ran"),
            theme.paint(diagnostics::theme::AuraColor::Orange, &done.to_string()),
            if done == 1 { "" } else { "s" },
            theme.paint(
                diagnostics::theme::AuraColor::Orange,
                &cli::term::human_duration_ms(started.elapsed().as_secs_f64() * 1000.0)
            )
        );
    }
    (0, samples)
}

struct BenchSample {
    name: String,
    mean_ns: f64,
    sd_ns: f64,
    iters: u64,
}

#[derive(serde::Serialize, serde::Deserialize)]
struct BaselineFile {
    schema: u32,
    benches: Vec<BaselineBench>,
}

#[derive(serde::Serialize, serde::Deserialize)]
struct BaselineBench {
    name: String,
    mean_ns: f64,
    sd_ns: f64,
    iters: u64,
}

fn parse_bench_sample(line: &str) -> Option<BenchSample> {
    let parts = parse_bench_parts(line)?;
    let mean_ns = parts.mean.trim().parse::<f64>().ok()?;
    let sd_ns = parts.sd.trim().parse::<f64>().ok()?;
    let iters = parts.iters.trim().parse::<u64>().ok()?;
    if !mean_ns.is_finite() || !sd_ns.is_finite() {
        return None;
    }
    Some(BenchSample {
        name: parts.name.trim().to_string(),
        mean_ns,
        sd_ns,
        iters,
    })
}

fn load_baseline(path: &Path) -> Result<BaselineFile, String> {
    let text = std::fs::read_to_string(path)
        .map_err(|e| format!("cannot read baseline {}: {e}", path.display()))?;
    let baseline: BaselineFile = serde_json::from_str(&text)
        .map_err(|e| format!("cannot parse baseline {}: {e}", path.display()))?;
    if baseline.schema != 1 {
        return Err(format!(
            "baseline {} has schema {} (expected 1)",
            path.display(),
            baseline.schema
        ));
    }
    let mut seen = std::collections::BTreeSet::new();
    for bench in &baseline.benches {
        if !bench.mean_ns.is_finite() || bench.mean_ns < 0.0 {
            return Err(format!(
                "baseline {} has invalid mean_ns for bench {}",
                path.display(),
                bench.name
            ));
        }
        if !bench.sd_ns.is_finite() || bench.sd_ns < 0.0 {
            return Err(format!(
                "baseline {} has invalid sd_ns for bench {}",
                path.display(),
                bench.name
            ));
        }
        if !seen.insert(bench.name.as_str()) {
            return Err(format!(
                "baseline {} has duplicate bench {}",
                path.display(),
                bench.name
            ));
        }
    }
    Ok(baseline)
}

fn write_baseline(path: &Path, results: &[BenchSample]) -> Result<(), String> {
    let file = BaselineFile {
        schema: 1,
        benches: results
            .iter()
            .map(|s| BaselineBench {
                name: s.name.clone(),
                mean_ns: s.mean_ns,
                sd_ns: s.sd_ns,
                iters: s.iters,
            })
            .collect(),
    };
    let mut text = serde_json::to_string_pretty(&file)
        .map_err(|e| format!("cannot serialize baseline {}: {e}", path.display()))?;
    text.push('\n');
    let parent = path.parent().filter(|p| !p.as_os_str().is_empty());
    if let Some(parent) = parent {
        std::fs::create_dir_all(parent).map_err(|e| {
            format!(
                "cannot create {} for baseline {}: {e}",
                parent.display(),
                path.display()
            )
        })?;
    }
    let file_name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| "baseline.json".to_string());
    let tmp_name = format!("{file_name}.tmp.{}", std::process::id());
    let tmp = match parent {
        Some(parent) => parent.join(&tmp_name),
        None => PathBuf::from(&tmp_name),
    };
    std::fs::write(&tmp, &text)
        .map_err(|e| format!("cannot write baseline {}: {e}", tmp.display()))?;
    if let Err(e) = std::fs::rename(&tmp, path) {
        let _ = std::fs::remove_file(&tmp);
        return Err(format!("cannot write baseline {}: {e}", path.display()));
    }
    Ok(())
}

fn compare_results(
    baseline: &BaselineFile,
    current: &[BenchSample],
    path: &Path,
    tolerance: f64,
) -> i32 {
    let by_name: std::collections::BTreeMap<&str, &BaselineBench> = baseline
        .benches
        .iter()
        .map(|b| (b.name.as_str(), b))
        .collect();
    let current_names: std::collections::BTreeSet<&str> =
        current.iter().map(|s| s.name.as_str()).collect();
    let mut regressions = 0usize;
    let mut missing = 0usize;
    for sample in current {
        match by_name.get(sample.name.as_str()) {
            Some(base) => {
                let delta = if base.mean_ns == 0.0 {
                    if sample.mean_ns == 0.0 {
                        0.0
                    } else {
                        f64::INFINITY
                    }
                } else {
                    (sample.mean_ns - base.mean_ns) / base.mean_ns * 100.0
                };
                let regressed = delta > tolerance;
                if regressed {
                    regressions += 1;
                }
                eprintln!(
                    "bench {} baseline {} current {} ({:+.1}%){}",
                    sample.name,
                    fmt_ns(base.mean_ns),
                    fmt_ns(sample.mean_ns),
                    delta,
                    if regressed { " regression" } else { "" }
                );
            }
            None => {
                missing += 1;
                eprintln!("bench {} not in baseline {}", sample.name, path.display());
            }
        }
    }
    for base in &baseline.benches {
        if !current_names.contains(base.name.as_str()) {
            missing += 1;
            eprintln!(
                "bench {} baseline {} not run",
                base.name,
                fmt_ns(base.mean_ns)
            );
        }
    }
    if regressions == 0 && missing == 0 {
        eprintln!(
            "rnx bench: compared {} benches against {}: no regressions beyond {:.1}% tolerance",
            current.len(),
            path.display(),
            tolerance
        );
        0
    } else {
        eprintln!(
            "rnx bench: compared {} benches against {}: {} regression(s) beyond {:.1}% tolerance, {} missing",
            current.len(),
            path.display(),
            regressions,
            tolerance,
            missing
        );
        1
    }
}

fn fmt_ns(v: f64) -> String {
    if v >= 100.0 {
        format!("{v:.1}")
    } else if v >= 1.0 {
        format!("{v:.2}")
    } else if v >= 0.01 {
        format!("{v:.3}")
    } else {
        format!("{v:.4}")
    }
}

struct BenchResult<'a> {
    name: &'a str,
    mean: &'a str,
    sd: &'a str,
    iters: &'a str,
}

fn parse_bench_parts(line: &str) -> Option<BenchResult<'_>> {
    let rest = line.strip_prefix("bench ")?;
    let (name, tail) = rest.split_once(" ... ")?;
    let mean_end = tail.find(" ns/iter")?;
    let mean = &tail[..mean_end];
    let after = &tail[mean_end + " ns/iter".len()..];
    let sd = after.strip_prefix(" (+/- ").and_then(|r| r.split(')').next())?;
    let iters = line
        .rsplit('[')
        .next()
        .and_then(|s| s.strip_suffix(" iters]"))?;
    Some(BenchResult {
        name: name.trim(),
        mean,
        sd,
        iters,
    })
}

fn bench_number(text: &str) -> String {
    match text.trim().parse::<f64>() {
        Ok(v) => fmt_ns(v),
        Err(_) => text.trim().to_string(),
    }
}

fn parse_bench_line(line: &str) -> Option<(String, String)> {
    let parts = parse_bench_parts(line)?;
    let iters = parts
        .iters
        .parse::<u64>()
        .map(cli::term::human_count)
        .unwrap_or_else(|_| parts.iters.to_string());
    Some((
        parts.name.to_string(),
        format!("{} ns/iter {iters} iters", bench_number(parts.mean)),
    ))
}

fn format_bench_line(theme: &diagnostics::theme::AuraTheme, line: &str) -> String {
    let Some(parts) = parse_bench_parts(line) else {
        return line.to_string();
    };
    let iters = parts
        .iters
        .parse::<u64>()
        .map(cli::term::human_count)
        .unwrap_or_else(|_| parts.iters.to_string());
    format!(
        "{} ... {}{}{}{}",
        theme.paint(
            diagnostics::theme::AuraColor::Cyan,
            &format!("bench {}", parts.name)
        ),
        theme.paint(
            diagnostics::theme::AuraColor::Orange,
            &bench_number(parts.mean)
        ),
        theme.paint(diagnostics::theme::AuraColor::Muted, " ns/iter"),
        theme.paint(
            diagnostics::theme::AuraColor::Muted,
            &format!(" (+/- {})", bench_number(parts.sd))
        ),
        theme.paint(
            diagnostics::theme::AuraColor::Muted,
            &format!(" [{iters} iters]")
        )
    )
}

fn bench_rows(
    theme: &diagnostics::theme::AuraTheme,
    package: &str,
    done: u64,
    elapsed_ms: f64,
    current: Option<&str>,
    recent: &[(String, String)],
    frame: usize,
) -> Vec<String> {
    let width = cli::term::width();
    let mark = if current.is_some() {
        cli::term::Mark::Running(frame)
    } else {
        cli::term::Mark::Done
    };
    let mut rows = vec![cli::term::row(
        theme,
        mark,
        &format!("bench {package}"),
        &format!(
            "{done} done  {}",
            cli::term::human_duration_ms(elapsed_ms)
        ),
        width,
    )];
    if let Some(name) = current {
        rows.push(cli::term::row(theme, mark, name, "", width));
    }
    for (name, detail) in recent {
        rows.push(cli::term::row(
            theme,
            cli::term::Mark::Done,
            name,
            detail,
            width,
        ));
    }
    rows
}

fn build_harness(
    exe: &Path,
    pkg_root: &Path,
    filter: Option<&str>,
    jobs: Option<usize>,
    memory_cap: Option<u64>,
    verbose: bool,
    quiet: bool,
) -> Result<PathBuf, String> {
    let mut build = std::process::Command::new(exe);
    build.env(cli::test_runner::CHILD_WORKER_ENV, "1");
    build.env_remove(cli::test_runner::CHILD_WORKER_CONFIG_ENV);
    build
        .arg("build")
        .arg("--release")
        .arg("--bench-harness")
        .arg(filter.unwrap_or(""))
        .current_dir(pkg_root);
    if let Some(j) = jobs {
        build.arg("--jobs").arg(j.to_string());
    }
    if let Some(m) = memory_cap {
        build.arg("--memory-cap").arg(m.to_string());
    }
    if quiet {
        build.arg("--quiet");
    }
    let out = build
        .output()
        .map_err(|e| format!("rnx bench: cannot start the compiler: {e}"))?;
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    if !out.status.success() {
        return Err(format!("{stdout}{stderr}").trim_end().to_string());
    }
    if !stderr.trim().is_empty() {
        eprint!("{stderr}");
    }
    let artifact = artifact_from(&stdout)
        .ok_or_else(|| format!("rnx bench: no artifact for {}", pkg_root.display()))?;
    if verbose {
        eprintln!("rnx bench: {}", artifact.display());
    }
    Ok(artifact)
}
