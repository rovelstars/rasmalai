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
    let linker_report = print_linker_status();
    let mut failed = stdlib_missing;
    if !check_linker(&linker_report) {
        failed = true;
    }
    if !check_store() {
        failed = true;
    }
    check_registry(registry.as_deref());
    check_on_path();
    if failed {
        std::process::exit(1);
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Verdict {
    Pass,
    Warn,
    Fail,
}

fn check_line(name: &str, verdict: Verdict, detail: &str, hint: Option<&str>) {
    let theme = AuraTheme::active();
    let label = match verdict {
        Verdict::Pass => theme.paint(AuraColor::Green, "pass"),
        Verdict::Warn => theme.paint(AuraColor::Orange, "warn"),
        Verdict::Fail => theme.paint(AuraColor::Red, "FAIL"),
    };
    println!("{name}: {label} - {detail}");
    if let Some(hint) = hint {
        println!("  {}", theme.paint(AuraColor::Muted, hint));
    }
}

fn check_linker(report: &linker::selection::SelectionReport) -> bool {
    match report.driver.as_deref() {
        Some(driver) => {
            check_line(
                "linker check",
                Verdict::Pass,
                &format!("{} via {driver} is available", report.effective.label()),
                None,
            );
            true
        }
        None => {
            check_line(
                "linker check",
                Verdict::Fail,
                "no C driver (cc, gcc, or clang) found on PATH",
                Some("install gcc or clang so native builds can link"),
            );
            false
        }
    }
}

fn store_writable(root: &std::path::Path) -> Result<(), String> {
    std::fs::create_dir_all(root).map_err(|e| format!("cannot create `{}`: {e}", root.display()))?;
    let probe = root.join(format!(".doctor-probe-{}", std::process::id()));
    let wrote = std::fs::write(&probe, "ok").map_err(|e| e.to_string());
    let _ = std::fs::remove_file(&probe);
    wrote.map(|()| ()).map_err(|e| format!("cannot write in `{}`: {e}", root.display()))
}

fn check_store() -> bool {
    let root = frontend::cache::global_cache_dir();
    match store_writable(&root) {
        Ok(()) => {
            check_line("store check", Verdict::Pass, &format!("writable at {}", root.display()), None);
            true
        }
        Err(e) => {
            check_line(
                "store check",
                Verdict::Fail,
                &e,
                Some("check permissions on the cache directory, or set RNX_CACHE_HOME to a writable directory"),
            );
            false
        }
    }
}

fn registry_host_port(url: &str) -> Option<(String, u16)> {
    let (scheme, rest) = match url.split_once("://") {
        Some((s, r)) => (s, r),
        None => ("https", url),
    };
    let authority = rest.split('/').next().unwrap_or(rest);
    let authority = authority.rsplit('@').next().unwrap_or(authority);
    if authority.is_empty() {
        return None;
    }
    let default_port = if scheme.eq_ignore_ascii_case("http") { 80 } else { 443 };
    if let Some(rest) = authority.strip_prefix('[') {
        let end = rest.find(']')?;
        let host = &rest[..end];
        let port = rest[end + 1..]
            .strip_prefix(':')
            .and_then(|p| p.parse::<u16>().ok())
            .unwrap_or(default_port);
        if host.is_empty() {
            return None;
        }
        return Some((host.to_string(), port));
    }
    match authority.rsplit_once(':') {
        Some((host, port)) if !host.is_empty() => {
            let port = port.parse::<u16>().ok().unwrap_or(default_port);
            Some((host.to_string(), port))
        }
        _ => Some((authority.to_string(), default_port)),
    }
}

fn probe_registry(host: &str, port: u16) -> Result<(), String> {
    use std::net::ToSocketAddrs;
    let mut addrs = (host, port)
        .to_socket_addrs()
        .map_err(|e| format!("cannot resolve {host}: {e}"))?;
    let addr = addrs.next().ok_or_else(|| format!("cannot resolve {host}"))?;
    std::net::TcpStream::connect_timeout(&addr, std::time::Duration::from_millis(1500))
        .map(|_| ())
        .map_err(|e| e.to_string())
}

fn check_registry(registry: Option<&str>) {
    if sysroot::store::offline_flag() {
        check_line("registry check", Verdict::Warn, "skipped (offline mode)", None);
        return;
    }
    let url = cli::audit::advisory_registry(registry);
    match registry_host_port(&url) {
        Some((host, port)) => match probe_registry(&host, port) {
            Ok(()) => check_line(
                "registry check",
                Verdict::Pass,
                &format!("reachable at {host}:{port}"),
                None,
            ),
            Err(e) => check_line(
                "registry check",
                Verdict::Warn,
                &format!("{host}:{port} unreachable ({e}); cached dependencies still build"),
                Some("check network access, or point RNX_REGISTRY/--registry at a reachable registry"),
            ),
        },
        None => check_line(
            "registry check",
            Verdict::Warn,
            &format!("cannot parse registry URL `{url}`"),
            Some("set RNX_REGISTRY to a valid http(s) URL"),
        ),
    }
}

fn find_on_path(path_var: &std::ffi::OsStr, name: &str) -> Option<std::path::PathBuf> {
    std::env::split_paths(path_var)
        .map(|d| d.join(name))
        .find(|p| p.is_file())
}

fn check_on_path() {
    let exe = match std::env::current_exe() {
        Ok(p) => p,
        Err(e) => {
            check_line("path check", Verdict::Warn, &format!("cannot locate this binary: {e}"), None);
            return;
        }
    };
    let name = exe
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| "rnx".to_string());
    let found = std::env::var_os("PATH").and_then(|p| find_on_path(&p, &name));
    match found {
        Some(on_path) => {
            let same = std::fs::canonicalize(&on_path).ok() == std::fs::canonicalize(&exe).ok()
                && std::fs::canonicalize(&on_path).is_ok();
            if same || on_path == exe {
                check_line(
                    "path check",
                    Verdict::Pass,
                    &format!("{} is on PATH (rnx {})", on_path.display(), env!("CARGO_PKG_VERSION")),
                    None,
                );
            } else {
                check_line(
                    "path check",
                    Verdict::Warn,
                    &format!(
                        "PATH has {} but this binary is {}; the two can skew",
                        on_path.display(),
                        exe.display()
                    ),
                    Some("put this binary's directory first on PATH, or remove the other rnx from PATH"),
                );
            }
        }
        None => {
            let dir = exe
                .parent()
                .map(|p| p.display().to_string())
                .unwrap_or_default();
            check_line(
                "path check",
                Verdict::Warn,
                &format!("rnx is not on PATH (running {})", exe.display()),
                Some(&format!("add {dir} to PATH if you want bare `rnx` commands to use this binary")),
            );
        }
    }
}

fn print_linker_status() -> linker::selection::SelectionReport {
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
    report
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

#[cfg(test)]
mod tests {
    use super::{find_on_path, registry_host_port, store_writable};

    #[test]
    fn registry_host_port_parses_schemes_ports_and_userinfo() {
        assert_eq!(
            registry_host_port("https://rasmalai.rovelstars.com"),
            Some(("rasmalai.rovelstars.com".to_string(), 443))
        );
        assert_eq!(
            registry_host_port("http://127.0.0.1:9"),
            Some(("127.0.0.1".to_string(), 9))
        );
        assert_eq!(
            registry_host_port("http://user:pass@registry.example.com/api"),
            Some(("registry.example.com".to_string(), 80))
        );
        assert_eq!(registry_host_port("https://"), None);
        assert_eq!(registry_host_port(""), None);
    }

    #[test]
    fn find_on_path_locates_program_in_path_dirs() {
        let dir = crate::scratch::dir("doctor-path");
        std::fs::write(dir.join("rnx"), "x").unwrap();
        let found = find_on_path(dir.path().as_os_str(), "rnx").unwrap();
        assert_eq!(found, dir.join("rnx"));
        assert!(find_on_path(dir.path().as_os_str(), "missing-tool").is_none());
    }

    #[test]
    fn store_writable_accepts_scratch_and_rejects_file_as_dir() {
        let dir = crate::scratch::dir("doctor-store");
        let root = dir.join("cache");
        assert!(store_writable(&root).is_ok());
        assert!(root.is_dir());
        let file = dir.join("afile");
        std::fs::write(&file, "x").unwrap();
        assert!(store_writable(&file.join("sub")).is_err());
    }
}
