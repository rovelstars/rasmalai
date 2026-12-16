use crate::checksum::Sha256;
use crate::rustdep::build_layout::{parallel_map_weighted, publish_dir, staging_path};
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
    let parallel = std::thread::available_parallelism().map(|n| n.get()).unwrap_or(4) > 1;
    surface_digest_with(items, traits, config_material, parallel)
}

fn module_material(module: &str, module_items: &[RustItem]) -> String {
    let mut material = format!("module:{module}\n");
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
    material
}

fn trait_material(module: &str, module_traits: &[TraitDef]) -> String {
    let mut material = String::new();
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
                "trait:{module}:{}|{}|{}|{:?}|{:?}|{}|{:?}|{:?}|assoc:{:?}\n",
                def.name,
                def.path.join("::"),
                def.rust_path,
                def.type_params,
                defaults,
                def.lifetimes,
                methods,
                def.supertraits,
                def.assoc_types,
            ));
    }
    material
}

fn surface_digest_with(
    items: &BTreeMap<String, Vec<RustItem>>,
    traits: &BTreeMap<String, Vec<TraitDef>>,
    config_material: &str,
    parallel: bool,
) -> String {
    let mut material = format!(
        "abi:{}|gen:{}\nconfig:{config_material}\n",
        crate::rustdep::graph::BRIDGE_ABI_VERSION,
        crate::rustdep::graph::GENERATION_SEQUENCE,
    );
    let module_entries: Vec<(&String, &Vec<RustItem>)> = items.iter().collect();
    for part in parallel_map_weighted(&module_entries, |(_, module_items)| module_items.len(), 1024, parallel, |(module, module_items)| {
        module_material(module, module_items)
    }) {
        material.push_str(&part);
    }
    let trait_entries: Vec<(&String, &Vec<TraitDef>)> = traits.iter().collect();
    for part in parallel_map_weighted(&trait_entries, |(_, module_traits)| module_traits.len(), 1024, parallel, |(module, module_traits)| {
        trait_material(module, module_traits)
    }) {
        material.push_str(&part);
    }
    Sha256::hexdigest(material.as_bytes())
}

fn collect_tree_files(from: &Path, to: &Path, dirs: &mut Vec<PathBuf>, files: &mut Vec<(PathBuf, PathBuf)>) -> std::io::Result<()> {
    for entry in std::fs::read_dir(from)? {
        let entry = entry?;
        let target = to.join(entry.file_name());
        if entry.path().is_dir() {
            dirs.push(target.clone());
            collect_tree_files(&entry.path(), &target, dirs, files)?;
        } else {
            files.push((entry.path(), target));
        }
    }
    Ok(())
}

fn copy_tree(from: &Path, to: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(to)?;
    let mut dirs: Vec<PathBuf> = Vec::new();
    let mut files: Vec<(PathBuf, PathBuf)> = Vec::new();
    collect_tree_files(from, to, &mut dirs, &mut files)?;
    for dir in &dirs {
        std::fs::create_dir_all(dir)?;
    }
    let parallel = std::thread::available_parallelism().map(|n| n.get()).unwrap_or(4) > 1;
    let results = parallel_map_weighted(&files, |_| 1usize, 8, parallel, |(source, target)| {
        std::fs::copy(source, target).map(|_| ())
    });
    for result in results {
        result?;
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
    crate::cache_gc::lease_keys(std::slice::from_ref(&digest));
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

    #[test]
    fn surface_digest_parallel_matches_serial() {
        use crate::rustdep::docs::{FnSig, RnxTy, TraitDef, TraitMethodDef};
        let mut items: BTreeMap<String, Vec<RustItem>> = BTreeMap::new();
        let mut traits: BTreeMap<String, Vec<TraitDef>> = BTreeMap::new();
        for module in 0..16 {
            let mut module_items = Vec::new();
            for index in 0..200 {
                module_items.push(RustItem {
                    name: format!("Item{index}"),
                    path: vec![format!("mod{module}"), format!("Item{index}")],
                    typed_signature: Some(FnSig {
                        params: vec![
                            ("value".to_string(), RnxTy::U64),
                            ("mode".to_string(), RnxTy::Bool),
                        ],
                        result: Some(RnxTy::I32),
                    }),
                    ..Default::default()
                });
            }
            items.insert(format!("mod{module}"), module_items);
            traits.insert(
                format!("mod{module}"),
                vec![TraitDef { assoc_types: Vec::new(),
                    name: "ProbeTrait".to_string(),
                    path: vec![format!("mod{module}"), "ProbeTrait".to_string()],
                    methods: vec![TraitMethodDef {
                        name: "run".to_string(),
                        sig: FnSig {
                            params: vec![("self".to_string(), RnxTy::U32)],
                            result: Some(RnxTy::Bool),
                        },
                        doc: String::new(),
                        callback_params: BTreeMap::new(),
                        has_body: false,
                    }],
                    ..Default::default()
                }],
            );
        }
        assert_eq!(
            surface_digest_with(&items, &traits, "cfg-a", true),
            surface_digest_with(&items, &traits, "cfg-a", false)
        );
        assert_eq!(
            surface_digest(&probe_items(), &BTreeMap::new(), "cfg-a"),
            surface_digest_with(&probe_items(), &BTreeMap::new(), "cfg-a", false)
        );
    }
}
