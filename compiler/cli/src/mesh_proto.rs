use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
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

pub const SYSROOT_PACK_KEY_PREFIX: &str = "sysroot-pack/";
pub const SYSROOT_PACK_MANIFEST_FORMAT: u32 = 1;
pub const MISSING_PACK_PREFIX: &str = "missing sysroot pack";

pub fn sysroot_pack_key(target_triple: &str, toolchain_digest: &str) -> String {
    format!("{SYSROOT_PACK_KEY_PREFIX}{target_triple}/{toolchain_digest}")
}

pub fn sysroot_pack_key_for(target_triple: &str) -> String {
    sysroot_pack_key(target_triple, &toolchain_digest_for(target_triple))
}

pub fn parse_sysroot_pack_key(key: &str) -> Option<(&str, &str)> {
    let rest = key.strip_prefix(SYSROOT_PACK_KEY_PREFIX)?;
    let (target, digest) = rest.split_once('/')?;
    if digest.contains('/')
        || target.is_empty()
        || !target
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
    {
        return None;
    }
    if digest.len() != 64 || !digest.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    Some((target, digest))
}

pub fn is_sysroot_pack_key(key: &str) -> bool {
    parse_sysroot_pack_key(key).is_some()
}

pub fn missing_pack_error(target_triple: &str, toolchain_digest: &str) -> String {
    let prefix: String = toolchain_digest.chars().take(16).collect();
    format!(
        "{MISSING_PACK_PREFIX} for target `{target_triple}`: no pack manifest at `{}` in the chunk store (toolchain {prefix})",
        sysroot_pack_key(target_triple, toolchain_digest)
    )
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SysrootPackFile {
    pub rel_path: String,
    pub size: u64,
    pub chunks: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SysrootPackManifest {
    pub format: u32,
    pub target: String,
    pub toolchain_digest: String,
    pub pack_digest: String,
    pub files: Vec<SysrootPackFile>,
}

#[derive(Debug, Clone)]
pub struct SysrootPackParts {
    pub key: String,
    pub manifest: Vec<u8>,
    pub chunks: Vec<(String, Vec<u8>)>,
}

pub fn sysroot_pack_parts(target_triple: &str) -> Result<SysrootPackParts, String> {
    let store = sysroot::store::Store::default_store();
    sysroot_pack_parts_from_store(
        &store,
        target_triple,
        &toolchain_digest_for(target_triple),
    )
}

pub fn sysroot_pack_parts_from_store(
    store: &sysroot::store::Store,
    target_triple: &str,
    toolchain_digest: &str,
) -> Result<SysrootPackParts, String> {
    let pack_digest = store
        .current_digest(target_triple)
        .ok_or_else(|| missing_pack_error(target_triple, toolchain_digest))?;
    let dir = store
        .path_for(target_triple, &pack_digest)
        .ok_or_else(|| missing_pack_error(target_triple, toolchain_digest))?;
    sysroot_pack_parts_from_dir(&dir, toolchain_digest)
}

pub fn sysroot_pack_parts_from_dir(
    source: &Path,
    toolchain_digest: &str,
) -> Result<SysrootPackParts, String> {
    let pack = sysroot::pack::Pack::load(source).map_err(|e| e.to_string())?;
    let target = pack.manifest.target.clone();
    let pack_digest = pack.manifest.integrity.digest.clone();
    let rel_files = sysroot::pack::pack_files(source).map_err(|e| e.to_string())?;
    let mut files = Vec::new();
    let mut chunks: Vec<(String, Vec<u8>)> = Vec::new();
    let mut seen: BTreeSet<String> = BTreeSet::new();
    for rel in rel_files {
        let bytes = std::fs::read(source.join(&rel))
            .map_err(|e| format!("cannot read pack file `{rel}`: {e}"))?;
        let digests = chunk_digests(&bytes);
        for (index, digest) in digests.iter().enumerate() {
            if seen.insert(digest.clone()) {
                let start = index * CHUNK_BYTES;
                let end = (start + CHUNK_BYTES).min(bytes.len());
                chunks.push((digest.clone(), bytes[start..end].to_vec()));
            }
        }
        files.push(SysrootPackFile {
            rel_path: rel,
            size: bytes.len() as u64,
            chunks: digests,
        });
    }
    let manifest = SysrootPackManifest {
        format: SYSROOT_PACK_MANIFEST_FORMAT,
        target: target.clone(),
        toolchain_digest: toolchain_digest.to_string(),
        pack_digest,
        files,
    };
    let manifest_bytes = serde_json::to_vec(&manifest)
        .map_err(|e| format!("cannot encode sysroot pack manifest: {e}"))?;
    Ok(SysrootPackParts {
        key: sysroot_pack_key(&target, toolchain_digest),
        manifest: manifest_bytes,
        chunks,
    })
}

pub fn seed_sysroot_pack(cas: &dyn ChunkStore, parts: &SysrootPackParts) -> Result<(), String> {
    for (digest, bytes) in &parts.chunks {
        cas.put(digest, bytes)?;
    }
    cas.put(&parts.key, &parts.manifest)
}

pub fn install_sysroot_pack(
    cas: &dyn ChunkStore,
    store: &sysroot::store::Store,
    target_triple: &str,
    toolchain_digest: &str,
) -> Result<sysroot::store::Installed, String> {
    let key = sysroot_pack_key(target_triple, toolchain_digest);
    let manifest_bytes = cas
        .get(&key)
        .ok_or_else(|| missing_pack_error(target_triple, toolchain_digest))?;
    let manifest: SysrootPackManifest = serde_json::from_slice(&manifest_bytes).map_err(|e| {
        format!("sysroot pack manifest `{key}` is corrupt: {e}")
    })?;
    if manifest.format != SYSROOT_PACK_MANIFEST_FORMAT {
        return Err(format!(
            "sysroot pack manifest `{key}` has unsupported format {}",
            manifest.format
        ));
    }
    if manifest.target != target_triple {
        return Err(format!(
            "sysroot pack manifest `{key}` is for target `{}` not `{target_triple}`",
            manifest.target
        ));
    }
    if manifest.toolchain_digest != toolchain_digest {
        return Err(format!(
            "sysroot pack manifest `{key}` toolchain digest does not match the requested pack"
        ));
    }
    if !sysroot::pack::is_digest(&manifest.pack_digest) {
        return Err(format!(
            "sysroot pack manifest `{key}` carries a bad pack digest `{}`",
            manifest.pack_digest
        ));
    }
    let stage = store.staging_dir().map_err(|e| e.to_string())?;
    if let Err(e) = materialize_pack_files(cas, &key, &stage, &manifest) {
        let _ = std::fs::remove_dir_all(&stage);
        return Err(e);
    }
    let installed = store.install_from_dir(&stage, Some(&manifest.pack_digest));
    let _ = std::fs::remove_dir_all(&stage);
    installed.map_err(|e| {
        format!("sysroot pack `{key}` failed verification on install: {e}")
    })
}

fn materialize_pack_files(
    cas: &dyn ChunkStore,
    key: &str,
    stage: &Path,
    manifest: &SysrootPackManifest,
) -> Result<(), String> {
    let mut seen_rels: BTreeSet<String> = BTreeSet::new();
    for file in &manifest.files {
        sysroot::pack::validate_rel_path(&file.rel_path)
            .map_err(|e| format!("sysroot pack file `{}`: {e}", file.rel_path))?;
        if !seen_rels.insert(file.rel_path.clone()) {
            return Err(format!(
                "sysroot pack `{key}` lists `{}` twice",
                file.rel_path
            ));
        }
        let mut bytes: Vec<u8> = Vec::new();
        for digest in &file.chunks {
            let chunk = cas.get(digest).ok_or_else(|| {
                format!(
                    "missing chunk {digest} for sysroot pack file `{}` (pack `{key}`)",
                    file.rel_path
                )
            })?;
            if sha256_hex(&chunk) != *digest {
                return Err(format!(
                    "chunk {digest} for sysroot pack file `{}` failed its integrity check",
                    file.rel_path
                ));
            }
            bytes.extend_from_slice(&chunk);
        }
        if bytes.len() as u64 != file.size {
            return Err(format!(
                "sysroot pack file `{}` reassembled to {} bytes, expected {}",
                file.rel_path,
                bytes.len(),
                file.size
            ));
        }
        let dest = stage.join(&file.rel_path);
        if let Some(parent) = dest.parent() {
            std::fs::create_dir_all(parent)
                .map_err(|e| format!("cannot create `{}`: {e}", parent.display()))?;
        }
        std::fs::write(&dest, &bytes)
            .map_err(|e| format!("cannot write `{}`: {e}", dest.display()))?;
    }
    Ok(())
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
        // Pack manifest keys are addresses, not content hashes; the manifest
        // is authenticated by the pack digest and toolchain check on install.
        if !is_sysroot_pack_key(digest) && sha256_hex(bytes) != digest {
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

    fn pack_path(&self, key: &str) -> Option<PathBuf> {
        let (target, digest) = parse_sysroot_pack_key(key)?;
        Some(
            self.root
                .join(SYSROOT_PACK_KEY_PREFIX.trim_end_matches('/'))
                .join(target)
                .join(digest),
        )
    }

    fn path_for(&self, digest: &str) -> Option<PathBuf> {
        if is_sysroot_pack_key(digest) {
            self.pack_path(digest)
        } else {
            self.blob_path(digest)
        }
    }
}

impl ChunkStore for DiskCas {
    fn have(&self, digest: &str) -> bool {
        self.path_for(digest).is_some_and(|p| p.is_file())
    }

    fn get(&self, digest: &str) -> Option<Vec<u8>> {
        let bytes = std::fs::read(self.path_for(digest)?).ok()?;
        if !is_sysroot_pack_key(digest) && sha256_hex(&bytes) != digest {
            return None;
        }
        Some(bytes)
    }

    fn put(&self, digest: &str, bytes: &[u8]) -> Result<(), String> {
        if !is_sysroot_pack_key(digest) && sha256_hex(bytes) != digest {
            return Err(format!("chunk {digest} failed its integrity check"));
        }
        let path = self
            .path_for(digest)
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    static SEQ: AtomicU64 = AtomicU64::new(0);

    fn scratch_dir(tag: &str) -> PathBuf {
        let seq = SEQ.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "rnx-mesh-proto-{tag}-{}-{seq}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn sysroot_pack_key_roundtrips_and_rejects_bad_shapes() {
        let digest = "ab".repeat(32);
        let key = sysroot_pack_key("aarch64-unknown-linux-gnu", &digest);
        assert_eq!(key, format!("sysroot-pack/aarch64-unknown-linux-gnu/{digest}"));
        assert!(is_sysroot_pack_key(&key));
        assert_eq!(
            parse_sysroot_pack_key(&key),
            Some(("aarch64-unknown-linux-gnu", digest.as_str()))
        );
        for bad in [
            "sysroot-pack/aarch64-unknown-linux-gnu/not-hex",
            "sysroot-pack/aarch64-unknown-linux-gnu/ab/cd",
            "sysroot-pack/../evil/ab",
            "sysroot-pack//ab",
            "other/aarch64-unknown-linux-gnu/ab",
        ] {
            let candidate = if bad.ends_with("/ab") && bad.starts_with("sysroot-pack/") {
                format!("{bad}{}", "c".repeat(62))
            } else {
                bad.to_string()
            };
            assert!(!is_sysroot_pack_key(&candidate), "{candidate}");
        }
        assert!(!is_sysroot_pack_key(&"ab".repeat(32)));
    }

    #[test]
    fn ram_cas_stores_pack_manifest_under_its_key() {
        let cas = RamCas::new(1024 * 1024);
        let key = sysroot_pack_key("x86_64-unknown-linux-musl", &"cd".repeat(32));
        let manifest = br#"{"format":1,"target":"x86_64-unknown-linux-musl"}"#;
        assert!(!cas.have(&key));
        cas.put(&key, manifest).expect("pack manifest put");
        assert!(cas.have(&key));
        assert_eq!(cas.missing(&[key.clone()]), Vec::<String>::new());
        assert_eq!(cas.get(&key).unwrap(), manifest);

        let bad = sha256_hex(b"different bytes");
        assert!(cas.put(&bad, b"chunk bytes").is_err());
    }

    #[test]
    fn disk_cas_stores_pack_manifest_under_its_key() {
        let root = scratch_dir("disk-pack");
        let cas = DiskCas::new(root.clone());
        let key = sysroot_pack_key("x86_64-unknown-linux-musl", &"ef".repeat(32));
        let manifest = br#"{"format":1}"#;
        assert!(!cas.have(&key));
        cas.put(&key, manifest).expect("pack manifest put");
        assert!(cas.have(&key));
        assert_eq!(cas.get(&key).unwrap(), manifest);
        let on_disk = root
            .join("sysroot-pack")
            .join("x86_64-unknown-linux-musl")
            .join("ef".repeat(32));
        assert_eq!(std::fs::read(&on_disk).unwrap(), manifest);

        let payload = b"regular chunk".to_vec();
        let digest = sha256_hex(&payload);
        cas.put(&digest, &payload).expect("chunk put");
        assert_eq!(cas.get(&digest).unwrap(), payload);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn missing_pack_error_names_target_key_and_toolchain() {
        let digest = "ab".repeat(32);
        let err = missing_pack_error("aarch64-unknown-linux-gnu", &digest);
        assert!(err.starts_with(MISSING_PACK_PREFIX), "{err}");
        assert!(err.contains("aarch64-unknown-linux-gnu"), "{err}");
        assert!(err.contains(&sysroot_pack_key("aarch64-unknown-linux-gnu", &digest)), "{err}");
    }
}
