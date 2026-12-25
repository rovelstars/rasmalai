use cli::mesh_proto::{
    Action, FileInput, Frame, OutputFile, TestJob, PROTO_VERSION, membership_digest_pocket,
    read_frame, sha256_hex, toolchain_digest_for, write_frame,
};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::io::{self, IsTerminal, Read, Write};
use std::net::{Shutdown, SocketAddr, TcpStream, ToSocketAddrs, UdpSocket};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use super::mesh_disc::{self, NodeCache, SeenNode, broadcast_target, now_ms};

const DISCOVERY_WAIT_MS: u64 = 3500;
const DIRECTED_QUERY_INTERVAL_MS: u64 = 500;
const BROADCAST_QUERY_INTERVAL_MS: u64 = 2000;
const CACHE_TTL_SECS: u64 = 6;
const MAX_STRIKES: u32 = 3;
const INIT_BW_BYTES_PER_SEC: f64 = 30_000_000.0;
const INIT_WORKER_SPEED: f64 = 1.5;
const SKIP_BELOW_LOCAL_MS: u64 = 300;
const DISPATCH_RATIO: f64 = 0.8;
const EWMA_ALPHA: f64 = 0.3;
const MAX_IN_FLIGHT_CANDIDATES: usize = 4;

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
struct StatEntry {
    last_ms: u64,
    median_ms: u64,
    runs: u32,
}

type Stats = BTreeMap<String, StatEntry>;

#[derive(Clone)]
struct Candidate {
    pkg: String,
    action: Action,
    blobs: HashMap<String, Arc<Vec<u8>>>,
    input_bytes: u64,
    // Some(job) for a test shard (P2b part 2); None for a build product.
    test_job: Option<TestJob>,
}

enum Conn {
    Plain(TcpStream),
    Tls(Box<rustls::StreamOwned<rustls::ClientConnection, TcpStream>>),
}

impl Conn {
    fn socket(&self) -> &TcpStream {
        match self {
            Conn::Plain(s) => s,
            Conn::Tls(s) => s.get_ref(),
        }
    }

    fn set_timeouts(&mut self, read: Duration, write: Duration) {
        match self {
            Conn::Plain(s) => {
                s.set_read_timeout(Some(read)).ok();
                s.set_write_timeout(Some(write)).ok();
            }
            Conn::Tls(s) => {
                let sock = s.get_ref();
                sock.set_read_timeout(Some(read)).ok();
                sock.set_write_timeout(Some(write)).ok();
            }
        }
    }
}

impl Read for Conn {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        match self {
            Conn::Plain(s) => s.read(buf),
            Conn::Tls(s) => s.read(buf),
        }
    }
}

impl Write for Conn {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        match self {
            Conn::Plain(s) => s.write(buf),
            Conn::Tls(s) => s.write(buf),
        }
    }

    fn flush(&mut self) -> io::Result<()> {
        match self {
            Conn::Plain(s) => s.flush(),
            Conn::Tls(s) => s.flush(),
        }
    }
}

#[derive(Debug)]
struct PinnedVerifier {
    expected_fp: String,
    algorithms: rustls::crypto::WebPkiSupportedAlgorithms,
}

impl rustls::client::danger::ServerCertVerifier for PinnedVerifier {
    fn verify_server_cert(
        &self,
        end_entity: &rustls::pki_types::CertificateDer<'_>,
        _intermediates: &[rustls::pki_types::CertificateDer<'_>],
        _server_name: &rustls::pki_types::ServerName<'_>,
        _ocsp_response: &[u8],
        _now: rustls::pki_types::UnixTime,
    ) -> Result<rustls::client::danger::ServerCertVerified, rustls::Error> {
        if sha256_hex(end_entity).eq_ignore_ascii_case(&self.expected_fp) {
            Ok(rustls::client::danger::ServerCertVerified::assertion())
        } else {
            Err(rustls::Error::General(
                "mesh node certificate fingerprint mismatch".to_string(),
            ))
        }
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &rustls::pki_types::CertificateDer<'_>,
        dss: &rustls::DigitallySignedStruct,
    ) -> Result<rustls::client::danger::HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls12_signature(message, cert, dss, &self.algorithms)
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &rustls::pki_types::CertificateDer<'_>,
        dss: &rustls::DigitallySignedStruct,
    ) -> Result<rustls::client::danger::HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls13_signature(message, cert, dss, &self.algorithms)
    }

    fn supported_verify_schemes(&self) -> Vec<rustls::SignatureScheme> {
        self.algorithms.supported_schemes()
    }
}

fn env_flag(name: &str) -> bool {
    match std::env::var(name) {
        Ok(v) => matches!(
            v.trim().to_ascii_lowercase().as_str(),
            "1" | "true" | "yes" | "on"
        ),
        Err(_) => false,
    }
}

fn mesh_token() -> Option<String> {
    std::env::var("RNX_MESH_TOKEN")
        .ok()
        .map(|v| v.trim().to_string())
        .filter(|v| !v.is_empty())
}

fn fmt_bytes(bytes: u64) -> String {
    if bytes >= 1024 * 1024 {
        format!("{:.1} MiB", bytes as f64 / (1024.0 * 1024.0))
    } else if bytes >= 1024 {
        format!("{} KiB", bytes / 1024)
    } else {
        format!("{bytes} B")
    }
}

fn stats_path(root: &Path) -> PathBuf {
    root.join(frontend::cache::PROJECT_CACHE_DIR)
        .join("mesh-stats.json")
}

fn load_stats(root: &Path) -> Stats {
    let Ok(text) = std::fs::read_to_string(stats_path(root)) else {
        return BTreeMap::new();
    };
    serde_json::from_str(&text).unwrap_or_default()
}

fn save_stats(root: &Path, stats: &Stats) {
    let path = stats_path(root);
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    if let Ok(text) = serde_json::to_string(stats) {
        let _ = std::fs::write(&path, text);
    }
}

fn present_pkgs() -> HashSet<String> {
    let mut present = HashSet::new();
    for path in frontend::products::product_files() {
        let Some(dir) = path.parent() else { continue };
        if let Some(lines) = frontend::products::manifest_lines(dir)
            && let Some(pkg) = lines.first()
        {
            present.insert(pkg.clone());
        }
    }
    present
}

fn resolve_target_triple(root: &Path, requested: Option<&str>) -> String {
    let loaded = match requested {
        Some(triple) => frontend::project::load_manifest_for_triple(root, Some(triple))
            .or_else(|_| frontend::project::load_manifest(root)),
        None => frontend::project::load_manifest(root),
    };
    let project_targets = match loaded {
        Ok(Some(manifest)) => manifest
            .project
            .map(|cfg| cfg.targets.clone())
            .unwrap_or_default(),
        _ => Vec::new(),
    };
    match sysroot::target::select_target(requested, &project_targets) {
        Ok(target) => target.triple,
        Err(_) => cli::mesh_proto::local_host_triple(),
    }
}

fn excluded_dir(name: &str) -> bool {
    matches!(name, "tests" | "docs" | ".rnx-cache" | "target")
}

fn walk_files(dir: &Path, base: &Path, out: &mut Vec<(String, PathBuf)>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    let mut paths: Vec<PathBuf> = entries.flatten().map(|e| e.path()).collect();
    paths.sort();
    for path in paths {
        let name = path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        let meta = match std::fs::symlink_metadata(&path) {
            Ok(m) => m,
            Err(_) => continue,
        };
        if meta.file_type().is_symlink() {
            continue;
        }
        if meta.file_type().is_dir() {
            if !excluded_dir(&name) {
                walk_files(&path, base, out);
            }
        } else if meta.file_type().is_file() {
            if let Ok(rel) = path.strip_prefix(base) {
                out.push((rel.to_string_lossy().replace('\\', "/"), path));
            }
        }
    }
}

fn std_imports_in(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    let bytes = text.as_bytes();
    let needle = b"@std/";
    let mut i = 0;
    while i + needle.len() <= bytes.len() {
        if &bytes[i..i + needle.len()] == needle {
            let start = i + needle.len();
            let mut end = start;
            while end < bytes.len()
                && (bytes[end].is_ascii_alphanumeric() || bytes[end] == b'_' || bytes[end] == b'-')
            {
                end += 1;
            }
            if end > start {
                out.push(format!("@std/{}", &text[start..end]));
            }
            i = end.max(i + needle.len());
        } else {
            i += 1;
        }
    }
    out
}

fn cfg_version(dir: &Path) -> Option<String> {
    match frontend::project::ProjectConfig::load_from_dir(dir) {
        Ok(Some(cfg)) => Some(cfg.version.clone()),
        _ => None,
    }
}

fn has_manifest(dir: &Path) -> bool {
    dir.join(frontend::project::MANIFEST_FILE).is_file()
}

// Resolve one package to a source directory that is already on this
// machine. Nothing here fetches: path deps resolve against the
// declaring package, registry deps resolve only from the local store
// or project registry cache, and git deps resolve only from an
// existing vendor copy (resolve_git_dep would clone). Native, Rust,
// and URL-tarball specs never resolve, so any action whose closure
// needs them stays on the local build path.
fn resolve_pkg_source(
    pkg: &str,
    spec: Option<&frontend::project::DependencySpec>,
    declaring_dir: &Path,
    root: &Path,
    declaring_cfg: Option<&frontend::project::ProjectConfig>,
) -> Option<(PathBuf, String)> {
    use frontend::project::DependencySpec as Spec;
    if let Some(Spec::Path { path, .. }) = spec {
        let dir = if path.is_absolute() {
            path.clone()
        } else {
            declaring_dir.join(path)
        };
        let dir = std::fs::canonicalize(&dir).ok()?;
        let cfg = frontend::project::ProjectConfig::load_from_dir(&dir).ok()??;
        if cfg.name != pkg {
            return None;
        }
        return Some((dir, cfg.version.clone()));
    }
    if let Some(dir) = frontend::fetch::local_override_dir(pkg, root)
        .filter(|d| has_manifest(d))
        .or_else(|| {
            frontend::fetch::local_override_dir(pkg, declaring_dir).filter(|d| has_manifest(d))
        })
    {
        return Some((dir.clone(), cfg_version(&dir).unwrap_or_default()));
    }
    if pkg.starts_with("@std/")
        && let Some(dir) = frontend::stdvfs::seeded_std_package_dir(pkg)
    {
        return Some((dir.clone(), cfg_version(&dir).unwrap_or_default()));
    }
    let range = match spec {
        Some(Spec::Semver { version, .. }) => version.clone(),
        Some(Spec::Path { .. })
        | Some(Spec::Git { .. })
        | Some(Spec::Native { .. })
        | Some(Spec::Rust { .. })
        | Some(Spec::Url { .. })
        | Some(Spec::Alias { .. }) => return None,
        None => "*".to_string(),
    };
    let version = frontend::fetch::probe_cache(pkg, &range).resolved?;
    let base = match declaring_cfg {
        Some(cfg) => {
            frontend::fetch::registry_base_for(pkg, cfg.registry.as_ref(), &cfg.registries)
        }
        None => format!("https://{}", frontend::fetch::DEFAULT_REGISTRY_DOMAIN),
    };
    let mut dirs: Vec<PathBuf> = Vec::new();
    for have in frontend::fetch::scan_cache_have().iter() {
        if have.full == pkg
            && have.version == version
            && let Some(dir) = frontend::fetch::store_pkg_dir(&have.integrity)
        {
            dirs.push(dir);
        }
    }
    if let Some(dir) = frontend::fetch::find_cached_package_dir(&base, pkg, &version) {
        dirs.push(dir);
    }
    dirs.push(frontend::fetch::project_package_dir(
        root, &base, pkg, &version,
    ));
    dirs.into_iter().find(|d| has_manifest(d)).map(|d| {
        (
            d.clone(),
            cfg_version(&d).unwrap_or_else(|| version.clone()),
        )
    })
}

fn import_pkgs_in(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    for line in text.lines() {
        let Some(at) = line.find("import") else {
            continue;
        };
        let rest = &line[at..];
        let mut chars = rest.char_indices();
        while let Some((i, c)) = chars.next() {
            if c != '"' {
                continue;
            }
            let Some(end) = rest[i + 1..].find('"') else {
                break;
            };
            let quoted = &rest[i + 1..i + 1 + end];
            if !quoted.is_empty()
                && !quoted.starts_with('.')
                && !quoted.starts_with('/')
                && !quoted.contains(char::is_whitespace)
            {
                out.push(quoted.to_string());
            }
            chars.nth(end);
        }
    }
    out.sort();
    out.dedup();
    out
}

struct ClosureItem {
    pkg: String,
    spec: Option<frontend::project::DependencySpec>,
    declaring_dir: PathBuf,
    declaring_cfg: Option<Arc<frontend::project::ProjectConfig>>,
    strict: bool,
}

struct PackageClosure {
    packages: Vec<(String, PathBuf, String)>,
    prerequisites: HashSet<String>,
}

fn closure_pkgs(
    top_pkg: &str,
    root: &Path,
    top_spec: Option<frontend::project::DependencySpec>,
) -> Option<PackageClosure> {
    // Declared dependencies are not enough: std packages import each
    // other without declaring it (fs imports bytes and sync), and the
    // ambient prelude is implicit. The closure follows declared deps,
    // imports in sources, and prelude. Declared deps and @std/* imports
    // are strict: an unresolvable one makes the whole action local.
    // Other bare imports discovered in sources are best effort, since
    // a quoted name may not be a package at all.
    use frontend::project::DependencySpec as Spec;
    let root_cfg = frontend::project::ProjectConfig::load_from_dir(root)
        .ok()
        .flatten();
    let mut order: Vec<(String, PathBuf, String)> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    let mut imports = HashMap::new();
    let mut queue: Vec<ClosureItem> = vec![ClosureItem {
        pkg: top_pkg.to_string(),
        spec: top_spec,
        declaring_dir: root.to_path_buf(),
        declaring_cfg: root_cfg.clone(),
        strict: true,
    }];
    if top_pkg != "@std/prelude" {
        queue.push(ClosureItem {
            pkg: "@std/prelude".to_string(),
            spec: None,
            declaring_dir: root.to_path_buf(),
            declaring_cfg: root_cfg.clone(),
            strict: true,
        });
    }
    let mut head = 0;
    while head < queue.len() {
        let item = &queue[head];
        head += 1;
        if !seen.insert(item.pkg.clone()) {
            continue;
        }
        let Some((dir, version)) = resolve_pkg_source(
            &item.pkg,
            item.spec.as_ref(),
            &item.declaring_dir,
            root,
            item.declaring_cfg.as_deref(),
        ) else {
            if item.strict {
                return None;
            }
            continue;
        };
        let pkg = item.pkg.clone();
        order.push((pkg.clone(), dir.clone(), version));
        let mut next: Vec<ClosureItem> = Vec::new();
        let cfg = frontend::project::ProjectConfig::load_from_dir(&dir)
            .ok()
            .flatten();
        if let Some(cfg) = &cfg {
            for (dep, spec) in &cfg.dependencies {
                let (real, real_spec) = match spec {
                    Spec::Alias { .. } => {
                        match frontend::modules::resolve_alias_spec(&dir, cfg, dep, &mut Vec::new())
                        {
                            Ok(pair) => pair,
                            Err(_) => return None,
                        }
                    }
                    other => (dep.clone(), other.clone()),
                };
                match &real_spec {
                    Spec::Native { .. } | Spec::Rust { .. } | Spec::Url { .. } => {
                        return None;
                    }
                    _ => {}
                }
                next.push(ClosureItem {
                    pkg: real,
                    spec: Some(real_spec),
                    declaring_dir: dir.clone(),
                    declaring_cfg: Some(cfg.clone()),
                    strict: true,
                });
            }
        }
        let mut files = Vec::new();
        walk_files(&dir, &dir, &mut files);
        for (rel, path) in &files {
            if rel.ends_with(".rnx")
                && let Ok(text) = std::fs::read_to_string(path)
            {
                for dep in std_imports_in(&text) {
                    next.push(ClosureItem {
                        pkg: dep,
                        spec: None,
                        declaring_dir: dir.clone(),
                        declaring_cfg: cfg.clone(),
                        strict: true,
                    });
                }
                for dep in import_pkgs_in(&text) {
                    if !dep.starts_with("@std/") {
                        next.push(ClosureItem {
                            pkg: dep,
                            spec: None,
                            declaring_dir: dir.clone(),
                            declaring_cfg: cfg.clone(),
                            strict: false,
                        });
                    }
                }
            }
        }
        next.sort_by(|a, b| a.pkg.cmp(&b.pkg).then_with(|| b.strict.cmp(&a.strict)));
        next.dedup_by(|a, b| a.pkg == b.pkg);
        imports.insert(
            pkg,
            next.iter().map(|dep| dep.pkg.clone()).collect::<Vec<_>>(),
        );
        for dep in next {
            if !seen.contains(&dep.pkg) && !queue.iter().any(|q| q.pkg == dep.pkg) {
                queue.push(dep);
            }
        }
    }
    // The ambient prelude ships as source; only explicit edges order product actions.
    let mut prerequisites = HashSet::new();
    let mut stack = vec![top_pkg];
    while let Some(pkg) = stack.pop() {
        if prerequisites.insert(pkg.to_string())
            && let Some(deps) = imports.get(pkg)
        {
            stack.extend(deps.iter().map(String::as_str));
        }
    }
    prerequisites.remove(top_pkg);
    Some(PackageClosure {
        packages: order,
        prerequisites,
    })
}

fn json_escape(text: &str) -> String {
    text.replace('\\', "\\\\").replace('"', "\\\"")
}

fn build_candidate(
    pkg: &str,
    version: &str,
    target_triple: &str,
    action_id: u64,
    pkgs: &[(String, PathBuf, String)],
) -> Result<Candidate, String> {
    let version = pkgs
        .iter()
        .find(|(name, _, _)| name == pkg)
        .map(|(_, _, v)| v.as_str())
        .filter(|v| !v.is_empty())
        .unwrap_or(version)
        .to_string();
    let mut files: Vec<FileInput> = Vec::new();
    let mut blobs: HashMap<String, Arc<Vec<u8>>> = HashMap::new();
    let mut input_bytes: u64 = 0;
    // Whole-file blobs live in this in-memory map for the phase and are
    // served over the mesh connection on PUT. The frontend store CAS caps
    // blobs at 1 MiB chunks, so it cannot hold whole files by whole-file
    // digest; mesh transfers do not go through it.
    for (dep, dir, _) in pkgs {
        let mut walked = Vec::new();
        walk_files(dir, dir, &mut walked);
        for (rel, path) in walked {
            let bytes = std::fs::read(&path)
                .map_err(|e| format!("cannot read `{}`: {e}", path.display()))?;
            let digest = sha256_hex(&bytes);
            input_bytes += bytes.len() as u64;
            blobs.insert(digest.clone(), Arc::new(bytes));
            files.push(FileInput {
                rel_path: format!("vendor/{dep}/{rel}"),
                digest,
            });
        }
    }
    let entry_text = format!("import \"{pkg}\";\nfn Main(): Int {{ return 0; }}\n");
    let entry_digest = sha256_hex(entry_text.as_bytes());
    input_bytes += entry_text.len() as u64;
    blobs.insert(entry_digest.clone(), Arc::new(entry_text.into_bytes()));
    files.push(FileInput {
        rel_path: "src/main.rnx".to_string(),
        digest: entry_digest,
    });
    files.sort_by(|a, b| a.rel_path.cmp(&b.rel_path));
    let manifest = format!(
        "export default {{\n    project: {{\n        name: \"mesh-worker\",\n        version: \"0.1.0\"\n    }},\n    entries: {{\n        main: \"src/main.rnx\"\n    }},\n    dependencies: {{\n        \"{}\": {{ version: \"{}\" }}\n    }}\n}}\n",
        json_escape(pkg),
        json_escape(&version)
    );
    Ok(Candidate {
        pkg: pkg.to_string(),
        action: Action {
            id: action_id,
            toolchain_digest: toolchain_digest_for(target_triple),
            target_triple: target_triple.to_string(),
            manifest,
            entry_rel: "src/main.rnx".to_string(),
            vendor_rel: Some("vendor".to_string()),
            target_pkg: pkg.to_string(),
            files,
        },
        blobs,
        input_bytes,
        test_job: None,
    })
}

// --- Shard footprint sizer (P2b part 3, port of shard.rnx) ----------------
//
// Constants from shard.rnx: SAFETY_FACTOR 6/5 (1.2x), OOM_RESIZE 5/4
// (1.25x), EWMA_ALPHA 3/10 (0.3), DEFAULT_EST_RAM_MB 512,
// DEFAULT_EST_TEST_MS 100. `estimateShardSize` there is
// `estRam = base + n * ramPerTest`, `estDuration = sum(member estMs)`;
// this port uses base 256, 32 MB/test, 100 ms/test, and caps
// `estCpuUnits` at the dispatch cap (MAX_IN_FLIGHT_CANDIDATES).

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct ShardSizeEntry {
    pub est_ram_mb: u64,
    pub est_duration_ms: u64,
    pub samples: u32,
}

pub type ShardSizeHistory = BTreeMap<String, ShardSizeEntry>;

fn shard_sizes_path(root: &Path) -> PathBuf {
    root.join(frontend::cache::PROJECT_CACHE_DIR)
        .join("mesh-shard-sizes.json")
}

fn load_shard_sizes(root: &Path) -> ShardSizeHistory {
    std::fs::read_to_string(shard_sizes_path(root))
        .ok()
        .and_then(|text| serde_json::from_str(&text).ok())
        .unwrap_or_default()
}

fn save_shard_sizes(root: &Path, history: &ShardSizeHistory) {
    let path = shard_sizes_path(root);
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    if let Ok(text) = serde_json::to_string(history) {
        let tmp = path.with_extension(format!("tmp-{}", std::process::id()));
        if std::fs::write(&tmp, text).is_ok() {
            let _ = std::fs::rename(&tmp, &path);
        }
    }
}

fn ewma_int(prev: u64, sample: u64) -> u64 {
    (3 * sample + 7 * prev) / 10
}

fn bump_ram_on_oom(est_ram_mb: u64) -> u64 {
    let base = if est_ram_mb < 1 {
        cli::mesh_proto::DEFAULT_EST_RAM_MB
    } else {
        est_ram_mb
    };
    (base * 5 + 3) / 4
}

fn record_shard_sample(history: &mut ShardSizeHistory, digest_class: &str, obs_duration_ms: u64) {
    match history.get_mut(digest_class) {
        Some(entry) => {
            entry.est_duration_ms = ewma_int(entry.est_duration_ms, obs_duration_ms);
            entry.samples += 1;
        }
        None => {
            history.insert(
                digest_class.to_string(),
                ShardSizeEntry {
                    est_ram_mb: cli::mesh_proto::DEFAULT_EST_RAM_MB,
                    est_duration_ms: obs_duration_ms,
                    samples: 1,
                },
            );
        }
    }
}

fn record_shard_oom(history: &mut ShardSizeHistory, digest_class: &str, fallback_ram_mb: u64) {
    match history.get_mut(digest_class) {
        Some(entry) => {
            entry.est_ram_mb = bump_ram_on_oom(entry.est_ram_mb);
            entry.samples += 1;
        }
        None => {
            history.insert(
                digest_class.to_string(),
                ShardSizeEntry {
                    est_ram_mb: bump_ram_on_oom(fallback_ram_mb),
                    est_duration_ms: 0,
                    samples: 1,
                },
            );
        }
    }
}

fn est_shard_ram(history: &ShardSizeHistory, digest_class: &str) -> u64 {
    history
        .get(digest_class)
        .map(|entry| entry.est_ram_mb)
        .unwrap_or(cli::mesh_proto::DEFAULT_EST_RAM_MB)
}

/// Estimate `(est_ram_mb, est_cpu_units, est_cost_ms)` for one shard.
/// History (keyed by the shard's `membership_digest`) overrides the
/// cold formula when present.
fn est_shard_footprint(
    members: &[cli::ListedTest],
    history_entry: Option<&ShardSizeEntry>,
) -> (u64, u32, u64) {
    let segments = test_segments(members).len();
    let est_ram_mb = match history_entry {
        Some(entry) => entry.est_ram_mb,
        None => 256 + members.len() as u64 * 32,
    };
    let est_cpu_units = segments.min(MAX_IN_FLIGHT_CANDIDATES) as u32;
    let est_cost_ms = members.len() as u64 * cli::mesh_proto::DEFAULT_EST_TEST_MS;
    (est_ram_mb, est_cpu_units, est_cost_ms)
}

/// `fitsPeerMemory` (shard.rnx): `avail * 5 >= est * 6` and the
/// per-action cap, with 0 = unknown treated as no limit.
fn peer_fits_ram(beacon: &cli::mesh_proto::Beacon, est_ram_mb: u64) -> bool {
    if est_ram_mb > 0 && beacon.max_action_ram_mb > 0 && est_ram_mb > beacon.max_action_ram_mb {
        return false;
    }
    if est_ram_mb == 0 {
        return true;
    }
    let avail = beacon.ram_free_mb.saturating_sub(beacon.reserved_ram_mb);
    avail * 5 >= est_ram_mb * 6
}

// --- Test-shard planning (P2b part 2) -------------------------------------
//
// Rust port of the P2a pocket (compiler/selfhost/mesh/shard.rnx):
// `sortFrozenMembers`, `serializeMembership`, `membershipDigest`,
// `segmentMembers`, and the Range split of `planShards`. Duplication is
// bounded to this section: the pocket stays the design source of truth,
// this port is the dispatch source. Golden cross-checks pin the digest.

/// Group consecutive serial tests in the same file into one segment;
/// parallel tests are single-test segments (mirrors shard.rnx
/// `segmentMembers` over the frozen sorted order).
fn test_segments(members: &[cli::ListedTest]) -> Vec<Vec<cli::ListedTest>> {
    let mut sorted = members.to_vec();
    sorted.sort_by(|a, b| a.file.cmp(&b.file).then_with(|| a.name.cmp(&b.name)));
    let mut segments: Vec<Vec<cli::ListedTest>> = Vec::new();
    for member in sorted {
        if member.serial {
            if let Some(last) = segments.last_mut() {
                if last[0].serial && last[0].file == member.file {
                    last.push(member);
                    continue;
                }
            }
        }
        segments.push(vec![member]);
    }
    segments
}

/// Range split over whole segments, never cutting a serial segment
/// (mirrors shard.rnx `planShards` Range mode).
fn plan_range_shards(
    members: &[cli::ListedTest],
    partitions: u32,
) -> Result<Vec<Vec<cli::ListedTest>>, String> {
    if partitions < 1 {
        return Err("partition count must be at least 1".to_string());
    }
    let segments = test_segments(members);
    let total = members.len();
    let mut buckets: Vec<Vec<cli::ListedTest>> = vec![Vec::new(); partitions as usize];
    let mut current = 0usize;
    let mut assigned = 0usize;
    for segment in segments {
        let mut target = ((current + 1) * total + partitions as usize - 1) / partitions as usize;
        while current < partitions as usize - 1 && assigned >= target {
            current += 1;
            target = ((current + 1) * total + partitions as usize - 1) / partitions as usize;
        }
        assigned += segment.len();
        buckets[current].extend(segment);
    }
    // Coverage: disjoint and exhaustive by construction (each member is
    // pushed exactly once); verify against the frozen set.
    let mut seen: Vec<String> = Vec::new();
    for bucket in &buckets {
        for member in bucket {
            let key = format!("{}::{}", member.file, member.name);
            if seen.contains(&key) {
                return Err(format!("duplicate shard member: {key}"));
            }
            seen.push(key);
        }
    }
    if seen.len() != total {
        return Err("shard coverage is not exhaustive".to_string());
    }
    Ok(buckets)
}

/// Freeze the membership of `pkg_root` via `list_tests`, split it into
/// `partitions` shards (Range mode), and build one dispatchable
/// `Candidate` per shard. Est fields are 0 (unsized this slice).
pub fn plan_test_jobs(
    pkg_root: &Path,
    target_triple: &str,
    partitions: u32,
    profile: &str,
    base_id: u64,
) -> Result<Vec<Candidate>, String> {
    let config = frontend::project::ProjectConfig::load_from_dir(pkg_root)
        .map_err(|e| format!("cannot load `{}`: {e}", pkg_root.display()))?
        .ok_or_else(|| format!("{}: missing [project] section", pkg_root.display()))?;
    let pkg = config.name.clone();
    let manifest = std::fs::read_to_string(pkg_root.join(frontend::project::MANIFEST_FILE))
        .map_err(|e| format!("cannot read manifest: {e}"))?;
    let entry_path = config.main_path(pkg_root);
    let entry_rel = entry_path
        .strip_prefix(pkg_root)
        .map(|p| p.to_string_lossy().replace('\\', "/"))
        .unwrap_or_else(|_| entry_path.to_string_lossy().replace('\\', "/"));
    let listed = cli::list_tests(pkg_root, None, false, &[])
        .map_err(|diags| {
            diags.first()
                .map(|d| d.message.clone())
                .unwrap_or_else(|| "list_tests failed".to_string())
        })?;
    if listed.is_empty() {
        return Err(format!("no tests listed for `{pkg}`"));
    }
    // Freeze: sort by (file, name), dedupe by (file, name).
    let mut frozen: Vec<cli::ListedTest> = listed;
    frozen.sort_by(|a, b| a.file.cmp(&b.file).then_with(|| a.name.cmp(&b.name)));
    let mut seen_keys: Vec<String> = Vec::new();
    frozen.retain(|m| {
        let key = format!("{}::{}", m.file, m.name);
        if seen_keys.contains(&key) {
            false
        } else {
            seen_keys.push(key);
            true
        }
    });
    let shards = plan_range_shards(&frozen, partitions)?;
    let mut history = load_shard_sizes(pkg_root);
    // Snapshot digest over the frozen source files (sorted by rel_path).
    let mut files: Vec<(String, PathBuf)> = Vec::new();
    walk_test_files(pkg_root, pkg_root, &mut files);
    files.sort_by(|a, b| a.0.cmp(&b.0));
    let mut snap_text = String::new();
    let mut blobs: HashMap<String, Arc<Vec<u8>>> = HashMap::new();
    let mut input_bytes: u64 = 0;
    let mut action_files: Vec<FileInput> = Vec::new();
    for (rel, path) in &files {
        let bytes = std::fs::read(path).map_err(|e| format!("cannot read `{rel}`: {e}"))?;
        let file_digest = sha256_hex(&bytes);
        input_bytes += bytes.len() as u64;
        snap_text.push_str(&format!("{rel}:{file_digest}\n"));
        blobs.insert(file_digest.clone(), Arc::new(bytes));
        action_files.push(FileInput {
            rel_path: rel.clone(),
            digest: file_digest,
        });
    }
    let snapshot_digest = sha256_hex(snap_text.as_bytes());
    let env_allowlist: Vec<String> = [
        "CARGO_TARGET_DIR",
        "NO_COLOR",
        "RNX_CACHE_HOME",
        "RNX_VENDOR_DIR",
        "TMPDIR",
    ]
    .iter()
    .map(|k| k.to_string())
    .collect();
    let mut candidates = Vec::with_capacity(shards.len());
    for (shard_id, shard_members) in shards.into_iter().enumerate() {
        let shard_membership: Vec<String> = shard_members
            .iter()
            .map(|m| format!("{}::{}", m.file, m.name))
            .collect();
        let serial_pinned: Vec<String> = shard_members
            .iter()
            .filter(|m| m.serial)
            .map(|m| format!("{}::{}", m.file, m.name))
            .collect();
        let shard_digest = membership_digest_pocket(&pkg, &shard_membership);
        let (est_ram_mb, est_cpu_units, est_cost_ms) =
            est_shard_footprint(&shard_members, history.get(&shard_digest));
        let job = TestJob {
            job_id: base_id + shard_id as u64,
            shard_id: shard_id as u32,
            total_shards: partitions,
            partition: format!("range:{shard_id}/{partitions}"),
            snapshot_digest: snapshot_digest.clone(),
            // Digest of this shard's membership (worker recomputes it).
            membership_digest: shard_digest,
            membership: shard_membership,
            serial_pinned,
            sandbox_policy: "per-unit-tmp".to_string(),
            profile: profile.to_string(),
            filter: String::new(),
            env_allowlist: env_allowlist.clone(),
            tmpdir_rel: format!("tmp/mesh-{shard_id}"),
            est_ram_mb,
            est_cpu_units,
            est_cost_ms,
        };
        candidates.push(Candidate {
            pkg: pkg.clone(),
            action: Action {
                id: job.job_id,
                toolchain_digest: toolchain_digest_for(target_triple),
                target_triple: target_triple.to_string(),
                manifest: manifest.clone(),
                entry_rel: entry_rel.clone(),
                vendor_rel: None,
                target_pkg: pkg.clone(),
                files: action_files.clone(),
            },
            blobs: blobs.clone(),
            input_bytes,
            test_job: Some(job),
        });
    }
    Ok(candidates)
}

/// Walk `dir` collecting files (rel paths with `/` separators), skipping
/// `.rnx-cache` and `target` directories (tests/ and src/ included).
fn walk_test_files(dir: &Path, base: &Path, out: &mut Vec<(String, PathBuf)>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    let mut paths: Vec<PathBuf> = entries.flatten().map(|e| e.path()).collect();
    paths.sort();
    for path in paths {
        let name = path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        let meta = match std::fs::symlink_metadata(&path) {
            Ok(m) => m,
            Err(_) => continue,
        };
        if meta.file_type().is_symlink() {
            continue;
        }
        if meta.file_type().is_dir() {
            if name != ".rnx-cache" && name != "target" {
                walk_test_files(&path, base, out);
            }
        } else if meta.file_type().is_file() {
            if let Ok(rel) = path.strip_prefix(base) {
                out.push((rel.to_string_lossy().replace('\\', "/"), path));
            }
        }
    }
}

/// Dispatch one test-shard candidate. An `infra` Result retries the
/// shard once (evidence preserved); a second infra loss is an error.
pub fn dispatch_test_shard(
    nodes: &[SeenNode],
    candidate: &Arc<Candidate>,
    est_local_ms: u64,
    speeds: &HashMap<String, f64>,
    bw: f64,
    token: Option<&str>,
    insecure: bool,
    peers: Arc<DispatchPeers>,
    history: &mut ShardSizeHistory,
    root: &Path,
) -> Result<(DispatchWin, u32), String> {
    let Some(job) = &candidate.test_job else {
        return Err(format!("shard {} has no test_job", candidate.pkg));
    };
    let digest_class = job.membership_digest.clone();
    let mut candidate = candidate.clone();
    let mut infra_retries: u32 = 0;
    let mut oom_reroutes: u32 = 0;
    let mut attempt_nodes: Vec<SeenNode> = nodes.to_vec();
    for attempt in 0..4 {
        let outcome = dispatch_candidate(
            &attempt_nodes,
            &candidate,
            est_local_ms,
            speeds,
            bw,
            token,
            insecure,
            peers.clone(),
            None,
        );
        match outcome.win {
            Some(win) if !win.outputs.is_empty() => {
                record_shard_sample(history, &digest_class, win.ok.duration_ms);
                save_shard_sizes(root, history);
                return Ok((win, infra_retries));
            }
            Some(win) if win.oom => {
                // OOM: bump est 1.25x (persisted), reroute larger, no strike.
                record_shard_oom(history, &digest_class, win.est_ram_mb);
                save_shard_sizes(root, history);
                let bumped = bump_ram_on_oom(win.est_ram_mb);
                let mut bumped_candidate = (*candidate).clone();
                if let Some(job) = &mut bumped_candidate.test_job {
                    job.est_ram_mb = bumped;
                }
                candidate = Arc::new(bumped_candidate);
                if oom_reroutes < 2 {
                    oom_reroutes += 1;
                    let failed_id = win.node.beacon.node_id.clone();
                    attempt_nodes = nodes
                        .iter()
                        .filter(|n| n.beacon.node_id != failed_id || nodes.len() == 1)
                        .cloned()
                        .collect();
                    attempt_nodes.sort_by(|a, b| {
                        b.beacon.ram_free_mb
                            .cmp(&a.beacon.ram_free_mb)
                            .then_with(|| a.beacon.node_id.cmp(&b.beacon.node_id))
                    });
                } else if bumped <= cli::mesh_proto::free_ram_mb() {
                    // Local fallback: run in-process on the coordinator.
                    use cli::mesh_proto::ChunkStore as _;
                    let mut cas = cli::mesh_proto::RamCas::new(64 * 1024 * 1024);
                    for (digest, bytes) in &candidate.blobs {
                        cas.put(digest, bytes)?;
                    }
                    let job = candidate.test_job.as_ref().ok_or_else(|| {
                        format!("shard {} lost its test_job", candidate.pkg)
                    })?;
                    let (output, _summary, _is_oom) =
                        cli::mesh_worker::execute_test_job(&candidate.action, job, &cas)?;
                    let mut assembled: Vec<u8> = Vec::new();
                    for digest in &output.chunks {
                        assembled.extend_from_slice(&cas.get(digest).ok_or_else(|| {
                            format!("shard {} event chunk {digest} vanished", candidate.pkg)
                        })?);
                    }
                    return Ok((
                        DispatchWin {
                            node: nodes[0].clone(),
                            ok: AttemptOk {
                                duration_ms: 0,
                                observed_ms: 0,
                                transferred: 0,
                            },
                            measured_bw: 0.0,
                            oom: false,
                            est_ram_mb: bumped,
                            outputs: vec![(output.rel_path, assembled)],
                        },
                        infra_retries,
                    ));
                } else {
                    return Err(format!(
                        "shard {} OOM: required {bumped} MB exceeds local {} MB",
                        candidate.pkg,
                        cli::mesh_proto::free_ram_mb()
                    ));
                }
            }
            Some(_) if attempt == 0 => {
                infra_retries += 1;
            }
            Some(_) => return Err(format!("shard {} infra lost after retry", candidate.pkg)),
            None => return Err(format!("shard {} dispatch failed", candidate.pkg)),
        }
    }
    Err(format!("shard {} dispatch exhausted", candidate.pkg))
}

/// One parsed test result from an event stream.
#[derive(Debug, Clone, PartialEq)]
pub struct MergedTest {
    pub file: String,
    pub name: String,
    pub status: cli::test_runner::Status,
    pub ms: i64,
    pub flaky: bool,
}

/// Merge per-shard event streams into frozen membership order.
/// Infra attempts are retried by the dispatcher before this merge, so
/// each stream contributes one attempt per test; `merge_attempt`
/// semantics (fail->pass is flaky, pass->fail keeps pass) apply when a
/// shard stream carries a rerun of the same test.
pub fn merge_shard_streams(
    frozen: &[(String, String)],
    streams: &[(u32, Vec<u8>)],
) -> Result<Vec<MergedTest>, String> {
    let mut order: Vec<(u32, &Vec<u8>)> = streams.iter().map(|(id, bytes)| (*id, bytes)).collect();
    order.sort_by_key(|(shard_id, _)| *shard_id);
    let mut folded: Vec<MergedTest> = Vec::new();
    for (_shard_id, bytes) in order {
        let text = String::from_utf8_lossy(bytes);
        for line in text.lines() {
            let Some(value) = parse_event_json(line) else { continue };
            let kind = value.get("kind").and_then(|v| v.as_str()).unwrap_or("");
            if kind != "test_pass" && kind != "test_fail" && kind != "test_skip" {
                continue;
            }
            let file = value.get("file").and_then(|v| v.as_str()).unwrap_or("");
            let name = value.get("name").and_then(|v| v.as_str()).unwrap_or("");
            if file.is_empty() || name.is_empty() {
                continue;
            }
            let status = match kind {
                "test_pass" => cli::test_runner::Status::Pass,
                "test_skip" => cli::test_runner::Status::Skip,
                _ => cli::test_runner::Status::Fail,
            };
            let ns = value.get("ns").and_then(|v| v.as_i64()).unwrap_or(0);
            let next = MergedTest {
                file: file.to_string(),
                name: name.to_string(),
                status,
                ms: ns / 1_000_000,
                flaky: false,
            };
            if let Some(existing) = folded
                .iter_mut()
                .find(|r| r.file == next.file && r.name == next.name)
            {
                if next.status == cli::test_runner::Status::Pass
                    && existing.status == cli::test_runner::Status::Fail
                {
                    existing.flaky = true;
                }
                if next.status == cli::test_runner::Status::Pass {
                    existing.status = cli::test_runner::Status::Pass;
                } else if existing.status != cli::test_runner::Status::Pass {
                    existing.status = next.status;
                }
                existing.ms = next.ms;
            } else {
                folded.push(next);
            }
        }
    }
    let mut merged: Vec<MergedTest> = Vec::with_capacity(frozen.len());
    for (file, name) in frozen {
        match folded.iter().find(|r| &r.file == file && &r.name == name) {
            Some(result) => merged.push(result.clone()),
            None => return Err(format!("missing shard result: {file}::{name}")),
        }
    }
    Ok(merged)
}

fn parse_event_json(line: &str) -> Option<serde_json::Value> {
    let plain = cli::term::strip_ansi(line);
    let json = plain.strip_prefix(cli::test_runner::EVENT_PREFIX)?;
    serde_json::from_str(json).ok()
}

// Non-std packages reachable from the project manifest whose sources
// resolve locally (see resolve_pkg_source). Std packages are covered
// by the pin fast path and excluded here. The result is sorted by
// package name; dispatch order never depends on hash iteration.
fn dep_candidates(root: &Path) -> Vec<(String, String, Option<frontend::project::DependencySpec>)> {
    use frontend::project::DependencySpec as Spec;
    let mut starts: Vec<(PathBuf, Arc<frontend::project::ProjectConfig>)> = Vec::new();
    if let Ok(Some(manifest)) = frontend::project::load_manifest(root) {
        match manifest.workspace {
            Some(ws) => {
                if let Ok(members) = frontend::project::resolve_workspace_members(root, &ws) {
                    starts.extend(members.into_values());
                }
            }
            None => {
                if let Some(cfg) = manifest.project {
                    starts.push((root.to_path_buf(), cfg));
                }
            }
        }
    }
    starts.sort_by(|a, b| a.0.cmp(&b.0));
    let mut found: BTreeMap<String, (String, Option<Spec>)> = BTreeMap::new();
    let mut seen: HashSet<String> = HashSet::new();
    let mut queue: Vec<ClosureItem> = Vec::new();
    let push_declared = |cfg: &Arc<frontend::project::ProjectConfig>,
                         dir: &Path,
                         queue: &mut Vec<ClosureItem>| {
        for (dep, spec) in &cfg.dependencies {
            let (real, real_spec) = match spec {
                Spec::Alias { .. } => {
                    match frontend::modules::resolve_alias_spec(dir, cfg, dep, &mut Vec::new()) {
                        Ok(pair) => pair,
                        Err(_) => continue,
                    }
                }
                other => (dep.clone(), other.clone()),
            };
            queue.push(ClosureItem {
                pkg: real,
                spec: Some(real_spec),
                declaring_dir: dir.to_path_buf(),
                declaring_cfg: Some(cfg.clone()),
                strict: true,
            });
        }
    };
    for (dir, cfg) in &starts {
        push_declared(cfg, dir, &mut queue);
    }
    let mut head = 0;
    while head < queue.len() {
        let item = &queue[head];
        head += 1;
        if item.pkg.starts_with("@std/") || !seen.insert(item.pkg.clone()) {
            continue;
        }
        let Some((dir, version)) = resolve_pkg_source(
            &item.pkg,
            item.spec.as_ref(),
            &item.declaring_dir,
            root,
            item.declaring_cfg.as_deref(),
        ) else {
            continue;
        };
        found.insert(item.pkg.clone(), (version, item.spec.clone()));
        if let Ok(Some(cfg)) = frontend::project::ProjectConfig::load_from_dir(&dir) {
            push_declared(&cfg, &dir, &mut queue);
        }
    }
    found
        .into_iter()
        .map(|(pkg, (version, spec))| (pkg, version, spec))
        .collect()
}

fn resolve_peers(peers: &[String]) -> Vec<SocketAddr> {
    let mut out = Vec::new();
    for text in peers {
        if let Ok(mut addrs) = text.to_socket_addrs()
            && let Some(addr) = addrs.next()
        {
            out.push(addr);
        }
    }
    out
}

fn start_discovery(
    peers: Vec<SocketAddr>,
) -> (
    Arc<Mutex<NodeCache>>,
    Arc<AtomicBool>,
    Option<std::thread::JoinHandle<()>>,
) {
    let cache = Arc::new(Mutex::new(NodeCache::new(
        Duration::from_secs(CACHE_TTL_SECS),
        MAX_STRIKES,
    )));
    let stop = Arc::new(AtomicBool::new(false));
    // Queries go out on an ephemeral socket: directed replies return to
    // its unique port. The shared discovery port (SO_REUSEADDR) would let
    // parallel coordinators steal each other's replies. A second socket
    // passively listens on DISCOVERY_PORT for broadcast beacons, falling
    // back to query-only mode when the bind fails.
    let query_socket = match UdpSocket::bind("0.0.0.0:0") {
        Ok(s) => s,
        Err(_) => return (cache, stop, None),
    };
    query_socket.set_broadcast(true).ok();
    query_socket
        .set_read_timeout(Some(Duration::from_millis(50)))
        .ok();
    // Directed mode (explicit peers): query-only on the ephemeral socket.
    // Binding the shared discovery port would also admit ambient beacons
    // from unrelated nodes (and parallel test daemons) into this build.
    let listen_socket = if peers.is_empty() {
        mesh_disc::bind_discovery(SocketAddr::from((
            [0, 0, 0, 0],
            cli::mesh_proto::DISCOVERY_PORT,
        )))
        .ok()
        .map(|s| {
            s.set_broadcast(true).ok();
            s.set_read_timeout(Some(Duration::from_millis(50))).ok();
            s
        })
    } else {
        None
    };
    let thread_cache = cache.clone();
    let thread_stop = stop.clone();
    let handle = std::thread::spawn(move || {
        let mut last_directed = Instant::now() - Duration::from_secs(10);
        let mut last_broadcast = Instant::now() - Duration::from_secs(10);
        let mut buf = [0u8; 65536];
        let mut recv =
            |socket: &UdpSocket, cache: &Arc<Mutex<NodeCache>>| match socket.recv_from(&mut buf) {
                Ok((n, src)) => {
                    if let Some(beacon) = mesh_disc::parse_beacon(&buf[..n]) {
                        if let Ok(mut guard) = cache.lock() {
                            guard.observe_at(beacon, Some(src), now_ms());
                        }
                    }
                }
                Err(e)
                    if e.kind() == io::ErrorKind::WouldBlock
                        || e.kind() == io::ErrorKind::TimedOut => {}
                Err(_) => {}
            };
        while !thread_stop.load(Ordering::Relaxed) {
            let now = Instant::now();
            if !peers.is_empty()
                && now.duration_since(last_directed)
                    >= Duration::from_millis(DIRECTED_QUERY_INTERVAL_MS)
            {
                mesh_disc::send_probe_query(&query_socket, &peers, &mesh_disc::probe_nonce());
                last_directed = now;
            }
            if peers.is_empty()
                && now.duration_since(last_broadcast)
                    >= Duration::from_millis(BROADCAST_QUERY_INTERVAL_MS)
            {
                let socket = listen_socket.as_ref().unwrap_or(&query_socket);
                mesh_disc::send_probe_query(
                    socket,
                    &[broadcast_target()],
                    &mesh_disc::probe_nonce(),
                );
                last_broadcast = now;
            }
            recv(&query_socket, &thread_cache);
            if let Some(socket) = listen_socket.as_ref() {
                recv(socket, &thread_cache);
            }
            if let Ok(mut guard) = thread_cache.lock() {
                guard.prune();
            }
        }
    });
    (cache, stop, Some(handle))
}

fn node_ip(seen: &SeenNode) -> String {
    seen.addr
        .map(|a| a.ip().to_string())
        .unwrap_or_else(|| "127.0.0.1".to_string())
}

fn connect_node(seen: &SeenNode, token: Option<&str>, insecure: bool) -> Result<Conn, String> {
    let ip = node_ip(seen);
    let addr: SocketAddr = format!("{ip}:{}", seen.beacon.tcp_port)
        .to_socket_addrs()
        .map_err(|e| e.to_string())?
        .next()
        .ok_or_else(|| "unresolvable node address".to_string())?;
    let sock = TcpStream::connect_timeout(&addr, Duration::from_secs(5))
        .map_err(|e| format!("connect {addr}: {e}"))?;
    sock.set_read_timeout(Some(Duration::from_secs(5))).ok();
    sock.set_write_timeout(Some(Duration::from_secs(5))).ok();
    let mut conn: Conn = if insecure {
        Conn::Plain(sock)
    } else {
        if seen.beacon.cert_fp.is_empty() {
            return Err("node beacon carries no certificate fingerprint".to_string());
        }
        let provider = Arc::new(rustls::crypto::ring::default_provider());
        let algorithms = provider.signature_verification_algorithms;
        let config = rustls::ClientConfig::builder_with_provider(provider)
            .with_protocol_versions(rustls::ALL_VERSIONS)
            .map_err(|e| e.to_string())?
            .dangerous()
            .with_custom_certificate_verifier(Arc::new(PinnedVerifier {
                expected_fp: seen.beacon.cert_fp.clone(),
                algorithms,
            }))
            .with_no_client_auth();
        let server_name =
            rustls::pki_types::ServerName::try_from(ip.clone()).map_err(|e| e.to_string())?;
        let client = rustls::ClientConnection::new(Arc::new(config), server_name)
            .map_err(|e| e.to_string())?;
        Conn::Tls(Box::new(rustls::StreamOwned::new(client, sock)))
    };
    write_frame(
        &mut conn,
        &Frame::Hello {
            token: token.map(|t| t.to_string()),
        },
        &[],
    )
    .map_err(|e| format!("hello write: {e}"))?;
    let (frame, _) = read_frame(&mut conn).map_err(|e| format!("hello read: {e}"))?;
    match frame {
        Frame::HelloAck { .. } => Ok(conn),
        Frame::Error { message } => Err(message),
        other => Err(format!("unexpected handshake frame {other:?}")),
    }
}

fn safe_rel(rel: &str) -> bool {
    if rel.is_empty() || rel.starts_with('/') || rel.contains('\\') || rel.contains('\0') {
        return false;
    }
    rel.split('/')
        .all(|part| !part.is_empty() && part != "." && part != "..")
}

fn write_output_atomic(products_root: &Path, rel: &str, bytes: &[u8]) -> Result<(), String> {
    if !safe_rel(rel) {
        return Err(format!("unsafe output path `{rel}`"));
    }
    let dest = products_root.join(rel);
    if let Some(parent) = dest.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|e| format!("cannot create `{}`: {e}", parent.display()))?;
    }
    let tmp = dest.with_extension(format!("tmp-mesh-{}", std::process::id()));
    let result = std::fs::write(&tmp, bytes)
        .map_err(|e| format!("cannot write `{}`: {e}", tmp.display()))
        .and_then(|()| {
            std::fs::rename(&tmp, &dest)
                .map_err(|e| format!("cannot install `{}`: {e}", dest.display()))
        });
    if result.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    result
}

fn publish_outputs(products_root: &Path, outputs: &[(String, Vec<u8>)]) -> Result<(), String> {
    for (rel, bytes) in outputs {
        write_output_atomic(products_root, rel, bytes)?;
    }
    Ok(())
}

struct AttemptOk {
    duration_ms: u64,
    observed_ms: u64,
    transferred: u64,
}

fn eligible_nodes(cache: &Arc<Mutex<NodeCache>>, target_triple: &str) -> Vec<SeenNode> {
    let Ok(mut guard) = cache.lock() else {
        return Vec::new();
    };
    guard.prune();
    let mut out: Vec<SeenNode> = guard
        .snapshot()
        .into_iter()
        .filter(|seen| {
            seen.beacon.proto == PROTO_VERSION
                && seen.beacon.slots_free > 0
                && seen.beacon.targets.iter().any(|t| t == target_triple)
        })
        .collect();
    out.sort_by(|a, b| {
        b.beacon
            .slots_free
            .cmp(&a.beacon.slots_free)
            .then_with(|| a.beacon.node_id.cmp(&b.beacon.node_id))
    });
    out
}

fn estimate_local_ms(stats: &Stats, pkg: &str, target_triple: &str, input_bytes: u64) -> u64 {
    let key = format!("{pkg}|{target_triple}");
    if let Some(entry) = stats.get(&key)
        && entry.runs > 0
        && entry.median_ms > 0
    {
        return entry.median_ms;
    }
    // Cold heuristic: 250 ms fixed graph cost plus about 1.5 ms per KiB of
    // action input. REAL std graphs cost well over 300 ms once sources pass
    // a few hundred KiB; tiny inputs stay under the skip threshold only
    // when a recorded median says so (see SKIP_BELOW_LOCAL_MS).
    250 + input_bytes / 1500
}

const LIVE_INTERVAL_MS: u64 = 250;

#[derive(Clone)]
struct LiveEntry {
    target: String,
    action: String,
    worker: String,
    started: Instant,
}

type LiveShared = Arc<Mutex<BTreeMap<(String, String, String), LiveEntry>>>;

fn live_register(shared: &LiveShared, entry: LiveEntry) {
    let key = (
        entry.target.clone(),
        entry.action.clone(),
        entry.worker.clone(),
    );
    if let Ok(mut guard) = shared.lock() {
        guard.insert(key, entry);
    }
}

fn live_clear(shared: &LiveShared, target: &str, action: &str, worker: &str) {
    if let Ok(mut guard) = shared.lock() {
        guard.remove(&(target.to_string(), action.to_string(), worker.to_string()));
    }
}

fn live_snapshot(shared: &LiveShared) -> Vec<LiveEntry> {
    match shared.lock() {
        Ok(guard) => guard.values().cloned().collect(),
        Err(_) => Vec::new(),
    }
}

fn live_segment_enabled() -> bool {
    io::stderr().is_terminal()
}

fn format_live_line(entry: &LiveEntry) -> String {
    format!(
        "mesh: {} \u{00b7} {} \u{00b7} {} \u{00b7} {:.1}s",
        entry.target,
        entry.action,
        entry.worker,
        entry.started.elapsed().as_secs_f64()
    )
}

fn render_live_segment<W: Write>(
    out: &mut W,
    entries: &[LiveEntry],
    enabled: bool,
    prev_lines: &mut usize,
) -> io::Result<()> {
    if !enabled {
        return Ok(());
    }
    let mut sorted: Vec<LiveEntry> = entries.to_vec();
    sorted
        .sort_by(|a, b| (&a.target, &a.action, &a.worker).cmp(&(&b.target, &b.action, &b.worker)));
    if sorted.is_empty() {
        if *prev_lines > 0 {
            if *prev_lines > 1 {
                write!(out, "\u{1b}[{}A", *prev_lines - 1)?;
            }
            write!(out, "\r\u{1b}[J")?;
            out.flush()?;
            *prev_lines = 0;
        }
        return Ok(());
    }
    if *prev_lines > 1 {
        write!(out, "\u{1b}[{}A", *prev_lines - 1)?;
    }
    for (i, entry) in sorted.iter().enumerate() {
        if i > 0 {
            write!(out, "\n")?;
        }
        write!(out, "\r\u{1b}[2K{}", format_live_line(entry))?;
    }
    write!(out, "\u{1b}[J")?;
    out.flush()?;
    *prev_lines = sorted.len();
    Ok(())
}

struct LiveSegment {
    shared: LiveShared,
    stop: Arc<AtomicBool>,
    handle: Option<std::thread::JoinHandle<()>>,
}

impl LiveSegment {
    fn start(enabled: bool) -> LiveSegment {
        let shared: LiveShared = Arc::new(Mutex::new(BTreeMap::new()));
        let stop = Arc::new(AtomicBool::new(false));
        if !enabled {
            return LiveSegment {
                shared,
                stop,
                handle: None,
            };
        }
        let thread_shared = shared.clone();
        let thread_stop = stop.clone();
        let handle = std::thread::spawn(move || {
            let mut prev_lines = 0usize;
            let mut stderr = io::stderr();
            while !thread_stop.load(Ordering::Relaxed) {
                std::thread::sleep(Duration::from_millis(LIVE_INTERVAL_MS));
                if thread_stop.load(Ordering::Relaxed) {
                    break;
                }
                let entries = live_snapshot(&thread_shared);
                let _ = render_live_segment(&mut stderr, &entries, true, &mut prev_lines);
            }
            let _ = render_live_segment(&mut stderr, &[], true, &mut prev_lines);
        });
        LiveSegment {
            shared,
            stop,
            handle: Some(handle),
        }
    }

    fn stop(mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

pub(super) fn run_mesh_phase(
    root: &Path,
    target_arg: Option<&str>,
    mesh_flag: bool,
    peers: &[String],
    verbose: bool,
) -> Option<String> {
    if !mesh_flag && !env_flag("RNX_MESH") {
        return None;
    }
    let pin = frontend::stdlib_seed::read_std_pin();
    let present = present_pkgs();
    // Std tops from the pin keep the fast path and dispatch first;
    // locally resolved non-std dependencies follow in package order.
    // A missing pin only disables the std fast path: dependency
    // actions with locally resolved sources can still dispatch.
    let mut candidates: Vec<(String, String, Option<frontend::project::DependencySpec>)> =
        Vec::new();
    let mut cache_hits: u64 = 0;
    for (pkg, version) in pin.as_ref().map(|p| &p.packages).into_iter().flatten() {
        if !pkg.starts_with("@std/") {
            continue;
        }
        if present.contains(pkg) {
            cache_hits += 1;
        } else {
            candidates.push((pkg.clone(), version.clone(), None));
        }
    }
    for (pkg, version, spec) in dep_candidates(root) {
        if present.contains(&pkg) {
            cache_hits += 1;
        } else if !candidates.iter().any(|(c, _, _)| c == &pkg) {
            candidates.push((pkg, version, spec));
        }
    }
    if candidates.is_empty() {
        if pin.is_none() {
            eprintln!("mesh: no std pin found, building locally");
        }
        return None;
    }
    let target_triple = resolve_target_triple(root, target_arg);
    let mut stats = load_stats(root);
    let peer_addrs = resolve_peers(peers);
    let (cache, stop, handle) = start_discovery(peer_addrs);
    let deadline = Instant::now() + Duration::from_millis(DISCOVERY_WAIT_MS);
    loop {
        if !eligible_nodes(&cache, &target_triple).is_empty() {
            break;
        }
        if Instant::now() >= deadline {
            break;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    let any_seen = cache.lock().map(|g| !g.is_empty()).unwrap_or(false);
    if !any_seen {
        stop.store(true, Ordering::Relaxed);
        if let Some(h) = handle {
            let _ = h.join();
        }
        save_stats(root, &stats);
        eprintln!("mesh: no nodes found, building locally");
        return None;
    }

    let token = mesh_token();
    let insecure = env_flag("RNX_MESH_INSECURE");
    let products_root = frontend::products::products_root();
    let peers = Arc::new(DispatchPeers::default());
    let mut strikes: BTreeMap<String, u32> = BTreeMap::new();
    let mut banned: HashSet<String> = HashSet::new();
    let mut speeds: HashMap<String, f64> = HashMap::new();
    let mut bw: f64 = INIT_BW_BYTES_PER_SEC;
    let mut remote: u64 = 0;
    let mut local: u64 = 0;
    let mut transferred: u64 = 0;
    let mut nodes_used: HashSet<String> = HashSet::new();
    let base_id = (std::process::id() as u64) << 32 | (now_ms() as u32 as u64);

    let live = LiveSegment::start(live_segment_enabled());

    let mut pending = BTreeMap::new();
    let mut pending_pkgs = HashSet::new();
    for (index, (pkg, version, spec)) in candidates.into_iter().enumerate() {
        match closure_pkgs(&pkg, root, spec) {
            Some(closure) => {
                pending_pkgs.insert(pkg.clone());
                pending.insert(index, (pkg, version, closure));
            }
            None => {
                local += 1;
            }
        }
    }

    'dispatch: while !pending.is_empty() {
        let nodes = eligible_nodes(&cache, &target_triple)
            .into_iter()
            .filter(|seen| !banned.contains(&seen.beacon.node_id))
            .collect::<Vec<_>>();
        let capacity = nodes.len().min(MAX_IN_FLIGHT_CANDIDATES);
        let mut ready = pending
            .iter()
            .filter(|(_, (_, _, closure))| closure.prerequisites.is_disjoint(&pending_pkgs));
        let first = ready.next();
        let pinned = first.is_some_and(|(_, (pkg, _, _))| pkg.starts_with("@std/"));
        let batch: Vec<_> = first
            .into_iter()
            .chain(ready)
            .take_while(|(_, (pkg, _, _))| !pinned || pkg.starts_with("@std/"))
            .take(capacity)
            .map(|(&index, _)| index)
            .collect();
        if batch.is_empty() {
            local += pending.len() as u64;
            break;
        }
        let completed = std::thread::scope(|scope| {
            let mut handles = Vec::new();
            for index in batch {
                let Some((pkg, version, closure)) = pending.remove(&index) else {
                    continue;
                };
                pending_pkgs.remove(&pkg);
                let Ok(candidate) = build_candidate(
                    &pkg,
                    &version,
                    &target_triple,
                    base_id.wrapping_add(index as u64),
                    &closure.packages,
                ) else {
                    local += 1;
                    continue;
                };
                let est_local =
                    estimate_local_ms(&stats, &pkg, &target_triple, candidate.input_bytes);
                if est_local < SKIP_BELOW_LOCAL_MS {
                    local += 1;
                    continue;
                }
                let (nodes, speeds, token, peers, live) =
                    (&nodes, &speeds, token.as_deref(), &peers, &live.shared);
                handles.push((
                    pkg,
                    est_local,
                    std::thread::Builder::new().spawn_scoped(scope, move || {
                        dispatch_candidate(
                            nodes,
                            &Arc::new(candidate),
                            est_local,
                            speeds,
                            bw,
                            token,
                            insecure,
                            peers.clone(),
                            Some(live),
                        )
                    }),
                ));
            }
            handles
                .into_iter()
                .map(|(pkg, est_local, handle)| {
                    (
                        pkg,
                        est_local,
                        handle.ok().and_then(|handle| handle.join().ok()),
                    )
                })
                .collect::<Vec<_>>()
        });

        // Drain the bounded batch before publishing in candidate order. A terminal
        // failure leaves the rest of the batch and all undispatched actions local.
        let mut completed = completed.into_iter();
        while let Some((pkg, est_local, outcome)) = completed.next() {
            let Some(outcome) = outcome else {
                local += 1 + (completed.len() + pending.len()) as u64;
                break 'dispatch;
            };
            for (failed, soft) in &outcome.failures {
                if *soft {
                    continue;
                }
                let node_id = failed.beacon.node_id.clone();
                let count = strikes.entry(node_id.clone()).or_insert(0);
                *count += 1;
                let count = *count;
                if let Ok(mut guard) = cache.lock() {
                    guard.strike(&node_id);
                }
                if count >= MAX_STRIKES {
                    banned.insert(node_id.clone());
                    eprintln!(
                        "warning: mesh node {} ({}) unreachable, strike {count}/{MAX_STRIKES}.",
                        failed.beacon.name,
                        node_ip(failed)
                    );
                }
            }
            match outcome.win {
                Some(win) => {
                    if let Err(error) = publish_outputs(&products_root, &win.outputs) {
                        eprintln!("warning: mesh could not install `{pkg}`: {error}");
                        local += 1 + (completed.len() + pending.len()) as u64;
                        break 'dispatch;
                    }
                    if win.measured_bw > 0.0 {
                        bw = (1.0 - EWMA_ALPHA) * bw + EWMA_ALPHA * win.measured_bw;
                    }
                    let (outcome, seen) = (win.ok, win.node);
                    remote += 1;
                    transferred += outcome.transferred;
                    nodes_used.insert(seen.beacon.node_id.clone());
                    let key = format!("{pkg}|{target_triple}");
                    let entry = stats.entry(key).or_insert(StatEntry {
                        last_ms: 0,
                        median_ms: 0,
                        runs: 0,
                    });
                    entry.last_ms = outcome.observed_ms;
                    entry.median_ms = if entry.runs == 0 {
                        outcome.observed_ms
                    } else {
                        ((1.0 - EWMA_ALPHA) * entry.median_ms as f64
                            + EWMA_ALPHA * outcome.observed_ms as f64)
                            as u64
                    };
                    entry.runs = entry.runs.saturating_add(1);
                    let ratio =
                        (est_local as f64 / outcome.observed_ms.max(1) as f64).clamp(0.2, 5.0);
                    let speed = speeds
                        .entry(seen.beacon.node_id.clone())
                        .or_insert(INIT_WORKER_SPEED);
                    *speed = (1.0 - EWMA_ALPHA) * *speed + EWMA_ALPHA * ratio;
                    if verbose {
                        eprintln!(
                            "\u{2713} {} product \u{00b7} {} \u{00b7} {:.1}s \u{00b7} {}",
                            pkg,
                            seen.beacon.name,
                            outcome.duration_ms as f64 / 1000.0,
                            fmt_bytes(outcome.transferred)
                        );
                    }
                }
                None => {
                    local += 1;
                    if outcome.failures.iter().any(|(_, soft)| !soft) {
                        local += (completed.len() + pending.len()) as u64;
                        break 'dispatch;
                    }
                }
            }
        }
    }

    live.stop();
    stop.store(true, Ordering::Relaxed);
    if let Some(h) = handle {
        let _ = h.join();
    }
    save_stats(root, &stats);
    Some(format!(
        "mesh: {remote} remote, {local} local, {cache_hits} cache hits \u{00b7} {} transferred \u{00b7} {} nodes used",
        fmt_bytes(transferred),
        nodes_used.len()
    ))
}

struct DispatchError {
    not_worthwhile: bool,
}

impl DispatchError {
    fn hard(_message: String) -> Self {
        DispatchError {
            not_worthwhile: false,
        }
    }
    fn soft(_message: String) -> Self {
        DispatchError {
            not_worthwhile: true,
        }
    }
}

fn deadline_ms(est_remote_ms: f64) -> u64 {
    ((3.0 * est_remote_ms) as u64).max(5000)
}

// A remote action earns one hedge when it has run past both twice its
// estimated remote ETA and two thirds of its existing deadline.
fn hedge_after_ms(est_remote_ms: f64) -> u64 {
    (2.0 * est_remote_ms).max(deadline_ms(est_remote_ms) as f64 * 2.0 / 3.0) as u64
}

struct Negotiated {
    conn: Conn,
    est_remote_ms: f64,
    missing: Vec<String>,
}

#[derive(Default)]
struct DispatchPeers {
    pool: Arc<Mutex<HashMap<String, Conn>>>,
    active: Arc<Mutex<HashSet<String>>>,
    // REQ-MESH-06 backpressure cooldown: node_id -> until (500 ms).
    cooldown: Arc<Mutex<HashMap<String, Instant>>>,
}

struct PeerSlot {
    peers: Arc<DispatchPeers>,
    node_id: String,
}

impl DispatchPeers {
    fn reserve(self: &Arc<Self>, node: &SeenNode) -> Option<PeerSlot> {
        let node_id = node.beacon.node_id.as_str();
        if let Ok(mut cooldown) = self.cooldown.lock() {
            if let Some(until) = cooldown.get(node_id) {
                if Instant::now() < *until {
                    return None;
                }
                cooldown.remove(node_id);
            }
        }
        let mut active = self.active.lock().ok()?;
        // The worker serializes product builds around its process-wide build environment.
        if node.beacon.slots_free == 0 || !active.insert(node_id.to_string()) {
            return None;
        }
        Some(PeerSlot {
            peers: self.clone(),
            node_id: node_id.to_string(),
        })
    }

    fn recycle(&self, node_id: String, conn: Conn) {
        if let Ok(mut pool) = self.pool.lock() {
            pool.insert(node_id, conn);
        }
    }
}

impl Drop for PeerSlot {
    fn drop(&mut self) {
        if let Ok(mut active) = self.peers.active.lock() {
            active.remove(&self.node_id);
        }
    }
}

fn negotiate(
    seen: &SeenNode,
    candidate: &Candidate,
    est_local_ms: u64,
    speed: f64,
    bw_bytes_per_sec: f64,
    token: Option<&str>,
    insecure: bool,
    peers: Arc<DispatchPeers>,
) -> Result<Negotiated, DispatchError> {
    let node_id = seen.beacon.node_id.clone();
    let pooled = peers
        .pool
        .lock()
        .ok()
        .and_then(|mut pool| pool.remove(&node_id));
    let mut conn = match pooled {
        Some(conn) => conn,
        None => connect_node(seen, token, insecure).map_err(DispatchError::hard)?,
    };
    conn.set_timeouts(Duration::from_secs(10), Duration::from_secs(10));
    let digests: Vec<String> = candidate
        .action
        .files
        .iter()
        .map(|f| f.digest.clone())
        .collect();
    let missing = match write_frame(&mut conn, &Frame::Have { digests }, &[])
        .map_err(|e| DispatchError::hard(e.to_string()))
        .and_then(|()| read_frame(&mut conn).map_err(|e| DispatchError::hard(e.to_string())))
    {
        Ok((Frame::HaveAck { missing }, _)) => {
            missing
        }
        Ok((Frame::Error { message }, _)) => return Err(DispatchError::hard(message)),
        Ok((other, _)) => return Err(DispatchError::hard(format!("unexpected frame {other:?}"))),
        Err(e) => return Err(e),
    };
    let mut missing_bytes: u64 = 0;
    for digest in &missing {
        if let Some(bytes) = candidate.blobs.get(digest) {
            missing_bytes += bytes.len() as u64;
        }
    }
    let out_est = candidate.input_bytes / 2;
    let bw = bw_bytes_per_sec.max(1.0);
    let est_remote_ms = missing_bytes as f64 / bw * 1000.0
        + est_local_ms as f64 / speed.max(0.01)
        + out_est as f64 / bw * 1000.0;
    if est_remote_ms >= DISPATCH_RATIO * est_local_ms as f64 {
        peers.recycle(node_id, conn);
        return Err(DispatchError::soft(format!(
            "remote estimate {est_remote_ms:.0}ms not worthwhile vs local {est_local_ms}ms"
        )));
    }
    Ok(Negotiated {
        conn,
        est_remote_ms,
        missing,
    })
}

struct ExecOk {
    attempt: AttemptOk,
    outputs: Vec<(String, Vec<u8>)>,
    measured_bw: f64,
    conn: Option<Conn>,
    // True when the worker reported status "oom" (empty outputs).
    oom: bool,
    // est_ram_mb of the dispatched test_job (0 for build jobs).
    est_ram_mb: u64,
}

struct ExecErr {
    error: DispatchError,
    conn: Option<Conn>,
}

fn execute_negotiated(
    mut conn: Conn,
    candidate: &Candidate,
    missing: &[String],
    est_remote_ms: f64,
    node_id: &str,
    peers: Arc<DispatchPeers>,
) -> Result<ExecOk, ExecErr> {
    macro_rules! hard {
        ($msg:expr) => {
            return Err(ExecErr {
                error: DispatchError::hard($msg),
                conn: None,
            })
        };
    }
    conn.set_timeouts(Duration::from_secs(10), Duration::from_secs(10));
    let started = Instant::now();
    let mut put_bytes: u64 = 0;
    for digest in missing {
        let Some(bytes) = candidate.blobs.get(digest) else {
            hard!(format!("missing blob {digest} not in coordinator map"));
        };
        if let Err(e) = write_frame(
            &mut conn,
            &Frame::Put {
                digest: digest.clone(),
            },
            bytes,
        ) {
            hard!(e.to_string());
        }
        let (frame, _) = match read_frame(&mut conn) {
            Ok(pair) => pair,
            Err(e) => hard!(e.to_string()),
        };
        match frame {
            Frame::PutAck { ok: true, .. } => {}
            Frame::PutAck { ok: false, error } => {
                hard!(error.unwrap_or_else(|| "put refused".to_string()))
            }
            Frame::Error { message } => hard!(message),
            other => hard!(format!("unexpected frame {other:?}")),
        }
        put_bytes += bytes.len() as u64;
    }

    let deadline = deadline_ms(est_remote_ms);
    conn.set_timeouts(Duration::from_millis(deadline), Duration::from_secs(10));
    let run_started = Instant::now();
    if let Err(e) = write_frame(
        &mut conn,
        &Frame::Run {
            action: candidate.action.clone(),
            test_job: candidate.test_job.clone(),
        },
        &[],
    ) {
        hard!(e.to_string());
    }
    let (frame, _) = match read_frame(&mut conn) {
        Ok(pair) => pair,
        Err(e) => hard!(e.to_string()),
    };
    match frame {
        Frame::RunAck { accepted: true, .. } => {}
        Frame::RunAck { reason, .. } => {
            if reason.as_deref() == Some("backpressure_mem") {
                // REQ-MESH-06: peer under RAM pressure, cool it 500 ms.
                if let Ok(mut cooldown) = peers.cooldown.lock() {
                    cooldown.insert(
                        node_id.to_string(),
                        Instant::now() + Duration::from_millis(500),
                    );
                }
            }
            return Err(ExecErr {
                error: DispatchError::soft(reason.unwrap_or_else(|| "run refused".to_string())),
                conn: Some(conn),
            });
        }
        Frame::Error { message } => hard!(message),
        other => hard!(format!("unexpected frame {other:?}")),
    }
    let (frame, _) = match read_frame(&mut conn) {
        Ok(pair) => pair,
        Err(e) => hard!(e.to_string()),
    };
    let (outputs, duration_ms): (Vec<OutputFile>, u64) = match frame {
        Frame::Result {
            action_id,
            status,
            outputs,
            duration_ms,
            stderr_tail,
            ..
        } => {
            if action_id != candidate.action.id {
                hard!(format!(
                    "discarding result for action {action_id}, expected {}",
                    candidate.action.id
                ));
            }
            if status == "infra" || status == "oom" {
                // Infra loss: no outputs; dispatch_test_shard retries/reroutes.
                return Ok(ExecOk {
                    attempt: AttemptOk {
                        duration_ms,
                        observed_ms: run_started.elapsed().as_millis() as u64,
                        transferred: put_bytes,
                    },
                    outputs: Vec::new(),
                    measured_bw: if started.elapsed().as_secs_f64() > 0.001 && put_bytes > 0 {
                        (put_bytes as f64 / started.elapsed().as_secs_f64())
                            .clamp(1_000_000.0, 500_000_000.0)
                    } else {
                        0.0
                    },
                    conn: Some(conn),
                    oom: status == "oom",
                    est_ram_mb: candidate.test_job.as_ref().map(|j| j.est_ram_mb).unwrap_or(0),
                });
            }
            if status != "ok" && status != "shard" {
                hard!(format!("worker reported status `{status}`: {stderr_tail}"));
            }
            (outputs, duration_ms)
        }
        Frame::Error { message } => hard!(message),
        other => hard!(format!("unexpected frame {other:?}")),
    };
    let mut paths = HashSet::new();
    if outputs.is_empty()
        || outputs
            .iter()
            .any(|output| !safe_rel(&output.rel_path) || !paths.insert(output.rel_path.as_str()))
    {
        hard!("empty, unsafe or duplicate product outputs".to_string());
    }
    let observed_ms = run_started.elapsed().as_millis() as u64;
    conn.set_timeouts(Duration::from_secs(30), Duration::from_secs(10));

    let mut assembled_outputs: Vec<(String, Vec<u8>)> = Vec::new();
    let mut out_bytes: u64 = 0;
    for output in &outputs {
        let mut assembled: Vec<u8> = Vec::new();
        for digest in &output.chunks {
            if let Err(e) = write_frame(
                &mut conn,
                &Frame::Get {
                    digest: digest.clone(),
                },
                &[],
            ) {
                hard!(e.to_string());
            }
            let (frame, payload) = match read_frame(&mut conn) {
                Ok(pair) => pair,
                Err(e) => hard!(e.to_string()),
            };
            match frame {
                Frame::GetAck { .. } => {}
                Frame::Error { message } => hard!(message),
                other => hard!(format!("unexpected frame {other:?}")),
            }
            if sha256_hex(&payload) != *digest {
                hard!(format!("chunk {digest} failed its integrity check"));
            }
            assembled.extend_from_slice(&payload);
        }
        if assembled.len() as u64 != output.size {
            hard!(format!(
                "output `{}` reassembled to {} bytes, expected {}",
                output.rel_path,
                assembled.len(),
                output.size
            ));
        }
        out_bytes += output.size;
        assembled_outputs.push((output.rel_path.clone(), assembled));
    }
    let elapsed = started.elapsed().as_secs_f64();
    let measured_bw = if elapsed > 0.001 && put_bytes > 0 {
        put_bytes as f64 / elapsed
    } else {
        0.0
    }
    .clamp(1_000_000.0, 500_000_000.0);
    Ok(ExecOk {
        attempt: AttemptOk {
            duration_ms,
            observed_ms,
            transferred: put_bytes + out_bytes,
        },
        outputs: assembled_outputs,
        measured_bw,
        conn: Some(conn),
        oom: false,
        est_ram_mb: candidate.test_job.as_ref().map(|j| j.est_ram_mb).unwrap_or(0),
    })
}

struct ExecMessage {
    node_id: String,
    result: Result<ExecOk, ExecErr>,
}

fn spawn_execute(
    node_id: String,
    negotiated: Negotiated,
    candidate: Arc<Candidate>,
    tx: mpsc::Sender<ExecMessage>,
    peers: Arc<DispatchPeers>,
) -> io::Result<(TcpStream, std::thread::JoinHandle<()>)> {
    let socket = negotiated.conn.socket().try_clone()?;
    let handle = std::thread::Builder::new().spawn(move || {
        let result = execute_negotiated(
            negotiated.conn,
            &candidate,
            &negotiated.missing,
            negotiated.est_remote_ms,
            &node_id,
            peers,
        );
        let _ = tx.send(ExecMessage { node_id, result });
    })?;
    Ok((socket, handle))
}

fn send_cancel(seen: &SeenNode, action_id: u64, token: Option<&str>, insecure: bool) {
    if let Ok(mut conn) = connect_node(seen, token, insecure) {
        conn.set_timeouts(Duration::from_secs(2), Duration::from_secs(2));
        let _ = write_frame(&mut conn, &Frame::Cancel { action_id }, &[]);
    }
}

struct DispatchWin {
    node: SeenNode,
    ok: AttemptOk,
    measured_bw: f64,
    outputs: Vec<(String, Vec<u8>)>,
    oom: bool,
    est_ram_mb: u64,
}

struct DispatchOutcome {
    win: Option<DispatchWin>,
    failures: Vec<(SeenNode, bool)>,
}

fn dispatch_candidate(
    nodes: &[SeenNode],
    candidate: &Arc<Candidate>,
    est_local_ms: u64,
    speeds: &HashMap<String, f64>,
    bw: f64,
    token: Option<&str>,
    insecure: bool,
    peers: Arc<DispatchPeers>,
    live: Option<&LiveShared>,
) -> DispatchOutcome {
    let mut failures: Vec<(SeenNode, bool)> = Vec::new();
    let mut tried: HashSet<String> = HashSet::new();
    let action_id = candidate.action.id;
    // Hard filter + best-fit for test jobs (REQ-MESH-04): skip peers that
    // cannot fit est_ram_mb * 1.2, then try smallest sufficient ram_free
    // first (packing), then slots_free desc, then node_id. Build jobs
    // (est 0) keep the existing slots_free order unchanged.
    let mut ordered: Vec<SeenNode> = nodes.to_vec();
    if let Some(job) = &candidate.test_job {
        if job.est_ram_mb > 0 {
            ordered.retain(|n| {
                peer_fits_ram(&n.beacon, job.est_ram_mb)
                    // Empty = unknown (fake workers); real peers advertise both.
                    && (n.beacon.toolchain_digest.is_empty()
                        || n.beacon.toolchain_digest == candidate.action.toolchain_digest)
                    && (n.beacon.targets.is_empty()
                        || n.beacon.targets.contains(&candidate.action.target_triple))
            });
        }
        ordered.sort_by(|a, b| {
            a.beacon
                .ram_free_mb
                .cmp(&b.beacon.ram_free_mb)
                .then_with(|| b.beacon.slots_free.cmp(&a.beacon.slots_free))
                .then_with(|| a.beacon.node_id.cmp(&b.beacon.node_id))
        });
    }
    for primary in &ordered {
        let primary_id = primary.beacon.node_id.clone();
        if tried.contains(&primary_id) {
            continue;
        }
        let Some(_primary_slot) = peers.reserve(primary) else {
            continue;
        };
        tried.insert(primary_id.clone());
        let speed = speeds
            .get(&primary_id)
            .copied()
            .unwrap_or(INIT_WORKER_SPEED);
        let negotiated = match negotiate(
            primary,
            candidate,
            est_local_ms,
            speed,
            bw,
            token,
            insecure,
            peers.clone(),
        ) {
            Ok(n) => n,
            Err(e) => {
                failures.push((primary.clone(), e.not_worthwhile));
                continue;
            }
        };
        let hedge_after = hedge_after_ms(negotiated.est_remote_ms);
        let mut overall_deadline =
            Instant::now() + Duration::from_millis(deadline_ms(negotiated.est_remote_ms) + 10_000);
        let (tx, rx) = mpsc::channel::<ExecMessage>();
        let run_started = Instant::now();
        let Ok((primary_socket, primary_thread)) = spawn_execute(
            primary_id.clone(),
            negotiated,
            candidate.clone(),
            tx.clone(),
            peers.clone(),
        ) else {
            failures.push((primary.clone(), false));
            continue;
        };
        if let Some(shared) = live {
            live_register(
                shared,
                LiveEntry {
                    target: candidate.pkg.clone(),
                    action: format!("build {}", candidate.pkg),
                    worker: primary.beacon.name.clone(),
                    started: run_started,
                },
            );
        }
        let mut primary_done = false;
        let mut hedge_seen: Option<SeenNode> = None;
        let mut hedge_execution: Option<(PeerSlot, TcpStream, std::thread::JoinHandle<()>)> =
            None;
        let mut hedge_done = false;
        let mut hedge_attempted = false;
        let mut next_primary = false;

        while !next_primary {
            let slice = Duration::from_millis(50);
            match rx.recv_timeout(slice) {
                Ok(msg) => {
                    let is_primary = msg.node_id == primary_id;
                    let msg_seen = if is_primary {
                        primary.clone()
                    } else {
                        hedge_seen.clone().unwrap_or_else(|| primary.clone())
                    };
                    if let Some(shared) = live {
                        live_clear(
                            shared,
                            &candidate.pkg,
                            &format!("build {}", candidate.pkg),
                            &msg_seen.beacon.name,
                        );
                    }
                    match msg.result {
                        Ok(exec) => {
                            let loser = if is_primary {
                                if hedge_attempted && !hedge_done {
                                    hedge_seen.clone()
                                } else {
                                    None
                                }
                            } else if !primary_done {
                                Some(primary.clone())
                            } else {
                                None
                            };
                            if let Some(loser_seen) = &loser {
                                let socket = if is_primary {
                                    hedge_execution.as_ref().map(|(_, socket, _)| socket)
                                } else {
                                    Some(&primary_socket)
                                };
                                if let Some(socket) = socket {
                                    let _ = socket.shutdown(Shutdown::Both);
                                }
                                send_cancel(loser_seen, action_id, token, insecure);
                            }
                            let _ = primary_thread.join();
                            if let Some((_, _, thread)) = hedge_execution {
                                let _ = thread.join();
                            }
                            if let Some(shared) = live
                                && let Some(loser) = loser
                            {
                                live_clear(
                                    shared,
                                    &candidate.pkg,
                                    &format!("build {}", candidate.pkg),
                                    &loser.beacon.name,
                                );
                            }
                            if let Some(conn) = exec.conn {
                                peers.recycle(msg.node_id, conn);
                            }
                            return DispatchOutcome {
                                win: Some(DispatchWin {
                                    node: msg_seen,
                                    ok: exec.attempt,
                                    measured_bw: exec.measured_bw,
                                    outputs: exec.outputs,
                                    oom: exec.oom,
                                    est_ram_mb: exec.est_ram_mb,
                                }),
                                failures,
                            };
                        }
                        Err(exec_err) => {
                            if let Some(conn) = exec_err.conn {
                                peers.recycle(msg.node_id.clone(), conn);
                            }
                            failures.push((msg_seen.clone(), exec_err.error.not_worthwhile));
                            if is_primary {
                                primary_done = true;
                            } else {
                                hedge_done = true;
                                tried.insert(msg.node_id.clone());
                            }
                            if primary_done && (hedge_seen.is_none() || hedge_done) {
                                next_primary = true;
                            }
                        }
                    }
                }
                Err(mpsc::RecvTimeoutError::Timeout) => {
                    let now = Instant::now();
                    if !hedge_attempted
                        && now.duration_since(run_started).as_millis() as u64 >= hedge_after
                    {
                        hedge_attempted = true;
                        for hedge in &ordered {
                            let hedge_id = hedge.beacon.node_id.clone();
                            if hedge_id == primary_id || tried.contains(&hedge_id) {
                                continue;
                            }
                            let Some(slot) = peers.reserve(hedge) else {
                                continue;
                            };
                            tried.insert(hedge_id.clone());
                            let hspeed =
                                speeds.get(&hedge_id).copied().unwrap_or(INIT_WORKER_SPEED);
                            let hneg = match negotiate(
                                hedge,
                                candidate,
                                est_local_ms,
                                hspeed,
                                bw,
                                token,
                                insecure,
                                peers.clone(),
                            ) {
                                Ok(n) => n,
                                Err(e) => {
                                    failures.push((hedge.clone(), e.not_worthwhile));
                                    continue;
                                }
                            };
                            let hdeadline = Instant::now()
                                + Duration::from_millis(deadline_ms(hneg.est_remote_ms) + 10_000);
                            if hdeadline > overall_deadline {
                                overall_deadline = hdeadline;
                            }
                            let Ok((socket, thread)) =
                                spawn_execute(hedge_id, hneg, candidate.clone(), tx.clone(), peers.clone())
                            else {
                                failures.push((hedge.clone(), false));
                                continue;
                            };
                            if let Some(shared) = live {
                                live_register(
                                    shared,
                                    LiveEntry {
                                        target: candidate.pkg.clone(),
                                        action: format!("build {}", candidate.pkg),
                                        worker: hedge.beacon.name.clone(),
                                        started: Instant::now(),
                                    },
                                );
                            }
                            hedge_execution = Some((slot, socket, thread));
                            hedge_seen = Some(hedge.clone());
                            break;
                        }
                    }
                    if now >= overall_deadline {
                        if let Some(shared) = live {
                            live_clear(
                                shared,
                                &candidate.pkg,
                                &format!("build {}", candidate.pkg),
                                &primary.beacon.name,
                            );
                            if let Some(h) = &hedge_seen {
                                live_clear(
                                    shared,
                                    &candidate.pkg,
                                    &format!("build {}", candidate.pkg),
                                    &h.beacon.name,
                                );
                            }
                        }
                        if !primary_done {
                            failures.push((primary.clone(), false));
                        }
                        if !hedge_done && let Some(h) = &hedge_seen {
                            failures.push((h.clone(), false));
                            if let Some((_, socket, _)) = &hedge_execution {
                                let _ = socket.shutdown(Shutdown::Both);
                            }
                            send_cancel(h, action_id, token, insecure);
                        }
                        if !primary_done {
                            let _ = primary_socket.shutdown(Shutdown::Both);
                            send_cancel(primary, action_id, token, insecure);
                        }
                        next_primary = true;
                    }
                }
                Err(mpsc::RecvTimeoutError::Disconnected) => {
                    next_primary = true;
                }
            }
        }
        let _ = primary_thread.join();
        if let Some((_, _, thread)) = hedge_execution {
            let _ = thread.join();
        }
        if let Some(shared) = live {
            live_clear(
                shared,
                &candidate.pkg,
                &format!("build {}", candidate.pkg),
                &primary.beacon.name,
            );
            if let Some(h) = &hedge_seen {
                live_clear(
                    shared,
                    &candidate.pkg,
                    &format!("build {}", candidate.pkg),
                    &h.beacon.name,
                );
            }
        }
    }
    DispatchOutcome {
        win: None,
        failures,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use cli::mesh_proto::{Beacon, chunk_digests};
    use std::net::TcpListener;

    struct FakeWorker {
        seen: SeenNode,
        cancels: Arc<Mutex<Vec<u64>>>,
        runs: Arc<Mutex<u32>>,
    }

    fn spawn_fake(
        node_id: &str,
        name: &str,
        delay: Duration,
        output: Vec<u8>,
        rel_path: &str,
    ) -> FakeWorker {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind fake worker");
        let port = listener.local_addr().expect("fake worker addr").port();
        let cancels: Arc<Mutex<Vec<u64>>> = Arc::new(Mutex::new(Vec::new()));
        let runs: Arc<Mutex<u32>> = Arc::new(Mutex::new(0));
        let store: Arc<Mutex<HashMap<String, Vec<u8>>>> = Arc::new(Mutex::new(HashMap::new()));
        let thread_cancels = cancels.clone();
        let thread_runs = runs.clone();
        let thread_store = store.clone();
        let thread_id = node_id.to_string();
        let thread_rel = rel_path.to_string();
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(mut conn) = stream else { continue };
                let c_cancels = thread_cancels.clone();
                let c_runs = thread_runs.clone();
                let c_store = thread_store.clone();
                let c_id = thread_id.clone();
                let c_rel = thread_rel.clone();
                let c_output = output.clone();
                std::thread::spawn(move || {
                    loop {
                        let (frame, payload) = match read_frame(&mut conn) {
                            Ok(pair) => pair,
                            Err(_) => break,
                        };
                        match frame {
                            Frame::Hello { .. } => {
                                let ack = Frame::HelloAck {
                                    node_id: c_id.clone(),
                                    toolchain_digest: "fake".to_string(),
                                    slots_total: 1,
                                    storage: "ram".to_string(),
                                };
                                if write_frame(&mut conn, &ack, &[]).is_err() {
                                    break;
                                }
                            }
                            Frame::Have { digests } => {
                                let missing: Vec<String> = digests
                                    .into_iter()
                                    .filter(|d| !c_store.lock().unwrap().contains_key(d))
                                    .collect();
                                if write_frame(&mut conn, &Frame::HaveAck { missing }, &[]).is_err()
                                {
                                    break;
                                }
                            }
                            Frame::Put { digest } => {
                                c_store.lock().unwrap().insert(digest.clone(), payload);
                                let ack = Frame::PutAck {
                                    ok: true,
                                    error: None,
                                };
                                if write_frame(&mut conn, &ack, &[]).is_err() {
                                    break;
                                }
                            }
                            Frame::Get { digest } => {
                                let bytes = c_store.lock().unwrap().get(&digest).cloned();
                                match bytes {
                                    Some(bytes) => {
                                        let ack = Frame::GetAck { digest };
                                        if write_frame(&mut conn, &ack, &bytes).is_err() {
                                            break;
                                        }
                                    }
                                    None => {
                                        let err = Frame::Error {
                                            message: "chunk not found".to_string(),
                                        };
                                        if write_frame(&mut conn, &err, &[]).is_err() {
                                            break;
                                        }
                                    }
                                }
                            }
                            Frame::Run { action, .. } => {
                                *c_runs.lock().unwrap() += 1;
                                let ack = Frame::RunAck {
                                    accepted: true,
                                    reason: None,
                                };
                                if write_frame(&mut conn, &ack, &[]).is_err() {
                                    break;
                                }
                                if !delay.is_zero() {
                                    std::thread::sleep(delay);
                                }
                                let chunks = chunk_digests(&c_output);
                                {
                                    let mut guard = c_store.lock().unwrap();
                                    for (i, digest) in chunks.iter().enumerate() {
                                        let start = i * cli::mesh_proto::CHUNK_BYTES;
                                        let end = (start + cli::mesh_proto::CHUNK_BYTES)
                                            .min(c_output.len());
                                        guard.insert(digest.clone(), c_output[start..end].to_vec());
                                    }
                                }
                                let result = Frame::Result {
                                    action_id: action.id,
                                    status: "ok".to_string(),
                                    outputs: vec![OutputFile {
                                        rel_path: c_rel.clone(),
                                        chunks,
                                        size: c_output.len() as u64,
                                    }],
                                    duration_ms: 1,
                                    stderr_tail: String::new(),
                                };
                                if write_frame(&mut conn, &result, &[]).is_err() {
                                    break;
                                }
                            }
                            Frame::Cancel { action_id } => {
                                c_cancels.lock().unwrap().push(action_id);
                            }
                            _ => {}
                        }
                    }
                });
            }
        });
        let seen = SeenNode {
            beacon: Beacon {
                proto: PROTO_VERSION,
                node_id: node_id.to_string(),
                name: name.to_string(),
                tcp_port: port,
                cert_fp: String::new(),
                toolchain_digest: cli::mesh_proto::toolchain_digest_for(&cli::mesh_proto::local_host_triple()),
                slots_total: 1,
                slots_free: 1,
                ram_free_mb: 4096,
                reserved_ram_mb: 0,
                max_action_ram_mb: 0,
                cache_bytes: 0,
                cache_chunks: 0,
                host: String::new(),
                targets: vec![cli::mesh_proto::local_host_triple()],
                storage: "ram".to_string(),
                ts_ms: 0,
                hmac: None,
            },
            addr: Some(SocketAddr::from(([127, 0, 0, 1], port))),
            last_seen_ms: 0,
            strikes: 0,
        };
        FakeWorker {
            seen,
            cancels,
            runs,
        }
    }

    fn test_candidate() -> Candidate {
        let text = "fn Main(): Int { return 0; }\n".repeat(4);
        let digest = sha256_hex(text.as_bytes());
        let mut blobs: HashMap<String, Arc<Vec<u8>>> = HashMap::new();
        blobs.insert(digest.clone(), Arc::new(text.into_bytes()));
        Candidate {
            pkg: "@acme/widget".to_string(),
            action: Action {
                id: 4242,
                toolchain_digest: "fake".to_string(),
                target_triple: "fake-target".to_string(),
                manifest: String::new(),
                entry_rel: "src/main.rnx".to_string(),
                vendor_rel: Some("vendor".to_string()),
                target_pkg: "@acme/widget".to_string(),
                files: vec![FileInput {
                    rel_path: "src/main.rnx".to_string(),
                    digest,
                }],
            },
            blobs,
            input_bytes: 112,
            test_job: None,
        }
    }

    fn set_vendor_dir() {
        unsafe {
            std::env::set_var(
                "RNX_VENDOR_DIR",
                std::env::current_dir()
                    .unwrap()
                    .parent()
                    .unwrap()
                    .parent()
                    .unwrap()
                    .join("compiler/stdlib/src"),
            )
        };
    }

    fn temp_root(tag: &str) -> PathBuf {
        let root =
            std::env::temp_dir().join(format!("rnx-mesh-coord-test-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).expect("create temp root");
        root
    }

    struct MapCas(Arc<Mutex<HashMap<String, Vec<u8>>>>);

    impl cli::mesh_proto::ChunkStore for MapCas {
        fn have(&self, digest: &str) -> bool {
            self.0.lock().unwrap().contains_key(digest)
        }
        fn get(&self, digest: &str) -> Option<Vec<u8>> {
            self.0.lock().unwrap().get(digest).cloned()
        }
        fn put(&self, digest: &str, bytes: &[u8]) -> Result<(), String> {
            self.0
                .lock()
                .unwrap()
                .insert(digest.to_string(), bytes.to_vec());
            Ok(())
        }
        fn stats(&self) -> (u64, u64) {
            let guard = self.0.lock().unwrap();
            (guard.len() as u64, guard.values().map(|v| v.len() as u64).sum())
        }
    }

    struct FakeTestWorker {
        seen: SeenNode,
        runs: Arc<Mutex<u32>>,
        infra_first: bool,
    }

    fn spawn_test_worker_ram(node_id: &str, name: &str, ram_free_mb: u64) -> FakeTestWorker {
        let mut worker = spawn_test_worker(node_id, name, false);
        worker.seen.beacon.ram_free_mb = ram_free_mb;
        worker
    }

    fn spawn_test_worker(node_id: &str, name: &str, infra_first: bool) -> FakeTestWorker {
        spawn_test_worker_flags(node_id, name, infra_first, false)
    }

    fn spawn_test_worker_flags(
        node_id: &str,
        name: &str,
        infra_first: bool,
        oom_first: bool,
    ) -> FakeTestWorker {
        spawn_test_worker_flags_bp(node_id, name, infra_first, oom_first, false)
    }

    fn spawn_test_worker_flags_bp(
        node_id: &str,
        name: &str,
        infra_first: bool,
        oom_first: bool,
        bp_first: bool,
    ) -> FakeTestWorker {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind fake test worker");
        let port = listener.local_addr().expect("fake test worker addr").port();
        let store: Arc<Mutex<HashMap<String, Vec<u8>>>> = Arc::new(Mutex::new(HashMap::new()));
        let runs: Arc<Mutex<u32>> = Arc::new(Mutex::new(0));
        let thread_store = store.clone();
        let thread_runs = runs.clone();
        let thread_id = node_id.to_string();
        let thread_oom = oom_first;
        let thread_bp = bp_first;
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(mut conn) = stream else { continue };
                let c_store = thread_store.clone();
                let c_runs = thread_runs.clone();
                let c_id = thread_id.clone();
                std::thread::spawn(move || {
                    loop {
                        let (frame, _payload) = match read_frame(&mut conn) {
                            Ok(pair) => pair,
                            Err(_) => break,
                        };
                        match frame {
                            Frame::Hello { .. } => {
                                let ack = Frame::HelloAck {
                                    node_id: c_id.clone(),
                                    toolchain_digest: "fake".to_string(),
                                    slots_total: 1,
                                    storage: "ram".to_string(),
                                };
                                if write_frame(&mut conn, &ack, &[]).is_err() {
                                    break;
                                }
                            }
                            Frame::Have { digests } => {
                                let missing: Vec<String> = digests
                                    .into_iter()
                                    .filter(|d| !c_store.lock().unwrap().contains_key(d))
                                    .collect();
                                if write_frame(&mut conn, &Frame::HaveAck { missing }, &[]).is_err()
                                {
                                    break;
                                }
                            }
                            Frame::Put { digest } => {
                                c_store.lock().unwrap().insert(digest.clone(), _payload);
                                let ack = Frame::PutAck {
                                    ok: true,
                                    error: None,
                                };
                                if write_frame(&mut conn, &ack, &[]).is_err() {
                                    break;
                                }
                            }
                            Frame::Get { digest } => {
                                let bytes = c_store.lock().unwrap().get(&digest).cloned();
                                match bytes {
                                    Some(bytes) => {
                                        let ack = Frame::GetAck { digest };
                                        if write_frame(&mut conn, &ack, &bytes).is_err() {
                                            break;
                                        }
                                    }
                                    None => {
                                        let err = Frame::Error {
                                            message: "chunk not found".to_string(),
                                        };
                                        if write_frame(&mut conn, &err, &[]).is_err() {
                                            break;
                                        }
                                    }
                                }
                            }
                            Frame::Run { action, test_job } => {
                                let Some(job) = test_job else {
                                    let _ = write_frame(
                                        &mut conn,
                                        &Frame::Error {
                                            message: "Run without test_job".to_string(),
                                        },
                                        &[],
                                    );
                                    break;
                                };
                                *c_runs.lock().unwrap() += 1;
                                let first = *c_runs.lock().unwrap() == 1;
                                let ack = if thread_bp && first {
                                    Frame::RunAck {
                                        accepted: false,
                                        reason: Some("backpressure_mem".to_string()),
                                    }
                                } else {
                                    Frame::RunAck {
                                        accepted: true,
                                        reason: None,
                                    }
                                };
                                if write_frame(&mut conn, &ack, &[]).is_err() {
                                    break;
                                }
                                let result = if infra_first && first {
                                    Frame::Result {
                                        action_id: action.id,
                                        status: "infra".to_string(),
                                        outputs: Vec::new(),
                                        duration_ms: 1,
                                        stderr_tail: "boom".to_string(),
                                    }
                                } else if thread_oom && first {
                                    Frame::Result {
                                        action_id: action.id,
                                        status: "oom".to_string(),
                                        outputs: Vec::new(),
                                        duration_ms: 1,
                                        stderr_tail: "out of memory".to_string(),
                                    }
                                } else {
                                    let cas = MapCas(c_store.clone());
                                    match cli::mesh_worker::execute_test_job(&action, &job, &cas) {
                                        Ok((output, summary, is_oom)) => Frame::Result {
                                            action_id: action.id,
                                            status: if is_oom {
                                                "oom".to_string()
                                            } else {
                                                "shard".to_string()
                                            },
                                            outputs: vec![output],
                                            duration_ms: 1,
                                            stderr_tail: summary,
                                        },
                                        Err(err) => {
                                            eprintln!("fake worker infra: {err}");
                                            Frame::Result {
                                                action_id: action.id,
                                                status: "infra".to_string(),
                                                outputs: Vec::new(),
                                                duration_ms: 1,
                                                stderr_tail: err,
                                            }
                                        }
                                    }
                                };
                                if write_frame(&mut conn, &result, &[]).is_err() {
                                    break;
                                }
                            }
                            Frame::Cancel { .. } => {}
                            _ => {}
                        }
                    }
                });
            }
        });
        let seen = SeenNode {
            beacon: Beacon {
                proto: PROTO_VERSION,
                node_id: node_id.to_string(),
                name: name.to_string(),
                tcp_port: port,
                cert_fp: String::new(),
                toolchain_digest: cli::mesh_proto::toolchain_digest_for(&cli::mesh_proto::local_host_triple()),
                slots_total: 1,
                slots_free: 1,
                ram_free_mb: 4096,
                reserved_ram_mb: 0,
                max_action_ram_mb: 0,
                cache_bytes: 0,
                cache_chunks: 0,
                host: String::new(),
                targets: vec![cli::mesh_proto::local_host_triple()],
                storage: "ram".to_string(),
                ts_ms: 0,
                hmac: None,
            },
            addr: Some(SocketAddr::from(([127, 0, 0, 1], port))),
            last_seen_ms: 0,
            strikes: 0,
        };
        FakeTestWorker {
            seen,
            runs,
            infra_first,
        }
    }

    fn write_tiny_project(root: &Path) {
        std::fs::create_dir_all(root.join("src")).expect("tiny src");
        std::fs::create_dir_all(root.join("tests")).expect("tiny tests");
        std::fs::write(
            root.join(frontend::project::MANIFEST_FILE),
            "export default {\n    project: {\n        name: \"tiny\",\n        version: \"0.1.0\"\n    },\n    entries: {\n        main: \"src/main.rnx\"\n    }\n}\n",
        )
        .expect("tiny manifest");
        std::fs::write(root.join("src/main.rnx"), "fn Main(): Int { return 0; }\n")
            .expect("tiny main");
        std::fs::write(
            root.join("tests/t1.rnx"),
            "#[Serial]\ntest fn serial_first() {\n    assert(1 == 1, \"serial ok\");\n}\ntest fn pass_one() {\n    assert(2 + 2 == 4, \"math\");\n}\ntest fn pass_two() {\n    assert(\"a\" == \"a\", \"string\");\n}\ntest fn fail_one() {\n    assert(1 == 2, \"intentional failure\");\n}\n",
        )
        .expect("tiny tests");
    }

    #[test]
    fn loopback_dispatch_runs_shard_through_test_worker() {
        unsafe {
            std::env::set_var(
                "RNX_VENDOR_DIR",
                std::env::current_dir()
                    .unwrap()
                    .parent()
                    .unwrap()
                    .parent()
                    .unwrap()
                    .join("compiler/stdlib/src"),
            )
        };
        let root = temp_root("tiny-loopback");
        write_tiny_project(&root);
        let candidates = plan_test_jobs(&root, &cli::mesh_proto::local_host_triple(), 2, "ci", 9000).unwrap();
        assert_eq!(candidates.len(), 2, "two shards planned");
        let worker = spawn_test_worker("test-node", "test-node", false);
        let nodes = vec![worker.seen.clone()];
        let peers = Arc::new(DispatchPeers::default());
        let mut streams: Vec<(u32, Vec<u8>)> = Vec::new();
        let mut history = load_shard_sizes(&root);
        for candidate in &candidates {
            let (win, infra_retries) = dispatch_test_shard(
                &nodes,
                &Arc::new(candidate.clone()),
                400,
                &HashMap::new(),
                INIT_BW_BYTES_PER_SEC,
                None,
                true,
                peers.clone(),
                &mut history,
                &root,
            )
            .unwrap();
            assert_eq!(infra_retries, 0);
            let job = candidate.test_job.as_ref().unwrap();
            assert_eq!(win.outputs.len(), 1);
            assert_eq!(win.outputs[0].0, "shard-events");
            streams.push((job.shard_id, win.outputs.into_iter().next().unwrap().1));
        }
        let frozen: Vec<(String, String)> = candidates
            .iter()
            .flat_map(|c| {
                c.test_job
                    .as_ref()
                    .unwrap()
                    .membership
                    .iter()
                    .map(|entry| {
                        let (file, name) = entry.split_once("::").unwrap();
                        (file.to_string(), name.to_string())
                    })
                    .collect::<Vec<_>>()
            })
            .collect();
        let merged = merge_shard_streams(&frozen, &streams).unwrap();
        assert_eq!(merged.len(), 4);
        assert_eq!(
            merged.iter().filter(|r| r.status == cli::test_runner::Status::Pass).count(),
            3,
            "three passes"
        );
        assert_eq!(
            merged.iter().filter(|r| r.status == cli::test_runner::Status::Fail).count(),
            1,
            "one failure"
        );
        assert!(
            merged.iter().any(|r| r.name == "fail_one" && r.status == cli::test_runner::Status::Fail),
            "fail_one is the failure"
        );
        assert!(merged.iter().any(|r| r.name == "serial_first"), "serial test ran");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn live_two_node_dispatch_via_real_daemon() {
        // P2b Part 4 live proof: coordinator (this test binary) -> real
        // `rnx node` daemon over loopback TCP/TLS. Discovery is real:
        // `rnx node --probe --json` learns the daemon's port and cert
        // fingerprint from UDP beacons; dispatch is the production
        // `dispatch_test_shard` path (Frame::Run -> execute_test_job).
        let rnx_bin = std::env::var("RNX_LIVE_RNX_BIN")
            .map(PathBuf::from)
            .unwrap_or_else(|_| {
                // The unit-test exe runs from target/debug/build/.../out;
                // walk up ancestors until an `rnx` binary sibling shows.
                let exe = std::env::current_exe().expect("current exe");
                for ancestor in exe.ancestors() {
                    let candidate = ancestor.join("rnx");
                    if candidate.is_file() && candidate != exe {
                        return candidate;
                    }
                }
                exe.parent().expect("exe dir").join("rnx")
            });
        let vendor_dir = std::env::current_dir()
            .expect("cwd")
            .parent()
            .expect("compiler dir")
            .parent()
            .expect("workspace root")
            .join("compiler/stdlib/src");
        // Build the `rnx` binary fresh from current sources: its
        // toolchain fingerprint is a build-time source hash, so a stale
        // binary would advertise a different toolchain_digest than the
        // coordinator's and fail the hard filter.
        let cargo = std::env::var("CARGO").unwrap_or_else(|_| "cargo".to_string());
        let build_status = std::process::Command::new(&cargo)
            .args(["build", "-p", "cli", "--bin", "rnx", "--quiet"])
            .env("RNX_VENDOR_DIR", &vendor_dir)
            .status()
            .expect("cargo build rnx");
        assert!(build_status.success(), "cargo build -p cli --bin rnx failed");
        let log_path = std::env::temp_dir().join(format!("rnx-live-worker-{}.log", std::process::id()));
        let log_file = std::fs::File::create(&log_path).expect("daemon log");
        let mut child = std::process::Command::new(&rnx_bin)
            .args([
                "node",
                "--listen",
                "127.0.0.1:0",
                "--storage",
                "ram",
                "--slots",
                "2",
                "--name",
                "live-worker",
            ])
            .env("RNX_VENDOR_DIR", &vendor_dir)
            .stdout(std::process::Stdio::from(log_file.try_clone().expect("log clone")))
            .stderr(std::process::Stdio::from(log_file))
            .spawn()
            .unwrap_or_else(|e| panic!("spawn rnx node daemon {rnx_bin:?}: {e}"));
        let mut seen: Option<SeenNode> = None;
        for _ in 0..24 {
            if let Ok(output) = std::process::Command::new(&rnx_bin)
                .args(["node", "--probe", "--json", "--timeout-ms", "1500"])
                .output()
            {
                if let Ok(doc) = serde_json::from_slice::<serde_json::Value>(&output.stdout) {
                    if let Some(nodes) = doc.get("nodes").and_then(|n| n.as_array()) {
                        if let Some(node) = nodes
                            .iter()
                            .find(|n| n.get("name").and_then(|v| v.as_str()) == Some("live-worker"))
                            .or_else(|| nodes.first())
                        {
                            let get_u64 = |key: &str| node.get(key).and_then(|v| v.as_u64()).unwrap_or(0);
                            let get_str = |key: &str| {
                                node.get(key).and_then(|v| v.as_str()).unwrap_or_default().to_string()
                            };
                            let tcp_port = get_u64("tcp_port") as u16;
                            let targets: Vec<String> = node
                                .get("targets")
                                .and_then(|v| v.as_array())
                                .map(|arr| arr.iter().filter_map(|t| t.as_str().map(str::to_string)).collect())
                                .unwrap_or_default();
                            seen = Some(SeenNode {
                                beacon: Beacon {
                                    proto: PROTO_VERSION,
                                    node_id: get_str("node_id"),
                                    name: get_str("name"),
                                    tcp_port,
                                    cert_fp: get_str("cert_fp"),
                                    toolchain_digest: get_str("toolchain_digest"),
                                    slots_total: get_u64("slots_total") as u32,
                                    slots_free: get_u64("slots_free") as u32,
                                    ram_free_mb: get_u64("ram_free_mb"),
                                    reserved_ram_mb: get_u64("reserved_ram_mb"),
                                    max_action_ram_mb: get_u64("max_action_ram_mb"),
                                    cache_bytes: get_u64("cache_bytes"),
                                    cache_chunks: get_u64("cache_chunks"),
                                    host: get_str("host"),
                                    targets,
                                    storage: get_str("storage"),
                                    ts_ms: get_u64("ts_ms"),
                                    hmac: None,
                                },
                                addr: Some(SocketAddr::from(([127, 0, 0, 1], tcp_port))),
                                last_seen_ms: 0,
                                strikes: 0,
                            });
                            break;
                        }
                    }
                }
            }
            std::thread::sleep(Duration::from_millis(250));
        }
        let Some(worker) = seen else {
            let _ = child.kill();
            let _ = child.wait();
            panic!("live worker daemon never answered UDP discovery (log: {})", log_path.display());
        };
        assert!(!worker.beacon.cert_fp.is_empty(), "TLS cert fingerprint discovered");
        set_vendor_dir();

        let root = temp_root("tiny-live");
        write_tiny_project(&root);
        let candidates = plan_test_jobs(&root, &cli::mesh_proto::local_host_triple(), 2, "ci", 9500).unwrap();
        assert_eq!(candidates.len(), 2, "two shards planned");
        eprintln!(
            "live worker: port={} cert_len={} ram_free={} reserved={} max_action={} slots_free={} toolchain={} targets={:?}",
            worker.beacon.tcp_port,
            worker.beacon.cert_fp.len(),
            worker.beacon.ram_free_mb,
            worker.beacon.reserved_ram_mb,
            worker.beacon.max_action_ram_mb,
            worker.beacon.slots_free,
            worker.beacon.toolchain_digest,
            worker.beacon.targets
        );
        let nodes = vec![worker.clone()];
        let peers = Arc::new(DispatchPeers::default());
        let mut history = load_shard_sizes(&root);
        let mut streams: Vec<(u32, Vec<u8>)> = Vec::new();
        for candidate in &candidates {
            let (win, infra_retries) = dispatch_test_shard(
                &nodes,
                &Arc::new(candidate.clone()),
                400,
                &HashMap::new(),
                INIT_BW_BYTES_PER_SEC,
                None,
                false,
                peers.clone(),
                &mut history,
                &root,
            )
            .unwrap();
            assert_eq!(infra_retries, 0);
            assert_eq!(win.node.beacon.tcp_port, worker.beacon.tcp_port, "dispatched to the real daemon");
            let job = candidate.test_job.as_ref().unwrap();
            assert_eq!(win.outputs.len(), 1);
            assert_eq!(win.outputs[0].0, "shard-events");
            streams.push((job.shard_id, win.outputs.into_iter().next().unwrap().1));
        }
        let _ = child.kill();
        let _ = child.wait();
        let frozen: Vec<(String, String)> = candidates
            .iter()
            .flat_map(|c| {
                c.test_job
                    .as_ref()
                    .unwrap()
                    .membership
                    .iter()
                    .map(|entry| {
                        let (file, name) = entry.split_once("::").unwrap();
                        (file.to_string(), name.to_string())
                    })
                    .collect::<Vec<_>>()
            })
            .collect();
        let merged = merge_shard_streams(&frozen, &streams).unwrap();
        assert_eq!(merged.len(), 4);
        assert_eq!(
            merged.iter().filter(|r| r.status == cli::test_runner::Status::Pass).count(),
            3,
            "three passes"
        );
        assert_eq!(
            merged.iter().filter(|r| r.status == cli::test_runner::Status::Fail).count(),
            1,
            "one failure"
        );
        assert!(
            merged.iter().any(|r| r.name == "fail_one" && r.status == cli::test_runner::Status::Fail),
            "fail_one is the failure"
        );
        assert!(merged.iter().any(|r| r.name == "serial_first"), "serial test ran");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn infra_first_attempt_retries_shard_once() {
        unsafe {
            std::env::set_var(
                "RNX_VENDOR_DIR",
                std::env::current_dir()
                    .unwrap()
                    .parent()
                    .unwrap()
                    .parent()
                    .unwrap()
                    .join("compiler/stdlib/src"),
            )
        };
        let root = temp_root("tiny-infra");
        write_tiny_project(&root);
        let candidates = plan_test_jobs(&root, &cli::mesh_proto::local_host_triple(), 1, "ci", 9100).unwrap();
        assert_eq!(candidates.len(), 1);
        let worker = spawn_test_worker("infra-node", "infra-node", true);
        let nodes = vec![worker.seen.clone()];
        let peers = Arc::new(DispatchPeers::default());
        let mut history = load_shard_sizes(&root);
        let (win, infra_retries) = dispatch_test_shard(
            &nodes,
            &Arc::new(candidates[0].clone()),
            400,
            &HashMap::new(),
            INIT_BW_BYTES_PER_SEC,
            None,
            true,
            peers.clone(),
            &mut history,
            &root,
        )
        .unwrap();
        assert_eq!(infra_retries, 1, "one infra retry preserved");
        assert!(!win.outputs.is_empty(), "retry produced a stream");
        assert_eq!(*worker.runs.lock().unwrap(), 2, "worker ran twice");
        let _ = std::fs::remove_dir_all(&root);
    }

    fn beacon_with_ram(node_id: &str, ram_free_mb: u64, reserved: u64, max_action: u64) -> Beacon {
        Beacon {
            proto: PROTO_VERSION,
            node_id: node_id.to_string(),
            name: node_id.to_string(),
            tcp_port: 9000,
            cert_fp: String::new(),
            toolchain_digest: "fake".to_string(),
            slots_total: 2,
            slots_free: 2,
            ram_free_mb,
            reserved_ram_mb: reserved,
            max_action_ram_mb: max_action,
            cache_bytes: 0,
            cache_chunks: 0,
            host: String::new(),
            targets: vec!["fake-target".to_string()],
            storage: "ram".to_string(),
            ts_ms: 0,
            hmac: None,
        }
    }

    #[test]
    fn peer_fits_ram_eligibility_matrix() {
        // avail * 5 >= est * 6 (1.2x safety), cap, unknown fields.
        assert!(peer_fits_ram(&beacon_with_ram("n", 1200, 0, 0), 1000), "1200 >= 1000*1.2");
        assert!(!peer_fits_ram(&beacon_with_ram("n", 1199, 0, 0), 1000), "1199 < 1200");
        assert!(!peer_fits_ram(&beacon_with_ram("n", 2000, 1000, 0), 1000), "reserved eats headroom");
        assert!(!peer_fits_ram(&beacon_with_ram("n", 4096, 0, 512), 1000), "per-action cap");
        assert!(peer_fits_ram(&beacon_with_ram("n", 0, 0, 0), 0), "unsized accepts all");
        assert!(!peer_fits_ram(&beacon_with_ram("n", 256, 0, 0), 256), "256 < 256*1.2=307.2");
    }

    #[test]
    fn est_shard_footprint_golden_vs_p2a_sizer() {
        // Cold formula: ram = 256 + 32n, cost = 100n, cpu = min(segments, 4).
        let members = vec![
            listed("tests/a.rnx", "t1", false),
            listed("tests/a.rnx", "t2", true),
            listed("tests/a.rnx", "t3", true),
        ];
        let (ram, cpu, cost) = est_shard_footprint(&members, None);
        assert_eq!(ram, 256 + 3 * 32, "256 + 32 per test");
        assert_eq!(cost, 300, "100 ms per test");
        assert_eq!(cpu, 2, "segments: [t1], [t2,t3]");
        let (ram2, _cpu2, _cost2) = est_shard_footprint(
            &members,
            Some(&ShardSizeEntry {
                est_ram_mb: 640,
                est_duration_ms: 900,
                samples: 3,
            }),
        );
        assert_eq!(ram2, 640, "history overrides cold formula");
    }

    #[test]
    fn sizer_history_ewma_and_oom_bump() {
        let mut history: ShardSizeHistory = BTreeMap::new();
        record_shard_sample(&mut history, "aa", 1000);
        record_shard_sample(&mut history, "aa", 2000);
        assert_eq!(history["aa"].est_duration_ms, 1300, "ewma 0.3: (3*2000+7*1000)/10");
        assert_eq!(est_shard_ram(&history, "aa"), 512, "default ram before oom");
        record_shard_oom(&mut history, "aa", 512);
        assert_eq!(history["aa"].est_ram_mb, 640, "512 * 1.25 = 640");
        assert_eq!(bump_ram_on_oom(1001), 1252, "ceiling 1.25x");
        assert_eq!(bump_ram_on_oom(0), 640, "0 -> default 512 -> 640");
    }

    #[test]
    fn old_test_job_bytes_decode_est_absent_as_zero() {
        // Part 1 golden TestJob shape without est fields.
        let text = r#"{"job_id":7,"shard_id":0,"total_shards":4,"partition":"hash:0/4","snapshot_digest":"1111111111111111111111111111111111111111111111111111111111111111","membership_digest":"2222222222222222222222222222222222222222222222222222222222222222","membership":["tests/a.rnx::t1"],"serial_pinned":[],"sandbox_policy":"per-unit-tmp","profile":"ci","filter":"","env_allowlist":["TMPDIR"],"tmpdir_rel":"tmp/mesh-0"}"#;
        let job: TestJob = serde_json::from_str(text).unwrap();
        assert_eq!(job.est_ram_mb, 0);
        assert_eq!(job.est_cpu_units, 0);
        assert_eq!(job.est_cost_ms, 0);
        assert_eq!(job.shard_id, 0);
    }

    #[test]
    fn dispatch_candidate_prefers_best_fit_ram_for_test_jobs() {
        set_vendor_dir();
        // Smallest sufficient ram_free wins over slots_free order.
        let root = temp_root("tiny-bestfit");
        write_tiny_project(&root);
        let candidates = plan_test_jobs(&root, &cli::mesh_proto::local_host_triple(), 1, "ci", 9200).unwrap();
        let big = spawn_test_worker_ram("big", "big-node", 4096);
        let small = spawn_test_worker_ram("small", "small-node", 1024);
        let nodes = vec![big.seen.clone(), small.seen.clone()];
        let peers = Arc::new(DispatchPeers::default());
        let mut history = load_shard_sizes(&root);
        let (win, _infra) = dispatch_test_shard(
            &nodes,
            &Arc::new(candidates[0].clone()),
            400,
            &HashMap::new(),
            INIT_BW_BYTES_PER_SEC,
            None,
            true,
            peers.clone(),
            &mut history,
            &root,
        )
        .unwrap();
        assert_eq!(win.node.beacon.node_id, "small", "best-fit: smallest sufficient RAM first");
        assert_eq!(*small.runs.lock().unwrap(), 1, "small node ran the shard");
        assert_eq!(*big.runs.lock().unwrap(), 0, "big node untouched");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn oom_reroutes_to_larger_peer_and_bumps_est() {
        set_vendor_dir();
        let root = temp_root("tiny-oom");
        write_tiny_project(&root);
        let candidates = plan_test_jobs(&root, &cli::mesh_proto::local_host_triple(), 1, "ci", 9300).unwrap();
        assert_eq!(candidates.len(), 1);
        let mut small = spawn_test_worker_flags("small", "small-node", false, true);
        small.seen.beacon.ram_free_mb = 1024;
        let big = spawn_test_worker_ram("big", "big-node", 4096);
        let nodes = vec![small.seen.clone(), big.seen.clone()];
        let peers = Arc::new(DispatchPeers::default());
        let mut history = load_shard_sizes(&root);
        let (win, _infra) = dispatch_test_shard(
            &nodes,
            &Arc::new(candidates[0].clone()),
            400,
            &HashMap::new(),
            INIT_BW_BYTES_PER_SEC,
            None,
            true,
            peers.clone(),
            &mut history,
            &root,
        )
        .unwrap();
        assert_eq!(win.node.beacon.node_id, "big", "OOM rerouted to larger peer");
        assert_eq!(*small.runs.lock().unwrap(), 1, "small ran once (OOM)");
        assert_eq!(*big.runs.lock().unwrap(), 1, "big ran once");
        let digest = candidates[0].test_job.as_ref().unwrap().membership_digest.clone();
        assert_eq!(
            history[&digest].est_ram_mb,
            bump_ram_on_oom(candidates[0].test_job.as_ref().unwrap().est_ram_mb),
            "est bumped 1.25x and persisted"
        );
        assert!(std::path::Path::new(&shard_sizes_path(&root)).exists(), "history file saved");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn backpressure_mem_refusal_cools_peer() {
        set_vendor_dir();
        let root = temp_root("tiny-bp");
        write_tiny_project(&root);
        let candidates = plan_test_jobs(&root, &cli::mesh_proto::local_host_triple(), 1, "ci", 9400).unwrap();
        let mut worker = spawn_test_worker_flags_bp("bp-node", "bp-node", false, false, true);
        worker.seen.beacon.ram_free_mb = 1024;
        let fallback = spawn_test_worker_ram("fallback", "fallback-node", 4096);
        let nodes = vec![worker.seen.clone(), fallback.seen.clone()];
        let peers = Arc::new(DispatchPeers::default());
        let mut history = load_shard_sizes(&root);
        let (win, _infra) = dispatch_test_shard(
            &nodes,
            &Arc::new(candidates[0].clone()),
            400,
            &HashMap::new(),
            INIT_BW_BYTES_PER_SEC,
            None,
            true,
            peers.clone(),
            &mut history,
            &root,
        )
        .unwrap();
        assert!(!win.outputs.is_empty(), "shard completes after backpressure refusal");
        assert_eq!(win.node.beacon.node_id, "fallback", "refused peer skipped to fallback");
        assert_eq!(*worker.runs.lock().unwrap(), 1, "bp peer ran once (refused)");
        assert_eq!(*fallback.runs.lock().unwrap(), 1, "fallback ran once");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn hedge_trigger_uses_existing_deadline_fraction() {
        assert_eq!(deadline_ms(100.0), 5000);
        assert_eq!(hedge_after_ms(100.0), 3333);
        assert_eq!(hedge_after_ms(3000.0), 6000);
    }

    #[test]
    fn hedge_relaunches_stalled_action_and_first_result_wins() {
        let stall = spawn_fake(
            "a-stall",
            "stall-node",
            Duration::from_secs(8),
            b"stall-bytes".to_vec(),
            "fake/widget/product.bin",
        );
        let fast = spawn_fake(
            "b-fast",
            "fast-node",
            Duration::ZERO,
            b"fast-bytes".to_vec(),
            "fake/widget/product.bin",
        );
        let nodes = vec![stall.seen.clone(), fast.seen.clone()];
        let candidate = Arc::new(test_candidate());
        let products_root = temp_root("hedge-products");
        let peers = Arc::new(DispatchPeers::default());
        let outcome = dispatch_candidate(
            &nodes,
            &candidate,
            400,
            &HashMap::new(),
            INIT_BW_BYTES_PER_SEC,
            None,
            true,
            peers.clone(),
            None,
        );
        let win = outcome.win.expect("hedge winner");
        assert_eq!(win.node.beacon.node_id, "b-fast");
        publish_outputs(&products_root, &win.outputs).expect("publish winner");
        let installed = std::fs::read(products_root.join("fake/widget/product.bin"))
            .expect("winner output installed");
        assert_eq!(installed, b"fast-bytes");
        assert_eq!(*fast.runs.lock().unwrap(), 1);
        assert!(*stall.runs.lock().unwrap() >= 1);
        let deadline = Instant::now() + Duration::from_secs(3);
        loop {
            if stall.cancels.lock().unwrap().contains(&4242) {
                break;
            }
            assert!(Instant::now() < deadline, "loser never received a Cancel");
            std::thread::sleep(Duration::from_millis(50));
        }
        let _ = std::fs::remove_dir_all(&products_root);
    }

    #[test]
    fn live_segment_disabled_writes_no_bytes() {
        let entry = LiveEntry {
            target: "@acme/widget".to_string(),
            action: "build @acme/widget".to_string(),
            worker: "fast-node".to_string(),
            started: Instant::now(),
        };
        let mut sink: Vec<u8> = Vec::new();
        let mut prev = 0usize;
        render_live_segment(&mut sink, &[entry.clone()], false, &mut prev)
            .expect("render disabled");
        assert!(sink.is_empty(), "disabled segment wrote bytes: {sink:?}");
        render_live_segment(&mut sink, &[entry], true, &mut prev).expect("render enabled");
        let text = String::from_utf8_lossy(&sink);
        assert!(text.contains("@acme/widget"), "segment line: {text}");
        assert!(text.contains("fast-node"), "segment line: {text}");
    }

    #[test]
    fn membership_digest_pocket_matches_p2a_golden() {
        // Pocket serializeMembership: sort (file, name, pkg), "pkg\tfile\tname\n".
        let digest = membership_digest_pocket(
            "app",
            &[
                "tests/a.rnx::t1".to_string(),
                "tests/a.rnx::t2".to_string(),
                "tests/b.rnx::t1".to_string(),
            ],
        );
        assert_eq!(
            digest,
            "209aebb73204782e3498b5702b768d9885ad1f6f84fbc9d453f9a60224b4786b"
        );
        // Order-independent: the port sorts before serializing.
        let shuffled = membership_digest_pocket(
            "app",
            &[
                "tests/b.rnx::t1".to_string(),
                "tests/a.rnx::t2".to_string(),
                "tests/a.rnx::t1".to_string(),
            ],
        );
        assert_eq!(shuffled, digest);
    }

    fn listed(file: &str, name: &str, serial: bool) -> cli::ListedTest {
        cli::ListedTest {
            file: file.to_string(),
            name: name.to_string(),
            span: diagnostics::Span { start: 0, end: 0 },
            ignored: false,
            serial,
            concurrent: !serial,
            reason: String::new(),
        }
    }

    #[test]
    fn plan_range_never_cuts_serial_segment() {
        let members = vec![
            listed("tests/a.rnx", "t1", false),
            listed("tests/a.rnx", "t2", true),
            listed("tests/a.rnx", "t3", true),
            listed("tests/a.rnx", "t4", true),
            listed("tests/a.rnx", "t5", false),
        ];
        let shards = plan_range_shards(&members, 2).unwrap();
        assert_eq!(shards.len(), 2);
        let in_shard = |file: &str, name: &str| {
            shards
                .iter()
                .position(|bucket| bucket.iter().any(|m| m.file == file && m.name == name))
                .unwrap()
        };
        assert_eq!(in_shard("tests/a.rnx", "t2"), in_shard("tests/a.rnx", "t3"));
        assert_eq!(in_shard("tests/a.rnx", "t3"), in_shard("tests/a.rnx", "t4"));
        assert_eq!(
            shards.iter().map(|b| b.len()).sum::<usize>(),
            members.len(),
            "disjoint and exhaustive"
        );
    }

    fn event_line(kind: &str, file: &str, name: &str, ns: i64) -> String {
        format!(
            "{}{{\"kind\":\"{kind}\",\"file\":\"{file}\",\"name\":\"{name}\",\"ns\":{ns},\"message\":\"\"}}",
            cli::test_runner::EVENT_PREFIX
        )
    }

    #[test]
    fn merge_shard_streams_orders_by_frozen_membership() {
        let frozen: Vec<(String, String)> = vec![
            ("tests/a.rnx".to_string(), "alpha".to_string()),
            ("tests/a.rnx".to_string(), "beta".to_string()),
            ("tests/b.rnx".to_string(), "gamma".to_string()),
        ];
        let shard0 = [
            event_line("test_pass", "tests/a.rnx", "alpha", 20_000_000),
            event_line("test_fail", "tests/a.rnx", "beta", 30_000_000),
        ]
        .join("\n")
        + "\n";
        let shard1 = event_line("test_pass", "tests/b.rnx", "gamma", 10_000_000) + "\n";
        let merged = merge_shard_streams(
            &frozen,
            &[(0, shard0.into_bytes()), (1, shard1.into_bytes())],
        )
        .unwrap();
        assert_eq!(merged.len(), 3);
        assert_eq!(merged[0].name, "alpha");
        assert_eq!(merged[1].name, "beta");
        assert_eq!(merged[1].status, cli::test_runner::Status::Fail);
        assert_eq!(merged[2].name, "gamma");
        assert_eq!(merged[0].ms, 20);
    }

    #[test]
    fn path_dep_resolves_and_native_dep_does_not() {
        use frontend::project::DependencySpec as Spec;
        let root = temp_root("resolve");
        let widget = root.join("widget");
        std::fs::create_dir_all(widget.join("src")).expect("widget dirs");
        std::fs::write(
            widget.join("Project.config"),
            "export default {\n    project: {\n        name: \"@acme/widget\",\n        version: \"1.2.0\"\n    },\n    entries: {\n        main: \"src/main.rnx\"\n    }\n}\n",
        )
        .expect("widget manifest");
        std::fs::write(
            widget.join("src/main.rnx"),
            "export fn hello(): Int { return 42; }\n",
        )
        .expect("widget source");
        let path_spec = Spec::Path {
            path: PathBuf::from("widget"),
            link: frontend::license::LinkPreference::Auto,
        };
        let resolved = resolve_pkg_source("@acme/widget", Some(&path_spec), &root, &root, None);
        let (dir, version) = resolved.expect("path dep resolves locally");
        assert_eq!(version, "1.2.0");
        assert!(dir.ends_with("widget"), "dir: {}", dir.display());

        let native_spec = Spec::Native {
            lib: "m".to_string(),
            system: true,
            path: None,
            version: None,
            from: None,
            link: frontend::license::LinkPreference::Auto,
        };
        assert!(
            resolve_pkg_source("@acme/widget", Some(&native_spec), &root, &root, None).is_none(),
            "native deps stay on the local build path"
        );
        let _ = std::fs::remove_dir_all(&root);
    }
}
