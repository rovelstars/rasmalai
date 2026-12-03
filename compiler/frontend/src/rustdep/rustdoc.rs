use crate::checksum::Sha256;
use crate::rustdep::abi;
use crate::rustdep::bridge::{self, BridgeInputs};
use crate::rustdep::build_layout::{publish_dir, staging_path};
use crate::rustdep::docs::{self, RnxTy, RustItem, RustItemKind, TraitDef};
use crate::rustdep::graph::{BRIDGE_ABI_VERSION, RustGraphRequest};
use crate::rustdep::toolchain::ToolchainInfo;
use crate::rustdep::wrapper;
use diagnostics::{Code, Diagnostic};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::SystemTime;

struct PreparedModule {
    lowered: abi::ModuleLowering,
    all_fns: Vec<abi::BridgeFn>,
    all_items: Vec<RustItem>,
    monomorphs: Vec<Vec<String>>,
    unsupported: Vec<abi::UnsupportedItem>,
    legacy_unsupported: Vec<wrapper::UnsupportedItem>,
}

fn import_alias(line: &str) -> Option<String> {
    line.rsplit_once(" as ").map(|(_, alias)| alias.trim().to_string())
}

fn capitalize(word: &str) -> String {
    let mut chars = word.chars();
    match chars.next() {
        None => String::new(),
        Some(first) => first.to_uppercase().collect::<String>() + chars.as_str(),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MediaRustdocTarget {
    pub rnx_name: &'static str,
    pub cargo_name: &'static str,
    pub crate_ident: &'static str,
    pub version: &'static str,
    pub features: &'static [&'static str],
    pub default_features: bool,
}

pub const MEDIA_WRAPPER_CARGO_NAME: &str = "media-rust";

pub const MEDIA_RUSTDOC_TARGETS: &[MediaRustdocTarget] = &[
    MediaRustdocTarget {
        rnx_name: "rfd",
        cargo_name: "rfd",
        crate_ident: "rfd",
        version: "0.18",
        features: &["xdg-portal"],
        default_features: false,
    },
    MediaRustdocTarget {
        rnx_name: "rodio",
        cargo_name: "rodio",
        crate_ident: "rodio",
        version: "0.23",
        features: &[],
        default_features: true,
    },
    MediaRustdocTarget {
        rnx_name: "nokhwa",
        cargo_name: "nokhwa",
        crate_ident: "nokhwa",
        version: "0.10",
        features: &["decoding", "input-v4l", "output-threaded"],
        default_features: false,
    },
    MediaRustdocTarget {
        rnx_name: "ffmpeg",
        cargo_name: "ffmpeg-next",
        crate_ident: "ffmpeg_next",
        version: "9",
        features: &["codec", "format", "software-resampling", "software-scaling"],
        default_features: false,
    },
];

fn normalized_crate_name(name: &str) -> String {
    name.replace('-', "_")
}

impl MediaRustdocTarget {
    pub fn json_names(&self) -> [String; 2] {
        [
            format!("{}.json", self.cargo_name),
            format!("{}.json", normalized_crate_name(self.cargo_name)),
        ]
    }

    fn matches(&self, name: &str) -> bool {
        let wanted = normalized_crate_name(name);
        [self.rnx_name, self.cargo_name, self.crate_ident]
            .iter()
            .any(|candidate| normalized_crate_name(candidate) == wanted)
    }

    fn matches_any(&self, names: &BTreeSet<String>) -> bool {
        [self.rnx_name, self.cargo_name, self.crate_ident]
            .iter()
            .any(|candidate| names.contains(&normalized_crate_name(candidate)))
    }

    pub fn rustdoc_command(&self, manifest: &Path, host: &str) -> String {
        format!(
            "RUSTC_BOOTSTRAP=1 cargo rustdoc -p {} --manifest-path {} --target {} -- -Z unstable-options --output-format json",
            self.cargo_name,
            manifest.display(),
            host
        )
    }
}

pub fn declared_media_rustdoc_targets(requests: &[RustGraphRequest]) -> Vec<MediaRustdocTarget> {
    let declared: BTreeSet<String> = requests
        .iter()
        .flat_map(|request| [request.name.as_str(), request.cargo_name.as_str()])
        .map(normalized_crate_name)
        .collect();
    MEDIA_RUSTDOC_TARGETS
        .iter()
        .copied()
        .filter(|target| target.matches_any(&declared))
        .collect()
}

pub fn media_wrapper_rustdoc_targets(requests: &[RustGraphRequest]) -> Vec<MediaRustdocTarget> {
    let wrapper_declared = requests
        .iter()
        .any(|request| normalized_crate_name(&request.cargo_name) == normalized_crate_name(MEDIA_WRAPPER_CARGO_NAME));
    if wrapper_declared {
        MEDIA_RUSTDOC_TARGETS.to_vec()
    } else {
        Vec::new()
    }
}

pub fn declared_media_modules(requests: &[RustGraphRequest]) -> BTreeSet<String> {
    requests
        .iter()
        .filter(|request| {
            MEDIA_RUSTDOC_TARGETS.iter().any(|target| {
                request.cargo_name == target.cargo_name || request.name == target.rnx_name
            })
        })
        .map(|request| request.name.clone())
        .collect()
}

pub fn missing_media_rustdoc_json(doc_dir: &Path, targets: &[MediaRustdocTarget]) -> Vec<MediaRustdocTarget> {
    targets
        .iter()
        .copied()
        .filter(|target| target.json_names().iter().all(|name| !doc_dir.join(name).is_file()))
        .collect()
}

pub fn media_rustdoc_missing_diagnostic(
    missing: &[MediaRustdocTarget],
    doc_dir: &Path,
    manifest: &Path,
    host: &str,
) -> Diagnostic {
    let names: Vec<&str> = missing.iter().map(|target| target.cargo_name).collect();
    let commands: Vec<String> = missing
        .iter()
        .map(|target| target.rustdoc_command(manifest, host))
        .collect();
    Diagnostic::new(
        Code::E108,
        format!("rustdoc JSON for {} is missing from {}", names.join(", "), doc_dir.display()),
    )
    .with_hint(format!(
        "generate it with the bridge target directory set: {}",
        commands.join("; ")
    ))
}

fn exported_fn_names(body: &str) -> Vec<String> {
    body.lines()
        .filter_map(|line| line.trim_start().strip_prefix("export fn "))
        .filter_map(|rest| rest.split('(').next())
        .map(str::trim)
        .filter(|name| !name.is_empty())
        .map(str::to_string)
        .collect()
}

pub fn wrappers_root() -> PathBuf {
    crate::cache::global_cache_dir().join("bridge-wrappers")
}

/// Removes the oldest content-addressed wrapper directories until the store
/// fits `keep_bytes`. A recent directory is kept even when over the cap so a
/// build that staged its symlinks moments ago cannot lose its target.
pub fn prune_wrappers_cache(keep_bytes: u64) -> u64 {
    prune_wrappers_at(&wrappers_root(), keep_bytes)
        + prune_wrappers_at(&crate::rustdep::surface::surfaces_root(), keep_bytes)
        + prune_wrappers_at(&crate::rustdep::build_layout::builds_root(), keep_bytes)
}

fn prune_wrappers_at(root: &Path, keep_bytes: u64) -> u64 {
    let Ok(entries) = std::fs::read_dir(&root) else {
        return 0;
    };
    let now = SystemTime::now();
    let mut groups: Vec<(PathBuf, u64, SystemTime)> = Vec::new();
    let mut total = 0u64;
    for entry in entries.flatten() {
        let path = entry.path();
        if !path.is_dir() {
            continue;
        }
        let bytes = crate::cache::dir_usage_bytes(&path);
        let used = crate::cache::tree_timestamp(&path);
        let age = now.duration_since(used).unwrap_or_default();
        if age < std::time::Duration::from_secs(24 * 60 * 60) {
            continue;
        }
        total = total.saturating_add(bytes);
        groups.push((path, bytes, used));
    }
    if total <= keep_bytes {
        return 0;
    }
    groups.sort_by(|a, b| a.2.cmp(&b.2).then(a.0.cmp(&b.0)));
    let mut freed = 0u64;
    for (path, bytes, _) in groups {
        if total.saturating_sub(freed) <= keep_bytes {
            break;
        }
        if std::fs::remove_dir_all(&path).is_ok() {
            freed = freed.saturating_add(bytes);
        }
    }
    freed
}

fn wrappers_digest(generated: &[(PathBuf, String)]) -> String {
    let mut material = format!("abi:{BRIDGE_ABI_VERSION}\n");
    for (path, source) in generated {
        material.push_str(&format!("path:{}\nbytes:{}\n{source}\n", path.display(), source.len()));
    }
    Sha256::hexdigest(material.as_bytes())
}

fn stage_generated(generated: &[(PathBuf, String)], digest: &str, roots: &[&Path]) -> Result<(), Diagnostic> {
    let store = wrappers_root();
    let global = store.join(digest);
    if !global.is_dir() {
        let staged = staging_path(&store, &format!(".{digest}"));
        std::fs::create_dir_all(&staged)
            .map_err(|e| Diagnostic::new(Code::E108, format!("cannot create global wrapper staging directory: {e}")))?;
        for (relative, source) in generated {
            let target = staged.join(relative);
            if let Some(parent) = target.parent() {
                std::fs::create_dir_all(parent)
                    .map_err(|e| Diagnostic::new(Code::E108, format!("cannot create {}: {e}", parent.display())))?;
            }
            std::fs::write(&target, source)
                .map_err(|e| Diagnostic::new(Code::E108, format!("cannot write {}: {e}", target.display())))?;
        }
        publish_dir(&staged, &global)?;
    }
    for root in roots {
        for (relative, source) in generated {
            let target = root.join(relative);
            std::fs::remove_file(&target).ok();
            if let Some(parent) = target.parent() {
                std::fs::create_dir_all(parent)
                    .map_err(|e| Diagnostic::new(Code::E108, format!("cannot create {}: {e}", parent.display())))?;
            }
            let linked = {
                #[cfg(unix)]
                {
                    std::os::unix::fs::symlink(global.join(relative), &target).is_ok()
                }
                #[cfg(windows)]
                {
                    std::os::windows::fs::symlink_file(global.join(relative), &target).is_ok()
                }
                #[cfg(not(any(unix, windows)))]
                {
                    false
                }
            };
            if !linked {
                std::fs::write(&target, source)
                    .map_err(|e| Diagnostic::new(Code::E108, format!("cannot write {}: {e}", target.display())))?;
            }
        }
    }
    Ok(())
}

pub fn generate_rustdoc_json(
    root: &Path,
    key: &str,
    inputs: &BridgeInputs,
    toolchain: &ToolchainInfo,
) -> Result<(
    BTreeMap<String, Vec<RustItem>>,
    BTreeMap<String, Vec<TraitDef>>,
    BTreeMap<String, BTreeMap<String, Vec<String>>>,
), Diagnostic> {
    let files = bridge::generate_bridge(root, key, inputs)
        .map_err(|e| Diagnostic::new(Code::E108, format!("cannot generate Rust bridge: {e}")))?;
    let mut all = BTreeMap::new();
    let mut all_traits = BTreeMap::new();
    let mut all_defaults = BTreeMap::new();
    let target_dir = bridge::bridge_target_dir(root, key);
    std::fs::create_dir_all(&target_dir).map_err(|e| {
        Diagnostic::new(Code::E108, format!("cannot create Rust bridge target directory: {e}"))
    })?;
    let doc_dir = target_dir.join(&toolchain.host).join("doc");
    let declared_media = declared_media_rustdoc_targets(&inputs.requests);
    for request in &inputs.requests {
        let output = Command::new(&toolchain.cargo_path)
            .arg("rustdoc")
            .arg("-p")
            .arg(&request.cargo_name)
            .arg("--manifest-path")
            .arg(&files.manifest_path)
            .arg("--target")
            .arg(&toolchain.host)
            .arg("--")
            .arg("-Z")
            .arg("unstable-options")
            .arg("--output-format")
            .arg("json")
            .env("RUSTC_BOOTSTRAP", "1")
            .env("CARGO_TARGET_DIR", &target_dir)
            .output()
            .map_err(|e| Diagnostic::new(Code::E108, format!("cannot run cargo rustdoc: {e}")))?;
        if !output.status.success() {
            return Err(Diagnostic::new(
                Code::E108,
                format!(
                    "cargo rustdoc failed for `{}`: {}",
                    request.cargo_name,
                    String::from_utf8_lossy(&output.stderr).trim()
                ),
            ));
        }
        let missing_media = missing_media_rustdoc_json(&doc_dir, &declared_media);
        if let Some(target) = missing_media
            .iter()
            .find(|target| target.matches(&request.cargo_name) || target.matches(&request.name))
        {
            return Err(media_rustdoc_missing_diagnostic(
                std::slice::from_ref(target),
                &doc_dir,
                &files.manifest_path,
                &toolchain.host,
            ));
        }
        let candidates = [
            format!("{}.json", request.cargo_name),
            format!("{}.json", request.cargo_name.replace('-', "_")),
        ];
        let (_, text) = candidates
            .iter()
            .find_map(|name| {
                let path = doc_dir.join(name);
                std::fs::read_to_string(&path).ok().map(|text| (path, text))
            })
            .ok_or_else(|| {
                Diagnostic::new(
                    Code::E108,
                    format!("cannot read rustdoc JSON for `{}` in {}", request.cargo_name, doc_dir.display()),
                )
            })?;
        let parse_error = |e: String| Diagnostic::new(
            Code::E108,
            format!("cannot parse rustdoc JSON for `{}`: {e}", request.name),
        );
        let mut items = docs::parse_rustdoc_json(&text).map_err(parse_error)?;
        if let Some(names) = inputs.bitflags_by_module().get(&request.name) {
            docs::promote_declared_bitflags(&text, names, &mut items);
        }
        let declared_crate = request.cargo_name.replace('-', "_");
        let mut merged: BTreeSet<String> = items.iter().map(|item| item.name.clone()).collect();
        let local_aliases: BTreeSet<String> = items.iter()
            .filter(|item| item.kind == RustItemKind::TypeAlias)
            .map(|item| item.name.clone())
            .collect();
        let referenced = docs::referenced_external_values(&text);
        for (crate_name, wanted) in &referenced {
            if wanted.is_empty() {
                continue;
            }
            if matches!(crate_name.as_str(), "std" | "core" | "alloc") || crate_name == &declared_crate {
                continue;
            }
            let Some(ext_text) = generate_external_rustdoc(&toolchain.cargo_path, &files.manifest_path, &target_dir, &toolchain.host, crate_name) else {
                continue;
            };
            let Ok(mut ext_items) = docs::parse_rustdoc_json(&ext_text) else { continue; };
            if let Some(names) = inputs.bitflags_by_module().get(&request.name) {
                docs::promote_declared_bitflags(&ext_text, names, &mut ext_items);
            }
            docs::resolve_aliases_from_json(&mut ext_items, &text);
            docs::mark_external_items(&mut ext_items, crate_name);
            let value_items: BTreeMap<String, RustItem> = ext_items
                .into_iter()
                .filter(|item| item.owner.is_none())
                .filter(|item| matches!(
                    &item.shape,
                    Some(docs::TypeShape::Struct { all_public: true, .. })
                        | Some(docs::TypeShape::BitFlags { .. })
                        | Some(docs::TypeShape::Enum { .. })
                ))
                .map(|item| (item.name.clone(), item))
                .collect();
            let mut ext_wanted: BTreeMap<String, String> = wanted.clone();
            if let Some(names) = inputs.external_values_by_module().get(&request.name) {
                for name in names {
                    if ext_wanted.contains_key(name) {
                        continue;
                    }
                    if let Some(item) = value_items.get(name) {
                        let kind = if matches!(item.shape, Some(docs::TypeShape::Enum { .. })) {
                            "enum"
                        } else {
                            "struct"
                        };
                        ext_wanted.insert(name.clone(), kind.to_string());
                    }
                }
            }
            for (name, kind) in &ext_wanted {
                if kind != "enum" {
                    continue;
                }
                let Some(item) = value_items.get(name) else { continue; };
                if let Some(docs::TypeShape::Enum { type_params, .. }) = &item.shape {
                    if !type_params.is_empty() {
                        continue;
                    }
                }
                if merged.insert(item.name.clone()) {
                    items.push(item.clone());
                }
            }
            let mut known: BTreeSet<String> = merged.clone();
            for name in ["String", "Vec", "Option", "Result", "Box", "Cow", "Arc", "Rc", "PathBuf", "OsString"] {
                known.insert(name.to_string());
            }
            let mut alias_merges: BTreeSet<String> = BTreeSet::new();
            loop {
                let mut progress = false;
                for (name, kind) in &ext_wanted {
                    if kind != "struct" || merged.contains(name) && !local_aliases.contains(name) {
                        continue;
                    }
                    let Some(item) = value_items.get(name) else { continue; };
                    let (type_params, deps, supported) = match &item.shape {
                        Some(docs::TypeShape::Struct { type_params, fields, .. }) => {
                            let mut deps = Vec::new();
                            for (_, ty) in fields {
                                collect_named_type_names(ty, &mut deps);
                            }
                            (type_params, deps, fields.iter().all(|(_, ty)| external_field_supported(ty)))
                        }
                        Some(docs::TypeShape::BitFlags { type_params, bits, .. }) => {
                            let mut deps = Vec::new();
                            collect_named_type_names(bits, &mut deps);
                            (type_params, deps, external_field_supported(bits))
                        }
                        _ => continue,
                    };
                    if supported && deps.iter().all(|dep| known.contains(dep) || type_params.contains(dep)) {
                        let inserted = merged.insert(name.clone());
                        if inserted || local_aliases.contains(name) && alias_merges.insert(name.clone()) {
                            items.push(item.clone());
                            known.insert(name.clone());
                            progress |= inserted;
                        }
                    }
                }
                if !progress {
                    break;
                }
            }
        }
        all.insert(request.name.clone(), items);
        all_traits.insert(request.name.clone(), docs::parse_trait_defs(&text).map_err(parse_error)?);
        let mut defaults = docs::parse_type_param_defaults(&text);
        for (name, types) in inputs.monomorphs_by_module().get(&request.name).into_iter().flatten() {
            defaults.entry(name.clone()).or_insert_with(|| types.clone());
        }
        all_defaults.insert(request.name.clone(), defaults);
    }
    Ok((all, all_traits, all_defaults))
}

fn generate_external_rustdoc(
    cargo: &Path,
    manifest: &Path,
    target_dir: &Path,
    host: &str,
    crate_name: &str,
) -> Option<String> {
    let doc_dir = target_dir.join(host).join("doc");
    let mut packages = vec![crate_name.to_string()];
    let hyphenated = crate_name.replace('_', "-");
    if hyphenated != crate_name {
        packages.push(hyphenated);
    }
    for package in &packages {
        let Ok(output) = Command::new(cargo)
            .arg("rustdoc")
            .arg("-p")
            .arg(package)
            .arg("--manifest-path")
            .arg(manifest)
            .arg("--target")
            .arg(host)
            .arg("--")
            .arg("-Z")
            .arg("unstable-options")
            .arg("--output-format")
            .arg("json")
            .env("RUSTC_BOOTSTRAP", "1")
            .env("CARGO_TARGET_DIR", target_dir)
            .output()
        else {
            continue;
        };
        if !output.status.success() {
            continue;
        }
        if let Ok(text) = std::fs::read_to_string(doc_dir.join(format!("{crate_name}.json"))) {
            return Some(text);
        }
    }
    None
}

fn collect_named_type_names(ty: &docs::RnxTy, out: &mut Vec<String>) {
    match ty {
        docs::RnxTy::Named { path, args } => {
            if let Some(name) = path.last() {
                out.push(name.clone());
            }
            for arg in args {
                collect_named_type_names(arg, out);
            }
        }
        docs::RnxTy::Ref { inner, .. } | docs::RnxTy::Ptr { inner, .. }
        | docs::RnxTy::Option(inner) | docs::RnxTy::Vec(inner) | docs::RnxTy::Slice(inner)
        | docs::RnxTy::Future(inner) | docs::RnxTy::Iterator(inner) | docs::RnxTy::Array(inner, _) => {
            collect_named_type_names(inner, out)
        }
        docs::RnxTy::Result(ok, err) => {
            collect_named_type_names(ok, out);
            collect_named_type_names(err, out);
        }
        docs::RnxTy::Tuple(items) => {
            for item in items {
                collect_named_type_names(item, out);
            }
        }
        _ => {}
    }
}

fn external_field_supported(ty: &RnxTy) -> bool {
    match ty {
        RnxTy::Named { path, args } => {
            if path.last().map(String::as_str) == Some("Cow") {
                return false;
            }
            args.iter().all(external_field_supported)
        }
        RnxTy::Array(_, _) => false,
        RnxTy::Option(inner) | RnxTy::Vec(inner) | RnxTy::Slice(inner)
        | RnxTy::Ref { inner, .. } | RnxTy::Ptr { inner, .. }
        | RnxTy::Iterator(inner) | RnxTy::Future(inner) => external_field_supported(inner),
        RnxTy::Result(ok, err) => external_field_supported(ok) && external_field_supported(err),
        RnxTy::Tuple(items) => items.iter().all(external_field_supported),
        RnxTy::Callback { inputs, output, .. } => {
            inputs.iter().all(external_field_supported)
                && output.as_ref().is_none_or(|ty| external_field_supported(ty))
        }
        RnxTy::ImplTrait { target, .. } => external_field_supported(target),
        _ => true,
    }
}

fn abi_items_for_module(module: &str, items: &[RustItem]) -> Vec<RustItem> {
    let mut out: Vec<RustItem> = items.to_vec();
    if module == "parley" {
        out.retain(|item| item.name != "StyleProperty" || item.shape.is_none());
        out.extend(docs::style_value_items());
        out.extend(docs::grapheme_value_items());
    }
    out.push(docs::range_value_item());
    out
}

fn style_exclusions_for_module(module: &str) -> Vec<abi::UnsupportedItem> {
    if module != "parley" {
        return Vec::new();
    }
    docs::style_value_exclusions().into_iter().map(|(name, reason)| abi::UnsupportedItem {
        module_path: Vec::new(),
        name,
        reason: format!("enum variant does not lower: {reason}"),
    }).collect()
}

pub fn stable_wrappers_dir(root: &Path) -> PathBuf {
    bridge::bridge_dir(root, "wrappers")
}

fn valid_build_digest(digest: &str) -> bool {
    // A marker is cache data another process can rewrite. Without this check an
    // absolute path or a parent component escapes the global build store.
    !digest.is_empty()
        && digest != "."
        && digest != ".."
        && !digest.contains('/')
        && !digest.contains('\\')
        && !Path::new(digest).is_absolute()
}

pub fn wrapper_path(root: &Path, module: &str) -> Option<PathBuf> {
    let base = root.join(bridge::CACHE_ROOT);
    let mut layouts: Vec<(SystemTime, PathBuf)> = std::fs::read_dir(&base)
        .ok()
        .into_iter()
        .flatten()
        .filter_map(|entry| entry.ok())
        .map(|entry| entry.path().join("wrapper-layout"))
        .filter(|path| path.is_file())
        .map(|path| {
            let modified = std::fs::metadata(&path)
                .and_then(|meta| meta.modified())
                .unwrap_or(SystemTime::UNIX_EPOCH);
            (modified, path)
        })
        .collect();
    layouts.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| b.1.cmp(&a.1)));
    for (_, layout) in layouts {
        let Ok(digest) = std::fs::read_to_string(layout) else { continue };
        let digest = digest.trim();
        if !valid_build_digest(digest) {
            continue;
        }
        let shim = crate::rustdep::build_layout::builds_root().join(digest).join(format!("{module}.rnx"));
        if shim.is_file() {
            return Some(shim);
        }
    }
    let stable = stable_wrappers_dir(root).join(format!("{module}.rnx"));
    if stable.is_file() {
        return Some(shared_target(stable));
    }
    let mut candidates: Vec<PathBuf> = std::fs::read_dir(&base)
        .ok()?
        .filter_map(|entry| entry.ok())
        .map(|entry| entry.path().join("wrappers").join(format!("{module}.rnx")))
        .filter(|path| path.is_file())
        .collect();
    candidates.sort();
    candidates.pop().map(shared_target)
}

fn shared_target(path: PathBuf) -> PathBuf {
    std::fs::read_link(&path).unwrap_or(path)
}

pub fn generate_wrappers(
    root: &Path,
    key: &str,
    items: &BTreeMap<String, Vec<RustItem>>,
    traits: &BTreeMap<String, Vec<TraitDef>>,
    monomorphs: &BTreeMap<String, Vec<Vec<String>>>,
) -> Result<BTreeMap<String, PathBuf>, Diagnostic> {
    Ok(generate_wrappers_with_digest(root, key, items, traits, monomorphs)?.0)
}

pub fn generate_wrappers_with_digest(
    root: &Path,
    key: &str,
    items: &BTreeMap<String, Vec<RustItem>>,
    traits: &BTreeMap<String, Vec<TraitDef>>,
    monomorphs: &BTreeMap<String, Vec<Vec<String>>>,
) -> Result<(BTreeMap<String, PathBuf>, String), Diagnostic> {
    generate_wrappers_with_digest_promise(root, key, items, traits, monomorphs, false, false, None, &BTreeMap::new(), &BTreeMap::new())
}

pub fn generate_wrappers_with_digest_promise(
    root: &Path,
    key: &str,
    items: &BTreeMap<String, Vec<RustItem>>,
    traits: &BTreeMap<String, Vec<TraitDef>>,
    monomorphs: &BTreeMap<String, Vec<Vec<String>>>,
    async_promise: bool,
    native_trace: bool,
    main_class: Option<&str>,
    externals: &BTreeMap<String, BTreeMap<String, String>>,
    constructors: &BTreeMap<String, crate::project::OpaqueConstructors>,
) -> Result<(BTreeMap<String, PathBuf>, String), Diagnostic> {
    generate_wrappers_with_digest_promise_methods(
        root,
        key,
        items,
        traits,
        monomorphs,
        async_promise,
        native_trace,
        main_class,
        externals,
        constructors,
        &BTreeMap::new(),
        &BTreeSet::new(),
    )
}

pub fn generate_wrappers_with_digest_promise_methods(
    root: &Path,
    key: &str,
    items: &BTreeMap<String, Vec<RustItem>>,
    traits: &BTreeMap<String, Vec<TraitDef>>,
    monomorphs: &BTreeMap<String, Vec<Vec<String>>>,
    async_promise: bool,
    native_trace: bool,
    main_class: Option<&str>,
    externals: &BTreeMap<String, BTreeMap<String, String>>,
    constructors: &BTreeMap<String, crate::project::OpaqueConstructors>,
    methods: &BTreeMap<String, crate::project::OpaqueMethods>,
    media_modules: &BTreeSet<String>,
) -> Result<(BTreeMap<String, PathBuf>, String), Diagnostic> {
    let dir = bridge::bridge_dir(root, key).join("wrappers");
    let stable_dir = stable_wrappers_dir(root);
    for target in [&dir, &stable_dir] {
        std::fs::create_dir_all(target)
            .map_err(|e| Diagnostic::new(Code::E108, format!("cannot create {}: {e}", target.display())))?;
    }
    let mut prepared: BTreeMap<String, PreparedModule> = BTreeMap::new();
    let no_externals: BTreeMap<String, String> = BTreeMap::new();
    for (module, items) in items {
        let untyped: Vec<&RustItem> = items.iter().filter(|item| item.typed_signature.is_none()).collect();
        let monomorphs = monomorphs.get(module).map(Vec::as_slice).unwrap_or(&[]);
        let module_externals = externals.get(module).unwrap_or(&no_externals);
        let no_constructors: crate::project::OpaqueConstructors = BTreeMap::new();
        let module_constructors = constructors.get(module).unwrap_or(&no_constructors);
        let no_methods: crate::project::OpaqueMethods = BTreeMap::new();
        let module_methods = methods.get(module).unwrap_or(&no_methods);
        let all_items: Vec<RustItem> = items.iter().cloned().collect();
        let abi_items = abi_items_for_module(module, &all_items);
        let module_traits = traits.get(module).map(Vec::as_slice).unwrap_or(&[]);
        let mut lowered = abi::lower_module_with_externals_and_methods(module, &abi_items, module_traits, monomorphs, async_promise, native_trace, main_class, module_externals, module_constructors, module_methods, media_modules);
        let bridge_fns = std::mem::take(&mut lowered.fns);
        let mut unsupported = std::mem::take(&mut lowered.unsupported);
        unsupported.extend(style_exclusions_for_module(module));
        let (legacy, legacy_unsupported) = wrapper::exports_from_items_with_promise(
            module,
            &untyped.into_iter().cloned().collect::<Vec<_>>(),
            monomorphs,
            async_promise,
        );
        let mut all_fns: Vec<abi::BridgeFn> = bridge_fns;
        for export in &legacy {
            all_fns.push(abi::BridgeFn {
                symbol: export.symbol.clone(),
                rnx_name: export.rnx_name.clone(),
                module_path: export.module_path.clone(),
                owner: None,
                doc: export.doc.clone(),
                bridge_code: wrapper::bridge_c_exports(&[export.clone()]),
                import_line: wrapper::native_import_line(&export),
                wrapper_body: wrapper::wrapper_fn_source(&export),
                keep_symbols: vec![export.rust_call.rsplit("::").next().unwrap_or("").to_string()],
                buffer_types: wrapper::buffer_types(export).into_iter().collect(),
                needs_plain_fn: false,
                needs_async_shim: false,
                is_static: false,
                facade_params: Vec::new(),
                facade_type_params: BTreeMap::new(),
                facade_result_type_param: None,
                facade_result_type: "Void".to_string(),
                native_alias: export.alias.clone(),
                native_args: Vec::new(),
                prelude_lines: Vec::new(),
                tuple_result: None,
                is_async_promise: false,
            });
        }
        prepared.insert(module.clone(), PreparedModule {
            lowered,
            all_fns,
            all_items: abi_items,
            monomorphs: monomorphs.to_vec(),
            unsupported,
            legacy_unsupported,
        });
    }
    let mut alias_modules: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    for (module, entry) in &prepared {
        for function in &entry.all_fns {
            if let Some(alias) = import_alias(&function.import_line) {
                alias_modules.entry(alias).or_default().insert(module.clone());
            }
        }
    }
    let mut export_owners: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    for (module, entry) in &prepared {
        for function in &entry.all_fns {
            for name in exported_fn_names(&function.wrapper_body) {
                export_owners.entry(name).or_default().insert(module.clone());
            }
        }
    }
    let mut reexports: BTreeMap<String, BTreeMap<Vec<String>, Vec<String>>> = BTreeMap::new();
    for (module, entry) in prepared.iter_mut() {
        let tag: String = module.split('_').map(capitalize).collect();
        for function in &mut entry.all_fns {
            for name in exported_fn_names(&function.wrapper_body) {
                if !export_owners.get(&name).is_some_and(|owners| owners.len() > 1) {
                    continue;
                }
                let renamed = format!("{name}{tag}");
                function.wrapper_body = function
                    .wrapper_body
                    .replace(&format!("export fn {name}("), &format!("export fn {renamed}("));
                reexports
                    .entry(module.clone())
                    .or_default()
                    .entry(function.module_path.clone())
                    .or_default()
                    .push(format!("{renamed} as {name}"));
            }
        }
    }
    let mut paths = BTreeMap::new();
    let mut generated: Vec<(PathBuf, String)> = Vec::new();
    for (module, mut entry) in prepared {
        let tag: String = module.split('_').map(capitalize).collect();
        for function in &mut entry.all_fns {
            let Some(alias) = import_alias(&function.import_line) else { continue };
            if alias_modules.get(&alias).is_some_and(|owners| owners.len() > 1) {
                let renamed = format!("{alias}{tag}");
                function.import_line = function.import_line.replace(&format!("as {alias}"), &format!("as {renamed}"));
                function.wrapper_body = function.wrapper_body.replace(&format!("{alias}("), &format!("{renamed}("));
            }
        }
        for info in entry.lowered.opaques.values_mut() {
            if alias_modules.get(&info.destroy_alias).is_some_and(|owners| owners.len() > 1) {
                info.destroy_alias = format!("{}{}", info.destroy_alias, tag);
            }
        }
        let PreparedModule { lowered, all_fns, all_items, monomorphs, mut unsupported, legacy_unsupported } = entry;
        unsupported.extend(abi::facade_specialization_unsupported(&lowered.opaques));
        let mut groups: BTreeMap<Vec<String>, Vec<abi::BridgeFn>> = BTreeMap::new();
        for item in &all_fns {
            groups.entry(item.module_path.clone()).or_default().push(item.clone());
        }
        let enums = lowered.enums.clone();
        let structs = lowered.structs.clone();
        groups.entry(vec![module.clone()]).or_default();
        for (group, fns) in groups {
            let group_structs: BTreeMap<String, abi::StructInfo> = structs.clone();
            let group_enums: BTreeMap<String, abi::EnumInfo> = enums.clone();
            let group_opaques: BTreeMap<String, abi::OpaqueInfo> = lowered.opaques.clone();
            let declarations = abi::type_declarations(&group_structs, &group_enums, &group_opaques);
            let declared_fns: &[abi::BridgeFn] = &all_fns;
            let classes = abi::class_declarations(&group_opaques, declared_fns);
            let mut imports: BTreeMap<String, String> = BTreeMap::new();
            for item in declared_fns {
                imports.insert(item.symbol.clone(), item.import_line.clone());
            }
            let relative: Vec<&String> = group.iter().skip(1).collect();
            let file_name = match relative.last() {
                Some(last) => format!("{last}.rnx"),
                None => format!("{module}.rnx"),
            };
            let mut source = String::from("// Generated by rnx from rustdoc JSON. Do not edit.\n");
            let mut buffer_types: BTreeSet<String> = BTreeSet::new();
            for item in declared_fns {
                for ty in &item.buffer_types {
                    buffer_types.insert(ty.clone());
                }
            }
            if !buffer_types.is_empty() {
                let names: Vec<&String> = buffer_types.iter().collect();
                let joined: Vec<&str> = names.iter().map(|s| s.as_str()).collect();
                source.push_str(&format!("import {{ {} }} from \"@std/bytes\";\n\n", joined.join(", ")));
            }
            if declared_fns.iter().any(|item| item.is_async_promise) {
                source.push_str(
                    "import { Promise } from \"@std/async\";\n\n",
                );
            }
            if native_trace {
                source.push_str("import { fn __rnx_async_reject(reason: String, error: Int): Int } from runtime \"core\";\n");
                source.push_str("import {\n    fn __rnx_error_record_message(handle: Int): String,\n    fn __rnx_error_take_last(): Int,\n} from runtime \"sync\";\n\n");
            }

            if !imports.is_empty() {
                let items: Vec<&String> = imports.values().collect();
                source.push_str("import {\n");
                for (index, line) in items.iter().enumerate() {
                    source.push_str(line);
                    if index + 1 < items.len() {
                        source.push(',');
                    }
                    source.push('\n');
                }
                source.push_str("} from native \"rnx_rust_bridge\"\n\n");
            }
            source.push_str(declarations.strip_prefix("// Generated by rnx from rustdoc JSON. Do not edit.\n").unwrap_or(&declarations));
            source.push_str(&abi::tuple_result_declarations(declared_fns));
            source.push_str(&classes);
            for item in &fns {
                if item.owner.is_none() && !item.wrapper_body.is_empty() {
                    source.push_str(&item.wrapper_body);
                    source.push('\n');
                }
            }
            let plain: Vec<&str> = fns.iter().filter(|f| f.owner.is_none() && f.needs_plain_fn).map(|f| f.rnx_name.as_str()).collect();
            if !plain.is_empty() {
                source.push_str(&format!("export {{ {} }}\n\n", plain.join(", ")));
            }
            if let Some(names) = reexports.get(&module).and_then(|groups| groups.get(&group)) {
                source.push_str(&format!("export {{ {} }}\n\n", names.join(", ")));
            }
            let parent = relative.iter().take(relative.len().saturating_sub(1)).fold(dir.clone(), |p, s| p.join(s));
            let path = parent.join(&file_name);
            let relative = path.strip_prefix(&dir).unwrap_or(&path).to_path_buf();
            generated.push((relative, source));
            if group.len() == 1 {
                paths.insert(module.clone(), path);
            }
        }
        if !unsupported.is_empty() || !legacy_unsupported.is_empty() {
            let mut text = String::from("Exported Rust items that rnx cannot wrap yet:\n\n");
            for item in unsupported {
                text.push_str(&format!("- {}::{}: {}\n", item.module_path.join("::"), item.name, item.reason));
            }
            for item in legacy_unsupported {
                text.push_str(&format!("- {}::{}: {}\n", item.module_path.join("::"), item.name, item.reason));
            }
            generated.push((PathBuf::from(format!("{module}.unsupported.md")), text));
        }
    }
    let digest = wrappers_digest(&generated);
    stage_generated(&generated, &digest, &[&dir, &stable_dir])?;
    Ok((paths, digest))
}

pub fn c_exports(
    items: &BTreeMap<String, Vec<RustItem>>,
    traits: &BTreeMap<String, Vec<TraitDef>>,
    monomorphs: &BTreeMap<String, Vec<Vec<String>>>,
    used_symbols: Option<&BTreeSet<String>>,
) -> (String, Vec<String>, Vec<abi::UnsupportedItem>) {
    c_exports_with_promise(
        items,
        traits,
        monomorphs,
        used_symbols,
        false,
        false,
        None,
        &BTreeMap::new(),
        &BTreeMap::new(),
        &BTreeSet::new(),
    )
}

pub fn c_exports_with_promise(
    items: &BTreeMap<String, Vec<RustItem>>,
    traits: &BTreeMap<String, Vec<TraitDef>>,
    monomorphs: &BTreeMap<String, Vec<Vec<String>>>,
    used_symbols: Option<&BTreeSet<String>>,
    async_promise: bool,
    native_trace: bool,
    main_class: Option<&str>,
    externals: &BTreeMap<String, BTreeMap<String, String>>,
    constructors: &BTreeMap<String, crate::project::OpaqueConstructors>,
    media_modules: &BTreeSet<String>,
) -> (String, Vec<String>, Vec<abi::UnsupportedItem>) {
    c_exports_with_promise_methods(
        items,
        traits,
        monomorphs,
        used_symbols,
        async_promise,
        native_trace,
        main_class,
        externals,
        constructors,
        &BTreeMap::new(),
        media_modules,
    )
}

pub fn c_exports_with_promise_methods(
    items: &BTreeMap<String, Vec<RustItem>>,
    traits: &BTreeMap<String, Vec<TraitDef>>,
    monomorphs: &BTreeMap<String, Vec<Vec<String>>>,
    used_symbols: Option<&BTreeSet<String>>,
    async_promise: bool,
    native_trace: bool,
    main_class: Option<&str>,
    externals: &BTreeMap<String, BTreeMap<String, String>>,
    constructors: &BTreeMap<String, crate::project::OpaqueConstructors>,
    methods: &BTreeMap<String, crate::project::OpaqueMethods>,
    media_modules: &BTreeSet<String>,
) -> (String, Vec<String>, Vec<abi::UnsupportedItem>) {
    let wanted = |symbol: &str| used_symbols.is_none_or(|symbols| symbols.contains(symbol));
    let mut out = String::new();
    let mut symbols = Vec::new();
    let mut unsupported = Vec::new();
    let mut async_shim = false;
    let no_externals: BTreeMap<String, String> = BTreeMap::new();
    for (module, items) in items {
        let untyped: Vec<&RustItem> = items.iter().filter(|item| item.typed_signature.is_none()).collect();
        let monomorphs = monomorphs.get(module).map(Vec::as_slice).unwrap_or(&[]);
        let module_externals = externals.get(module).unwrap_or(&no_externals);
        let no_constructors: crate::project::OpaqueConstructors = BTreeMap::new();
        let module_constructors = constructors.get(module).unwrap_or(&no_constructors);
        let no_methods: crate::project::OpaqueMethods = BTreeMap::new();
        let module_methods = methods.get(module).unwrap_or(&no_methods);
        let abi_items = abi_items_for_module(module, items);
        let module_traits = traits.get(module).map(Vec::as_slice).unwrap_or(&[]);
        let lowered = abi::lower_module_with_externals_and_methods(module, &abi_items, module_traits, monomorphs, async_promise, native_trace, main_class, module_externals, module_constructors, module_methods, media_modules);
        async_shim |= lowered.async_shim;
        for item in lowered.fns {
            if !wanted(&item.symbol) {
                continue;
            }
            out.push_str("// Generated C ABI exports for rnx wrappers.\n");
            out.push_str(&item.bridge_code);
            symbols.push(item.symbol);
            symbols.extend(item.keep_symbols);
        }
        unsupported.extend(lowered.unsupported);
        unsupported.extend(style_exclusions_for_module(module));
        let (mut legacy, legacy_missing) = wrapper::exports_from_items_with_promise(
            module,
            &untyped.into_iter().cloned().collect::<Vec<_>>(),
            monomorphs,
            async_promise,
        );
        if used_symbols.is_some() {
            legacy.retain(|export| wanted(&export.symbol));
        }
        out.push_str(&wrapper::bridge_c_exports(&legacy));
        for export in legacy {
            symbols.push(export.symbol);
            symbols.push(export.rust_call.rsplit("::").next().unwrap_or("").to_string());
        }
        unsupported.extend(legacy_missing.into_iter().map(|item| abi::UnsupportedItem {
            module_path: item.module_path,
            name: item.name,
            reason: item.reason,
        }));
    }
    if async_shim {
        let shim = "\
struct RnxWaker;

impl std::task::Wake for RnxWaker {
    fn wake(self: std::sync::Arc<Self>) {}
}

fn rnx_block_on<F: core::future::Future>(future: F) -> F::Output {
    let waker = core::task::Waker::from(std::sync::Arc::new(RnxWaker));
    let mut context = core::task::Context::from_waker(&waker);
    let mut future = core::pin::pin!(future);
    loop {
        match future.as_mut().poll(&mut context) {
            core::task::Poll::Ready(value) => return value,
            core::task::Poll::Pending => core::hint::spin_loop(),
        }
    }
}

";
        out = format!("{shim}{out}");
    }
    (out, symbols, unsupported)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rustdep::docs::{FnSig, RnxTy, RustItemKind};

    #[test]
    fn async_functions_get_a_block_on_shim() {
        let function = RustItem {
            name: "double".to_string(),
            typed_signature: Some(FnSig {
                params: vec![("value".to_string(), RnxTy::I64)],
                result: Some(RnxTy::I64),
            }),
            shape: None,
            path: Vec::new(),
            owner: None,
            impl_trait: None,
            kind: RustItemKind::Function,
            doc: String::new(),
            signature: None,
            is_generic: false,
            is_async: true,
            type_params: Vec::new(),
            fn_type_params: Vec::new(),
            generic_lifetimes: 0,
            impl_bounds: Vec::new(),
            callback_params: BTreeMap::new(),
            trait_bounds: BTreeMap::new(),
            trait_bound_args: BTreeMap::new(),
            trait_impls: std::sync::Arc::new(std::collections::BTreeSet::new()),
            alias_target: None,
            owner_args: Vec::new(),
            rust_def_path: Vec::new(),
        };
        let mut items = BTreeMap::new();
        items.insert("probe".to_string(), vec![function]);
        let (source, _, _) = c_exports(&items, &BTreeMap::new(), &BTreeMap::new(), None);
        assert!(source.contains("impl std::task::Wake for RnxWaker"), "{source}");
        assert!(source.contains("rnx_block_on(crate::probe::double"), "{source}");
    }

    #[test]
    fn c_exports_emits_only_symbols_the_program_uses() {
        let function = RustItem {
            name: "double".to_string(),
            typed_signature: Some(FnSig {
                params: vec![("value".to_string(), RnxTy::I64)],
                result: Some(RnxTy::I64),
            }),
            shape: None,
            path: Vec::new(),
            owner: None,
            impl_trait: None,
            kind: RustItemKind::Function,
            doc: String::new(),
            signature: None,
            is_generic: false,
            is_async: false,
            type_params: Vec::new(),
            fn_type_params: Vec::new(),
            generic_lifetimes: 0,
            impl_bounds: Vec::new(),
            callback_params: BTreeMap::new(),
            trait_bounds: BTreeMap::new(),
            trait_bound_args: BTreeMap::new(),
            trait_impls: std::sync::Arc::new(std::collections::BTreeSet::new()),
            alias_target: None,
            owner_args: Vec::new(),
            rust_def_path: Vec::new(),
        };
        let mut items = BTreeMap::new();
        items.insert("probe".to_string(), vec![function]);
        let (all, _, _) = c_exports(&items, &BTreeMap::new(), &BTreeMap::new(), None);
        assert!(all.contains("rnx_probe_double"), "{all}");
        let empty: BTreeSet<String> = BTreeSet::new();
        let (none, _, _) = c_exports(&items, &BTreeMap::new(), &BTreeMap::new(), Some(&empty));
        assert!(!none.contains("rnx_probe_double"), "{none}");
    }

    #[test]
    fn exported_fn_names_reads_only_exported_wrappers() {
        let body = "export fn abiVersion(): Int {\n    return 0\n}\n\nfn helper(): Int { return 1 }\n";
        assert_eq!(exported_fn_names(body), vec!["abiVersion"]);
    }

    #[test]
    fn wrapper_cache_prune_keeps_the_newest_directory() {
        use std::time::Duration;
        let dir = crate::scratch::dir("wrapper-prune");
        let old = dir.join("old");
        let new = dir.join("new");
        std::fs::create_dir_all(&old).unwrap();
        std::fs::create_dir_all(&new).unwrap();
        std::fs::write(old.join("probe.rnx"), "old").unwrap();
        std::fs::write(new.join("probe.rnx"), "new").unwrap();
        let time = SystemTime::now() - Duration::from_secs(2 * 24 * 60 * 60);
        std::fs::File::options()
            .write(true)
            .open(old.join("probe.rnx"))
            .unwrap()
            .set_times(std::fs::FileTimes::new().set_accessed(time).set_modified(time))
            .unwrap();
        let freed = prune_wrappers_at(&dir, 1);
        assert!(freed > 0);
        assert!(!old.exists());
        assert!(new.exists());
    }

    #[test]
    fn wrapper_digest_depends_on_content_and_is_stable() {
        let first = vec![(PathBuf::from("probe.rnx"), "export fn f(): Int { return 1 }".to_string())];
        let same = first.clone();
        let changed = vec![(PathBuf::from("probe.rnx"), "export fn f(): Int { return 2 }".to_string())];
        assert_eq!(wrappers_digest(&first), wrappers_digest(&same));
        assert_ne!(wrappers_digest(&first), wrappers_digest(&changed));
    }

    #[test]
    fn build_digest_validation_rejects_paths_outside_the_store() {
        assert!(valid_build_digest("0123456789abcdef"));
        for bad in ["", ".", "..", "../other", "/etc/passwd", "a/b", "a\\b", "C:\\tmp"] {
            assert!(!valid_build_digest(bad), "{bad}");
        }
    }

    fn rust_request(name: &str, cargo_name: &str) -> RustGraphRequest {
        RustGraphRequest {
            name: name.to_string(),
            cargo_name: cargo_name.to_string(),
            root: PathBuf::from("/tmp/project"),
            source: crate::project::RustSource::CratesIo,
            version: None,
            features: Vec::new(),
            default_features: true,
            async_promise: false,
            main_class: None,
            opaque_paths: BTreeMap::new(),
        }
    }

    #[test]
    fn declared_media_targets_match_declaration_cargo_and_crate_names() {
        let requests = vec![
            rust_request("ffmpeg", "ffmpeg-next"),
            rust_request("nokhwa", "nokhwa"),
            rust_request("rfd", "rfd"),
            rust_request("media", MEDIA_WRAPPER_CARGO_NAME),
            rust_request("wgpu", "wgpu"),
        ];
        let targets = declared_media_rustdoc_targets(&requests);
        assert_eq!(
            targets.iter().map(|target| target.cargo_name).collect::<Vec<_>>(),
            vec!["rfd", "nokhwa", "ffmpeg-next"]
        );

        let by_crate_ident = declared_media_rustdoc_targets(&[rust_request("ffmpeg_next", "ffmpeg_next")]);
        assert_eq!(by_crate_ident.len(), 1);
        assert_eq!(by_crate_ident[0].cargo_name, "ffmpeg-next");
        assert!(declared_media_rustdoc_targets(&[rust_request("media", MEDIA_WRAPPER_CARGO_NAME)]).is_empty());
    }

    #[test]
    fn declared_media_modules_are_resolved_from_requests() {
        let modules = declared_media_modules(&[
            rust_request("wgpu", "wgpu"),
            rust_request("rodio", "rodio"),
            rust_request("ffmpeg", "ffmpeg-next"),
        ]);
        assert_eq!(modules, BTreeSet::from(["rodio".to_string(), "ffmpeg".to_string()]));
    }

    #[test]
    fn media_wrapper_registration_lists_all_transitive_targets() {
        assert!(media_wrapper_rustdoc_targets(&[rust_request("wgpu", "wgpu")]).is_empty());
        let targets = media_wrapper_rustdoc_targets(&[rust_request("media", MEDIA_WRAPPER_CARGO_NAME)]);
        assert_eq!(targets.len(), 4);
        assert_eq!(
            targets.iter().map(|target| target.cargo_name).collect::<Vec<_>>(),
            vec!["rfd", "rodio", "nokhwa", "ffmpeg-next"]
        );
    }

    #[test]
    fn missing_media_json_accepts_hyphen_and_underscore_filenames() {
        let dir = crate::scratch::dir("media-rustdoc-json");
        std::fs::write(dir.join("rodio.json"), "{}").unwrap();
        std::fs::write(dir.join("ffmpeg_next.json"), "{}").unwrap();
        let missing = missing_media_rustdoc_json(&dir, MEDIA_RUSTDOC_TARGETS);
        assert_eq!(missing.len(), 2);
        assert_eq!(missing[0].cargo_name, "rfd");
        assert_eq!(missing[1].cargo_name, "nokhwa");
        assert!(missing_media_rustdoc_json(&dir, &declared_media_rustdoc_targets(&[rust_request("ffmpeg", "ffmpeg-next")])).is_empty());
    }

    #[test]
    fn media_missing_diagnostic_points_at_the_rustdoc_command() {
        let dir = crate::scratch::dir("media-rustdoc-diagnostic");
        let manifest = dir.join("Cargo.toml");
        let diagnostic = media_rustdoc_missing_diagnostic(
            &[MediaRustdocTarget {
                rnx_name: "ffmpeg",
                cargo_name: "ffmpeg-next",
                crate_ident: "ffmpeg_next",
                version: "9",
                features: &[],
                default_features: false,
            }],
            &dir.join("doc"),
            &manifest,
            "x86_64-unknown-linux-gnu",
        );
        assert_eq!(diagnostic.code, Code::E108);
        assert!(diagnostic.message.contains("ffmpeg-next"), "{}", diagnostic.message);
        let hint = diagnostic.hint.unwrap_or_default();
        assert!(hint.contains("RUSTC_BOOTSTRAP=1"), "{hint}");
        assert!(hint.contains("cargo rustdoc -p ffmpeg-next"), "{hint}");
        assert!(hint.contains("-- -Z unstable-options --output-format json"), "{hint}");
        assert!(hint.contains(manifest.to_str().unwrap()), "{hint}");
    }

    #[test]
    fn media_target_registration_matches_the_wrapper_manifest() {
        let manifest = include_str!("../../../stdlib/src/app/wrappers/media_rust/Cargo.toml");
        for target in MEDIA_RUSTDOC_TARGETS {
            let line = manifest
                .lines()
                .find(|line| line.starts_with(&format!("{} =", target.cargo_name)))
                .unwrap_or_else(|| panic!("no manifest declaration for {}", target.cargo_name));
            assert!(line.contains(&format!("\"{}\"", target.version)), "{line}");
            if target.features.is_empty() {
                assert!(!line.contains("features ="), "{line}");
            } else {
                for feature in target.features {
                    assert!(line.contains(&format!("\"{feature}\"")), "{line}");
                }
            }
            assert_eq!(line.contains("default-features = false"), !target.default_features, "{line}");
        }
    }
}
