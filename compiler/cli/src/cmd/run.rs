use super::*;
use cli::RunOutcome;
use runtime::value::Value;

pub(super) fn run_run(path: Option<std::path::PathBuf>, entry: String, package: Option<String>, context: Option<std::path::PathBuf>, locked: bool, opt_level: String, backend: String, time_passes: bool, trace: Option<std::path::PathBuf>, perf_map: bool, jobs: Option<usize>, memory_cap: Option<u64>, expand_macros: bool, verbose: bool, rest: Vec<String>, prefer: frontend::native::NativePrefer, cpu_versions: Option<cli::args::CpuVersionsArg>) {
            let path = path.map(|p| p.to_string_lossy().into_owned());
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
            let args: Vec<Value> = rest
                .iter()
                .map(|a| match a.parse::<i64>() {
                    Ok(n) => Value::Int(n),
                    Err(_) => Value::Str(std::sync::Arc::from(a.clone())),
                })
                .collect();
            let mut target = cli::resolve_scope_target(path.as_deref(), package.as_deref())
                .unwrap_or_else(|e| {
                    eprintln!("{e}");
                    std::process::exit(1);
                });
            if let Some(dir) = context.as_deref() {
                match resolve_context_root(dir) {
                    Some(root) => target.scope_root = Some(root),
                    None => {
                        eprintln!("error: --context {} has no Project.config", dir.display());
                        std::process::exit(1);
                    }
                }
            }
            let entry_anchor = std::path::Path::new(&target.entry)
                .parent()
                .map(|parent| parent.to_path_buf())
                .filter(|parent| !parent.as_os_str().is_empty())
                .unwrap_or_else(|| std::path::PathBuf::from("."));
            let mut entry_roots: Vec<std::path::PathBuf> = Vec::new();
            if let Some(nearest) = frontend::project::find_project_root(&entry_anchor) {
                entry_roots.push(nearest);
            }
            if let Some(scope) = &target.scope_root
                && !entry_roots.contains(scope)
            {
                entry_roots.push(scope.clone());
            }
            if entry_roots.is_empty() {
                entry_roots.push(entry_anchor);
            }
            for root in &entry_roots {
                frontend::cache::register_project_root(
                    &frontend::cache::global_cache_dir(),
                    root,
                    None,
                    frontend::cache::unix_now_secs(),
                );
            }
            if locked {
                let locked_ok = match &target.scope_root {
                    Some(root) => cli::enforce_locked_at_with(root, prefer),
                    None => Err(cli::missing_lock()),
                };
                if let Err(e) = locked_ok {
                    eprintln!("{e}");
                    std::process::exit(1);
                }
                let ceiling_issues =
                    frontend::security::verify_entry(std::path::Path::new(&target.entry));
                if !ceiling_issues.is_empty() {
                    eprint!("{}", cli::report::render_security_issues(&ceiling_issues));
                    std::process::exit(1);
                }
                cli::apply_locked_spawn_gate(target.scope_root.as_deref());
            } else {
                runtime::native::rnx_clear_spawn_restriction();
            }
            let cfg = cli::CompileConfig {
                time_passes,
                trace,
                perf_map,
                debug: false,
                jobs: cli::resolve_jobs(jobs),
                memory_cap: cli::resolve_memory_cap(memory_cap),
                expand_macros,
                perf_scan: false,
                bench_harness: None,
                cpu_versions: cli::args::resolve_cpu_versions(cpu_versions),
            };
            if verbose {
                eprintln!("rnx: jobs={} memory-cap={} bytes", cfg.jobs, cfg.memory_cap);
            }
            let out = cli::run_files_cfg(&target.entry, &entry, args, opt_level, backend, &cfg, prefer);
            for line in &out.output {
                print!("{line}");
            }
            super::cache::auto_gc_at_completion(
                &frontend::cache::global_cache_dir(),
                &entry_roots,
            );
            let theme = diagnostics::theme::AuraTheme::active();
            match out.outcome {
                RunOutcome::Value(v) => {
                    if let cli::Value::Int(n) = v {
                        std::process::exit(n as i32);
                    }
                }
                RunOutcome::Thrown(v) => {
                    eprint!(
                        "{}",
                        cli::report::render_uncaught(&format!("{}", v.display()), &[])
                    );
                    std::process::exit(1);
                }
                RunOutcome::Uncaught { message, trace, .. } => {
                    eprint!("{}", cli::report::render_uncaught(&message, &trace));
                    std::process::exit(1);
                }
                RunOutcome::Fatal {
                    message: m,
                    span,
                    func,
                    trace,
                    omitted_frames,
                } => {
                    eprint!(
                        "{}",
                        cli::report::render_runtime_error(
                            &theme,
                            &format!("fatal: {m}"),
                            std::path::Path::new(&target.entry),
                            span,
                            func.as_deref(),
                            &trace,
                            omitted_frames
                        )
                    );
                    std::process::exit(1);
                }
                RunOutcome::Compile(failure) => {
                    print!(
                        "{}",
                        cli::report::render_compile_failure(
                            &theme,
                            std::path::Path::new(&target.entry),
                            &failure
                        )
                    );
                    std::process::exit(1);
                }
            }
}
