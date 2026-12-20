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
) {
            frontend::macros::set_test_mode(true);
            let opt_level = parse_opt_level(&opt_level);
            let backend = match backend.as_str() {
                "interpreter" => cli::TestBackend::Interpreter,
                "cranelift" => cli::TestBackend::Cranelift,
                "llvm" => cli::TestBackend::Llvm,
                other => {
                    eprintln!("unknown backend `{other}`");
                    std::process::exit(2);
                }
            };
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
                        } else {
                            String::new()
                        };
                        if json {
                            rows.push(format!(
                                "{{\"package\":\"{}\",\"file\":\"{}\",\"name\":\"{}\",\"ignored\":{},\"serial\":{}}}",
                                json_escape(&cfg.name),
                                json_escape(&t.file),
                                json_escape(&t.name),
                                t.ignored,
                                t.serial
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
                        let mut outcome =
                            cli::test_runner::run_file_worker(&req, file, &order_names);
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
                                outcome = cli::test_runner::run_file_worker(
                                    &req,
                                    file,
                                    &order_names,
                                );
                                if outcome.snapshots_written > 0 {
                                    eprintln!(
                                        "snapshots updated: {} written",
                                        outcome.snapshots_written
                                    );
                                }
                            }
                        }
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
            let (_, failed_total, _) = cli::test_runner::summarize(&results_all);
            let mut code = if failed_total > 0 || had_write_error { 1 } else { 0 };
            if results_all.is_empty() && rerun_failed {
                eprintln!("no previously failed tests recorded");
            }
            if results_all.is_empty()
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
