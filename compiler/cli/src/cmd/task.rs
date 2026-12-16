fn list_tasks(listed: &[(String, String)]) {
    let theme = diagnostics::theme::AuraTheme::active();
    if listed.is_empty() {
        println!("No tasks declared.");
        println!(
            "  {}",
            theme.paint(
                diagnostics::theme::AuraColor::Muted,
                "Add a `tasks` table to Project.config."
            )
        );
        return;
    }
    let width = listed.iter().map(|(name, _)| name.chars().count()).max().unwrap_or(0);
    for (task, detail) in listed {
        let padded = format!("{task:<width$}");
        println!(
            "{}  {}",
            theme.paint(diagnostics::theme::AuraColor::Purple, &padded),
            theme.paint(diagnostics::theme::AuraColor::Muted, detail)
        );
    }
}

fn select_project(package: Option<&str>) -> Result<cli::task::TaskProject, diagnostics::Diagnostic> {
    let cwd = std::env::current_dir().map_err(|e| {
        diagnostics::Diagnostic::new(diagnostics::Code::E108, format!("cannot read working directory: {e}"))
    })?;
    match package {
        Some(name) => {
            let ws_root = frontend::project::find_workspace_root_strict(&cwd).ok_or_else(|| {
                diagnostics::Diagnostic::new(
                    diagnostics::Code::E108,
                    format!("unknown workspace member `{name}`"),
                )
            })?;
            let (dir, _) = cli::resolve_member(&ws_root, name)?;
            cli::task::TaskProject::load(dir, ws_root)
        }
        None => {
            let dir = frontend::project::find_project_root(&cwd).ok_or_else(|| {
                diagnostics::Diagnostic::new(
                    diagnostics::Code::E108,
                    "No file specified and no Project.config found",
                )
            })?;
            let scope_root =
                frontend::project::find_workspace_root_strict(&dir).unwrap_or_else(|| dir.clone());
            cli::task::TaskProject::load(dir, scope_root)
        }
    }
}

pub(super) fn run_task(
    name: Option<String>,
    package: Option<String>,
    all: bool,
    explain: bool,
    allow: Vec<String>,
    force: bool,
    watch: bool,
    prefer: frontend::native::NativePrefer,
) {
    let project = match select_project(package.as_deref()) {
        Ok(p) => p,
        Err(e) => {
            eprintln!("{e}");
            std::process::exit(1);
        }
    };
    let result = match name {
        None if explain => Err(diagnostics::Diagnostic::new(
            diagnostics::Code::E108,
            "`--explain` needs a task reference",
        )
        .with_hint("run `rnx task --explain <name>` or `rnx task --explain <package>#<task>`")),
        None => {
            if all {
                let registry = match cli::task::TaskRegistry::build(&project) {
                    Ok(r) => r,
                    Err(e) => {
                        eprintln!("{e}");
                        std::process::exit(1);
                    }
                };
                let listed = cli::task::list_all_tasks(&registry);
                list_tasks(&listed);
            } else {
                let listed = cli::task::list_tasks(&*project.config);
                list_tasks(&listed);
            }
            return;
        }
        Some(task) if watch && !explain => {
            println!(
                "Watching {} for changes. Press Ctrl-C to stop.",
                project.dir.display()
            );
            let mut watcher = match cli::watcher::Watcher::new_tree(&project.dir) {
                Ok(w) => Some(w),
                Err(e) => {
                    eprintln!("warning: file watch failed ({e}); falling back to periodic scan");
                    None
                }
            };
            let options = cli::task::RunOptions::new(allow, force, false);
            loop {
                if let Err(e) = cli::task::run_task(&project, &task, &options, prefer) {
                    eprintln!("{e}");
                }
                if let Some(w) = watcher.as_mut() {
                    w.drain();
                }
                let baseline = cli::task::tree_fingerprint(&project.dir);
                loop {
                    let mut events_changed = false;
                    let mut watcher_died = false;
                    match watcher.as_mut() {
                        Some(w) => {
                            let started = std::time::Instant::now();
                            let events = w.poll_set(cli::task::WATCH_SAFETY_INTERVAL);
                            events_changed = !events.is_empty();
                            watcher_died = events.is_empty()
                                && started.elapsed() < cli::task::WATCH_SAFETY_INTERVAL;
                        }
                        None => std::thread::sleep(cli::task::WATCH_SAFETY_INTERVAL),
                    }
                    if watcher_died {
                        watcher = None;
                    }
                    let fingerprint_changed = !events_changed
                        && cli::task::tree_fingerprint(&project.dir) != baseline;
                    if cli::task::watch_should_rerun(events_changed, fingerprint_changed) {
                        println!("Change detected. Rerunning.");
                        break;
                    }
                }
            }
        }
        Some(task) => {
            if explain {
                cli::task::explain_task(&project, &task, prefer)
            } else {
                let options = cli::task::RunOptions::new(allow, force, false);
                cli::task::run_task(&project, &task, &options, prefer)
            }
        }
    };
    if let Err(e) = result {
        eprintln!("{e}");
        std::process::exit(1);
    }
}
