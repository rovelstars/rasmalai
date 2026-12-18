use super::*;

pub(super) fn run_test(filter: Option<String>, package: Option<String>, opt_level: String, backend: String, exact: bool, nocapture: bool, jobs: Option<usize>, memory_cap: Option<u64>, verbose: bool, quiet: bool, no_color: bool) {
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
            let targets = cli::test_targets(package.as_deref()).unwrap_or_else(|e| {
                eprintln!("{e}");
                std::process::exit(1);
            });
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
            let bypass_spawn = targets.len() == 1 && nocapture;
            if !cli::test_runner::is_worker() && !bypass_spawn {
                let mut code = 0;
                let theme = diagnostics::theme::AuraTheme::active();
                for (pkg_root, cfg) in &targets {
                    let req = cli::test_runner::TargetRequest {
                        pkg_root: pkg_root.clone(),
                        filter: filter.clone(),
                        opt_level: opt_level.to_string(),
                        backend: backend_name(&backend).to_string(),
                        exact,
                        no_color,
                        quiet,
                        jobs,
                        memory_cap,
                        config_fingerprint: cli::test_runner::worker_config_fingerprint(
                            cfg,
                            opt_level,
                            jobs,
                            memory_cap,
                        ),
                    };
                    if nocapture {
                        if cli::test_runner::run_nocapture(&req, pkg_root) != 0 {
                            code = 1;
                        }
                    } else if cli::test_runner::run_captured(&theme, &req, pkg_root) != 0 {
                        code = 1;
                    }
                }
                super::cache::auto_gc_at_completion(
                    &frontend::cache::global_cache_dir(),
                    &test_roots,
                );
                std::process::exit(code);
            }
            if bypass_spawn {
                let _ = std::env::set_current_dir(&targets[0].0);
            }
            let mut code = 0;
            let theme = diagnostics::theme::AuraTheme::active();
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
            };
            for (pkg_root, _) in &targets {
                let (lowered, mut profiler) = match cli::load_test_program_cfg_failure(
                    pkg_root,
                    filter.as_deref(),
                    exact,
                    opt_level,
                    &cfg,
                ) {
                    Ok(l) => l,
                    Err(errs) => {
                        print!(
                            "{}",
                            cli::report::render_compile_failure(&theme, pkg_root, &errs)
                        );
                        std::process::exit(1);
                    }
                };
                match cli::run_test_harness_cfg(lowered, backend, &cfg, &mut profiler) {
                    cli::TestOutcome::Completed { output, failed } => {
                        for line in &output {
                            if quiet && !line.starts_with("tests:") {
                                continue;
                            }
                            println!("{}", cli::telemetry::colorize_test_line(&theme, line));
                        }
                        if failed != 0 {
                            code = 1;
                        }
                    }
                    cli::TestOutcome::Compile(failure) => {
                        print!(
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
            super::cache::auto_gc_at_completion(
                &frontend::cache::global_cache_dir(),
                &test_roots,
            );
            std::process::exit(code);
}
