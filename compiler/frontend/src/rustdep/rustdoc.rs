use crate::checksum::Sha256;
use crate::rustdep::abi;
use crate::rustdep::bridge::{self, BridgeInputs};
use crate::rustdep::build_layout::{publish_dir, replace_call_aliases, staging_path};
use crate::rustdep::docs::{self, RnxTy, RustItem, RustItemKind, TraitBound, TraitDef, TraitSetKind, TypeShape};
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

fn opaque_belongs_to_group(
    info: &abi::OpaqueInfo,
    group: &[String],
    group_paths: &[Vec<String>],
) -> bool {
    if group.len() == 1 && info.module_path.len() == 2 {
        return true;
    }
    let best = group_paths.iter()
        .filter(|path| info.module_path.starts_with(path))
        .max_by_key(|path| path.len());
    best.is_some_and(|path| path.as_slice() == group)
}

fn view_types_in_source(source: &str) -> BTreeSet<String> {
    const VIEWS: [&str; 7] = [
        "ByteBuffer", "UInt8View", "UInt16View", "UInt32View", "UInt64View", "Float32View", "Float64View",
    ];
    let tokens: BTreeSet<&str> = source
        .split(|c: char| !c.is_ascii_alphanumeric() && c != '_')
        .filter(|token| !token.is_empty())
        .collect();
    VIEWS.iter().filter(|view| tokens.contains(*view)).map(|view| view.to_string()).collect()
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

fn rustdoc_request_result(
    request: &RustGraphRequest,
    text: &str,
    external_texts: &BTreeMap<String, Option<String>>,
    external_parsed: &BTreeMap<String, std::sync::Arc<Vec<RustItem>>>,
    bitflags_by_module: &BTreeMap<String, BTreeSet<String>>,
    external_values_by_module: &BTreeMap<String, BTreeSet<String>>,
    monomorphs_by_module: &BTreeMap<String, BTreeMap<String, Vec<String>>>,
) -> Result<(String, Vec<RustItem>, Vec<TraitDef>, BTreeMap<String, Vec<String>>, Vec<docs::DroppedItem>), Diagnostic> {
    {
        let parse_error = |e: String| Diagnostic::new(
            Code::E108,
            format!("cannot parse rustdoc JSON for `{}`: {e}", request.name),
        );
        let (mut items, mut dropped) = docs::parse_rustdoc_json_with_dropped(text).map_err(parse_error)?;
        if let Some(names) = bitflags_by_module.get(&request.name) {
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
            let Some(Some(ext_text)) = external_texts.get(crate_name) else {
                continue;
            };
            let mut ext_items: Vec<RustItem> = match external_parsed.get(crate_name) {
                Some(parsed) => (**parsed).clone(),
                None => match docs::parse_rustdoc_json(&ext_text) {
                    Ok(parsed) => parsed,
                    Err(_) => continue,
                },
            };
            if let Some(names) = bitflags_by_module.get(&request.name) {
                docs::promote_declared_bitflags(&ext_text, names, &mut ext_items);
            }
            docs::resolve_aliases_from_json(&mut ext_items, &text);
            docs::resolve_aliases_from_json(&mut items, &ext_text);
            docs::mark_external_items(&mut ext_items, crate_name);
            let value_items: BTreeMap<String, RustItem> = ext_items
                .iter()
                .filter(|item| item.owner.is_none() && item.reachable)
                .filter(|item| matches!(
                    &item.shape,
                    Some(docs::TypeShape::Struct { .. })
                        | Some(docs::TypeShape::BitFlags { .. })
                        | Some(docs::TypeShape::Enum { .. })
                ))
                .map(|item| (item.name.clone(), item.clone()))
                .collect();
            let mut ext_wanted: BTreeMap<String, String> = wanted.clone();
            if let Some(names) = external_values_by_module.get(&request.name) {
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
            let mut worklist: Vec<String> = ext_wanted.keys().cloned().collect();
            let mut visited_wanted: BTreeSet<String> = ext_wanted.keys().cloned().collect();
            while let Some(name) = worklist.pop() {
                let Some(item) = value_items.get(&name) else { continue; };
                let mut deps = Vec::new();
                match &item.shape {
                    Some(docs::TypeShape::Struct { fields, all_public: true, .. }) => {
                        for (_, ty) in fields {
                            collect_named_type_names(ty, &mut deps);
                        }
                    }
                    Some(docs::TypeShape::BitFlags { bits, .. }) => {
                        collect_named_type_names(bits, &mut deps);
                    }
                    Some(docs::TypeShape::Enum { variants, .. }) => {
                        for (_, fields) in variants {
                            for ty in fields {
                                collect_named_type_names(ty, &mut deps);
                            }
                        }
                    }
                    _ => {}
                }
                for dep in deps {
                    if !visited_wanted.insert(dep.clone()) {
                        continue;
                    }
                    let Some(dep_item) = value_items.get(&dep) else { continue; };
                    let pub_nameable = dep_item.reachable
                        && (!dep_item.path.is_empty() || dep_item.rust_def_path.len() == 3);
                    if !pub_nameable {
                        continue;
                    }
                    let dep_kind = if matches!(dep_item.shape, Some(docs::TypeShape::Enum { .. })) {
                        "enum"
                    } else {
                        "struct"
                    };
                    ext_wanted.insert(dep.clone(), dep_kind.to_string());
                    worklist.push(dep);
                }
            }
            for (name, kind) in &ext_wanted {
                if kind != "enum" {
                    continue;
                }
                let Some(item) = value_items.get(name) else { continue; };
                if let Some(docs::TypeShape::Enum { variants, .. }) = &item.shape {
                    let supported = variants
                        .iter()
                        .all(|(_, fields)| fields.iter().all(external_field_supported));
                    if !supported {
                        continue;
                    }
                }
                let aliased_here = items.iter().any(|local| alias_targets_type(local, &item.name));
                if aliased_here || merged.insert(item.name.clone()) {
                    items.push(item.clone());
                }
            }
            let mut known: BTreeSet<String> = merged.clone();
            for name in [
                "String", "Vec", "Option", "Result", "Box", "Cow", "Arc", "Rc", "PathBuf", "OsString",
                "Duration", "NonZero", "NonZeroU8", "NonZeroU16", "NonZeroU32", "NonZeroU64", "NonZeroUsize",
                "NonZeroI8", "NonZeroI16", "NonZeroI32", "NonZeroI64", "NonZeroIsize",
            ] {
                known.insert(name.to_string());
            }
            let mut alias_merges: BTreeSet<String> = BTreeSet::new();
            loop {
                let mut progress = false;
                for (name, kind) in &ext_wanted {
                    if kind != "struct" || merged.contains(name) && !local_aliases.contains(name) {
                        continue;
                    }
                    let Some(found) = value_items.get(name) else { continue };
                    let mut item = found.clone();
                    let mut promote_to_opaque = false;
                    let (type_params, deps, supported) = match &item.shape {
                        Some(docs::TypeShape::Struct { type_params, fields, all_public: true }) => {
                            let mut deps = Vec::new();
                            for (_, ty) in fields {
                                collect_named_type_names(ty, &mut deps);
                            }
                            let fields_supported = fields.iter().all(|(_, ty)| external_field_supported(ty));
                            let unresolved = deps.iter().any(|dep| {
                                !known.contains(dep) && !type_params.contains(dep)
                            });
                            if (!fields_supported || unresolved) && type_params.is_empty() {
                                promote_to_opaque = true;
                                (type_params.clone(), Vec::new(), true)
                            } else {
                                let kept = deps
                                    .into_iter()
                                    .filter(|dep| known.contains(dep) || type_params.contains(dep))
                                    .collect();
                                (type_params.clone(), kept, true)
                            }
                        }
                        Some(docs::TypeShape::Struct { type_params, all_public: false, .. }) => {
                            let pub_ok = !item.rust_def_path.iter().any(|part| part == "platform_impl");
                            let ok = pub_ok && type_params.is_empty() && item.generic_lifetimes <= 1;
                            (type_params.clone(), Vec::new(), ok)
                        }
                        Some(docs::TypeShape::BitFlags { type_params, bits, .. }) => {
                            let mut deps = Vec::new();
                            collect_named_type_names(bits, &mut deps);
                            (type_params.clone(), deps, external_field_supported(bits))
                        }
                        _ => continue,
                    };
                    if promote_to_opaque {
                        item.shape = Some(docs::TypeShape::Struct {
                            type_params: type_params.clone(),
                            fields: Vec::new(),
                            all_public: false,
                        });
                    }
                    if supported && deps.iter().all(|dep| known.contains(dep) || type_params.contains(dep)) {
                        let inserted = merged.insert(name.clone());
                        if inserted || local_aliases.contains(name) && alias_merges.insert(name.clone()) {
                            items.push(item);
                            known.insert(name.clone());
                            progress |= inserted;
                        }
                    }
                }
                if !progress {
                    break;
                }
            }
            fn mentions_iterator(ty: &RnxTy) -> bool {
                match ty {
                    RnxTy::Iterator(_) => true,
                    RnxTy::Slice(inner) | RnxTy::Vec(inner) | RnxTy::Option(inner)
                    | RnxTy::Future(inner) | RnxTy::Ref { inner, .. }
                    | RnxTy::Ptr { inner, .. } => mentions_iterator(inner),
                    RnxTy::Array(inner, _) => mentions_iterator(inner),
                    RnxTy::Result(ok, err) => mentions_iterator(ok) || mentions_iterator(err),
                    RnxTy::Tuple(items) => items.iter().any(mentions_iterator),
                    RnxTy::Named { path, args } => {
                        matches!(path.last().map(String::as_str), Some("Iter" | "IterNames"))
                            || args.iter().any(mentions_iterator)
                    }
                    RnxTy::Assoc { self_ty, trait_args, args, .. } => {
                        mentions_iterator(self_ty)
                            || trait_args.iter().any(mentions_iterator)
                            || args.iter().any(mentions_iterator)
                    }
                    RnxTy::ImplTrait { traits, target, .. } => traits.iter().flat_map(|b| b.args.iter()).any(|arg| mentions_iterator(arg)) || mentions_iterator(target),
                    RnxTy::Callback { inputs, output, .. } => {
                        inputs.iter().any(mentions_iterator)
                            || output.as_ref().is_some_and(|ty| mentions_iterator(ty))
                    }
                    _ => false,
                }
            }
            for item in &ext_items {
                if !item.reachable {
                    continue;
                }
                if !matches!(item.kind, RustItemKind::Function | RustItemKind::Method) {
                    continue;
                }
                if item.typed_signature.as_ref().is_some_and(|sig| {
                    sig.params.iter().any(|(_, ty)| mentions_iterator(ty))
                        || sig.result.as_ref().is_some_and(|ty| mentions_iterator(ty))
                }) {
                    continue;
                }
                let Some(owner) = &item.owner else { continue };
                if !merged.contains(owner) {
                    continue;
                }
                if items.iter().any(|local| {
                    local.owner.as_deref() == Some(owner.as_str())
                        && local.name == item.name
                        && local.signature == item.signature
                }) {
                    continue;
                }
                items.push(item.clone());
            }
        }
        let module_traits = docs::parse_trait_defs(text).map_err(parse_error)?;
        let mut defaults = docs::parse_type_param_defaults(text);
        for (name, types) in monomorphs_by_module.get(&request.name).into_iter().flatten() {
            defaults.entry(name.clone()).or_insert_with(|| types.clone());
        }
        return Ok((request.name.clone(), items, module_traits, defaults, dropped));
    }
}

fn timing_enabled() -> bool {
    std::sync::OnceLock::new().get_or_init(|| std::env::var_os("RNX_TIMING").is_some()).clone()
}

fn timing_point(label: &str, started: std::time::Instant) {
    if timing_enabled() {
        eprintln!("[rnx-timing] {label}: {:.3}s", started.elapsed().as_secs_f64());
    }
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
    BTreeMap<String, Vec<docs::DroppedItem>>,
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
    let jobs = inputs.effective_jobs();
    let read_doc = |cargo_name: &str| -> Option<String> {
        let candidates = [
            format!("{cargo_name}.json"),
            format!("{}.json", cargo_name.replace('-', "_")),
        ];
        candidates
            .iter()
            .find_map(|name| std::fs::read_to_string(doc_dir.join(name)).ok())
    };
    let run_rustdoc = |package: &str, isolated_dir: &Path| -> Result<std::process::Output, Diagnostic> {
        let mut cmd = Command::new(&toolchain.cargo_path);
        cmd.arg("rustdoc")
            .arg("--manifest-path")
            .arg(&files.manifest_path)
            .arg("--target")
            .arg(&toolchain.host)
            .arg("-p")
            .arg(package);
        if jobs > 1 && std::env::var_os("CARGO_BUILD_JOBS").is_none() {
            cmd.arg("--jobs").arg(jobs.to_string());
        }
        cmd.arg("--")
            .arg("-Z")
            .arg("unstable-options")
            .arg("--output-format")
            .arg("json")
            .env("RUSTC_BOOTSTRAP", "1")
            .env("CARGO_TARGET_DIR", isolated_dir);
        cmd.output()
            .map_err(|e| Diagnostic::new(Code::E108, format!("cannot run cargo rustdoc: {e}")))
    };
    let run_rustdoc_many = |packages: &[String], label: &str| -> Result<Vec<(String, std::process::Output)>, Diagnostic> {
        let started = std::time::Instant::now();
        let mut out = Vec::new();
        for package in packages {
            out.push((package.clone(), run_rustdoc(package, &target_dir)?));
        }
        timing_point(&format!("rustdoc {label} ({})", packages.len()), started);
        Ok(out)
    };
    let mut batch_packages: Vec<String> = Vec::new();
    for request in &inputs.requests {
        batch_packages.push(request.cargo_name.clone());
    }
    for target in &declared_media {
        let package = target.cargo_name.to_string();
        if !batch_packages.contains(&package) {
            batch_packages.push(package);
        }
    }
    if !batch_packages.is_empty() {
        let outputs = run_rustdoc_many(&batch_packages, "declared+media")?;
        for (package, output) in outputs {
            if !output.status.success() && read_doc(&package).is_none() {
                return Err(Diagnostic::new(
                    Code::E108,
                    format!(
                        "cargo rustdoc failed for `{package}`: {}",
                        String::from_utf8_lossy(&output.stderr).trim()
                    ),
                ));
            }
        }
    }
    let missing_media = missing_media_rustdoc_json(&doc_dir, &declared_media);
    if let Some(target) = missing_media.first() {
        return Err(media_rustdoc_missing_diagnostic(
            std::slice::from_ref(target),
            &doc_dir,
            &files.manifest_path,
            &toolchain.host,
        ));
    }
    let mut external_names: Vec<String> = Vec::new();
    for request in &inputs.requests {
        let Some(text) = read_doc(&request.cargo_name) else { continue };
        for (crate_name, wanted) in docs::referenced_external_values(&text) {
            if wanted.is_empty() || matches!(crate_name.as_str(), "std" | "core" | "alloc") {
                continue;
            }
            if !external_names.contains(&crate_name) {
                external_names.push(crate_name);
            }
        }
    }
    if !external_names.is_empty() {
        let _ = run_rustdoc_many(&external_names, "external")?;
    }
    let mut external_texts: BTreeMap<String, Option<String>> = BTreeMap::new();
    for crate_name in &external_names {
        external_texts.insert(
            crate_name.clone(),
            read_doc(crate_name).or_else(|| {
                generate_external_rustdoc(&toolchain.cargo_path, &files.manifest_path, &target_dir, &toolchain.host, crate_name)
            }),
        );
    }
    let external_entries: Vec<(&String, &Option<String>)> = external_texts.iter().collect();
    let external_workers = bridge_worker_count(jobs, external_entries.len().max(1));
    let external_parsed: BTreeMap<String, std::sync::Arc<Vec<RustItem>>> = if external_workers > 1 {
        let pool = rayon::ThreadPoolBuilder::new().num_threads(external_workers).build();
        match pool {
            Ok(pool) => {
                use rayon::prelude::*;
                pool.install(|| {
                    external_entries
                        .par_iter()
                        .filter_map(|(crate_name, text)| {
                            let text = text.as_ref()?;
                            let items = docs::parse_rustdoc_json(text).ok()?;
                            Some((crate_name.to_string(), std::sync::Arc::new(items)))
                        })
                        .collect()
                })
            }
            Err(_) => BTreeMap::new(),
        }
    } else {
        let mut parsed: BTreeMap<String, std::sync::Arc<Vec<RustItem>>> = BTreeMap::new();
        for (crate_name, text) in &external_entries {
            if let Some(text) = text {
                if let Ok(items) = docs::parse_rustdoc_json(text) {
                    parsed.insert(crate_name.to_string(), std::sync::Arc::new(items));
                }
            }
        }
        parsed
    };
    let bitflags_by_module = inputs.bitflags_by_module();
    let external_values_by_module = inputs.external_values_by_module();
    let monomorphs_by_module = inputs.monomorphs_by_module();
    let request_texts: Vec<Option<String>> = inputs
        .requests
        .iter()
        .map(|request| read_doc(&request.cargo_name))
        .collect();
    let doc_workers = bridge_worker_count(jobs, inputs.requests.len().max(1));
    let parse_started = std::time::Instant::now();
    let results: Vec<Result<(String, Vec<RustItem>, Vec<TraitDef>, BTreeMap<String, Vec<String>>, Vec<docs::DroppedItem>), Diagnostic>> = if doc_workers > 1 && inputs.requests.len() > 1 {
        let pool = rayon::ThreadPoolBuilder::new().num_threads(doc_workers).build();
        match pool {
            Ok(pool) => {
                use rayon::prelude::*;
                let external_texts = &external_texts;
                let external_parsed = &external_parsed;
                let bitflags_by_module = &bitflags_by_module;
                let external_values_by_module = &external_values_by_module;
                let monomorphs_by_module = &monomorphs_by_module;
                pool.install(|| {
                    inputs
                        .requests
                        .par_iter()
                        .zip(request_texts.par_iter())
                        .map(|(request, text)| match text {
                            Some(text) => rustdoc_request_result(
                                request,
                                text,
                                external_texts,
                                &external_parsed,
                                bitflags_by_module,
                                external_values_by_module,
                                monomorphs_by_module,
                            ),
                            None => Err(Diagnostic::new(
                                Code::E108,
                                format!("cannot read rustdoc JSON for `{}` in {}", request.cargo_name, doc_dir.display()),
                            )),
                        })
                        .collect()
                })
            }
            Err(_) => Vec::new(),
        }
    } else {
        Vec::new()
    };
    let results = if results.len() == inputs.requests.len() {
        results
    } else {
        inputs
            .requests
            .iter()
            .zip(request_texts.iter())
            .map(|(request, text)| match text {
                Some(text) => rustdoc_request_result(
                    request,
                    text,
                    &external_texts,
                    &external_parsed,
                    &bitflags_by_module,
                    &external_values_by_module,
                    &monomorphs_by_module,
                ),
                None => Err(Diagnostic::new(
                    Code::E108,
                    format!("cannot read rustdoc JSON for `{}` in {}", request.cargo_name, doc_dir.display()),
                )),
            })
            .collect()
    };
    timing_point(&format!("rustdoc parse+merge requests={} workers={doc_workers}", inputs.requests.len()), parse_started);
    let mut declared_traits: BTreeMap<String, Vec<TraitDef>> = BTreeMap::new();
    let mut dropped_by_module: BTreeMap<String, Vec<docs::DroppedItem>> = BTreeMap::new();
    for result in results {
        let (name, items, module_traits, defaults, dropped) = result?;
        let declared_crate = inputs
            .requests
            .iter()
            .find(|request| request.name == name)
            .map(|request| request.cargo_name.replace('-', "_"))
            .unwrap_or_else(|| name.clone());
        declared_traits.insert(declared_crate, module_traits.clone());
        all.insert(name.clone(), items);
        all_traits.insert(name.clone(), module_traits);
        all_defaults.insert(name.clone(), defaults);
        if !dropped.is_empty() {
            dropped_by_module.insert(name, dropped);
        }
    }
    for (module, module_traits) in &mut all_traits {
        let declared_crate = inputs
            .requests
            .iter()
            .find(|request| request.name == *module)
            .map(|request| request.cargo_name.replace('-', "_"))
            .unwrap_or_else(|| module.clone());
        for (crate_name, defs) in &declared_traits {
            if crate_name == &declared_crate {
                continue;
            }
            for def in defs {
                if module_traits.iter().any(|local| local.name == def.name) {
                    continue;
                }
                let mut borrowed = def.clone();
                borrowed.crate_name = Some(crate_name.clone());
                module_traits.push(borrowed);
            }
        }
    }
    Ok((all, all_traits, all_defaults, dropped_by_module))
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
                return args.iter().all(external_field_supported);
            }
            args.iter().all(external_field_supported)
        }
        RnxTy::Array(inner, _) => external_field_supported(inner),
        RnxTy::Option(inner) | RnxTy::Vec(inner) | RnxTy::Slice(inner)
        | RnxTy::Ref { inner, .. } | RnxTy::Ptr { inner, .. }
        | RnxTy::Iterator(inner) | RnxTy::Future(inner) => external_field_supported(inner),
        RnxTy::Result(ok, err) => external_field_supported(ok) && external_field_supported(err),
        RnxTy::Tuple(items) => items.iter().all(external_field_supported),
        RnxTy::Callback { inputs, output, .. } => {
            inputs.iter().all(external_field_supported)
                && output.as_ref().is_none_or(|ty| external_field_supported(ty))
        }
        RnxTy::ImplTrait { traits, target, .. } => traits.iter().flat_map(|b| b.args.iter()).any(|arg| external_field_supported(arg)) || external_field_supported(target),
        _ => true,
    }
}

fn alias_targets_type(local: &RustItem, name: &str) -> bool {
    local.kind == RustItemKind::TypeAlias
        && local.name == name
        && local.alias_target.as_deref().is_some_and(|target| {
            target.split('<').next().unwrap_or(target).trim().rsplit("::").next() == Some(name)
        })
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

fn reconcile_module_items(
    module: &str,
    items: &[RustItem],
    fn_names: &[String],
    unsupported: &mut Vec<abi::UnsupportedItem>,
    legacy_unsupported: &[wrapper::UnsupportedItem],
) {
    for item in items {
        if !item.reachable {
            continue;
        }
        if !matches!(item.kind, RustItemKind::Function | RustItemKind::Method) {
            continue;
        }
        if unsupported.iter().any(|entry| entry.name == item.name)
            || legacy_unsupported.iter().any(|entry| entry.name == item.name)
        {
            continue;
        }
        let expected = docs::rnx_function_name(&item.name);
        let found = fn_names.iter().any(|name| {
            name == &expected
                || name.starts_with(&expected)
                || (item.name == "new" && name == "create")
        });
        if found {
            continue;
        }
        let mut module_path = vec![module.to_string()];
        module_path.extend(item.path.iter().cloned());
        unsupported.push(abi::UnsupportedItem {
            module_path,
            name: item.name.clone(),
            reason: "reachable item produced no generated fn (owner class missing, no monomorph binding, or signature does not lower)".to_string(),
        });
    }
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
    wrapper_path_in(root, &crate::rustdep::build_layout::builds_root(), module)
}

/// Generated wrappers are merged into one `bridge.rnx` per build digest. The
/// per-module files are thin shims into that merged file and are the only
/// resolvable form: raw `bridge-wrappers/<digest>/<module>.rnx` fragments call
/// names declared in sibling modules without importing them, so loading one as
/// a module fails with `E108` on an unrelated symbol.
fn wrapper_path_in(root: &Path, builds: &Path, module: &str) -> Option<PathBuf> {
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
    let file = format!("{module}.rnx");
    for (_, layout) in layouts {
        let Ok(digest) = std::fs::read_to_string(layout) else { continue };
        let digest = digest.trim();
        if !valid_build_digest(digest) {
            continue;
        }
        let shim = builds.join(digest).join(&file);
        if shim.is_file() {
            return Some(shim);
        }
    }
    None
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

fn canonicalize_enum_ty(
    ty: &mut crate::rustdep::docs::RnxTy,
    names: &std::collections::BTreeMap<String, String>,
    preserved: &mut std::collections::BTreeSet<String>,
) {
    use crate::rustdep::docs::RnxTy;
    match ty {
        RnxTy::Named { path, args } => {
            if let Some(last) = path.last()
                && !last.starts_with("Tuple_")
                && let Some(canonical) = names.get(last)
            {
                preserved.insert(canonical.clone());
                *path = vec![canonical.clone()];
            }
            for arg in args {
                canonicalize_enum_ty(arg, names, preserved);
            }
        }
        RnxTy::Slice(inner) | RnxTy::Array(inner, _) | RnxTy::Vec(inner) | RnxTy::Option(inner)
        | RnxTy::Future(inner) | RnxTy::Iterator(inner) | RnxTy::Ref { inner, .. }
        | RnxTy::Ptr { inner, .. } => canonicalize_enum_ty(inner, names, preserved),
        RnxTy::Result(ok, err) => {
            canonicalize_enum_ty(ok, names, preserved);
            canonicalize_enum_ty(err, names, preserved);
        }
        RnxTy::Tuple(items) => items.iter_mut().for_each(|item| canonicalize_enum_ty(item, names, preserved)),
        RnxTy::Callback { inputs, output, .. } => {
            inputs.iter_mut().for_each(|item| canonicalize_enum_ty(item, names, preserved));
            if let Some(output) = output {
                canonicalize_enum_ty(output, names, preserved);
            }
        }
        RnxTy::ImplTrait { traits, target, .. } => {
            for bound in traits.iter_mut() {
                for arg in bound.args.iter_mut() {
                    canonicalize_enum_ty(arg, names, preserved);
                }
            }
            canonicalize_enum_ty(target, names, preserved);
        }
        _ => {}
    }
}

fn canonicalize_enum_variants(
    info: &mut crate::rustdep::abi::EnumInfo,
    canonical: &str,
    names: &std::collections::BTreeMap<String, String>,
    preserved: &mut std::collections::BTreeSet<String>,
) {
    for (_, fields) in info.variants.iter_mut() {
        for ty in fields {
            canonicalize_enum_ty(ty, names, preserved);
        }
    }
    info.rnx_name = canonical.to_string();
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
    let (paths, digest, _) = generate_wrappers_with_digest_promise_methods(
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
        &BTreeMap::new(),
    )?;
    Ok((paths, digest))
}

struct PreparedWorkspace {
    module_order: Vec<String>,
    resolved_items: BTreeMap<String, Vec<RustItem>>,
    resolved_externals: BTreeMap<String, BTreeMap<String, String>>,
    shared_args: BTreeMap<String, BTreeSet<Vec<crate::rustdep::docs::RnxTy>>>,
    workspace_structs: BTreeMap<String, crate::rustdep::abi::StructInfo>,
    workspace_enums: BTreeMap<String, crate::rustdep::abi::EnumInfo>,
    canonical_structs: BTreeMap<String, crate::rustdep::abi::StructInfo>,
    needed: BTreeSet<String>,
    local_canonical: BTreeMap<String, String>,
    registry: crate::rustdep::registry::WorkspaceRegistry,
    preserved: BTreeSet<String>,
}

fn prepare_workspace(
    items: &BTreeMap<String, Vec<RustItem>>,
    traits: &BTreeMap<String, Vec<TraitDef>>,
    externals: &BTreeMap<String, BTreeMap<String, String>>,
    module_crates: &BTreeMap<String, String>,
) -> PreparedWorkspace {
    let mut registry = crate::rustdep::registry::WorkspaceRegistry::build(items, traits, module_crates);
    abi::set_type_identities(registry.type_identities());
    let mut resolved_items: BTreeMap<String, Vec<RustItem>> = items.clone();
    let mut resolved_externals = externals.clone();
    let module_order = registry.module_order(items);
    let local_names = registry.canonical_by_local();
    let mut preserved: BTreeSet<String> = BTreeSet::new();
    let mut workspace_enums: BTreeMap<String, crate::rustdep::abi::EnumInfo> = BTreeMap::new();
    let mut value_names_by_module: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    for module in &module_order {
        let module_items = resolved_items.get(module).expect("module in registry order");
        let name_counts: BTreeMap<String, usize> = module_items.iter()
            .filter(|item| item.reachable && matches!(item.shape, Some(TypeShape::Enum { .. })))
            .fold(BTreeMap::new(), |mut out, item| {
                *out.entry(item.name.clone()).or_insert(0) += 1;
                out
            });
        for item in module_items.iter().filter(|item| {
            item.reachable && matches!(item.shape, Some(TypeShape::Enum { .. }))
        }) {
            let crate_name = crate::rustdep::docs::item_external_crate(item)
                .map(|name| name.replace('-', "_"))
                .unwrap_or_else(|| module_crates.get(module).cloned().unwrap_or_else(|| module.clone()).replace('-', "_"));
            let prefix = crate::rustdep::registry::canonical_tag(&crate_name);
            for info in abi::collect_enums(module, std::slice::from_ref(item)).into_values() {
                let canonical = format!("{prefix}{}", info.rnx_name);
                let mut canonicalized = info.clone();
                canonicalize_enum_variants(&mut canonicalized, &canonical, &local_names, &mut preserved);
                workspace_enums.entry(canonical).or_insert(canonicalized);
                if name_counts.get(&item.name).copied().unwrap_or(0) == 1 {
                    value_names_by_module.entry(module.clone()).or_default().insert(item.name.clone());
                }
            }
        }
    }
    for (module, names) in value_names_by_module {
        registry.mark_value_enums(&module, &names);
    }
    let mut substitutions_by_module: BTreeMap<String, BTreeMap<Vec<String>, String>> = BTreeMap::new();
    for module in &module_order {
        let local_names: BTreeSet<String> = resolved_items
            .get(module)
            .map(|items| items.iter().map(|item| item.name.clone()).collect())
            .unwrap_or_default();
        let module_items = resolved_items.get_mut(module).expect("module in registry order");
        for item in module_items.iter().filter(|item| {
            crate::rustdep::docs::item_external_crate(item).is_some()
        }) {
            if module == "vello" && item.name == "ImageData" {
            } else {
                registry.promote_reexport(module, item);
            }
        }
        let mut substitutions = registry.collect_borrows(module, module_items);
        crate::rustdep::registry::apply_substitutions(module_items, &substitutions);
        let mut visited_enums: BTreeSet<String> = BTreeSet::new();
        loop {
            let entries = registry.borrowed_entries(module);
            let mut progressed = false;
            for entry in entries.iter().filter(|entry| {
                entry.is_enum && entry.is_value && entry.owner_module != *module
            }) {
                if !visited_enums.insert(entry.name.clone()) {
                    continue;
                }
                progressed = true;
                let Some(info) = workspace_enums.get(&entry.name) else { continue };
                let mut names = BTreeSet::new();
                for (_, fields) in &info.variants {
                    for ty in fields {
                        crate::rustdep::registry::collect_ty_local_names(ty, &mut names);
                    }
                }
                for name in names {
                    registry.borrow_payload_name(module, &name);
                }
            }
            if !progressed {
                break;
            }
        }
        let dyn_targets: Vec<(String, usize, bool)> = module_items
            .iter()
            .filter_map(|item| {
                let sig = item.typed_signature.as_ref()?;
                let has_self = sig.params.first().is_some_and(|(name, _)| name == "self");
                let mut targets = Vec::new();
                for (index, (param_name, ty)) in sig.params.iter().enumerate() {
                    if item
                        .type_params
                        .iter()
                        .chain(item.fn_type_params.iter())
                        .any(|param| param == param_name)
                    {
                        continue;
                    }
                    let mut trait_names = BTreeSet::new();
                    abi::collect_impl_trait_names(ty, &mut trait_names);
                    if !trait_names.is_empty() {
                        targets.push((item.name.clone(), index, has_self));
                    }
                }
                Some(targets)
            })
            .flatten()
            .collect();
        for (item_name, index, has_self) in dyn_targets {
            for value in abi::call_site_hint_values(&item_name, index, has_self) {
                let last = value.rsplit("::").next().unwrap_or(&value);
                registry.borrow_payload_name(module, last);
            }
        }
        let borrowed = registry.borrowed_externals(module);
        if !borrowed.is_empty() {
            resolved_externals.entry(module.clone()).or_default().extend(borrowed);
        }
        substitutions_by_module.insert(module.clone(), substitutions);
    }
    for module in &module_order {
        let entries: Vec<crate::rustdep::registry::BorrowedType> = registry.borrowed_entries(module);
        let substitutions = substitutions_by_module.get(module).cloned().unwrap_or_default();
        let module_items = resolved_items.get_mut(module).expect("module in registry order");
        for entry in entries.iter().filter(|entry| {
            entry.is_value && !entry.is_enum && entry.owner_module != *module
        }) {
            module_items.retain(|item| {
                !(crate::rustdep::docs::item_external_crate(item).is_some()
                    && item.name == entry.local_name)
            });
            if let Some((_, owner)) = registry.canonical_item(&entry.name, items) {
                let mut imported = owner.clone();
                imported.name = entry.name.clone();
                imported.path = vec![entry.name.clone()];
                let borrower_root = module.split('/').next().unwrap_or(module);
                let owner_root = entry.owner_module.split('/').next().unwrap_or(&entry.owner_module);
                if owner_root != borrower_root
                    && imported.rust_def_path.first().map(String::as_str) != Some(crate::rustdep::docs::EXTERNAL_PREFIX)
                {
                    imported.rust_def_path.insert(0, owner_root.to_string());
                    imported.rust_def_path.insert(0, crate::rustdep::docs::EXTERNAL_PREFIX.to_string());
                }
                crate::rustdep::registry::apply_substitutions(
                    std::slice::from_mut(&mut imported),
                    &substitutions,
                );
                module_items.push(imported);
            }
        }
    }
    for module in &module_order {
        let module_items = resolved_items.get_mut(module).expect("module in registry order");
        let substitutions = registry.collect_borrows(module, module_items);
        crate::rustdep::registry::apply_substitutions(module_items, &substitutions);
        let borrowed = registry.borrowed_externals(module);
        if !borrowed.is_empty() {
            resolved_externals.entry(module.clone()).or_default().extend(borrowed);
        }
    }
    let mut shared_args: BTreeMap<String, BTreeSet<Vec<crate::rustdep::docs::RnxTy>>> = BTreeMap::new();
    for module_items in resolved_items.values() {
        for item in module_items {
            if let Some(sig) = &item.typed_signature {
                for (_, ty) in &sig.params {
                    abi::collect_named_args(ty, &mut shared_args);
                }
                if let Some(result) = &sig.result {
                    abi::collect_named_args(result, &mut shared_args);
                }
            }
        }
    }
    let mut workspace_structs: BTreeMap<String, crate::rustdep::abi::StructInfo> = BTreeMap::new();
    for module in &module_order {
        let module_items = resolved_items.get(module).expect("module in registry order");
        let enums = abi::collect_enums(module, module_items);
        let structs = abi::collect_structs_with_shared_args(
            module,
            module_items,
            &[],
            &enums,
            &BTreeMap::new(),
            &shared_args,
        ).0;
        for (name, info) in structs {
            workspace_structs.entry(name).or_insert(info);
        }
    }
    let borrowed_canonicals: BTreeSet<String> = registry.borrowed()
        .iter()
        .flat_map(|(module, entries)| {
            entries.values()
                .filter(move |entry| entry.owner_module != *module)
                .map(|entry| entry.name.clone())
        })
        .collect();
    let mut all_struct_aliases: BTreeMap<String, crate::rustdep::abi::StructInfo> = BTreeMap::new();
    for (canonical, local) in registry.value_aliases() {
        if let Some(info) = workspace_structs.get(&local).cloned() {
            let mut aliased = info;
            aliased.rnx_name = canonical.clone();
            all_struct_aliases.insert(canonical, aliased);
        }
    }
    let mut needed = borrowed_canonicals.clone();
    for enum_name in &borrowed_canonicals {
        if let Some(info) = workspace_enums.get(enum_name) {
            let mut names = BTreeSet::new();
            for (_, fields) in &info.variants {
                for ty in fields {
                    crate::rustdep::registry::collect_ty_local_names(ty, &mut names);
                }
            }
            needed.extend(names.into_iter().filter(|name| all_struct_aliases.contains_key(name)));
        }
    }
    let canonical_structs: BTreeMap<String, crate::rustdep::abi::StructInfo> = all_struct_aliases
        .into_iter()
        .filter(|(name, _)| needed.contains(name))
        .collect();
    PreparedWorkspace {
        module_order,
        resolved_items,
        resolved_externals,
        shared_args,
        workspace_structs,
        workspace_enums,
        canonical_structs,
        needed,
        local_canonical: local_names,
        registry,
        preserved,
    }
}

fn bridge_worker_count(jobs: usize, module_count: usize) -> usize {
    if jobs <= 1 || module_count < 2 {
        return 1;
    }
    // Each worker clones a module's items and builds its lowered module;
    // four concurrent workers bound that peak to a few hundred MiB.
    jobs.min(4).max(1)
}

#[allow(clippy::too_many_arguments)]
fn lower_one_module(
    module: &str,
    resolved_items: &BTreeMap<String, Vec<RustItem>>,
    externals: &BTreeMap<String, BTreeMap<String, String>>,
    traits: &BTreeMap<String, Vec<TraitDef>>,
    monomorphs: &BTreeMap<String, Vec<Vec<String>>>,
    constructors: &BTreeMap<String, crate::project::OpaqueConstructors>,
    methods: &BTreeMap<String, crate::project::OpaqueMethods>,
    media_modules: &BTreeSet<String>,
    shared_args: &BTreeMap<String, BTreeSet<Vec<crate::rustdep::docs::RnxTy>>>,
    workspace_structs: &BTreeMap<String, abi::StructInfo>,
    workspace_enums: &BTreeMap<String, abi::EnumInfo>,
    canonical_structs: &BTreeMap<String, abi::StructInfo>,
    local_names: &BTreeMap<String, String>,
    needed: &BTreeSet<String>,
    registry: &crate::rustdep::registry::WorkspaceRegistry,
    async_promise: bool,
    native_trace: bool,
    main_class: Option<&str>,
) -> Result<PreparedModule, Diagnostic> {
    let no_externals: BTreeMap<String, String> = BTreeMap::new();
    let empty_monomorphs: Vec<Vec<String>> = Vec::new();
    let items = resolved_items.get(module).ok_or_else(|| {
        Diagnostic::new(Code::E108, format!("module `{module}` missing from registry order"))
    })?;
    let untyped: Vec<&RustItem> = items.iter().filter(|item| item.typed_signature.is_none()).collect();
    let monomorphs = monomorphs.get(module).map(Vec::as_slice).unwrap_or(&empty_monomorphs);
    let module_externals = externals.get(module).unwrap_or(&no_externals);
    let no_constructors: crate::project::OpaqueConstructors = BTreeMap::new();
    let module_constructors = constructors.get(module).unwrap_or(&no_constructors);
    let no_methods: crate::project::OpaqueMethods = BTreeMap::new();
    let module_methods = methods.get(module).unwrap_or(&no_methods);
    let all_items: Vec<RustItem> = items.iter().cloned().collect();
    let abi_items = abi_items_for_module(module, &all_items);
    let module_traits = traits.get(module).map(Vec::as_slice).unwrap_or(&[]);
    let module_enums: BTreeMap<String, abi::EnumInfo> = registry.borrowed_entries(module)
        .into_iter()
        .filter(|entry| entry.is_enum && entry.is_value)
        .filter_map(|entry| workspace_enums.get(&entry.name).cloned().map(|info| (entry.name.clone(), info)))
        .collect();
    let external_names: BTreeSet<String> = items.iter()
        .filter(|item| crate::rustdep::docs::item_external_crate(item).is_some())
        .map(|item| item.name.clone())
        .collect();
    let local_aliases: BTreeMap<String, String> = local_names.iter()
        .filter(|(local, canonical)| {
            !external_names.contains(*local) && needed.contains(*canonical)
        })
        .map(|(local, canonical)| (local.clone(), canonical.clone()))
        .collect();
    let extra_declared: BTreeSet<String> = local_aliases.values().cloned().collect();
    let mut lowered = abi::lower_module_with_shared_enums(module, &abi_items, module_traits, monomorphs, async_promise, native_trace, main_class, module_externals, module_constructors, module_methods, media_modules, shared_args, workspace_structs, &module_enums, &extra_declared, &local_aliases, canonical_structs);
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
    let fn_names: Vec<String> = all_fns.iter().map(|f| f.rnx_name.clone()).collect();
    reconcile_module_items(module, items, &fn_names, &mut unsupported, &legacy_unsupported);
    Ok(PreparedModule {
        lowered,
        all_fns,
        all_items: abi_items,
        monomorphs: monomorphs.to_vec(),
        unsupported,
        legacy_unsupported,
    })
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
    module_crates: &BTreeMap<String, String>,
) -> Result<(BTreeMap<String, PathBuf>, String, BTreeSet<String>), Diagnostic> {
    let jobs = crate::config::resolve::current().jobs().unwrap_or_else(|| std::thread::available_parallelism().map(|n| n.get()).unwrap_or(4));
    generate_wrappers_with_digest_promise_methods_jobs(
        root, key, items, traits, monomorphs, async_promise, native_trace, main_class,
        externals, constructors, methods, media_modules, module_crates, jobs,
    )
}

pub fn generate_wrappers_with_digest_promise_methods_jobs(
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
    module_crates: &BTreeMap<String, String>,
    jobs: usize,
) -> Result<(BTreeMap<String, PathBuf>, String, BTreeSet<String>), Diagnostic> {
    let dir = bridge::bridge_dir(root, key).join("wrappers");
    let stable_dir = stable_wrappers_dir(root);
    for target in [&dir, &stable_dir] {
        std::fs::create_dir_all(target)
            .map_err(|e| Diagnostic::new(Code::E108, format!("cannot create {}: {e}", target.display())))?;
    }
    let prepared_ws = prepare_workspace(items, traits, externals, module_crates);
    let PreparedWorkspace {
        module_order,
        resolved_items,
        resolved_externals,
        shared_args,
        workspace_structs,
        workspace_enums,
        canonical_structs,
        needed,
        local_canonical: local_names,
        registry,
        mut preserved,
    } = prepared_ws;
    let items = &resolved_items;
    let externals = &resolved_externals;
    let snapshot = abi::AbiSnapshot {
        media_modules: std::sync::Arc::new(media_modules.clone()),
        call_site_hints: std::sync::Arc::new(abi::call_site_hints_snapshot()),
        type_identities: std::sync::Arc::new(abi::type_identities_snapshot()),
    };
    let workers = bridge_worker_count(jobs, module_order.len());
    let prepared_list: Vec<Result<(usize, String, PreparedModule), Diagnostic>> = if workers > 1 {
        let pool = rayon::ThreadPoolBuilder::new().num_threads(workers).build();
        match pool {
            Ok(pool) => {
                use rayon::prelude::*;
                let snapshot = &snapshot;
                pool.install(|| {
                    module_order
                        .par_iter()
                        .enumerate()
                        .map(|(index, module)| {
                            abi::install_abi_snapshot(snapshot);
                            lower_one_module(
                                module, items, externals, traits, monomorphs, constructors, methods,
                                media_modules, &shared_args, &workspace_structs, &workspace_enums,
                                &canonical_structs, &local_names, &needed, &registry,
                                async_promise, native_trace, main_class,
                            )
                            .map(|prepared| (index, module.clone(), prepared))
                        })
                        .collect::<Vec<Result<(usize, String, PreparedModule), Diagnostic>>>()
                })
            }
            Err(_) => Vec::new(),
        }
    } else {
        Vec::new()
    };
    let mut prepared: BTreeMap<String, PreparedModule> = BTreeMap::new();
    let mut first_error: Option<Diagnostic> = None;
    for result in prepared_list {
        match result {
            Ok((_, module, mut entry)) => {
                entry.all_items = Vec::new();
                prepared.insert(module, entry);
            }
            Err(e) => {
                if first_error.is_none() {
                    first_error = Some(e);
                }
            }
        }
    }
    if let Some(e) = first_error {
        if prepared.is_empty() {
            return Err(e);
        }
    }
    if prepared.len() == module_order.len() {
        drop(resolved_items);
        drop(resolved_externals);
        return finish_wrappers(root, key, prepared, native_trace, &registry, &mut preserved);
    }
    for module in &module_order {
        let entry = lower_one_module(
            module, items, externals, traits, monomorphs, constructors, methods,
            media_modules, &shared_args, &workspace_structs, &workspace_enums,
            &canonical_structs, &local_names, &needed, &registry,
            async_promise, native_trace, main_class,
        )?;
        let mut entry = entry;
        entry.all_items = Vec::new();
        prepared.insert(module.clone(), entry);
    }
    drop(resolved_items);
    drop(resolved_externals);
    finish_wrappers(root, key, prepared, native_trace, &registry, &mut preserved)
}

fn finish_wrappers(
    root: &Path,
    key: &str,
    mut prepared: BTreeMap<String, PreparedModule>,
    native_trace: bool,
    registry: &crate::rustdep::registry::WorkspaceRegistry,
    preserved: &mut BTreeSet<String>,
) -> Result<(BTreeMap<String, PathBuf>, String, BTreeSet<String>), Diagnostic> {
    let dir = bridge::bridge_dir(root, key).join("wrappers");
    let stable_dir = stable_wrappers_dir(root);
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
    let mut manifest: BTreeMap<String, (String, Vec<String>)> = BTreeMap::new();
    for (module, mut entry) in prepared {
        let tag: String = module.split('_').map(capitalize).collect();
        let mut renamed_aliases: BTreeMap<String, String> = BTreeMap::new();
        for function in &mut entry.all_fns {
            let Some(alias) = import_alias(&function.import_line) else { continue };
            if alias_modules.get(&alias).is_some_and(|owners| owners.len() > 1) {
                let renamed = format!("{alias}{tag}");
                renamed_aliases.insert(alias.clone(), renamed.clone());
                function.import_line = function.import_line.replace(&format!("as {alias}"), &format!("as {renamed}"));
                function.wrapper_body = function.wrapper_body.replace(&format!("{alias}("), &format!("{renamed}("));
                if function.native_alias == alias {
                    function.native_alias = renamed.clone();
                }
            }
        }
        for info in entry.lowered.opaques.values_mut() {
            if let Some(function) = entry.all_fns.iter().find(|function| {
                function.rnx_name == info.destroy_alias && !function.native_alias.is_empty()
            }) {
                info.destroy_alias = function.native_alias.clone();
            } else if let Some(renamed) = renamed_aliases.get(&info.destroy_alias) {
                info.destroy_alias = renamed.clone();
            } else if alias_modules.get(&info.destroy_alias).is_some_and(|owners| owners.len() > 1) {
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
        let group_paths: Vec<Vec<String>> = groups.keys().cloned().collect();
        for (group, fns) in groups {
            let group_structs: BTreeMap<String, abi::StructInfo> = structs.clone();
            let group_enums: BTreeMap<String, abi::EnumInfo> = enums.clone();
            let group_opaques: BTreeMap<String, abi::OpaqueInfo> = lowered.opaques.clone();
            let declared_fns: &[abi::BridgeFn] = if group.len() == 1 { &all_fns } else { &fns };
            let declarations = abi::type_declarations(&group_structs, &group_enums, &group_opaques);
            let declared_fns: &[abi::BridgeFn] = if group.len() == 1 { &all_fns } else { &fns };
            let facades: BTreeSet<String> = lowered.opaques.values()
                .filter(|info| opaque_belongs_to_group(info, &group, &group_paths))
                .map(|info| info.facade_name.clone())
                .collect();
            let referenced: BTreeSet<String> = all_fns.iter()
                .filter(|item| item.rnx_name == "create"
                    && item.owner.as_deref().is_some_and(|owner| owner.ends_with("Impl")))
                .chain(fns.iter())
                .flat_map(|item| item.wrapper_body.split(|ch: char| !ch.is_ascii_alphanumeric() && ch != '_'))
                .map(str::to_string)
                .collect();
            let class_opaques: BTreeMap<String, abi::OpaqueInfo> = lowered.opaques.iter()
                .filter(|(_, info)| facades.contains(&info.facade_name) || referenced.contains(&info.rnx_name))
                .filter(|(_, info)| !group_structs.values().any(|struct_info| {
                    struct_info.rnx_name == info.rnx_name
                        && !struct_info.generic_args.is_empty()
                        && !struct_info.rnx_name.ends_with(
                            &struct_info.generic_args.iter().map(|arg| {
                                arg.rsplit("::").next().unwrap_or(arg).to_string()
                            }).collect::<String>()
                        )
                }))
                .map(|(key, info)| (key.clone(), info.clone()))
                .collect();
            let class_names: BTreeSet<String> = class_opaques.values()
                .flat_map(|info| [info.rnx_name.clone(), info.facade_name.clone()])
                .collect();
            let mut seen_methods: BTreeSet<(String, String)> = BTreeSet::new();
            let class_fns: Vec<abi::BridgeFn> = all_fns.iter()
                .filter(|item| item.owner.as_ref().is_some_and(|owner| class_names.contains(owner)))
                .filter(|item| seen_methods.insert((
                    item.owner.clone().unwrap_or_default(),
                    item.rnx_name.clone(),
                )))
                .cloned()
                .collect();
            let classes = abi::class_declarations(&class_opaques, &class_fns, &group_enums, &group_structs);
            let mut imports: BTreeMap<String, String> = BTreeMap::new();
            for item in declared_fns {
                imports.insert(item.symbol.clone(), item.import_line.clone());
            }
            for item in &class_fns {
                imports.insert(item.symbol.clone(), item.import_line.clone());
            }
            for item in &all_fns {
                if item.symbol.ends_with("_destroy") {
                    imports.insert(item.symbol.clone(), item.import_line.clone());
                }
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
            for view in view_types_in_source(&declarations)
                .into_iter()
                .chain(view_types_in_source(&classes))
            {
                buffer_types.insert(view);
            }
            if !buffer_types.is_empty() {
                let names: Vec<&String> = buffer_types.iter().collect();
                let joined: Vec<&str> = names.iter().map(|s| s.as_str()).collect();
                source.push_str(&format!("import {{ {} }} from \"@std/bytes\";\n\n", joined.join(", ")));
            }
            if declared_fns.iter().any(|item| item.is_async_promise) {
                source.push_str("import { Promise } from \"@std/async\";\n\n");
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
            let mut declarations = declarations
                .strip_prefix("// Generated by rnx from rustdoc JSON. Do not edit.\n")
                .unwrap_or(&declarations)
                .to_string();
            declarations.push_str(&abi::tuple_result_declarations(declared_fns));
            declarations.push_str(&abi::missing_handle_declarations(&group_structs, &group_enums, &group_opaques, declared_fns));
            source.push_str(&declarations);
            source.push_str(&classes);
            for item in &fns {
                if item.owner.is_none() && !item.wrapper_body.is_empty() {
                    source.push_str(&item.wrapper_body);
                    source.push('\n');
                }
            }
            let plain: Vec<&str> = fns.iter()
                .filter(|f| f.owner.is_none() && f.needs_plain_fn)
                .map(|f| f.rnx_name.as_str())
                .collect();
            if !plain.is_empty() {
                source.push_str(&format!("export {{ {} }}\n\n", plain.join(", ")));
            }
            if let Some(names) = reexports.get(&module).and_then(|groups| groups.get(&group)) {
                source.push_str(&format!("export {{ {} }}\n\n", names.join(", ")));
            }
            let parent = relative.iter().take(relative.len().saturating_sub(1)).fold(dir.clone(), |p, s| p.join(s));
            let path = parent.join(&file_name);
            let module_key = if relative.is_empty() {
                module.clone()
            } else {
                relative.iter().map(|part| part.as_str()).collect::<Vec<_>>().join("/")
            };
            let mut types: BTreeSet<String> = crate::rustdep::build_layout::declared_type_names(&source);
            let owner_name = module_key.rsplit('/').next().unwrap_or(&module_key).to_string();
            for info in lowered.opaques.values() {
                if info.rnx_name == owner_name || info.facade_name == owner_name {
                    types.insert(info.rnx_name.clone());
                    types.insert(info.facade_name.clone());
                }
            }
            let types: Vec<String> = types.into_iter().collect();
            manifest.insert(module_key, (module.clone(), types));
            let mut lowered_aliases: BTreeMap<String, String> = BTreeMap::new();
            for function in &all_fns {
                if function.symbol.ends_with("_destroy")
                    && let Some(alias) = import_alias(&function.import_line)
                {
                    lowered_aliases.insert(function.rnx_name.clone(), alias);
                }
            }
            let mut combined_aliases = lowered_aliases;
            combined_aliases.extend(renamed_aliases.clone());
            source = replace_call_aliases(source, &combined_aliases);
            let relative_path = path.strip_prefix(&dir).unwrap_or(&path).to_path_buf();
            generated.push((relative_path, source));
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
    generated.push((
        PathBuf::from("_manifest.tsv"),
        manifest.into_iter()
            .map(|(module, (owner, types))| format!("{module}\t{owner}\t{}\n", types.join(",")))
            .collect(),
    ));
    let digest = wrappers_digest(&generated);
    stage_generated(&generated, &digest, &[&dir, &stable_dir])?;
    for entries in registry.borrowed().values() {
        for entry in entries.values().filter(|entry| entry.is_enum && entry.is_value) {
            preserved.insert(entry.name.clone());
        }
    }
    Ok((paths, digest, preserved.clone()))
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
        &BTreeMap::new(),
    )
}

struct CExportModule {
    fns: Vec<abi::BridgeFn>,
    legacy: Vec<wrapper::CExport>,
    unsupported: Vec<abi::UnsupportedItem>,
    legacy_missing: Vec<wrapper::UnsupportedItem>,
    async_shim: bool,
}

#[allow(clippy::too_many_arguments)]
fn lower_one_module_exports(
    module: &str,
    prepared: &PreparedWorkspace,
    traits: &BTreeMap<String, Vec<TraitDef>>,
    monomorphs: &BTreeMap<String, Vec<Vec<String>>>,
    constructors: &BTreeMap<String, crate::project::OpaqueConstructors>,
    methods: &BTreeMap<String, crate::project::OpaqueMethods>,
    media_modules: &BTreeSet<String>,
    async_promise: bool,
    native_trace: bool,
    main_class: Option<&str>,
) -> CExportModule {
    let no_externals: BTreeMap<String, String> = BTreeMap::new();
    let empty_monomorphs: Vec<Vec<String>> = Vec::new();
    let items = prepared.resolved_items.get(module).expect("module in registry order");
    let untyped: Vec<&RustItem> = items.iter().filter(|item| item.typed_signature.is_none()).collect();
    let monomorphs = monomorphs.get(module).map(Vec::as_slice).unwrap_or(&empty_monomorphs);
    let module_externals = prepared.resolved_externals.get(module).unwrap_or(&no_externals);
    let no_constructors: crate::project::OpaqueConstructors = BTreeMap::new();
    let module_constructors = constructors.get(module).unwrap_or(&no_constructors);
    let no_methods: crate::project::OpaqueMethods = BTreeMap::new();
    let module_methods = methods.get(module).unwrap_or(&no_methods);
    let abi_items = abi_items_for_module(module, items);
    let module_traits = traits.get(module).map(Vec::as_slice).unwrap_or(&[]);
    let module_enums: BTreeMap<String, abi::EnumInfo> = prepared.registry.borrowed_entries(module)
        .into_iter()
        .filter(|entry| entry.is_enum && entry.is_value)
        .filter_map(|entry| prepared.workspace_enums.get(&entry.name).cloned().map(|info| (entry.name.clone(), info)))
        .collect();
    let external_names: BTreeSet<String> = items.iter()
        .filter(|item| crate::rustdep::docs::item_external_crate(item).is_some())
        .map(|item| item.name.clone())
        .collect();
    let local_aliases: BTreeMap<String, String> = prepared.local_canonical.iter()
        .filter(|(local, canonical)| {
            !external_names.contains(*local) && prepared.needed.contains(*canonical)
        })
        .map(|(local, canonical)| (local.clone(), canonical.clone()))
        .collect();
    let extra_declared: BTreeSet<String> = local_aliases.values().cloned().collect();
    let lowered = abi::lower_module_with_shared_enums(module, &abi_items, module_traits, monomorphs, async_promise, native_trace, main_class, module_externals, module_constructors, module_methods, media_modules, &prepared.shared_args, &prepared.workspace_structs, &module_enums, &extra_declared, &local_aliases, &prepared.canonical_structs);
    let async_shim = lowered.async_shim;
    let mut unsupported = lowered.unsupported;
    unsupported.extend(style_exclusions_for_module(module));
    let (legacy, legacy_missing) = wrapper::exports_from_items_with_promise(
        module,
        &untyped.into_iter().cloned().collect::<Vec<_>>(),
        monomorphs,
        async_promise,
    );
    let mut fn_names: Vec<String> = lowered.fns.iter().map(|f| f.rnx_name.clone()).collect();
    fn_names.extend(legacy.iter().map(|export| export.rnx_name.clone()));
    reconcile_module_items(module, items, &fn_names, &mut unsupported, &legacy_missing);
    CExportModule {
        fns: lowered.fns,
        legacy,
        unsupported,
        legacy_missing,
        async_shim,
    }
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
    module_crates: &BTreeMap<String, String>,
) -> (String, Vec<String>, Vec<abi::UnsupportedItem>) {
    let wanted = |symbol: &str| used_symbols.is_none_or(|symbols| symbols.contains(symbol));
    let mut out = String::new();
    let mut symbols = Vec::new();
    let mut emitted_symbols = BTreeSet::new();
    let mut unsupported = Vec::new();
    let mut async_shim = false;
    let prepared = prepare_workspace(items, traits, externals, module_crates);
    let snapshot = abi::AbiSnapshot {
        media_modules: std::sync::Arc::new(media_modules.clone()),
        call_site_hints: std::sync::Arc::new(abi::call_site_hints_snapshot()),
        type_identities: std::sync::Arc::new(abi::type_identities_snapshot()),
    };
    let workers = bridge_worker_count(
        crate::config::resolve::current().jobs().unwrap_or_else(|| std::thread::available_parallelism().map(|n| n.get()).unwrap_or(4)),
        prepared.module_order.len(),
    );
    let lowered_modules: Vec<(usize, CExportModule)> = if workers > 1 {
        use rayon::prelude::*;
        match rayon::ThreadPoolBuilder::new().num_threads(workers).build() {
            Ok(pool) => {
                let snapshot_ref = &snapshot;
                let results: Vec<(usize, CExportModule)> = pool.install(|| {
                    prepared
                        .module_order
                        .par_iter()
                        .enumerate()
                        .map(|(index, module)| {
                            abi::install_abi_snapshot(snapshot_ref);
                            (index, lower_one_module_exports(
                                module, &prepared, traits, monomorphs, constructors, methods,
                                media_modules, async_promise, native_trace, main_class,
                            ))
                        })
                        .collect()
                });
                let mut out = results;
                out.sort_by_key(|(index, _)| *index);
                out
            }
            Err(_) => Vec::new(),
        }
    } else {
        Vec::new()
    };
    let lowered_modules = if lowered_modules.len() == prepared.module_order.len() {
        lowered_modules
    } else {
        let mut out = Vec::new();
        for (index, module) in prepared.module_order.iter().enumerate() {
            let lowered = lower_one_module_exports(
                module, &prepared, traits, monomorphs, constructors, methods,
                media_modules, async_promise, native_trace, main_class,
            );
            out.push((index, lowered));
        }
        out
    };
    for (_, lowered) in lowered_modules {
        async_shim |= lowered.async_shim;
        for item in lowered.fns {
            if !wanted(&item.symbol) || !emitted_symbols.insert(item.symbol.clone()) {
                continue;
            }
            out.push_str("// Generated C ABI exports for rnx wrappers.\n");
            out.push_str(&item.bridge_code);
            symbols.push(item.symbol);
            for symbol in item.keep_symbols {
                if emitted_symbols.insert(symbol.clone()) {
                    symbols.push(symbol);
                }
            }
        }
        unsupported.extend(lowered.unsupported);
        let mut legacy = lowered.legacy;
        if used_symbols.is_some() {
            legacy.retain(|export| wanted(&export.symbol));
        }
        out.push_str(&wrapper::bridge_c_exports(&legacy));
        for export in legacy {
            symbols.push(export.symbol);
            symbols.push(export.rust_call.rsplit("::").next().unwrap_or("").to_string());
        }
        unsupported.extend(lowered.legacy_missing.into_iter().map(|item| abi::UnsupportedItem {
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
    use crate::rustdep::docs::{FnSig, RnxTy, RustItemKind, TraitMethodDef, TypeShape};

    #[test]
    fn local_alias_imports_the_aliased_external_enum() {
        let mut local = crate::rustdep::docs::RustItem::default();
        local.name = "PollType".to_string();
        local.kind = RustItemKind::TypeAlias;
        local.alias_target = Some("wgt::PollType<SubmissionIndex>".to_string());
        assert!(alias_targets_type(&local, "PollType"));
        assert!(!alias_targets_type(&local, "Other"));
        local.kind = RustItemKind::Struct;
        assert!(!alias_targets_type(&local, "PollType"));
    }

    #[test]
    fn wrapper_path_uses_the_merged_shim_not_a_raw_fragment() {
        let root = crate::scratch::dir("wrapper-path-shim");
        let builds = crate::scratch::dir("wrapper-path-builds");
        let key = root.join(bridge::CACHE_ROOT).join("bridge-key");
        std::fs::create_dir_all(&key).unwrap();
        std::fs::write(key.join("wrapper-layout"), "digestA\n").unwrap();
        let shim = builds.join("digestA").join("probe.rnx");
        std::fs::create_dir_all(shim.parent().unwrap()).unwrap();
        std::fs::write(&shim, "export { AProbe as probe } from \"./bridge.rnx\"\n").unwrap();
        let raw = key.join("wrappers").join("probe.rnx");
        std::fs::create_dir_all(raw.parent().unwrap()).unwrap();
        std::fs::write(&raw, "missingSibling.wrap(0)\n").unwrap();

        let resolved = wrapper_path_in(&root, &builds, "probe").unwrap();
        assert_eq!(resolved, shim);
    }

    #[test]
    fn wrapper_path_skips_a_stale_layout_without_the_shim() {
        let root = crate::scratch::dir("wrapper-path-stale");
        let builds = crate::scratch::dir("wrapper-path-stale-builds");
        let dir = root.join(bridge::CACHE_ROOT);
        std::fs::create_dir_all(dir.join("a-old")).unwrap();
        std::fs::create_dir_all(dir.join("z-new")).unwrap();
        std::fs::write(dir.join("a-old/wrapper-layout"), "digestOld\n").unwrap();
        std::fs::write(dir.join("z-new/wrapper-layout"), "digestNew\n").unwrap();
        let shim = builds.join("digestOld").join("probe.rnx");
        std::fs::create_dir_all(shim.parent().unwrap()).unwrap();
        std::fs::write(&shim, "export { AProbe as probe } from \"./bridge.rnx\"\n").unwrap();

        let resolved = wrapper_path_in(&root, &builds, "probe").unwrap();
        assert_eq!(resolved, shim);
    }

    #[test]
    fn reconcile_reports_reachable_items_without_a_generated_fn() {
        let mut vanished = RustItem::default();
        vanished.name = "vanished_fn".to_string();
        vanished.kind = RustItemKind::Function;
        vanished.reachable = true;
        let mut lowered = RustItem::default();
        lowered.name = "present_fn".to_string();
        lowered.kind = RustItemKind::Method;
        lowered.reachable = true;
        let mut unreachable = RustItem::default();
        unreachable.name = "hidden_fn".to_string();
        unreachable.kind = RustItemKind::Function;
        unreachable.reachable = false;
        let items = vec![vanished, lowered, unreachable];
        let fn_names = vec!["presentFn".to_string()];
        let mut unsupported: Vec<abi::UnsupportedItem> = Vec::new();
        reconcile_module_items("probe", &items, &fn_names, &mut unsupported, &[]);
        assert_eq!(unsupported.len(), 1);
        assert_eq!(unsupported[0].name, "vanished_fn");
        assert!(unsupported[0].reason.contains("produced no generated fn"), "{}", unsupported[0].reason);
    }

    #[test]
    fn wrapper_path_rejects_unsafe_layout_digests() {
        let root = crate::scratch::dir("wrapper-path-unsafe-digest");
        let builds = crate::scratch::dir("wrapper-path-unsafe-builds");
        let key = root.join(bridge::CACHE_ROOT).join("bridge-key");
        std::fs::create_dir_all(&key).unwrap();
        std::fs::write(key.join("wrapper-layout"), "digest/../escape\n").unwrap();
        let shim = builds.join("escape").join("probe.rnx");
        std::fs::create_dir_all(shim.parent().unwrap()).unwrap();
        std::fs::write(&shim, "export { AProbe as probe } from \"./bridge.rnx\"\n").unwrap();
        assert!(wrapper_path_in(&root, &builds, "probe").is_none());
    }

    #[test]
    fn root_reexported_classes_go_in_the_crate_wrapper() {
        let info = abi::OpaqueInfo {
            rnx_name: "TaffyTree".to_string(),
            rust_path: "crate::TaffyTree".to_string(),
            module_path: vec!["taffy".to_string(), "TaffyTree".to_string()],
            destroy_symbol: String::new(),
            destroy_alias: String::new(),
            doc: String::new(),
            has_default_ctor: false,
            facade_name: "TaffyTree".to_string(),
            facade_suffix_override: None,
            variant_index: 0,
            generic_types: Vec::new(),
            type_params: Vec::new(),
            from_config: false,
        };
        let root = vec!["taffy".to_string()];
        let submodule = vec!["taffy".to_string(), "TaffyTree".to_string()];
        let paths = vec![root.clone(), submodule.clone()];
        assert!(opaque_belongs_to_group(&info, &root, &paths));
        assert!(opaque_belongs_to_group(&info, &submodule, &paths));
    }

    #[test]
    fn submodule_classes_stay_out_of_the_crate_wrapper() {
        let info = abi::OpaqueInfo {
            rnx_name: "ClusterPath".to_string(),
            rust_path: "crate::layout::ClusterPath".to_string(),
            module_path: vec!["parley".to_string(), "layout".to_string(), "ClusterPath".to_string()],
            destroy_symbol: String::new(),
            destroy_alias: String::new(),
            doc: String::new(),
            has_default_ctor: false,
            facade_name: "ClusterPath".to_string(),
            facade_suffix_override: None,
            variant_index: 0,
            generic_types: Vec::new(),
            type_params: Vec::new(),
            from_config: false,
        };
        let root = vec!["parley".to_string()];
        let submodule = vec!["parley".to_string(), "layout".to_string()];
        let paths = vec![root.clone(), submodule.clone()];
        assert!(!opaque_belongs_to_group(&info, &root, &paths));
        assert!(opaque_belongs_to_group(&info, &submodule, &paths));
    }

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
            ..Default::default()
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
            ..Default::default()
        };
        let mut items = BTreeMap::new();
        items.insert("probe".to_string(), vec![function]);
        let (all, _, _) = c_exports(&items, &BTreeMap::new(), &BTreeMap::new(), None);
        assert!(all.contains("rnx_probe_double"), "{all}");
        let empty: BTreeSet<String> = BTreeSet::new();
        let (none, _, _) = c_exports(&items, &BTreeMap::new(), &BTreeMap::new(), Some(&empty));
        assert!(!none.contains("rnx_probe_double"), "{none}");
    }

    fn simple_fn(name: &str) -> RustItem {
        RustItem {
            name: name.to_string(),
            typed_signature: Some(FnSig { params: Vec::new(), result: Some(RnxTy::I64) }),
            kind: RustItemKind::Function,
            reachable: true,
            ..Default::default()
        }
    }

    #[test]
    fn generated_wrappers_contain_only_their_own_module_functions() {
        let root = crate::scratch::dir("wrapper-per-module");
        let mut items = BTreeMap::new();
        items.insert("alpha".to_string(), vec![simple_fn("alpha_only")]);
        items.insert("beta".to_string(), vec![simple_fn("beta_only")]);
        let paths = generate_wrappers(&root, "per-module", &items, &BTreeMap::new(), &BTreeMap::new()).unwrap();
        let alpha = std::fs::read_to_string(&paths["alpha"]).unwrap();
        let beta = std::fs::read_to_string(&paths["beta"]).unwrap();
        assert!(alpha.contains("alpha_only"), "{alpha}");
        assert!(!alpha.contains("beta_only"), "{alpha}");
        assert!(beta.contains("beta_only"), "{beta}");
        assert!(!beta.contains("alpha_only"), "{beta}");
    }

    #[test]
    fn every_wrapper_declares_crate_types() {
        let root = crate::scratch::dir("wrapper-types-once");
        let nested = RustItem {
            name: "nested_fn".to_string(),
            typed_signature: Some(FnSig { params: Vec::new(), result: Some(RnxTy::I64) }),
            kind: RustItemKind::Function,
            reachable: true,
            path: vec!["probe".to_string(), "window".to_string(), "Widget".to_string()],
            ..Default::default()
        };
        let plain = simple_fn("root_fn");
        let mut items = BTreeMap::new();
        items.insert("probe".to_string(), vec![nested, plain]);
        let paths = generate_wrappers(&root, "types-once", &items, &BTreeMap::new(), &BTreeMap::new()).unwrap();
        let root_source = std::fs::read_to_string(&paths["probe"]).unwrap();
        let nested_path = paths["probe"].parent().unwrap().join("window.rnx");
        let nested_source = std::fs::read_to_string(nested_path).unwrap();
        assert_eq!(root_source.matches("pub enum Option").count(), 1, "{root_source}");
        assert!(nested_source.contains("pub enum Option"), "{nested_source}");
        assert!(nested_source.contains("nestedFn"), "{nested_source}");
    }

    #[test]
    fn referenced_opaque_is_declared_in_the_group_that_uses_it() {
        let root = crate::scratch::dir("wrapper-referenced-opaque");
        let flags = RustItem {
            name: "Flags".to_string(),
            kind: RustItemKind::Struct,
            path: vec!["probe".to_string(), "Flags".to_string()],
            rust_def_path: vec!["probe".to_string(), "Flags".to_string()],
            shape: Some(TypeShape::Struct {
                type_params: Vec::new(),
                fields: Vec::new(),
                all_public: false,
            }),
            reachable: true,
            ..Default::default()
        };
        let iter_flags = RustItem {
            name: "iter_flags".to_string(),
            typed_signature: Some(FnSig {
                params: Vec::new(),
                result: Some(RnxTy::Named {
                    path: vec!["bitflags".to_string(), "iter".to_string(), "Iter".to_string()],
                    args: vec![RnxTy::Named { path: vec!["Flags".to_string()], args: Vec::new() }],
                }),
            }),
            kind: RustItemKind::Function,
            path: vec!["probe".to_string(), "Flags".to_string()],
            reachable: true,
            ..Default::default()
        };
        let mut items = BTreeMap::new();
        items.insert("probe".to_string(), vec![flags, iter_flags]);
        let paths = generate_wrappers(&root, "referenced-opaque", &items, &BTreeMap::new(), &BTreeMap::new()).unwrap();
        let mut found = Vec::new();
        for (name, path) in &paths {
            let source = std::fs::read_to_string(path).unwrap();
            if source.contains("class IterFlags") {
                found.push((name.clone(), path.clone()));
            }
        }
        assert!(found.iter().any(|(name, _)| name == "probe"), "IterFlags not declared in the using group; found={found:?}");
    }

    #[test]
    fn view_types_in_source_finds_struct_field_views() {
        let views = view_types_in_source("pub struct Tree {\n    let nodes: UInt64View\n}\n");
        assert_eq!(views, BTreeSet::from(["UInt64View".to_string()]));
        assert!(view_types_in_source("let x: UInt64ViewExtra").is_empty());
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
    fn media_target_registration_matches_the_app_manifest() {
        let manifest = include_str!("../../../stdlib/src/app/Project.config");
        for target in MEDIA_RUSTDOC_TARGETS {
            let line = manifest
                .lines()
                .find(|line| line.trim_start().starts_with(&format!("{}:", target.rnx_name)))
                .unwrap_or_else(|| panic!("no manifest declaration for {}", target.rnx_name));
            assert!(line.contains(&format!("rust: \"{}", target.version)), "{line}");
            for feature in target.features {
                assert!(line.contains(&format!("\"{feature}\"")), "{line}");
            }
        }
    }

    fn named(path: &[&str]) -> RnxTy {
        RnxTy::Named { path: path.iter().map(|part| part.to_string()).collect(), args: Vec::new() }
    }

    fn function(name: &str, params: Vec<(String, RnxTy)>, result: Option<RnxTy>) -> RustItem {
        RustItem {
            name: name.to_string(),
            typed_signature: Some(FnSig { params, result }),
            kind: RustItemKind::Function,
            reachable: true,
            ..Default::default()
        }
    }

    fn value_struct(name: &str, module: &str, fields: Vec<(&str, RnxTy)>) -> RustItem {
        RustItem {
            name: name.to_string(),
            kind: RustItemKind::Struct,
            path: vec![name.to_string()],
            rust_def_path: vec![module.to_string(), name.to_string()],
            shape: Some(TypeShape::Struct {
                type_params: Vec::new(),
                fields: fields.into_iter().map(|(field, ty)| (field.to_string(), ty)).collect(),
                all_public: true,
            }),
            reachable: true,
            ..Default::default()
        }
    }

    fn opaque_struct(name: &str, module: &str) -> RustItem {
        RustItem {
            name: name.to_string(),
            kind: RustItemKind::Struct,
            path: vec![name.to_string()],
            rust_def_path: vec![module.to_string(), name.to_string()],
            shape: Some(TypeShape::Struct {
                type_params: Vec::new(),
                fields: vec![("handle".to_string(), RnxTy::U64)],
                all_public: false,
            }),
            reachable: true,
            ..Default::default()
        }
    }

    fn value_enum(name: &str, module: &str, variants: Vec<(&str, Vec<RnxTy>)>) -> RustItem {
        RustItem {
            name: name.to_string(),
            kind: RustItemKind::Enum,
            path: vec![name.to_string()],
            rust_def_path: vec![module.to_string(), name.to_string()],
            shape: Some(TypeShape::Enum {
                type_params: Vec::new(),
                variants: variants.into_iter().map(|(variant, fields)| (variant.to_string(), fields)).collect(),
                field_names: BTreeMap::new(),
            }),
            reachable: true,
            ..Default::default()
        }
    }

    #[test]
    fn shared_enum_payloads_resolve_for_both_result_and_field_borrowers() {
        let root = crate::scratch::dir("shared-enum-payloads");
        let mut items = BTreeMap::new();

        items.insert("raw".to_string(), vec![
            value_struct("RawHandle", "raw", vec![("v", RnxTy::I64)]),
        ]);
        items.insert("wgpu".to_string(), vec![
            value_enum("RawRawHandle", "wgpu", vec![
                ("Owned", vec![named(&["raw", "RawHandle"])]),
            ]),
            value_enum("SurfaceTarget", "wgpu", vec![
                ("RawHandle", vec![named(&["wgpu", "RawRawHandle"])]),
            ]),
            function("create_surface", vec![("target".to_string(), named(&["wgpu", "SurfaceTarget"]))], None),
        ]);

        items.insert("ui".to_string(), vec![
            value_struct("Touch", "ui", vec![("v", RnxTy::I64)]),
            value_enum("Event", "ui", vec![("Touch", vec![named(&["ui", "Touch"])])]),
        ]);
        items.insert("app".to_string(), vec![
            function("process_event", vec![("event".to_string(), named(&["ui", "Event"]))], None),
        ]);

        items.insert("accesskit".to_string(), vec![
            value_enum("Action", "accesskit", vec![("Click", Vec::new())]),
            opaque_struct("TreeId", "accesskit"),
            opaque_struct("NodeId", "accesskit"),
            value_struct("Point", "accesskit", vec![("x", RnxTy::F32)]),
            value_struct("TextSelection", "accesskit", vec![("anchor", RnxTy::U64)]),
            value_enum("ActionData", "accesskit", vec![
                ("ScrollToPoint", vec![named(&["accesskit", "Point"])]),
                ("SetTextSelection", vec![named(&["accesskit", "TextSelection"])]),
            ]),
            value_struct("ActionRequest", "accesskit", vec![
                ("action", named(&["accesskit", "Action"])),
                ("target_tree", named(&["accesskit", "TreeId"])),
                ("target_node", named(&["accesskit", "NodeId"])),
                ("data", RnxTy::Option(Box::new(named(&["accesskit", "ActionData"])))),
            ]),
        ]);
        let handler = TraitDef {
            crate_name: Some("accesskit".to_string()),
            name: "ActionHandler".to_string(),
            path: vec!["ActionHandler".to_string()],
            rust_path: "crate::accesskit::ActionHandler".to_string(),
            type_params: Vec::new(),
            type_param_defaults: Vec::new(),
            lifetimes: 0,
            methods: vec![TraitMethodDef {
                name: "do_action".to_string(),
                sig: FnSig {
                    params: vec![
                        ("self".to_string(), RnxTy::Ref { mutable: true, inner: Box::new(named(&["Self"])) }),
                        ("request".to_string(), named(&["ActionRequest"])),
                    ],
                    result: None,
                },
                doc: String::new(),
                callback_params: BTreeMap::new(),
                has_body: false,
            }],
            supertraits: Vec::new(),
            doc: String::new(),
        };
        let mut with_handler = function("with_handler", vec![("handler".to_string(), named(&["H"]))], None);
        with_handler.trait_bounds.insert("H".to_string(), vec!["ActionHandler".to_string()]);
        let mut request_reexport = value_struct("ActionRequest", "accesskit", vec![
            ("action", named(&["accesskit", "Action"])),
            ("target_tree", named(&["accesskit", "TreeId"])),
            ("target_node", named(&["accesskit", "NodeId"])),
            ("data", RnxTy::Option(Box::new(named(&["accesskit", "ActionData"])))),
        ]);
        request_reexport.rust_def_path = vec![
            "$external".to_string(), "accesskit".to_string(), "ActionRequest".to_string(),
        ];
        items.insert("accesskit_winit".to_string(), vec![with_handler, request_reexport]);
        let traits = BTreeMap::from([("accesskit_winit".to_string(), vec![handler])]);

        let paths = generate_wrappers(&root, "shared-enum-payloads", &items, &traits, &BTreeMap::new()).unwrap();
        let wgpu = std::fs::read_to_string(&paths["wgpu"]).unwrap();
        assert!(wgpu.contains("RawHandle(RawRawHandle)"), "{wgpu}");
        let app = std::fs::read_to_string(&paths["app"]).unwrap();
        assert!(app.contains("event: UiEvent"), "{app}");
        let host = std::fs::read_to_string(&paths["accesskit_winit"]).unwrap();
        assert!(host.contains("export class ActionRequest"), "{host}");
        assert!(host.contains("doAction: fn(ActionRequest): Void"), "{host}");
        for module in ["wgpu", "app", "accesskit", "accesskit_winit"] {
            let unsupported = root.join(".rnx-cache/rust-bridge/wrappers")
                .join(format!("{module}.unsupported.md"));
            if let Ok(text) = std::fs::read_to_string(unsupported) {
                assert!(!text.contains("RawHandle"), "{module}: {text}");
                assert!(!text.contains("do_action"), "{module}: {text}");
            }
        }
    }

    #[test]
    fn borrowed_raw_handle_enum_keeps_the_owner_value_identity_in_the_borrower() {
        let root = crate::scratch::dir("raw-handle-borrow");
        let mut items = BTreeMap::new();
        items.insert("raw_window_handle".to_string(), vec![
            opaque_struct("WaylandDisplayHandle", "raw_window_handle"),
            opaque_struct("XlibDisplayHandle", "raw_window_handle"),
            opaque_struct("WaylandWindowHandle", "raw_window_handle"),
            value_enum("RawDisplayHandle", "raw_window_handle", vec![
                ("Wayland", vec![named(&["raw_window_handle", "WaylandDisplayHandle"])]),
                ("Xlib", vec![named(&["raw_window_handle", "XlibDisplayHandle"])]),
            ]),
            value_enum("RawWindowHandle", "raw_window_handle", vec![
                ("Wayland", vec![named(&["raw_window_handle", "WaylandWindowHandle"])]),
            ]),
        ]);
        items.insert("wgpu".to_string(), vec![
            opaque_struct("Surface", "wgpu"),
            value_enum("SurfaceTargetUnsafe", "wgpu", vec![
                ("RawHandle", vec![
                    RnxTy::Option(Box::new(named(&["raw_window_handle", "RawDisplayHandle"]))),
                    named(&["raw_window_handle", "RawWindowHandle"]),
                ]),
            ]),
            function(
                "create_surface_unsafe",
                vec![("target".to_string(), named(&["wgpu", "SurfaceTargetUnsafe"]))],
                Some(named(&["wgpu", "Surface"])),
            ),
        ]);
        let paths = generate_wrappers(&root, "raw-handle-borrow", &items, &BTreeMap::new(), &BTreeMap::new()).unwrap();
        let wgpu = std::fs::read_to_string(&paths["wgpu"]).unwrap();
        assert!(
            wgpu.contains("RawHandle(RawWindowHandleRawDisplayHandle?, RawWindowHandleRawWindowHandle)"),
            "{wgpu}"
        );
        assert!(!wgpu.contains("class WgpuRawDisplayHandle"), "{wgpu}");
        assert!(!wgpu.contains("class WgpuRawWindowHandle"), "{wgpu}");
        assert!(!wgpu.contains("as RawWindowHandle,"), "{wgpu}");
        assert!(!wgpu.contains("as RawDisplayHandle"), "{wgpu}");
        let raw = std::fs::read_to_string(&paths["raw_window_handle"]).unwrap();
        assert!(
            raw.contains("pub enum RawDisplayHandle")
                && raw.contains("Wayland(WaylandDisplayHandle)"),
            "{raw}"
        );
        let unsupported = root.join(".rnx-cache/rust-bridge/wrappers/wgpu.unsupported.md");
        if let Ok(text) = std::fs::read_to_string(&unsupported) {
            assert!(!text.contains("create_surface_unsafe"), "{text}");
        }
    }

    #[test]
    fn parallel_wrapper_generation_matches_sequential_output() {
        let build_items = || {
            let mut items = BTreeMap::new();
            items.insert("wgpu".to_string(), vec![
                opaque_struct("InstanceDescriptor", "wgpu"),
                opaque_struct("Surface", "wgpu"),
                function("create_surface", vec![("desc".to_string(), named(&["wgpu", "InstanceDescriptor"]))], Some(named(&["wgpu", "Surface"]))),
            ]);
            items.insert("winit".to_string(), vec![
                opaque_struct("OwnedDisplayHandle", "winit"),
                opaque_struct("Window", "winit"),
                function("create_window", vec![("handle".to_string(), named(&["winit", "OwnedDisplayHandle"]))], Some(named(&["winit", "Window"]))),
            ]);
            items
        };
        abi::set_call_site_hints(BTreeMap::from([(
            "createsurface".to_string(),
            BTreeSet::from([vec!["InstanceDescriptor".to_string()]]),
        )]));
        let root_one = crate::scratch::dir("parallel-det-one");
        let one = generate_wrappers_with_digest_promise_methods_jobs(
            &root_one, "det", &build_items(), &BTreeMap::new(), &BTreeMap::new(),
            false, false, None, &BTreeMap::new(), &BTreeMap::new(), &BTreeMap::new(),
            &BTreeSet::new(), &BTreeMap::new(), 1,
        ).unwrap();
        let root_many = crate::scratch::dir("parallel-det-many");
        let many = generate_wrappers_with_digest_promise_methods_jobs(
            &root_many, "det", &build_items(), &BTreeMap::new(), &BTreeMap::new(),
            false, false, None, &BTreeMap::new(), &BTreeMap::new(), &BTreeMap::new(),
            &BTreeSet::new(), &BTreeMap::new(), 8,
        ).unwrap();
        abi::set_call_site_hints(BTreeMap::new());
        assert_eq!(one.1, many.1, "wrapper digests must not depend on worker count");
        let mut files_one: Vec<(String, String)> = one.0.values().map(|path| {
            let name = path.file_name().unwrap().to_string_lossy().into_owned();
            (name, std::fs::read_to_string(path).unwrap())
        }).collect();
        let mut files_many: Vec<(String, String)> = many.0.values().map(|path| {
            let name = path.file_name().unwrap().to_string_lossy().into_owned();
            (name, std::fs::read_to_string(path).unwrap())
        }).collect();
        files_one.sort();
        files_many.sort();
        assert_eq!(files_one, files_many);
    }

    #[test]
    fn dyn_trait_constructor_binds_the_call_site_implementor_across_modules() {
        let root = crate::scratch::dir("dyn-trait-borrow");
        let mut items = BTreeMap::new();
        items.insert("winit".to_string(), vec![
            opaque_struct("OwnedDisplayHandle", "winit"),
        ]);
        let mut ctor = function(
            "new_with_display_handle",
            vec![(
                "display".to_string(),
                RnxTy::Named {
                    path: vec!["Box".to_string()],
                    args: vec![RnxTy::impl_trait(
                        TraitSetKind::Dyn,
                        vec![TraitBound { path: vec!["HasDisplayHandle".to_string()], args: Vec::new() }],
                        Vec::new(),
                        None,
                        Box::new(named(&["HasDisplayHandle"])),
                    )],
                },
            )],
            Some(named(&["Self"])),
        );
        ctor.owner = Some("InstanceDescriptor".to_string());
        items.insert("wgpu".to_string(), vec![
            opaque_struct("InstanceDescriptor", "wgpu"),
            ctor,
        ]);
        abi::set_call_site_hints(BTreeMap::from([(
            "newwithdisplayhandle".to_string(),
            BTreeSet::from([vec!["OwnedDisplayHandle".to_string()]]),
        )]));
        let paths = generate_wrappers(&root, "dyn-trait-borrow", &items, &BTreeMap::new(), &BTreeMap::new());
        abi::set_call_site_hints(BTreeMap::new());
        let paths = paths.unwrap();
        let wgpu = std::fs::read_to_string(&paths["wgpu"]).unwrap();
        let unsupported = std::fs::read_to_string(
            root.join(".rnx-cache/rust-bridge/wrappers/wgpu.unsupported.md"),
        )
        .unwrap_or_default();
        assert!(
            wgpu.contains("newWithDisplayHandle(display: WinitOwnedDisplayHandle)"),
            "{wgpu}\nunsupported: {unsupported}"
        );
    }

    #[test]
    fn c_exports_emit_destroy_for_borrowed_enum_payloads_in_the_borrower() {
        let mut items = BTreeMap::new();
        items.insert("raw_window_handle".to_string(), vec![
            opaque_struct("WaylandDisplayHandle", "raw_window_handle"),
            opaque_struct("XlibDisplayHandle", "raw_window_handle"),
            opaque_struct("WaylandWindowHandle", "raw_window_handle"),
            value_enum("RawDisplayHandle", "raw_window_handle", vec![
                ("Wayland", vec![named(&["raw_window_handle", "WaylandDisplayHandle"])]),
                ("Xlib", vec![named(&["raw_window_handle", "XlibDisplayHandle"])]),
            ]),
            value_enum("RawWindowHandle", "raw_window_handle", vec![
                ("Wayland", vec![named(&["raw_window_handle", "WaylandWindowHandle"])]),
            ]),
        ]);
        items.insert("wgpu".to_string(), vec![
            opaque_struct("Surface", "wgpu"),
            value_enum("SurfaceTargetUnsafe", "wgpu", vec![
                ("RawHandle", vec![
                    RnxTy::Option(Box::new(named(&["raw_window_handle", "RawDisplayHandle"]))),
                    named(&["raw_window_handle", "RawWindowHandle"]),
                ]),
            ]),
            function(
                "create_surface_unsafe",
                vec![("target".to_string(), named(&["wgpu", "SurfaceTargetUnsafe"]))],
                Some(named(&["wgpu", "Surface"])),
            ),
        ]);
        let (source, _, _) = c_exports(&items, &BTreeMap::new(), &BTreeMap::new(), None);
        assert!(
            source.contains("fn rnx_wgpu_RawWindowHandleWaylandDisplayHandle_destroy"),
            "{source}"
        );
        assert!(
            source.contains("fn rnx_wgpu_RawWindowHandleWaylandWindowHandle_destroy"),
            "{source}"
        );
        assert!(source.contains("fn rnx_wgpu_create_surface_unsafe"), "{source}");
    }
}
