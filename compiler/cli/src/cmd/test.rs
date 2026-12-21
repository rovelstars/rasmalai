use super::*;

const SKIP_ENV: &str = "RNX_TEST_SKIP";

fn json_escape(s: &str) -> String {
    cli::test_runner::json_escape(s)
}

fn group_by_file(
    listed: &[cli::ListedTest],
) -> Vec<(String, Vec<String>)> {
    let mut groups: Vec<(String, Vec<String>)> = Vec::new();
    for test in listed {
        match groups.iter_mut().find(|(file, _)| *file == test.file) {
            Some((_, names)) => names.push(test.name.clone()),
            None => groups.push((test.file.clone(), vec![test.name.clone()])),
        }
    }
    groups
}

fn escape_rnx_string_literal(value: &str) -> String {
    let mut out = String::with_capacity(value.len() + 2);
    out.push('"');
    for ch in value.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{{{:x}}}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

fn rewrite_inline_snapshots(
    pkg_root: &std::path::Path,
    events: &[cli::test_runner::InlineSnapshot],
) -> usize {
    let mut by_file: Vec<(String, Vec<cli::test_runner::InlineSnapshot>)> = Vec::new();
    for event in events {
        match by_file.iter_mut().find(|(file, _)| *file == event.file) {
            Some((_, items)) => items.push(event.clone()),
            None => by_file.push((event.file.clone(), vec![event.clone()])),
        }
    }
    let mut rewritten = 0usize;
    for (file, items) in &by_file {
        let path = pkg_root.join(file);
        let Ok(src) = std::fs::read_to_string(&path) else {
            eprintln!("inline snapshot: cannot read {}", path.display());
            continue;
        };
        let mut replacements: Vec<(usize, usize, String)> = Vec::new();
        for event in items {
            let mut parts = event.key.rsplitn(3, '#');
            let (Some(end_text), Some(start_text)) = (parts.next(), parts.next()) else {
                continue;
            };
            let (Ok(start), Ok(end)) = (start_text.parse::<usize>(), end_text.parse::<usize>())
            else {
                continue;
            };
            if start >= end || end > src.len() {
                eprintln!("inline snapshot: stale span for {} in {file}; rerun `rnx test -u`", event.key);
                continue;
            }
            if src[start..end].contains('\n') {
                eprintln!(
                    "inline snapshot: refusing to rewrite a multiline argument in {file}; \
                     keep the assertInlineSnapshot argument on one line"
                );
                continue;
            }
            replacements.push((start, end, escape_rnx_string_literal(&event.value)));
        }
        if replacements.is_empty() {
            continue;
        }
        replacements.sort_by(|a, b| b.0.cmp(&a.0));
        let mut next = src.clone();
        for (start, end, text) in &replacements {
            next.replace_range(start..end, text);
        }
        if frontend::parser::Parser::parse_module(&next).is_err()
            || frontend::fmt::format_source(&next).is_err()
        {
            eprintln!("inline snapshot: rewrite of {file} would not parse or format; leaving it unchanged");
            continue;
        }
        if std::fs::write(&path, &next).is_ok() {
            rewritten += replacements.len();
        } else {
            eprintln!("inline snapshot: cannot write {}", path.display());
        }
    }
    rewritten
}

pub(super) fn run_test(
    filter_tokens: Vec<String>,
    package: Vec<String>,
    projects: Vec<String>,
    skip: Vec<String>,
    list: bool,
    json: bool,
    opt_level: String,
    backend: String,
    exact: bool,
    nocapture: bool,
    jobs: Option<usize>,
    memory_cap: Option<u64>,
    verbose: bool,
    quiet: bool,
    _no_color: bool,
    cpu_versions: Option<cli::args::CpuVersionsArg>,
    workspace: bool,
    reporter: Vec<String>,
    output_file: Vec<std::path::PathBuf>,
    timeout: Option<u64>,
    retries: usize,
    rerun_failed: bool,
    bail: Option<usize>,
    max_failures: Option<usize>,
    shuffle: bool,
    shuffle_files: bool,
    shuffle_tests: bool,
    seed: Option<u64>,
    update_snapshots: bool,
    bench: bool,
    watch: bool,
    related: Vec<std::path::PathBuf>,
    changed_since: Option<String>,
    coverage: bool,
    coverage_threshold: Option<f64>,
    coverage_threshold_per_file: Option<f64>,
) {
            frontend::macros::set_test_mode(true);
            let opt_level = parse_opt_level(&opt_level);
            let mut backend = match backend.as_str() {
                "interpreter" => cli::TestBackend::Interpreter,
                "cranelift" => cli::TestBackend::Cranelift,
                "llvm" => cli::TestBackend::Llvm,
                other => {
                    eprintln!("unknown backend `{other}`");
                    std::process::exit(2);
                }
            };
            if coverage {
                backend = cli::TestBackend::Interpreter;
                eprintln!("coverage: interpreter counters only; the JIT backends have no coverage counters");
                unsafe {
                    std::env::set_var(cli::test_runner::COVERAGE_ENV, "1");
                }
            }
            if json && !list {
                eprintln!("--json requires --list");
                std::process::exit(2);
            }
            let reporter_specs = match cli::test_runner::build_reporters(&reporter, &output_file) {
                Ok(specs) => specs,
                Err(e) => {
                    eprintln!("{e}");
                    std::process::exit(2);
                }
            };
            let bail_n = bail.or(max_failures).filter(|n| *n > 0);
            let shuffle_files_on = shuffle || shuffle_files;
            let shuffle_tests_on = shuffle || shuffle_tests;
            let seed_value = if shuffle_files_on || shuffle_tests_on {
                Some(seed.unwrap_or_else(cli::test_runner::default_seed))
            } else {
                seed
            };
            if (shuffle_files_on || shuffle_tests_on)
                && let Some(value) = seed_value
            {
                eprintln!("shuffle seed: {value}");
            }
            let mut project_specs = package;
            project_specs.extend(projects);
            let mut filter: Option<String> = None;
            for token in filter_tokens {
                if token.starts_with('@') {
                    project_specs.push(token);
                } else if filter.is_none() {
                    filter = Some(token);
                } else {
                    eprintln!("unexpected argument `{token}`: pass at most one test filter");
                    std::process::exit(2);
                }
            }
            let mut effective_skip = skip;
            if let Ok(env_skip) = std::env::var(SKIP_ENV) {
                effective_skip.extend(
                    env_skip
                        .split('\n')
                        .filter(|s| !s.is_empty())
                        .map(str::to_string),
                );
            }
            let targets = if workspace {
                cli::test_targets_workspace().unwrap_or_else(|e| {
                    eprintln!("{e}");
                    std::process::exit(1);
                })
            } else {
                cli::test_targets_multi(&project_specs).unwrap_or_else(|e| {
                    eprintln!("{e}");
                    std::process::exit(1);
                })
            };
            let changed_files: Option<Vec<std::path::PathBuf>> = if !related.is_empty() {
                Some(related.clone())
            } else if let Some(git_ref) = &changed_since {
                let cwd = std::env::current_dir().unwrap_or_else(|_| std::path::PathBuf::from("."));
                match cli::test_runner::changed_since_git(&cwd, git_ref) {
                    Ok(files) => Some(files),
                    Err(e) => {
                        eprintln!("{e}");
                        std::process::exit(1);
                    }
                }
            } else {
                None
            };
            if list {
                let theme = diagnostics::theme::AuraTheme::active();
                let multi = targets.len() > 1;
                let mut rows: Vec<String> = Vec::new();
                let mut rng = seed_value.map(cli::test_runner::SimpleRng::new);
                for (pkg_root, cfg) in &targets {
                    let mut listed = match cli::list_tests(
                        pkg_root,
                        filter.as_deref(),
                        exact,
                        &effective_skip,
                    ) {
                        Ok(l) => l,
                        Err(errs) => {
                            print!(
                                "{}",
                                cli::report::render_compile_failure(
                                    &theme,
                                    pkg_root,
                                    &cli::report::CompileFailure::new(errs, None)
                                )
                            );
                            std::process::exit(1);
                        }
                    };
                    if let Some(changed) = &changed_files {
                        let files: Vec<String> = {
                            let mut seen: Vec<String> = Vec::new();
                            for t in &listed {
                                if !seen.contains(&t.file) {
                                    seen.push(t.file.clone());
                                }
                            }
                            seen
                        };
                        let rel = cli::test_runner::related_test_files(pkg_root, &cfg.name, &files, changed);
                        listed.retain(|t| rel.contains(&t.file));
                    }
                    if shuffle_files_on || shuffle_tests_on {
                        let originals: std::collections::HashMap<(String, String), cli::ListedTest> =
                            listed
                                .iter()
                                .map(|t| ((t.file.clone(), t.name.clone()), t.clone()))
                                .collect();
                        let mut groups = group_by_file(&listed);
                        if shuffle_files_on
                            && let Some(rng) = rng.as_mut()
                        {
                            rng.shuffle(&mut groups);
                        }
                        listed.clear();
                        for (file, mut names) in groups {
                            if shuffle_tests_on
                                && let Some(rng) = rng.as_mut()
                            {
                                rng.shuffle(&mut names);
                            }
                            for name in names {
                                if let Some(orig) = originals.get(&(file.clone(), name.clone())) {
                                    listed.push(orig.clone());
                                } else {
                                    listed.push(cli::ListedTest {
                                        file: file.clone(),
                                        name,
                                        span: diagnostics::Span { start: 0, end: 0 },
                                        ignored: false,
                                        serial: false,
                                        concurrent: false,
                                        reason: String::new(),
                                    });
                                }
                            }
                        }
                    }
                    for t in &listed {
                        let suffix = if t.ignored {
                            if t.reason.is_empty() {
                                " [ignored]".to_string()
                            } else {
                                format!(" [ignored: {}]", t.reason)
                            }
                        } else if t.serial {
                            " [serial]".to_string()
                        } else if t.concurrent {
                            " [concurrent]".to_string()
                        } else {
                            String::new()
                        };
                        if json {
                            rows.push(format!(
                                "{{\"package\":\"{}\",\"file\":\"{}\",\"name\":\"{}\",\"ignored\":{},\"serial\":{},\"concurrent\":{}}}",
                                json_escape(&cfg.name),
                                json_escape(&t.file),
                                json_escape(&t.name),
                                t.ignored,
                                t.serial,
                                t.concurrent
                            ));
                        } else if multi {
                            println!("{} {} > {}{suffix}", cfg.name, t.file, t.name);
                        } else {
                            println!("{} > {}{suffix}", t.file, t.name);
                        }
                    }
                }
                if json {
                    println!("[{}]", rows.join(","));
                }
                std::process::exit(0);
            }
            if !effective_skip.is_empty() && !cli::test_runner::is_worker() {
                unsafe {
                    std::env::set_var(SKIP_ENV, effective_skip.join("\n"));
                }
            }
            let test_roots: Vec<std::path::PathBuf> =
                targets.iter().map(|(pkg_root, _)| pkg_root.clone()).collect();
            for root in &test_roots {
                frontend::cache::register_project_root(
                    &frontend::cache::global_cache_dir(),
                    root,
                    None,
                    frontend::cache::unix_now_secs(),
                );
            }
            if verbose {
                eprintln!("rnx: testing {} target(s)", targets.len());
                eprintln!(
                    "rnx: jobs={} memory-cap={} bytes",
                    cli::resolve_jobs(jobs),
                    cli::resolve_memory_cap(memory_cap)
                );
            }
            let cfg = cli::CompileConfig {
                time_passes: false,
                trace: None,
                perf_map: false,
                debug: false,
                jobs: cli::resolve_jobs(jobs),
                memory_cap: cli::resolve_memory_cap(memory_cap),
                expand_macros: false,
                perf_scan: false,
                bench_harness: None,
                cpu_versions: cli::args::resolve_cpu_versions(cpu_versions),
            };
            if cli::test_runner::is_worker() {
                let only_file = cli::test_runner::worker_file();
                let order = cli::test_runner::worker_order();
                let theme = diagnostics::theme::AuraTheme::active();
                // A coverage run must not reuse the uninstrumented LIR
                // cache; the cache is only consulted when the skip set is
                // empty, so a sentinel that matches no test name keeps
                // coverage runs on the instrumented path.
                if cli::test_runner::coverage_enabled() && effective_skip.is_empty() {
                    effective_skip.push("\u{1}__rnx_coverage_no_skip__".to_string());
                }
                let mut code = 0;
                for (pkg_root, _) in &targets {
                    let (lowered, mut profiler, _test_count) = match cli::load_test_program_cfg_failure_skip_only(
                        pkg_root,
                        filter.as_deref(),
                        exact,
                        opt_level,
                        &cfg,
                        &effective_skip,
                        only_file.as_deref(),
                        order.as_deref(),
                    ) {
                        Ok(l) => l,
                        Err(errs) => {
                            eprint!(
                                "{}",
                                cli::report::render_compile_failure(&theme, pkg_root, &errs)
                            );
                            std::process::exit(1);
                        }
                    };
                    match cli::run_test_harness_cfg(lowered, backend, &cfg, &mut profiler) {
                        cli::TestOutcome::Completed { output, failed } => {
                            for line in &output {
                                println!("{}", line);
                            }
                            if failed != 0 {
                                code = 1;
                            }
                        }
                        cli::TestOutcome::Compile(failure) => {
                            eprint!(
                                "{}",
                                cli::report::render_compile_failure(&theme, pkg_root, &failure)
                            );
                            std::process::exit(1);
                        }
                        cli::TestOutcome::Runtime(m) => {
                            eprintln!("error: {m}");
                            std::process::exit(1);
                        }
                    }
                }
                std::process::exit(code);
            }
            if watch_requested(watch) {
                let code = run_watch_loop(WatchLoopArgs {
                    targets: &targets,
                    project_specs: &project_specs,
                    workspace,
                    filter: filter.clone(),
                    skip: effective_skip.clone(),
                    opt_level,
                    backend: backend_name(&backend),
                    exact,
                    jobs,
                    memory_cap,
                    timeout,
                    retries,
                    bail_n,
                    shuffle: shuffle_files_on || shuffle_tests_on,
                    seed: seed_value,
                    update_snapshots,
                    bench,
                    reporter: &reporter,
                    output_file: &output_file,
                    nocapture,
                    quiet,
                    verbose,
                    coverage,
                    coverage_threshold,
                    coverage_threshold_per_file,
                    initial_related: changed_files.clone(),
                });
                std::process::exit(code);
            }
            let store_path = cli::test_runner::results_store_path();
            let stored = cli::test_runner::load_stored_results(&store_path);
            let failed_keys: std::collections::HashSet<(String, String, String)> = stored
                .iter()
                .filter(|r| r.status == cli::test_runner::Status::Fail)
                .map(|r| (r.package.clone(), r.file.clone(), r.name.clone()))
                .collect();
            let theme = diagnostics::theme::AuraTheme::active();
            let mut rng = seed_value.map(cli::test_runner::SimpleRng::new);
            let mut results_all: Vec<cli::test_runner::TestResult> = Vec::new();
            let mut coverage_by_target: Vec<(std::path::PathBuf, cli::test_runner::CoverageData)> =
                Vec::new();
            let mut bail_hit = false;
            'targets: for (pkg_root, cfg) in &targets {
                let listed = match cli::list_tests(
                    pkg_root,
                    filter.as_deref(),
                    exact,
                    &effective_skip,
                ) {
                    Ok(l) => l,
                    Err(errs) => {
                        eprint!(
                            "{}",
                            cli::report::render_compile_failure(
                                &theme,
                                pkg_root,
                                &cli::report::CompileFailure::new(errs, None)
                            )
                        );
                        std::process::exit(1);
                    }
                };
                let mut groups = group_by_file(&listed);
                let serial_flags: std::collections::BTreeMap<String, bool> = listed
                    .iter()
                    .map(|t| (t.name.clone(), t.serial || t.ignored))
                    .collect();
                let mut cov_target = cli::test_runner::CoverageData::default();
                if let Some(changed) = &changed_files {
                    let files: Vec<String> = groups.iter().map(|(file, _)| file.clone()).collect();
                    let rel = cli::test_runner::related_test_files(
                        pkg_root,
                        &cfg.name,
                        &files,
                        changed,
                    );
                    groups.retain(|(file, _)| rel.contains(file));
                }
                if rerun_failed {
                    groups.retain(|(file, names)| {
                        names.iter().any(|name| {
                            failed_keys.contains(&(cfg.name.clone(), file.clone(), name.clone()))
                        })
                    });
                    for (file, names) in groups.iter_mut() {
                        names.retain(|name| {
                            failed_keys.contains(&(cfg.name.clone(), file.clone(), name.clone()))
                        });
                    }
                }
                if !shuffle_files_on && !stored.is_empty() {
                    let mut totals: std::collections::HashMap<(String, String), f64> =
                        std::collections::HashMap::new();
                    for r in &stored {
                        *totals.entry((r.package.clone(), r.file.clone())).or_insert(0.0) += r.ms;
                    }
                    groups.sort_by(|a, b| {
                        let ta = totals.get(&(cfg.name.clone(), a.0.clone())).copied().unwrap_or(0.0);
                        let tb = totals.get(&(cfg.name.clone(), b.0.clone())).copied().unwrap_or(0.0);
                        tb.partial_cmp(&ta).unwrap_or(std::cmp::Ordering::Equal)
                    });
                }
                if shuffle_files_on
                    && let Some(rng) = rng.as_mut()
                {
                    rng.shuffle(&mut groups);
                }
                let req = cli::test_runner::RunRequest {
                    pkg_root: pkg_root.clone(),
                    package: cfg.name.clone(),
                    filter: filter.clone(),
                    opt_level: opt_level.to_string(),
                    backend: backend_name(&backend).to_string(),
                    exact,
                    jobs,
                    memory_cap,
                    timeout_ms: timeout,
                    config_fingerprint: cli::test_runner::worker_config_fingerprint(
                        cfg,
                        opt_level,
                        jobs,
                        memory_cap,
                    ),
                    update_snapshots,
                    coverage,
                };
                for (file, names) in &groups {
                    if bail_hit {
                        break 'targets;
                    }
                    let mut order_names = names.clone();
                    if shuffle_tests_on
                        && let Some(rng) = rng.as_mut()
                    {
                        rng.shuffle(&mut order_names);
                    }
                    let mut file_results: Vec<cli::test_runner::TestResult> = Vec::new();
                    let mut attempts_done = 0usize;
                    loop {
                        let mut outcome = cli::test_runner::run_file_segments(
                            &req,
                            file,
                            &order_names,
                            &serial_flags,
                        );
                        if outcome.snapshots_written > 0 {
                            eprintln!(
                                "snapshots updated: {} written",
                                outcome.snapshots_written
                            );
                        }
                        if update_snapshots
                            && attempts_done == 0
                            && !outcome.inline_snapshots.is_empty()
                        {
                            let rewritten = rewrite_inline_snapshots(
                                pkg_root,
                                &outcome.inline_snapshots,
                            );
                            if rewritten > 0 {
                                eprintln!("inline snapshots updated: {rewritten} rewritten");
                                outcome = cli::test_runner::run_file_segments(
                                    &req,
                                    file,
                                    &order_names,
                                    &serial_flags,
                                );
                                if outcome.snapshots_written > 0 {
                                    eprintln!(
                                        "snapshots updated: {} written",
                                        outcome.snapshots_written
                                    );
                                }
                            }
                        }
                        cov_target.merge_outcome(&outcome);
                        cli::test_runner::merge_attempt(&mut file_results, outcome.results);
                        attempts_done += 1;
                        let any_fail = file_results
                            .iter()
                            .any(|r| r.status == cli::test_runner::Status::Fail);
                        if !any_fail || attempts_done > retries {
                            break;
                        }
                    }
                    results_all.extend(file_results);
                    if let Some(limit) = bail_n {
                        let (_, failed, _) = cli::test_runner::summarize(&results_all);
                        if failed >= limit {
                            bail_hit = true;
                        }
                    }
                }
                if coverage {
                    coverage_by_target.push((pkg_root.clone(), cov_target));
                }
            }
            let mut had_write_error = false;
            for spec in &reporter_specs {
                let mut text =
                    cli::test_runner::render_reporter(spec, &results_all, nocapture);
                if quiet && spec.name == "spec" {
                    text = text
                        .lines()
                        .filter(|line| line.starts_with("tests:"))
                        .collect::<Vec<_>>()
                        .join("\n");
                    if !text.is_empty() {
                        text.push('\n');
                    }
                }
                match &spec.output_file {
                    Some(path) => {
                        if let Some(parent) = path.parent()
                            && !parent.as_os_str().is_empty()
                        {
                            let _ = std::fs::create_dir_all(parent);
                        }
                        if let Err(e) = std::fs::write(path, &text) {
                            eprintln!("error: cannot write {}: {e}", path.display());
                            had_write_error = true;
                        }
                    }
                    None => {
                        if spec.name == "spec" {
                            for line in text.lines() {
                                println!("{}", cli::telemetry::colorize_test_line(&theme, line));
                            }
                        } else {
                            print!("{text}");
                        }
                    }
                }
            }
            if reporter_specs.iter().any(|s| s.name == "github-actions") {
                cli::test_runner::append_github_summary(&results_all);
            }
            let to_store: Vec<cli::test_runner::TestResult> = if rerun_failed {
                let mut merged: Vec<cli::test_runner::TestResult> = stored
                    .iter()
                    .filter(|r| {
                        !failed_keys.contains(&(r.package.clone(), r.file.clone(), r.name.clone()))
                    })
                    .cloned()
                    .collect();
                merged.extend(results_all.iter().cloned());
                merged
            } else {
                results_all.clone()
            };
            cli::test_runner::store_results(&store_path, &to_store);
            let mut coverage_failed = false;
            if coverage {
                for (root, data) in &coverage_by_target {
                    let rows = cli::test_runner::coverage_rows(data, root);
                    print!("{}", cli::test_runner::render_coverage_table(&rows));
                    let cov_dir = root.join(".rnx-cache").join("coverage");
                    if let Err(e) = std::fs::create_dir_all(&cov_dir) {
                        eprintln!("coverage: cannot create {}: {e}", cov_dir.display());
                        coverage_failed = true;
                    } else {
                        let lcov_path = cov_dir.join("lcov.info");
                        if let Err(e) = std::fs::write(
                            &lcov_path,
                            cli::test_runner::render_coverage_lcov(&rows, data, root),
                        ) {
                            eprintln!("coverage: cannot write {}: {e}", lcov_path.display());
                            coverage_failed = true;
                        }
                        let json_path = cov_dir.join("coverage.json");
                        if let Err(e) = std::fs::write(
                            &json_path,
                            cli::test_runner::render_coverage_json(&rows),
                        ) {
                            eprintln!("coverage: cannot write {}: {e}", json_path.display());
                            coverage_failed = true;
                        }
                    }
                    let total_lines: usize = rows.iter().map(|r| r.total_lines).sum();
                    let covered_lines: usize = rows.iter().map(|r| r.covered_lines).sum();
                    let lines_pct = cli::test_runner::coverage_pct(covered_lines, total_lines);
                    if let Some(threshold) = coverage_threshold
                        && lines_pct < threshold
                    {
                        eprintln!(
                            "ERROR Coverage for lines ({lines_pct:.2}%) does not meet threshold ({threshold}%)"
                        );
                        coverage_failed = true;
                    }
                    if let Some(threshold) = coverage_threshold_per_file {
                        for row in &rows {
                            let pct = cli::test_runner::coverage_pct(
                                row.covered_lines,
                                row.total_lines,
                            );
                            if pct < threshold {
                                eprintln!(
                                    "ERROR Coverage for lines in {} ({pct:.2}%) does not meet threshold ({threshold}%)",
                                    row.file
                                );
                                coverage_failed = true;
                            }
                        }
                    }
                }
            }
            let (_, failed_total, _) = cli::test_runner::summarize(&results_all);
            let mut code = if failed_total > 0 || had_write_error || coverage_failed {
                1
            } else {
                0
            };
            if results_all.is_empty() && rerun_failed {
                eprintln!("no previously failed tests recorded");
            }
            if results_all.is_empty() && changed_files.is_some() {
                eprintln!("no tests related to the changed files");
                code = 1;
            } else if results_all.is_empty()
                && (filter.is_some() || !effective_skip.is_empty())
            {
                eprintln!("no tests matched the filter");
                code = 1;
            }
            if bench {
                let exe = std::env::current_exe()
                    .unwrap_or_else(|_| std::path::PathBuf::from("rnx"));
                for root in &test_roots {
                    let mut cmd = std::process::Command::new(&exe);
                    cmd.arg("bench").current_dir(root);
                    cmd.env_remove(cli::test_runner::WORKER_ENV);
                    cmd.env_remove(cli::test_runner::FILE_ENV);
                    cmd.env_remove(cli::test_runner::ORDER_ENV);
                    cmd.env_remove(frontend::harness::SUPPRESS_SETUP_ENV);
                    match cmd.status() {
                        Ok(status) if status.success() => {}
                        Ok(status) => {
                            eprintln!("bench smoke failed for {}: {status}", root.display());
                            code = 1;
                        }
                        Err(e) => {
                            eprintln!("bench smoke failed for {}: {e}", root.display());
                            code = 1;
                        }
                    }
                }
            }
            super::cache::auto_gc_at_completion(
                &frontend::cache::global_cache_dir(),
                &test_roots,
            );
            std::process::exit(code);
}

const WATCH_CHILD_ENV: &str = "RNX_TEST_WATCH_CHILD";
const WATCH_ENV: &str = "RNX_TEST_WATCH";

fn watch_requested(flag: bool) -> bool {
    use std::io::IsTerminal;
    if std::env::var_os(WATCH_CHILD_ENV).is_some() || cli::test_runner::is_worker() {
        return false;
    }
    if std::env::var(WATCH_ENV).is_ok_and(|value| value == "1") {
        return true;
    }
    if std::env::var(WATCH_ENV).is_ok_and(|value| value == "0") {
        return false;
    }
    let ci = std::env::var("CI").is_ok_and(|value| !value.is_empty() && value != "0")
        || std::env::var("GITHUB_ACTIONS").is_ok_and(|value| value == "true");
    if ci {
        if flag {
            eprintln!("watch: CI detected; running once instead of watching");
        }
        return false;
    }
    let interactive = std::io::stdin().is_terminal() && std::io::stdout().is_terminal();
    if !interactive {
        if flag {
            eprintln!("watch: not an interactive terminal; running once instead of watching (set RNX_TEST_WATCH=1 to force)");
        }
        return false;
    }
    true
}

struct WatchLoopArgs<'a> {
    targets: &'a [(std::path::PathBuf, std::sync::Arc<frontend::project::ProjectConfig>)],
    project_specs: &'a [String],
    workspace: bool,
    filter: Option<String>,
    skip: Vec<String>,
    opt_level: u8,
    backend: &'static str,
    exact: bool,
    jobs: Option<usize>,
    memory_cap: Option<u64>,
    timeout: Option<u64>,
    retries: usize,
    bail_n: Option<usize>,
    shuffle: bool,
    seed: Option<u64>,
    update_snapshots: bool,
    bench: bool,
    reporter: &'a [String],
    output_file: &'a [std::path::PathBuf],
    nocapture: bool,
    quiet: bool,
    verbose: bool,
    coverage: bool,
    coverage_threshold: Option<f64>,
    coverage_threshold_per_file: Option<f64>,
    initial_related: Option<Vec<std::path::PathBuf>>,
}

#[derive(Default)]
struct WatchState {
    failed_only: bool,
    name_filter: Option<String>,
    projects_override: Option<Vec<String>>,
    update_once: bool,
    related_override: Option<Vec<std::path::PathBuf>>,
}

fn watch_child_args(args: &WatchLoopArgs<'_>, state: &WatchState) -> Vec<String> {
    let mut out: Vec<String> = vec!["test".to_string()];
    if args.workspace && state.projects_override.is_none() {
        out.push("--workspace".to_string());
    } else {
        let specs: &[String] = state.projects_override.as_deref().unwrap_or(args.project_specs);
        for spec in specs {
            out.push("--project".to_string());
            out.push(spec.clone());
        }
    }
    if let Some(filter) = state.name_filter.as_ref().or(args.filter.as_ref()) {
        out.push(filter.clone());
    }
    for skip in &args.skip {
        out.push("--skip".to_string());
        out.push(skip.clone());
    }
    out.push("-O".to_string());
    out.push(args.opt_level.to_string());
    out.push("--backend".to_string());
    out.push(args.backend.to_string());
    if args.exact {
        out.push("--exact".to_string());
    }
    if let Some(jobs) = args.jobs {
        out.push("--jobs".to_string());
        out.push(jobs.to_string());
    }
    if let Some(cap) = args.memory_cap {
        out.push("--memory-cap".to_string());
        out.push(cap.to_string());
    }
    if let Some(timeout) = args.timeout {
        out.push("--timeout".to_string());
        out.push(timeout.to_string());
    }
    if args.retries > 0 {
        out.push("--retries".to_string());
        out.push(args.retries.to_string());
    }
    if let Some(bail) = args.bail_n {
        out.push("--bail".to_string());
        out.push(bail.to_string());
    }
    if args.shuffle {
        out.push("--shuffle".to_string());
        if let Some(seed) = args.seed {
            out.push("--seed".to_string());
            out.push(seed.to_string());
        }
    }
    for (i, name) in args.reporter.iter().enumerate() {
        out.push("--reporter".to_string());
        out.push(name.clone());
        if let Some(path) = args.output_file.get(i) {
            out.push("--output-file".to_string());
            out.push(path.to_string_lossy().into_owned());
        }
    }
    if state.failed_only {
        out.push("--rerun-failed".to_string());
    }
    if args.update_snapshots || state.update_once {
        out.push("--update-snapshots".to_string());
    }
    if args.bench {
        out.push("--bench".to_string());
    }
    if args.coverage {
        out.push("--coverage".to_string());
        if let Some(threshold) = args.coverage_threshold {
            out.push("--coverage-threshold".to_string());
            out.push(threshold.to_string());
        }
        if let Some(threshold) = args.coverage_threshold_per_file {
            out.push("--coverage-threshold-per-file".to_string());
            out.push(threshold.to_string());
        }
    }
    if args.nocapture {
        out.push("--nocapture".to_string());
    }
    if args.quiet {
        out.push("--quiet".to_string());
    }
    if args.verbose {
        out.push("--verbose".to_string());
    }
    if let Some(paths) = state.related_override.as_ref().or(args.initial_related.as_ref()) {
        if !paths.is_empty() {
            out.push("--related".to_string());
            for path in paths {
                out.push(path.to_string_lossy().into_owned());
            }
        }
    }
    out
}

fn run_watch_child(args: &WatchLoopArgs<'_>, state: &WatchState) -> i32 {
    let exe = std::env::current_exe().unwrap_or_else(|_| std::path::PathBuf::from("rnx"));
    let mut cmd = std::process::Command::new(&exe);
    cmd.args(watch_child_args(args, state));
    cmd.env(WATCH_CHILD_ENV, "1");
    cmd.env_remove(cli::test_runner::WORKER_ENV);
    cmd.env_remove(cli::test_runner::FILE_ENV);
    cmd.env_remove(cli::test_runner::ORDER_ENV);
    cmd.env_remove(frontend::harness::SUPPRESS_SETUP_ENV);
    cmd.stdin(std::process::Stdio::null());
    match cmd.status() {
        Ok(status) => status.code().unwrap_or(1),
        Err(e) => {
            eprintln!("watch: cannot run tests: {e}");
            1
        }
    }
}

fn print_watch_waiting(last_code: i32, state: &WatchState) {
    let verdict = if last_code == 0 { "PASS" } else { "FAIL" };
    println!("\n {verdict}  Waiting for file changes...");
    if state.failed_only {
        println!("       rerunning failed tests only. press a to run all, q to quit");
    } else {
        println!("       press h to show help, press q to quit");
    }
    use std::io::Write;
    let _ = std::io::stdout().flush();
}

fn print_watch_help() {
    println!("watch keys:");
    println!("  h  show this help");
    println!("  f  rerun failed tests only (persists until a or r)");
    println!("  p  run only tests in files matching a substring");
    println!("  t  run only tests whose name contains a substring");
    println!("  w  run only projects whose name contains a substring");
    println!("  u  update snapshots on this run");
    println!("  a  run all tests (clear filters)");
    println!("  r  rerun with the current pattern");
    println!("  q  quit");
    use std::io::Write;
    let _ = std::io::stdout().flush();
}

fn run_watch_loop(args: WatchLoopArgs<'_>) -> i32 {
    use std::io::{BufRead, Write};
    use std::sync::mpsc;
    let mut watchers: Vec<cli::watcher::Watcher> = Vec::new();
    for (root, _) in args.targets {
        match cli::watcher::Watcher::new_tree(root) {
            Ok(watcher) => watchers.push(watcher),
            Err(e) => {
                eprintln!("watch: cannot watch {}: {e}; running once", root.display());
                return run_watch_child(&args, &WatchState::default());
            }
        }
    }
    let (tx, rx) = mpsc::channel::<Option<String>>();
    std::thread::spawn(move || {
        let stdin = std::io::stdin();
        let mut reader = std::io::BufReader::new(stdin.lock());
        loop {
            let mut line = String::new();
            match reader.read_line(&mut line) {
                Ok(0) | Err(_) => {
                    let _ = tx.send(None);
                    break;
                }
                Ok(_) => {
                    if tx.send(Some(line)).is_err() {
                        break;
                    }
                }
            }
        }
    });
    let mut state = WatchState::default();
    let mut last_code = run_watch_child(&args, &state);
    print_watch_waiting(last_code, &state);
    loop {
        let mut changed: Vec<std::path::PathBuf> = Vec::new();
        for watcher in watchers.iter_mut() {
            for path in watcher.poll_set(std::time::Duration::from_millis(30)) {
                let is_config = path.file_name().is_some_and(|n| n == "Project.config");
                if path.extension().is_some_and(|ext| ext == "rnx") || is_config {
                    changed.push(path);
                }
            }
        }
        if !changed.is_empty() {
            changed.sort();
            changed.dedup();
            for path in &changed {
                println!("changed: {}", path.display());
            }
            state.related_override = Some(changed);
            last_code = run_watch_child(&args, &state);
            print_watch_waiting(last_code, &state);
            continue;
        }
        match rx.recv_timeout(std::time::Duration::from_millis(30)) {
            Ok(Some(line)) => {
                let text = line.trim();
                let key = if text.is_empty() { 'a' } else { text.chars().next().unwrap_or('a') };
                match key {
                    'q' => return 0,
                    'h' => {
                        print_watch_help();
                    }
                    'f' => {
                        state.failed_only = true;
                        last_code = run_watch_child(&args, &state);
                        print_watch_waiting(last_code, &state);
                    }
                    'a' => {
                        state.failed_only = false;
                        state.name_filter = None;
                        state.projects_override = None;
                        state.related_override = None;
                        last_code = run_watch_child(&args, &state);
                        print_watch_waiting(last_code, &state);
                    }
                    'r' => {
                        last_code = run_watch_child(&args, &state);
                        print_watch_waiting(last_code, &state);
                    }
                    'u' => {
                        state.update_once = true;
                        last_code = run_watch_child(&args, &state);
                        state.update_once = false;
                        print_watch_waiting(last_code, &state);
                    }
                    'p' => {
                        print!("file filter (substring, empty for all): ");
                        let _ = std::io::stdout().flush();
                        match rx.recv() {
                            Ok(Some(text)) => {
                                let text = text.trim().to_string();
                                if text.is_empty() {
                                    state.related_override = None;
                                } else {
                                    let mut files: Vec<std::path::PathBuf> = Vec::new();
                                    for (root, _) in args.targets {
                                        if let Ok(listed) =
                                            cli::list_tests(root, None, false, &[])
                                        {
                                            let mut seen: Vec<String> = Vec::new();
                                            for t in &listed {
                                                if t.file.contains(&text) && !seen.contains(&t.file) {
                                                    seen.push(t.file.clone());
                                                    files.push(root.join(&t.file));
                                                }
                                            }
                                        }
                                    }
                                    if files.is_empty() {
                                        println!("watch: no test file matches `{text}`");
                                        continue;
                                    }
                                    state.related_override = Some(files);
                                }
                                last_code = run_watch_child(&args, &state);
                                print_watch_waiting(last_code, &state);
                            }
                            _ => return 0,
                        }
                    }
                    't' => {
                        print!("name filter (substring, empty for all): ");
                        let _ = std::io::stdout().flush();
                        match rx.recv() {
                            Ok(Some(text)) => {
                                let text = text.trim().to_string();
                                state.name_filter = if text.is_empty() { None } else { Some(text) };
                                last_code = run_watch_child(&args, &state);
                                print_watch_waiting(last_code, &state);
                            }
                            _ => return 0,
                        }
                    }
                    'w' => {
                        print!("project filter (substring, empty for all): ");
                        let _ = std::io::stdout().flush();
                        match rx.recv() {
                            Ok(Some(text)) => {
                                let text = text.trim().to_string();
                                if text.is_empty() {
                                    state.projects_override = None;
                                } else {
                                    let names: Vec<String> = args
                                        .targets
                                        .iter()
                                        .map(|(_, cfg)| cfg.name.clone())
                                        .filter(|name| name.contains(&text))
                                        .collect();
                                    if names.is_empty() {
                                        println!("watch: no project matches `{text}`");
                                        continue;
                                    }
                                    state.projects_override = Some(names);
                                }
                                last_code = run_watch_child(&args, &state);
                                print_watch_waiting(last_code, &state);
                            }
                            _ => return 0,
                        }
                    }
                    _ => {
                        println!("watch: unknown key `{key}`; press h for help");
                    }
                }
            }
            Ok(None) => return 0,
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(mpsc::RecvTimeoutError::Disconnected) => return 0,
        }
    }
}
