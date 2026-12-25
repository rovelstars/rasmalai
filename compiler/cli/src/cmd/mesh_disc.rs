use cli::mesh_proto::{Beacon, ProbeQuery, DISCOVERY_PORT, PROTO_VERSION};
use std::collections::BTreeMap;
use std::io;
use std::net::{SocketAddr, UdpSocket};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

pub fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

pub fn now_secs() -> u64 {
    now_ms() / 1000
}

pub fn broadcast_target() -> SocketAddr {
    SocketAddr::from(([255, 255, 255, 255], DISCOVERY_PORT))
}

pub fn loopback_target() -> SocketAddr {
    SocketAddr::from(([127, 0, 0, 1], DISCOVERY_PORT))
}

pub fn probe_targets(targets: &[SocketAddr]) -> Vec<SocketAddr> {
    let base: Vec<SocketAddr> = if targets.is_empty() {
        vec![broadcast_target()]
    } else {
        targets.to_vec()
    };
    let mut out: Vec<SocketAddr> = Vec::new();
    for target in &base {
        if !out.contains(target) {
            out.push(*target);
        }
    }
    // Broadcast does not reliably loop back to a local listener on every
    // host, so also unicast the probe to loopback on each target port.
    for target in &base {
        let loopback = SocketAddr::from(([127, 0, 0, 1], target.port()));
        if !out.contains(&loopback) {
            out.push(loopback);
        }
    }
    out
}

#[derive(Debug, Clone)]
pub struct SeenNode {
    pub beacon: Beacon,
    pub addr: Option<SocketAddr>,
    pub last_seen_ms: u64,
    pub strikes: u32,
}

#[derive(Debug, Clone)]
pub struct NodeCache {
    ttl: Duration,
    max_strikes: u32,
    entries: BTreeMap<String, SeenNode>,
}

impl Default for NodeCache {
    fn default() -> Self {
        NodeCache::new(Duration::from_secs(10), 3)
    }
}

impl NodeCache {
    pub fn new(ttl: Duration, max_strikes: u32) -> Self {
        NodeCache {
            ttl,
            max_strikes: max_strikes.max(1),
            entries: BTreeMap::new(),
        }
    }

    pub fn ttl(&self) -> Duration {
        self.ttl
    }

    pub fn max_strikes(&self) -> u32 {
        self.max_strikes
    }

    pub fn observe(&mut self, beacon: Beacon) {
        self.observe_at(beacon, None, now_ms());
    }

    pub fn observe_at(&mut self, beacon: Beacon, addr: Option<SocketAddr>, seen_ms: u64) {
        let id = beacon.node_id.clone();
        self.entries.insert(
            id,
            SeenNode {
                beacon,
                addr,
                last_seen_ms: seen_ms,
                strikes: 0,
            },
        );
    }

    pub fn strike(&mut self, node_id: &str) -> bool {
        self.strike_at(node_id, now_ms())
    }

    pub fn strike_at(&mut self, node_id: &str, now: u64) -> bool {
        let Some(entry) = self.entries.get_mut(node_id) else {
            return false;
        };
        entry.strikes += 1;
        let exhausted = entry.strikes >= self.max_strikes;
        if exhausted {
            self.entries.remove(node_id);
            return false;
        }
        let _ = now;
        true
    }

    pub fn prune(&mut self) -> usize {
        self.prune_at(now_ms())
    }

    pub fn prune_at(&mut self, now: u64) -> usize {
        let ttl_ms = self.ttl.as_millis() as u64;
        let before = self.entries.len();
        self.entries
            .retain(|_, e| now.saturating_sub(e.last_seen_ms) <= ttl_ms && e.strikes < self.max_strikes);
        before - self.entries.len()
    }

    pub fn get(&self, node_id: &str) -> Option<&SeenNode> {
        self.entries.get(node_id)
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn eligible(&self) -> Vec<Beacon> {
        self.eligible_at(now_ms())
    }

    pub fn eligible_at(&self, now: u64) -> Vec<Beacon> {
        let ttl_ms = self.ttl.as_millis() as u64;
        self.entries
            .values()
            .filter(|e| now.saturating_sub(e.last_seen_ms) <= ttl_ms && e.strikes < self.max_strikes)
            .map(|e| e.beacon.clone())
            .collect()
    }

    pub fn snapshot(&self) -> Vec<SeenNode> {
        self.snapshot_at(now_ms())
    }

    pub fn snapshot_at(&self, now: u64) -> Vec<SeenNode> {
        let ttl_ms = self.ttl.as_millis() as u64;
        self.entries
            .values()
            .filter(|e| now.saturating_sub(e.last_seen_ms) <= ttl_ms && e.strikes < self.max_strikes)
            .cloned()
            .collect()
    }
}

pub fn parse_beacon(bytes: &[u8]) -> Option<Beacon> {
    let beacon: Beacon = serde_json::from_slice(bytes).ok()?;
    if beacon.proto != PROTO_VERSION {
        return None;
    }
    Some(beacon)
}

pub fn parse_probe_query(bytes: &[u8]) -> Option<ProbeQuery> {
    let query: ProbeQuery = serde_json::from_slice(bytes).ok()?;
    if query.probe != PROTO_VERSION {
        return None;
    }
    Some(query)
}

pub fn probe_nonce() -> String {
    use std::hash::{BuildHasher, Hasher};
    let mut hasher = std::collections::hash_map::RandomState::new().build_hasher();
    hasher.write_u64(now_ms() ^ ((std::process::id() as u64) << 32));
    let seed = hasher.finish();
    let mut state = seed.wrapping_add(0x9e37_79b9_7f4a_7c15);
    let mut out = String::with_capacity(32);
    for _ in 0..16 {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        out.push_str(&format!("{:02x}", (state >> 56) as u8));
    }
    out
}

#[cfg(unix)]
fn bind_udp_reuse(addr: SocketAddr) -> io::Result<UdpSocket> {
    use std::os::unix::io::FromRawFd;
    let socket_addr = match addr.ip() {
        std::net::IpAddr::V4(ip) => std::net::SocketAddrV4::new(ip, addr.port()),
        std::net::IpAddr::V6(_) => return UdpSocket::bind(addr),
    };
    let fd = unsafe { libc::socket(libc::AF_INET, libc::SOCK_DGRAM, 0) };
    if fd < 0 {
        return Err(io::Error::last_os_error());
    }
    let yes: libc::c_int = 1;
    for opt in [libc::SO_REUSEADDR, libc::SO_BROADCAST] {
        let rc = unsafe {
            libc::setsockopt(
                fd,
                libc::SOL_SOCKET,
                opt,
                &yes as *const libc::c_int as *const libc::c_void,
                std::mem::size_of::<libc::c_int>() as libc::socklen_t,
            )
        };
        if rc != 0 {
            let err = io::Error::last_os_error();
            unsafe { libc::close(fd) };
            return Err(err);
        }
    }
    let mut storage: libc::sockaddr_in = unsafe { std::mem::zeroed() };
    storage.sin_family = libc::AF_INET as libc::sa_family_t;
    storage.sin_port = socket_addr.port().to_be();
    storage.sin_addr = libc::in_addr {
        s_addr: u32::from(*socket_addr.ip()).to_be(),
    };
    let rc = unsafe {
        libc::bind(
            fd,
            &storage as *const libc::sockaddr_in as *const libc::sockaddr,
            std::mem::size_of::<libc::sockaddr_in>() as libc::socklen_t,
        )
    };
    if rc != 0 {
        let err = io::Error::last_os_error();
        unsafe { libc::close(fd) };
        return Err(err);
    }
    Ok(unsafe { UdpSocket::from_raw_fd(fd) })
}

#[cfg(not(unix))]
fn bind_udp_reuse(addr: SocketAddr) -> io::Result<UdpSocket> {
    UdpSocket::bind(addr)
}

pub fn bind_discovery(addr: SocketAddr) -> io::Result<UdpSocket> {
    bind_udp_reuse(addr)
}

fn bind_collect_socket(targets: &[SocketAddr]) -> io::Result<UdpSocket> {
    let any_loopback = targets.iter().any(|t| t.ip().is_loopback());
    if any_loopback {
        let socket = UdpSocket::bind("0.0.0.0:0")?;
        socket.set_broadcast(true).ok();
        return Ok(socket);
    }
    if let Ok(socket) = bind_udp_reuse(SocketAddr::from(([0, 0, 0, 0], DISCOVERY_PORT))) {
        socket.set_broadcast(true).ok();
        return Ok(socket);
    }
    let socket = UdpSocket::bind("0.0.0.0:0")?;
    socket.set_broadcast(true).ok();
    Ok(socket)
}

pub fn send_probe_query(socket: &UdpSocket, targets: &[SocketAddr], nonce: &str) -> usize {
    let query = ProbeQuery {
        probe: PROTO_VERSION,
        nonce: nonce.to_string(),
    };
    let Ok(bytes) = serde_json::to_vec(&query) else {
        return 0;
    };
    let mut sent = 0;
    for target in targets {
        if socket.send_to(&bytes, target).is_ok() {
            sent += 1;
        }
    }
    sent
}

pub fn collect_seen(window: Duration, targets: &[SocketAddr]) -> Vec<SeenNode> {
    let effective: Vec<SocketAddr> = probe_targets(targets);
    let Ok(socket) = bind_collect_socket(&effective) else {
        return Vec::new();
    };
    let nonce = probe_nonce();
    send_probe_query(&socket, &effective, &nonce);
    let started = Instant::now();
    let resend_at = if window > Duration::from_millis(300) {
        Some(window / 2)
    } else {
        None
    };
    let mut resent = false;
    let mut by_id: BTreeMap<String, SeenNode> = BTreeMap::new();
    let mut buf = [0u8; 65536];
    loop {
        let elapsed = started.elapsed();
        if elapsed >= window {
            break;
        }
        if !resent && resend_at.is_some_and(|at| elapsed >= at) {
            send_probe_query(&socket, &effective, &nonce);
            resent = true;
        }
        let remaining = window - elapsed;
        socket.set_read_timeout(Some(remaining.min(Duration::from_millis(50)))).ok();
        match socket.recv_from(&mut buf) {
            Ok((n, src)) => {
                if let Some(beacon) = parse_beacon(&buf[..n]) {
                    let id = beacon.node_id.clone();
                    by_id.insert(
                        id,
                        SeenNode {
                            beacon,
                            addr: Some(src),
                            last_seen_ms: now_ms(),
                            strikes: 0,
                        },
                    );
                }
            }
            Err(e) if e.kind() == io::ErrorKind::WouldBlock || e.kind() == io::ErrorKind::TimedOut => {}
            Err(_) => break,
        }
    }
    by_id.into_values().collect()
}

pub fn collect_nodes(window: Duration) -> Vec<Beacon> {
    collect_seen(window, &[])
        .into_iter()
        .map(|seen| seen.beacon)
        .collect()
}

pub fn collect_nodes_to(window: Duration, targets: &[SocketAddr]) -> Vec<Beacon> {
    collect_seen(window, targets)
        .into_iter()
        .map(|seen| seen.beacon)
        .collect()
}

pub fn query_node(addr: SocketAddr, timeout: Duration) -> Option<SeenNode> {
    let targets = probe_targets(&[addr]);
    let socket = bind_collect_socket(&targets).ok()?;
    send_probe_query(&socket, &targets, &probe_nonce());
    let deadline = Instant::now() + timeout;
    let mut buf = [0u8; 65536];
    loop {
        let remaining = deadline.checked_duration_since(Instant::now())?;
        if remaining.is_zero() {
            return None;
        }
        socket.set_read_timeout(Some(remaining.min(Duration::from_millis(50)))).ok();
        match socket.recv_from(&mut buf) {
            Ok((n, src)) => {
                if let Some(beacon) = parse_beacon(&buf[..n]) {
                    return Some(SeenNode {
                        beacon,
                        addr: Some(src),
                        last_seen_ms: now_ms(),
                        strikes: 0,
                    });
                }
            }
            Err(e) if e.kind() == io::ErrorKind::WouldBlock || e.kind() == io::ErrorKind::TimedOut => {}
            Err(_) => return None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn beacon(id: &str, seen_ms: u64) -> Beacon {
        Beacon {
            proto: PROTO_VERSION,
            node_id: id.to_string(),
            name: id.to_string(),
            tcp_port: 9000,
            cert_fp: "fp".to_string(),
            toolchain_digest: "tc".to_string(),
            slots_total: 2,
            slots_free: 2,
            ram_free_mb: 0,
            reserved_ram_mb: 0,
            max_action_ram_mb: 0,
            cache_bytes: 0,
            cache_chunks: 0,
            host: "x86_64-unknown-linux-gnu".to_string(),
            targets: vec!["x86_64-unknown-linux-gnu".to_string()],
            storage: "ram".to_string(),
            ts_ms: seen_ms,
            hmac: None,
        }
    }

    #[test]
    fn probe_targets_always_include_loopback() {
        assert_eq!(
            probe_targets(&[]),
            vec![broadcast_target(), loopback_target()]
        );
        let directed = SocketAddr::from(([10, 0, 0, 5], 1234));
        assert_eq!(
            probe_targets(&[directed]),
            vec![directed, SocketAddr::from(([127, 0, 0, 1], 1234))]
        );
        let loopback = SocketAddr::from(([127, 0, 0, 1], 1234));
        assert_eq!(probe_targets(&[loopback]), vec![loopback]);
    }

    #[test]
    fn collect_seen_finds_local_node_via_loopback_unicast() {
        use std::sync::atomic::{AtomicBool, Ordering};
        use std::sync::Arc;

        let responder = bind_discovery(SocketAddr::from(([127, 0, 0, 1], 0))).unwrap();
        let port = responder.local_addr().unwrap().port();
        let stop = Arc::new(AtomicBool::new(false));
        let thread_stop = stop.clone();
        let handle = std::thread::spawn(move || {
            let socket = responder;
            socket.set_read_timeout(Some(Duration::from_millis(50))).ok();
            let payload = serde_json::to_vec(&beacon("loopback-node", now_ms())).unwrap();
            let mut buf = [0u8; 65536];
            while !thread_stop.load(Ordering::Relaxed) {
                match socket.recv_from(&mut buf) {
                    Ok((n, src)) => {
                        if parse_probe_query(&buf[..n]).is_some() {
                            let _ = socket.send_to(&payload, src);
                        }
                    }
                    Err(e)
                        if e.kind() == io::ErrorKind::WouldBlock
                            || e.kind() == io::ErrorKind::TimedOut => {}
                    Err(_) => break,
                }
            }
        });

        let broadcast_only = SocketAddr::from(([255, 255, 255, 255], port));
        let seen = collect_seen(Duration::from_millis(900), &[broadcast_only]);
        stop.store(true, Ordering::Relaxed);
        let _ = handle.join();
        assert!(
            seen.iter().any(|n| n.beacon.node_id == "loopback-node"),
            "loopback unicast should find the local node: {:?}",
            seen.iter().map(|n| &n.beacon.node_id).collect::<Vec<_>>()
        );
    }

    #[test]
    fn cache_observes_expires_and_strikes() {
        let mut cache = NodeCache::new(Duration::from_secs(10), 2);
        cache.observe_at(beacon("a", 1000), None, 1000);
        cache.observe_at(beacon("b", 1000), None, 1000);
        assert_eq!(cache.eligible_at(2000).len(), 2);
        assert_eq!(cache.eligible_at(20_000).len(), 0);
        assert!(cache.strike_at("a", 2000));
        assert!(!cache.strike_at("a", 2000));
        assert_eq!(cache.eligible_at(2000).len(), 1);
        assert_eq!(cache.eligible_at(2000)[0].node_id, "b");
        cache.observe_at(beacon("a", 3000), None, 3000);
        assert_eq!(cache.eligible_at(3000).len(), 2);
        assert_eq!(cache.prune_at(20_000), 2);
        assert!(cache.is_empty());
    }
}
