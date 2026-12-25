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

// Wire payload for one test shard, carried in `Frame::Run` after `action`.
// Additive: `#[serde(default)]` lets new peers decode old Run heads, and
// serde_json ignores the unknown field on old peers, so no version bump.
// See REPORT-p2b1.md for the full design and compat verdicts.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TestJob {
    // = Action.id; also the action_id on the Result.
    pub job_id: u64,
    // i of N.
    pub shard_id: u32,
    // N.
    pub total_shards: u32,
    // "hash:0/4" or "range:0/4".
    pub partition: String,
    // Frozen source snapshot digest.
    pub snapshot_digest: String,
    // sha256 of the frozen membership ("file::name\n" lines, sorted).
    pub membership_digest: String,
    // "file::name", frozen (file, name) sorted order.
    pub membership: Vec<String>,
    // "file::name" tests pinned to this shard (serial runs).
    pub serial_pinned: Vec<String>,
    // "per-unit-tmp" or "per-shard-tmp".
    pub sandbox_policy: String,
    // e.g. "ci".
    pub profile: String,
    // Test filter substring; "" means all tests.
    pub filter: String,
    // Forwarded env keys, already sanitized (no RNX_MESH_TOKEN / LTO).
    pub env_allowlist: Vec<String>,
    // Absolute-on-worker per-shard TMPDIR (S301-safe, outside `target`).
    pub tmpdir_rel: String,
    // REQ-MESH-04 footprint; 0 means unsized. Absent on old jobs -> 0.
    #[serde(default)]
    pub est_ram_mb: u64,
    // REQ-MESH-04 footprint; 0 means unsized. Absent on old jobs -> 0.
    #[serde(default)]
    pub est_cpu_units: u32,
    // REQ-MESH-04 footprint; 0 means unsized. Absent on old jobs -> 0.
    #[serde(default)]
    pub est_cost_ms: u64,
}

/// P2a `membershipDigest` (shard.rnx): sort by (file, name, pkg),
/// serialize `"pkg\tfile\tname\n"` per member, sha256 hex. `membership`
/// entries are packed `"file::name"` (pkg is the action's target_pkg).
/// Golden cross-checks pin this against the pocket values.
pub fn membership_digest_pocket(pkg: &str, membership: &[String]) -> String {
    let mut parsed: Vec<(&str, &str)> = Vec::with_capacity(membership.len());
    for entry in membership {
        let Some((file, name)) = entry.split_once("::") else {
            continue;
        };
        parsed.push((file, name));
    }
    parsed.sort_by(|a, b| a.0.cmp(b.0).then_with(|| a.1.cmp(b.1)));
    let mut text = String::new();
    for (file, name) in parsed {
        text.push_str(pkg);
        text.push('\t');
        text.push_str(file);
        text.push('\t');
        text.push_str(name);
        text.push('\n');
    }
    sha256_hex(text.as_bytes())
}

/// `Result.status` tag for a shard completion (a String, so no enum break).
pub const SHARD_STATUS: &str = "shard";
// `OutputFile.rel_path` of the event-stream blob in a shard Result.
pub const SHARD_EVENTS_REL_PATH: &str = "shard-events";
// Placeholder RAM estimate when a shard has no history (matches shard.rnx).
pub const DEFAULT_EST_RAM_MB: u64 = 512;
// Placeholder per-test duration when a shard has no history (shard.rnx).
pub const DEFAULT_EST_TEST_MS: u64 = 100;

// Compact machine summary carried in `stderr_tail` for shard Results:
// "pass=<n> fail=<n> skip=<n> flaky=<n>". Build Results keep the human
// stderr tail instead.
pub fn shard_result_summary(passed: u32, failed: u32, skipped: u32, flaky: u32) -> String {
    format!("pass={passed} fail={failed} skip={skipped} flaky={flaky}")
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
        // Additive: omitted when None (build Runs stay byte-identical);
        // defaults to None when absent (old Run heads decode on new peers).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        test_job: Option<TestJob>,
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
        // Additive: 0 = unknown (old peers decode as 0, no limit).
        #[serde(default)]
        reserved_ram_mb: u64,
        // Additive: 0 = unknown (old peers decode as 0, no limit).
        #[serde(default)]
        max_action_ram_mb: u64,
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
    // Additive: 0 = unknown (old beacons decode as 0, no limit).
    #[serde(default)]
    pub reserved_ram_mb: u64,
    // Additive: 0 = unknown (old beacons decode as 0, no limit).
    #[serde(default)]
    pub max_action_ram_mb: u64,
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

    fn sample_action() -> Action {
        Action {
            id: 7,
            toolchain_digest: "ab".repeat(32),
            target_triple: "x86_64-unknown-linux-gnu".to_string(),
            manifest: "manifest.json".to_string(),
            entry_rel: "src/main.rnx".to_string(),
            vendor_rel: Some("vendor".to_string()),
            target_pkg: "app".to_string(),
            files: vec![FileInput {
                rel_path: "src/main.rnx".to_string(),
                digest: "cd".repeat(32),
            }],
        }
    }

    fn sample_test_job() -> TestJob {
        TestJob {
            job_id: 7,
            shard_id: 0,
            total_shards: 4,
            partition: "hash:0/4".to_string(),
            snapshot_digest: "11".repeat(32),
            membership_digest: "22".repeat(32),
            membership: vec![
                "tests/a.rnx::t1".to_string(),
                "tests/a.rnx::t2".to_string(),
                "tests/b.rnx::t1".to_string(),
            ],
            serial_pinned: vec!["tests/a.rnx::t1".to_string()],
            sandbox_policy: "per-unit-tmp".to_string(),
            profile: "ci".to_string(),
            filter: String::new(),
            env_allowlist: vec![
                "CARGO_TARGET_DIR".to_string(),
                "NO_COLOR".to_string(),
                "RNX_VENDOR_DIR".to_string(),
                "TMPDIR".to_string(),
            ],
            tmpdir_rel: "/home/aosp/distwork/tmp/mesh-0-1".to_string(),
            est_ram_mb: 512,
            est_cpu_units: 2,
            est_cost_ms: 300,
        }
    }

    #[test]
    fn run_with_test_job_encodes_golden_bytes() {
        let frame = Frame::Run {
            action: sample_action(),
            test_job: Some(sample_test_job()),
        };
        let text = serde_json::to_string(&frame).unwrap();
        assert_eq!(
            text,
            r#"{"op":"run","action":{"id":7,"toolchain_digest":"abababababababababababababababababababababababababababababababab","target_triple":"x86_64-unknown-linux-gnu","manifest":"manifest.json","entry_rel":"src/main.rnx","vendor_rel":"vendor","target_pkg":"app","files":[{"rel_path":"src/main.rnx","digest":"cdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcd"}]},"test_job":{"job_id":7,"shard_id":0,"total_shards":4,"partition":"hash:0/4","snapshot_digest":"1111111111111111111111111111111111111111111111111111111111111111","membership_digest":"2222222222222222222222222222222222222222222222222222222222222222","membership":["tests/a.rnx::t1","tests/a.rnx::t2","tests/b.rnx::t1"],"serial_pinned":["tests/a.rnx::t1"],"sandbox_policy":"per-unit-tmp","profile":"ci","filter":"","env_allowlist":["CARGO_TARGET_DIR","NO_COLOR","RNX_VENDOR_DIR","TMPDIR"],"tmpdir_rel":"/home/aosp/distwork/tmp/mesh-0-1","est_ram_mb":512,"est_cpu_units":2,"est_cost_ms":300}}"#,
            "test_job follows action, fields in declaration order"
        );
        let decoded: Frame = serde_json::from_str(&text).unwrap();
        match decoded {
            Frame::Run { action, test_job } => {
                assert_eq!(action.id, 7);
                let job = test_job.expect("test_job present");
                assert_eq!(job.job_id, action.id, "job_id = Action.id");
                assert_eq!(job.shard_id, 0);
                assert_eq!(job.total_shards, 4);
                assert_eq!(job.partition, "hash:0/4");
                assert_eq!(job.membership.len(), 3);
                assert_eq!(job.env_allowlist.len(), 4);
            }
            other => panic!("expected run, got {other:?}"),
        }
    }

    #[test]
    fn run_without_test_job_is_byte_identical_to_mesh1_golden() {
        let frame = Frame::Run {
            action: sample_action(),
            test_job: None,
        };
        // Mesh1 golden HEAD|run: no test_job key at all.
        assert_eq!(
            serde_json::to_string(&frame).unwrap(),
            r#"{"op":"run","action":{"id":7,"toolchain_digest":"abababababababababababababababababababababababababababababababab","target_triple":"x86_64-unknown-linux-gnu","manifest":"manifest.json","entry_rel":"src/main.rnx","vendor_rel":"vendor","target_pkg":"app","files":[{"rel_path":"src/main.rnx","digest":"cdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcd"}]}}"#,
        );
    }

    #[test]
    fn old_run_bytes_decode_with_new_code_as_no_test_job() {
        let old = r#"{"op":"run","action":{"id":7,"toolchain_digest":"abababababababababababababababababababababababababababababababab","target_triple":"x86_64-unknown-linux-gnu","manifest":"manifest.json","entry_rel":"src/main.rnx","vendor_rel":"vendor","target_pkg":"app","files":[{"rel_path":"src/main.rnx","digest":"cdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcd"}]}}"#;
        match serde_json::from_str::<Frame>(old).unwrap() {
            Frame::Run { test_job, .. } => assert!(test_job.is_none(), "serde default -> None"),
            other => panic!("expected run, got {other:?}"),
        }
    }

    #[test]
    fn old_peer_decodes_new_run_bytes_ignoring_test_job() {
        let frame = Frame::Run {
            action: sample_action(),
            test_job: Some(sample_test_job()),
        };
        let mut value: serde_json::Value =
            serde_json::from_str(&serde_json::to_string(&frame).unwrap()).unwrap();
        assert!(value.get("test_job").is_some(), "new bytes carry test_job");
        // serde_json ignores unknown fields by default (no deny_unknown_fields).
        value.as_object_mut().unwrap().remove("test_job");
        match serde_json::from_str::<Frame>(&serde_json::to_string(&value).unwrap()).unwrap() {
            Frame::Run { test_job, .. } => assert!(test_job.is_none()),
            other => panic!("expected run, got {other:?}"),
        }
    }

    #[test]
    fn shard_result_encodes_golden_bytes() {
        let frame = Frame::Result {
            action_id: 7,
            status: SHARD_STATUS.to_string(),
            outputs: vec![OutputFile {
                rel_path: SHARD_EVENTS_REL_PATH.to_string(),
                chunks: vec!["ab".repeat(32)],
                size: 4,
            }],
            duration_ms: 12,
            stderr_tail: shard_result_summary(2, 1, 0, 1),
        };
        assert_eq!(
            serde_json::to_string(&frame).unwrap(),
            r#"{"op":"result","action_id":7,"status":"shard","outputs":[{"rel_path":"shard-events","chunks":["abababababababababababababababababababababababababababababababab"],"size":4}],"duration_ms":12,"stderr_tail":"pass=2 fail=1 skip=0 flaky=1"}"#,
        );
        match serde_json::from_str::<Frame>(&serde_json::to_string(&frame).unwrap()).unwrap() {
            Frame::Result {
                status, outputs, ..
            } => {
                assert_eq!(status, "shard");
                assert_eq!(outputs.len(), 1);
                assert_eq!(outputs[0].rel_path, "shard-events");
            }
            other => panic!("expected result, got {other:?}"),
        }
    }

    #[test]
    fn shard_result_summary_format() {
        assert_eq!(
            shard_result_summary(2, 1, 0, 1),
            "pass=2 fail=1 skip=0 flaky=1"
        );
        assert_eq!(
            shard_result_summary(0, 0, 0, 0),
            "pass=0 fail=0 skip=0 flaky=0"
        );
        assert_eq!(DEFAULT_EST_RAM_MB, 512);
        assert_eq!(DEFAULT_EST_TEST_MS, 100);
    }
}
