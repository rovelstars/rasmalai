use crate::checksum::Sha256;
use crate::config::ConfigValue;
use crate::deplock::rnx_string;
use crate::project::{DependencySpec, OpaqueConstructors, OpaqueMethods, ProjectConfig, RustSource};
use crate::rustdep::bridge::{self, BridgeInputs, BridgeProfile, LtoMode};
use crate::rustdep::toolchain::{self, ToolchainInfo};
use diagnostics::{Code, Diagnostic};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::process::Command;

pub const BRIDGE_ABI_VERSION: u32 = 9;
/// Stamps generated-wrapper cache keys. Bump whenever generator output
/// changes without an ABI change so stale cached wrappers are not reused.
pub const GENERATION_SEQUENCE: u32 = 209;
pub const RUST_GRAPH_VERSION: u32 = 1;
pub const BRIDGE_CRATE_NAME: &str = "rnx_rust_bridge";

pub const OPAQUE_CONSTRUCTORS_KEY: &str = "@opaqueConstructors";
pub const OPAQUE_METHODS_KEY: &str = "@opaqueMethods";
pub const BITFLAGS_KEY: &str = "@bitflags";
pub const EXTERNAL_VALUES_KEY: &str = "@externalValues";
pub const MONOMORPHS_KEY: &str = "@monomorphs";

fn push_encoded_field(out: &mut String, field: &str) {
    out.push_str(&format!("{}:{field}", field.len()));
}

fn take_encoded_field<'a>(text: &'a str, cursor: &mut usize) -> Option<&'a str> {
    let start = *cursor;
    while text.as_bytes().get(*cursor).is_some_and(u8::is_ascii_digit) {
        *cursor += 1;
    }
    if start == *cursor || text.as_bytes().get(*cursor) != Some(&b':') {
        return None;
    }
    let len: usize = text[start..*cursor].parse().ok()?;
    *cursor += 1;
    let end = cursor.checked_add(len)?;
    let field = text.get(*cursor..end)?;
    *cursor = end;
    Some(field)
}

pub fn encode_opaque_constructors(constructors: &OpaqueConstructors) -> String {
    let mut out = String::new();
    for (type_name, methods) in constructors {
        push_encoded_field(&mut out, type_name);
        push_encoded_field(&mut out, &methods.len().to_string());
        for (name, signature) in methods {
            push_encoded_field(&mut out, name);
            push_encoded_field(&mut out, signature);
        }
    }
    out
}

pub fn decode_opaque_constructors(text: &str) -> OpaqueConstructors {
    let mut out = BTreeMap::new();
    let mut cursor = 0;
    while cursor < text.len() {
        let Some(type_name) = take_encoded_field(text, &mut cursor) else { break };
        let Some(count) = take_encoded_field(text, &mut cursor)
            .and_then(|value| value.parse::<usize>().ok())
        else { break };
        let methods = out.entry(type_name.to_string()).or_insert_with(BTreeMap::new);
        for _ in 0..count {
            let Some(name) = take_encoded_field(text, &mut cursor) else { break };
            let Some(signature) = take_encoded_field(text, &mut cursor) else { break };
            methods.insert(name.to_string(), signature.to_string());
        }
    }
    out
}

pub fn encode_opaque_methods(methods: &OpaqueMethods) -> String {
    let mut out = String::new();
    for (type_name, entries) in methods {
        push_encoded_field(&mut out, type_name);
        push_encoded_field(&mut out, &entries.len().to_string());
        for (name, signature) in entries {
            push_encoded_field(&mut out, name);
            push_encoded_field(&mut out, signature);
        }
    }
    out
}

pub fn decode_opaque_methods(text: &str) -> OpaqueMethods {
    decode_opaque_constructors(text)
}

pub(crate) fn canonical_lock_digest(_key: &str, lock_bytes: &[u8]) -> String {
    let text = String::from_utf8_lossy(lock_bytes);
    let mut canonical = String::with_capacity(text.len());
    let mut blocks = text.split("[[package]]");
    canonical.push_str(blocks.next().unwrap_or(""));
    for block in blocks {
        let name = block
            .lines()
            .find_map(|line| line.trim().strip_prefix("name = "))
            .map(|value| value.trim().trim_matches('"'))
            .unwrap_or_default();
        let is_bridge_root = name.starts_with("rnx_bridge_")
            && name
                .strip_prefix("rnx_bridge_")
                .is_some_and(|key| key.len() >= 16 && key.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)));
        if !is_bridge_root {
            canonical.push_str("[[package]]");
            canonical.push_str(block);
        }
    }
    format!("sha256:{}", Sha256::hexdigest(canonical.as_bytes()))
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RustGraphRequest {
    pub name: String,
    pub cargo_name: String,
    pub root: PathBuf,
    pub source: RustSource,
    pub version: Option<String>,
    pub features: Vec<String>,
    pub default_features: bool,
    pub async_promise: bool,
    pub main_class: Option<String>,
    pub opaque_paths: BTreeMap<String, String>,
}

fn parse_monomorphs(text: &str) -> BTreeMap<String, Vec<String>> {
    let mut out = BTreeMap::new();
    for spec in text.split(';') {
        let spec = spec.trim();
        if spec.is_empty() {
            continue;
        }
        let Some((name, args)) = spec.split_once('<') else { continue; };
        let args = args.trim_end_matches('>');
        let types: Vec<String> = args.split(',').map(|arg| arg.trim().to_string()).filter(|arg| !arg.is_empty()).collect();
        if !types.is_empty() {
            out.insert(name.trim().to_string(), types);
        }
    }
    out
}

impl RustGraphRequest {
    pub fn opaque_constructors(&self) -> OpaqueConstructors {
        self.opaque_paths
            .get(OPAQUE_CONSTRUCTORS_KEY)
            .map(|text| decode_opaque_constructors(text))
            .unwrap_or_default()
    }

    pub fn opaque_methods(&self) -> OpaqueMethods {
        self.opaque_paths
            .get(OPAQUE_METHODS_KEY)
            .map(|text| decode_opaque_methods(text))
            .unwrap_or_default()
    }

    pub fn bitflags(&self) -> BTreeSet<String> {
        self.opaque_paths
            .get(BITFLAGS_KEY)
            .map(|text| text.split(',').filter(|name| !name.is_empty()).map(str::to_string).collect())
            .unwrap_or_default()
    }

    pub fn external_values(&self) -> BTreeSet<String> {
        self.opaque_paths
            .get(EXTERNAL_VALUES_KEY)
            .map(|text| text.split(',').filter(|name| !name.is_empty()).map(str::to_string).collect())
            .unwrap_or_default()
    }

    pub fn monomorphs(&self) -> BTreeMap<String, Vec<String>> {
        self.opaque_paths
            .get(MONOMORPHS_KEY)
            .map(|text| parse_monomorphs(text))
            .unwrap_or_default()
    }

    pub fn descriptor(&self) -> String {
        let mut s = format!("{}@{}", self.cargo_name, self.source.describe());
        if let Some(version) = &self.version {
            s.push_str(&format!(":{version}"));
        }
        s.push_str(&format!(":{}", self.features.join(",")));
        s.push_str(if self.default_features { ":default" } else { ":no-default" });
        s.push_str(if self.async_promise { ":promise" } else { ":block" });
        if let Some(main_class) = &self.main_class {
            s.push_str(&format!(":main={main_class}"));
        }
        for (name, path) in &self.opaque_paths {
            if name == OPAQUE_CONSTRUCTORS_KEY || name == OPAQUE_METHODS_KEY || name == BITFLAGS_KEY || name == EXTERNAL_VALUES_KEY || name == MONOMORPHS_KEY {
                continue;
            }
            s.push_str(&format!(":opaque[{name}]={path}"));
        }
        for (type_name, methods) in self.opaque_constructors() {
            for (name, signature) in methods {
                s.push_str(&format!(":ctor[{type_name}.{name}]={signature}"));
            }
        }
        for (type_name, methods) in self.opaque_methods() {
            for (name, signature) in methods {
                s.push_str(&format!(":method[{type_name}.{name}]={signature}"));
            }
        }
        for key in [BITFLAGS_KEY, EXTERNAL_VALUES_KEY, MONOMORPHS_KEY] {
            if let Some(value) = self.opaque_paths.get(key) {
                s.push_str(&format!(":{key}={value}"));
            }
        }
        s
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RustPackage {
    pub name: String,
    pub version: String,
    pub source: String,
    pub checksum: Option<String>,
    pub features: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RustGraph {
    pub version: u32,
    pub packages: Vec<RustPackage>,
    pub cargo_lock_digest: String,
    pub rustc_version: String,
    pub llvm_version: String,
    pub bridge_abi: u32,
    pub artifact_digest: Option<String>,
    pub surface_digests: BTreeMap<String, String>,
}

impl Default for RustGraph {
    fn default() -> Self {
        RustGraph {
            version: RUST_GRAPH_VERSION,
            packages: Vec::new(),
            cargo_lock_digest: String::new(),
            rustc_version: String::new(),
            llvm_version: String::new(),
            bridge_abi: BRIDGE_ABI_VERSION,
            artifact_digest: None,
            surface_digests: BTreeMap::new(),
        }
    }
}

pub fn requests_from_configs(configs: &[(&Path, &ProjectConfig)]) -> Vec<RustGraphRequest> {
    let mut out: Vec<RustGraphRequest> = configs
        .iter()
        .flat_map(|(root, config)| requests_from_config(config, root))
        .collect();
    out.sort_by(|a, b| a.name.cmp(&b.name));
    let mut seen: std::collections::BTreeSet<String> = std::collections::BTreeSet::new();
    out.retain(|request| seen.insert(format!("{}:{}", request.name, request.descriptor())));
    out
}

pub fn requests_from_config(config: &ProjectConfig, root: &Path) -> Vec<RustGraphRequest> {
    let mut out: Vec<RustGraphRequest> = config
        .dependencies
        .iter()
        .filter_map(|(name, spec)| match spec {
            DependencySpec::Rust { package, source, version, features, default_features, async_promise, main_class, opaque_paths, opaque_constructors, opaque_methods, .. } => {
                let mut paths = opaque_paths.clone();
                if !opaque_constructors.is_empty() {
                    paths.insert(
                        OPAQUE_CONSTRUCTORS_KEY.to_string(),
                        encode_opaque_constructors(opaque_constructors),
                    );
                }
                if !opaque_methods.is_empty() {
                    paths.insert(
                        OPAQUE_METHODS_KEY.to_string(),
                        encode_opaque_methods(opaque_methods),
                    );
                }
                Some(RustGraphRequest {
                    name: name.clone(),
                    cargo_name: package.clone().unwrap_or_else(|| name.clone()),
                    root: root.to_path_buf(),
                    source: source.clone(),
                    version: version.clone(),
                    features: features.clone(),
                    default_features: *default_features,
                    async_promise: *async_promise,
                    main_class: main_class.clone(),
                    opaque_paths: paths,
                })
            }
            _ => None,
        })
        .collect();
    out.sort_by(|a, b| a.name.cmp(&b.name));
    if let Some(shim) = crate::rustdep::shim::load_shims_lenient(root, config) {
        merge_shim_imports(&mut out, &shim);
    }
    out
}

fn merge_shim_imports(requests: &mut [RustGraphRequest], shim: &crate::rustdep::shim::ShimFile) {
    use crate::rustdep::shim::ShimImport;
    let request_names: Vec<String> = requests
        .iter()
        .flat_map(|request| {
            [
                request.name.replace('-', "_"),
                request.cargo_name.replace('-', "_"),
            ]
        })
        .collect();
    for import in &shim.imports {
        let owner = import.owner_crate().replace('-', "_");
        let Some(request) = requests.iter_mut().find(|request| {
            request.name.replace('-', "_") == owner || request.cargo_name.replace('-', "_") == owner
        }) else {
            continue;
        };
        match import {
            ShimImport::Type { path, name, local, .. } => {
                let trimmed = path.strip_prefix("crate::").unwrap_or(path);
                let mut segments: Vec<&str> = trimmed.split("::").collect();
                let defining = if segments.len() > 1
                    && request_names.contains(&segments[1].replace('-', "_"))
                {
                    segments.drain(1..).collect::<Vec<_>>().join("::")
                } else {
                    trimmed.to_string()
                };
                request
                    .opaque_paths
                    .entry(local.clone())
                    .or_insert_with(|| format!("crate::{defining}::{name}"));
            }
            ShimImport::Fn { sig, .. } => {
                let Some((owner_type, method)) = sig.alias.as_deref().and_then(|a| a.split_once('.')) else {
                    continue;
                };
                if sig.receiver.is_some()
                    || (sig.template.is_some() && shim_ctor_signature(sig, owner_type).is_none())
                {
                    let Some(signature) = shim_method_signature(sig, owner_type) else {
                        continue;
                    };
                    let mut methods = request.opaque_methods();
                    methods
                        .entry(owner_type.to_string())
                        .or_default()
                        .entry(method.to_string())
                        .or_insert(signature);
                    request.opaque_paths.insert(
                        OPAQUE_METHODS_KEY.to_string(),
                        encode_opaque_methods(&methods),
                    );
                    continue;
                }
                let Some(signature) = shim_ctor_signature(sig, owner_type) else {
                    continue;
                };
                let mut constructors = request.opaque_constructors();
                constructors
                    .entry(owner_type.to_string())
                    .or_default()
                    .entry(method.to_string())
                    .or_insert(signature);
                request.opaque_paths.insert(
                    OPAQUE_CONSTRUCTORS_KEY.to_string(),
                    encode_opaque_constructors(&constructors),
                );
            }
            ShimImport::ExportAll { .. } => {}
        }
    }
}

fn shim_param_rust(param: &crate::ast::Param) -> Option<String> {
    let ty = param.ty.as_ref()?;
    let mapped = crate::rustdep::shim::type_to_rust(ty);
    let mapped = match mapped.as_str() {
        "String" => "str".to_string(),
        "UInt8View" => "&[u8]".to_string(),
        other => other.to_string(),
    };
    if mapped.starts_with('&') || param.by_mut {
        if param.by_mut && !mapped.starts_with("&mut ") {
            return Some(format!("&mut {}", mapped.trim_start_matches('&')));
        }
        return Some(mapped);
    }
    if param.by_ref {
        return Some(format!("&{mapped}"));
    }
    Some(mapped)
}

fn shim_method_signature(sig: &crate::ast::NativeFnSig, owner_type: &str) -> Option<String> {
    let mut parts = Vec::new();
    if let Some(receiver) = &sig.receiver {
        parts.push(receiver.to_string());
    }
    for param in &sig.params {
        parts.push(format!("{}: {}", param.name, shim_param_rust(param)?));
    }
    let head = format!("fn({})", parts.join(", "));
    let tail = match &sig.ret {
        None => String::new(),
        Some(ty) => {
            let last = &**ty.path.last()?;
            let mapped = if !ty.nullable && ty.args.is_empty() && last == owner_type {
                owner_type.to_string()
            } else {
                crate::rustdep::shim::type_to_rust(ty)
            };
            if mapped == "()" {
                String::new()
            } else {
                format!(" -> {mapped}")
            }
        }
    };
    let mut out = format!("{head}{tail}");
    if let Some(template) = &sig.template {
        out.push_str(&format!(" = {template}"));
    }
    Some(out)
}

fn shim_ctor_signature(sig: &crate::ast::NativeFnSig, owner_type: &str) -> Option<String> {
    let mut params = Vec::new();
    for param in &sig.params {
        params.push(format!("{}: {}", param.name, shim_param_rust(param)?));
    }
    let ret = sig.ret.as_ref()?;
    let last = &**ret.path.last()?;
    let result = if !ret.nullable && ret.args.is_empty() && last == owner_type {
        "Self"
    } else if ret.nullable && ret.args.is_empty() && last == owner_type {
        "Option<Self>"
    } else if last == "Result" && ret.args.first().and_then(|a| a.path.last()).is_some_and(|n| &**n == owner_type) {
        "Result<Self>"
    } else {
        return None;
    };
    let mut out = format!("fn({}) -> {result}", params.join(", "));
    if let Some(template) = &sig.template {
        out.push_str(&format!(" = {template}"));
    }
    Some(out)
}

fn cargo_args(requests: &[RustGraphRequest], toolchain: &ToolchainInfo) -> BridgeInputs {
    BridgeInputs {
        requests: requests.to_vec(),
        rustc_version: toolchain.rustc.clone(),
        llvm_version: toolchain.llvm.clone(),
        host: toolchain.host.clone(),
        profile: BridgeProfile::Dev,
        lto: LtoMode::Off,
        used_symbols: Vec::new(),
        native_trace: false,
        jobs: 0,
    }
}

pub fn resolve_rust_graph(
    root: &Path,
    config: &ProjectConfig,
    toolchain: &ToolchainInfo,
) -> Result<Option<RustGraph>, Diagnostic> {
    resolve_rust_graph_with_requests(root, requests_from_config(config, root), toolchain)
}

pub fn resolve_rust_graph_with_requests(
    root: &Path,
    requests: Vec<RustGraphRequest>,
    toolchain: &ToolchainInfo,
) -> Result<Option<RustGraph>, Diagnostic> {
    if requests.is_empty() {
        return Ok(None);
    }
    let lock_started = std::time::Instant::now();
    let timing = std::env::var_os("RNX_TIMING").is_some();
    let inputs = cargo_args(&requests, toolchain);
    let key = bridge::bridge_cache_key(&inputs);
    crate::cache_gc::lease_keys(&[key.clone(), bridge::bridge_package_key(&inputs)]);
    let bridge_started = std::time::Instant::now();
    let files = bridge::generate_bridge(root, &key, &inputs).map_err(|e| {
        Diagnostic::new(Code::E108, format!("cannot generate Rust bridge: {e}"))
    })?;
    if timing {
        eprintln!("[rnx-timing] lock bridge-generate: {:.3}s", bridge_started.elapsed().as_secs_f64());
    }
    let metadata_started = std::time::Instant::now();
    let output = Command::new(&toolchain.cargo_path)
        .arg("metadata")
        .arg("--format-version")
        .arg("1")
        .arg("--manifest-path")
        .arg(&files.manifest_path)
        .output()
        .map_err(|e| Diagnostic::new(Code::E108, format!("cannot run cargo metadata: {e}")))?;
    if !output.status.success() {
        let err = String::from_utf8_lossy(&output.stderr).trim().to_string();
        return Err(Diagnostic::new(
            Code::E108,
            format!("cargo could not resolve rust dependencies: {}", if err.is_empty() { "non-zero exit status" } else { &err }),
        )
        .with_hint("check the `rust:` declarations in Project.config"));
    }
    if timing {
        eprintln!("[rnx-timing] lock cargo-metadata: {:.3}s", metadata_started.elapsed().as_secs_f64());
    }
    let metadata_parse_started = std::time::Instant::now();
    let meta: serde_json::Value = serde_json::from_slice(&output.stdout)
        .map_err(|e| Diagnostic::new(Code::E108, format!("cannot parse cargo metadata: {e}")))?;
    let mut msrv: Option<String> = None;
    let mut packages: Vec<RustPackage> = Vec::new();
    let mut features_by_id: std::collections::BTreeMap<String, Vec<String>> = std::collections::BTreeMap::new();
    if let Some(nodes) = meta.get("resolve").and_then(|r| r.get("nodes")).and_then(|n| n.as_array()) {
        for node in nodes {
            let Some(id) = node.get("id").and_then(|v| v.as_str()) else {
                continue;
            };
            let mut features: Vec<String> = node
                .get("features")
                .and_then(|v| v.as_array())
                .into_iter()
                .flatten()
                .filter_map(|v| v.as_str().map(str::to_string))
                .collect();
            features.sort();
            features.dedup();
            features_by_id.insert(id.to_string(), features);
        }
    }
    if let Some(items) = meta.get("packages").and_then(|v| v.as_array()) {
        for item in items {
            let name = item.get("name").and_then(|v| v.as_str()).unwrap_or("");
            if name.starts_with("rnx_bridge_") {
                continue;
            }
            let version = item.get("version").and_then(|v| v.as_str()).unwrap_or("");
            if version.is_empty() {
                continue;
            }
            if let Some(rust_version) = item.get("rust_version").and_then(|v| v.as_str()) {
                let better = msrv.as_deref().is_none_or(|old| {
                    toolchain::version_key(rust_version) > toolchain::version_key(old)
                });
                if better {
                    msrv = Some(rust_version.to_string());
                }
            }
            let mut source = item.get("source").and_then(|v| v.as_str()).unwrap_or("path").to_string();
            if let Some(request) = requests.iter().find(|request| request.cargo_name == name) {
                if let RustSource::Path { path } = &request.source {
                    source = format!("path:{}", path.display());
                }
            }
            let checksum = item.get("checksum").and_then(|v| v.as_str()).map(str::to_string);
            let id = item.get("id").and_then(|v| v.as_str()).unwrap_or("");
            let features = features_by_id.get(id).cloned().unwrap_or_default();
            packages.push(RustPackage { name: name.to_string(), version: version.to_string(), source, checksum, features });
        }
    }
    if packages.is_empty() {
        return Err(Diagnostic::new(
            Code::E108,
            "cargo metadata resolved no packages for the declared `rust:` dependencies",
        ));
    }
    toolchain::check_msrv(msrv.as_deref(), &toolchain.rustc)
        .map_err(|e| Diagnostic::new(Code::E108, e))?;
    if timing {
        eprintln!("[rnx-timing] lock cargo-metadata-parse: {:.3}s", metadata_parse_started.elapsed().as_secs_f64());
    }
    let (doc_items, doc_traits, defaults, dropped_by_module) = crate::rustdep::rustdoc::generate_rustdoc_json(root, &key, &inputs, &files, toolchain)?;
    {
        let mut owners = std::collections::BTreeSet::new();
        for request in &requests {
            owners.insert(request.name.replace('-', "_"));
            owners.insert(request.cargo_name.replace('-', "_"));
        }
        let mut roots: Vec<std::path::PathBuf> = Vec::new();
        for request in &requests {
            if !roots.contains(&request.root) {
                roots.push(request.root.clone());
            }
        }
        for req_root in &roots {
            let Ok(Some(cfg)) = crate::project::ProjectConfig::load_from_dir(req_root) else {
                continue;
            };
            if let Some(shim) = crate::rustdep::shim::load_shims(req_root, &cfg)? {
                crate::rustdep::shim::validate_against_rustdoc(&shim, &doc_items, &owners)?;
            }
        }
    }
    if timing {
        eprintln!("[rnx-timing] lock rustdoc: {:.3}s", lock_started.elapsed().as_secs_f64());
    }
    let opaque_paths: std::collections::BTreeMap<String, String> = inputs
        .opaque_paths_by_module()
        .into_values()
        .flatten()
        .collect();
    let infer_started = std::time::Instant::now();
    let monomorphs = crate::rustdep::infer::infer_monomorphs(&defaults, &doc_items);
    if timing {
        eprintln!("[rnx-timing] lock infer_monomorphs: {:.3}s", infer_started.elapsed().as_secs_f64());
    }
    let infer_sources_started = std::time::Instant::now();
    let source_tree = crate::rustdep::infer::parse_rnx_source_tree(root);
    let check_started = std::time::Instant::now();
    if let Some(diagnostic) = crate::rustdep::infer::check_call_site_bindings_with_opaques_tree(
        &source_tree,
        &doc_items,
        &opaque_paths,
    )
    .into_iter()
    .next()
    {
        return Err(diagnostic);
    }
    if timing {
        eprintln!("[rnx-timing] lock check_call_sites: {:.3}s", check_started.elapsed().as_secs_f64());
    }
    let monomorphs = crate::rustdep::infer::infer_from_rnx_sources_with_opaques_tree(
        root,
        source_tree,
        &doc_items,
        monomorphs,
        &opaque_paths,
    );
    if timing {
        eprintln!("[rnx-timing] lock infer_from_sources: {:.3}s", infer_sources_started.elapsed().as_secs_f64());
    }
    let surfaces_started = std::time::Instant::now();
    let surface_digests = crate::rustdep::surface::generate_surfaces(&key, &doc_items, &doc_traits, &inputs)?;
    if timing {
        eprintln!("[rnx-timing] lock surfaces: {:.3}s", surfaces_started.elapsed().as_secs_f64());
    }
    let layout_started = std::time::Instant::now();
    let externals = inputs.opaque_paths_by_module();
    let constructors = inputs.opaque_constructors_by_module();
    let methods = inputs.opaque_methods_by_module();
    let media_modules = crate::rustdep::rustdoc::declared_media_modules(&inputs.requests);
    let module_crates: std::collections::BTreeMap<String, String> = inputs
        .requests
        .iter()
        .map(|request| (request.name.clone(), request.cargo_name.replace('-', "_")))
        .collect();
    crate::rustdep::build_layout::ensure_layout_with_lowering_fn(
        root,
        &key,
        &surface_digests,
        &monomorphs,
        &inputs,
        &doc_items,
        &doc_traits,
        &dropped_by_module,
        "filtered-full",
        || {
            let mut lowering = crate::rustdep::rustdoc::lower_bridge_workspace(
                &doc_items,
                &doc_traits,
                &monomorphs,
                inputs.async_promise(),
                inputs.native_trace_enabled(),
                inputs.main_class(),
                &externals,
                &constructors,
                &methods,
                &media_modules,
                &module_crates,
                inputs.effective_jobs(),
            );
            let (survivor_symbols, _) = crate::rustdep::rustdoc::c_export_symbols_from_lowering(
                &lowering,
                &doc_items,
                &doc_traits,
                None,
            );
            let survivor_symbols: std::collections::BTreeSet<String> = survivor_symbols.into_iter().collect();
            crate::rustdep::rustdoc::filter_lowering_exports(&mut lowering, &survivor_symbols);
            lowering
        },
    )?;
    if timing {
        eprintln!("[rnx-timing] lock layout: {:.3}s", layout_started.elapsed().as_secs_f64());
        eprintln!("[rnx-timing] lock total: {:.3}s", lock_started.elapsed().as_secs_f64());
    }
    packages.sort_by(|a, b| a.name.cmp(&b.name).then(a.version.cmp(&b.version)));
    let lock_path = files.dir.join("Cargo.lock");
    let lock_bytes = std::fs::read(&lock_path).map_err(|e| {
        Diagnostic::new(Code::E108, format!("cannot read generated Cargo.lock: {e}"))
    })?;
    Ok(Some(RustGraph {
        version: RUST_GRAPH_VERSION,
        packages,
        cargo_lock_digest: canonical_lock_digest(&key, &lock_bytes),
        rustc_version: toolchain.rustc.clone(),
        llvm_version: toolchain.llvm.clone(),
        bridge_abi: BRIDGE_ABI_VERSION,
        artifact_digest: None,
        surface_digests,
    }))
}

pub fn verify_rust_graph(config: &ProjectConfig, root: &Path, lock: Option<&RustGraph>) -> Result<(), Diagnostic> {
    let requests = requests_from_config(config, root);
    if requests.is_empty() {
        return Ok(());
    }
    let Some(graph) = lock else {
        return Err(Diagnostic::new(
            Code::E108,
            "Project.deplock has no Rust graph for the declared `rust:` dependencies, run 'rnx lock'",
        ));
    };
    if graph.version != RUST_GRAPH_VERSION || graph.bridge_abi != BRIDGE_ABI_VERSION {
        return Err(Diagnostic::new(
            Code::E108,
            format!("unsupported Rust graph version {} / ABI {}, run 'rnx lock'", graph.version, graph.bridge_abi),
        ));
    }
    if let Some(digest) = graph.artifact_digest.as_deref()
        && !crate::oci::is_artifact_digest(digest)
    {
        return Err(Diagnostic::new(
            Code::E108,
            format!(
                "rust.artifactDigest in Project.deplock must be `sha256:<64 hex>`, got `{digest}`"
            ),
        ));
    }
    let mut by_name: std::collections::BTreeMap<&str, &RustPackage> = std::collections::BTreeMap::new();
    for package in &graph.packages {
        by_name.entry(&package.name).or_insert(package);
    }
    for request in &requests {
        let Some(package) = by_name.get(request.cargo_name.as_str()) else {
            return Err(Diagnostic::new(
                Code::E108,
                format!("rust dependency `{}` is missing from Project.deplock, run 'rnx lock'", request.name),
            ));
        };
        if let Some(want) = &request.version
            && !package.version_matches(want)
        {
            return Err(Diagnostic::new(
                Code::E108,
                format!("rust dependency `{}` version changed (Project.deplock has {}, project requests {want}), run 'rnx lock'", request.name, package.version),
            ));
        }
        if let RustSource::Path { path } = &request.source {
            let want = format!("path:{}", path.display());
            if package.source != want {
                return Err(Diagnostic::new(
                    Code::E108,
                    format!("rust dependency `{}` path changed (Project.deplock has {}, project requests {want}), run 'rnx lock'", request.name, package.source),
                ));
            }
        }
        for feature in &request.features {
            if !package.features.iter().any(|f| f == feature) {
                return Err(Diagnostic::new(
                    Code::E108,
                    format!("rust dependency `{}` lost feature `{feature}` in Project.deplock, run 'rnx lock'", request.name),
                ));
            }
        }
    }
    Ok(())
}

impl RustPackage {
    fn version_matches(&self, request: &str) -> bool {
        let request = request.trim();
        let (prefix, rest) = match request.chars().next() {
            Some('^' | '~') => (&request[..1], &request[1..]),
            Some('=') => ("", &request[1..]),
            _ if request.chars().all(|c| c.is_ascii_digit() || c == '.') => ("^", request),
            _ => ("", request),
        };
        let (core, pre) = match rest.trim().split_once('-') {
            Some((core, pre)) => (core, format!("-{pre}")),
            None => (rest.trim(), String::new()),
        };
        if !core.chars().all(|c| c.is_ascii_digit() || c == '.') || core.is_empty() {
            return crate::fetch::engine_satisfied(request, &self.version);
        }
        let mut parts: Vec<&str> = core.split('.').filter(|p| !p.is_empty()).collect();
        while parts.len() < 3 {
            parts.push("0");
        }
        let range = format!("{prefix}{}{pre}", parts.join("."));
        crate::fetch::engine_satisfied(&range, &self.version)
    }
}

pub fn rust_graph_to_rnx(graph: &RustGraph) -> String {
    let mut out = String::from("    rust: {\n");
    out.push_str(&format!("        version: {},\n", graph.version));
    out.push_str("        packages: [");
    if graph.packages.is_empty() {
        out.push_str("],\n");
    } else {
        out.push('\n');
        for (i, package) in graph.packages.iter().enumerate() {
            out.push_str("            {\n");
            out.push_str(&format!("                name: {},\n", rnx_string(&package.name)));
            out.push_str(&format!("                version: {},\n", rnx_string(&package.version)));
            out.push_str(&format!("                source: {},\n", rnx_string(&package.source)));
            if let Some(checksum) = &package.checksum {
                out.push_str(&format!("                checksum: {},\n", rnx_string(checksum)));
            }
            let features: Vec<String> = package.features.iter().map(|f| rnx_string(f)).collect();
            out.push_str(&format!("                features: [{}]\n", features.join(", ")));
            out.push_str("            }");
            if i + 1 < graph.packages.len() {
                out.push(',');
            }
            out.push('\n');
        }
        out.push_str("        ],\n");
    }
    out.push_str(&format!("        cargoLockDigest: {},\n", rnx_string(&graph.cargo_lock_digest)));
    out.push_str(&format!("        rustcVersion: {},\n", rnx_string(&graph.rustc_version)));
    out.push_str(&format!("        llvmVersion: {},\n", rnx_string(&graph.llvm_version)));
    out.push_str(&format!("        bridgeAbi: {},\n", graph.bridge_abi));
    if let Some(digest) = &graph.artifact_digest {
        out.push_str(&format!("        artifactDigest: {},\n", rnx_string(digest)));
    }
    if !graph.surface_digests.is_empty() {
        out.push_str("        surfaceDigests: {\n");
        for (module, digest) in &graph.surface_digests {
            out.push_str(&format!("            {}: {},\n", rnx_string(module), rnx_string(digest)));
        }
        out.push_str("        },\n");
    }
    out.push_str("    },\n");
    out
}

pub fn parse_rust_graph(value: &ConfigValue) -> Result<RustGraph, String> {
    let ConfigValue::Object(_) = value else {
        return Err("field `rust` must be an object".to_string());
    };
    let get_str = |key: &str| -> Result<String, String> {
        match value.get(key) {
            Some(ConfigValue::String(s)) => Ok(s.clone()),
            Some(_) => Err(format!("rust graph field `{key}` must be a string")),
            None => Err(format!("rust graph missing field `{key}`")),
        }
    };
    let version = match value.get("version") {
        Some(ConfigValue::Int(v)) if *v >= 0 => *v as u32,
        Some(_) => return Err("rust graph field `version` must be a non-negative integer".to_string()),
        None => RUST_GRAPH_VERSION,
    };
    let bridge_abi = match value.get("bridgeAbi") {
        Some(ConfigValue::Int(v)) if *v >= 0 => *v as u32,
        Some(_) => return Err("rust graph field `bridgeAbi` must be a non-negative integer".to_string()),
        None => BRIDGE_ABI_VERSION,
    };
    let mut packages = Vec::new();
    match value.get("packages") {
        Some(ConfigValue::Array(items)) => {
            for item in items {
                let ConfigValue::Object(_) = item else {
                    return Err("rust graph package must be an object".to_string());
                };
                let str_field = |key: &str| -> Result<String, String> {
                    match item.get(key) {
                        Some(ConfigValue::String(s)) => Ok(s.clone()),
                        Some(_) => Err(format!("rust graph package field `{key}` must be a string")),
                        None => Err(format!("rust graph package missing field `{key}`")),
                    }
                };
                let features = match item.get("features") {
                    Some(ConfigValue::Array(items)) => items
                        .iter()
                        .map(|v| match v {
                            ConfigValue::String(s) => Ok(s.clone()),
                            _ => Err("rust graph package features must be strings".to_string()),
                        })
                        .collect::<Result<Vec<_>, _>>()?,
                    Some(_) => return Err("rust graph package field `features` must be an array".to_string()),
                    None => Vec::new(),
                };
                let checksum = match item.get("checksum") {
                    Some(ConfigValue::String(s)) => Some(s.clone()),
                    Some(_) => return Err("rust graph package field `checksum` must be a string".to_string()),
                    None => None,
                };
                packages.push(RustPackage {
                    name: str_field("name")?,
                    version: str_field("version")?,
                    source: str_field("source")?,
                    checksum,
                    features,
                });
            }
        }
        Some(_) => return Err("rust graph field `packages` must be an array".to_string()),
        None => {}
    }
    let artifact_digest = match value.get("artifactDigest") {
        Some(ConfigValue::String(s)) => Some(s.clone()),
        Some(_) => return Err("rust graph field `artifactDigest` must be a string".to_string()),
        None => None,
    };
    let mut surface_digests = BTreeMap::new();
    match value.get("surfaceDigests") {
        Some(ConfigValue::Object(entries)) => {
            for (module, digest) in entries {
                let ConfigValue::String(digest) = digest else {
                    return Err("surface digest must be a string".to_string());
                };
                surface_digests.insert(module.clone(), digest.clone());
            }
        }
        Some(_) => return Err("rust graph field `surfaceDigests` must be an object".to_string()),
        None => {}
    }
    Ok(RustGraph {
        version,
        packages,
        cargo_lock_digest: get_str("cargoLockDigest")?,
        rustc_version: get_str("rustcVersion")?,
        llvm_version: get_str("llvmVersion")?,
        bridge_abi,
        artifact_digest,
        surface_digests,
    })
}

#[cfg(test)]
mod tests {
    use super::{canonical_lock_digest, parse_monomorphs, shim_ctor_signature, shim_method_signature};
    use crate::ast::{Decl, ImportClause};

    fn spec_from(src: &str) -> crate::ast::NativeFnSig {
        let module = crate::parser::Parser::parse_module(src).expect("shim src parses");
        for decl in module.decls.iter() {
            if let Decl::Import(d) = &decl.node {
                if let ImportClause::Named(specs) = &d.clause {
                    if let Some(spec) = specs.first() {
                        if let Some(sig) = &spec.native_fn {
                            return sig.clone();
                        }
                    }
                }
            }
        }
        panic!("no fn-spec in {src}");
    }

    #[test]
    fn declared_monomorphs_parse_into_type_tuples() {
        let parsed = parse_monomorphs("Size<f64>;EventLoop<(), ()>;");
        assert_eq!(parsed["Size"], vec!["f64"]);
        assert_eq!(parsed["EventLoop"], vec!["()", "()"]);
    }

    #[test]
    fn shim_method_signature_encodes_receiver_refs_and_template() {
        let sig = spec_from(
            "import { fn renderToTexture(&mut self, device: &Device, view: &TextureView, w: Int): Int as GRenderer.renderToTexture = \"\\{self}.render(\\{0}, \\{1}, \\{2})\" } from rust \"vello\"\n",
        );
        assert_eq!(
            shim_method_signature(&sig, "GRenderer").as_deref(),
            Some("fn(&mut self, device: &Device, view: &TextureView, w: i64) -> i64 = {self}.render({0}, {1}, {2})")
        );
    }

    #[test]
    fn shim_ctor_signature_encodes_bytes_param_and_template() {
        let sig = spec_from(
            "import { fn decodePng(data: UInt8View): GImageData? as GImageData.decodePng = \"decode(\\{0})\" } from rust \"vello::peniko\"\n",
        );
        assert_eq!(
            shim_ctor_signature(&sig, "GImageData").as_deref(),
            Some("fn(data: &[u8]) -> Option<Self> = decode({0})")
        );
    }

    #[test]
    fn shim_method_signature_without_template_is_signature_only() {
        let sig = spec_from(
            "import { fn streams(&self): FFStreamIter as FFInput.streams } from rust \"ffmpeg::format::context\"\n",
        );
        assert_eq!(
            shim_method_signature(&sig, "FFInput").as_deref(),
            Some("fn(&self) -> FFStreamIter")
        );
    }

    #[test]
    fn lock_digest_ignores_the_bridge_cache_key() {
        let lock = b"[[package]]\nname = \"rnx_bridge_aaaaaaaaaaaaaaaa\"\n";
        let other = b"[[package]]\nname = \"rnx_bridge_bbbbbbbbbbbbbbbb\"\n";
        assert_eq!(
            canonical_lock_digest("aaaaaaaaaaaaaaaa", lock),
            canonical_lock_digest("bbbbbbbbbbbbbbbb", other)
        );
    }

    #[test]
    fn lock_digest_matches_for_full_and_package_bridge_names() {
        let lock = b"[[package]]\nname = \"rnx_bridge_0123456789abcdef0123\"\nversion = \"0.0.0\"\n";
        let other = b"[[package]]\nname = \"rnx_bridge_ffffffffffffffffffff\"\nversion = \"0.0.0\"\n";
        assert_eq!(
            canonical_lock_digest("0123456789abcdef0123", lock),
            canonical_lock_digest("ffffffffffffffffffff", other)
        );
        let named = b"[[package]]\nname = \"rnx_bridge_explicit\"\n";
        assert_ne!(canonical_lock_digest("0123456789abcdef0123", lock), canonical_lock_digest("0123456789abcdef0123", named));
        let tagged_a = b"[[package]]\nname = \"rnx_bridge_0123456789abcdef0123\"\nversion = \"0.0.0-aaaaaaaaaaaaaaaaaaaa\"\n";
        let tagged_b = b"[[package]]\nname = \"rnx_bridge_0123456789abcdef0123\"\nversion = \"0.0.0-bbbbbbbbbbbbbbbbbbbb\"\n";
        let untagged = b"[[package]]\nname = \"rnx_bridge_0123456789abcdef0123\"\nversion = \"0.0.0\"\n";
        assert_eq!(
            canonical_lock_digest("0123456789abcdef0123", tagged_a),
            canonical_lock_digest("0123456789abcdef0123", tagged_b)
        );
        assert_eq!(
            canonical_lock_digest("0123456789abcdef0123", tagged_a),
            canonical_lock_digest("0123456789abcdef0123", untagged)
        );
    }

    #[test]
    fn lock_digest_ignores_bridge_root_dependency_list() {
        let lock = b"version = 4\n\n[[package]]\nname = \"rnx_bridge_0123456789abcdef0123\"\nversion = \"0.0.0-bbbbbbbbbbbbbbbbbbbb\"\ndependencies = [\n \"winit\",\n]\n\n[[package]]\nname = \"winit\"\nversion = \"0.30.0\"\n";
        let other = b"version = 4\n\n[[package]]\nname = \"rnx_bridge_0123456789abcdef0123\"\nversion = \"0.0.0-aaaaaaaaaaaaaaaaaaaa\"\ndependencies = [\n \"dpi\",\n \"wgpu-types\",\n \"winit\",\n]\n\n[[package]]\nname = \"winit\"\nversion = \"0.30.0\"\n";
        assert_eq!(
            canonical_lock_digest("0123456789abcdef0123", lock),
            canonical_lock_digest("0123456789abcdef0123", other)
        );
    }
}
