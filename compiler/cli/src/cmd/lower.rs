use std::path::{Path, PathBuf};

pub(super) fn run_lower(
    input: PathBuf,
    out: PathBuf,
    target: Option<String>,
    opt_level: String,
    entry: String,
    verbose: bool,
    quiet: bool,
) {
    let lvl: u8 = match opt_level.as_str() {
        "0" => 0,
        "1" => 1,
        "2" => 2,
        "3" => 3,
        _ => {
            eprintln!("opt level must be 0, 1, 2, or 3");
            std::process::exit(2);
        }
    };
    // The LIR text header is hardcoded to x86_64-linux-gnu by lir::dump.
    // main.rs target activation validates the triple (unknown -> E108), but a
    // valid non-default triple does not yet change the emitted header. Fail
    // loud, mirroring the selfhost verb, until dumpModule/currentTargetFacts
    // take a Target descriptor (named gap, lane C).
    const DEFAULT_LOWER_TARGET: &str = "x86_64-unknown-linux-gnu";
    let target_str = match &target {
        Some(t) if t != DEFAULT_LOWER_TARGET => {
            eprintln!(
                "error[E108]: `rnx lower --target {t}` is not supported yet: dumpModule and currentTargetFacts only emit x86_64-unknown-linux-gnu"
            );
            std::process::exit(1);
        }
        Some(t) => t.clone(),
        None => DEFAULT_LOWER_TARGET.to_string(),
    };
    if verbose {
        eprintln!(
            "rnx: lower in={} out={} target={} opt={} entry={}",
            input.display(),
            out.display(),
            target_str,
            lvl,
            entry
        );
    }
    let path_str = input.to_string_lossy().into_owned();
    let prog = match cli::load_program_cfg(
        &path_str,
        lvl,
        &entry,
        &cli::CompileConfig::default(),
    ) {
        Ok(p) => p,
        Err(diags) => {
            for d in &diags {
                eprintln!("{}", d);
            }
            std::process::exit(1);
        }
    };
    let text = lir::dump::dump_module(&prog.lir);
    let tmp = staged_path(&out);
    if std::fs::write(&tmp, &text).is_err() {
        eprintln!("error[E108]: cannot write output `{}`", out.display());
        std::process::exit(1);
    }
    if std::fs::rename(&tmp, &out).is_err() {
        let _ = std::fs::remove_file(&tmp);
        eprintln!("error[E108]: cannot publish output `{}`", out.display());
        std::process::exit(1);
    }
    if !quiet {
        eprintln!(
            "lowered in={} out={} target={} opt={} entry={}",
            input.display(),
            out.display(),
            target_str,
            lvl,
            entry
        );
    }
}

fn staged_path(out: &Path) -> PathBuf {
    let mut s = out.as_os_str().to_os_string();
    s.push(".tmp.rnx-lower");
    PathBuf::from(s)
}