use diagnostics::theme::{AuraColor, AuraTheme};

pub(super) fn run_doctor(repair_std: bool, registry: Option<String>, quiet: bool) {
    if repair_std {
        return super::download::repair_stdlib(registry, quiet);
    }
    let theme = AuraTheme::active();
    let stdlib_missing = match frontend::stdlib_seed::read_std_pin() {
        None => {
            println!("stdlib cache: no pin file");
            println!(
                "  {}",
                theme.paint(
                    AuraColor::Muted,
                    "Run `rnx download` to seed the standard library cache."
                )
            );
            true
        }
        Some(pin) => {
            let missing = frontend::stdlib_seed::missing_std_packages();
            if missing.is_empty() {
                println!(
                    "stdlib cache: {} packages, {}",
                    cli::term::human_count(pin.packages.len() as u64),
                    theme.paint(AuraColor::Green, "complete")
                );
                match frontend::products::std_products_summary() {
                    Some((files, pkgs)) if files > 0 => {
                        println!(
                            "stdlib products: {} ({} files across {} packages)",
                            theme.paint(diagnostics::theme::AuraColor::Green, "precompiled"),
                            cli::term::human_count(files as u64),
                            cli::term::human_count(pkgs as u64)
                        );
                    }
                    _ => {
                        println!(
                            "stdlib products: {}",
                            theme.paint(diagnostics::theme::AuraColor::Orange, "absent")
                        );
                        println!(
                            "  {}",
                            theme.paint(
                                AuraColor::Muted,
                                "Run `rnx download` to precompile them."
                            )
                        );
                    }
                }
                false
            } else {
                println!(
                    "stdlib cache: {} package{} missing ({})",
                    cli::term::human_count(missing.len() as u64),
                    if missing.len() == 1 { "" } else { "s" },
                    missing.join(", ")
                );
                println!(
                    "  {}",
                    theme.paint(
                        AuraColor::Muted,
                        "Run `rnx download` or `rnx doctor --repair-std`."
                    )
                );
                true
            }
        }
    };
    print_product_status();
    print_linker_status();
    if stdlib_missing {
        std::process::exit(1);
    }
}

fn print_linker_status() {
    let theme = AuraTheme::active();
    let target_os = linker::host_target()
        .map(|target| target.os.as_str())
        .unwrap_or(std::env::consts::OS);
    let report = linker::selection::describe_selection(target_os);
    let driver = report.driver.as_deref().unwrap_or("none found");
    println!(
        "linker: {} selected (requested {}, source {}), C driver {}",
        theme.paint(AuraColor::Green, report.effective.label()),
        report.requested.label(),
        report.source.label(),
        driver
    );
    let present = |label: &str, found: bool| {
        let state = if found {
            theme.paint(AuraColor::Green, "present")
        } else {
            theme.paint(AuraColor::Orange, "absent")
        };
        println!("  {label}: {state}");
    };
    present("wild", report.wild_present);
    present("mold", report.mold_present);
    println!(
        "  lld: {}",
        if report.lld_present {
            theme.paint(AuraColor::Green, "present on PATH")
        } else if report.rust_lld_present {
            theme.paint(AuraColor::Green, "present via rust-lld sysroot")
        } else {
            theme.paint(AuraColor::Orange, "absent")
        }
    );
}

fn print_product_status() {
    let theme = AuraTheme::active();
    let plain = AuraTheme::plain();
    let (files, bytes) = frontend::products::products_usage();
    println!(
        "products: {} files using {} under {}",
        cli::term::human_count(files as u64),
        cli::telemetry::fmt_bytes(&plain, bytes),
        frontend::products::products_root().display()
    );
    println!(
        "product objects: {} under {}",
        cli::telemetry::fmt_bytes(&plain, frontend::products::global_objects_usage_bytes()),
        frontend::products::global_objects_root().display()
    );
    let cwd = std::env::current_dir().unwrap_or_else(|_| std::path::PathBuf::from("."));
    let root = frontend::project::find_project_root(&cwd).unwrap_or(cwd);
    for status in frontend::modules::product_statuses(&root) {
        match &status.version {
            Some(version) => {
                println!(
                    "dep {}@{}: {}",
                    theme.paint(diagnostics::theme::AuraColor::Cyan, &status.pkg),
                    theme.paint(diagnostics::theme::AuraColor::Muted, version),
                    if status.present {
                        theme.paint(diagnostics::theme::AuraColor::Green, "cached")
                    } else {
                        theme.paint(diagnostics::theme::AuraColor::Orange, "absent")
                    }
                );
            }
            None => {
                println!(
                    "dep {}: {}",
                    theme.paint(diagnostics::theme::AuraColor::Cyan, &status.pkg),
                    theme.paint(
                        diagnostics::theme::AuraColor::Muted,
                        "unpinned (a floating range never caches)"
                    )
                );
            }
        }
    }
}
