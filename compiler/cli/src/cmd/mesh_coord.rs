use cli::mesh_proto::{
    read_frame, sha256_hex, toolchain_digest_for, write_frame, Action, FileInput, Frame,
    OutputFile, PROTO_VERSION,
};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::io::{self, Read, Write};
use std::net::{SocketAddr, TcpStream, ToSocketAddrs, UdpSocket};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use super::mesh_disc::{self, broadcast_target, now_ms, NodeCache, SeenNode};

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

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
struct StatEntry {
    last_ms: u64,
    median_ms: u64,
    runs: u32,
}

type Stats = BTreeMap<String, StatEntry>;

struct Candidate {
    pkg: String,
    action: Action,
    blobs: HashMap<String, Arc<Vec<u8>>>,
    input_bytes: u64,
}

enum Conn {
    Plain(TcpStream),
    Tls(Box<rustls::StreamOwned<rustls::ClientConnection, TcpStream>>),
}

impl Conn {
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
        Ok(v) => matches!(v.trim().to_ascii_lowercase().as_str(), "1" | "true" | "yes" | "on"),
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

fn present_std_pkgs() -> HashSet<String> {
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
                out.push((
                    rel.to_string_lossy().replace('\\', "/"),
                    path,
                ));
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

fn source_dir_for(pkg: &str, root: &Path) -> Option<PathBuf> {
    if let Some(dir) = frontend::fetch::local_override_dir(pkg, root) {
        return Some(dir);
    }
    frontend::stdvfs::seeded_std_package_dir(pkg)
}

fn closure_pkgs(top_pkg: &str, root: &Path) -> Option<Vec<String>> {
    // Declared dependencies are not enough: std packages import each
    // other without declaring it (fs imports bytes and sync), and the
    // ambient prelude is implicit. The closure follows declared deps,
    // @std imports in sources, and prelude.
    let mut order: Vec<String> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    let mut queue: Vec<String> = vec![top_pkg.to_string()];
    if top_pkg != "@std/prelude" {
        queue.push("@std/prelude".to_string());
    }
    let mut head = 0;
    while head < queue.len() {
        let pkg = queue[head].clone();
        head += 1;
        if !seen.insert(pkg.clone()) {
            continue;
        }
        let dir = source_dir_for(&pkg, root)?;
        order.push(pkg.clone());
        let mut next: Vec<String> = Vec::new();
        if let Ok(Some(cfg)) = frontend::project::ProjectConfig::load_from_dir(&dir) {
            for dep in cfg.dependencies.keys() {
                if dep.starts_with("@std/") {
                    next.push(dep.clone());
                }
            }
        }
        let mut files = Vec::new();
        walk_files(&dir, &dir, &mut files);
        for (rel, path) in &files {
            if rel.ends_with(".rnx")
                && let Ok(text) = std::fs::read_to_string(path)
            {
                next.extend(std_imports_in(&text));
            }
        }
        next.sort();
        next.dedup();
        for dep in next {
            if !seen.contains(&dep) && !queue.contains(&dep) {
                queue.push(dep);
            }
        }
    }
    Some(order)
}

fn json_escape(text: &str) -> String {
    text.replace('\\', "\\\\").replace('"', "\\\"")
}

fn build_candidate(
    pkg: &str,
    version: &str,
    root: &Path,
    target_triple: &str,
    action_id: u64,
) -> Result<Candidate, String> {
    let top = pkg.strip_prefix("@std/").unwrap_or(pkg).to_string();
    let pkgs = closure_pkgs(pkg, root)
        .ok_or_else(|| format!("no source dir for `{pkg}` closure"))?;
    let mut files: Vec<FileInput> = Vec::new();
    let mut blobs: HashMap<String, Arc<Vec<u8>>> = HashMap::new();
    let mut input_bytes: u64 = 0;
    // Whole-file blobs live in this in-memory map for the phase and are
    // served over the mesh connection on PUT. The frontend store CAS caps
    // blobs at 1 MiB chunks, so it cannot hold whole files by whole-file
    // digest; mesh transfers do not go through it.
    for dep in &pkgs {
        let short = dep.strip_prefix("@std/").unwrap_or(dep);
        let dir = source_dir_for(dep, root)
            .ok_or_else(|| format!("no source dir for `{dep}`"))?;
        let mut walked = Vec::new();
        walk_files(&dir, &dir, &mut walked);
        for (rel, path) in walked {
            let bytes = std::fs::read(&path)
                .map_err(|e| format!("cannot read `{}`: {e}", path.display()))?;
            let digest = sha256_hex(&bytes);
            input_bytes += bytes.len() as u64;
            blobs.insert(digest.clone(), Arc::new(bytes));
            files.push(FileInput {
                rel_path: format!("vendor/@std/{short}/{rel}"),
                digest,
            });
        }
    }
    let entry_text = format!("import \"@std/{top}\";\nfn Main(): Int {{ return 0; }}\n");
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
        json_escape(version)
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
    })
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
) -> (Arc<Mutex<NodeCache>>, Arc<AtomicBool>, Option<std::thread::JoinHandle<()>>) {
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
        let mut recv = |socket: &UdpSocket, cache: &Arc<Mutex<NodeCache>>| {
            match socket.recv_from(&mut buf) {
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
            }
        };
        while !thread_stop.load(Ordering::Relaxed) {
            let now = Instant::now();
            if !peers.is_empty()
                && now.duration_since(last_directed) >= Duration::from_millis(DIRECTED_QUERY_INTERVAL_MS)
            {
                mesh_disc::send_probe_query(&query_socket, &peers, &mesh_disc::probe_nonce());
                last_directed = now;
            }
            if peers.is_empty()
                && now.duration_since(last_broadcast)
                    >= Duration::from_millis(BROADCAST_QUERY_INTERVAL_MS)
            {
                let socket = listen_socket.as_ref().unwrap_or(&query_socket);
                mesh_disc::send_probe_query(socket, &[broadcast_target()], &mesh_disc::probe_nonce());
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
    let sock = TcpStream::connect(addr).map_err(|e| e.to_string())?;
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
        let server_name = rustls::pki_types::ServerName::try_from(ip.clone())
            .map_err(|e| e.to_string())?;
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
    .map_err(|e| e.to_string())?;
    let (frame, _) = read_frame(&mut conn).map_err(|e| e.to_string())?;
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
    std::fs::write(&tmp, bytes)
        .map_err(|e| format!("cannot write `{}`: {e}", tmp.display()))?;
    std::fs::rename(&tmp, &dest)
        .map_err(|e| format!("cannot install `{}`: {e}", dest.display()))?;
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
                && seen
                    .beacon
                    .targets
                    .iter()
                    .any(|t| t == target_triple)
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
    let Some(pin) = frontend::stdlib_seed::read_std_pin() else {
        eprintln!("mesh: no std pin found, building locally");
        return None;
    };
    let present = present_std_pkgs();
    let mut candidates: Vec<(String, String)> = Vec::new();
    let mut cache_hits: u64 = 0;
    for (pkg, version) in &pin.packages {
        if !pkg.starts_with("@std/") {
            continue;
        }
        if present.contains(pkg) {
            cache_hits += 1;
        } else {
            candidates.push((pkg.clone(), version.clone()));
        }
    }
    if candidates.is_empty() {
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
    let mut pool: HashMap<String, Conn> = HashMap::new();
    let mut strikes: BTreeMap<String, u32> = BTreeMap::new();
    let mut banned: HashSet<String> = HashSet::new();
    let mut speeds: HashMap<String, f64> = HashMap::new();
    let mut bw: f64 = INIT_BW_BYTES_PER_SEC;
    let mut remote: u64 = 0;
    let mut local: u64 = 0;
    let mut transferred: u64 = 0;
    let mut nodes_used: HashSet<String> = HashSet::new();
    let base_id = (std::process::id() as u64) << 32
        | (now_ms() as u32 as u64);

    for (index, (pkg, version)) in candidates.iter().enumerate() {
        let candidate = match build_candidate(
            pkg,
            version,
            root,
            &target_triple,
            base_id.wrapping_add(index as u64),
        ) {
            Ok(c) => c,
            Err(_) => {
                local += 1;
                continue;
            }
        };
        let est_local = estimate_local_ms(&stats, pkg, &target_triple, candidate.input_bytes);
        if est_local < SKIP_BELOW_LOCAL_MS {
            local += 1;
            continue;
        }
        let nodes = eligible_nodes(&cache, &target_triple)
            .into_iter()
            .filter(|seen| !banned.contains(&seen.beacon.node_id))
            .collect::<Vec<_>>();
        let mut done: Option<AttemptOk> = None;
        let mut done_node: Option<SeenNode> = None;
        for seen in &nodes {
            let node_id = seen.beacon.node_id.clone();
            match attempt_dispatch(
                seen,
                &candidate,
                est_local,
                speeds.get(&node_id).copied().unwrap_or(INIT_WORKER_SPEED),
                bw,
                token.as_deref(),
                insecure,
                &products_root,
                &mut pool,
            ) {
                Ok((outcome, measured_bw)) => {
                    if measured_bw > 0.0 {
                        bw = (1.0 - EWMA_ALPHA) * bw + EWMA_ALPHA * measured_bw;
                    }
                    done = Some(outcome);
                    done_node = Some(seen.clone());
                    break;
                }
                Err(e) => {
                    if e.not_worthwhile {
                        continue;
                    }
                    pool.remove(&node_id);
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
                            seen.beacon.name,
                            node_ip(seen)
                        );
                    }
                    continue;
                }
            }
        }
        match (done, done_node) {
            (Some(outcome), Some(seen)) => {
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
                        + EWMA_ALPHA * outcome.observed_ms as f64) as u64
                };
                entry.runs = entry.runs.saturating_add(1);
                let ratio = (est_local as f64 / outcome.observed_ms.max(1) as f64)
                    .clamp(0.2, 5.0);
                let speed = speeds
                    .entry(seen.beacon.node_id.clone())
                    .or_insert(INIT_WORKER_SPEED);
                *speed = (1.0 - EWMA_ALPHA) * *speed + EWMA_ALPHA * ratio;
                if verbose {
                    eprintln!(
                        "\u{2713} {} product \u{00b7} {} \u{00b7} {:.1}s \u{00b7} {}",
                        candidate.pkg,
                        seen.beacon.name,
                        outcome.duration_ms as f64 / 1000.0,
                        fmt_bytes(outcome.transferred)
                    );
                }
            }
            _ => {
                local += 1;
            }
        }
    }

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

fn attempt_dispatch(
    seen: &SeenNode,
    candidate: &Candidate,
    est_local_ms: u64,
    speed: f64,
    bw_bytes_per_sec: f64,
    token: Option<&str>,
    insecure: bool,
    products_root: &Path,
    pool: &mut HashMap<String, Conn>,
) -> Result<(AttemptOk, f64), DispatchError> {
    let node_id = seen.beacon.node_id.clone();
    if !pool.contains_key(&node_id) {
        let conn = connect_node(seen, token, insecure).map_err(DispatchError::hard)?;
        pool.insert(node_id.clone(), conn);
    }
    let conn = pool.get_mut(&node_id).expect("conn just inserted");
    conn.set_timeouts(Duration::from_secs(10), Duration::from_secs(10));
    let digests: Vec<String> = candidate.action.files.iter().map(|f| f.digest.clone()).collect();
    write_frame(conn, &Frame::Have { digests }, &[])
        .map_err(|e| DispatchError::hard(e.to_string()))?;
    let (frame, _) = read_frame(conn).map_err(|e| DispatchError::hard(e.to_string()))?;
    let missing: Vec<String> = match frame {
        Frame::HaveAck { missing } => missing,
        Frame::Error { message } => return Err(DispatchError::hard(message)),
        other => {
            return Err(DispatchError::hard(format!(
                "unexpected frame {other:?}"
            )))
        }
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
        return Err(DispatchError::soft(format!(
            "remote estimate {est_remote_ms:.0}ms not worthwhile vs local {est_local_ms}ms"
        )));
    }

    let started = Instant::now();
    let mut put_bytes: u64 = 0;
    for digest in &missing {
        let Some(bytes) = candidate.blobs.get(digest) else {
            return Err(DispatchError::hard(format!(
                "missing blob {digest} not in coordinator map"
            )));
        };
        write_frame(conn, &Frame::Put { digest: digest.clone() }, bytes)
            .map_err(|e| DispatchError::hard(e.to_string()))?;
        let (frame, _) = read_frame(conn).map_err(|e| DispatchError::hard(e.to_string()))?;
        match frame {
            Frame::PutAck { ok: true, .. } => {}
            Frame::PutAck { ok: false, error } => {
                return Err(DispatchError::hard(
                    error.unwrap_or_else(|| "put refused".to_string()),
                ));
            }
            Frame::Error { message } => return Err(DispatchError::hard(message)),
            other => {
                return Err(DispatchError::hard(format!(
                    "unexpected frame {other:?}"
                )))
            }
        }
        put_bytes += bytes.len() as u64;
    }

    let deadline_ms = ((3.0 * est_remote_ms) as u64).max(5000);
    conn.set_timeouts(Duration::from_millis(deadline_ms), Duration::from_secs(10));
    let run_started = Instant::now();
    write_frame(
        conn,
        &Frame::Run {
            action: candidate.action.clone(),
        },
        &[],
    )
    .map_err(|e| DispatchError::hard(e.to_string()))?;
    let (frame, _) = read_frame(conn).map_err(|e| DispatchError::hard(e.to_string()))?;
    match frame {
        Frame::RunAck {
            accepted: true, ..
        } => {}
        Frame::RunAck { reason, .. } => {
            return Err(DispatchError::soft(
                reason.unwrap_or_else(|| "run refused".to_string()),
            ));
        }
        Frame::Error { message } => return Err(DispatchError::hard(message)),
        other => {
            return Err(DispatchError::hard(format!(
                "unexpected frame {other:?}"
            )))
        }
    }
    let (frame, _) = read_frame(conn).map_err(|e| DispatchError::hard(e.to_string()))?;
    let (outputs, duration_ms): (Vec<OutputFile>, u64) = match frame {
        Frame::Result {
            status,
            outputs,
            duration_ms,
            stderr_tail,
            ..
        } => {
            if status != "ok" {
                return Err(DispatchError::hard(format!(
                    "worker reported status `{status}`: {stderr_tail}"
                )));
            }
            (outputs, duration_ms)
        }
        Frame::Error { message } => return Err(DispatchError::hard(message)),
        other => {
            return Err(DispatchError::hard(format!(
                "unexpected frame {other:?}"
            )))
        }
    };
    let observed_ms = run_started.elapsed().as_millis() as u64;
    conn.set_timeouts(Duration::from_secs(30), Duration::from_secs(10));

    let mut out_bytes: u64 = 0;
    for output in &outputs {
        let mut assembled: Vec<u8> = Vec::new();
        for digest in &output.chunks {
            write_frame(conn, &Frame::Get { digest: digest.clone() }, &[])
                .map_err(|e| DispatchError::hard(e.to_string()))?;
            let (frame, payload) =
                read_frame(conn).map_err(|e| DispatchError::hard(e.to_string()))?;
            match frame {
                Frame::GetAck { .. } => {}
                Frame::Error { message } => return Err(DispatchError::hard(message)),
                other => {
                    return Err(DispatchError::hard(format!(
                        "unexpected frame {other:?}"
                    )))
                }
            }
            if sha256_hex(&payload) != *digest {
                return Err(DispatchError::hard(format!(
                    "chunk {digest} failed its integrity check"
                )));
            }
            assembled.extend_from_slice(&payload);
        }
        if assembled.len() as u64 != output.size {
            return Err(DispatchError::hard(format!(
                "output `{}` reassembled to {} bytes, expected {}",
                output.rel_path,
                assembled.len(),
                output.size
            )));
        }
        write_output_atomic(products_root, &output.rel_path, &assembled)
            .map_err(DispatchError::hard)?;
        out_bytes += output.size;
    }
    let elapsed = started.elapsed().as_secs_f64();
    let measured_bw = if elapsed > 0.001 && put_bytes > 0 {
        put_bytes as f64 / elapsed
    } else {
        0.0
    }
    .clamp(1_000_000.0, 500_000_000.0);
    Ok((
        AttemptOk {
            duration_ms,
            observed_ms,
            transferred: put_bytes + out_bytes,
        },
        measured_bw,
    ))
}
