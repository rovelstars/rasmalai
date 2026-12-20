use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;

pub const PROTO_VERSION: u32 = 1;
pub const DISCOVERY_PORT: u16 = 49711;
pub const CHUNK_BYTES: usize = 1024 * 1024;
pub const MAX_FRAME_BYTES: u64 = 256 * 1024 * 1024;

pub fn sha256_hex(bytes: &[u8]) -> String {
    frontend::checksum::Sha256::hexdigest(bytes)
}

pub fn chunk_digests(data: &[u8]) -> Vec<String> {
    data.chunks(CHUNK_BYTES)
        .map(frontend::checksum::Sha256::hexdigest)
        .collect()
}

pub fn local_host_triple() -> String {
    linker::host_triple().0
}

// Toolchain identity for one target triple: compiler version, LLVM
// version, and the digest of the installed sysroot pack for that target
// ("nopack" when absent). Host-independent by design: any worker whose
// digest matches the coordinator's for the action's target can build
// the action, whatever the worker's own arch/OS is.
pub fn toolchain_digest_for(target_triple: &str) -> String {
    let pack = sysroot::store::Store::default_store()
        .current_digest(target_triple)
        .unwrap_or_else(|| "nopack".to_string());
    let fingerprint =
        option_env!("RNX_TOOLCHAIN_FINGERPRINT").unwrap_or(env!("CARGO_PKG_VERSION"));
    let parts: Vec<&[u8]> = vec![
        fingerprint.as_bytes(),
        llvm::LLVM_VERSION.as_bytes(),
        target_triple.as_bytes(),
        pack.as_bytes(),
    ];
    frontend::cache::fingerprint_hex(&parts)
}

pub fn local_toolchain_digest() -> String {
    toolchain_digest_for(&local_host_triple())
}

// Triples this machine can build for: installed sysroot packs plus the
// host triple (builtin runtime).
pub fn local_target_triples() -> Vec<String> {
    let store = sysroot::store::Store::default_store();
    let mut out: Vec<String> = store.list().iter().map(|i| i.triple.clone()).collect();
    let host = local_host_triple();
    if !out.contains(&host) {
        out.push(host);
    }
    out.sort();
    out.dedup();
    out
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FileInput {
    pub rel_path: String,
    pub digest: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Action {
    pub id: u64,
    pub toolchain_digest: String,
    pub target_triple: String,
    pub manifest: String,
    pub entry_rel: String,
    pub vendor_rel: Option<String>,
    pub target_pkg: String,
    pub files: Vec<FileInput>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OutputFile {
    pub rel_path: String,
    pub chunks: Vec<String>,
    pub size: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum Frame {
    Hello {
        token: Option<String>,
    },
    HelloAck {
        node_id: String,
        toolchain_digest: String,
        slots_total: u32,
        storage: String,
    },
    Have {
        digests: Vec<String>,
    },
    HaveAck {
        missing: Vec<String>,
    },
    Put {
        digest: String,
    },
    PutAck {
        ok: bool,
        error: Option<String>,
    },
    Get {
        digest: String,
    },
    GetAck {
        digest: String,
    },
    Run {
        action: Action,
    },
    RunAck {
        accepted: bool,
        reason: Option<String>,
    },
    Result {
        action_id: u64,
        status: String,
        outputs: Vec<OutputFile>,
        duration_ms: u64,
        stderr_tail: String,
    },
    Cancel {
        action_id: u64,
    },
    Ping,
    Pong {
        slots_free: u32,
        ram_free_mb: u64,
        cache_bytes: u64,
        cache_chunks: u64,
    },
    Error {
        message: String,
    },
}

pub fn write_frame<W: Write>(w: &mut W, frame: &Frame, payload: &[u8]) -> std::io::Result<()> {
    #[derive(Serialize)]
    struct Envelope<'a> {
        #[serde(flatten)]
        frame: &'a Frame,
        payload_len: usize,
    }
    let head = serde_json::to_vec(&Envelope {
        frame,
        payload_len: payload.len(),
    })
    .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e.to_string()))?;
    w.write_all(&(head.len() as u32).to_be_bytes())?;
    w.write_all(&head)?;
    w.write_all(payload)?;
    w.flush()
}

pub fn read_frame<R: Read>(r: &mut R) -> std::io::Result<(Frame, Vec<u8>)> {
    let mut len_buf = [0u8; 4];
    r.read_exact(&mut len_buf)?;
    let head_len = u32::from_be_bytes(len_buf) as usize;
    if head_len as u64 > MAX_FRAME_BYTES {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "mesh frame header too large",
        ));
    }
    let mut head = vec![0u8; head_len];
    r.read_exact(&mut head)?;
    #[derive(Deserialize)]
    struct Envelope {
        #[serde(flatten)]
        frame: Frame,
        payload_len: usize,
    }
    let env: Envelope = serde_json::from_slice(&head)
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e.to_string()))?;
    if env.payload_len as u64 > MAX_FRAME_BYTES {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "mesh frame payload too large",
        ));
    }
    let mut payload = vec![0u8; env.payload_len];
    r.read_exact(&mut payload)?;
    Ok((env.frame, payload))
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Beacon {
    pub proto: u32,
    pub node_id: String,
    pub name: String,
    pub tcp_port: u16,
    pub cert_fp: String,
    pub toolchain_digest: String,
    pub slots_total: u32,
    pub slots_free: u32,
    pub ram_free_mb: u64,
    pub cache_bytes: u64,
    pub cache_chunks: u64,
    #[serde(default)]
    pub host: String,
    #[serde(default)]
    pub targets: Vec<String>,
    pub storage: String,
    pub ts_ms: u64,
    pub hmac: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProbeQuery {
    pub probe: u32,
    pub nonce: String,
}

pub trait ChunkStore: Send + Sync {
    fn have(&self, digest: &str) -> bool;
    fn get(&self, digest: &str) -> Option<Vec<u8>>;
    fn put(&self, digest: &str, bytes: &[u8]) -> Result<(), String>;
    fn missing(&self, digests: &[String]) -> Vec<String> {
        digests
            .iter()
            .filter(|d| !self.have(d))
            .cloned()
            .collect()
    }
    fn stats(&self) -> (u64, u64);
    fn prune(&self, _now_secs: u64) {}
}

struct RamEntry {
    bytes: std::sync::Arc<Vec<u8>>,
    touched: u64,
}

pub struct RamCas {
    map: Mutex<BTreeMap<String, RamEntry>>,
    total_bytes: AtomicU64,
    budget_bytes: u64,
    seq: AtomicU64,
}

impl RamCas {
    pub fn new(budget_bytes: u64) -> Self {
        RamCas {
            map: Mutex::new(BTreeMap::new()),
            total_bytes: AtomicU64::new(0),
            budget_bytes,
            seq: AtomicU64::new(0),
        }
    }

    fn evict_locked(&self, map: &mut BTreeMap<String, RamEntry>) {
        while self.total_bytes.load(Ordering::Relaxed) > self.budget_bytes && !map.is_empty() {
            let mut oldest: Option<(&String, u64)> = None;
            for (k, e) in map.iter() {
                if oldest.is_none_or(|(_, t)| e.touched < t) {
                    oldest = Some((k, e.touched));
                }
            }
            let Some((key, _)) = oldest else { break };
            let key = key.clone();
            if let Some(e) = map.remove(&key) {
                self.total_bytes
                    .fetch_sub(e.bytes.len() as u64, Ordering::Relaxed);
            }
        }
    }
}

impl ChunkStore for RamCas {
    fn have(&self, digest: &str) -> bool {
        self.map
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .contains_key(digest)
    }

    fn get(&self, digest: &str) -> Option<Vec<u8>> {
        let seq = self.seq.fetch_add(1, Ordering::Relaxed);
        let mut map = self.map.lock().unwrap_or_else(|e| e.into_inner());
        let entry = map.get_mut(digest)?;
        entry.touched = seq;
        Some((*entry.bytes).clone())
    }

    fn put(&self, digest: &str, bytes: &[u8]) -> Result<(), String> {
        if sha256_hex(bytes) != digest {
            return Err(format!("chunk {digest} failed its integrity check"));
        }
        let seq = self.seq.fetch_add(1, Ordering::Relaxed);
        let mut map = self.map.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(old) = map.insert(
            digest.to_string(),
            RamEntry {
                bytes: std::sync::Arc::new(bytes.to_vec()),
                touched: seq,
            },
        ) {
            self.total_bytes
                .fetch_sub(old.bytes.len() as u64, Ordering::Relaxed);
        }
        self.total_bytes
            .fetch_add(bytes.len() as u64, Ordering::Relaxed);
        self.evict_locked(&mut map);
        Ok(())
    }

    fn stats(&self) -> (u64, u64) {
        let map = self.map.lock().unwrap_or_else(|e| e.into_inner());
        (map.len() as u64, self.total_bytes.load(Ordering::Relaxed))
    }

    fn prune(&self, _now_secs: u64) {
        let mut map = self.map.lock().unwrap_or_else(|e| e.into_inner());
        self.evict_locked(&mut map);
    }
}

pub struct DiskCas {
    root: PathBuf,
}

impl DiskCas {
    pub fn new(root: PathBuf) -> Self {
        DiskCas { root }
    }

    fn blob_path(&self, digest: &str) -> Option<PathBuf> {
        if digest.len() != 64 || !digest.bytes().all(|b| b.is_ascii_hexdigit()) {
            return None;
        }
        Some(
            self.root
                .join(&digest[..2])
                .join(digest.to_ascii_lowercase()),
        )
    }
}

impl ChunkStore for DiskCas {
    fn have(&self, digest: &str) -> bool {
        self.blob_path(digest).is_some_and(|p| p.is_file())
    }

    fn get(&self, digest: &str) -> Option<Vec<u8>> {
        let bytes = std::fs::read(self.blob_path(digest)?).ok()?;
        if sha256_hex(&bytes) != digest {
            return None;
        }
        Some(bytes)
    }

    fn put(&self, digest: &str, bytes: &[u8]) -> Result<(), String> {
        if sha256_hex(bytes) != digest {
            return Err(format!("chunk {digest} failed its integrity check"));
        }
        let path = self
            .blob_path(digest)
            .ok_or_else(|| format!("bad chunk digest `{digest}`"))?;
        if path.is_file() {
            return Ok(());
        }
        let parent = path.parent().expect("blob has parent");
        std::fs::create_dir_all(parent)
            .map_err(|e| format!("cannot create `{}`: {e}", parent.display()))?;
        let tmp = path.with_extension(format!("part-{}", std::process::id()));
        std::fs::write(&tmp, bytes)
            .map_err(|e| format!("cannot write `{}`: {e}", tmp.display()))?;
        std::fs::rename(&tmp, &path)
            .map_err(|e| format!("cannot store `{}`: {e}", path.display()))?;
        Ok(())
    }

    fn stats(&self) -> (u64, u64) {
        let mut chunks = 0u64;
        let mut bytes = 0u64;
        let mut stack = vec![self.root.clone()];
        while let Some(dir) = stack.pop() {
            let Ok(read) = std::fs::read_dir(&dir) else {
                continue;
            };
            for entry in read.flatten() {
                let path = entry.path();
                if path.is_dir() {
                    stack.push(path);
                } else if let Ok(meta) = entry.metadata() {
                    chunks += 1;
                    bytes += meta.len();
                }
            }
        }
        (chunks, bytes)
    }
}

pub fn free_ram_mb() -> u64 {
    #[cfg(target_os = "linux")]
    {
        if let Ok(text) = std::fs::read_to_string("/proc/meminfo") {
            for line in text.lines() {
                if let Some(rest) = line.strip_prefix("MemAvailable:") {
                    let kb: u64 = rest
                        .split_whitespace()
                        .next()
                        .and_then(|n| n.parse().ok())
                        .unwrap_or(0);
                    return kb / 1024;
                }
            }
        }
    }
    #[cfg(target_os = "macos")]
    {
        // vm_stat page size is typically 16384 on Apple silicon, 4096 on Intel.
        if let Ok(out) = std::process::Command::new("vm_stat").output() {
            let text = String::from_utf8_lossy(&out.stdout);
            let mut free_pages: u64 = 0;
            for line in text.lines() {
                if line.starts_with("Pages free") || line.starts_with("Pages speculative") {
                    let n = line
                        .trim_end_matches('.')
                        .rsplit(':')
                        .next()
                        .unwrap_or("")
                        .trim()
                        .parse::<u64>()
                        .unwrap_or(0);
                    free_pages += n;
                }
            }
            if free_pages > 0 {
                return free_pages * 16384 / 1024 / 1024;
            }
        }
    }
    0
}
