pub(super) fn run_outdated(
    package: Option<String>,
    json: bool,
    prefer: frontend::native::NativePrefer,
) {
    if sysroot::store::offline_flag() {
        eprintln!(
            "error[E108]: `rnx outdated` needs registry access, but offline mode is set (RNX_OFFLINE or --offline); rerun without it"
        );
        std::process::exit(1);
    }
    let target = match cli::resolve_scope_target(None, package.as_deref()) {
        Ok(t) => t,
        Err(e) => {
            eprintln!("{e}");
            std::process::exit(1);
        }
    };
    let scope_root = match target.scope_root {
        Some(r) => r,
        None => {
            eprintln!("error[E108]: No file specified and no Project.config found");
            std::process::exit(1);
        }
    };
    let manifest = match frontend::project::load_manifest(&scope_root) {
        Ok(Some(m)) => m,
        Ok(None) => {
            eprintln!("error[E108]: No file specified and no Project.config found");
            std::process::exit(1);
        }
        Err(e) => {
            eprintln!("{e}");
            std::process::exit(1);
        }
    };
    let summary = match manifest.workspace {
        Some(ws) => {
            let members = match frontend::project::resolve_workspace_members(&scope_root, &ws) {
                Ok(m) => m,
                Err(e) => {
                    eprintln!("{e}");
                    std::process::exit(1);
                }
            };
            frontend::deplock::ProjectDepLock::update_workspace_lock(
                &scope_root,
                &members,
                prefer,
                &[],
                false,
            )
        }
        None => {
            let cfg = match manifest.project {
                Some(c) => c,
                None => {
                    eprintln!(
                        "error[E108]: {}: missing [project] section",
                        scope_root.display()
                    );
                    std::process::exit(1);
                }
            };
            frontend::deplock::ProjectDepLock::update_lock(&scope_root, &cfg, prefer, &[], false)
        }
    };
    let summary = match summary {
        Ok((_, s)) => s,
        Err(e) => {
            eprintln!("{e}");
            eprintln!(
                "hint: `rnx outdated` only reports; check registry reachability, or run `rnx update` to apply changes"
            );
            std::process::exit(1);
        }
    };
    if json {
        let mut rows: Vec<serde_json::Value> = Vec::new();
        for c in &summary.updated {
            rows.push(serde_json::json!({
                "name": c.name, "locked": c.old, "available": c.new, "major": false
            }));
        }
        for c in &summary.held {
            rows.push(serde_json::json!({
                "name": c.name, "locked": c.old, "available": c.new, "major": true
            }));
        }
        println!(
            "{}",
            serde_json::json!({ "schema": 1, "outdated": rows }).to_string()
        );
        return;
    }
    let theme = diagnostics::theme::AuraTheme::active();
    for change in &summary.updated {
        println!(
            "{} locked {}, latest compatible {} (run `rnx update {}`)",
            theme.paint(diagnostics::theme::AuraColor::Cyan, &change.name),
            theme.paint(diagnostics::theme::AuraColor::Muted, &change.old),
            theme.paint(diagnostics::theme::AuraColor::Green, &change.new),
            change.name,
        );
    }
    for held in &summary.held {
        println!(
            "{} locked {}, latest {} crosses a major version (run `rnx update --major {}`)",
            theme.paint(diagnostics::theme::AuraColor::Cyan, &held.name),
            theme.paint(diagnostics::theme::AuraColor::Muted, &held.old),
            held.new,
            held.name,
        );
    }
    if summary.updated.is_empty() && summary.held.is_empty() {
        println!("All registry dependencies are up to date.");
    }
}
