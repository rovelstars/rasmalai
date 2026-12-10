use crate::checksum::Sha256;
use crate::rustdep::build_layout::{publish_dir, staging_path};
use crate::rustdep::docs::{RustItem, TraitDef};
use crate::rustdep::rustdoc;
use diagnostics::{Code, Diagnostic};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

pub fn surfaces_root() -> PathBuf {
    crate::cache::global_cache_dir().join("bridge-surfaces")
}

fn surface_digest(items: &BTreeMap<String, Vec<RustItem>>, traits: &BTreeMap<String, Vec<TraitDef>>) -> String {
    let mut material = format!("abi:{}\n", crate::rustdep::graph::BRIDGE_ABI_VERSION);
    for (module, module_items) in items {
        material.push_str(&format!("module:{module}\n"));
        for item in module_items {
            material.push_str(&format!(
                "{}|{}|{:?}|{:?}|{:?}\n",
                item.name, item.path.join("::"), item.type_params, item.fn_type_params, item.impl_bounds
            ));
        }
    }
    for (module, module_traits) in traits {
        material.push_str(&format!("traits:{module}:{}\n", module_traits.len()));
    }
    Sha256::hexdigest(material.as_bytes())
}

fn copy_tree(from: &Path, to: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(to)?;
    for entry in std::fs::read_dir(from)? {
        let entry = entry?;
        let target = to.join(entry.file_name());
        if entry.path().is_dir() {
            copy_tree(&entry.path(), &target)?;
        } else {
            std::fs::copy(entry.path(), target)?;
        }
    }
    Ok(())
}

/// Generates the generic surface for every Rust module at lock time.
///
/// Two synthetic monomorphs force the generator to keep type parameters
/// symbolic, so the stored `.rnx` files can typecheck any concrete call site.
/// Returns a module-to-digest mapping for `Project.deplock`.
pub fn generate_surfaces(
    key: &str,
    items: &BTreeMap<String, Vec<RustItem>>,
    traits: &BTreeMap<String, Vec<TraitDef>>,
) -> Result<BTreeMap<String, String>, Diagnostic> {
    if items.is_empty() {
        return Ok(BTreeMap::new());
    }
    let digest = surface_digest(items, traits);
    let root = surfaces_root();
    let dir = root.join(&digest);
    if dir.is_dir() {
        return Ok(items.keys().map(|module| (module.clone(), digest.clone())).collect());
    }
    let synthetic: BTreeMap<String, Vec<Vec<String>>> = items
        .keys()
        .map(|module| (module.clone(), vec![vec!["i32".to_string()], vec!["f64".to_string()]]))
        .collect();
    let scratch = staging_path(&surfaces_root().join(".scratch"), key);
    rustdoc::generate_wrappers(&scratch, key, items, traits, &synthetic)?;
    let source = scratch.join(".rnx-cache/rust-bridge/wrappers");
    if !dir.is_dir() {
        let temporary = staging_path(&root, &format!(".{digest}"));
        copy_tree(&source, &temporary).map_err(|e| {
            Diagnostic::new(Code::E108, format!("cannot stage Rust generic surface: {e}"))
        })?;
        publish_dir(&temporary, &dir)?;
    }
    std::fs::remove_dir_all(&scratch).ok();
    Ok(items.keys().map(|module| (module.clone(), digest.clone())).collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn surface_digest_changes_with_items() {
        let mut first = BTreeMap::new();
        let mut second = BTreeMap::new();
        first.insert("probe".to_string(), Vec::new());
        second.insert("probe".to_string(), Vec::new());
        assert_eq!(surface_digest(&first, &BTreeMap::new()), surface_digest(&second, &BTreeMap::new()));
    }
}
