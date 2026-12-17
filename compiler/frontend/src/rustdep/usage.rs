use crate::token::{Token, TokenKind};
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

fn record_module_spec(spec: &str, modules: &BTreeSet<String>, out: &mut BTreeSet<String>) {
    if spec.is_empty() || spec.contains("::") {
        return;
    }
    for dep in modules {
        if spec == dep {
            out.insert(dep.clone());
        } else if let Some(tail) = spec.strip_prefix(&format!("{dep}/")) {
            if !tail.is_empty() {
                out.insert(dep.clone());
                out.insert(spec.to_string());
            }
        }
    }
}

fn collect_import_specs(tokens: &[Token]) -> BTreeSet<String> {
    let mut specs = BTreeSet::new();
    for (index, token) in tokens.iter().enumerate() {
        let source_start = match &token.kind {
            TokenKind::From => index + 1,
            TokenKind::Import
                if matches!(
                    tokens.get(index + 1).map(|next| &next.kind),
                    Some(TokenKind::StrOpen)
                ) =>
            {
                index + 1
            }
            _ => continue,
        };
        if !matches!(
            tokens.get(source_start).map(|next| &next.kind),
            Some(TokenKind::StrOpen)
        ) {
            continue;
        }
        if let Some(Token { kind: TokenKind::StrText(spec), .. }) = tokens.get(source_start + 1) {
            specs.insert(spec.clone());
        }
    }
    specs
}

fn scan_dir(
    root: &Path,
    modules: &BTreeSet<String>,
    out: &mut BTreeSet<String>,
    visited: &mut BTreeSet<PathBuf>,
) {
    let Ok(canonical) = std::fs::canonicalize(root) else { return };
    if !visited.insert(canonical) {
        return;
    }
    let Ok(entries) = std::fs::read_dir(root) else { return };
    let mut paths: Vec<PathBuf> = entries.flatten().map(|entry| entry.path()).collect();
    paths.sort();
    for path in paths {
        let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        if matches!(name.as_str(), ".rnx-cache" | "target" | "node_modules" | ".git") {
            continue;
        }
        let Ok(meta) = std::fs::symlink_metadata(&path) else { continue };
        let is_dir = if meta.file_type().is_symlink() {
            std::fs::canonicalize(&path).is_ok_and(|target| target.is_dir())
        } else {
            meta.is_dir()
        };
        if is_dir {
            scan_dir(&path, modules, out, visited);
            continue;
        }
        if path.extension().is_some_and(|ext| ext != "rnx") {
            continue;
        }
        let Ok(source) = std::fs::read_to_string(&path) else { continue };
        let Ok(tokens) = crate::lexer::lex(&source) else { continue };
        for spec in collect_import_specs(&tokens) {
            record_module_spec(&spec, modules, out);
        }
    }
}

/// Wrapper module paths reached by `from "..."` imports in the project and
/// its vendored packages. Only these wrappers belong in a usage-driven
/// `bridge.rnx`; generated wrappers that no program imports may contain shapes
/// rnx would reject if every file were loaded at once.
pub fn imported_wrapper_paths(root: &Path, modules: &BTreeSet<String>) -> BTreeSet<String> {
    let mut roots = vec![root.to_path_buf()];
    if let Some(vendor) = std::env::var_os("RNX_VENDOR_DIR") {
        roots.push(PathBuf::from(vendor));
    }
    let mut found = BTreeSet::new();
    let mut seen = BTreeSet::new();
    let mut visited = BTreeSet::new();
    for candidate in roots {
        if seen.insert(candidate.clone()) {
            scan_dir(&candidate, modules, &mut found, &mut visited);
        }
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn collects_direct_and_nested_wrapper_paths() {
        let dir = crate::scratch::dir("wrapper-usage");
        std::fs::write(
            dir.join("main.rnx"),
            "import { a } from \"probe\"\nimport { b } from \"probe/nested/widget\"\nimport { c } from \"@std/bytes\"\n",
        )
        .unwrap();
        let modules: BTreeSet<String> = ["probe".to_string()].into_iter().collect();
        let found = imported_wrapper_paths(&dir, &modules);
        assert!(found.contains("probe"));
        assert!(found.contains("probe/nested/widget"));
        assert!(!found.contains("@std/bytes"));
    }

    #[test]
    fn collects_multiline_import_clause() {
        let dir = crate::scratch::dir("wrapper-usage-multiline");
        std::fs::write(
            dir.join("main.rnx"),
            "import {\n    a,\n    b\n} from \"probe\"\n",
        )
        .unwrap();
        let modules: BTreeSet<String> = ["probe".to_string()].into_iter().collect();
        let found = imported_wrapper_paths(&dir, &modules);
        assert!(found.contains("probe"), "{found:?}");
    }

    #[test]
    fn strings_outside_import_sources_are_ignored() {
        let dir = crate::scratch::dir("wrapper-usage-false-positive");
        std::fs::write(dir.join("main.rnx"), "export default { name: \"probe\" }\n").unwrap();
        let modules: BTreeSet<String> = ["probe".to_string()].into_iter().collect();
        let found = imported_wrapper_paths(&dir, &modules);
        assert!(found.is_empty(), "{found:?}");
    }

    #[cfg(unix)]
    #[test]
    fn symlink_cycle_terminates() {
        let dir = crate::scratch::dir("wrapper-usage-cycle");
        std::fs::write(dir.join("main.rnx"), "import { a } from \"probe\"\n").unwrap();
        std::os::unix::fs::symlink(&dir, dir.join("loop")).unwrap();
        let modules: BTreeSet<String> = ["probe".to_string()].into_iter().collect();
        let found = imported_wrapper_paths(&dir, &modules);
        assert!(found.contains("probe"));
    }
}
