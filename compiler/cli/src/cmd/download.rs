use diagnostics::{Code, Diagnostic};
use std::collections::BTreeMap;

pub(super) fn registry_from_flag(
    flag: Option<&str>,
) -> (Option<frontend::project::RegistryConfig>, BTreeMap<String, frontend::project::RegistryConfig>) {
    let url = flag.map(|s| s.to_string()).or_else(|| {
        std::env::var("RNX_REGISTRY")
            .ok()
            .filter(|s| !s.trim().is_empty())
    });
    let default = url.map(|u| frontend::project::RegistryConfig {
        url: u,
        token_env: None,
        ca_cert: None,
    });
    (default, BTreeMap::new())
}

pub(super) fn run_download(packages: Vec<String>, local: bool, registry: Option<String>, quiet: bool) {
    let (default, overrides) = registry_from_flag(registry.as_deref());
    if packages.is_empty() {
        return run_stdlib_seed(default.as_ref(), &overrides, local, quiet);
    }
    let mut reqs = BTreeMap::new();
    for raw in &packages {
        match frontend::deplock::parse_update_selector(raw) {
            Ok(sel) => {
                let range = sel.selector.unwrap_or_else(|| "*".to_string());
                if !frontend::fetch::is_valid_range(&range) {
                    println!(
                        "{}",
                        Diagnostic::new(
                            Code::E108,
                            format!("requirement for `{}` is not a valid range (*, latest, X.Y.Z, ^, ~, >=)", sel.name),
                        )
                    );
                    std::process::exit(1);
                }
                reqs.insert(sel.name, range);
            }
            Err(_) => {
                println!(
                    "{}",
                    Diagnostic::new(
                        Code::E108,
                        format!("bad download target `{raw}`: expected `name` or `name@range`"),
                    )
                );
                std::process::exit(1);
            }
        }
    }
    let scope = if local {
        Some(local_scope_root())
    } else {
        None
    };
    let theme = diagnostics::theme::AuraTheme::for_stream(diagnostics::theme::Stream::Stderr);
    let live = std::sync::Arc::new(std::sync::Mutex::new(cli::term::Live::new(quiet)));
    let done = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let started = std::time::Instant::now();
    let observer = {
        let live = live.clone();
        let done = done.clone();
        move |name: &str, version: &str| {
            let n = done.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1;
            if let Ok(mut ui) = live.lock() {
                let width = cli::term::width();
                ui.set(vec![
                    cli::term::row(
                        &theme,
                        cli::term::Mark::Running(n),
                        "fetching packages",
                        &format!(
                            "{n} fetched  {}",
                            cli::term::human_duration_ms(
                                started.elapsed().as_secs_f64() * 1000.0
                            )
                        ),
                        width,
                    ),
                    cli::term::row(
                        &theme,
                        cli::term::Mark::Done,
                        &format!("{name}@{version}"),
                        "",
                        width,
                    ),
                ]);
            }
        }
    };
    if !quiet {
        if let Ok(mut ui) = live.lock() {
            ui.set(vec![cli::term::row(
                &theme,
                cli::term::Mark::Running(0),
                "fetching packages",
                "resolving",
                cli::term::width(),
            )]);
        }
    }
    let result = frontend::fetch::download_packages_with(
        &reqs,
        default.as_ref(),
        &overrides,
        scope.as_deref(),
        &observer,
    );
    if let Ok(mut ui) = live.lock() {
        ui.finish();
    }
    frontend::fetch::warn_local_overrides();
    match result {
        Ok(fetched) => {
            if local {
                let scope = scope.as_ref().unwrap();
                println!(
                    "Downloaded into {}.",
                    theme.paint(
                        diagnostics::theme::AuraColor::Cyan,
                        &frontend::fetch::project_registry_root(scope)
                            .display()
                            .to_string()
                    )
                );
                let std: Vec<(String, String, Option<String>)> = fetched
                    .iter()
                    .filter(|f| f.name.starts_with("@std/"))
                    .map(|f| {
                        (
                            f.name.clone(),
                            f.version.clone(),
                            frontend::fetch::cached_integrity(&f.dir),
                        )
                    })
                    .collect();
                if !std.is_empty() {
                    let base = frontend::fetch::registry_base_for(
                        &std[0].0,
                        default.as_ref(),
                        &overrides,
                    );
                    match frontend::stdlib_seed::merge_project_pin_detailed(scope, &base, &std) {
                        Ok(report) => {
                            println!(
                                "Pinned {} package{} to {}.",
                                theme.paint(
                                    diagnostics::theme::AuraColor::Orange,
                                    &report.packages.len().to_string()
                                ),
                                plural(report.packages.len() as u64),
                                theme.paint(
                                    diagnostics::theme::AuraColor::Cyan,
                                    &report.pin_path.display().to_string()
                                )
                            );
                        }
                        Err(e) => {
                            eprintln!("{e}");
                            std::process::exit(1);
                        }
                    }
                }
            }
            for f in &fetched {
                println!(
                    "Downloaded {}@{}",
                    theme.paint(diagnostics::theme::AuraColor::Cyan, &f.name),
                    theme.paint(diagnostics::theme::AuraColor::Muted, &f.version)
                );
            }
        }
        Err(e) => {
            eprintln!("{e}");
            std::process::exit(1);
        }
    }
}

fn local_scope_root() -> std::path::PathBuf {
    let cwd = std::env::current_dir().unwrap_or_else(|e| {
        eprintln!("error: cannot read working directory: {e}");
        std::process::exit(1);
    });
    match frontend::project::find_workspace_root(&cwd) {
        Some(root) => root,
        None => {
            println!(
                "{}",
                Diagnostic::new(Code::E108, "no Project.config found; run `rnx init` first")
            );
            std::process::exit(1);
        }
    }
}

fn run_stdlib_seed(
    default: Option<&frontend::project::RegistryConfig>,
    overrides: &BTreeMap<String, frontend::project::RegistryConfig>,
    local: bool,
    quiet: bool,
) {
    let theme = diagnostics::theme::AuraTheme::active();
    if local {
        let scope = local_scope_root();
        let result = super::with_status(quiet, "Fetching the standard library", || {
            frontend::stdlib_seed::seed_stdlib_cache_local(&scope, default, overrides)
        });
        frontend::fetch::warn_local_overrides();
        match result {
            Ok(report) => {
                if report.packages.is_empty() {
                    println!(
                        "Standard library cache is {}.",
                        theme.paint(diagnostics::theme::AuraColor::Green, "up to date")
                    );
                } else {
                    for (name, version) in &report.packages {
                        println!(
                            "Downloaded {}@{}",
                            theme.paint(diagnostics::theme::AuraColor::Cyan, name),
                            theme.paint(diagnostics::theme::AuraColor::Muted, version)
                        );
                    }
                }
                finish_local_seed(&scope, &report);
            }
            Err(e) => {
                eprintln!("{e}");
                std::process::exit(1);
            }
        }
        return;
    }
    let result = super::with_status(quiet, "Fetching the standard library", || {
        frontend::stdlib_seed::seed_stdlib_cache(default, overrides)
    });
    frontend::fetch::warn_local_overrides();
    match result {
        Ok(report) => {
            if report.packages.is_empty() {
                println!(
                    "Standard library cache is {}.",
                    theme.paint(diagnostics::theme::AuraColor::Green, "up to date")
                );
            } else {
                for (name, version) in &report.packages {
                    println!(
                        "Downloaded {}@{}",
                        theme.paint(diagnostics::theme::AuraColor::Cyan, name),
                        theme.paint(diagnostics::theme::AuraColor::Muted, version)
                    );
                }
            }
            finish_global_seed(&report);
        }
        Err(e) => {
            eprintln!("{e}");
            std::process::exit(1);
        }
    }
}

fn report_std_precompile(pre: &frontend::products::PrecompileReport) {
    if pre.entries > 0 {
        println!(
            "Precompiled {} standard library product{} across {} project{}.",
            pre.populated,
            plural(pre.populated),
            pre.projects,
            plural(pre.projects as u64)
        );
    }
    for failure in &pre.failures {
        println!(
            "warning: standard library precompile skipped for {failure}; the first build will populate its product."
        );
    }
}

pub(super) fn finish_global_seed(report: &frontend::stdlib_seed::StdSeedReport) {
    let theme = diagnostics::theme::AuraTheme::active();
    println!(
        "Pinned {} package{} to {}.",
        theme.paint(
            diagnostics::theme::AuraColor::Orange,
            &report.packages.len().to_string()
        ),
        plural(report.packages.len() as u64),
        theme.paint(
            diagnostics::theme::AuraColor::Cyan,
            &report.pin_path.display().to_string()
        )
    );
    if let Ok(cwd) = std::env::current_dir()
        && let Some(scope_root) = frontend::project::find_workspace_root(&cwd)
    {
        let pre = frontend::products::precompile_scope(&scope_root);
        if pre.entries > 0 {
            println!(
                "Precompiled {} dependency product{} across {} project{}.",
                pre.populated,
                plural(pre.populated),
                pre.projects,
                plural(pre.projects as u64)
            );
        }
    }
    match frontend::products::precompile_std() {
        Ok(pre) => report_std_precompile(&pre),
        Err(reason) => {
            println!(
                "warning: standard library precompile skipped ({reason}); the first build will populate products."
            );
        }
    }
}

fn plural(n: u64) -> &'static str {
    if n == 1 {
        ""
    } else {
        "s"
    }
}

fn finish_local_seed(scope: &std::path::Path, report: &frontend::stdlib_seed::StdSeedReport) {
    let theme = diagnostics::theme::AuraTheme::active();
    println!(
        "Pinned {} package{} to {}.",
        theme.paint(
            diagnostics::theme::AuraColor::Orange,
            &report.packages.len().to_string()
        ),
        plural(report.packages.len() as u64),
        theme.paint(
            diagnostics::theme::AuraColor::Cyan,
            &report.pin_path.display().to_string()
        )
    );
    let pre = frontend::products::precompile_scope(scope);
    if pre.entries > 0 {
        println!(
            "Precompiled {} dependency product{} across {} project{}.",
            pre.populated,
            plural(pre.populated),
            pre.projects,
            plural(pre.projects as u64)
        );
    }
}

pub(super) fn repair_stdlib(registry: Option<String>, quiet: bool) {
    let theme = diagnostics::theme::AuraTheme::active();
    let (default, overrides) = registry_from_flag(registry.as_deref());
    let before: std::collections::BTreeSet<String> = frontend::fetch::scan_cache_have()
        .iter()
        .map(|h| format!("{}@{}", h.full, h.version))
        .collect();
    let result = super::with_status(quiet, "Repairing the standard library", || {
        frontend::stdlib_seed::seed_stdlib_cache(default.as_ref(), &overrides)
    });
    match result {
        Ok(report) => {
            let repaired = report
                .packages
                .iter()
                .filter(|(name, version)| !before.contains(&format!("{name}@{version}")))
                .count();
            if repaired == 0 {
                println!(
                    "stdlib cache: {} packages, nothing missing.",
                    theme.paint(
                        diagnostics::theme::AuraColor::Orange,
                        &report.packages.len().to_string()
                    )
                );
            } else {
                println!(
                    "stdlib cache: repaired {} of {} packages.",
                    theme.paint(
                        diagnostics::theme::AuraColor::Orange,
                        &repaired.to_string()
                    ),
                    theme.paint(
                        diagnostics::theme::AuraColor::Orange,
                        &report.packages.len().to_string()
                    )
                );
            }
            match frontend::products::precompile_std() {
                Ok(pre) => report_std_precompile(&pre),
                Err(reason) => {
                    println!(
                        "warning: standard library precompile skipped ({reason}); the first build will populate products."
                    );
                }
            }
        }
        Err(e) => {
            eprintln!("{e}");
            std::process::exit(1);
        }
    }
}
