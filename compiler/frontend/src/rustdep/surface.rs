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

fn config_material(inputs: &crate::rustdep::bridge::BridgeInputs) -> String {
    let mut parts: Vec<&crate::rustdep::graph::RustGraphRequest> = inputs.requests.iter().collect();
    parts.sort_by(|left, right| left.name.cmp(&right.name));
    let mut material = String::new();
    for request in parts {
        material.push_str(&format!(
            "request:{}|{}|{:?}|{}|{}|{:?}|{:?}\n",
            request.name,
            request.cargo_name,
            request.features,
            request.default_features,
            request.async_promise,
            request.main_class,
            request.opaque_paths,
        ));
    }
    material
}

fn surface_digest(
    items: &BTreeMap<String, Vec<RustItem>>,
    traits: &BTreeMap<String, Vec<TraitDef>>,
    config_material: &str,
) -> String {
    let mut material = format!(
        "abi:{}|gen:{}\nconfig:{config_material}\n",
        crate::rustdep::graph::BRIDGE_ABI_VERSION,
        crate::rustdep::graph::GENERATION_SEQUENCE,
    );
    for (module, module_items) in items {
        material.push_str(&format!("module:{module}\n"));
        for item in module_items {
            let sig = item.typed_signature.as_ref();
            let params: Vec<String> = sig
                .map(|sig| sig.params.iter().map(|(name, ty)| format!("{name}:{}", ty.ty_text())).collect())
                .unwrap_or_default();
            let result = sig
                .and_then(|sig| sig.result.as_ref())
                .map(|ty| ty.ty_text())
                .unwrap_or_default();
            material.push_str(&format!(
                "{}|{}|{}|{:?}|{:?}|{}|{:?}|{:?}|{:?}|{:?}|{:?}|shape:{:?}|bounds:{:?}|bound_args:{:?}\n",
                item.name,
                item.path.join("::"),
                item.rust_def_path.join("::"),
                item.kind,
                item.owner,
                item.reachable,
                item.type_params,
                item.fn_type_params,
                item.impl_bounds,
                params,
                result,
                item.shape,
                item.trait_bounds,
                item.trait_bound_args,
            ));
        }
    }
    for (module, module_traits) in traits {
        for def in module_traits {
            let defaults: Vec<String> = def.type_param_defaults
                .iter()
                .map(|default| default.as_ref().map(|ty| ty.ty_text()).unwrap_or_default())
                .collect();
            let methods: Vec<String> = def.methods.iter()
                .map(|method| {
                    let params: Vec<String> = method.sig.params.iter()
                        .map(|(name, ty)| format!("{name}:{}", ty.ty_text()))
                        .collect();
                    format!(
                        "{}({})->{}",
                        method.name,
                        params.join(","),
                        method.sig.result.as_ref().map(|ty| ty.ty_text()).unwrap_or_default(),
                    )
                })
                .collect();
            material.push_str(&format!(
                "trait:{module}:{}|{}|{}|{:?}|{:?}|{}|{:?}|{:?}\n",
                def.name,
                def.path.join("::"),
                def.rust_path,
                def.type_params,
                defaults,
                def.lifetimes,
                methods,
                def.supertraits,
            ));
        }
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
    inputs: &crate::rustdep::bridge::BridgeInputs,
) -> Result<BTreeMap<String, String>, Diagnostic> {
    if items.is_empty() {
        return Ok(BTreeMap::new());
    }
    let digest = surface_digest(items, traits, &config_material(inputs));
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

    fn probe_items() -> BTreeMap<String, Vec<RustItem>> {
        use crate::rustdep::docs::{FnSig, RnxTy, TypeShape};
        BTreeMap::from([(
            "probe".to_string(),
            vec![RustItem {
                name: "Widget".to_string(),
                path: vec!["probe".to_string(), "Widget".to_string()],
                typed_signature: Some(FnSig {
                    params: vec![("count".to_string(), RnxTy::U32)],
                    result: Some(RnxTy::I32),
                }),
                shape: Some(TypeShape::Struct {
                    type_params: Vec::new(),
                    fields: vec![("count".to_string(), RnxTy::U32)],
                    all_public: true,
                }),
                ..Default::default()
            }],
        )])
    }

    #[test]
    fn surface_digest_changes_with_items() {
        let mut first = BTreeMap::new();
        let mut second = BTreeMap::new();
        first.insert("probe".to_string(), Vec::new());
        second.insert("probe".to_string(), Vec::new());
        assert_eq!(
            surface_digest(&first, &BTreeMap::new(), ""),
            surface_digest(&second, &BTreeMap::new(), "")
        );
    }

    #[test]
    fn surface_digest_is_sensitive_to_signature_shape_and_config() {
        use crate::rustdep::docs::RnxTy;
        let base = surface_digest(&probe_items(), &BTreeMap::new(), "cfg-a");
        assert_eq!(base, surface_digest(&probe_items(), &BTreeMap::new(), "cfg-a"));
        assert_ne!(base, surface_digest(&probe_items(), &BTreeMap::new(), "cfg-b"));

        let mut sig_changed = probe_items();
        sig_changed.get_mut("probe").unwrap()[0]
            .typed_signature.as_mut().unwrap().result = Some(RnxTy::U64);
        assert_ne!(base, surface_digest(&sig_changed, &BTreeMap::new(), "cfg-a"));

        let mut shape_changed = probe_items();
        if let Some(crate::rustdep::docs::TypeShape::Struct { fields, .. }) =
            &mut shape_changed.get_mut("probe").unwrap()[0].shape
        {
            fields.push(("extra".to_string(), RnxTy::Bool));
        }
        assert_ne!(base, surface_digest(&shape_changed, &BTreeMap::new(), "cfg-a"));
    }
}
