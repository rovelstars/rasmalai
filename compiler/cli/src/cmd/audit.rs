
pub(super) fn run_audit(
    path: Option<std::path::PathBuf>,
    json: bool,
    export_manifest: bool,
    licenses: bool,
    deny_license: Vec<String>,
    registry: Option<String>,
    sbom: Option<cli::args::SbomFormat>,
    sbom_out: Option<std::path::PathBuf>,
) {
    let dir = match path {
        Some(p) => p,
        None => match std::env::current_dir() {
            Ok(d) => d,
            Err(e) => {
                eprintln!("error: cannot read working directory: {e}");
                std::process::exit(1);
            }
        },
    };
    if let Some(format) = sbom {
        let text = match format {
            cli::args::SbomFormat::Cyclonedx => cli::audit::sbom_cyclonedx(&dir),
            cli::args::SbomFormat::Spdx => cli::audit::sbom_spdx(&dir),
        };
        let text = match text {
            Ok(t) => t,
            Err(e) => {
                eprintln!("error: {e}");
                std::process::exit(1);
            }
        };
        match sbom_out {
            Some(out) => {
                if let Err(e) = std::fs::write(&out, &text) {
                    eprintln!("error: cannot write SBOM to `{}`: {e}", out.display());
                    std::process::exit(1);
                }
                eprintln!("sbom: wrote {} to {}", format_label(format), out.display());
            }
            None => print!("{text}"),
        }
        return;
    }
    let report = match cli::audit::audit_path(&dir) {
        Ok(r) => r,
        Err(e) => {
            eprintln!("error: {e}");
            std::process::exit(1);
        }
    };
    if export_manifest {
        println!("{}", cli::audit::export_manifest(&report));
        return;
    }
    if json {
        println!("{}", cli::audit::report_json(&report));
    } else {
        let drift = cli::audit::lockfile_drift(&dir);
        print!("{}", cli::audit::render_audit_text(&report, &drift));
    }
    match frontend::security::scan_dep_runtime_imports(&dir) {
        Ok(hits) if hits.is_empty() => {}
        Ok(hits) => {
            eprint!("{}", cli::report::render_security_issues(&hits));
            eprintln!(
                "hint: call the owning `@std/*` wrapper instead of the `__rnx_*` internal"
            );
            std::process::exit(1);
        }
        Err(e) => {
            eprintln!("error: {e}");
            std::process::exit(1);
        }
    }
    let denied = cli::audit::parse_deny_licenses(&deny_license);
    for license in &denied {
        if !frontend::license::is_known_spdx(license) {
            eprintln!("error[E108]: unknown license `{license}` in --deny-license (expected a known SPDX id)");
            std::process::exit(1);
        }
    }
    let mut license_failed = false;
    if licenses || !denied.is_empty() {
        match cli::audit::license_report_for_dir(&dir) {
            Ok(license_report) => {
                let text = cli::audit::render_license_text(&license_report, &denied);
                if json {
                    eprint!("{text}");
                } else {
                    print!("{text}");
                }
                if !cli::audit::denied_hits(&license_report, &denied).is_empty() {
                    license_failed = true;
                }
                if !license_report.conflicts.is_empty() {
                    license_failed = true;
                }
            }
            Err(e) => {
                if licenses || !denied.is_empty() {
                    eprintln!("error: {e}");
                    std::process::exit(1);
                }
            }
        }
    }
    let base = cli::audit::advisory_registry(registry.as_deref());
    match cli::audit::audit_advisories(&dir, &base) {
        cli::audit::AdvisoryCheck::Skipped(note) => {
            eprintln!("note: {note}");
        }
        cli::audit::AdvisoryCheck::Rejected(reason) => {
            eprintln!("error: {reason}");
            std::process::exit(1);
        }
        cli::audit::AdvisoryCheck::Done(findings) => {
            let text = cli::audit::render_advisory_text(&findings);
            if json {
                eprint!("{text}");
            } else {
                print!("{text}");
            }
            if registry::advisory::has_hold(&findings) {
                std::process::exit(1);
            }
        }
    }
    if license_failed {
        std::process::exit(1);
    }
}

fn format_label(format: cli::args::SbomFormat) -> &'static str {
    match format {
        cli::args::SbomFormat::Cyclonedx => "cyclonedx",
        cli::args::SbomFormat::Spdx => "spdx",
    }
}
