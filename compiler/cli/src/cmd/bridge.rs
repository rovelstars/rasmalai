use cli::args::{BridgeAction, ShimAction};
use diagnostics::{Code, Diagnostic};
use frontend::project::ProjectConfig;
use frontend::rustdep::graph;
use frontend::rustdep::shim::{ShimImport, load_shims};
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;

pub(super) fn run_bridge(action: BridgeAction) {
    match action {
        BridgeAction::Shim { action } => match action {
            ShimAction::Check => run_shim_check(),
            ShimAction::Draft { items } => run_shim_draft(items, true),
            ShimAction::Suggest => run_shim_draft(Vec::new(), false),
        },
    }
}

fn fail(message: String) -> ! {
    eprintln!("{}", Diagnostic::new(Code::E108, message));
    std::process::exit(1);
}

fn project_root() -> PathBuf {
    let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    frontend::project::find_project_root(&cwd).unwrap_or(cwd)
}

fn load_config(root: &Path) -> Arc<ProjectConfig> {
    match ProjectConfig::load_from_dir(root) {
        Ok(Some(cfg)) => cfg,
        Ok(None) => fail(format!("no Project.config found under `{}`", root.display())),
        Err(e) => fail(format!("{e}")),
    }
}

fn run_shim_check() {
    let root = project_root();
    let cfg = load_config(&root);
    let shim = match load_shims(&root, &cfg) {
        Ok(Some(shim)) => shim,
        Ok(None) => fail("Project.config declares no `shims` file; add `shims: \"src/shims.rnx\"` first".to_string()),
        Err(e) => fail(format!("{e}")),
    };
    let requests = graph::requests_from_config(&cfg, &root);
    let mut owners = BTreeSet::new();
    for request in &requests {
        owners.insert(request.name.replace('-', "_"));
        owners.insert(request.cargo_name.replace('-', "_"));
    }
    for import in &shim.imports {
        let owner = import.owner_crate().replace('-', "_");
        if !owners.contains(&owner) {
            fail(format!(
                "{}: rust path is not rooted at a declared rust dependency (declared: {})",
                shim.provenance(import.span()),
                owners.iter().cloned().collect::<Vec<_>>().join(", ")
            ));
        }
    }
    if shim.imports.is_empty() {
        println!("OK {} declares no rust imports", shim.path.display());
        return;
    }
    let toolchain = match cli::detect_toolchain_cached() {
        Ok(t) => t,
        Err(e) => fail(e),
    };
    match graph::resolve_rust_graph_with_requests(&root, requests, &toolchain) {
        Ok(_) => {
            for import in &shim.imports {
                println!("OK {}", import.describe());
            }
        }
        Err(e) => fail(format!("{e}")),
    }
}

struct Candidate {
    line: String,
    key: String,
}

fn unsupported_files(root: &Path) -> Vec<PathBuf> {
    let base = root.join(".rnx-cache/rust-bridge");
    let mut out = Vec::new();
    fn walk(dir: &Path, out: &mut Vec<PathBuf>, depth: usize) {
        if depth > 4 {
            return;
        }
        let Ok(entries) = std::fs::read_dir(dir) else { return };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                walk(&path, out, depth + 1);
            } else if path.extension().is_some_and(|e| e == "md")
                && path.file_name().is_some_and(|n| n.to_string_lossy().ends_with(".unsupported.md"))
            {
                out.push(path);
            }
        }
    }
    walk(&base, &mut out, 0);
    out.sort();
    out
}

fn rust_ty_to_rnx(ty: &str) -> String {
    let ty = ty.trim();
    match ty {
        "u8" => "U8".to_string(),
        "u16" => "U16".to_string(),
        "u32" => "U32".to_string(),
        "u64" => "U64".to_string(),
        "i64" => "Int".to_string(),
        "f64" => "Float".to_string(),
        "f32" => "F32".to_string(),
        "bool" => "Bool".to_string(),
        "String" | "&str" | "str" => "String".to_string(),
        "char" => "Char".to_string(),
        "usize" => "Usize".to_string(),
        "isize" => "Isize".to_string(),
        "()" => "Void".to_string(),
        other => other.rsplit("::").next().unwrap_or(other).to_string(),
    }
}

fn fn_candidate(module_path: &str, name: &str, reason: &str) -> Option<String> {
    let start = reason.find("fn(")?;
    let after = &reason[start + 3..];
    let close = after.find(')')?;
    let params_text = &after[..close];
    let tail = after[close + 1..].trim();
    let mut params = Vec::new();
    if !params_text.trim().is_empty() {
        for part in params_text.split(',') {
            let part = part.trim();
            let (pname, pty) = part.split_once(':')?;
            params.push(format!("{}: {}", pname.trim(), rust_ty_to_rnx(pty)));
        }
    }
    let (fn_name, alias) = match name.split_once('.') {
        Some((ty, method)) => (method.to_string(), Some(format!(" as {ty}.{method}"))),
        None => (camel_name(name), None),
    };
    let ret = match name.split_once('.') {
        Some((ty, _)) => format!(": {ty}"),
        None => match tail.strip_prefix("->") {
            Some(r) => format!(": {}", rust_ty_to_rnx(r)),
            None => String::new(),
        },
    };
    let alias = alias.unwrap_or_default();
    Some(format!(
        "import {{ fn {fn_name}({}){ret}{alias} }} from rust \"{module_path}\"",
        params.join(", ")
    ))
}

fn camel_name(snake: &str) -> String {
    let mut out = String::new();
    let mut upper = false;
    for ch in snake.chars() {
        if ch == '_' {
            upper = true;
        } else if upper {
            out.extend(ch.to_uppercase());
            upper = false;
        } else {
            out.push(ch);
        }
    }
    out
}

fn candidates(root: &Path) -> Vec<Candidate> {
    let mut out = Vec::new();
    for file in unsupported_files(root) {
        let Ok(text) = std::fs::read_to_string(&file) else { continue };
        for line in text.lines() {
            let Some(rest) = line.strip_prefix("- ") else { continue };
            let Some((qualified, reason)) = rest.split_once(": ") else { continue };
            let segments: Vec<&str> = qualified.split("::").filter(|s| !s.is_empty()).collect();
            let Some((name, module_segments)) = segments.split_last() else { continue };
            let module_path = module_segments.join("::");
            if module_path.is_empty() {
                continue;
            }
            let line_text = if name.chars().next().is_some_and(|c| c.is_ascii_uppercase()) && !name.contains('.') {
                format!("import {{ {name} }} from rust \"{module_path}\"")
            } else {
                match fn_candidate(&module_path, name, reason) {
                    Some(l) => l,
                    None => continue,
                }
            };
            out.push(Candidate { line: line_text, key: format!("{module_path}::{name}") });
        }
    }
    out.sort_by(|a, b| a.line.cmp(&b.line));
    out.dedup_by(|a, b| a.line == b.line);
    out
}

fn run_shim_draft(items: Vec<String>, write: bool) {
    let root = project_root();
    let cfg = load_config(&root);
    if unsupported_files(&root).is_empty() {
        fail("no unsupported records under `.rnx-cache/rust-bridge`; run `rnx lock` first".to_string());
    }
    let mut all = candidates(&root);
    if !items.is_empty() {
        all.retain(|c| items.iter().any(|item| c.key.contains(item.as_str()) || c.line.contains(item.as_str())));
    }
    let shim_rel = cfg.shims.clone().unwrap_or_else(|| "src/shims.rnx".to_string());
    let shim_path = root.join(&shim_rel);
    let existing = std::fs::read_to_string(&shim_path).unwrap_or_default();
    let existing_imported: BTreeSet<String> = match load_shims(&root, &cfg) {
        Ok(Some(shim)) => shim
            .imports
            .iter()
            .map(|i| match i {
                ShimImport::Type { name, .. } => name.clone(),
                ShimImport::Fn { sig, .. } => sig.name.to_string(),
                ShimImport::ExportAll { path, .. } => format!("export * from rust \"{path}\""),
            })
            .collect(),
        _ => BTreeSet::new(),
    };
    let already_written = |line: &str| existing.lines().any(|l| l.trim() == line.trim());
    let already_imported = |c: &Candidate| {
        let name = c.key.rsplit("::").next().unwrap_or("");
        existing_imported.contains(name)
    };
    let fresh: Vec<&Candidate> = all
        .iter()
        .filter(|c| !already_written(&c.line) && !already_imported(c))
        .collect();
    if !write {
        for c in &fresh {
            println!("{}", c.line);
        }
        return;
    }
    if fresh.is_empty() {
        println!("no new candidates to append to `{}`", shim_path.display());
        return;
    }
    if let Some(parent) = shim_path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let mut text = existing;
    if !text.is_empty() && !text.ends_with('\n') {
        text.push('\n');
    }
    for c in &fresh {
        text.push_str(&c.line);
        text.push('\n');
        println!("added {}", c.line);
    }
    if let Err(e) = std::fs::write(&shim_path, text) {
        fail(format!("cannot write `{}`: {e}", shim_path.display()));
    }
}
