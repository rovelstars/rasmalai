use crate::checksum::Sha256;
use crate::rustdep::bridge::BridgeInputs;
use crate::rustdep::docs::{RustItem, TraitDef};
use crate::rustdep::rustdoc;
use diagnostics::{Code, Diagnostic};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

pub fn builds_root() -> PathBuf {
    crate::cache::global_cache_dir().join("bridge-builds")
}

pub(crate) fn staging_path(root: &Path, tag: &str) -> PathBuf {
    use std::sync::atomic::{AtomicU64, Ordering};
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let unique = format!("{tag}-{}-{}.tmp", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed));
    root.join(unique)
}

pub(crate) fn publish_dir(staged: &Path, target: &Path) -> Result<(), Diagnostic> {
    match std::fs::rename(staged, target) {
        Ok(()) => Ok(()),
        Err(e) if matches!(
            e.kind(),
            std::io::ErrorKind::AlreadyExists | std::io::ErrorKind::DirectoryNotEmpty
        ) => {
            if !target.is_dir() {
                return Err(Diagnostic::new(
                    Code::E108,
                    format!("cannot publish {}: target is not a directory", target.display()),
                ));
            }
            std::fs::remove_dir_all(staged).ok();
            Ok(())
        }
        Err(e) => Err(Diagnostic::new(
            Code::E108,
            format!("cannot publish {}: {e}", target.display()),
        )),
    }
}

const LAYOUT_VERSION: u32 = 2;

pub fn build_digest(
    wrapper_digest: &str,
    surfaces: &BTreeMap<String, String>,
    monomorphs: &BTreeMap<String, Vec<Vec<String>>>,
    used: &BTreeSet<String>,
    inputs: &BridgeInputs,
) -> String {
    let mut material = format!("layout:{LAYOUT_VERSION}\nwrapper:{wrapper_digest}\n");
    material.push_str(&format!("abi:{}\n", crate::rustdep::graph::BRIDGE_ABI_VERSION));
    material.push_str(&format!("rnx:{}\n", env!("CARGO_PKG_VERSION")));
    material.push_str(&format!("rustc:{}\nllvm:{}\nhost:{}\n", inputs.rustc_version, inputs.llvm_version, inputs.host));
    material.push_str(&format!("profile:{:?}\nlto:{:?}\n", inputs.profile, inputs.lto));
    material.push_str(&format!("async:{}\n", inputs.async_promise()));
    if inputs.native_trace_enabled() {
        material.push_str("native_trace:true\n");
    }
    for (module, digest) in surfaces {
        material.push_str(&format!("surface:{module}:{digest}\n"));
    }
    for (module, paths) in inputs.opaque_paths_by_module() {
        for (name, path) in paths {
            material.push_str(&format!("opaque:{module}:{name}:{path}\n"));
        }
    }
    for (module, types) in inputs.opaque_constructors_by_module() {
        for (type_name, methods) in types {
            for (name, signature) in methods {
                material.push_str(&format!("ctor:{module}:{type_name}:{name}:{signature}\n"));
            }
        }
    }
    for (module, types) in inputs.opaque_methods_by_module() {
        for (type_name, methods) in types {
            for (name, signature) in methods {
                material.push_str(&format!("method:{module}:{type_name}:{name}:{signature}\n"));
            }
        }
    }
    for (module, tuples) in monomorphs {
        material.push_str(&format!("mono:{module}:{}\n", tuples.iter().map(|t| t.join(",")).collect::<Vec<_>>().join(";")));
    }
    for module in used {
        material.push_str(&format!("used:{module}\n"));
    }
    Sha256::hexdigest(material.as_bytes())
}

fn tag(module: &str) -> String {
    module
        .split(|c: char| c == '_' || c == '/')
        .filter(|part| !part.is_empty())
        .map(|part| {
            let mut chars = part.chars();
            match chars.next() {
                Some(first) => first.to_uppercase().collect::<String>() + chars.as_str(),
                None => String::new(),
            }
        })
        .collect()
}

fn exported_names(source: &str) -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    for line in source.lines() {
        if line.starts_with(char::is_whitespace) {
            continue;
        }
        let trimmed = line.trim();
        let unqualified = trimmed
            .strip_prefix("export ")
            .or_else(|| trimmed.strip_prefix("pub "))
            .unwrap_or(trimmed);
        for keyword in ["fn ", "class ", "struct ", "enum ", "trait ", "interface ", "record "] {
            if let Some(rest) = unqualified.strip_prefix(keyword) {
                let name = rest.split(|c: char| c == '(' || c == '{' || c == '<' || c.is_whitespace()).next().unwrap_or("");
                if !name.is_empty() {
                    out.insert(name.to_string());
                }
                break;
            }
        }
        if let Some(list) = trimmed.strip_prefix("export {") {
            if let Some(end) = list.find('}') {
                for spec in list[..end].split(',') {
                    let name = spec.trim().split(" as ").last().unwrap_or("").trim();
                    if !name.is_empty() {
                        out.insert(name.to_string());
                    }
                }
            }
        }
    }
    out
}

fn collect_wrapper_files(base: &Path, dir: &Path, out: &mut Vec<(String, PathBuf)>) {
    let Ok(entries) = std::fs::read_dir(dir) else { return };
    let mut entries: Vec<_> = entries.flatten().collect();
    entries.sort_by_key(|entry| entry.path());
    for entry in entries {
        let path = entry.path();
        if path.is_dir() {
            collect_wrapper_files(base, &path, out);
        } else if path.extension().is_some_and(|ext| ext == "rnx") {
            let name = path
                .strip_prefix(base)
                .unwrap_or(&path)
                .with_extension("")
                .to_string_lossy()
                .replace('\\', "/");
            out.push((name, path));
        }
    }
}

fn split_imports(source: &str) -> (Vec<Vec<String>>, String) {
    let mut imports: Vec<Vec<String>> = Vec::new();
    let mut body = Vec::new();
    let mut in_import = false;
    for line in source.lines() {
        if in_import {
            if let Some(block) = imports.last_mut() {
                block.push(line.to_string());
            }
            if line.contains("from ") {
                in_import = false;
            }
            continue;
        }
        if line.trim_start().starts_with("import ") {
            imports.push(vec![line.to_string()]);
            if !line.contains("from ") {
                in_import = true;
            }
            continue;
        }
        body.push(line.to_string());
    }
    (imports, body.join("\n"))
}

fn rename_identifiers(source: &str, map: &BTreeMap<String, String>, prefix: &str) -> String {
    #[derive(PartialEq)]
    enum State {
        Normal,
        LineComment,
        BlockComment,
        Str,
        Char,
    }
    let chars: Vec<char> = source.chars().collect();
    let mut out = String::new();
    let mut state = State::Normal;
    let mut after_dot = false;
    let mut last_ident = String::new();
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        match state {
            State::Normal => {
                if c == '/' && chars.get(i + 1) == Some(&'/') {
                    out.push_str("//");
                    i += 2;
                    state = State::LineComment;
                    continue;
                }
                if c == '/' && chars.get(i + 1) == Some(&'*') {
                    out.push_str("/*");
                    i += 2;
                    state = State::BlockComment;
                    continue;
                }
                if c == '"' {
                    out.push(c);
                    i += 1;
                    state = State::Str;
                    continue;
                }
                if c == '\'' {
                    out.push(c);
                    i += 1;
                    state = State::Char;
                    continue;
                }
                if c.is_ascii_alphanumeric() || c == '_' {
                    let start = i;
                    while i < chars.len() && (chars[i].is_ascii_alphanumeric() || chars[i] == '_') {
                        i += 1;
                    }
                    let token: String = chars[start..i].iter().collect();
                    let renamed = if after_dot && !last_ident.starts_with(prefix) {
                        token.clone()
                    } else {
                        map.get(&token).cloned().unwrap_or_else(|| token.clone())
                    };
                    if !after_dot {
                        last_ident = renamed.clone();
                    }
                    out.push_str(&renamed);
                    after_dot = false;
                    continue;
                }
                after_dot = c == '.';
                out.push(c);
                i += 1;
            }
            State::LineComment => {
                out.push(c);
                i += 1;
                if c == '\n' {
                    state = State::Normal;
                }
            }
            State::BlockComment => {
                out.push(c);
                i += 1;
                if c == '*' && chars.get(i) == Some(&'/') {
                    out.push('/');
                    i += 1;
                    state = State::Normal;
                }
            }
            State::Str | State::Char => {
                out.push(c);
                i += 1;
                if c == '\\' && i < chars.len() {
                    out.push(chars[i]);
                    i += 1;
                } else if (state == State::Str && c == '"') || (state == State::Char && c == '\'') {
                    state = State::Normal;
                }
            }
        }
    }
    out
}

/// Builds one implementation file per build digest. Every generated wrapper
/// is merged into `bridge.rnx` with its top-level names tagged by module, so
/// all names live in one namespace and collisions are resolved at once. The
/// `<module>.rnx` files are thin shims that re-export the original names.
pub fn generate_build_layout(
    wrapper_dir: &Path,
    digest: &str,
    used: Option<&BTreeSet<String>>,
) -> Result<PathBuf, Diagnostic> {
    let root = builds_root();
    let dir = root.join(digest);
    if dir.is_dir() {
        return Ok(dir);
    }
    let staged = staging_path(&root, &format!(".{digest}"));
    std::fs::create_dir_all(&staged).map_err(|e| {
        Diagnostic::new(Code::E108, format!("cannot create bridge build staging directory: {e}"))
    })?;
    let mut files = Vec::new();
    collect_wrapper_files(wrapper_dir, wrapper_dir, &mut files);
    if let Some(used) = used {
        if !used.is_empty() {
            files.retain(|(module, _)| used.contains(module));
        }
    }
    let mut imports: Vec<String> = Vec::new();
    let mut seen_imports: BTreeSet<String> = BTreeSet::new();
    let mut bodies: Vec<String> = Vec::new();
    let mut shims: BTreeMap<String, Vec<(String, String)>> = BTreeMap::new();
    for (module, path) in &files {
        let source = std::fs::read_to_string(path).map_err(|e| {
            Diagnostic::new(Code::E108, format!("cannot read generated wrapper: {e}"))
        })?;
        let (module_imports, body) = split_imports(&source);
        for block in module_imports {
            let key = block.join("\n");
            if seen_imports.insert(key) {
                imports.extend(block);
            }
        }
        let prefix = tag(module);
        let names = exported_names(&source);
        let rename: BTreeMap<String, String> = names
            .iter()
            .map(|name| (name.clone(), format!("{prefix}{name}")))
            .collect();
        bodies.push(rename_identifiers(&body, &rename, &prefix));
        for name in &names {
            shims.entry(module.clone()).or_default().push((format!("{prefix}{name}"), name.clone()));
        }
    }
    let mut bridge = String::from("// Generated by rnx. One namespace for all Rust wrappers.\n");
    for line in imports {
        bridge.push_str(&line);
        bridge.push('\n');
    }
    for body in bodies {
        bridge.push_str(&body);
        bridge.push('\n');
    }
    std::fs::write(staged.join("bridge.rnx"), &bridge).map_err(|e| {
        Diagnostic::new(Code::E108, format!("cannot write bridge.rnx: {e}"))
    })?;
    for (module, names) in shims {
        let depth = module.matches('/').count();
        let bridge_path = if depth == 0 {
            "./bridge.rnx".to_string()
        } else {
            format!("{}bridge.rnx", "../".repeat(depth))
        };
        let mut source = String::from("// Generated by rnx. Thin module shim.\n");
        for (unique, original) in names {
            source.push_str(&format!("export {{ {unique} as {original} }} from \"{bridge_path}\"\n"));
        }
        let shim = staged.join(format!("{module}.rnx"));
        if let Some(parent) = shim.parent() {
            std::fs::create_dir_all(parent).ok();
        }
        std::fs::write(shim, source).map_err(|e| {
            Diagnostic::new(Code::E108, format!("cannot write bridge shim: {e}"))
        })?;
    }
    publish_dir(&staged, &dir)?;
    Ok(dir)
}

pub fn ensure_layout(
    root: &Path,
    key: &str,
    surface_digests: &BTreeMap<String, String>,
    monomorphs: &BTreeMap<String, Vec<Vec<String>>>,
    inputs: &BridgeInputs,
    items: &BTreeMap<String, Vec<RustItem>>,
    traits: &BTreeMap<String, Vec<TraitDef>>,
) -> Result<String, Diagnostic> {
    let externals = inputs.opaque_paths_by_module();
    let constructors = inputs.opaque_constructors_by_module();
    let methods = inputs.opaque_methods_by_module();
    let (_, wrapper_digest) = rustdoc::generate_wrappers_with_digest_promise_methods(root, key, items, traits, monomorphs, inputs.async_promise(), inputs.native_trace_enabled(), inputs.main_class(), &externals, &constructors, &methods, &rustdoc::declared_media_modules(&inputs.requests))?;
    let modules: BTreeSet<String> = items.keys().cloned().collect();
    let used = crate::rustdep::usage::imported_wrapper_paths(root, &modules);
    let digest = build_digest(&wrapper_digest, surface_digests, monomorphs, &used, inputs);
    generate_build_layout(&rustdoc::wrappers_root().join(&wrapper_digest), &digest, Some(&used))?;
    let marker = crate::rustdep::bridge::bridge_dir(root, key).join("wrapper-layout");
    std::fs::write(marker, &digest).map_err(|e| {
        Diagnostic::new(Code::E108, format!("cannot write wrapper layout marker: {e}"))
    })?;
    Ok(digest)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn staging_paths_are_unique_within_a_process() {
        let root = Path::new("staging");
        let first = staging_path(root, "probe");
        let second = staging_path(root, "probe");
        assert_ne!(first, second);
        assert!(first.starts_with(root));
    }

    #[test]
    fn publish_dir_replaces_only_missing_targets() {
        let base = crate::scratch::dir("layout-publish");
        let staged = staging_path(&base, "stage");
        std::fs::create_dir_all(&staged).unwrap();
        std::fs::write(staged.join("bridge.rnx"), "one").unwrap();
        let target = base.join("target");
        publish_dir(&staged, &target).unwrap();
        assert_eq!(std::fs::read_to_string(target.join("bridge.rnx")).unwrap(), "one");

        let staged_again = staging_path(&base, "stage");
        std::fs::create_dir_all(&staged_again).unwrap();
        std::fs::write(staged_again.join("bridge.rnx"), "two").unwrap();
        publish_dir(&staged_again, &target).unwrap();
        assert_eq!(std::fs::read_to_string(target.join("bridge.rnx")).unwrap(), "one");
        assert!(!staged_again.exists());
    }
}
