#[cfg(test)]
#[path = "../../testkit/scratch.rs"]
mod scratch;

mod cmd;
use clap::{CommandFactory, FromArgMatches};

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

fn main() {
    let raw: Vec<String> = std::env::args().collect();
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
    if !sysroot.is_host() {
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
    if let Some((root, requested)) = cmd::target_selection_input(&command)
        && let Err(e) = cmd::activate_target(&root, requested.as_deref())
    {
        eprintln!("{e}");
        std::process::exit(1);
    }
    cmd::fetch::install_registry_transport();
    install_resolved_config(
        &command,
        &matches,
        args.backtrace.as_deref(),
        args.prefer_system,
        args.prefer_bundled,
    );
    let prefer = frontend::config::resolve::current().native_prefer();
    cmd::dispatch(command, verbose, quiet, no_color, prefer);
}
