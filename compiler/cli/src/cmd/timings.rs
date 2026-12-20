use std::process::Stdio;
use std::time::Instant;

pub(super) fn run_timings(
    path: Option<std::path::PathBuf>,
    json: bool,
    package: Option<String>,
    trace_out: Option<std::path::PathBuf>,
) {
    let cwd = std::env::current_dir().unwrap_or_else(|_| std::path::PathBuf::from("."));
    let root = match &path {
        Some(p) => frontend::project::find_project_root(p)
            .or_else(|| frontend::project::find_workspace_root(p))
            .unwrap_or_else(|| p.clone()),
        None => frontend::project::find_project_root(&cwd)
            .or_else(|| frontend::project::find_workspace_root(&cwd))
            .unwrap_or(cwd),
    };
    let trace_path =
        trace_out.unwrap_or_else(|| root.join(".rnx-cache").join("timings.trace.json"));
    if let Some(parent) = trace_path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let before = frontend::modules::product_statuses(&root);
    let exe = match std::env::current_exe() {
        Ok(p) => p,
        Err(e) => {
            eprintln!("error: cannot locate the rnx binary: {e}");
            std::process::exit(1);
        }
    };
    let mut cmd = std::process::Command::new(exe);
    cmd.arg("build")
        .arg("--time-passes")
        .arg("--trace")
        .arg(&trace_path);
    if let Some(p) = &path {
        cmd.arg(p);
    }
    if let Some(pkg) = &package {
        cmd.arg("--package").arg(pkg);
    }
    cmd.stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let started = Instant::now();
    let output = match cmd.output() {
        Ok(o) => o,
        Err(e) => {
            eprintln!("error: cannot run build for timings: {e}");
            std::process::exit(1);
        }
    };
    let wall_ms = started.elapsed().as_secs_f64() * 1000.0;
    if !output.status.success() {
        eprint!("{}", String::from_utf8_lossy(&output.stdout));
        eprint!("{}", String::from_utf8_lossy(&output.stderr));
        std::process::exit(output.status.code().unwrap_or(1));
    }
    let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
    let phases = parse_phases(&stderr);
    let after = frontend::modules::product_statuses(&root);
    let mut deps = Vec::new();
    for status in &before {
        let was_present = status.present;
        let now_present = after
            .iter()
            .find(|s| s.pkg == status.pkg)
            .map(|s| s.present)
            .unwrap_or(false);
        let hit = was_present;
        let _ = now_present;
        deps.push((status.pkg.clone(), hit));
    }
    if json {
        println!("{}", timings_json(wall_ms, &phases, &deps, &trace_path));
        return;
    }
    if let Some(summary) = pass_summary_block(&stderr) {
        print!("{summary}");
        if !summary.ends_with('\n') {
            println!();
        }
    } else {
        println!("pass timings: none reported (build took {wall_ms:.1} ms)");
    }
    for (name, hit) in &deps {
        if *hit {
            println!("dep {name}: hit (cached)");
        } else {
            println!("dep {name}: miss (built)");
        }
    }
    println!("total: {wall_ms:.1} ms");
    println!("trace: {}", trace_path.display());
}

fn pass_summary_block(stderr: &str) -> Option<String> {
    let start = stderr.find("pass timings")?;
    let mut block = String::from(&stderr[start..]);
    if !block.ends_with('\n') {
        block.push('\n');
    }
    Some(block)
}

fn parse_phases(stderr: &str) -> Vec<(String, f64)> {
    let mut out = Vec::new();
    let mut in_summary = false;
    for line in stderr.lines() {
        if line.starts_with("pass timings") {
            in_summary = true;
            continue;
        }
        if !in_summary {
            continue;
        }
        if line.starts_with("  ") || line.starts_with("note:") {
            continue;
        }
        let mut parts = line.split_whitespace();
        let Some(name) = parts.next() else { continue };
        if name == "pass" || name == "total" {
            continue;
        }
        let Some(ms) = parts.next().and_then(|t| t.parse::<f64>().ok()) else {
            continue;
        };
        out.push((name.to_string(), ms));
    }
    out
}

fn timings_json(
    wall_ms: f64,
    phases: &[(String, f64)],
    deps: &[(String, bool)],
    trace: &std::path::Path,
) -> String {
    let phases_json: Vec<serde_json::Value> = phases
        .iter()
        .map(|(name, ms)| serde_json::json!({ "name": name, "ms": ms }))
        .collect();
    let deps_json: Vec<serde_json::Value> = deps
        .iter()
        .map(|(name, hit)| {
            let ms: serde_json::Value = if *hit {
                serde_json::json!(0.0)
            } else {
                serde_json::Value::Null
            };
            serde_json::json!({ "name": name, "hit": hit, "ms": ms })
        })
        .collect();
    serde_json::json!({
        "schema": 1,
        "total_ms": wall_ms,
        "phases": phases_json,
        "deps": deps_json,
        "trace": trace.display().to_string(),
    })
    .to_string()
}

#[cfg(test)]
mod tests {
    use super::{parse_phases, timings_json};

    const SUMMARY: &str = "pass timings (120 lines):\npass                 ms      %   peakMB\nlex_parse           12     30.0%        -\n  subpass            3     7.5%\ntypecheck          1.2     3.0%        -\nlower             0.82     2.0%        -\ntotal              15  (8000 lines/sec)\nnote: files = 2\n";

    #[test]
    fn parses_top_level_phases_only() {
        let phases = parse_phases(SUMMARY);
        assert_eq!(phases.len(), 3, "{phases:?}");
        assert_eq!(phases[0], ("lex_parse".to_string(), 12.0));
        assert_eq!(phases[1], ("typecheck".to_string(), 1.2));
        assert_eq!(phases[2], ("lower".to_string(), 0.82));
        let sum: f64 = phases.iter().map(|(_, ms)| ms).sum();
        assert!(sum <= 15.0 + 0.01, "phase sum {sum} above total");
    }

    #[test]
    fn empty_summary_yields_no_phases() {
        assert!(parse_phases("artifact: x\n").is_empty());
    }

    #[test]
    fn json_shape_is_schema_one() {
        let phases = parse_phases(SUMMARY);
        let deps = vec![("widget".to_string(), true), ("gadget".to_string(), false)];
        let text = timings_json(20.0, &phases, &deps, std::path::Path::new("/tmp/t.json"));
        let value: serde_json::Value = serde_json::from_str(&text).unwrap();
        assert_eq!(value["schema"], 1);
        assert_eq!(value["total_ms"], 20.0);
        assert_eq!(value["phases"].as_array().unwrap().len(), 3);
        assert_eq!(value["deps"][0]["name"], "widget");
        assert_eq!(value["deps"][0]["hit"], true);
        assert_eq!(value["deps"][0]["ms"], 0.0);
        assert_eq!(value["deps"][1]["hit"], false);
        assert!(value["deps"][1]["ms"].is_null());
        assert_eq!(value["trace"], "/tmp/t.json");
    }
}
