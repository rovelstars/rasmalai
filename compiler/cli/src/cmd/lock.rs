pub(super) fn run_lock(
    package: Option<String>,
    target: Option<String>,
    pin_bridge: Option<String>,
    prefer: frontend::native::NativePrefer,
    quiet: bool,
) {
    if let Some(digest) = pin_bridge.as_deref() {
        match write_bridge_pin(digest) {
            Ok(()) => println!("pinned rust bridge index {digest}"),
            Err(e) => {
                eprintln!("{e}");
                std::process::exit(1);
            }
        }
        return;
    }
    let result = super::with_status(quiet, "Resolving dependencies", || {
        cli::lock_scope_with_target(None, package.as_deref(), prefer, target.as_deref())
    });
    match result {
        Ok(count) => {
            if let Ok(cwd) = std::env::current_dir()
                && let Some(scope) = frontend::project::find_workspace_root(&cwd)
                && let Err(e) = frontend::stdlib_seed::record_project_std_pins_missing(&scope)
            {
                eprintln!("{e}");
                std::process::exit(1);
            }
            let theme = diagnostics::theme::AuraTheme::active();
            println!(
                "{} {} packages to Project.deplock",
                theme.paint(diagnostics::theme::AuraColor::Purple, "Locked"),
                theme.paint(
                    diagnostics::theme::AuraColor::Orange,
                    &count.to_string()
                )
            );
        }
        Err(e) => {
            eprintln!("{e}");
            std::process::exit(1);
        }
    }
}

pub(super) fn write_bridge_pin(digest: &str) -> Result<(), diagnostics::Diagnostic> {
    use diagnostics::{Code, Diagnostic};
    let error = |message: String| Diagnostic::new(Code::E108, message);
    if !frontend::oci::is_artifact_digest(digest) {
        return Err(error(format!(
            "bridge index digest must be `sha256:<64 lowercase hex>`, got `{digest}`"
        )));
    }
    let root = std::env::current_dir().unwrap_or_else(|_| std::path::PathBuf::from("."));
    let path = root.join(frontend::deplock::LOCK_FILE);
    let text = std::fs::read_to_string(&path)
        .map_err(|e| error(format!("cannot read `{}`: {e}", path.display())))?;
    let updated = if let Some(start) = text.find("rust: {") {
        let mut out = text[..start + 7].to_string();
        let rest = &text[start + 7..];
        if let Some((begin, end)) = artifact_digest_span(rest) {
            out.push_str(&rest[..begin]);
            out.push_str(&format!("artifactDigest: \"{digest}\","));
            out.push_str(&rest[end..]);
        } else {
            out.push_str(&format!("\n        artifactDigest: \"{digest}\","));
            out.push_str(rest);
        }
        out
    } else {
        return Err(error("Project.deplock has no `rust` block; run `rnx lock` first".to_string()));
    };
    std::fs::write(&path, updated)
        .map_err(|e| error(format!("cannot write `{}`: {e}", path.display())))
}

fn artifact_digest_span(text: &str) -> Option<(usize, usize)> {
    let key = "artifactDigest:";
    let start = text.find(key)?;
    let after = &text[start + key.len()..];
    let quote = after.find('"')?;
    let end_quote = after[quote + 1..].find('"')? + quote + 2;
    Some((start, start + key.len() + end_quote))
}
