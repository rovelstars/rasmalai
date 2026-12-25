use cli::mesh_proto::{
    free_ram_mb, local_host_triple, local_target_triples, local_toolchain_digest, read_frame,
    sha256_hex, write_frame, Beacon, ChunkStore, DiskCas, Frame, RamCas, DISCOVERY_PORT,
    PROTO_VERSION,
};
use std::collections::BTreeSet;
use std::io::{self, Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream, ToSocketAddrs, UdpSocket};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use super::mesh_disc::{self, now_ms, now_secs};

pub struct NodeOptions {
    pub probe: bool,
    pub timeout_ms: u64,
    pub json: bool,
    pub listen: String,
    pub discovery_addr: Option<String>,
    pub storage: String,
    pub storage_dir: Option<PathBuf>,
    pub ram_limit_mb: Option<u64>,
    pub idle_ttl_secs: u64,
    pub slots: Option<u32>,
    pub name: Option<String>,
    pub token: Option<String>,
    pub insecure: bool,
}

static SHUTDOWN: AtomicBool = AtomicBool::new(false);

#[cfg(unix)]
extern "C" fn on_signal(_sig: libc::c_int) {
    SHUTDOWN.store(true, Ordering::SeqCst);
}

#[cfg(unix)]
fn install_signal_handlers() {
    unsafe {
        libc::signal(libc::SIGINT, on_signal as *const () as usize);
        libc::signal(libc::SIGTERM, on_signal as *const () as usize);
    }
}

#[cfg(not(unix))]
fn install_signal_handlers() {}

fn time_of_day() -> String {
    let secs = now_secs() % 86_400;
    format!(
        "{:02}:{:02}:{:02}",
        secs / 3600,
        (secs / 60) % 60,
        secs % 60
    )
}

fn generate_node_id() -> String {
    let mut bytes = [0u8; 16];
    let filled = std::fs::File::open("/dev/urandom")
        .and_then(|mut f| f.read_exact(&mut bytes))
        .is_ok();
    if !filled {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos() as u64)
            .unwrap_or(0);
        let pid = std::process::id() as u64;
        let state = std::collections::hash_map::RandomState::new();
        use std::hash::{BuildHasher, Hasher};
        let mut hasher = state.build_hasher();
        hasher.write_u64(nanos ^ pid.rotate_left(23));
        let a = hasher.finish();
        hasher.write_u64(a ^ pid);
        let b = hasher.finish();
        bytes[..8].copy_from_slice(&a.to_be_bytes());
        bytes[8..].copy_from_slice(&b.to_be_bytes());
    }
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn hostname() -> String {
    for var in ["HOSTNAME", "COMPUTERNAME"] {
        if let Ok(value) = std::env::var(var) {
            let value = value.trim().to_string();
            if !value.is_empty() {
                let short = value.split('.').next().unwrap_or(&value).to_string();
                if !short.is_empty() {
                    return short;
                }
            }
        }
    }
    "node".to_string()
}

fn default_ram_budget_bytes() -> u64 {
    let free_mb = free_ram_mb();
    let quarter = free_mb / 4;
    let clamped = quarter.clamp(64, 4096);
    clamped * 1024 * 1024
}

fn beacon_hmac(
    token: &str,
    ts_ms: u64,
    node_id: &str,
    tcp_port: u16,
    cert_fp: &str,
) -> String {
    let mut material = Vec::new();
    material.extend_from_slice(token.as_bytes());
    material.extend_from_slice(&ts_ms.to_be_bytes());
    material.extend_from_slice(node_id.as_bytes());
    material.extend_from_slice(&tcp_port.to_be_bytes());
    material.extend_from_slice(cert_fp.as_bytes());
    sha256_hex(&material)
}

fn resolve_socket_addr(text: &str) -> Result<SocketAddr, String> {
    text.to_socket_addrs()
        .map_err(|e| format!("bad address `{text}`: {e}"))?
        .next()
        .ok_or_else(|| format!("bad address `{text}`: no address"))
}

fn default_storage_dir() -> PathBuf {
    if let Ok(home) = std::env::var("HOME") {
        if !home.is_empty() {
            return PathBuf::from(home).join(".cache").join("rnx").join("mesh-cas");
        }
    }
    if let Ok(profile) = std::env::var("USERPROFILE") {
        if !profile.is_empty() {
            return PathBuf::from(profile).join(".cache").join("rnx").join("mesh-cas");
        }
    }
    std::env::temp_dir().join("rnx-mesh-cas")
}

struct Shared {
    node_id: String,
    name: String,
    tcp_port: u16,
    cert_fp: String,
    toolchain_digest: String,
    host_triple: String,
    target_triples: Vec<String>,
    slots_total: u32,
    slots_in_use: AtomicU32,
    storage_kind: String,
    cas: Arc<dyn ChunkStore>,
    token: Option<String>,
    actions_served: AtomicU64,
    bytes_in: AtomicU64,
    bytes_out: AtomicU64,
    cancelled: Mutex<BTreeSet<u64>>,
}

impl Shared {
    fn slots_free(&self) -> u32 {
        self.slots_total
            .saturating_sub(self.slots_in_use.load(Ordering::Relaxed))
    }

    fn try_acquire_slot(&self) -> bool {
        let mut current = self.slots_in_use.load(Ordering::Relaxed);
        loop {
            if current >= self.slots_total {
                return false;
            }
            match self.slots_in_use.compare_exchange_weak(
                current,
                current + 1,
                Ordering::SeqCst,
                Ordering::SeqCst,
            ) {
                Ok(_) => return true,
                Err(actual) => current = actual,
            }
        }
    }

    fn release_slot(&self) {
        self.slots_in_use.fetch_sub(1, Ordering::SeqCst);
    }

    fn make_beacon(&self) -> Beacon {
        let (cache_chunks, cache_bytes) = self.cas.stats();
        let ts_ms = now_ms();
        Beacon {
            proto: PROTO_VERSION,
            node_id: self.node_id.clone(),
            name: self.name.clone(),
            tcp_port: self.tcp_port,
            cert_fp: self.cert_fp.clone(),
            toolchain_digest: self.toolchain_digest.clone(),
            slots_total: self.slots_total,
            slots_free: self.slots_free(),
            ram_free_mb: free_ram_mb(),
            reserved_ram_mb: 0,
            max_action_ram_mb: free_ram_mb(),
            cache_bytes,
            cache_chunks,
            host: self.host_triple.clone(),
            targets: self.target_triples.clone(),
            storage: self.storage_kind.clone(),
            ts_ms,
            hmac: self.token.as_ref().map(|token| {
                beacon_hmac(token, ts_ms, &self.node_id, self.tcp_port, &self.cert_fp)
            }),
        }
    }
}

trait ReadWrite: Read + Write {}
impl<T: Read + Write> ReadWrite for T {}

struct TlsOwned {
    conn: rustls::ServerConnection,
    sock: TcpStream,
}

impl Read for TlsOwned {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let mut stream = rustls::Stream::new(&mut self.conn, &mut self.sock);
        stream.read(buf)
    }
}

impl Write for TlsOwned {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let mut stream = rustls::Stream::new(&mut self.conn, &mut self.sock);
        stream.write(buf)
    }

    fn flush(&mut self) -> io::Result<()> {
        let mut stream = rustls::Stream::new(&mut self.conn, &mut self.sock);
        stream.flush()
    }
}

fn total_ram_mb() -> u64 {
    #[cfg(target_os = "linux")]
    {
        if let Ok(text) = std::fs::read_to_string("/proc/meminfo") {
            for line in text.lines() {
                if let Some(rest) = line.strip_prefix("MemTotal:") {
                    if let Some(kb) = rest.split_whitespace().next().and_then(|n| n.parse::<u64>().ok()) {
                        return kb / 1024;
                    }
                }
            }
        }
    }
    0
}

/// REQ-MESH-06 backpressure: free RAM below 15% of total.
fn under_ram_pressure() -> bool {
    let total = total_ram_mb();
    total > 0 && free_ram_mb() * 100 < total * 15
}

fn tail_text(text: &str, max: usize) -> String {
    if text.len() <= max {
        return text.to_string();
    }
    let mut start = text.len() - max;
    while start < text.len() && !text.is_char_boundary(start) {
        start += 1;
    }
    text[start..].to_string()
}

fn handle_conn(mut stream: Box<dyn ReadWrite>, shared: Arc<Shared>) {
    let mut hello_seen = false;
    loop {
        let (frame, payload) = match read_frame(&mut stream) {
            Ok(pair) => pair,
            Err(_) => return,
        };
        let needs_hello = !matches!(frame, Frame::Hello { .. });
        if needs_hello && shared.token.is_some() && !hello_seen {
            let _ = write_frame(
                &mut stream,
                &Frame::Error {
                    message: "send Hello first".to_string(),
                },
                &[],
            );
            return;
        }
        match frame {
            Frame::Hello { token } => {
                if shared.token.is_some() && shared.token != token {
                    let _ = write_frame(
                        &mut stream,
                        &Frame::Error {
                            message: "token mismatch".to_string(),
                        },
                        &[],
                    );
                    return;
                }
                hello_seen = true;
                let ack = Frame::HelloAck {
                    node_id: shared.node_id.clone(),
                    toolchain_digest: shared.toolchain_digest.clone(),
                    slots_total: shared.slots_total,
                    storage: shared.storage_kind.clone(),
                };
                if write_frame(&mut stream, &ack, &[]).is_err() {
                    return;
                }
            }
            Frame::Have { digests } => {
                let missing = shared.cas.missing(&digests);
                if write_frame(&mut stream, &Frame::HaveAck { missing }, &[]).is_err() {
                    return;
                }
            }
            Frame::Put { digest } => {
                shared.bytes_in.fetch_add(payload.len() as u64, Ordering::Relaxed);
                let (ok, error) = match shared.cas.put(&digest, &payload) {
                    Ok(()) => (true, None),
                    Err(e) => (false, Some(e)),
                };
                if write_frame(&mut stream, &Frame::PutAck { ok, error }, &[]).is_err() {
                    return;
                }
            }
            Frame::Get { digest } => match shared.cas.get(&digest) {
                Some(bytes) => {
                    shared.bytes_out.fetch_add(bytes.len() as u64, Ordering::Relaxed);
                    let ack = Frame::GetAck { digest };
                    if write_frame(&mut stream, &ack, &bytes).is_err() {
                        return;
                    }
                }
                None => {
                    let err = Frame::Error {
                        message: format!("chunk {digest} not found"),
                    };
                    if write_frame(&mut stream, &err, &[]).is_err() {
                        return;
                    }
                }
            },
            Frame::Run { action, test_job } => {
                let cas: &dyn ChunkStore = &*shared.cas;
                if let Some(job) = test_job {
                    if under_ram_pressure() {
                        let ack = Frame::RunAck {
                            accepted: false,
                            reason: Some("backpressure_mem".to_string()),
                        };
                        if write_frame(&mut stream, &ack, &[]).is_err() {
                            return;
                        }
                        continue;
                    }
                    if !shared.try_acquire_slot() {
                        let ack = Frame::RunAck {
                            accepted: false,
                            reason: Some("all slots busy".to_string()),
                        };
                        if write_frame(&mut stream, &ack, &[]).is_err() {
                            shared.release_slot();
                            return;
                        }
                        continue;
                    }
                    let ack = Frame::RunAck {
                        accepted: true,
                        reason: None,
                    };
                    if write_frame(&mut stream, &ack, &[]).is_err() {
                        shared.release_slot();
                        return;
                    }
                    let started = Instant::now();
                    let (status, outputs, stderr_tail) =
                        match cli::mesh_worker::execute_test_job(&action, &job, cas) {
                            Ok((output, summary, is_oom)) => {
                                (
                                    if is_oom {
                                        "oom".to_string()
                                    } else {
                                        "shard".to_string()
                                    },
                                    vec![output],
                                    summary,
                                )
                            }
                            Err(err) => ("infra".to_string(), Vec::new(), tail_text(&err, 8192)),
                        };
                    let result = Frame::Result {
                        action_id: action.id,
                        status,
                        outputs,
                        duration_ms: started.elapsed().as_millis() as u64,
                        stderr_tail,
                    };
                    let _ = write_frame(&mut stream, &result, &[]);
                    shared.release_slot();
                    continue;
                }
                if !shared.try_acquire_slot() {
                    let ack = Frame::RunAck {
                        accepted: false,
                        reason: Some("all slots busy".to_string()),
                    };
                    if write_frame(&mut stream, &ack, &[]).is_err() {
                        return;
                    }
                    continue;
                }
                let ack = Frame::RunAck {
                    accepted: true,
                    reason: None,
                };
                if write_frame(&mut stream, &ack, &[]).is_err() {
                    shared.release_slot();
                    return;
                }
                let in_count = action.files.len();
                let started = Instant::now();
                let outcome = cli::mesh_worker::execute_action(&action, cas);
                let duration_ms = started.elapsed().as_millis() as u64;
                let (status, outputs, stderr_tail) = match outcome {
                    Ok(outputs) => ("ok".to_string(), outputs, String::new()),
                    Err(tail) => ("error".to_string(), Vec::new(), tail_text(&tail, 8192)),
                };
                let out_count = outputs.len();
                let out_bytes: u64 = outputs.iter().map(|o| o.size).sum();
                shared.actions_served.fetch_add(1, Ordering::Relaxed);
                shared.bytes_out.fetch_add(out_bytes, Ordering::Relaxed);
                let was_cancelled = shared
                    .cancelled
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .contains(&action.id);
                if was_cancelled {
                    shared.release_slot();
                    return;
                }
                let result = Frame::Result {
                    action_id: action.id,
                    status: status.clone(),
                    outputs,
                    duration_ms,
                    stderr_tail,
                };
                let sent = write_frame(&mut stream, &result, &[]).is_ok();
                shared.release_slot();
                if status == "ok" {
                    eprintln!(
                        "[{}] action {} done in {:.1}s ({} in, {} out)",
                        time_of_day(),
                        action.id,
                        duration_ms as f64 / 1000.0,
                        in_count,
                        out_count
                    );
                } else {
                    eprintln!(
                        "[{}] action {} failed in {:.1}s ({} in, {} out)",
                        time_of_day(),
                        action.id,
                        duration_ms as f64 / 1000.0,
                        in_count,
                        out_count
                    );
                }
                if !sent {
                    return;
                }
            }
            Frame::Cancel { action_id } => {
                shared
                    .cancelled
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .insert(action_id);
                eprintln!(
                    "[{}] cancel action {} recorded (best effort)",
                    time_of_day(),
                    action_id
                );
            }
            Frame::Ping => {
                let (cache_chunks, cache_bytes) = shared.cas.stats();
                let pong = Frame::Pong {
                    // Backpressure: report no free slots under pressure.
                    slots_free: if under_ram_pressure() {
                        0
                    } else {
                        shared.slots_free()
                    },
                    ram_free_mb: free_ram_mb(),
                    reserved_ram_mb: 0,
                    max_action_ram_mb: free_ram_mb(),
                    cache_bytes,
                    cache_chunks,
                };
                if write_frame(&mut stream, &pong, &[]).is_err() {
                    return;
                }
            }
            Frame::HelloAck { .. }
            | Frame::HaveAck { .. }
            | Frame::PutAck { .. }
            | Frame::GetAck { .. }
            | Frame::RunAck { .. }
            | Frame::Result { .. }
            | Frame::Pong { .. }
            | Frame::Error { .. } => {
                let err = Frame::Error {
                    message: "unexpected frame".to_string(),
                };
                if write_frame(&mut stream, &err, &[]).is_err() {
                    return;
                }
            }
        }
    }
}

fn make_tls_config() -> Result<(Arc<rustls::ServerConfig>, String), String> {
    let mut params = rcgen::CertificateParams::new(vec![
        "localhost".to_string(),
        "127.0.0.1".to_string(),
        "::1".to_string(),
    ])
    .map_err(|e| format!("cannot build mesh certificate: {e}"))?;
    params
        .distinguished_name
        .push(rcgen::DnType::CommonName, "rnx mesh node");
    params.is_ca = rcgen::IsCa::Ca(rcgen::BasicConstraints::Unconstrained);
    let key = rcgen::KeyPair::generate().map_err(|e| format!("cannot generate mesh key: {e}"))?;
    let cert = params
        .self_signed(&key)
        .map_err(|e| format!("cannot sign mesh certificate: {e}"))?;
    let der = cert.der().to_vec();
    let fingerprint = sha256_hex(&der);
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let config = rustls::ServerConfig::builder_with_provider(provider)
        .with_protocol_versions(rustls::ALL_VERSIONS)
        .map_err(|e| format!("cannot build mesh TLS config: {e}"))?
        .with_no_client_auth()
        .with_single_cert(
            vec![rustls::pki_types::CertificateDer::from(der)],
            rustls::pki_types::PrivatePkcs8KeyDer::from(key.serialize_der()).into(),
        )
        .map_err(|e| format!("cannot load mesh certificate: {e}"))?;
    Ok((Arc::new(config), fingerprint))
}

fn sweep_disk_idle(root: &std::path::Path, idle_ttl_secs: u64) {
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let Ok(read) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in read.flatten() {
            let path = entry.path();
            if path.is_dir() {
                stack.push(path);
            } else if let Ok(meta) = entry.metadata() {
                let idle = meta
                    .modified()
                    .ok()
                    .and_then(|t| t.elapsed().ok())
                    .is_some_and(|d| d.as_secs() >= idle_ttl_secs);
                if idle {
                    let _ = std::fs::remove_file(&path);
                }
            }
        }
    }
}

fn run_probe(opts: &NodeOptions) {
    let targets: Vec<SocketAddr> = match &opts.discovery_addr {
        Some(text) => match resolve_socket_addr(text) {
            Ok(addr) => vec![addr],
            Err(e) => {
                eprintln!("error: {e}");
                std::process::exit(2);
            }
        },
        None => vec![mesh_disc::broadcast_target()],
    };
    let started = Instant::now();
    let seen = mesh_disc::collect_seen(Duration::from_millis(opts.timeout_ms), &targets);
    let elapsed_ms = started.elapsed().as_millis();
    let local = local_toolchain_digest();
    if opts.json {
        let nodes: Vec<serde_json::Value> = seen
            .iter()
            .map(|node| {
                let mut value = serde_json::to_value(&node.beacon).unwrap_or(serde_json::Value::Null);
                if let serde_json::Value::Object(map) = &mut value {
                    map.insert(
                        "address".to_string(),
                        serde_json::Value::String(
                            node.addr
                                .map(|a| a.ip().to_string())
                                .unwrap_or_default(),
                        ),
                    );
                    map.insert(
                        "seen_age_ms".to_string(),
                        serde_json::Value::Number(
                            now_ms().saturating_sub(node.last_seen_ms).into(),
                        ),
                    );
                    map.insert(
                        "toolchain_match".to_string(),
                        serde_json::Value::Bool(node.beacon.toolchain_digest == local),
                    );
                }
                value
            })
            .collect();
        let doc = serde_json::json!({ "schema": 1, "nodes": nodes });
        println!(
            "{}",
            serde_json::to_string_pretty(&doc).unwrap_or_else(|_| "{}".to_string())
        );
    } else {
        println!("NODE ADDRESS PORT TOOLCHAIN SLOTS RAM-FREE SEEN-AGE");
        let now = now_ms();
        for node in &seen {
            let toolchain = if node.beacon.toolchain_digest == local {
                "match"
            } else {
                "mismatch"
            };
            let address = node
                .addr
                .map(|a| a.ip().to_string())
                .unwrap_or_else(|| "-".to_string());
            let age = now.saturating_sub(node.last_seen_ms);
            println!(
                "{} {} {} {} {}/{} {}mb {}ms",
                node.beacon.name,
                address,
                node.beacon.tcp_port,
                toolchain,
                node.beacon.slots_free,
                node.beacon.slots_total,
                node.beacon.ram_free_mb,
                age
            );
        }
    }
    let count = seen.len();
    eprintln!(
        "{} {} \u{00b7} probe took {}ms",
        count,
        if count == 1 { "node" } else { "nodes" },
        elapsed_ms
    );
}

fn run_daemon(opts: &NodeOptions) {
    install_signal_handlers();

    let slots_total = match opts.slots {
        Some(0) => {
            eprintln!("error: --slots must be at least 1");
            std::process::exit(2);
        }
        Some(n) => n.clamp(1, 8),
        None => {
            let cpus = std::thread::available_parallelism()
                .map(|n| n.get() as u32)
                .unwrap_or(4);
            (cpus / 2).clamp(1, 8)
        }
    };
    let name = opts
        .name
        .clone()
        .filter(|n| !n.trim().is_empty())
        .unwrap_or_else(hostname);

    let storage_dir = if opts.storage == "disk" {
        let dir = opts.storage_dir.clone().unwrap_or_else(default_storage_dir);
        if let Err(e) = std::fs::create_dir_all(&dir) {
            eprintln!("error: cannot create storage dir `{}`: {e}", dir.display());
            std::process::exit(1);
        }
        Some(dir)
    } else {
        None
    };
    let cas: Arc<dyn ChunkStore> = if opts.storage == "disk" {
        Arc::new(DiskCas::new(storage_dir.clone().expect("disk storage dir")))
    } else {
        let budget = opts
            .ram_limit_mb
            .map(|mb| mb.saturating_mul(1024 * 1024))
            .unwrap_or_else(default_ram_budget_bytes);
        Arc::new(RamCas::new(budget))
    };

    let listener = match TcpListener::bind(&opts.listen) {
        Ok(listener) => listener,
        Err(e) => {
            eprintln!("error: cannot bind `{}`: {e}", opts.listen);
            std::process::exit(1);
        }
    };
    let tcp_addr = listener.local_addr().unwrap_or_else(|_| SocketAddr::from(([0, 0, 0, 0], 0)));
    let (tls_config, cert_fp) = if opts.insecure {
        (None, String::new())
    } else {
        match make_tls_config() {
            Ok((config, fp)) => (Some(config), fp),
            Err(e) => {
                eprintln!("error: {e}");
                std::process::exit(1);
            }
        }
    };

    let toolchain_digest = local_toolchain_digest();
    let shared = Arc::new(Shared {
        node_id: generate_node_id(),
        name: name.clone(),
        tcp_port: tcp_addr.port(),
        cert_fp,
        toolchain_digest: toolchain_digest.clone(),
        host_triple: local_host_triple(),
        target_triples: local_target_triples(),
        slots_total,
        slots_in_use: AtomicU32::new(0),
        storage_kind: opts.storage.clone(),
        cas: cas.clone(),
        token: opts.token.clone().filter(|t| !t.is_empty()),
        actions_served: AtomicU64::new(0),
        bytes_in: AtomicU64::new(0),
        bytes_out: AtomicU64::new(0),
        cancelled: Mutex::new(BTreeSet::new()),
    });

    let (udp_socket, udp_addr) = {
        let wanted = match &opts.discovery_addr {
            Some(text) => match resolve_socket_addr(text) {
                Ok(addr) => addr,
                Err(e) => {
                    eprintln!("error: {e}");
                    std::process::exit(2);
                }
            },
            None => SocketAddr::from(([0, 0, 0, 0], DISCOVERY_PORT)),
        };
        match mesh_disc::bind_discovery(wanted) {
            Ok(socket) => {
                let addr = socket.local_addr().unwrap_or(wanted);
                (socket, addr)
            }
            Err(e) => {
                if opts.discovery_addr.is_some() {
                    eprintln!("error: cannot bind UDP discovery `{wanted}`: {e}");
                    std::process::exit(1);
                }
                eprintln!(
                    "mesh node {name} discovery port {DISCOVERY_PORT} unavailable ({e}); using an ephemeral UDP port"
                );
                match UdpSocket::bind("0.0.0.0:0") {
                    Ok(socket) => {
                        let addr = socket.local_addr().unwrap_or(wanted);
                        (socket, addr)
                    }
                    Err(e2) => {
                        eprintln!("error: cannot bind UDP discovery socket: {e2}");
                        std::process::exit(1);
                    }
                }
            }
        }
    };
    udp_socket.set_broadcast(true).ok();

    eprintln!(
        "mesh node {name} listening on {tcp_addr} ({}, {} storage, {} slots)",
        if opts.insecure { "plaintext" } else { "tls" },
        opts.storage,
        slots_total
    );
    eprintln!("mesh node {name} udp discovery on {udp_addr}");
    eprintln!("mesh node {name} toolchain {toolchain_digest}");
    if shared.token.is_some() {
        eprintln!("mesh node {name} token authentication enabled");
    }

    let beacon_targets: Vec<SocketAddr> = {
        let mut targets = vec![SocketAddr::from(([255, 255, 255, 255], udp_addr.port()))];
        // Broadcast may not loop back to a local collector on this host.
        targets.push(SocketAddr::from(([127, 0, 0, 1], udp_addr.port())));
        if let Some(directed) = &opts.discovery_addr {
            if let Ok(addr) = resolve_socket_addr(directed) {
                if !targets.contains(&addr) {
                    targets.push(addr);
                }
            }
        }
        targets
    };

    {
        let beacon_shared = shared.clone();
        let beacon_socket = udp_socket.try_clone();
        let targets = beacon_targets.clone();
        std::thread::spawn(move || {
            let Ok(socket) = beacon_socket else { return };
            loop {
                if SHUTDOWN.load(Ordering::SeqCst) {
                    break;
                }
                let beacon = beacon_shared.make_beacon();
                if let Ok(bytes) = serde_json::to_vec(&beacon) {
                    for target in &targets {
                        let _ = socket.send_to(&bytes, *target);
                    }
                }
                let jitter_ms = (now_ms() % 300) as i64 - 150;
                let sleep_ms = (700 + jitter_ms).max(100) as u64;
                std::thread::sleep(Duration::from_millis(sleep_ms));
            }
        });
    }

    {
        let responder_shared = shared.clone();
        let responder_socket = udp_socket.try_clone();
        std::thread::spawn(move || {
            let Ok(socket) = responder_socket else { return };
            socket.set_read_timeout(Some(Duration::from_millis(300))).ok();
            let mut buf = [0u8; 65536];
            loop {
                if SHUTDOWN.load(Ordering::SeqCst) {
                    break;
                }
                match socket.recv_from(&mut buf) {
                    Ok((n, src)) => {
                        if mesh_disc::parse_probe_query(&buf[..n]).is_some() {
                            let beacon = responder_shared.make_beacon();
                            if let Ok(bytes) = serde_json::to_vec(&beacon) {
                                let _ = socket.send_to(&bytes, src);
                            }
                        }
                    }
                    Err(e)
                        if e.kind() == io::ErrorKind::WouldBlock
                            || e.kind() == io::ErrorKind::TimedOut => {}
                    Err(_) => {
                        if SHUTDOWN.load(Ordering::SeqCst) {
                            break;
                        }
                    }
                }
            }
        });
    }

    {
        let prune_cas = cas.clone();
        let disk_dir = storage_dir.clone();
        let idle_ttl = opts.idle_ttl_secs;
        std::thread::spawn(move || {
            let interval = (idle_ttl / 2).clamp(5, 60);
            loop {
                let mut slept = 0u64;
                while slept < interval {
                    if SHUTDOWN.load(Ordering::SeqCst) {
                        return;
                    }
                    std::thread::sleep(Duration::from_secs(1));
                    slept += 1;
                }
                prune_cas.prune(now_secs());
                if let Some(dir) = &disk_dir {
                    sweep_disk_idle(dir, idle_ttl);
                }
            }
        });
    }

    if let Err(e) = listener.set_nonblocking(true) {
        eprintln!("error: cannot set listener nonblocking: {e}");
        std::process::exit(1);
    }
    loop {
        if SHUTDOWN.load(Ordering::SeqCst) {
            break;
        }
        match listener.accept() {
            Ok((sock, _peer)) => {
                let conn_shared = shared.clone();
                let config = tls_config.clone();
                std::thread::spawn(move || {
                    let stream: Box<dyn ReadWrite> = if let Some(config) = config {
                        match rustls::ServerConnection::new(config) {
                            Ok(conn) => Box::new(TlsOwned { conn, sock }),
                            Err(_) => return,
                        }
                    } else {
                        Box::new(sock)
                    };
                    handle_conn(stream, conn_shared);
                });
            }
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                std::thread::sleep(Duration::from_millis(100));
            }
            Err(e) => {
                eprintln!("mesh node {name} accept error: {e}");
                std::thread::sleep(Duration::from_millis(100));
            }
        }
    }

    let scratch = std::env::temp_dir().join(format!("rnx-mesh-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&scratch);

    let (cache_chunks, cache_bytes) = cas.stats();
    eprintln!(
        "[{}] shutdown: {} actions served, {} bytes in, {} bytes out",
        time_of_day(),
        shared.actions_served.load(Ordering::Relaxed),
        shared.bytes_in.load(Ordering::Relaxed),
        shared.bytes_out.load(Ordering::Relaxed)
    );
    if let Some(dir) = &storage_dir {
        eprintln!(
            "cache retained {} ({} chunks, {} bytes, disk storage)",
            dir.display(),
            cache_chunks,
            cache_bytes
        );
    } else {
        eprintln!("scratch wiped \u{00b7} cache discarded (ram storage)");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use cli::mesh_proto::sysroot_pack_key;

    #[cfg(unix)]
    #[test]
    fn daemon_answers_pack_have_put_get() {
        use std::os::unix::net::UnixStream;

        let shared = Arc::new(Shared {
            node_id: "test-node".to_string(),
            name: "test".to_string(),
            tcp_port: 0,
            cert_fp: String::new(),
            toolchain_digest: "tc".to_string(),
            host_triple: local_host_triple(),
            target_triples: vec![local_host_triple()],
            slots_total: 1,
            slots_in_use: AtomicU32::new(0),
            storage_kind: "ram".to_string(),
            cas: Arc::new(RamCas::new(1024 * 1024)),
            token: None,
            actions_served: AtomicU64::new(0),
            bytes_in: AtomicU64::new(0),
            bytes_out: AtomicU64::new(0),
            cancelled: Mutex::new(BTreeSet::new()),
        });
        let (mut client, server) = UnixStream::pair().unwrap();
        let server_handle = std::thread::spawn(move || {
            handle_conn(Box::new(server), shared);
        });

        let exchange = |client: &mut UnixStream, frame: &Frame, payload: &[u8]| {
            write_frame(client, frame, payload).unwrap();
            read_frame(client).unwrap()
        };

        let (frame, _) = exchange(&mut client, &Frame::Hello { token: None }, &[]);
        assert!(matches!(frame, Frame::HelloAck { .. }), "{frame:?}");

        let key = sysroot_pack_key("x86_64-unknown-linux-musl", &"ab".repeat(32));
        let (frame, _) = exchange(
            &mut client,
            &Frame::Have {
                digests: vec![key.clone()],
            },
            &[],
        );
        match frame {
            Frame::HaveAck { missing } => assert_eq!(missing, vec![key.clone()]),
            other => panic!("expected HaveAck, got {other:?}"),
        }

        let manifest = br#"{"format":1,"target":"x86_64-unknown-linux-musl"}"#;
        let (frame, _) = exchange(
            &mut client,
            &Frame::Put {
                digest: key.clone(),
            },
            manifest,
        );
        match frame {
            Frame::PutAck { ok, error } => {
                assert!(ok, "pack put refused: {error:?}");
            }
            other => panic!("expected PutAck, got {other:?}"),
        }

        let (frame, _) = exchange(
            &mut client,
            &Frame::Have {
                digests: vec![key.clone()],
            },
            &[],
        );
        match frame {
            Frame::HaveAck { missing } => assert!(missing.is_empty(), "{missing:?}"),
            other => panic!("expected HaveAck, got {other:?}"),
        }

        let (frame, payload) = exchange(
            &mut client,
            &Frame::Get {
                digest: key.clone(),
            },
            &[],
        );
        match frame {
            Frame::GetAck { digest } => assert_eq!(digest, key),
            other => panic!("expected GetAck, got {other:?}"),
        }
        assert_eq!(payload, manifest);

        drop(client);
        let _ = server_handle.join();
    }
}

pub fn run_node(opts: NodeOptions) {
    if opts.probe {
        run_probe(&opts);
        return;
    }
    if opts.json {
        eprintln!("error: --json needs --probe");
        std::process::exit(2);
    }
    if opts.insecure {
        eprintln!(
            "mesh node warning: --insecure serves plaintext TCP; build inputs and outputs travel unencrypted"
        );
    }
    run_daemon(&opts);
}
