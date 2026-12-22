#[cfg(test)]
#[path = "../../testkit/scratch.rs"]
mod scratch;

mod cmd;
use clap::{CommandFactory, FromArgMatches};

fn version_fast_path(raw: &[String]) -> Option<String> {
    if raw.len() != 2 {
        return None;
    }
    match raw[1].as_str() {
        "--version" => Some(format!("rnx {}\n", cli::version::long_version())),
        "-V" => Some(format!("{}\n", cli::version::short_line())),
        _ => None,
    }
}

fn parse_worker_config(
    fingerprint: &str,
) -> Option<frontend::config::resolve::ResolvedConfig> {
    use frontend::config::resolve::{CliOverrides, resolve_defaults};
    use frontend::native::NativePrefer;
    use frontend::project::BacktraceMode;
    use frontend::rustdep::bridge::LtoMode;

    let mut profile: Option<String> = None;
    let mut overrides = CliOverrides::default();
    let mut seen = 0usize;
    for line in fingerprint.lines() {
        let (key, value) = line.split_once('=')?;
        seen += 1;
        match key {
            "profile" => profile = Some(value.to_string()),
            "lto" => match value {
                "Off" => overrides.lto_disable = Some(true),
                "Thin" => overrides.lto_mode = Some(LtoMode::Thin),
                "Fat" => overrides.lto_mode = Some(LtoMode::Fat),
                _ => return None,
            },
            "opt_level" => overrides.opt_level = Some(value.parse().ok()?),
            "debug" => overrides.debug = Some(value.parse().ok()?),
            "jobs" => {
                overrides.jobs = if value == "none" {
                    None
                } else {
                    Some(value.parse().ok()?)
                }
            }
            "memory_cap" => {
                overrides.memory_cap = if value == "none" {
                    None
                } else {
                    Some(value.parse().ok()?)
                }
            }
            "native_prefer" => {
                overrides.native_prefer = Some(match value {
                    "None" => NativePrefer::None,
                    "System" => NativePrefer::System,
                    "Bundled" => NativePrefer::Bundled,
                    _ => return None,
                })
            }
            "backtrace" => overrides.backtrace = Some(BacktraceMode::from_str(value)?),
            "max_frames" => overrides.max_frames = Some(value.parse().ok()?),
            "max_frames_full" => overrides.max_frames_full = Some(value.parse().ok()?),
            _ => return None,
        }
    }
    if seen == 0 {
        return None;
    }
    let resolved = resolve_defaults(&profile?, &overrides);
    if resolved.fingerprint() == fingerprint {
        Some(resolved)
    } else {
        None
    }
}

fn profile_config_root(command: &cli::args::Command) -> std::path::PathBuf {
    let context = match command {
        cli::args::Command::Build { context, .. }
        | cli::args::Command::Run { context, .. } => context.as_deref(),
        _ => None,
    };
    if let Some(dir) = context
        && let Some(root) = cmd::resolve_context_root(dir)
    {
        return root;
    }
    cmd::target_selection_input(command)
        .map(|(root, _)| root)
        .or_else(|| std::env::current_dir().ok())
        .unwrap_or_else(|| std::path::PathBuf::from("."))
}

fn install_resolved_config(
    command: &cli::args::Command,
    matches: &clap::ArgMatches,
    backtrace: Option<&str>,
    prefer_system: bool,
    prefer_bundled: bool,
) {
    use frontend::config::resolve::{CliOverrides, resolve_defaults};
    use frontend::project::BacktraceMode;
    use frontend::rustdep::bridge::LtoMode;

    let mode = cli::args::Mode::from_command(command);
    let root = profile_config_root(command);
    let manifest = match frontend::project::load_manifest(&root) {
        Ok(manifest) => manifest,
        Err(e) => {
            eprintln!("{e}");
            std::process::exit(1);
        }
    };
    let mut overrides = CliOverrides::default();

    if let Ok(value) = std::env::var("RNX_RUST_LTO")
        && (value == "0" || value.eq_ignore_ascii_case("off"))
    {
        overrides.lto_disable = Some(true);
    }
    match std::env::var("RNX_RUST_LTO_MODE").as_deref() {
        Ok("thin") => overrides.lto_mode = Some(LtoMode::Thin),
        Ok("fat") => overrides.lto_mode = Some(LtoMode::Fat),
        _ => {}
    }

    let sub = match command {
        cli::args::Command::Build { .. } => matches.subcommand_matches("build"),
        cli::args::Command::Run { .. } => matches.subcommand_matches("run"),
        cli::args::Command::Test { .. } => matches.subcommand_matches("test"),
        cli::args::Command::Bench { .. } => matches.subcommand_matches("bench"),
        _ => None,
    };
    let cli_only = Some(clap::parser::ValueSource::CommandLine);
    let (opt_level, jobs, memory_cap, debug) = match command {
        cli::args::Command::Build {
            opt_level,
            jobs,
            memory_cap,
            debug,
            ..
        } => (
            Some(opt_level.as_str()),
            *jobs,
            *memory_cap,
            Some(*debug),
        ),
        cli::args::Command::Run {
            opt_level,
            jobs,
            memory_cap,
            ..
        }
        | cli::args::Command::Test {
            opt_level,
            jobs,
            memory_cap,
            ..
        } => (
            Some(opt_level.as_str()),
            *jobs,
            *memory_cap,
            None,
        ),
        cli::args::Command::Bench {
            jobs, memory_cap, ..
        } => (None, *jobs, *memory_cap, None),
        _ => (None, None, None, None),
    };
    if debug == Some(true) {
        overrides.debug = Some(true);
    }
    if opt_level.is_some() && sub.is_some_and(|m| m.value_source("opt_level") == cli_only) {
        overrides.opt_level = match opt_level {
            Some("0") => Some(0),
            Some("1") => Some(1),
            _ => None,
        };
    }
    let from_cli_or_env = |name: &str| {
        sub.is_some_and(|m| {
            matches!(
                m.value_source(name),
                Some(clap::parser::ValueSource::CommandLine)
                    | Some(clap::parser::ValueSource::EnvVariable)
            )
        })
    };
    if jobs.is_some() && from_cli_or_env("jobs") {
        overrides.jobs = jobs;
    }
    if memory_cap.is_some() && from_cli_or_env("memory_cap") {
        overrides.memory_cap = memory_cap;
    }

    if prefer_system {
        overrides.native_prefer = Some(frontend::native::NativePrefer::System);
    } else if prefer_bundled {
        overrides.native_prefer = Some(frontend::native::NativePrefer::Bundled);
    } else if let Ok(value) = std::env::var("RNX_PREFER_NATIVE") {
        match value.as_str() {
            "system" => overrides.native_prefer = Some(frontend::native::NativePrefer::System),
            "bundled" => overrides.native_prefer = Some(frontend::native::NativePrefer::Bundled),
            _ => {}
        }
    }

    if let Some(value) = backtrace {
        match BacktraceMode::from_str(value) {
            Some(mode) => overrides.backtrace = Some(mode),
            None => {
                eprintln!("error: invalid --backtrace '{value}'; expected off, auto, on, or full");
                std::process::exit(2);
            }
        }
    } else if let Ok(value) = std::env::var("RNX_BACKTRACE")
        && !value.is_empty()
        && let Some(mode) = BacktraceMode::from_str(&value)
    {
        overrides.backtrace = Some(mode);
    }

    let resolved = match manifest.and_then(|manifest| manifest.project) {
        Some(manifest) => manifest.resolve(mode.profile(), &overrides),
        None => Ok(resolve_defaults(mode.profile(), &overrides)),
    };
    match resolved {
        Ok(resolved) => frontend::config::resolve::install(resolved),
        Err(e) => {
            eprintln!("error: {e}");
            std::process::exit(1);
        }
    }
}

fn locate_host_entry() -> Option<std::path::PathBuf> {
    if let Ok(entry) = std::env::var("RNX_SELFHOST_ENTRY")
        && !entry.is_empty()
    {
        let path = std::path::PathBuf::from(entry);
        if path.is_file() {
            return Some(path);
        }
    }
    let mut anchors: Vec<std::path::PathBuf> = Vec::new();
    if let Ok(exe) = std::env::current_exe()
        && let Some(dir) = exe.parent()
    {
        anchors.push(dir.to_path_buf());
    }
    if let Ok(cwd) = std::env::current_dir() {
        anchors.push(cwd);
    }
    for anchor in anchors {
        let mut dir = Some(anchor.as_path());
        while let Some(current) = dir {
            for rel in [
                "compiler/selfhost/cli/tools/hostentry.rnx",
                "selfhost/cli/tools/hostentry.rnx",
            ] {
                let candidate = current.join(rel);
                if candidate.is_file() {
                    return Some(candidate);
                }
            }
            dir = current.parent();
        }
    }
    None
}

fn run_via_selfhost_driver(raw: Vec<String>) {
    use std::io::Write;
    let Some(entry) = locate_host_entry() else {
        eprintln!(
            "error[E108]: selfhost driver entry `tools/hostentry.rnx` not found; set RNX_SELFHOST_ENTRY or run from a source checkout"
        );
        std::process::exit(1);
    };
    let binary_path = std::env::current_exe()
        .map(|path| path.display().to_string())
        .unwrap_or_else(|_| raw.first().cloned().unwrap_or_else(|| "rnx".to_string()));
    let vendor = std::env::var(frontend::fetch::LOCAL_VENDOR_ENV).ok();
    let checkout = cli::checkout::source_stdlib();
    let stdlib = cli::version::stdlib_label(vendor.as_deref(), checkout.as_deref());
    let facts = cli::host_exec::DriverFacts {
        binary_path,
        stdlib_kind: stdlib.kind.to_string(),
        stdlib_path: stdlib.path.unwrap_or_default(),
        commit: cli::version::COMMIT.to_string(),
        built: cli::version::BUILD_TIMESTAMP.to_string(),
        install_reason: cli::version::INSTALL_REASON.to_string(),
        target_triple: cli::version::TARGET_TRIPLE.to_string(),
        llvm_version: llvm::LLVM_VERSION.to_string(),
        host_sysroot: sysroot::Sysroot::discover(None).display_root(),
        stdin_tty: std::io::IsTerminal::is_terminal(&std::io::stdin()),
    };
    match cli::host_exec::run_embedded_driver(&entry, &raw, &facts) {
        Ok(outcome) => {
            if outcome.request.is_some() {
                run_stock_main(raw);
                return;
            }
            let mut stdout = std::io::stdout().lock();
            let _ = stdout.write_all(outcome.stdout.as_bytes());
            let _ = stdout.flush();
            let mut stderr = std::io::stderr().lock();
            let _ = stderr.write_all(outcome.stderr.as_bytes());
            let _ = stderr.flush();
            std::process::exit(outcome.code as i32);
        }
        Err(e) => {
            eprint!("{e}");
            if !e.ends_with('\n') {
                eprintln!();
            }
            std::process::exit(1);
        }
    }
}

fn main() {
    let raw: Vec<String> = std::env::args().collect();
    if cli::host_exec::driver_selected() {
        run_via_selfhost_driver(raw);
        return;
    }
    run_stock_main(raw);
}

fn run_stock_main(raw: Vec<String>) {
    registry::install_transports();
    let color_mode = cli::term::detect_color_mode(&raw);
    diagnostics::theme::set_color_mode(color_mode);
    let no_color_flag = raw.iter().any(|a| a == "--no-color");
    if no_color_flag || color_mode == diagnostics::theme::ColorMode::Never {
        diagnostics::theme::force_plain_output();
    }
    let plain = no_color_flag
        || color_mode == diagnostics::theme::ColorMode::Never
        || matches!(color_mode, diagnostics::theme::ColorMode::Auto)
            && (std::env::var_os("NO_COLOR").is_some_and(|v| !v.is_empty())
                || std::env::var("TERM").map(|t| t == "dumb").unwrap_or(false)
                || std::env::var("CLICOLOR").map(|v| v == "0").unwrap_or(false));
    if let Some(version) = version_fast_path(&raw) {
        print!("{version}");
        return;
    }
    let cmd = cli::args::Cli::command()
        .long_version(Box::leak(cli::version::long_version().into_boxed_str()) as &str)
        .color(match color_mode {
            diagnostics::theme::ColorMode::Always => clap::ColorChoice::Always,
            diagnostics::theme::ColorMode::Never => clap::ColorChoice::Never,
            diagnostics::theme::ColorMode::Auto if plain => clap::ColorChoice::Never,
            diagnostics::theme::ColorMode::Auto => clap::ColorChoice::Auto,
        });
    let matches = cmd.try_get_matches_from(raw).unwrap_or_else(|e| e.exit());
    let args = cli::args::Cli::from_arg_matches(&matches).unwrap_or_else(|e| e.exit());
    let color_mode = match (args.no_color, args.color) {
        (true, _) => diagnostics::theme::ColorMode::Never,
        (false, cli::args::ColorWhen::Auto) => color_mode,
        (false, cli::args::ColorWhen::Always) => diagnostics::theme::ColorMode::Always,
        (false, cli::args::ColorWhen::Never) => diagnostics::theme::ColorMode::Never,
    };
    diagnostics::theme::set_color_mode(color_mode);
    if color_mode == diagnostics::theme::ColorMode::Never {
        diagnostics::theme::force_plain_output();
    }
    if args.verbose {
        eprintln!("rnx: verbose logging enabled");
    }
    let sysroot = sysroot::Sysroot::discover(args.sysroot.as_deref());
    if matches.value_source("sysroot") == Some(clap::parser::ValueSource::CommandLine) {
        if let Some(dir) = args.sysroot.as_deref() {
            unsafe { std::env::set_var(sysroot::ENV_VAR, dir) };
        }
    }
    if let Some(what) = args.print.as_deref() {
        if what == "sysroot" {
            if let Err(e) = sysroot.validate() {
                eprintln!("error: invalid sysroot: {e}");
                std::process::exit(1);
            }
            println!("{}", sysroot.display_root());
            return;
        }
        eprintln!("error: unsupported --print {what}; expected `sysroot`");
        std::process::exit(2);
    }
    let worker = cli::test_runner::worker_requested();
    if !worker && !sysroot.is_host() {
        if let Err(e) = sysroot.validate() {
            eprintln!("error: invalid sysroot: {e}");
            std::process::exit(1);
        }
    }
    if args.offline {
        unsafe { std::env::set_var("RNX_OFFLINE", "1") };
    }
    let quiet = args.quiet;
    let verbose = args.verbose;
    let no_color = args.no_color;
    let command = match args.command {
        Some(c) => c,
        None => {
            if std::io::IsTerminal::is_terminal(&std::io::stdin()) {
                cli::args::Command::Repl
            } else {
                eprintln!("No subcommand given. Run `rnx --help` for the command list, or `rnx repl` for a shell.");
                std::process::exit(2);
            }
        }
    };
    let worker_config = if worker {
        std::env::var(cli::test_runner::CHILD_WORKER_CONFIG_ENV)
            .ok()
            .filter(|value| !value.is_empty())
            .and_then(|value| parse_worker_config(&value))
    } else {
        None
    };
    if let Some(resolved) = worker_config {
        frontend::config::resolve::install(resolved);
    } else {
        if let Some((root, requested)) = cmd::target_selection_input(&command)
            && let Err(e) = cmd::activate_target(&root, requested.as_deref())
        {
            eprintln!("{e}");
            std::process::exit(1);
        }
        install_resolved_config(
            &command,
            &matches,
            args.backtrace.as_deref(),
            args.prefer_system,
            args.prefer_bundled,
        );
    }
    let prefer = frontend::config::resolve::current().native_prefer();
    cmd::dispatch(command, verbose, quiet, no_color, prefer);
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::CommandFactory;

    fn clap_version_output(flag: &str) -> String {
        let cmd = cli::args::Cli::command()
            .long_version(Box::leak(cli::version::long_version().into_boxed_str()) as &str)
            .color(clap::ColorChoice::Never);
        let err = cmd
            .try_get_matches_from(["rnx", flag])
            .expect_err("version flag exits through clap");
        let rendered = err.render().to_string();
        cli::term::strip_ansi(&rendered)
    }

    #[test]
    fn version_fast_path_matches_clap_output() {
        for flag in ["--version", "-V"] {
            let raw = vec!["rnx".to_string(), flag.to_string()];
            let fast = version_fast_path(&raw).expect("exact version invocation");
            assert_eq!(fast, clap_version_output(flag), "{flag}");
        }
        let short = version_fast_path(&["rnx".to_string(), "-V".to_string()]).unwrap();
        assert_eq!(short, format!("{}\n", cli::version::short_line()));
        let long = version_fast_path(&["rnx".to_string(), "--version".to_string()]).unwrap();
        assert!(
            long.starts_with(&format!("rnx {}\n", cli::version::SHORT)),
            "{long}"
        );
    }

    #[test]
    fn version_fast_path_is_exact_only() {
        for raw in [
            vec!["rnx"],
            vec!["rnx", "version"],
            vec!["rnx", "--version", "extra"],
            vec!["rnx", "--no-color", "--version"],
            vec!["rnx", "build", "--version"],
            vec!["rnx", "-V", "-V"],
        ] {
            let raw: Vec<String> = raw.into_iter().map(str::to_string).collect();
            assert!(version_fast_path(&raw).is_none(), "{raw:?}");
        }
    }

    #[test]
    fn worker_config_roundtrip_preserves_fingerprint() {
        use frontend::config::resolve::{CliOverrides, resolve_defaults};
        use frontend::native::NativePrefer;
        use frontend::project::BacktraceMode;
        use frontend::rustdep::bridge::LtoMode;

        let overrides = CliOverrides {
            lto_mode: Some(LtoMode::Fat),
            opt_level: Some(0),
            debug: Some(true),
            jobs: Some(3),
            memory_cap: Some(1024),
            native_prefer: Some(NativePrefer::Bundled),
            backtrace: Some(BacktraceMode::Full),
            max_frames: Some(2),
            max_frames_full: Some(9),
            ..CliOverrides::default()
        };
        let resolved = resolve_defaults("test", &overrides);
        let fingerprint = resolved.fingerprint();
        let restored = parse_worker_config(&fingerprint).expect("worker config parses");
        assert_eq!(restored.profile(), "test");
        assert_eq!(restored.fingerprint(), fingerprint);
        assert_eq!(restored.jobs(), Some(3));
        assert_eq!(restored.memory_cap(), Some(1024));
        assert_eq!(restored.lto(), LtoMode::Fat);
        assert_eq!(restored.native_prefer(), NativePrefer::Bundled);
        assert_eq!(restored.backtrace(), BacktraceMode::Full);
        assert_eq!(restored.max_frames(), 2);
        assert_eq!(restored.max_frames_full(), 9);
    }

    #[test]
    fn worker_config_rejects_malformed_fingerprints() {
        assert!(parse_worker_config("").is_none());
        assert!(parse_worker_config("nonsense\n").is_none());
        assert!(parse_worker_config("profile=test\njobs=many\n").is_none());
        assert!(parse_worker_config("profile=test\nunknown=1\n").is_none());
    }
}
