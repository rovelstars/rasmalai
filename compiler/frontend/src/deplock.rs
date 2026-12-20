use crate::capabilities::Capability;
use crate::checksum::{Sha256, compute_package_checksum, hex_of};
use crate::config::{ConfigValue, parse};
use crate::project::{PermissionDecl, ProjectConfig};
use crate::rustdep::graph::{self, RustGraph};
use diagnostics::{Code, Diagnostic};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;

pub const LOCK_VERSION: u32 = 4;
pub const LOCK_FILE: &str = "Project.deplock";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LockedPackage {
    pub name: String,
    pub alias: Option<String>,
    pub version: String,
    pub source: String,
    pub checksum: String,
    pub artifact_digest: Option<String>,
    pub license: Option<String>,
    pub link: Option<String>,
    pub dependencies: Vec<String>,
    pub tier: String,
    pub requires: Vec<String>,
    pub effective_requires: Vec<String>,
    pub dynamic_requires: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProjectDepLock {
    pub version: u32,
    pub grants: Vec<String>,
    pub grants_hash: Option<String>,
    pub packages: Vec<LockedPackage>,
    pub sysroots: BTreeMap<String, String>,
    pub rust: Option<RustGraph>,
}

fn lower_host_port(scope: &str) -> String {
    if let Some(rest) = scope.strip_prefix('[') {
        if let Some(end) = rest.find(']') {
            let host_end = end + 2;
            return format!("{}{}", scope[..host_end].to_ascii_lowercase(), &scope[host_end..]);
        }
        return scope.to_ascii_lowercase();
    }
    if let Some((host, port)) = scope.rsplit_once(':') {
        let port_ok = port == "*"
            || (!port.is_empty() && port.bytes().all(|b| b.is_ascii_digit()))
            || port.split_once('-').is_some_and(|(lo, hi)| {
                !lo.is_empty()
                    && !hi.is_empty()
                    && lo.bytes().all(|b| b.is_ascii_digit())
                    && hi.bytes().all(|b| b.is_ascii_digit())
            });
        if port_ok {
            return format!("{}:{port}", host.to_ascii_lowercase());
        }
    }
    scope.to_ascii_lowercase()
}

fn lower_url_scheme_host(scope: &str) -> String {
    if scope == "*" {
        return scope.to_string();
    }
    let Some((scheme, rest)) = scope.split_once("://") else {
        return scope.to_string();
    };
    let (hostport, path) = match rest.split_once('/') {
        Some((h, p)) => (h, Some(p)),
        None => (rest, None),
    };
    let (userinfo, host) = match hostport.rsplit_once('@') {
        Some((u, h)) => (Some(u), h),
        None => (None, hostport),
    };
    let mut out = format!("{}://", scheme.to_ascii_lowercase());
    if let Some(u) = userinfo {
        out.push_str(u);
        out.push('@');
    }
    out.push_str(&lower_host_port(host));
    if let Some(p) = path {
        out.push('/');
        out.push_str(p);
    }
    out
}

pub fn canonical_string(cap: &Capability) -> String {
    match cap {
        Capability::NetConnect(s) => format!("net:connect:{}", lower_host_port(s)),
        Capability::NetListen(s) => format!("net:listen:{}", lower_host_port(s)),
        Capability::NetHttp(s) => format!("net:http:{}", lower_url_scheme_host(s)),
        Capability::NetWs(s) => format!("net:ws:{}", lower_url_scheme_host(s)),
        _ => cap.to_string(),
    }
}

pub fn canonical_cap_str(s: &str) -> Result<String, Diagnostic> {
    Ok(canonical_string(&crate::security::parse_cap(s)?))
}

pub fn canonical_grants(permissions: Option<&[PermissionDecl]>) -> Result<BTreeSet<String>, Diagnostic> {
    canonical_grants_cached(permissions, &mut BTreeMap::new())
}

fn canonical_grants_cached(
    permissions: Option<&[PermissionDecl]>,
    cache: &mut BTreeMap<String, String>,
) -> Result<BTreeSet<String>, Diagnostic> {
    let mut out = BTreeSet::new();
    for decl in permissions.unwrap_or(&[]) {
        let canon = match cache.get(&decl.perm) {
            Some(hit) => hit.clone(),
            None => {
                let canon = canonical_string(&crate::security::parse_cap(&decl.perm)?);
                cache.insert(decl.perm.clone(), canon.clone());
                canon
            }
        };
        out.insert(canon);
    }
    Ok(out)
}

#[derive(Default)]
struct CanonCache {
    by_str: BTreeMap<String, String>,
    by_cap: BTreeMap<Capability, String>,
}

impl CanonCache {
    fn str_form(&mut self, s: &str) -> Result<String, Diagnostic> {
        if let Some(hit) = self.by_str.get(s) {
            return Ok(hit.clone());
        }
        let out = canonical_cap_str(s)?;
        self.by_str.insert(s.to_string(), out.clone());
        Ok(out)
    }

    fn cap_form(&mut self, cap: &Capability) -> String {
        if let Some(hit) = self.by_cap.get(cap) {
            return hit.clone();
        }
        let out = canonical_string(cap);
        self.by_cap.insert(cap.clone(), out.clone());
        out
    }
}

pub fn grants_hash_of(grants: &BTreeSet<String>) -> String {
    let mut h = Sha256::new();
    h.update(b"rnx-deplock-grants-v1\0");
    for s in grants {
        h.update(&(s.len() as u32).to_le_bytes());
        h.update(s.as_bytes());
    }
    format!("sha256:{}", hex_of(&h.finish()))
}

fn canonicalize_strs(
    items: &[String],
    cache: &mut CanonCache,
) -> Result<BTreeSet<String>, Diagnostic> {
    let mut out = BTreeSet::new();
    for s in items {
        out.insert(cache.str_form(s).map_err(|_| {
            Diagnostic::new(Code::E108, format!("malformed capability `{s}` in Project.deplock"))
        })?);
    }
    Ok(out)
}

pub fn stamp_grants(lock: &mut ProjectDepLock, config: &ProjectConfig) -> Result<(), Diagnostic> {
    let grants = canonical_grants(config.permissions.as_deref())?;
    lock.grants_hash = Some(grants_hash_of(&grants));
    lock.grants = grants.into_iter().collect();
    lock.version = LOCK_VERSION;
    Ok(())
}

fn workspace_grants(
    ws_root: &Path,
    members: &BTreeMap<String, (PathBuf, Arc<ProjectConfig>)>,
) -> Result<BTreeSet<String>, Diagnostic> {
    let mut out = BTreeSet::new();
    let mut cache: BTreeMap<String, String> = BTreeMap::new();
    if let Ok(Some(root_cfg)) = ProjectConfig::load_from_dir(ws_root) {
        out.extend(canonical_grants_cached(
            root_cfg.permissions.as_deref(),
            &mut cache,
        )?);
    }
    for (_, cfg) in members.values() {
        out.extend(canonical_grants_cached(cfg.permissions.as_deref(), &mut cache)?);
    }
    Ok(out)
}

fn stamp_grants_set(lock: &mut ProjectDepLock, grants: &BTreeSet<String>) {
    lock.grants_hash = Some(grants_hash_of(grants));
    lock.grants = grants.iter().cloned().collect();
    lock.version = LOCK_VERSION;
}

struct PkgNode {
    name: String,
    alias: Option<String>,
    version: String,
    source: String,
    checksum: String,
    artifact_digest: Option<String>,
    license: String,
    link: String,
    deps: Vec<(String, String)>,
    dir: PathBuf,
}

type TraceSidecar = BTreeMap<String, BTreeMap<String, Vec<crate::capabilities::CallChain>>>;

fn lock_have(lock: Option<&ProjectDepLock>) -> Vec<crate::fetch::HaveEntry> {
    let Some(lock) = lock else {
        return Vec::new();
    };
    let mut wanted: BTreeSet<(String, String)> = BTreeSet::new();
    for p in &lock.packages {
        if let Some(rest) = p.source.strip_prefix("registry:") {
            if let Some((full, version)) = rest.rsplit_once('@') {
                if !full.is_empty() && !version.is_empty() {
                    wanted.insert((full.to_string(), version.to_string()));
                }
            }
        }
    }
    crate::fetch::scan_cache_have()
        .iter()
        .filter(|h| wanted.contains(&(h.full.clone(), h.version.clone())))
        .cloned()
        .collect()
}

fn existing_have(root: &Path) -> Vec<crate::fetch::HaveEntry> {
    lock_have(ProjectDepLock::load(root).ok().flatten().as_ref())
}

fn rel_parts(path: &Path) -> Option<Vec<String>> {
    let mut parts = Vec::new();
    for c in path.components() {
        match c {
            std::path::Component::CurDir
            | std::path::Component::RootDir
            | std::path::Component::Prefix(_) => {}
            std::path::Component::Normal(s) => parts.push(s.to_string_lossy().into_owned()),
            _ => return None,
        }
    }
    Some(parts)
}

fn rel_path(from_dir: &Path, to_path: &Path) -> Option<String> {
    let from = rel_parts(from_dir)?;
    let mut to = rel_parts(to_path)?;
    let mut common = 0;
    while common < from.len() && common < to.len() && from[common] == to[common] {
        common += 1;
    }
    if common == 0 {
        return None;
    }
    let mut out: Vec<String> = Vec::new();
    for _ in common..from.len() {
        out.push("..".to_string());
    }
    out.append(&mut to.split_off(common));
    Some(out.join("/"))
}

fn source_of(root: &Path, pkg_root: &Path, is_root: bool) -> String {
    if is_root {
        return "root".to_string();
    }
    match rel_path(root, pkg_root) {
        Some(rel) => format!("path:{rel}"),
        None => format!("path:{}", pkg_root.display()),
    }
}

fn requested_link(spec: &crate::project::DependencySpec) -> crate::license::LinkPreference {
    match spec {
        crate::project::DependencySpec::Semver { link, .. }
        | crate::project::DependencySpec::Path { link, .. }
        | crate::project::DependencySpec::Git { link, .. }
        | crate::project::DependencySpec::Url { link, .. }
        | crate::project::DependencySpec::Native { link, .. }
        | crate::project::DependencySpec::Rust { link, .. } => *link,
        crate::project::DependencySpec::Alias { .. } => crate::license::LinkPreference::Auto,
    }
}

fn collect_into(
    nodes: &mut BTreeMap<String, PkgNode>,
    anchor: &Path,
    root: &Path,
    config: &ProjectConfig,
    is_root: bool,
    have: &[crate::fetch::HaveEntry],
    pins: &BTreeMap<String, crate::project::NativePin>,
    prefer: crate::native::NativePrefer,
    used_pins: &mut BTreeSet<String>,
    overrides: &BTreeMap<String, String>,
    locked: &BTreeMap<String, String>,
) -> Result<(), Diagnostic> {
    let mut stack: Vec<(PathBuf, Arc<ProjectConfig>, bool, Option<String>, String, Option<String>)> =
        vec![(root.to_path_buf(), Arc::new(config.clone()), is_root, None, "static".to_string(), None)];
    while let Some((pkg_root, cfg, first, source_hint, incoming_link, record_name)) = stack.pop() {
        let node_name = record_name.clone().unwrap_or_else(|| cfg.name.clone());
        if let Some(seen) = nodes.get(&node_name) {
            if seen.version != cfg.version {
                return Err(Diagnostic::new(
                    Code::E108,
                    format!(
                        "version conflict for package `{}`: {} and {}",
                        node_name, seen.version, cfg.version
                    ),
                ));
            }
            continue;
        }
        let mut deps: Vec<(String, String)> = Vec::new();
        for (dep_key, raw_spec) in &cfg.dependencies {
            let rewritten: Option<(String, crate::project::DependencySpec)> =
                match raw_spec {
                    crate::project::DependencySpec::Alias { .. } => Some(
                        crate::modules::resolve_alias_spec(anchor, &cfg, dep_key, &mut Vec::new())?,
                    ),
                    _ => None,
                };
            let (dep_name, spec) = match &rewritten {
                Some((name, spec)) => (name.as_str(), spec),
                None => (dep_key.as_str(), raw_spec),
            };
            if let crate::project::DependencySpec::Native { lib, system, version, from, link, .. } = spec {
                let node_name = if rewritten.is_some() {
                    dep_key.clone()
                } else {
                    dep_name.to_string()
                };
                if nodes.contains_key(&node_name) {
                    deps.push((node_name, String::new()));
                    continue;
                }
                let pin = pins.get(dep_name);
                if pin.is_some() {
                    used_pins.insert(dep_name.to_string());
                }
                let eff = crate::native::effective_choice(
                    *system,
                    version.as_deref(),
                    from.as_deref(),
                    pin,
                    prefer,
                );
                if !eff.system
                    && let Some(range) = eff.version.as_deref()
                {
                    crate::native::check_owner_version(dep_name, &cfg.version, range)?;
                }
                let installed = if eff.system {
                    Some(crate::native::verify_system_lib(lib, eff.version.as_deref())?)
                } else {
                    None
                };
                let owner_digest = if eff.from.is_some() {
                    crate::fetch::cached_artifact_digest(&pkg_root)
                } else {
                    None
                };
                let source = if eff.system {
                    format!("native:{lib}+system")
                } else if let Some(title) = eff.from.as_deref() {
                    format!("native:{lib}#{title}")
                } else {
                    format!("native:{lib}")
                };
                let has_shared = eff.system || eff.from.is_some();
                let effective = link.effective(has_shared).to_string();
                let alias = (node_name != dep_name).then(|| dep_name.to_string());
                nodes.insert(
                    node_name.clone(),
                    PkgNode {
                        source,
                        name: node_name.clone(),
                        alias,
                        version: installed.unwrap_or_default(),
                        checksum: String::new(),
                        artifact_digest: owner_digest,
                        license: "unknown".to_string(),
                        link: effective,
                        deps: Vec::new(),
                        dir: pkg_root.clone(),
                    },
                );
                deps.push((node_name, String::new()));
                continue;
            }
            if matches!(spec, crate::project::DependencySpec::Rust { .. }) {
                continue;
            }
            let want_link = requested_link(spec);
            if want_link == crate::license::LinkPreference::Dynamic {
                return Err(Diagnostic::new(
                    Code::E108,
                    format!("dependency `{dep_name}`: `link: \"dynamic\"` needs a native dependency (only native entries provide shared objects)"),
                ));
            }
            let effective = want_link.effective(false).to_string();
            let (dep_root, dep_cfg, hint) = match spec {
                crate::project::DependencySpec::Path { path, .. } => {
                    let dep_root = std::fs::canonicalize(pkg_root.join(path)).map_err(|_| {
                        Diagnostic::new(Code::E108, format!("cannot resolve package `{dep_name}`"))
                    })?;
                    let dep_cfg = ProjectConfig::load_from_dir(&dep_root)?.ok_or_else(|| {
                        Diagnostic::new(Code::E108, format!("package `{dep_name}` has no Project.config"))
                    })?;
                    (dep_root, dep_cfg, None)
                }
                crate::project::DependencySpec::Git { git, rev, .. } => {
                    let anchor = crate::fetch::cache_anchor(&pkg_root);
                    let dep_root = crate::fetch::resolve_git_dep(&anchor, dep_name, git, rev)?;
                    let dep_cfg = ProjectConfig::load_from_dir(&dep_root)?.ok_or_else(|| {
                        Diagnostic::new(Code::E108, format!("package `{dep_name}` has no Project.config"))
                    })?;
                    (dep_root, dep_cfg, Some(format!("git:{git}#{rev}")))
                }
                crate::project::DependencySpec::Semver { version, .. } => {
                    let req = overrides.get(dep_name).map(String::as_str).unwrap_or(version.as_str());
                    let (dep_root, dep_cfg, resolved) =
                        crate::fetch::resolve_registry_package(
                            dep_name,
                            req,
                            cfg.registry.as_ref(),
                            &cfg.registries,
                            locked.get(dep_name).cloned(),
                            have,
                            None,
                        )?;
                    (dep_root, dep_cfg, Some(format!("registry:{dep_name}@{resolved}")))
                }
                crate::project::DependencySpec::Url { url, .. } => {
                    return Err(Diagnostic::new(
                        Code::E108,
                        format!("cannot resolve package `{dep_name}`: tarball `{url}` fetch is not implemented yet"),
                    ));
                }
                crate::project::DependencySpec::Native { .. } => {
                    return Err(Diagnostic::new(
                        Code::E108,
                        format!("internal: native dependency `{dep_name}` reached the source resolver"),
                    ));
                }
                crate::project::DependencySpec::Rust { .. } => {
                    return Err(Diagnostic::new(
                        Code::E108,
                        format!("rust dependency `{dep_name}` reached the rnx package resolver; it must be resolved by Cargo"),
                    ));
                }
                crate::project::DependencySpec::Alias { .. } => {
                    return Err(Diagnostic::new(
                        Code::E108,
                        format!("internal: dependency alias `{dep_name}` reached the source resolver"),
                    ));
                }
            };
            let edge_name = if rewritten.is_some() {
                dep_key.clone()
            } else {
                dep_cfg.name.clone()
            };
            deps.push((edge_name.clone(), dep_cfg.version.clone()));
            let child_record = rewritten.is_some().then_some(edge_name);
            stack.push((dep_root, dep_cfg, false, hint, effective, child_record));
        }
        let source = source_hint.unwrap_or_else(|| source_of(anchor, &pkg_root, first));
        // The lock pins the registry manifest digest for registry packages,
        // not the local tree hash: the digest is the version identity the
        // registry served and verified. Path, git and root packages keep the
        // local tree checksum.
        let checksum = if source.starts_with("registry:") {
            crate::fetch::cached_integrity(&pkg_root).ok_or_else(|| {
                Diagnostic::new(
                    Code::E108,
                    format!("package `{}` has no registry integrity", cfg.name),
                )
            })?
        } else {
            compute_package_checksum(&pkg_root)?
        };
        let artifact_digest = if source.starts_with("registry:") {
            crate::fetch::cached_artifact_digest(&pkg_root)
        } else {
            None
        };
        let alias = (node_name != cfg.name).then(|| cfg.name.clone());
        nodes.insert(
            node_name.clone(),
            PkgNode {
                source,
                name: node_name,
                alias,
                version: cfg.version.clone(),
                checksum,
                artifact_digest,
                license: crate::license::resolve_package_license(&pkg_root, cfg.license.as_deref()),
                link: incoming_link.clone(),
                deps,
                dir: pkg_root.clone(),
            },
        );
    }
    Ok(())
}

fn collect_graph(
    root: &Path,
    config: &ProjectConfig,
    have: &[crate::fetch::HaveEntry],
    prefer: crate::native::NativePrefer,
    overrides: &BTreeMap<String, String>,
    locked: &BTreeMap<String, String>,
) -> Result<Vec<PkgNode>, Diagnostic> {
    let mut nodes: BTreeMap<String, PkgNode> = BTreeMap::new();
    let mut used_pins: BTreeSet<String> = BTreeSet::new();
    collect_into(&mut nodes, root, root, config, true, have, &config.native_pins, prefer, &mut used_pins, overrides, locked)?;
    for name in config.native_pins.keys() {
        if !used_pins.contains(name) {
            return Err(Diagnostic::new(
                Code::E108,
                format!("native pin `{name}` matches no native dependency in scope"),
            ));
        }
    }
    Ok(nodes.into_values().collect())
}

type ToolchainMemoKey = (std::ffi::OsString, Option<String>);

static TOOLCHAIN_MEMO: std::sync::Mutex<
    std::collections::BTreeMap<ToolchainMemoKey, crate::rustdep::toolchain::ToolchainInfo>,
> = std::sync::Mutex::new(std::collections::BTreeMap::new());

fn toolchain_memo_key(
    path: Option<std::ffi::OsString>,
    rustc_llvm: Option<String>,
) -> ToolchainMemoKey {
    (
        path.unwrap_or_default(),
        rustc_llvm.filter(|value| !value.trim().is_empty()),
    )
}

fn detect_toolchain_with_memo(
    cache: &std::sync::Mutex<
        std::collections::BTreeMap<ToolchainMemoKey, crate::rustdep::toolchain::ToolchainInfo>,
    >,
    key: ToolchainMemoKey,
    probe: impl FnOnce() -> Result<crate::rustdep::toolchain::ToolchainInfo, String>,
) -> Result<crate::rustdep::toolchain::ToolchainInfo, String> {
    let mut cache = cache.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(info) = cache.get(&key) {
        return Ok(info.clone());
    }
    // Failures stay uncached so a toolchain installed after a failed probe is picked up on the next call.
    let info = probe()?;
    cache.insert(key, info.clone());
    Ok(info)
}

fn detect_toolchain_cached() -> Result<crate::rustdep::toolchain::ToolchainInfo, String> {
    let key = toolchain_memo_key(
        std::env::var_os("PATH"),
        std::env::var("RNX_RUSTC_LLVM").ok(),
    );
    detect_toolchain_with_memo(
        &TOOLCHAIN_MEMO,
        key,
        crate::rustdep::toolchain::detect_toolchain,
    )
}

pub fn resolve_rust_graph_for_configs(root: &Path, configs: &[(&Path, &ProjectConfig)]) -> Result<Option<RustGraph>, Diagnostic> {
    resolve_rust_graph(root, configs)
}

pub fn grant_imported_rust_capabilities(lock: &mut ProjectDepLock, package: &str) {
    let Some(entry) = lock.packages.iter_mut().find(|entry| entry.name == package) else {
        return;
    };
    for cap in ["native-host", "raw-pointers"] {
        for list in [&mut entry.requires, &mut entry.effective_requires] {
            if !list.iter().any(|name| name == cap) {
                list.push(cap.to_string());
            }
        }
    }
    entry.requires.sort();
    entry.effective_requires.sort();
    let caps: BTreeSet<_> = entry.effective_requires.iter()
        .filter_map(|name| crate::security::parse_cap(name).ok())
        .collect();
    entry.tier = crate::security::tier_of_caps(&caps).to_string();
}

fn resolve_rust_graph(root: &Path, configs: &[(&Path, &ProjectConfig)]) -> Result<Option<RustGraph>, Diagnostic> {
    if !configs.iter().any(|(dir, config)| !graph::requests_from_config(config, dir).is_empty()) {
        return Ok(None);
    }
    let toolchain = detect_toolchain_cached()
        .map_err(|e| Diagnostic::new(Code::E108, e))?;
    graph::resolve_rust_graph_with_requests(root, graph::requests_from_configs(configs), &toolchain)
}

fn collect_workspace_graph(
    ws_root: &Path,
    members: &BTreeMap<String, (PathBuf, Arc<ProjectConfig>)>,
    have: &[crate::fetch::HaveEntry],
    prefer: crate::native::NativePrefer,
    overrides: &BTreeMap<String, String>,
    locked: &BTreeMap<String, String>,
) -> Result<Vec<PkgNode>, Diagnostic> {
    let ws_pins = ProjectConfig::load_from_dir(ws_root)
        .ok()
        .flatten()
        .map(|c| c.native_pins.clone())
        .unwrap_or_default();
    let mut nodes: BTreeMap<String, PkgNode> = BTreeMap::new();
    let mut used_pins: BTreeSet<String> = BTreeSet::new();
    for (root, cfg) in members.values() {
        collect_into(&mut nodes, ws_root, root, cfg, false, have, &ws_pins, prefer, &mut used_pins, overrides, locked)?;
    }
    for name in ws_pins.keys() {
        if !used_pins.contains(name) {
            return Err(Diagnostic::new(
                Code::E108,
                format!("native pin `{name}` matches no native dependency in scope"),
            ));
        }
    }
    Ok(nodes.into_values().collect())
}

#[derive(Clone)]
struct RawBill {
    own: BTreeSet<crate::capabilities::Capability>,
    dynamic: BTreeSet<crate::capabilities::Capability>,
    traces: BTreeMap<String, Vec<crate::capabilities::CallChain>>,
}

fn node_bill_raw(n: &PkgNode) -> Result<RawBill, Diagnostic> {
    if n.source.starts_with("native:") {
        return Ok(RawBill {
            own: BTreeSet::new(),
            dynamic: BTreeSet::new(),
            traces: BTreeMap::new(),
        });
    }
    // Registry packages already passed the publish gate. Its declared
    // permissions are the verified contract, so use them instead of
    // re-parsing the downloaded source. Path and git dependencies still
    // need the local analyzer.
    let config = crate::project::ProjectConfig::load_from_dir(&n.dir)?;
    let declared = config.as_ref().and_then(|c| c.permissions.as_ref());
    let mut set: BTreeSet<crate::capabilities::Capability> = BTreeSet::new();
    let mut dynamic_set: BTreeSet<crate::capabilities::Capability> = BTreeSet::new();
    let mut pkg_traces: BTreeMap<String, Vec<crate::capabilities::CallChain>> = BTreeMap::new();
    if n.source.starts_with("registry:") && (declared.is_some() || n.name.starts_with("@std/")) {
        for p in declared.into_iter().flatten() {
            set.insert(crate::security::parse_cap(&p.perm)?);
        }
    } else {
        let scan = crate::security::analyze_dep_own_caps(&n.dir)?;
        set = scan.caps;
        dynamic_set = scan.dynamic;
        for trace in &scan.traces {
            pkg_traces
                .entry(canonical_string(&trace.capability))
                .or_default()
                .push(trace.clone());
        }
    }
    if config.as_ref().is_some_and(|config| {
        config.dependencies.values().any(|spec| {
            matches!(spec, crate::project::DependencySpec::Rust { .. })
        })
    }) {
        set.insert(crate::security::parse_cap("native-host")?);
        set.insert(crate::security::parse_cap("raw-pointers")?);
    }
    Ok(RawBill {
        own: set,
        dynamic: dynamic_set,
        traces: pkg_traces,
    })
}

fn bill_deps(n: &PkgNode) -> Vec<String> {
    if n.source.starts_with("native:") {
        return Vec::new();
    }
    let mut deps: Vec<String> = n.deps.iter().map(|(d, _)| d.clone()).collect();
    deps.sort();
    deps.dedup();
    deps
}

fn effective_bills(
    nodes: &[PkgNode],
) -> Result<(
    BTreeMap<String, BTreeSet<crate::capabilities::Capability>>,
    BTreeMap<String, Arc<BTreeSet<crate::capabilities::Capability>>>,
    BTreeMap<String, BTreeSet<crate::capabilities::Capability>>,
    TraceSidecar,
), Diagnostic> {
    let mut sorted: Vec<&PkgNode> = nodes.iter().collect();
    sorted.sort_by(|a, b| a.name.cmp(&b.name));
    type BillKey = (PathBuf, bool, bool, bool);
    let mut job_index: BTreeMap<BillKey, usize> = BTreeMap::new();
    let mut job_reps: Vec<&PkgNode> = Vec::new();
    let mut node_job: Vec<usize> = Vec::with_capacity(sorted.len());
    for n in &sorted {
        let key = (
            n.dir.clone(),
            n.source.starts_with("registry:"),
            n.name.starts_with("@std/"),
            n.source.starts_with("native:"),
        );
        let idx = match job_index.get(&key) {
            Some(&idx) => idx,
            None => {
                let idx = job_reps.len();
                job_reps.push(*n);
                job_index.insert(key, idx);
                idx
            }
        };
        node_job.push(idx);
    }
    let mut jobs: Vec<Option<Result<RawBill, Diagnostic>>> = {
        let results: Vec<Result<RawBill, Diagnostic>> = if job_reps.len() > 1 {
            use rayon::prelude::*;
            job_reps.par_iter().map(|n| node_bill_raw(n)).collect()
        } else {
            job_reps.iter().map(|n| node_bill_raw(n)).collect()
        };
        results.into_iter().map(Some).collect()
    };
    let mut remaining: Vec<usize> = vec![0; job_reps.len()];
    for &job in &node_job {
        remaining[job] += 1;
    }
    let mut own: BTreeMap<String, BTreeSet<crate::capabilities::Capability>> = BTreeMap::new();
    let mut dynamic: BTreeMap<String, BTreeSet<crate::capabilities::Capability>> = BTreeMap::new();
    let mut traces_by_pkg: TraceSidecar = BTreeMap::new();
    let mut edges: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for (n, &job) in sorted.iter().zip(&node_job) {
        remaining[job] -= 1;
        let raw = match jobs[job].take() {
            Some(Ok(raw)) => {
                if remaining[job] > 0 {
                    jobs[job] = Some(Ok(raw.clone()));
                }
                raw
            }
            Some(Err(e)) => return Err(e),
            None => {
                return Err(Diagnostic::new(
                    Code::E108,
                    format!("missing bill for package `{}`", n.name),
                ))
            }
        };
        own.insert(n.name.clone(), raw.own);
        dynamic.insert(n.name.clone(), raw.dynamic);
        traces_by_pkg.insert(n.name.clone(), raw.traces);
        edges.insert(n.name.clone(), bill_deps(n));
    }
    let effective = crate::security::rollup_effective_capabilities_arc(&own, &edges)?;
    Ok((own, effective, dynamic, traces_by_pkg))
}

fn cap_strings(
    caps: &BTreeSet<crate::capabilities::Capability>,
    cache: &mut CanonCache,
) -> Vec<String> {
    let mut out: Vec<String> = caps.iter().map(|c| cache.cap_form(c)).collect();
    out.sort();
    out.dedup();
    out
}

fn cap_set(
    caps: &BTreeSet<crate::capabilities::Capability>,
    cache: &mut CanonCache,
) -> BTreeSet<String> {
    caps.iter().map(|c| cache.cap_form(c)).collect()
}

fn nodes_to_lock(
    nodes: Vec<PkgNode>,
    traces_out: Option<&mut TraceSidecar>,
) -> Result<ProjectDepLock, Diagnostic> {
    let (own, effective, dynamic, traces) = effective_bills(&nodes)?;
    if let Some(out) = traces_out {
        *out = traces;
    }
    let mut canon = CanonCache::default();
    let mut packages: Vec<LockedPackage> = Vec::new();
    for n in nodes {
        if n.source.starts_with("native:") {
            packages.push(LockedPackage {
                name: n.name,
                alias: n.alias,
                version: n.version,
                source: n.source,
                checksum: n.checksum,
                artifact_digest: None,
                license: Some(n.license),
                link: Some(n.link),
                dependencies: Vec::new(),
                tier: "system".to_string(),
                requires: Vec::new(),
                effective_requires: Vec::new(),
                dynamic_requires: Vec::new(),
            });
            continue;
        }
        let bills = effective.get(&n.name).cloned().unwrap_or_default();
        let tier = crate::security::tier_of_caps(&bills);
        let own_set = own.get(&n.name).cloned().unwrap_or_default();
        let own_dynamic = dynamic.get(&n.name).cloned().unwrap_or_default();
        packages.push(LockedPackage {
            name: n.name,
            alias: n.alias,
            version: n.version,
            source: n.source,
            checksum: n.checksum,
            artifact_digest: n.artifact_digest,
            license: Some(n.license),
            link: Some(n.link),
            dependencies: n.deps.iter().map(|(n, v)| {
                if v.is_empty() {
                    n.clone()
                } else {
                    format!("{n} {v}")
                }
            }).collect(),
            tier: tier.to_string(),
            requires: cap_strings(&own_set, &mut canon),
            effective_requires: cap_strings(&bills, &mut canon),
            dynamic_requires: cap_strings(&own_dynamic, &mut canon),
        });
    }
    packages.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(ProjectDepLock {
        version: LOCK_VERSION,
        grants: Vec::new(),
        grants_hash: None,
        packages,
        sysroots: BTreeMap::new(),
        rust: None,
    })
}

fn grants_mismatch(detail: String) -> Diagnostic {
    Diagnostic::new(
        Code::E108,
        format!("grantsHash mismatch in Project.deplock: {detail} (run 'rnx lock')"),
    )
}

fn set_field_mismatch(pkg: &str, field: &str, locked: &BTreeSet<String>, recomputed: &BTreeSet<String>) -> Option<Diagnostic> {
    if locked == recomputed {
        return None;
    }
    let extra: Vec<&String> = locked.difference(recomputed).collect();
    let missing: Vec<&String> = recomputed.difference(locked).collect();
    Some(Diagnostic::new(
        Code::E108,
        format!(
            "{field} mismatch for package `{pkg}`: Project.deplock has extra {extra:?}, missing {missing:?} (run 'rnx lock')"
        ),
    ))
}

fn locked_set(
    pkg: &str,
    field: &str,
    items: &[String],
    cache: &mut CanonCache,
) -> Result<BTreeSet<String>, Diagnostic> {
    let mut out = BTreeSet::new();
    for s in items {
        out.insert(cache.str_form(s).map_err(|_| {
            Diagnostic::new(
                Code::E108,
                format!("malformed capability `{s}` in Project.deplock field `{field}` for package `{pkg}` (run 'rnx lock')"),
            )
        })?);
    }
    Ok(out)
}

fn check_nodes(nodes: Vec<PkgNode>, lock: &ProjectDepLock, expected_grants: &BTreeSet<String>) -> Result<(), Diagnostic> {
    if lock.version != LOCK_VERSION {
        return Err(Diagnostic::new(
            Code::E108,
            format!(
                "unsupported Project.deplock version {} (version {} adds requires and grantsHash), run 'rnx lock'",
                lock.version, LOCK_VERSION
            ),
        ));
    }
    let by_name: BTreeMap<&str, &LockedPackage> =
        lock.packages.iter().map(|p| (p.name.as_str(), p)).collect();
    for locked in lock.packages.iter().filter(|p| p.alias.is_some()) {
        let target = locked.alias.as_deref().unwrap_or_default();
        let source_names_target = if let Some(rest) = locked.source.strip_prefix("registry:") {
            rest.rsplit_once('@')
                .map(|(full, _)| full == target)
                .unwrap_or(false)
        } else if let Some(rest) = locked.source.strip_prefix("native:") {
            rest.split(['+', '#']).next() == Some(target)
        } else {
            true
        };
        let node_matches = nodes
            .iter()
            .find(|n| n.name == target)
            .map(|n| n.source == locked.source)
            .unwrap_or(true);
        if !source_names_target || !node_matches {
            return Err(Diagnostic::new(
                Code::E108,
                format!(
                    "lock alias mismatch for package `{}`: alias target `{target}` does not resolve to source `{}`, run 'rnx lock'",
                    locked.name, locked.source
                ),
            ));
        }
    }
    let mut canon = CanonCache::default();
    let locked_grants = canonicalize_strs(&lock.grants, &mut canon).map_err(|_| {
        grants_mismatch("locked grants hold a malformed capability".to_string())
    })?;
    if locked_grants != *expected_grants {
        return Err(grants_mismatch(format!(
            "grants do not match Project.config permissions (locked: {locked_grants:?}, config: {expected_grants:?})"
        )));
    }
    let stored_hash = lock.grants_hash.as_deref().ok_or_else(|| {
        grants_mismatch("grantsHash is missing".to_string())
    })?;
    let computed_hash = grants_hash_of(&locked_grants);
    if stored_hash != computed_hash {
        return Err(grants_mismatch(format!(
            "grantsHash `{stored_hash}` does not match locked grants (computed `{computed_hash}`)"
        )));
    }
    let node_names: BTreeSet<&str> = nodes.iter().map(|n| n.name.as_str()).collect();
    for locked_pkg in &lock.packages {
        if !node_names.contains(locked_pkg.name.as_str()) {
            if locked_pkg.name.starts_with("@std/") && locked_pkg.source.starts_with("registry:") {
                continue;
            }
            return Err(Diagnostic::new(
                Code::E108,
                format!(
                    "extra package `{}` in Project.deplock is not in the project (run 'rnx lock')",
                    locked_pkg.name
                ),
            ));
        }
    }
    let (own, effective, dynamic, _traces) = effective_bills(&nodes)?;
    for node in nodes {
        let locked = by_name.get(node.name.as_str()).ok_or_else(|| {
            Diagnostic::new(
                Code::E108,
                format!(
                    "package `{}` not found in Project.deplock, run 'rnx lock'",
                    node.name
                ),
            )
        })?;
        if node.source.starts_with("native:") {
            if locked.source != node.source {
                return Err(Diagnostic::new(
                    Code::E108,
                    format!(
                        "source mismatch for package `{}`: Project.deplock has {}, project has {}",
                        node.name, locked.source, node.source
                    ),
                ));
            }
            if locked.version != node.version {
                return Err(Diagnostic::new(
                    Code::E108,
                    format!(
                        "version mismatch for package `{}`: Project.deplock has {}, project has {}",
                        node.name, locked.version, node.version
                    ),
                ));
            }
            if locked.artifact_digest != node.artifact_digest {
                return Err(Diagnostic::new(
                    Code::E108,
                    format!("artifact mismatch for package `{}`", node.name),
                ));
            }
            if let Some(want) = locked.link.as_deref()
                && want != node.link.as_str()
            {
                return Err(Diagnostic::new(
                    Code::E108,
                    format!(
                        "link mismatch for package `{}`: Project.deplock has `{want}`, project wants `{}` (run 'rnx lock')",
                        node.name, node.link,
                    ),
                ));
            }
            if locked.tier != "system"
                || !locked.requires.is_empty()
                || !locked.effective_requires.is_empty()
                || !locked.dynamic_requires.is_empty()
            {
                return Err(Diagnostic::new(
                    Code::E108,
                    format!(
                        "native package `{}` must record tier `system` with empty requires/effectiveRequires/dynamicRequires (run 'rnx lock')",
                        node.name
                    ),
                ));
            }
            continue;
        }
        if locked.version != node.version {
            return Err(Diagnostic::new(
                Code::E108,
                format!(
                    "version mismatch for package `{}`: Project.deplock has {}, project has {}",
                    node.name, locked.version, node.version
                ),
            ));
        }
        if locked.source != node.source {
            return Err(Diagnostic::new(
                Code::E108,
                format!(
                    "source mismatch for package `{}`: Project.deplock has {}, project has {}",
                    node.name, locked.source, node.source
                ),
            ));
        }
        if locked.checksum != node.checksum {
            return Err(Diagnostic::new(
                Code::E108,
                format!("checksum mismatch for package `{}`", node.name),
            ));
        }
        if locked.artifact_digest != node.artifact_digest {
            return Err(Diagnostic::new(
                Code::E108,
                format!("artifact mismatch for package `{}`", node.name),
            ));
        }
        if let Some(want) = locked.link.as_deref()
            && want != node.link.as_str()
        {
            return Err(Diagnostic::new(
                Code::E108,
                format!(
                    "link mismatch for package `{}`: Project.deplock has `{want}`, project wants `{}` (run 'rnx lock')",
                    node.name, node.link,
                ),
            ));
        }
        let deduced = effective.get(&node.name).cloned().unwrap_or_default();
        let own_set = own.get(&node.name).cloned().unwrap_or_default();
        let locked_requires = locked_set(&node.name, "requires", &locked.requires, &mut canon)?;
        if let Some(d) = set_field_mismatch(&node.name, "requires", &locked_requires, &cap_set(&own_set, &mut canon)) {
            return Err(d);
        }
        let locked_effective = locked_set(&node.name, "effectiveRequires", &locked.effective_requires, &mut canon)?;
        if let Some(d) = set_field_mismatch(&node.name, "effectiveRequires", &locked_effective, &cap_set(&deduced, &mut canon)) {
            return Err(d);
        }
        let locked_dynamic = locked_set(&node.name, "dynamicRequires", &locked.dynamic_requires, &mut canon)?;
        let own_dynamic = dynamic.get(&node.name).cloned().unwrap_or_default();
        if let Some(d) = set_field_mismatch(&node.name, "dynamicRequires", &locked_dynamic, &cap_set(&own_dynamic, &mut canon)) {
            return Err(d);
        }
        let want_tier = crate::security::tier_of_caps(&deduced).to_string();
        if locked.tier != want_tier {
            return Err(Diagnostic::new(
                Code::E108,
                format!(
                    "tier mismatch for package `{}`: Project.deplock has `{}`, recomputed `{want_tier}` (run 'rnx lock')",
                    node.name, locked.tier
                ),
            ));
        }
        let loc = |_: &crate::capabilities::Capability| node.dir.display().to_string();
        if let Some(d) = crate::security::entry_scan_diags(&node.name, &deduced, locked, &loc)
            .into_iter()
            .next()
        {
            return Err(d);
        }
    }
    Ok(())
}

impl ProjectDepLock {
    pub fn resolve(root: &Path, config: &ProjectConfig) -> Result<ProjectDepLock, Diagnostic> {
        Self::resolve_with(root, config, crate::native::NativePrefer::from_env())
    }

    pub fn resolve_with(
        root: &Path,
        config: &ProjectConfig,
        prefer: crate::native::NativePrefer,
    ) -> Result<ProjectDepLock, Diagnostic> {
        Self::resolve_with_overrides(root, config, prefer, &BTreeMap::new())
    }

    pub fn resolve_with_overrides(
        root: &Path,
        config: &ProjectConfig,
        prefer: crate::native::NativePrefer,
        overrides: &BTreeMap<String, String>,
    ) -> Result<ProjectDepLock, Diagnostic> {
        Self::resolve_with_overrides_inner(root, config, prefer, overrides, true)
    }

    pub fn resolve_with_skip_rust(
        root: &Path,
        config: &ProjectConfig,
        prefer: crate::native::NativePrefer,
    ) -> Result<ProjectDepLock, Diagnostic> {
        Self::resolve_with_overrides_inner(root, config, prefer, &BTreeMap::new(), false)
    }

    fn resolve_with_overrides_inner(
        root: &Path,
        config: &ProjectConfig,
        prefer: crate::native::NativePrefer,
        overrides: &BTreeMap<String, String>,
        resolve_rust: bool,
    ) -> Result<ProjectDepLock, Diagnostic> {
        let have = existing_have(root);
        let mut lock = nodes_to_lock(collect_graph(root, config, &have, prefer, overrides, &BTreeMap::new())?, None)?;
        merge_std_pins(root, &mut lock);
        stamp_grants(&mut lock, config)?;
        if resolve_rust {
            lock.rust = resolve_rust_graph(root, &[(root, config)])?;
        }
        Ok(lock)
    }

    pub fn resolve_workspace(
        ws_root: &Path,
        members: &BTreeMap<String, (PathBuf, Arc<ProjectConfig>)>,
    ) -> Result<ProjectDepLock, Diagnostic> {
        Self::resolve_workspace_with(ws_root, members, crate::native::NativePrefer::from_env())
    }

    pub fn resolve_workspace_with(
        ws_root: &Path,
        members: &BTreeMap<String, (PathBuf, Arc<ProjectConfig>)>,
        prefer: crate::native::NativePrefer,
    ) -> Result<ProjectDepLock, Diagnostic> {
        Self::resolve_workspace_with_overrides(ws_root, members, prefer, &BTreeMap::new())
    }

    pub fn resolve_workspace_with_overrides(
        ws_root: &Path,
        members: &BTreeMap<String, (PathBuf, Arc<ProjectConfig>)>,
        prefer: crate::native::NativePrefer,
        overrides: &BTreeMap<String, String>,
    ) -> Result<ProjectDepLock, Diagnostic> {
        Self::resolve_workspace_with_overrides_inner(ws_root, members, prefer, overrides, true)
    }

    pub fn resolve_workspace_with_skip_rust(
        ws_root: &Path,
        members: &BTreeMap<String, (PathBuf, Arc<ProjectConfig>)>,
        prefer: crate::native::NativePrefer,
    ) -> Result<ProjectDepLock, Diagnostic> {
        Self::resolve_workspace_with_overrides_inner(ws_root, members, prefer, &BTreeMap::new(), false)
    }

    fn resolve_workspace_with_overrides_inner(
        ws_root: &Path,
        members: &BTreeMap<String, (PathBuf, Arc<ProjectConfig>)>,
        prefer: crate::native::NativePrefer,
        overrides: &BTreeMap<String, String>,
        resolve_rust: bool,
    ) -> Result<ProjectDepLock, Diagnostic> {
        let have = existing_have(ws_root);
        let mut lock = nodes_to_lock(collect_workspace_graph(ws_root, members, &have, prefer, overrides, &BTreeMap::new())?, None)?;
        merge_std_pins(ws_root, &mut lock);
        let grants = workspace_grants(ws_root, members)?;
        stamp_grants_set(&mut lock, &grants);
        if resolve_rust {
            let configs: Vec<(&Path, &ProjectConfig)> = members.values().map(|(dir, config)| (dir.as_path(), &**config)).collect();
            lock.rust = resolve_rust_graph(ws_root, &configs)?;
        }
        Ok(lock)
    }

    pub fn pin_sysroots(&mut self, targets: &[String]) {
        let store = sysroot::store::Store::default_store();
        self.sysroots = targets
            .iter()
            .filter_map(|triple| {
                store
                    .current_digest(triple)
                    .map(|digest| (triple.clone(), digest))
            })
            .collect();
    }

    pub fn load(root: &Path) -> Result<Option<ProjectDepLock>, Diagnostic> {
        let path = root.join(LOCK_FILE);
        let stamp = std::fs::metadata(&path).ok().and_then(|meta| {
            meta.modified()
                .ok()
                .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                .map(|d| (d.as_nanos() as u64, meta.len()))
        });
        if let Some((mtime, len)) = stamp {
            static CACHE: std::sync::Mutex<BTreeMap<PathBuf, (u64, u64, ProjectDepLock)>> =
                std::sync::Mutex::new(BTreeMap::new());
            let guard = CACHE.lock().unwrap_or_else(|e| e.into_inner());
            if let Some((cm, cl, cached)) = guard.get(&path)
                && *cm == mtime
                && *cl == len
            {
                return Ok(Some(cached.clone()));
            }
            drop(guard);
            let text = match std::fs::read_to_string(&path) {
                Ok(t) => t,
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
                Err(e) => {
                    return Err(Diagnostic::new(
                        Code::E108,
                        format!("cannot read {}: {e}", path.display()),
                    ));
                }
            };
            return match ProjectDepLock::parse(&text) {
                Ok(l) => {
                    let mut guard = CACHE.lock().unwrap_or_else(|e| e.into_inner());
                    if guard.len() >= 32 {
                        guard.clear();
                    }
                    guard.insert(path, (mtime, len, l.clone()));
                    Ok(Some(l))
                }
                Err(msg) => Err(Diagnostic::new(
                    Code::E108,
                    format!("{}: {msg}", path.display()),
                )),
            };
        }
        let text = match std::fs::read_to_string(&path) {
            Ok(t) => t,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(e) => {
                return Err(Diagnostic::new(
                    Code::E108,
                    format!("cannot read {}: {e}", path.display()),
                ));
            }
        };
        match ProjectDepLock::parse(&text) {
            Ok(l) => Ok(Some(l)),
            Err(msg) => Err(Diagnostic::new(
                Code::E108,
                format!("{}: {msg}", path.display()),
            )),
        }
    }

    pub fn write(&self, root: &Path) -> Result<(), Diagnostic> {
        let path = root.join(LOCK_FILE);
        std::fs::write(&path, self.to_rnx()).map_err(|e| {
            Diagnostic::new(Code::E108, format!("cannot write {}: {e}", path.display()))
        })
    }

    pub fn std_version(&self, pkg: &str) -> Option<String> {
        self.packages
            .iter()
            .find(|p| p.name == pkg && p.name.starts_with("@std/") && !p.version.is_empty())
            .map(|p| p.version.clone())
    }

    pub fn upsert_std_package(&mut self, name: &str, version: &str, checksum: Option<&str>) {
        if let Some(existing) = self.packages.iter_mut().find(|p| p.name == name) {
            existing.version = version.to_string();
            existing.source = format!("registry:{name}@{version}");
            if let Some(checksum) = checksum.filter(|c| !c.is_empty()) {
                existing.checksum = checksum.to_string();
            }
        } else {
            self.packages.push(LockedPackage {
                name: name.to_string(),
                alias: None,
                version: version.to_string(),
                source: format!("registry:{name}@{version}"),
                checksum: checksum.unwrap_or_default().to_string(),
                artifact_digest: None,
                license: None,
                link: Some("static".to_string()),
                dependencies: Vec::new(),
                tier: "pure".to_string(),
                requires: Vec::new(),
                effective_requires: Vec::new(),
                dynamic_requires: Vec::new(),
            });
        }
        self.packages.sort_by(|a, b| a.name.cmp(&b.name));
    }

    pub fn to_rnx(&self) -> String {
        let mut out = String::from("// Project.deplock - GENERATED AUTOMATICALLY BY RNX LOCK - DO NOT EDIT\nexport default {\n    version: ");
        out.push_str(&LOCK_VERSION.to_string());
        out.push_str(",\n    grants: [");
        for (j, g) in self.grants.iter().enumerate() {
            if j > 0 {
                out.push_str(", ");
            }
            out.push_str(&rnx_string(g));
        }
        out.push_str("],\n    grantsHash: ");
        let hash = self.grants_hash.clone().unwrap_or_else(|| {
            let canon = canonicalize_strs(&self.grants, &mut CanonCache::default()).unwrap_or_else(|_| {
                self.grants.iter().cloned().collect::<BTreeSet<_>>()
            });
            grants_hash_of(&canon)
        });
        out.push_str(&rnx_string(&hash));
        out.push_str(",\n    packages: [");
        if self.packages.is_empty() {
            out.push_str("],\n");
            append_rust(&mut out, &self.rust);
            append_sysroots(&mut out, &self.sysroots);
            return out;
        }
        out.push('\n');
        for (i, p) in self.packages.iter().enumerate() {
            out.push_str("        {\n");
            out.push_str(&format!("            name: {},\n", rnx_string(&p.name)));
            if let Some(alias) = &p.alias {
                out.push_str(&format!("            alias: {},\n", rnx_string(alias)));
            }
            out.push_str(&format!("            version: {},\n", rnx_string(&p.version)));
            out.push_str(&format!("            source: {},\n", rnx_string(&p.source)));
            out.push_str(&format!("            checksum: {},\n", rnx_string(&p.checksum)));
            if let Some(digest) = &p.artifact_digest {
                out.push_str(&format!("            artifactDigest: {},\n", rnx_string(digest)));
            }
            if let Some(license) = &p.license {
                out.push_str(&format!("            license: {},\n", rnx_string(license)));
            }
            if let Some(link) = &p.link {
                out.push_str(&format!("            link: {},\n", rnx_string(link)));
            }
            out.push_str("            dependencies: [");
            for (j, d) in p.dependencies.iter().enumerate() {
                if j > 0 {
                    out.push_str(", ");
                }
                out.push_str(&rnx_string(d));
            }
            out.push_str("],\n");
            out.push_str(&format!("            tier: {},\n", rnx_string(&p.tier)));
            append_str_list(&mut out, "requires", &p.requires, true);
            append_str_list(&mut out, "effectiveRequires", &p.effective_requires, !p.dynamic_requires.is_empty());
            if !p.dynamic_requires.is_empty() {
                append_str_list(&mut out, "dynamicRequires", &p.dynamic_requires, false);
            }
            out.push_str("        }");
            if i + 1 < self.packages.len() {
                out.push(',');
            }
            out.push('\n');
        }
        out.push_str("    ],\n");
        append_rust(&mut out, &self.rust);
        append_sysroots(&mut out, &self.sysroots);
        out
    }

    pub fn parse(text: &str) -> Result<ProjectDepLock, String> {
        let value = parse(text)?;
        let top = match &value {
            ConfigValue::Object(_) => &value,
            _ => return Err("lockfile `export default` must be an object".to_string()),
        };
        let version = match top.get("version") {
            Some(ConfigValue::Int(v)) if *v >= 0 => *v as u32,
            Some(_) => return Err("field `version` must be a non-negative integer".to_string()),
            None => return Err("missing required field `version`".to_string()),
        };
        let mut packages: Vec<LockedPackage> = Vec::new();
        match top.get("packages") {
            Some(ConfigValue::Array(items)) => {
                for item in items {
                    packages.push(parse_locked(item, version)?);
                }
            }
            Some(_) => return Err("field `packages` must be an array".to_string()),
            None => return Err("missing required field `packages`".to_string()),
        }
        let (grants, grants_hash) = if version < LOCK_VERSION {
            (Vec::new(), None)
        } else {
            let grants = match top.get("grants") {
                Some(ConfigValue::Array(items)) => {
                    let mut list = Vec::new();
                    for item in items {
                        match item {
                            ConfigValue::String(s) => list.push(s.clone()),
                            _ => return Err("field `grants` must be strings".to_string()),
                        }
                    }
                    list
                }
                Some(_) => return Err("field `grants` must be an array".to_string()),
                None => Vec::new(),
            };
            let grants_hash = match top.get("grantsHash") {
                Some(ConfigValue::String(s)) => Some(s.clone()),
                Some(_) => return Err("field `grantsHash` must be a string".to_string()),
                None => None,
            };
            (grants, grants_hash)
        };
        packages.sort_by(|a, b| a.name.cmp(&b.name));
        let mut sysroots: BTreeMap<String, String> = BTreeMap::new();
        match top.get("sysroots") {
            Some(ConfigValue::Object(fields)) => {
                for (triple, value) in fields {
                    if triple.is_empty() {
                        return Err("field `sysroots` carries an empty triple".to_string());
                    }
                    let digest = match value {
                        ConfigValue::String(digest) => digest,
                        _ => {
                            return Err(format!(
                                "sysroot pin for `{triple}` must be a digest string"
                            ));
                        }
                    };
                    if !sysroot::pack::is_digest(digest) {
                        return Err(format!(
                            "sysroot pin for `{triple}` must be `sha256:<64 lowercase hex chars>`"
                        ));
                    }
                    sysroots.insert(triple.clone(), digest.clone());
                }
            }
            Some(_) => return Err("field `sysroots` must be an object".to_string()),
            None => {}
        }
        let rust = match top.get("rust") {
            Some(value) => Some(graph::parse_rust_graph(value)?),
            None => None,
        };
        Ok(ProjectDepLock { version, grants, grants_hash, packages, sysroots, rust })
    }
}

fn empty_lock(root: &Path) -> ProjectDepLock {
    let mut lock = ProjectDepLock {
        version: LOCK_VERSION,
        grants: Vec::new(),
        grants_hash: None,
        packages: Vec::new(),
        sysroots: BTreeMap::new(),
        rust: None,
    };
    if let Ok(Some(config)) = ProjectConfig::load_from_dir(root) {
        let _ = stamp_grants(&mut lock, &config);
    }
    lock
}

pub fn record_std_pins(
    root: &Path,
    pins: &[(String, String, Option<String>)],
) -> Result<(), Diagnostic> {
    let existed = root.join(LOCK_FILE).is_file();
    let mut lock = match ProjectDepLock::load(root)? {
        Some(lock) => lock,
        None => empty_lock(root),
    };
    if existed {
        lock.version = LOCK_VERSION;
    }
    for (name, version, checksum) in pins {
        if name.starts_with("@std/") && !version.is_empty() {
            lock.upsert_std_package(name, version, checksum.as_deref());
        }
    }
    lock.write(root)
}

pub fn record_missing_std_pins(
    root: &Path,
    pins: &[(String, String, Option<String>)],
) -> Result<(), Diagnostic> {
    let Some(mut lock) = ProjectDepLock::load(root)? else {
        return Ok(());
    };
    let mut changed = false;
    for (name, version, checksum) in pins {
        if name.starts_with("@std/")
            && !version.is_empty()
            && !lock.packages.iter().any(|p| p.name == *name)
        {
            lock.upsert_std_package(name, version, checksum.as_deref());
            changed = true;
        }
    }
    if changed {
        lock.write(root)?;
    }
    Ok(())
}

fn merge_std_pins(root: &Path, lock: &mut ProjectDepLock) {
    let mut candidates: BTreeMap<String, LockedPackage> = BTreeMap::new();
    if let Some(pin) = crate::stdlib_seed::read_project_pin(root) {
        for (name, version) in &pin.packages {
            if !name.starts_with("@std/") || version.is_empty() {
                continue;
            }
            let checksum =
                crate::stdlib_seed::std_pin_checksum(root, &pin.registry, name, version)
                    .unwrap_or_default();
            candidates.insert(
                name.clone(),
                LockedPackage {
                    name: name.clone(),
                    alias: None,
                    version: version.clone(),
                    source: format!("registry:{name}@{version}"),
                    checksum,
                    artifact_digest: None,
                    license: None,
                    link: Some("static".to_string()),
                    dependencies: Vec::new(),
                    tier: "pure".to_string(),
                    requires: Vec::new(),
                    effective_requires: Vec::new(),
                    dynamic_requires: Vec::new(),
                },
            );
        }
    }
    if let Ok(Some(old)) = ProjectDepLock::load(root) {
        for pkg in old.packages.iter().filter(|p| p.name.starts_with("@std/")) {
            candidates.insert(pkg.name.clone(), pkg.clone());
        }
    }
    for (name, entry) in candidates {
        if !lock.packages.iter().any(|p| p.name == name) {
            lock.packages.push(entry);
        }
    }
    lock.packages.sort_by(|a, b| a.name.cmp(&b.name));
}

fn append_str_list(out: &mut String, key: &str, items: &[String], trailing_comma: bool) {
    out.push_str(&format!("            {key}: ["));
    for (j, c) in items.iter().enumerate() {
        if j > 0 {
            out.push_str(", ");
        }
        out.push_str(&rnx_string(c));
    }
    out.push_str("]");
    if trailing_comma {
        out.push(',');
    }
    out.push('\n');
}

fn append_rust(out: &mut String, rust: &Option<RustGraph>) {
    if let Some(graph) = rust {
        out.push_str(&graph::rust_graph_to_rnx(graph));
    }
}

fn append_sysroots(out: &mut String, sysroots: &BTreeMap<String, String>) {
    out.push_str("    sysroots: {");
    if sysroots.is_empty() {
        out.push_str("}\n}\n");
        return;
    }
    out.push('\n');
    let last = sysroots.len();
    for (index, (triple, digest)) in sysroots.iter().enumerate() {
        out.push_str(&format!(
            "        {}: {}",
            rnx_string(triple),
            rnx_string(digest)
        ));
        if index + 1 < last {
            out.push(',');
        }
        out.push('\n');
    }
    out.push_str("    }\n}\n");
}

fn parse_locked(val: &ConfigValue, version: u32) -> Result<LockedPackage, String> {
    let obj = match val {
        ConfigValue::Object(_) => val,
        _ => return Err("locked package must be an object".to_string()),
    };
    let get_str = |key: &str| -> Result<String, String> {
        match obj.get(key) {
            Some(ConfigValue::String(s)) => Ok(s.clone()),
            Some(_) => Err(format!("locked package field `{key}` must be a string")),
            None => Err(format!("locked package missing field `{key}`")),
        }
    };
    let str_list = |key: &str, required: bool| -> Result<Vec<String>, String> {
        match obj.get(key) {
            Some(ConfigValue::Array(items)) => {
                let mut list = Vec::new();
                for item in items {
                    match item {
                        ConfigValue::String(s) => list.push(s.clone()),
                        _ => return Err(format!("locked package `{key}` must be strings")),
                    }
                }
                Ok(list)
            }
            Some(_) => Err(format!("locked package field `{key}` must be an array")),
            None if required => Err(format!("locked package missing field `{key}`")),
            None => Ok(Vec::new()),
        }
    };
    let dependencies = str_list("dependencies", true)?;
    let (requires, effective_requires, dynamic_requires) = if version < LOCK_VERSION {
        let caps = str_list("capabilities", false)?;
        (caps.clone(), caps, Vec::new())
    } else {
        (
            str_list("requires", true)?,
            str_list("effectiveRequires", true)?,
            str_list("dynamicRequires", false)?,
        )
    };
    let tier = match obj.get("tier") {
        Some(ConfigValue::String(s)) => s.clone(),
        Some(_) => return Err("locked package field `tier` must be a string".to_string()),
        None => "pure".to_string(),
    };
    let artifact_digest = match obj.get("artifactDigest") {
        Some(ConfigValue::String(s)) => Some(s.clone()),
        Some(_) => return Err("locked package field `artifactDigest` must be a string".to_string()),
        None => None,
    };
    let license = match obj.get("license") {
        Some(ConfigValue::String(s)) => Some(s.clone()),
        Some(_) => return Err("locked package field `license` must be a string".to_string()),
        None => None,
    };
    let link = match obj.get("link") {
        Some(ConfigValue::String(s)) if s == "static" || s == "dynamic" => Some(s.clone()),
        Some(ConfigValue::String(s)) => {
            return Err(format!("locked package field `link` `{s}` must be `static` or `dynamic`"))
        }
        Some(_) => return Err("locked package field `link` must be a string".to_string()),
        None => None,
    };
    let alias = match obj.get("alias") {
        Some(ConfigValue::String(s)) if !s.is_empty() => Some(s.clone()),
        Some(ConfigValue::String(_)) => {
            return Err("locked package field `alias` must not be empty".to_string())
        }
        Some(_) => return Err("locked package field `alias` must be a string".to_string()),
        None => None,
    };
    Ok(LockedPackage {
        name: get_str("name")?,
        alias,
        version: get_str("version")?,
        source: get_str("source")?,
        checksum: get_str("checksum")?,
        artifact_digest,
        license,
        link,
        dependencies,
        tier,
        requires,
        effective_requires,
        dynamic_requires,
    })
}

pub fn rnx_string(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => {
                out.push_str(&format!("\\u{{{:x}}}", c as u32));
            }
            _ => out.push(c),
        }
    }
    out.push('"');
    out
}
pub fn verify_lock(root: &Path, config: &ProjectConfig, lock: &ProjectDepLock) -> Result<(), Diagnostic> {
    verify_lock_with(root, config, lock, crate::native::NativePrefer::from_env())
}

pub fn verify_lock_with(
    root: &Path,
    config: &ProjectConfig,
    lock: &ProjectDepLock,
    prefer: crate::native::NativePrefer,
) -> Result<(), Diagnostic> {
    let have = lock_have(Some(lock));
    let expected = canonical_grants(config.permissions.as_deref())?;
    check_nodes(collect_graph(root, config, &have, prefer, &BTreeMap::new(), &registry_pins(lock))?, lock, &expected)?;
    graph::verify_rust_graph(config, root, lock.rust.as_ref())?;
    verify_sysroots(lock)
}

pub fn verify_workspace_lock(
    ws_root: &Path,
    members: &BTreeMap<String, (PathBuf, Arc<ProjectConfig>)>,
    lock: &ProjectDepLock,
) -> Result<(), Diagnostic> {
    verify_workspace_lock_with(ws_root, members, lock, crate::native::NativePrefer::from_env())
}

pub fn verify_workspace_lock_with(
    ws_root: &Path,
    members: &BTreeMap<String, (PathBuf, Arc<ProjectConfig>)>,
    lock: &ProjectDepLock,
    prefer: crate::native::NativePrefer,
) -> Result<(), Diagnostic> {
    let have = lock_have(Some(lock));
    let expected = workspace_grants(ws_root, members)?;
    check_nodes(collect_workspace_graph(ws_root, members, &have, prefer, &BTreeMap::new(), &registry_pins(lock))?, lock, &expected)?;
    for (dir, config) in members.values() {
        graph::verify_rust_graph(config, dir, lock.rust.as_ref())?;
    }
    verify_sysroots(lock)
}

pub fn verify_sysroots(lock: &ProjectDepLock) -> Result<(), Diagnostic> {
    if lock.sysroots.is_empty() {
        return Ok(());
    }
    let custom = std::env::var(sysroot::ENV_VAR)
        .map(|value| !value.trim().is_empty())
        .unwrap_or(false);
    if custom {
        return Ok(());
    }
    let store = sysroot::store::Store::default_store();
    for (triple, digest) in &lock.sysroots {
        store.verify_digest(triple, digest).map_err(|e| {
            e.with_hint(format!(
                "run `rnx sysroot add {triple}`, then `rnx lock` to record the installed digest"
            ))
        })?;
    }
    Ok(())
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UpdateSelection {
    pub name: String,
    pub selector: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UpdateChange {
    pub name: String,
    pub old: String,
    pub new: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct UpdateSummary {
    pub updated: Vec<UpdateChange>,
    pub held: Vec<UpdateChange>,
}

pub fn parse_update_selector(arg: &str) -> Result<UpdateSelection, Diagnostic> {
    let bad = || {
        Diagnostic::new(
            Code::E108,
            format!("bad update target `{arg}`: expected `name` or `name@range`"),
        )
    };
    let arg = arg.trim();
    if arg.is_empty() {
        return Err(bad());
    }
    match arg.rfind('@').filter(|&i| i > 0) {
        None => {
            if arg == "@" {
                return Err(bad());
            }
            Ok(UpdateSelection { name: arg.to_string(), selector: None })
        }
        Some(i) => {
            let name = arg[..i].trim();
            let selector = arg[i + 1..].trim();
            if name.is_empty() || selector.is_empty() {
                return Err(bad());
            }
            Ok(UpdateSelection { name: name.to_string(), selector: Some(selector.to_string()) })
        }
    }
}

fn major_of(version: &str) -> Option<u64> {
    version.split('.').next()?.trim().parse::<u64>().ok()
}

fn locked_registry<'a>(lock: &'a ProjectDepLock, name: &str) -> Option<&'a LockedPackage> {
    lock.packages
        .iter()
        .find(|p| p.name == name && p.source.starts_with("registry:"))
}

fn registry_pins(lock: &ProjectDepLock) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    for p in &lock.packages {
        if p.source.starts_with("registry:") {
            out.insert(p.name.clone(), p.version.clone());
        }
    }
    out
}

fn manifest_ranges(configs: &[&ProjectConfig]) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    for config in configs {
        for (name, spec) in &config.dependencies {
            if let crate::project::DependencySpec::Semver { version, .. } = spec {
                out.entry(name.clone()).or_insert_with(|| version.clone());
            }
        }
    }
    out
}

fn update_overrides(
    ranges: &BTreeMap<String, String>,
    old: &ProjectDepLock,
    selections: &[UpdateSelection],
    update_all: bool,
) -> Result<(BTreeMap<String, String>, BTreeSet<String>), Diagnostic> {
    let mut wanted: BTreeMap<String, Option<String>> = BTreeMap::new();
    for s in selections {
        if wanted.contains_key(&s.name) {
            return Err(Diagnostic::new(
                Code::E108,
                format!("duplicate update target `{}`", s.name),
            ));
        }
        wanted.insert(s.name.clone(), s.selector.clone());
    }
    for name in wanted.keys() {
        if !ranges.contains_key(name) {
            return Err(Diagnostic::new(Code::E108, format!("package `{name}` is not a registry dependency (only registry ranges update)")));
        }
    }
    let mut overrides = BTreeMap::new();
    let mut explicit = BTreeSet::new();
    for name in ranges.keys() {
        match wanted.get(name) {
            Some(Some(selector)) => {
                if !crate::fetch::is_valid_range(selector) {
                    return Err(Diagnostic::new(Code::E108, format!("selector `{selector}` for package `{name}` is not a valid range (`*`, `latest`, `X.Y.Z`, `^`, `~`, `>=`); dist-tags are not resolved by this client")));
                }
                explicit.insert(name.clone());
                overrides.insert(name.clone(), selector.clone());
            }
            Some(None) => {}
            None => {
                if !update_all
                    && let Some(pinned) = locked_registry(old, name)
                {
                    overrides.insert(name.clone(), pinned.version.clone());
                }
            }
        }
    }
    Ok((overrides, explicit))
}

fn update_targets(
    ranges: &BTreeMap<String, String>,
    old: &ProjectDepLock,
    selections: &[UpdateSelection],
    update_all: bool,
) -> BTreeSet<String> {
    if update_all {
        return ranges.keys().cloned().collect();
    }
    let mut out: BTreeSet<String> = selections.iter().map(|s| s.name.clone()).collect();
    for name in ranges.keys() {
        if locked_registry(old, name).is_none() {
            out.insert(name.clone());
        }
    }
    out
}

fn summarize_update(old: &ProjectDepLock, new: &ProjectDepLock) -> Vec<UpdateChange> {
    let mut updated = Vec::new();
    for p in &new.packages {
        if !p.source.starts_with("registry:") {
            continue;
        }
        match locked_registry(old, &p.name) {
            Some(o)
                if o.version == p.version
                    && o.checksum == p.checksum
                    && o.artifact_digest == p.artifact_digest => {}
            Some(o) => updated.push(UpdateChange {
                name: p.name.clone(),
                old: o.version.clone(),
                new: p.version.clone(),
            }),
            None => updated.push(UpdateChange {
                name: p.name.clone(),
                old: "none".to_string(),
                new: p.version.clone(),
            }),
        }
    }
    updated.sort_by(|a, b| a.name.cmp(&b.name));
    updated
}

fn hold_major_moves(
    old: &ProjectDepLock,
    candidate: &ProjectDepLock,
    targets: &BTreeSet<String>,
    explicit: &BTreeSet<String>,
    allow_major: bool,
    overrides: &mut BTreeMap<String, String>,
) -> Vec<UpdateChange> {
    if allow_major {
        return Vec::new();
    }
    let mut held = Vec::new();
    for name in targets {
        if explicit.contains(name) {
            continue;
        }
        let old_version = locked_registry(old, name).map(|p| p.version.as_str()).unwrap_or_default();
        let new_version = candidate
            .packages
            .iter()
            .find(|p| p.name == *name)
            .map(|p| p.version.as_str())
            .unwrap_or_default();
        if old_version.is_empty() || new_version.is_empty() || old_version == new_version {
            continue;
        }
        let crossed = match (major_of(old_version), major_of(new_version)) {
            (Some(a), Some(b)) => a != b,
            _ => false,
        };
        if crossed {
            overrides.insert(name.clone(), old_version.to_string());
            held.push(UpdateChange {
                name: name.clone(),
                old: old_version.to_string(),
                new: new_version.to_string(),
            });
        }
    }
    held.sort_by(|a, b| a.name.cmp(&b.name));
    held
}

fn with_update_engine_remedy(err: Diagnostic) -> Diagnostic {
    if err.code == Code::E114 || err.message.contains("for engine") {
        return err.with_hint("upgrade the toolchain to a version the range admits, or relax the required range and run `rnx update` again");
    }
    err
}

impl ProjectDepLock {
    pub fn update_lock(
        root: &Path,
        config: &ProjectConfig,
        prefer: crate::native::NativePrefer,
        selections: &[UpdateSelection],
        allow_major: bool,
    ) -> Result<(ProjectDepLock, UpdateSummary), Diagnostic> {
        let old = ProjectDepLock::load(root)?.ok_or_else(|| {
            Diagnostic::new(Code::E108, "Project.deplock not found, run 'rnx lock'")
        })?;
        let ranges = manifest_ranges(std::slice::from_ref(&config));
        let update_all = selections.is_empty();
        let (mut overrides, explicit) = update_overrides(&ranges, &old, selections, update_all)?;
        let targets = update_targets(&ranges, &old, selections, update_all);
        let have = existing_have(root);
        let mut candidate = nodes_to_lock(
            collect_graph(root, config, &have, prefer, &overrides, &BTreeMap::new())
                .map_err(with_update_engine_remedy)?,
            None,
        )?;
        let held = hold_major_moves(&old, &candidate, &targets, &explicit, allow_major, &mut overrides);
        if !held.is_empty() {
            candidate = nodes_to_lock(
                collect_graph(root, config, &have, prefer, &overrides, &BTreeMap::new())
                    .map_err(with_update_engine_remedy)?,
                None,
            )?;
        }
        candidate.sysroots = old.sysroots.clone();
        stamp_grants(&mut candidate, config)?;
        let updated = summarize_update(&old, &candidate);
        merge_std_pins(root, &mut candidate);
        Ok((candidate, UpdateSummary { updated, held }))
    }

    pub fn update_workspace_lock(
        ws_root: &Path,
        members: &BTreeMap<String, (PathBuf, Arc<ProjectConfig>)>,
        prefer: crate::native::NativePrefer,
        selections: &[UpdateSelection],
        allow_major: bool,
    ) -> Result<(ProjectDepLock, UpdateSummary), Diagnostic> {
        let old = ProjectDepLock::load(ws_root)?.ok_or_else(|| {
            Diagnostic::new(Code::E108, "Project.deplock not found, run 'rnx lock'")
        })?;
        let configs: Vec<&ProjectConfig> = members.values().map(|(_, c)| &**c).collect();
        let ranges = manifest_ranges(&configs);
        let update_all = selections.is_empty();
        let (mut overrides, explicit) = update_overrides(&ranges, &old, selections, update_all)?;
        let targets = update_targets(&ranges, &old, selections, update_all);
        let have = existing_have(ws_root);
        let mut candidate = nodes_to_lock(
            collect_workspace_graph(ws_root, members, &have, prefer, &overrides, &BTreeMap::new())
                .map_err(with_update_engine_remedy)?,
            None,
        )?;
        let held = hold_major_moves(&old, &candidate, &targets, &explicit, allow_major, &mut overrides);
        if !held.is_empty() {
            candidate = nodes_to_lock(
                collect_workspace_graph(ws_root, members, &have, prefer, &overrides, &BTreeMap::new())
                    .map_err(with_update_engine_remedy)?,
                None,
            )?;
        }
        candidate.sysroots = old.sysroots.clone();
        let grants = workspace_grants(ws_root, members)?;
        stamp_grants_set(&mut candidate, &grants);
        let updated = summarize_update(&old, &candidate);
        merge_std_pins(ws_root, &mut candidate);
        Ok((candidate, UpdateSummary { updated, held }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tree(tag: &str) -> crate::scratch::Scratch {
        let dir = crate::scratch::dir(&format!("lock-{tag}"));
        std::fs::create_dir_all(dir.join("dep").join("src")).unwrap();
        std::fs::create_dir_all(dir.join("app").join("src")).unwrap();
        std::fs::write(
            dir.join("dep").join("Project.config"),
            "export default {\n    project: {\n        name: \"dep\",\n        version: \"0.2.0\"\n    },\n    entries: { main: \"src/lib.rnx\" }\n}",
        )
        .unwrap();
        std::fs::write(dir.join("dep").join("src").join("lib.rnx"), "fn f(): Int { return 1; }\n").unwrap();
        std::fs::write(
            dir.join("app").join("Project.config"),
            "export default {\n    project: {\n        name: \"app\",\n        version: \"0.1.0\"\n    },\n    entries: { main: \"src/main.rnx\" },\n    dependencies: {\n        dep: { path: \"../dep\" }\n    }\n}\n",
        )
        .unwrap();
        std::fs::write(dir.join("app").join("src").join("main.rnx"), "fn Main(): Int { return 0; }\n").unwrap();
        dir
    }

    #[test]
    fn lock_roundtrip_is_sorted_and_deterministic() {
        let dir = tree("round");
        let root = dir.join("app");
        let cfg = ProjectConfig::load_from_dir(&root).unwrap().unwrap();
        let lock = ProjectDepLock::resolve(&root, &cfg).unwrap();
        assert_eq!(lock.packages.len(), 2);
        assert_eq!(lock.packages[0].name, "app");
        assert_eq!(lock.packages[0].source, "root");
        assert_eq!(lock.packages[0].dependencies, vec!["dep 0.2.0".to_string()]);
        assert_eq!(lock.packages[1].name, "dep");
        assert!(lock.packages[1].source.starts_with("path:"));
        assert_eq!(lock.packages[1].checksum.len(), 64);
        let text = lock.to_rnx();
        let again = ProjectDepLock::resolve(&root, &cfg).unwrap().to_rnx();
        assert_eq!(text, again);
        let parsed = ProjectDepLock::parse(&text).unwrap();
        assert_eq!(parsed, lock);
        verify_lock(&root, &cfg, &parsed).unwrap();
    }

    #[test]
    fn dependency_alias_cycle_is_a_diagnostic_not_a_panic() {
        let dir = tree("alias-cycle");
        let root = dir.join("app");
        let cfg = ProjectConfig::load_from_dir(&root).unwrap().unwrap();
        let mut edited = (*cfg).clone();
        edited.dependencies.insert(
            "aa".to_string(),
            crate::project::DependencySpec::Alias { package: "bb".to_string(), version: None },
        );
        edited.dependencies.insert(
            "bb".to_string(),
            crate::project::DependencySpec::Alias { package: "aa".to_string(), version: None },
        );
        let err = ProjectDepLock::resolve(&root, &edited).unwrap_err();
        assert_eq!(err.code, Code::E108, "{err:?}");
        assert!(err.message.contains("dependency alias cycle"), "{}", err.message);
    }

    #[test]
    fn b1_dynamic_requires_written_and_empty_omitted() {
        let dir = tree("b1-dyn");
        std::fs::write(
            dir.join("dep").join("src").join("lib.rnx"),
            "fn f(): Int {\n    File.readText(unknownPath);\n    return 0;\n}\n",
        )
        .unwrap();
        let root = dir.join("app");
        let cfg = ProjectConfig::load_from_dir(&root).unwrap().unwrap();
        let lock = ProjectDepLock::resolve(&root, &cfg).unwrap();
        let dep = lock.packages.iter().find(|p| p.name == "dep").unwrap();
        assert_eq!(dep.requires, vec!["fs:read:*".to_string()]);
        assert_eq!(dep.dynamic_requires, vec!["fs:read:*".to_string()]);
        let app = lock.packages.iter().find(|p| p.name == "app").unwrap();
        assert!(app.dynamic_requires.is_empty());
        let text = lock.to_rnx();
        assert!(text.contains("dynamicRequires: [\"fs:read:*\"]"), "{text}");
        assert!(!text.contains("dynamicRequires: []"), "{text}");
        let parsed = ProjectDepLock::parse(&text).unwrap();
        assert_eq!(parsed, lock);
        let have = existing_have(&root);
        let nodes = collect_graph(
            &root,
            &cfg,
            &have,
            crate::native::NativePrefer::from_env(),
            &BTreeMap::new(),
            &BTreeMap::new(),
        )
        .unwrap();
        let mut sidecar = TraceSidecar::new();
        nodes_to_lock(nodes, Some(&mut sidecar)).unwrap();
        let dep_traces = &sidecar["dep"];
        assert_eq!(dep_traces["fs:read:*"].len(), 1);
        assert!(dep_traces["fs:read:*"][0].is_dynamic);
        assert!(sidecar["app"].is_empty());
        let mut tampered = parsed;
        tampered
            .packages
            .iter_mut()
            .find(|p| p.name == "dep")
            .unwrap()
            .dynamic_requires
            .clear();
        let err = verify_lock(&root, &cfg, &tampered).unwrap_err();
        assert!(err.message.contains("dynamicRequires"), "{}", err.message);
    }

    #[test]
    fn grants_hash_stable_under_reorder_dup_and_reason_edit() {
        let decl = |perm: &str, reason: Option<&str>| PermissionDecl {
            perm: perm.to_string(),
            reason: reason.map(str::to_string),
        };
        let a = canonical_grants(Some(&[
            decl("net:connect:EXAMPLE.com:443", Some("one")),
            decl("fs:read:/tmp/x.txt", None),
            decl("net:http:HTTPS://EXAMPLE.com/Path", None),
        ]))
        .unwrap();
        let b = canonical_grants(Some(&[
            decl("fs:read:/tmp/x.txt", Some("changed reason")),
            decl("net:http:https://example.com/Path", None),
            decl("net:connect:example.com:443", Some("two")),
            decl("net:connect:example.com:443", None),
        ]))
        .unwrap();
        assert_eq!(a, b);
        assert_eq!(grants_hash_of(&a), grants_hash_of(&b));
        assert!(a.contains("net:connect:example.com:443"), "{a:?}");
        assert!(a.contains("net:http:https://example.com/Path"), "{a:?}");
        let case_sensitive = canonical_grants(Some(&[decl("env:read:My_Var", None)])).unwrap();
        assert!(case_sensitive.contains("env:read:My_Var"), "{case_sensitive:?}");
    }

    #[test]
    fn grants_edit_without_relock_fails_verify() {
        let dir = tree("grants-edit");
        let root = dir.join("app");
        let cfg = ProjectConfig::load_from_dir(&root).unwrap().unwrap();
        let lock = ProjectDepLock::resolve(&root, &cfg).unwrap();
        verify_lock(&root, &cfg, &lock).unwrap();
        let mut edited = (*cfg).clone();
        edited.permissions = Some(vec![PermissionDecl {
            perm: "fs:read:/tmp/secret.txt".to_string(),
            reason: None,
        }]);
        let err = verify_lock(&root, &edited, &lock).unwrap_err();
        assert_eq!(err.code, diagnostics::Code::E108);
        assert!(err.message.contains("grantsHash"), "{}", err.message);
    }

    #[test]
    fn malformed_grants_hash_fails_verify() {
        let dir = tree("grants-hash");
        let root = dir.join("app");
        let cfg = ProjectConfig::load_from_dir(&root).unwrap().unwrap();
        let mut lock = ProjectDepLock::resolve(&root, &cfg).unwrap();
        lock.grants_hash = Some("sha256:not-hex".to_string());
        let err = verify_lock(&root, &cfg, &lock).unwrap_err();
        assert_eq!(err.code, diagnostics::Code::E108);
        assert!(err.message.contains("grantsHash"), "{}", err.message);
        lock.grants_hash = None;
        let err = verify_lock(&root, &cfg, &lock).unwrap_err();
        assert!(err.message.contains("grantsHash"), "{}", err.message);
    }

    #[test]
    fn hand_edited_requires_wider_and_narrower_fail() {
        let dir = tree("requires-edit");
        let root = dir.join("app");
        let cfg = ProjectConfig::load_from_dir(&root).unwrap().unwrap();
        let lock = ProjectDepLock::resolve(&root, &cfg).unwrap();
        verify_lock(&root, &cfg, &lock).unwrap();

        let mut wider = lock.clone();
        wider
            .packages
            .iter_mut()
            .find(|p| p.name == "app")
            .unwrap()
            .effective_requires
            .push("fs:write:/tmp/evil.txt".to_string());
        let err = verify_lock(&root, &cfg, &wider).unwrap_err();
        assert!(err.message.contains("effectiveRequires"), "{}", err.message);
        assert!(err.message.contains("app"), "{}", err.message);

        let mut wider_own = lock.clone();
        wider_own
            .packages
            .iter_mut()
            .find(|p| p.name == "dep")
            .unwrap()
            .requires
            .push("process:spawn:sh".to_string());
        let err = verify_lock(&root, &cfg, &wider_own).unwrap_err();
        assert!(err.message.contains("requires mismatch for package `dep`"), "{}", err.message);

        let sink_tree = tree("requires-sink");
        let sroot = sink_tree.join("app");
        std::fs::write(
            sink_tree.join("dep").join("src").join("lib.rnx"),
            "export fn f(): Int {\n    File.open(\"/tmp/chain.txt\", FileMode.Read);\n    return 0;\n}\n",
        )
        .unwrap();
        let scfg = ProjectConfig::load_from_dir(&sroot).unwrap().unwrap();
        let slock = ProjectDepLock::resolve(&sroot, &scfg).unwrap();
        let mut narrower = slock.clone();
        narrower
            .packages
            .iter_mut()
            .find(|p| p.name == "dep")
            .unwrap()
            .effective_requires
            .clear();
        let err = verify_lock(&sroot, &scfg, &narrower).unwrap_err();
        assert!(err.message.contains("effectiveRequires"), "{}", err.message);
        assert!(err.message.contains("fs:read:/tmp/chain.txt"), "{}", err.message);
    }

    #[test]
    fn tier_hand_edit_fails_verify() {
        let sink_tree = tree("tier-edit");
        let sroot = sink_tree.join("app");
        std::fs::write(
            sink_tree.join("dep").join("src").join("lib.rnx"),
            "export fn f(): Int {\n    File.open(\"/tmp/chain.txt\", FileMode.Read);\n    return 0;\n}\n",
        )
        .unwrap();
        let scfg = ProjectConfig::load_from_dir(&sroot).unwrap().unwrap();
        let mut lock = ProjectDepLock::resolve(&sroot, &scfg).unwrap();
        lock.packages
            .iter_mut()
            .find(|p| p.name == "dep")
            .unwrap()
            .tier = "pure".to_string();
        let err = verify_lock(&sroot, &scfg, &lock).unwrap_err();
        assert_eq!(err.code, diagnostics::Code::E108);
        assert!(err.message.contains("tier mismatch"), "{}", err.message);
        assert!(err.message.contains("dep"), "{}", err.message);
    }

    #[test]
    fn extra_locked_package_fails_verify() {
        let dir = tree("extra-pkg");
        let root = dir.join("app");
        let cfg = ProjectConfig::load_from_dir(&root).unwrap().unwrap();
        let mut lock = ProjectDepLock::resolve(&root, &cfg).unwrap();
        let mut ghost = lock.packages[0].clone();
        ghost.name = "ghost".to_string();
        lock.packages.push(ghost);
        let err = verify_lock(&root, &cfg, &lock).unwrap_err();
        assert_eq!(err.code, diagnostics::Code::E108);
        assert!(err.message.contains("extra package `ghost`"), "{}", err.message);
    }

    #[test]
    fn resolve_merges_project_std_pin_and_preserves_it_after_pin_deletion() {
        let dir = tree("stdpin");
        let root = dir.join("app");
        let pin_path = root.join(".rnx-cache").join("std-pin.json");
        std::fs::create_dir_all(pin_path.parent().unwrap()).unwrap();
        std::fs::write(
            &pin_path,
            "{\"version\": 1, \"date\": 1, \"registry\": \"http://127.0.0.1:9\", \"packages\": {\"@std/bytes\": \"0.6.0\"}}",
        )
        .unwrap();
        let cfg = ProjectConfig::load_from_dir(&root).unwrap().unwrap();
        let lock = ProjectDepLock::resolve(&root, &cfg).unwrap();
        let bytes = lock
            .packages
            .iter()
            .find(|p| p.name == "@std/bytes")
            .expect("project pin recorded by resolve");
        assert_eq!(bytes.version, "0.6.0");
        assert_eq!(bytes.source, "registry:@std/bytes@0.6.0");
        verify_lock(&root, &cfg, &lock).unwrap();
        lock.write(&root).unwrap();
        std::fs::remove_file(&pin_path).unwrap();
        let again = ProjectDepLock::resolve(&root, &cfg).unwrap();
        assert_eq!(
            again.std_version("@std/bytes"),
            Some("0.6.0".to_string()),
            "@std pin survives in deplock after the cache pin is deleted"
        );
        verify_lock(&root, &cfg, &again).unwrap();
    }

    #[test]
    fn parse_v3_capabilities_shim_and_v4_emission() {
        let v3 = "export default {\n    version: 3,\n    packages: [\n        {\n            name: \"old\",\n            version: \"1.0.0\",\n            source: \"path:../old\",\n            checksum: \"abc\",\n            dependencies: [],\n            tier: \"ambient\",\n            capabilities: [\"fs:read:/tmp/x.txt\"]\n        }\n    ]\n}\n";
        let lock = ProjectDepLock::parse(v3).unwrap();
        assert_eq!(lock.version, 3);
        assert_eq!(lock.packages[0].requires, vec!["fs:read:/tmp/x.txt".to_string()]);
        assert_eq!(lock.packages[0].effective_requires, lock.packages[0].requires);
        assert!(lock.packages[0].dynamic_requires.is_empty());
        assert!(lock.grants.is_empty());
        assert_eq!(lock.grants_hash, None);
        let text = lock.to_rnx();
        assert!(text.contains("version: 4"), "{text}");
        assert!(text.contains("grants: []"), "{text}");
        assert!(text.contains("grantsHash: \"sha256:"), "{text}");
        assert!(text.contains("requires: [\"fs:read:/tmp/x.txt\"]"), "{text}");
        assert!(text.contains("effectiveRequires: [\"fs:read:/tmp/x.txt\"]"), "{text}");
        assert!(!text.contains("dynamicRequires"), "{text}");
        let again = ProjectDepLock::parse(&text).unwrap();
        assert_eq!(again.version, LOCK_VERSION);
        assert_eq!(again.packages[0].requires, lock.packages[0].requires);
        assert_eq!(
            again.grants_hash,
            Some(grants_hash_of(&BTreeSet::new()))
        );
        assert!(
            text.find("version:") < text.find("grants:") && text.find("grantsHash:") < text.find("packages:"),
            "{text}"
        );
    }

    #[test]
    fn semver_dep_locks_from_registry() {
        let (_guard, _cache) = crate::fetch::testkit::isolate_cache("deplock-reg");
        let (manifest, pairs, digest, _pc, _main) =
            crate::fetch::testkit::fixture_tree("@acme/widget", "1.2.0");
        let node = crate::fetch::testkit::node_json("@acme/widget", "1.2.0", &digest, false);
        let server = crate::fetch::testkit::MockRegistry::start(
            crate::fetch::testkit::MockConfig {
                version_spec: 0,
                capabilities: vec!["tombstones"],
                resolve_status: 200,
                resolve_body: crate::fetch::testkit::resolve_json_static(&[node]),
                manifest_status: 200,
                fallback_tarball: Vec::new(),
                manifest_error: String::new(),
                manifest_override: Some(manifest),
                chunk_override: Some(pairs),
            },
        );
        let dir = crate::scratch::dir("lock");
        let root = dir.join("app");
        std::fs::create_dir_all(root.join("src")).unwrap();
        std::fs::write(
            root.join("Project.config"),
            format!(
                "export default {{\n    project: {{\n        name: \"app\",\n        version: \"0.1.0\"\n    }},\n    dependencies: {{\n        \"@acme/widget\": {{ version: \"^1.0.0\" }}\n    }},\n    registry: {{ url: \"{}\" }}\n}}\n",
                server.base
            ),
        )
        .unwrap();
        std::fs::write(root.join("src").join("main.rnx"), "fn Main(): Int { return 0; }\n").unwrap();
        let cfg = crate::project::ProjectConfig::load_from_dir(&root).unwrap().unwrap();
        let lock = ProjectDepLock::resolve(&root, &cfg).unwrap();
        assert_eq!(lock.packages.len(), 2);
        let widget = lock.packages.iter().find(|p| p.name == "@acme/widget").unwrap();
        assert_eq!(widget.version, "1.2.0");
        assert_eq!(widget.source, "registry:@acme/widget@1.2.0");
        assert_eq!(widget.checksum, digest);
        verify_lock(&root, &cfg, &lock).unwrap();
    }

    #[test]
    fn verify_rejects_tamper_and_missing_entries() {
        let dir = tree("tamper");
        let root = dir.join("app");
        let cfg = ProjectConfig::load_from_dir(&root).unwrap().unwrap();
        let mut lock = ProjectDepLock::resolve(&root, &cfg).unwrap();
        std::fs::write(dir.join("dep").join("src").join("lib.rnx"), "fn f(): Int { return 2; }\n").unwrap();
        let e = verify_lock(&root, &cfg, &lock).unwrap_err();
        assert!(e.message.contains("checksum mismatch"), "{}", e.message);
        lock.packages.retain(|p| p.name != "dep");
        let e = verify_lock(&root, &cfg, &lock).unwrap_err();
        assert!(e.message.contains("not found in Project.deplock"), "{}", e.message);
    }

    fn native_tree(tag: &str, deps: &str, extra: &str) -> (crate::scratch::Scratch, std::path::PathBuf) {
        let dir = crate::scratch::dir(&format!("lock-native-{tag}"));
        let root = dir.join("app");
        std::fs::create_dir_all(root.join("src")).unwrap();
        std::fs::write(
            root.join("Project.config"),
            format!(
                "export default {{\n    project: {{\n        name: \"app\",\n        version: \"0.1.0\"\n    }},\n    dependencies: {{\n{deps}    }}{extra}}}\n"
            ),
        )
        .unwrap();
        std::fs::write(root.join("src").join("main.rnx"), "fn Main(): Int { return 0; }\n").unwrap();
        (dir, root)
    }

    fn stub_pkg_config(tag: &str, version: &str) -> crate::scratch::Scratch {
        let dir = crate::scratch::dir(&format!("lock-pkgcfg-{tag}"));
        let path = dir.join("pkg-config");
        std::fs::write(
            &path,
            format!("#!/bin/sh\nif [ \"$1\" = \"--modversion\" ]; then echo \"{version}\"; exit 0; fi\nexit 1\n"),
        )
        .unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mut perms = std::fs::metadata(&path).unwrap().permissions();
            perms.set_mode(0o755);
            std::fs::set_permissions(&path, perms).unwrap();
        }
        dir
    }

    struct PathPrepend {
        prev: Option<String>,
    }

    impl Drop for PathPrepend {
        fn drop(&mut self) {
            unsafe {
                match &self.prev {
                    Some(p) => std::env::set_var("PATH", p),
                    None => std::env::remove_var("PATH"),
                }
            }
        }
    }

    fn prepend_path(dir: &std::path::Path) -> PathPrepend {
        let prev = std::env::var("PATH").ok();
        let next = match &prev {
            Some(p) if !p.is_empty() => format!("{}:{p}", dir.display()),
            _ => dir.display().to_string(),
        };
        unsafe {
            std::env::set_var("PATH", next);
        }
        PathPrepend { prev }
    }

    #[test]
    fn native_system_choice_records_installed_version() {
        let _guard = crate::native::test_path_guard();
        let stub = stub_pkg_config("sys", "1.2.13");
        let _path = prepend_path(&stub);
        let (_dir, root) = native_tree("sys", "        zlib: { native: \"z\", system: true, version: \">=1.0.0\" }\n", "");
        let cfg = ProjectConfig::load_from_dir(&root).unwrap().unwrap();
        let lock =
            ProjectDepLock::resolve_with(&root, &cfg, crate::native::NativePrefer::None).unwrap();
        let zlib = lock.packages.iter().find(|p| p.name == "zlib").unwrap();
        assert_eq!(zlib.source, "native:z+system");
        assert_eq!(zlib.version, "1.2.13");
        verify_lock_with(&root, &cfg, &lock, crate::native::NativePrefer::None).unwrap();
    }

    #[test]
    fn native_system_mismatch_fails_closed_naming_versions() {
        let _guard = crate::native::test_path_guard();
        let stub = stub_pkg_config("mismatch", "1.2.13");
        let _path = prepend_path(&stub);
        let (_dir, root) = native_tree("mismatch", "        zlib: { native: \"z\", system: true, version: \">=9.0.0\" }\n", "");
        let cfg = ProjectConfig::load_from_dir(&root).unwrap().unwrap();
        let err = ProjectDepLock::resolve_with(&root, &cfg, crate::native::NativePrefer::None).unwrap_err();
        assert_eq!(err.code, diagnostics::Code::E108);
        assert!(err.message.contains("1.2.13"), "{}", err.message);
        assert!(err.message.contains(">=9.0"), "{}", err.message);
    }

    #[test]
    fn native_prefer_bundled_overrides_system_declaration() {
        let _guard = crate::native::test_path_guard();
        let stub = stub_pkg_config("prefer", "1.2.13");
        let _path = prepend_path(&stub);
        let (_dir, root) = native_tree("prefer", "        zlib: { native: \"z\", system: true }\n", "");
        let cfg = ProjectConfig::load_from_dir(&root).unwrap().unwrap();
        let lock =
            ProjectDepLock::resolve_with(&root, &cfg, crate::native::NativePrefer::Bundled).unwrap();
        let zlib = lock.packages.iter().find(|p| p.name == "zlib").unwrap();
        assert_eq!(zlib.source, "native:z");
        let err =
            verify_lock_with(&root, &cfg, &lock, crate::native::NativePrefer::None).unwrap_err();
        assert!(err.message.contains("source mismatch"), "{}", err.message);
    }

    #[test]
    fn native_pin_repins_transitive_source_and_rejects_strays() {
        let _guard = crate::native::test_path_guard();
        let stub = stub_pkg_config("pin", "3.0.0");
        let _path = prepend_path(&stub);
        let (_dir, root) = native_tree(
            "pin",
            "        zlib: { native: \"z\", system: true }\n",
            ",\n    native: { zlib: { system: false } }\n",
        );
        let cfg = ProjectConfig::load_from_dir(&root).unwrap().unwrap();
        let lock =
            ProjectDepLock::resolve_with(&root, &cfg, crate::native::NativePrefer::None).unwrap();
        let zlib = lock.packages.iter().find(|p| p.name == "zlib").unwrap();
        assert_eq!(zlib.source, "native:z");
        let (_dir2, root2) = native_tree(
            "pin-stray",
            "        zlib: { native: \"z\", system: true }\n",
            ",\n    native: { nosuch: { system: true } }\n",
        );
        let cfg2 = ProjectConfig::load_from_dir(&root2).unwrap().unwrap();
        let err = ProjectDepLock::resolve_with(&root2, &cfg2, crate::native::NativePrefer::None).unwrap_err();
        assert_eq!(err.code, diagnostics::Code::E108);
        assert!(err.message.contains("nosuch"), "{}", err.message);
    }

    #[test]
    fn native_from_records_title_choice() {
        let _guard = crate::native::test_path_guard();
        let (_dir, root) = native_tree(
            "from",
            "        codec: { native: \"codec\", from: \"libcodec.so\" }\n",
            ",\n    artifacts: \"ghcr.io/org/demo\"\n",
        );
        let cfg = ProjectConfig::load_from_dir(&root).unwrap().unwrap();
        let lock =
            ProjectDepLock::resolve_with(&root, &cfg, crate::native::NativePrefer::None).unwrap();
        let codec = lock.packages.iter().find(|p| p.name == "codec").unwrap();
        assert_eq!(codec.source, "native:codec#libcodec.so");
        verify_lock_with(&root, &cfg, &lock, crate::native::NativePrefer::None).unwrap();
    }

    fn update_app(
        tag: &str,
        deps: &str,
        extra: &str,
        registry: &str,
    ) -> (crate::scratch::Scratch, std::path::PathBuf) {
        let dir = crate::scratch::dir(&format!("update-{tag}"));
        let root = dir.join("app");
        std::fs::create_dir_all(root.join("src")).unwrap();
        std::fs::write(
            root.join("Project.config"),
            format!(
                "export default {{\n    project: {{\n        name: \"app\",\n        version: \"0.1.0\"\n    }},\n    dependencies: {{\n{deps}    }}{extra},\n    registry: {{ url: \"{registry}\" }}\n}}\n"
            ),
        )
        .unwrap();
        std::fs::write(
            root.join("src").join("main.rnx"),
            "fn Main(): Int { return 0; }\n",
        )
        .unwrap();
        (dir, root)
    }

    fn update_point_registry(root: &std::path::Path, deps: &str, extra: &str, registry: &str) {
        std::fs::write(
            root.join("Project.config"),
            format!(
                "export default {{\n    project: {{\n        name: \"app\",\n        version: \"0.1.0\"\n    }},\n    dependencies: {{\n{deps}    }}{extra},\n    registry: {{ url: \"{registry}\" }}\n}}\n"
            ),
        )
        .unwrap();
    }

    fn update_mock(
        version: &str,
        full: &str,
        engine: &str,
    ) -> (String, Vec<(String, Vec<u8>)>, String, String) {
        let n: u32 = version.bytes().map(u32::from).sum();
        let main = format!("export fn hello(): Int {{ return {n}; }}\n").into_bytes();
        let (manifest, pairs, digest, _, _) =
            crate::fetch::testkit::fixture_tree_with_main(full, version, &main);
        let node = if engine.is_empty() {
            crate::fetch::testkit::node_json(full, version, &digest, false)
        } else {
            crate::fetch::testkit::node_engine_json(full, version, &digest, false, engine)
        };
        (manifest, pairs, digest, node)
    }

    #[test]
    fn update_selector_parsing() {
        let s = parse_update_selector("widget").unwrap();
        assert_eq!(s.name, "widget");
        assert_eq!(s.selector, None);
        let s = parse_update_selector("@acme/widget").unwrap();
        assert_eq!(s.name, "@acme/widget");
        assert_eq!(s.selector, None);
        let s = parse_update_selector("widget@^1.0.0").unwrap();
        assert_eq!(s.name, "widget");
        assert_eq!(s.selector.as_deref(), Some("^1.0.0"));
        let s = parse_update_selector("@acme/widget@1.2.3").unwrap();
        assert_eq!(s.name, "@acme/widget");
        assert_eq!(s.selector.as_deref(), Some("1.2.3"));
        let s = parse_update_selector("widget@latest").unwrap();
        assert_eq!(s.selector.as_deref(), Some("latest"));
        for bad in ["", "@", "widget@", "@widget@"] {
            assert!(parse_update_selector(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn update_rewrites_lock_with_new_digest() {
        let (_guard, _cache) = crate::fetch::testkit::isolate_cache("update-rewrite");
        let (manifest_a, pairs_a, digest_a, node_a) = update_mock("1.2.0", "@acme/widget", "");
        let (manifest_b, pairs_b, digest_b, node_b) = update_mock("1.3.0", "@acme/widget", "");
        assert_ne!(digest_a, digest_b);
        let server_a =
            crate::fetch::testkit::MockRegistry::start(crate::fetch::testkit::MockConfig {
                version_spec: 0,
                capabilities: vec!["tombstones"],
                resolve_status: 200,
                resolve_body: crate::fetch::testkit::resolve_json_static(&[node_a]),
                manifest_status: 200,
                fallback_tarball: Vec::new(),
                manifest_error: String::new(),
                manifest_override: Some(manifest_a),
                chunk_override: Some(pairs_a),
            });
        let deps = "        \"@acme/widget\": { version: \"^1.0.0\" }\n";
        let (_dir, root) = update_app("rewrite", deps, "", &server_a.base);
        let cfg = ProjectConfig::load_from_dir(&root).unwrap().unwrap();
        let old = ProjectDepLock::resolve(&root, &cfg).unwrap();
        old.write(&root).unwrap();
        let server_b =
            crate::fetch::testkit::MockRegistry::start(crate::fetch::testkit::MockConfig {
                version_spec: 0,
                capabilities: vec!["tombstones"],
                resolve_status: 200,
                resolve_body: crate::fetch::testkit::resolve_json_static(&[node_b]),
                manifest_status: 200,
                fallback_tarball: Vec::new(),
                manifest_error: String::new(),
                manifest_override: Some(manifest_b),
                chunk_override: Some(pairs_b),
            });
        update_point_registry(&root, deps, "", &server_b.base);
        let cfg_b = ProjectConfig::load_from_dir(&root).unwrap().unwrap();
        let (new_lock, summary) = ProjectDepLock::update_lock(
            &root,
            &cfg_b,
            crate::native::NativePrefer::None,
            &[],
            false,
        )
        .unwrap();
        assert_eq!(summary.updated.len(), 1);
        assert_eq!(summary.updated[0].name, "@acme/widget");
        assert_eq!(summary.updated[0].old, "1.2.0");
        assert_eq!(summary.updated[0].new, "1.3.0");
        assert!(summary.held.is_empty());
        let widget = new_lock
            .packages
            .iter()
            .find(|p| p.name == "@acme/widget")
            .unwrap();
        assert_eq!(widget.version, "1.3.0");
        assert_eq!(widget.source, "registry:@acme/widget@1.3.0");
        assert_eq!(widget.checksum, digest_b);
        verify_lock(&root, &cfg_b, &new_lock).unwrap();
    }

    #[test]
    fn update_noop_when_current() {
        let (_guard, _cache) = crate::fetch::testkit::isolate_cache("update-noop");
        let (manifest, pairs, digest, node) = update_mock("1.2.0", "@acme/widget", "");
        let server =
            crate::fetch::testkit::MockRegistry::start(crate::fetch::testkit::MockConfig {
                version_spec: 0,
                capabilities: vec!["tombstones"],
                resolve_status: 200,
                resolve_body: crate::fetch::testkit::resolve_json_static(&[node]),
                manifest_status: 200,
                fallback_tarball: Vec::new(),
                manifest_error: String::new(),
                manifest_override: Some(manifest),
                chunk_override: Some(pairs),
            });
        let deps = "        \"@acme/widget\": { version: \"^1.0.0\" }\n";
        let (_dir, root) = update_app("noop", deps, "", &server.base);
        let cfg = ProjectConfig::load_from_dir(&root).unwrap().unwrap();
        let old = ProjectDepLock::resolve(&root, &cfg).unwrap();
        old.write(&root).unwrap();
        assert_eq!(
            old.packages
                .iter()
                .find(|p| p.name == "@acme/widget")
                .unwrap()
                .checksum,
            digest
        );
        let (new_lock, summary) =
            ProjectDepLock::update_lock(&root, &cfg, crate::native::NativePrefer::None, &[], false)
                .unwrap();
        assert!(summary.updated.is_empty());
        assert!(summary.held.is_empty());
        assert_eq!(new_lock.to_rnx(), old.to_rnx());
    }

    fn dir_snapshot(root: &std::path::Path) -> Vec<(String, Vec<u8>)> {
        let mut out = Vec::new();
        let mut stack = vec![root.to_path_buf()];
        while let Some(dir) = stack.pop() {
            let mut entries: Vec<std::path::PathBuf> =
                std::fs::read_dir(&dir).unwrap().map(|e| e.unwrap().path()).collect();
            entries.sort();
            for path in entries {
                if path.is_dir() {
                    stack.push(path);
                } else {
                    let rel = path.strip_prefix(root).unwrap().to_string_lossy().into_owned();
                    out.push((rel, std::fs::read(&path).unwrap()));
                }
            }
        }
        out.sort();
        out
    }

    fn offline_registry_app(tag: &str) -> (crate::scratch::Scratch, std::path::PathBuf) {
        let dead = "http://127.0.0.1:9";
        let dir = crate::scratch::dir(&format!("verify-offline-{tag}"));
        let root = dir.join("app");
        std::fs::create_dir_all(root.join("src")).unwrap();
        std::fs::write(
            root.join("Project.config"),
            format!(
                "export default {{\n    project: {{\n        name: \"app\",\n        version: \"0.1.0\"\n    }},\n    dependencies: {{\n        \"@acme/widget\": {{ version: \"^1.0.0\" }}\n    }},\n    registry: {{ url: \"{dead}\" }}\n}}\n"
            ),
        )
        .unwrap();
        std::fs::write(root.join("src").join("main.rnx"), "fn Main(): Int { return 0; }\n").unwrap();
        (dir, root)
    }

    fn plant_widget_cache(integrity: &str) {
        crate::fetch::testkit::plant_store_package(
            "@acme/widget",
            "1.2.0",
            integrity,
            "",
            "export fn hello(): Int { return 1; }\n",
        );
    }

    fn offline_lock(root: &std::path::Path, integrity: &str) -> ProjectDepLock {
        let cached = crate::fetch::find_cached_package_dir("http://127.0.0.1:9", "@acme/widget", "1.2.0")
            .expect("planted widget is cached");
        let analysis = crate::security::analyze_dep_dir(&cached).unwrap();
        let widget = LockedPackage {
            name: "@acme/widget".to_string(),
            alias: None,
            version: "1.2.0".to_string(),
            source: "registry:@acme/widget@1.2.0".to_string(),
            checksum: integrity.to_string(),
            artifact_digest: None,
            license: Some("unknown".to_string()),
            link: Some("static".to_string()),
            dependencies: Vec::new(),
            tier: analysis.tier.to_string(),
            requires: analysis.capabilities.clone(),
            effective_requires: analysis.capabilities.clone(),
            dynamic_requires: Vec::new(),
        };
        let app = LockedPackage {
            name: "app".to_string(),
            alias: None,
            version: "0.1.0".to_string(),
            source: "root".to_string(),
            checksum: crate::checksum::compute_package_checksum(root).unwrap(),
            artifact_digest: None,
            license: Some("unknown".to_string()),
            link: Some("static".to_string()),
            dependencies: vec!["@acme/widget 1.2.0".to_string()],
            tier: "pure".to_string(),
            requires: Vec::new(),
            effective_requires: Vec::new(),
            dynamic_requires: Vec::new(),
        };
        ProjectDepLock {
            version: LOCK_VERSION,
            grants: Vec::new(),
            grants_hash: Some(grants_hash_of(&BTreeSet::new())),
            packages: vec![app, widget],
            sysroots: BTreeMap::new(),
            rust: None,
        }
    }

    #[test]
    fn verify_uses_locked_pins_offline() {
        let (_guard, _cache) = crate::fetch::testkit::isolate_cache("verify-pins");
        let (_dir, root) = offline_registry_app("pins");
        let integrity = "ab".repeat(32);
        plant_widget_cache(&integrity);
        let cfg = ProjectConfig::load_from_dir(&root).unwrap().unwrap();
        let lock = offline_lock(&root, &integrity);
        verify_lock(&root, &cfg, &lock).unwrap();
    }

    #[test]
    fn verify_never_writes_the_deplock() {
        let (_guard, _cache) = crate::fetch::testkit::isolate_cache("verify-write");
        let (_dir, root) = offline_registry_app("write");
        let integrity = "ab".repeat(32);
        plant_widget_cache(&integrity);
        let cfg = ProjectConfig::load_from_dir(&root).unwrap().unwrap();
        let lock = offline_lock(&root, &integrity);
        lock.write(&root).unwrap();
        let before = dir_snapshot(&root);
        verify_lock(&root, &cfg, &lock).unwrap();
        assert_eq!(dir_snapshot(&root), before, "verify must never write the deplock");
    }

    #[test]
    fn offline_lock_resolves_floating_from_cache_and_writes_nothing() {
        let (_guard, _cache) = crate::fetch::testkit::isolate_cache("lock-float");
        let (_dir, root) = offline_registry_app("float");
        let integrity = "cd".repeat(32);
        crate::fetch::testkit::plant_store_package(
            "@acme/widget",
            "1.2.0",
            &integrity,
            "",
            "export fn hello(): Int { return 1; }\n",
        );
        assert!(root.join(LOCK_FILE).exists() == false);
        let cfg = ProjectConfig::load_from_dir(&root).unwrap().unwrap();
        let lock = ProjectDepLock::resolve(&root, &cfg).unwrap();
        let widget = lock.packages.iter().find(|p| p.name == "@acme/widget").unwrap();
        assert_eq!(widget.version, "1.2.0");
        assert_eq!(widget.source, "registry:@acme/widget@1.2.0");
        assert!(!root.join(LOCK_FILE).exists(), "resolve itself must not write the deplock");
        verify_lock(&root, &cfg, &lock).unwrap();
    }

    #[test]
    fn update_named_pins_other_direct_deps() {
        let (_guard, _cache) = crate::fetch::testkit::isolate_cache("update-named");
        let (pkg_wa, digest_wa) = crate::fetch::testkit::routed_fixture("@acme/widget", "1.2.0", 0);
        let (pkg_ga, digest_ga) = crate::fetch::testkit::routed_fixture("@acme/gadget", "2.0.0", 0);
        let node_wa = crate::fetch::testkit::node_json("@acme/widget", "1.2.0", &digest_wa, false);
        let node_ga = crate::fetch::testkit::node_json("@acme/gadget", "2.0.0", &digest_ga, false);
        let server_a = crate::fetch::testkit::MockRegistry::start_routed(
            crate::fetch::testkit::RoutedConfig {
                version_spec: 0,
                resolve_body: crate::fetch::testkit::resolve_json_static(&[node_wa, node_ga]),
                packages: vec![pkg_wa, pkg_ga],
            },
        );
        let deps = "        \"@acme/widget\": { version: \"^1.0.0\" },\n        \"@acme/gadget\": { version: \"^2.0.0\" }\n";
        let (_dir, root) = update_app("named", deps, "", &server_a.base);
        let cfg = ProjectConfig::load_from_dir(&root).unwrap().unwrap();
        let old = ProjectDepLock::resolve(&root, &cfg).unwrap();
        old.write(&root).unwrap();
        let (pkg_wb, digest_wb) = crate::fetch::testkit::routed_fixture("@acme/widget", "1.3.0", 0);
        let (pkg_gb, digest_gb) = crate::fetch::testkit::routed_fixture("@acme/gadget", "2.0.0", 0);
        let node_wb = crate::fetch::testkit::node_json("@acme/widget", "1.3.0", &digest_wb, false);
        let node_gb = crate::fetch::testkit::node_json("@acme/gadget", "2.0.0", &digest_gb, false);
        let server_b = crate::fetch::testkit::MockRegistry::start_routed(
            crate::fetch::testkit::RoutedConfig {
                version_spec: 0,
                resolve_body: crate::fetch::testkit::resolve_json_static(&[node_wb, node_gb]),
                packages: vec![pkg_wb, pkg_gb],
            },
        );
        update_point_registry(&root, deps, "", &server_b.base);
        let cfg_b = ProjectConfig::load_from_dir(&root).unwrap().unwrap();
        let only_widget = vec![parse_update_selector("@acme/widget").unwrap()];
        let (new_lock, summary) = ProjectDepLock::update_lock(
            &root,
            &cfg_b,
            crate::native::NativePrefer::None,
            &only_widget,
            false,
        )
        .unwrap();
        assert_eq!(summary.updated.len(), 1);
        assert_eq!(summary.updated[0].name, "@acme/widget");
        assert_eq!(summary.updated[0].old, "1.2.0");
        assert_eq!(summary.updated[0].new, "1.3.0");
        let gadget = new_lock
            .packages
            .iter()
            .find(|p| p.name == "@acme/gadget")
            .unwrap();
        assert_eq!(gadget.version, "2.0.0");
        let widget = new_lock
            .packages
            .iter()
            .find(|p| p.name == "@acme/widget")
            .unwrap();
        assert_eq!(widget.checksum, digest_wb);
        let bodies = server_b.resolve_bodies();
        assert!(!bodies.is_empty());
        assert!(
            bodies
                .iter()
                .any(|b| crate::fetch::testkit::requirement(b, "@acme/widget") == "^1.0.0"),
            "{bodies:?}"
        );
        assert!(
            bodies
                .iter()
                .any(|b| crate::fetch::testkit::requirement(b, "@acme/gadget") == "2.0.0"),
            "{bodies:?}"
        );
    }

    #[test]
    fn update_latest_selector_pins_digest_not_tag() {
        let (_guard, _cache) = crate::fetch::testkit::isolate_cache("update-latest");
        let (manifest_a, pairs_a, _, node_a) = update_mock("1.2.0", "@acme/widget", "");
        let server_a =
            crate::fetch::testkit::MockRegistry::start(crate::fetch::testkit::MockConfig {
                version_spec: 0,
                capabilities: vec!["tombstones"],
                resolve_status: 200,
                resolve_body: crate::fetch::testkit::resolve_json_static(&[node_a]),
                manifest_status: 200,
                fallback_tarball: Vec::new(),
                manifest_error: String::new(),
                manifest_override: Some(manifest_a),
                chunk_override: Some(pairs_a),
            });
        let deps = "        \"@acme/widget\": { version: \"^1.0.0\" }\n";
        let (_dir, root) = update_app("latest", deps, "", &server_a.base);
        let cfg = ProjectConfig::load_from_dir(&root).unwrap().unwrap();
        ProjectDepLock::resolve(&root, &cfg)
            .unwrap()
            .write(&root)
            .unwrap();
        let (manifest_b, pairs_b, digest_b, node_b) = update_mock("1.9.0", "@acme/widget", "");
        let server_b =
            crate::fetch::testkit::MockRegistry::start(crate::fetch::testkit::MockConfig {
                version_spec: 0,
                capabilities: vec!["tombstones"],
                resolve_status: 200,
                resolve_body: crate::fetch::testkit::resolve_json_static(&[node_b]),
                manifest_status: 200,
                fallback_tarball: Vec::new(),
                manifest_error: String::new(),
                manifest_override: Some(manifest_b),
                chunk_override: Some(pairs_b),
            });
        update_point_registry(&root, deps, "", &server_b.base);
        let cfg_b = ProjectConfig::load_from_dir(&root).unwrap().unwrap();
        let sel = vec![parse_update_selector("@acme/widget@latest").unwrap()];
        let (new_lock, summary) = ProjectDepLock::update_lock(
            &root,
            &cfg_b,
            crate::native::NativePrefer::None,
            &sel,
            false,
        )
        .unwrap();
        assert_eq!(summary.updated.len(), 1);
        assert_eq!(summary.updated[0].new, "1.9.0");
        let widget = new_lock
            .packages
            .iter()
            .find(|p| p.name == "@acme/widget")
            .unwrap();
        assert_eq!(widget.source, "registry:@acme/widget@1.9.0");
        assert_eq!(widget.checksum, digest_b);
        assert!(!widget.source.contains("latest"));
        let bodies = server_b.resolve_bodies();
        let last = bodies.last().unwrap();
        assert_eq!(
            crate::fetch::testkit::requirement(last, "@acme/widget"),
            "latest"
        );
    }

    #[test]
    fn update_holds_major_without_flag() {
        let (_guard, _cache) = crate::fetch::testkit::isolate_cache("update-major");
        let (manifest_a, pairs_a, _, node_a) = update_mock("1.2.0", "@acme/widget", "");
        let server_a =
            crate::fetch::testkit::MockRegistry::start(crate::fetch::testkit::MockConfig {
                version_spec: 0,
                capabilities: vec!["tombstones"],
                resolve_status: 200,
                resolve_body: crate::fetch::testkit::resolve_json_static(&[node_a]),
                manifest_status: 200,
                fallback_tarball: Vec::new(),
                manifest_error: String::new(),
                manifest_override: Some(manifest_a),
                chunk_override: Some(pairs_a),
            });
        let deps = "        \"@acme/widget\": { version: \"^1.0.0\" }\n";
        let (_dir, root) = update_app("major", deps, "", &server_a.base);
        let cfg = ProjectConfig::load_from_dir(&root).unwrap().unwrap();
        ProjectDepLock::resolve(&root, &cfg)
            .unwrap()
            .write(&root)
            .unwrap();
        let (manifest_old, pairs_old, digest_old, _) = update_mock("1.2.0", "@acme/widget", "");
        let (manifest_new, pairs_new, digest_new, _) = update_mock("2.0.0", "@acme/widget", "");
        let node_old =
            crate::fetch::testkit::node_json("@acme/widget", "1.2.0", &digest_old, false);
        let node_new =
            crate::fetch::testkit::node_json("@acme/widget", "2.0.0", &digest_new, false);
        let body_old = crate::fetch::testkit::resolve_json_static(&[node_old]);
        let body_new = crate::fetch::testkit::resolve_json_static(&[node_new]);
        let mut chunks = std::collections::BTreeMap::new();
        chunks.insert("@acme/widget@1.2.0".to_string(), (manifest_old, pairs_old));
        chunks.insert("@acme/widget@2.0.0".to_string(), (manifest_new, pairs_new));
        let server_b = crate::fetch::testkit::MockRegistry::start_dynamic(chunks, move |reqs| {
            if reqs.get("@acme/widget").map(String::as_str) == Some("1.2.0") {
                body_old.clone()
            } else {
                body_new.clone()
            }
        });
        update_point_registry(&root, deps, "", &server_b.base);
        let cfg_b = ProjectConfig::load_from_dir(&root).unwrap().unwrap();
        let (held_lock, held_summary) = ProjectDepLock::update_lock(
            &root,
            &cfg_b,
            crate::native::NativePrefer::None,
            &[],
            false,
        )
        .unwrap();
        assert!(held_summary.updated.is_empty());
        assert_eq!(held_summary.held.len(), 1);
        assert_eq!(held_summary.held[0].old, "1.2.0");
        assert_eq!(held_summary.held[0].new, "2.0.0");
        assert_eq!(
            held_lock
                .packages
                .iter()
                .find(|p| p.name == "@acme/widget")
                .unwrap()
                .version,
            "1.2.0"
        );
        let (moved_lock, moved_summary) = ProjectDepLock::update_lock(
            &root,
            &cfg_b,
            crate::native::NativePrefer::None,
            &[],
            true,
        )
        .unwrap();
        assert_eq!(moved_summary.updated.len(), 1);
        assert_eq!(moved_summary.updated[0].new, "2.0.0");
        assert!(moved_summary.held.is_empty());
        assert_eq!(
            moved_lock
                .packages
                .iter()
                .find(|p| p.name == "@acme/widget")
                .unwrap()
                .version,
            "2.0.0"
        );
    }

    #[test]
    fn update_rejects_unknown_tag_and_unknown_package() {
        let (_guard, _cache) = crate::fetch::testkit::isolate_cache("update-reject");
        let (manifest, pairs, _, node) = update_mock("1.2.0", "@acme/widget", "");
        let server =
            crate::fetch::testkit::MockRegistry::start(crate::fetch::testkit::MockConfig {
                version_spec: 0,
                capabilities: vec!["tombstones"],
                resolve_status: 200,
                resolve_body: crate::fetch::testkit::resolve_json_static(&[node]),
                manifest_status: 200,
                fallback_tarball: Vec::new(),
                manifest_error: String::new(),
                manifest_override: Some(manifest),
                chunk_override: Some(pairs),
            });
        let deps = "        \"@acme/widget\": { version: \"^1.0.0\" }\n";
        let (_dir, root) = update_app("reject", deps, "", &server.base);
        let cfg = ProjectConfig::load_from_dir(&root).unwrap().unwrap();
        ProjectDepLock::resolve(&root, &cfg)
            .unwrap()
            .write(&root)
            .unwrap();
        let tag = vec![parse_update_selector("@acme/widget@beta").unwrap()];
        let err = ProjectDepLock::update_lock(
            &root,
            &cfg,
            crate::native::NativePrefer::None,
            &tag,
            false,
        )
        .unwrap_err();
        assert!(err.message.contains("not a valid range"), "{}", err.message);
        assert!(err.message.contains("dist-tags"), "{}", err.message);
        let unknown = vec![parse_update_selector("nosuch").unwrap()];
        let err = ProjectDepLock::update_lock(
            &root,
            &cfg,
            crate::native::NativePrefer::None,
            &unknown,
            false,
        )
        .unwrap_err();
        assert!(
            err.message.contains("not a registry dependency"),
            "{}",
            err.message
        );
    }

    #[test]
    fn update_fails_closed_on_engine_mismatch() {
        let (_guard, _cache) = crate::fetch::testkit::isolate_cache("update-engine");
        let (manifest_a, pairs_a, _, node_a) = update_mock("1.2.0", "@acme/widget", "");
        let server_a =
            crate::fetch::testkit::MockRegistry::start(crate::fetch::testkit::MockConfig {
                version_spec: 0,
                capabilities: vec!["tombstones"],
                resolve_status: 200,
                resolve_body: crate::fetch::testkit::resolve_json_static(&[node_a]),
                manifest_status: 200,
                fallback_tarball: Vec::new(),
                manifest_error: String::new(),
                manifest_override: Some(manifest_a),
                chunk_override: Some(pairs_a),
            });
        let deps = "        \"@acme/widget\": { version: \"^1.0.0\" }\n";
        let (_dir, root) = update_app("engine", deps, "", &server_a.base);
        let cfg = ProjectConfig::load_from_dir(&root).unwrap().unwrap();
        ProjectDepLock::resolve(&root, &cfg)
            .unwrap()
            .write(&root)
            .unwrap();
        let (manifest_b, pairs_b, _, node_b) = update_mock("1.3.0", "@acme/widget", ">=99.0.0");
        let server_b =
            crate::fetch::testkit::MockRegistry::start(crate::fetch::testkit::MockConfig {
                version_spec: 0,
                capabilities: vec!["tombstones"],
                resolve_status: 200,
                resolve_body: crate::fetch::testkit::resolve_json_static(&[node_b]),
                manifest_status: 200,
                fallback_tarball: Vec::new(),
                manifest_error: String::new(),
                manifest_override: Some(manifest_b),
                chunk_override: Some(pairs_b),
            });
        update_point_registry(&root, deps, "", &server_b.base);
        let cfg_b = ProjectConfig::load_from_dir(&root).unwrap().unwrap();
        let before = std::fs::read_to_string(root.join(LOCK_FILE)).unwrap();
        let err = ProjectDepLock::update_lock(
            &root,
            &cfg_b,
            crate::native::NativePrefer::None,
            &[],
            false,
        )
        .unwrap_err();
        assert!(err.message.contains("@acme/widget"), "{}", err.message);
        assert!(err.message.contains(">=99.0.0"), "{}", err.message);
        assert!(err.message.contains(env!("CARGO_PKG_VERSION")), "{}", err.message);
        assert!(err.message.contains("needs engine"), "{}", err.message);
        let hint = err.hint.clone().unwrap_or_default();
        assert!(hint.contains("upgrade the toolchain"), "{hint}");
        assert!(hint.contains("relax"), "{hint}");
        assert_eq!(
            std::fs::read_to_string(root.join(LOCK_FILE)).unwrap(),
            before,
            "a failed update must leave the deplock untouched"
        );
    }

    #[test]
    fn update_picks_engine_compatible_max_and_sends_engine() {
        let (_guard, _cache) = crate::fetch::testkit::isolate_cache("update-engmax");
        let (manifest_a, pairs_a, _, node_a) = update_mock("1.2.0", "@acme/widget", "");
        let server_a =
            crate::fetch::testkit::MockRegistry::start(crate::fetch::testkit::MockConfig {
                version_spec: 0,
                capabilities: vec!["tombstones"],
                resolve_status: 200,
                resolve_body: crate::fetch::testkit::resolve_json_static(&[node_a]),
                manifest_status: 200,
                fallback_tarball: Vec::new(),
                manifest_error: String::new(),
                manifest_override: Some(manifest_a),
                chunk_override: Some(pairs_a),
            });
        let deps = "        \"@acme/widget\": { version: \"^1.0.0\" }\n";
        let (_dir, root) = update_app("engmax", deps, "", &server_a.base);
        let cfg = ProjectConfig::load_from_dir(&root).unwrap().unwrap();
        ProjectDepLock::resolve(&root, &cfg)
            .unwrap()
            .write(&root)
            .unwrap();
        let (manifest_b, pairs_b, _, node_b) = update_mock("1.2.5", "@acme/widget", "");
        let server_b =
            crate::fetch::testkit::MockRegistry::start(crate::fetch::testkit::MockConfig {
                version_spec: 0,
                capabilities: vec!["tombstones"],
                resolve_status: 200,
                resolve_body: crate::fetch::testkit::resolve_json_static(&[node_b]),
                manifest_status: 200,
                fallback_tarball: Vec::new(),
                manifest_error: String::new(),
                manifest_override: Some(manifest_b),
                chunk_override: Some(pairs_b),
            });
        update_point_registry(&root, deps, "", &server_b.base);
        let cfg_b = ProjectConfig::load_from_dir(&root).unwrap().unwrap();
        let (new_lock, summary) = ProjectDepLock::update_lock(
            &root,
            &cfg_b,
            crate::native::NativePrefer::None,
            &[],
            false,
        )
        .unwrap();
        assert_eq!(summary.updated.len(), 1);
        assert_eq!(summary.updated[0].new, "1.2.5");
        assert!(summary.held.is_empty());
        assert_eq!(
            new_lock
                .packages
                .iter()
                .find(|p| p.name == "@acme/widget")
                .unwrap()
                .version,
            "1.2.5"
        );
        let bodies = server_b.resolve_bodies();
        assert!(!bodies.is_empty());
        for body in &bodies {
            let engine = body.get("engine").and_then(|v| v.as_str()).unwrap_or_default();
            assert_eq!(engine, env!("CARGO_PKG_VERSION"), "{body:?}");
        }
    }

    #[test]
    fn update_unsatisfiable_for_engine_names_package_range_and_remedy() {
        let (_guard, _cache) = crate::fetch::testkit::isolate_cache("update-eng422");
        let (manifest_a, pairs_a, _, node_a) = update_mock("1.2.0", "@acme/widget", "");
        let server_a =
            crate::fetch::testkit::MockRegistry::start(crate::fetch::testkit::MockConfig {
                version_spec: 0,
                capabilities: vec!["tombstones"],
                resolve_status: 200,
                resolve_body: crate::fetch::testkit::resolve_json_static(&[node_a]),
                manifest_status: 200,
                fallback_tarball: Vec::new(),
                manifest_error: String::new(),
                manifest_override: Some(manifest_a),
                chunk_override: Some(pairs_a),
            });
        let deps = "        \"@acme/widget\": { version: \"^1.0.0\" }\n";
        let (_dir, root) = update_app("eng422", deps, "", &server_a.base);
        let cfg = ProjectConfig::load_from_dir(&root).unwrap().unwrap();
        ProjectDepLock::resolve(&root, &cfg)
            .unwrap()
            .write(&root)
            .unwrap();
        let current = env!("CARGO_PKG_VERSION");
        let server_b =
            crate::fetch::testkit::MockRegistry::start(crate::fetch::testkit::MockConfig {
                version_spec: 0,
                capabilities: vec!["tombstones"],
                resolve_status: 422,
                resolve_body: format!(
                    "{{\"code\": \"unsatisfiable\", \"message\": \"no version of @acme/widget satisfies ^1.0.0 for engine {current} (have 1.3.0)\"}}"
                ),
                manifest_status: 200,
                fallback_tarball: Vec::new(),
                manifest_error: String::new(),
                manifest_override: None,
                chunk_override: None,
            });
        update_point_registry(&root, deps, "", &server_b.base);
        let cfg_b = ProjectConfig::load_from_dir(&root).unwrap().unwrap();
        let before = std::fs::read_to_string(root.join(LOCK_FILE)).unwrap();
        let err = ProjectDepLock::update_lock(
            &root,
            &cfg_b,
            crate::native::NativePrefer::None,
            &[],
            false,
        )
        .unwrap_err();
        assert!(err.message.contains("@acme/widget"), "{}", err.message);
        assert!(err.message.contains("^1.0.0"), "{}", err.message);
        assert!(err.message.contains(current), "{}", err.message);
        let hint = err.hint.clone().unwrap_or_default();
        assert!(hint.contains("upgrade the toolchain"), "{hint}");
        assert!(hint.contains("relax"), "{hint}");
        assert_eq!(
            std::fs::read_to_string(root.join(LOCK_FILE)).unwrap(),
            before,
            "a failed update must leave the deplock untouched"
        );
    }

    #[test]
    fn update_major_flag_does_not_override_engine() {
        let (_guard, _cache) = crate::fetch::testkit::isolate_cache("update-engmajor");
        let (manifest_a, pairs_a, _, node_a) = update_mock("1.2.0", "@acme/widget", "");
        let server_a =
            crate::fetch::testkit::MockRegistry::start(crate::fetch::testkit::MockConfig {
                version_spec: 0,
                capabilities: vec!["tombstones"],
                resolve_status: 200,
                resolve_body: crate::fetch::testkit::resolve_json_static(&[node_a]),
                manifest_status: 200,
                fallback_tarball: Vec::new(),
                manifest_error: String::new(),
                manifest_override: Some(manifest_a),
                chunk_override: Some(pairs_a),
            });
        let deps = "        \"@acme/widget\": { version: \"*\" }\n";
        let (_dir, root) = update_app("engmajor", deps, "", &server_a.base);
        let cfg = ProjectConfig::load_from_dir(&root).unwrap().unwrap();
        ProjectDepLock::resolve(&root, &cfg)
            .unwrap()
            .write(&root)
            .unwrap();
        let (manifest_b, pairs_b, _, node_b) = update_mock("2.0.0", "@acme/widget", ">=99.0.0");
        let server_b =
            crate::fetch::testkit::MockRegistry::start(crate::fetch::testkit::MockConfig {
                version_spec: 0,
                capabilities: vec!["tombstones"],
                resolve_status: 200,
                resolve_body: crate::fetch::testkit::resolve_json_static(&[node_b]),
                manifest_status: 200,
                fallback_tarball: Vec::new(),
                manifest_error: String::new(),
                manifest_override: Some(manifest_b),
                chunk_override: Some(pairs_b),
            });
        update_point_registry(&root, deps, "", &server_b.base);
        let cfg_b = ProjectConfig::load_from_dir(&root).unwrap().unwrap();
        for allow_major in [false, true] {
            let err = ProjectDepLock::update_lock(
                &root,
                &cfg_b,
                crate::native::NativePrefer::None,
                &[],
                allow_major,
            )
            .unwrap_err();
            assert!(err.message.contains("needs engine"), "allow_major={allow_major}: {}", err.message);
            let hint = err.hint.clone().unwrap_or_default();
            assert!(hint.contains("upgrade the toolchain"), "allow_major={allow_major}: {hint}");
        }
        let pinned = ProjectDepLock::load(&root).unwrap().unwrap();
        assert_eq!(
            pinned
                .packages
                .iter()
                .find(|p| p.name == "@acme/widget")
                .unwrap()
                .version,
            "1.2.0"
        );
    }

    #[test]
    fn verify_keeps_pins_when_an_update_is_available() {
        let (_guard, _cache) = crate::fetch::testkit::isolate_cache("update-verify");
        let (manifest_old, pairs_old, digest_old, _) = update_mock("1.2.0", "@acme/widget", "");
        let (manifest_new, pairs_new, digest_new, _) = update_mock("1.3.0", "@acme/widget", "");
        let node_old =
            crate::fetch::testkit::node_engine_json("@acme/widget", "1.2.0", &digest_old, false, "");
        let node_new =
            crate::fetch::testkit::node_engine_json("@acme/widget", "1.3.0", &digest_new, false, "");
        let body_old = crate::fetch::testkit::resolve_json_static(&[node_old]);
        let body_new = crate::fetch::testkit::resolve_json_static(&[node_new]);
        let mut chunks = std::collections::BTreeMap::new();
        chunks.insert("@acme/widget@1.2.0".to_string(), (manifest_old, pairs_old));
        chunks.insert("@acme/widget@1.3.0".to_string(), (manifest_new, pairs_new));
        let calls = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let server = crate::fetch::testkit::MockRegistry::start_dynamic(
            chunks,
            move |reqs| {
                let n = calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                if reqs.get("@acme/widget").map(String::as_str) == Some("1.2.0") || n == 0 {
                    body_old.clone()
                } else {
                    body_new.clone()
                }
            },
        );
        let deps = "        \"@acme/widget\": { version: \"^1.0.0\" }\n";
        let (_dir, root) = update_app("verify", deps, "", &server.base);
        let cfg = ProjectConfig::load_from_dir(&root).unwrap().unwrap();
        let old = ProjectDepLock::resolve(&root, &cfg).unwrap();
        assert_eq!(
            old.packages
                .iter()
                .find(|p| p.name == "@acme/widget")
                .unwrap()
                .version,
            "1.2.0"
        );
        old.write(&root).unwrap();
        let lock = ProjectDepLock::load(&root).unwrap().unwrap();
        let before = dir_snapshot(&root);
        verify_lock(&root, &cfg, &lock).unwrap();
        assert_eq!(
            dir_snapshot(&root),
            before,
            "verification must never rewrite the deplock, even when an update is available"
        );
        assert_eq!(
            ProjectDepLock::load(&root)
                .unwrap()
                .unwrap()
                .packages
                .iter()
                .find(|p| p.name == "@acme/widget")
                .unwrap()
                .version,
            "1.2.0"
        );
    }

    #[test]
    fn update_keeps_consumer_native_override() {
        let (_guard, _cache) = crate::fetch::testkit::isolate_cache("update-native");
        let (manifest_a, pairs_a, _, node_a) = update_mock("1.2.0", "@acme/widget", "");
        let server_a =
            crate::fetch::testkit::MockRegistry::start(crate::fetch::testkit::MockConfig {
                version_spec: 0,
                capabilities: vec!["tombstones"],
                resolve_status: 200,
                resolve_body: crate::fetch::testkit::resolve_json_static(&[node_a]),
                manifest_status: 200,
                fallback_tarball: Vec::new(),
                manifest_error: String::new(),
                manifest_override: Some(manifest_a),
                chunk_override: Some(pairs_a),
            });
        let deps = "        \"@acme/widget\": { version: \"^1.0.0\" },\n        zlib: { native: \"z\", system: true }\n";
        let extra = ",\n    native: { zlib: { system: false } }";
        let (_dir, root) = update_app("native", deps, extra, &server_a.base);
        let cfg = ProjectConfig::load_from_dir(&root).unwrap().unwrap();
        let old =
            ProjectDepLock::resolve_with(&root, &cfg, crate::native::NativePrefer::None).unwrap();
        assert_eq!(
            old.packages
                .iter()
                .find(|p| p.name == "zlib")
                .unwrap()
                .source,
            "native:z"
        );
        old.write(&root).unwrap();
        let (manifest_b, pairs_b, _, node_b) = update_mock("1.3.0", "@acme/widget", "");
        let server_b =
            crate::fetch::testkit::MockRegistry::start(crate::fetch::testkit::MockConfig {
                version_spec: 0,
                capabilities: vec!["tombstones"],
                resolve_status: 200,
                resolve_body: crate::fetch::testkit::resolve_json_static(&[node_b]),
                manifest_status: 200,
                fallback_tarball: Vec::new(),
                manifest_error: String::new(),
                manifest_override: Some(manifest_b),
                chunk_override: Some(pairs_b),
            });
        update_point_registry(&root, deps, extra, &server_b.base);
        let cfg_b = ProjectConfig::load_from_dir(&root).unwrap().unwrap();
        let (new_lock, summary) = ProjectDepLock::update_lock(
            &root,
            &cfg_b,
            crate::native::NativePrefer::None,
            &[],
            false,
        )
        .unwrap();
        assert_eq!(summary.updated.len(), 1);
        assert_eq!(
            new_lock
                .packages
                .iter()
                .find(|p| p.name == "zlib")
                .unwrap()
                .source,
            "native:z"
        );
        verify_lock_with(&root, &cfg_b, &new_lock, crate::native::NativePrefer::None).unwrap();
    }

    #[test]
    fn update_needs_lockfile() {
        let dir = crate::scratch::dir("update-nolock");
        let root = dir.join("app");
        std::fs::create_dir_all(root.join("src")).unwrap();
        std::fs::write(
            root.join("Project.config"),
            "export default {\n    project: {\n        name: \"app\",\n        version: \"0.1.0\"\n    }\n}\n",
        )
        .unwrap();
        let cfg = ProjectConfig::load_from_dir(&root).unwrap().unwrap();
        let err =
            ProjectDepLock::update_lock(&root, &cfg, crate::native::NativePrefer::None, &[], false)
                .unwrap_err();
        assert!(err.message.contains("run 'rnx lock'"), "{}", err.message);
    }

    const PURE_LIB: &str = "export fn f(): Int {\n    return 1;\n}\n";
    const SINK_LIB: &str =
        "export fn f(): Int {\n    File.open(\"/tmp/chain.txt\", FileMode.Read);\n    return 0;\n}\n";

    fn chain_tree(tag: &str, pkgs: &[(&str, &str, &str)]) -> (crate::scratch::Scratch, std::path::PathBuf) {
        let dir = crate::scratch::dir(&format!("lock-rollup-{tag}"));
        for (name, deps, lib) in pkgs {
            let pkg = dir.join(name);
            std::fs::create_dir_all(pkg.join("src")).unwrap();
            let mut manifest = format!(
                "export default {{\n    project: {{\n        name: \"{name}\",\n        version: \"0.1.0\"\n    }},\n    entries: {{ main: \"src/lib.rnx\" }}"
            );
            if !deps.is_empty() {
                manifest.push_str(&format!(",\n    dependencies: {{\n{deps}    }}"));
            }
            manifest.push_str("\n}\n");
            std::fs::write(pkg.join("Project.config"), manifest).unwrap();
            std::fs::write(pkg.join("src").join("lib.rnx"), lib).unwrap();
        }
        let root = dir.join("app");
        (dir, root)
    }

    fn locked_caps(lock: &ProjectDepLock, name: &str) -> Vec<String> {
        lock.packages
            .iter()
            .find(|p| p.name == name)
            .unwrap_or_else(|| panic!("no package `{name}`"))
            .effective_requires
            .clone()
    }

    #[test]
    fn lock_rolls_up_transitive_chain() {
        let (_dir, root) = chain_tree(
            "chain",
            &[
                ("app", "        mid: { path: \"../mid\" }\n", PURE_LIB),
                ("mid", "        leaf: { path: \"../leaf\" }\n", PURE_LIB),
                ("leaf", "", SINK_LIB),
            ],
        );
        let cfg = ProjectConfig::load_from_dir(&root).unwrap().unwrap();
        let lock = ProjectDepLock::resolve(&root, &cfg).unwrap();
        assert_eq!(locked_caps(&lock, "leaf"), vec!["fs:read:/tmp/chain.txt".to_string()]);
        assert_eq!(locked_caps(&lock, "mid"), vec!["fs:read:/tmp/chain.txt".to_string()]);
        assert_eq!(locked_caps(&lock, "app"), vec!["fs:read:/tmp/chain.txt".to_string()]);
        for name in ["app", "mid", "leaf"] {
            let tier = &lock.packages.iter().find(|p| p.name == name).unwrap().tier;
            assert_eq!(tier, "ambient", "{name}");
        }
        verify_lock(&root, &cfg, &lock).unwrap();
    }

    #[test]
    fn lock_rolls_up_diamond_without_duplication() {
        let (_dir, root) = chain_tree(
            "diamond",
            &[
                (
                    "app",
                    "        left: { path: \"../left\" },\n        right: { path: \"../right\" }\n",
                    PURE_LIB,
                ),
                ("left", "        shared: { path: \"../shared\" }\n", PURE_LIB),
                ("right", "        shared: { path: \"../shared\" }\n", PURE_LIB),
                ("shared", "", SINK_LIB),
            ],
        );
        let cfg = ProjectConfig::load_from_dir(&root).unwrap().unwrap();
        let lock = ProjectDepLock::resolve(&root, &cfg).unwrap();
        let want = vec!["fs:read:/tmp/chain.txt".to_string()];
        for name in ["app", "left", "right", "shared"] {
            assert_eq!(locked_caps(&lock, name), want, "{name}");
        }
        let again = ProjectDepLock::resolve(&root, &cfg).unwrap().to_rnx();
        assert_eq!(lock.to_rnx(), again);
        verify_lock(&root, &cfg, &lock).unwrap();
    }

    #[test]
    fn lock_bytes_match_across_manifest_orders() {
        let mk = |tag: &str, deps: &str| {
            chain_tree(
                tag,
                &[
                    ("app", deps, PURE_LIB),
                    ("aaa", "", PURE_LIB),
                    ("zzz", "", SINK_LIB),
                ],
            )
        };
        let (_d1, r1) = mk("order-fwd", "        aaa: { path: \"../aaa\" },\n        zzz: { path: \"../zzz\" }\n");
        let (_d2, r2) = mk("order-rev", "        zzz: { path: \"../zzz\" },\n        aaa: { path: \"../aaa\" }\n");
        let c1 = ProjectConfig::load_from_dir(&r1).unwrap().unwrap();
        let c2 = ProjectConfig::load_from_dir(&r2).unwrap().unwrap();
        let t1 = ProjectDepLock::resolve(&r1, &c1).unwrap().to_rnx();
        let t2 = ProjectDepLock::resolve(&r2, &c2).unwrap().to_rnx();
        assert_ne!(t1, t2);
        let mut l1 = ProjectDepLock::parse(&t1).unwrap();
        let mut l2 = ProjectDepLock::parse(&t2).unwrap();
        for lock in [&mut l1, &mut l2] {
            for p in &mut lock.packages {
                if p.name == "app" {
                    p.checksum.clear();
                }
            }
        }
        assert_eq!(l1, l2);
    }

    #[test]
    fn lock_cycle_fails_closed() {
        let (_dir, root) = chain_tree(
            "cycle",
            &[
                ("app", "        aaa: { path: \"../aaa\" }\n", PURE_LIB),
                ("aaa", "        app: { path: \"../app\" }\n", PURE_LIB),
            ],
        );
        let cfg = ProjectConfig::load_from_dir(&root).unwrap().unwrap();
        let err = ProjectDepLock::resolve(&root, &cfg).unwrap_err();
        assert_eq!(err.code, diagnostics::Code::E108);
        assert!(err.message.contains("dependency cycle detected"), "{}", err.message);
    }

    #[test]
    fn lock_deep_chain_closes_in_one_pass() {
        let depth = 500usize;
        let dir = crate::scratch::dir("lock-rollup-deep");
        for i in 0..depth {
            let name = if i == 0 { "app".to_string() } else { format!("p{i:04}") };
            let pkg = dir.join(&name);
            std::fs::create_dir_all(pkg.join("src")).unwrap();
            let deps = if i + 1 < depth {
                let next = format!("p{:04}", i + 1);
                format!(",\n    dependencies: {{\n        {next}: {{ path: \"../{next}\" }}\n    }}")
            } else {
                String::new()
            };
            let lib = format!(
                "export fn f(): Int {{\n    Env.get(\"VAR_{i:04}\");\n    return {i};\n}}\n"
            );
            std::fs::write(
                pkg.join("Project.config"),
                format!(
                    "export default {{\n    project: {{\n        name: \"{name}\",\n        version: \"0.1.0\"\n    }},\n    entries: {{ main: \"src/lib.rnx\" }}{deps}\n}}\n"
                ),
            )
            .unwrap();
            std::fs::write(pkg.join("src").join("lib.rnx"), lib).unwrap();
        }
        let root = dir.join("app");
        let cfg = ProjectConfig::load_from_dir(&root).unwrap().unwrap();
        let lock = ProjectDepLock::resolve(&root, &cfg).unwrap();
        assert_eq!(lock.packages.len(), depth);
        let head = lock.packages.iter().find(|p| p.name == "app").unwrap();
        assert_eq!(head.effective_requires.len(), depth);
        assert!(head.effective_requires.contains(&"env:read:VAR_0000".to_string()), "{head:?}");
        assert!(head.effective_requires.contains(&"env:read:VAR_0499".to_string()), "{head:?}");
        let tail = lock.packages.iter().find(|p| p.name == "p0499").unwrap();
        assert_eq!(tail.effective_requires, vec!["env:read:VAR_0499".to_string()]);
        assert_eq!(tail.requires, vec!["env:read:VAR_0499".to_string()]);
        let mid = lock.packages.iter().find(|p| p.name == "p0250").unwrap();
        assert_eq!(mid.effective_requires.len(), depth - 250);
        assert_eq!(mid.requires, vec!["env:read:VAR_0250".to_string()]);
        let again = ProjectDepLock::resolve(&root, &cfg).unwrap().to_rnx();
        assert_eq!(lock.to_rnx(), again);
        verify_lock(&root, &cfg, &lock).unwrap();
    }

    fn bare_node(name: &str, dir: PathBuf) -> PkgNode {
        PkgNode {
            name: name.to_string(),
            alias: None,
            version: "0.1.0".to_string(),
            source: format!("path:../{name}"),
            checksum: String::new(),
            artifact_digest: None,
            license: "unknown".to_string(),
            link: "static".to_string(),
            deps: Vec::new(),
            dir,
        }
    }

    #[test]
    fn effective_bills_error_precedence_is_sorted_not_completion_order() {
        let dir = crate::scratch::dir("bills-order");
        let aaa = dir.join("aaa");
        let zzz = dir.join("zzz");
        std::fs::create_dir_all(&aaa).unwrap();
        std::fs::create_dir_all(&zzz).unwrap();
        let nodes = vec![bare_node("zzz", zzz.clone()), bare_node("aaa", aaa.clone())];
        let err = effective_bills(&nodes).unwrap_err();
        assert_eq!(err.code, diagnostics::Code::E108);
        assert!(
            err.message.contains(&aaa.display().to_string()),
            "sorted first node wins: {}",
            err.message
        );
    }

    #[test]
    fn effective_bills_dedups_same_dir_alias_nodes() {
        let (_dir, root) = chain_tree(
            "alias-bills",
            &[
                ("app", "", SINK_LIB),
                (
                    "leaf",
                    "",
                    "export fn g(): Int {\n    File.writeText(\"/tmp/leaf.txt\", \"x\");\n    return 0;\n}\n",
                ),
            ],
        );
        let leaf_dir = root.parent().unwrap().join("leaf");
        let mut app = bare_node("app", root.clone());
        app.deps = vec![("leaf".to_string(), String::new())];
        let alias = bare_node("app-alias", root.clone());
        let leaf = bare_node("leaf", leaf_dir);
        let nodes = vec![alias, leaf, app];
        let (own, effective, _dynamic, _traces) = effective_bills(&nodes).unwrap();
        let want_own: BTreeSet<crate::capabilities::Capability> =
            [crate::security::parse_cap("fs:read:/tmp/chain.txt").unwrap()]
                .into_iter()
                .collect();
        assert_eq!(own["app"], want_own);
        assert_eq!(own["app-alias"], want_own);
        assert!(
            effective["app"]
                .contains(&crate::security::parse_cap("fs:write:/tmp/leaf.txt").unwrap()),
            "app edge to leaf rolls up"
        );
        assert!(
            !effective["app-alias"]
                .contains(&crate::security::parse_cap("fs:write:/tmp/leaf.txt").unwrap()),
            "alias has no edge to leaf"
        );
    }

    #[test]
    fn canon_cache_reuses_forms_and_still_rejects_malformed() {
        let mut cache = CanonCache::default();
        let items = vec![
            "net:connect:EXAMPLE.com:443".to_string(),
            "net:connect:EXAMPLE.com:443".to_string(),
            "fs:read:/tmp/X.txt".to_string(),
        ];
        let first = canonicalize_strs(&items, &mut cache).unwrap();
        let second = canonicalize_strs(&items, &mut cache).unwrap();
        assert_eq!(first, second);
        assert!(first.contains("net:connect:example.com:443"), "{first:?}");
        assert!(canonicalize_strs(&["bogus:cap".to_string()], &mut cache).is_err());
        let locked = locked_set("pkg", "requires", &items, &mut cache).unwrap();
        assert_eq!(locked, first);
    }

    #[test]
    fn toolchain_memo_key_covers_path_and_llvm_override() {
        assert_eq!(
            toolchain_memo_key(None, Some("  ".to_string())),
            (std::ffi::OsString::new(), None)
        );
        assert_eq!(
            toolchain_memo_key(Some(std::ffi::OsString::from("/a:/b")), Some("22.1".to_string())),
            (
                std::ffi::OsString::from("/a:/b"),
                Some("22.1".to_string())
            )
        );
        assert_ne!(
            toolchain_memo_key(Some(std::ffi::OsString::from("/a")), None),
            toolchain_memo_key(Some(std::ffi::OsString::from("/b")), None)
        );
    }

    #[test]
    fn toolchain_memo_reuses_success_and_reprobes_on_failure() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        let info = crate::rustdep::toolchain::ToolchainInfo {
            cargo: "1.0".to_string(),
            rustc: "1.0".to_string(),
            llvm: "23.1".to_string(),
            host: "x86_64-unknown-linux-gnu".to_string(),
            cargo_path: std::path::PathBuf::from("cargo"),
            rustc_path: std::path::PathBuf::from("rustc"),
        };
        let cache = std::sync::Mutex::new(std::collections::BTreeMap::new());
        let calls = AtomicUsize::new(0);
        let key = toolchain_memo_key(Some(std::ffi::OsString::from("/a")), None);
        let first = detect_toolchain_with_memo(&cache, key.clone(), || {
            calls.fetch_add(1, Ordering::SeqCst);
            Ok(info.clone())
        })
        .unwrap();
        let second = detect_toolchain_with_memo(&cache, key.clone(), || {
            calls.fetch_add(1, Ordering::SeqCst);
            Ok(info.clone())
        })
        .unwrap();
        assert_eq!(first, second);
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        let other = toolchain_memo_key(Some(std::ffi::OsString::from("/b")), None);
        detect_toolchain_with_memo(&cache, other.clone(), || {
            calls.fetch_add(1, Ordering::SeqCst);
            Err("missing".to_string())
        })
        .unwrap_err();
        let recovered = detect_toolchain_with_memo(&cache, other, || {
            calls.fetch_add(1, Ordering::SeqCst);
            Ok(info.clone())
        })
        .unwrap();
        assert_eq!(recovered, info);
        assert_eq!(calls.load(Ordering::SeqCst), 3);
        detect_toolchain_with_memo(&cache, key, || {
            calls.fetch_add(1, Ordering::SeqCst);
            Ok(info.clone())
        })
        .unwrap();
        assert_eq!(calls.load(Ordering::SeqCst), 3);
    }

    #[test]
    fn stdlib_deplock_is_current_version() {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../stdlib/src/Project.deplock");
        let text = std::fs::read_to_string(&path).unwrap();
        let lock = ProjectDepLock::parse(&text).unwrap();
        assert_eq!(lock.version, LOCK_VERSION);
        assert!(lock.grants_hash.is_some());
        assert!(!lock.packages.is_empty());
        assert!(!text.contains("capabilities:"));
    }
}
