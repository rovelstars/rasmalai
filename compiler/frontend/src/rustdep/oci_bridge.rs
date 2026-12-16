use crate::checksum::{hex_of, Sha256};
use crate::fetch::{parse_json, JsonValue};
use crate::oci;
use crate::rustdep::artifact::BridgeArtifact;
use crate::rustdep::bridge::{self, BridgeInputs, BridgeProfile, LtoMode};
use crate::rustdep::graph::RustGraph;
use crate::rustdep::build_layout;
use crate::rustdep::graph::{RustGraphRequest, BRIDGE_ABI_VERSION};
use diagnostics::{Code, Diagnostic};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

pub const KIND: &str = "binary";
pub const ROLE: &str = "rust-bridge";
pub const TITLE_STATIC: &str = "librnx_rust_bridge.a";
pub const TITLE_SHARED: &str = "librnx_rust_bridge.so";
pub const TITLE_WRAPPERS: &str = "wrappers.tar.gz";
pub const TITLE_METADATA: &str = "bridge.json";
pub const TITLES: [&str; 4] = [TITLE_STATIC, TITLE_SHARED, TITLE_WRAPPERS, TITLE_METADATA];
pub const METADATA_ANNOTATION: &str = "run.rasmalai.bridge-metadata";
pub const GENERATOR_NAME: &str = "rnx-bridge";
pub const UPSTREAM_NAME: &str = "rust-bridge";
const SCHEMA: u32 = 1;

fn bad(message: impl Into<String>) -> Diagnostic {
    Diagnostic::new(
        Code::E108,
        format!("rust bridge artifact: {}", message.into()),
    )
    .with_hint(
        "remove the pinned bridge artifact and rebuild locally with `rnx lock`, or publish a bridge whose metadata matches this project",
    )
}

fn json_string(value: &str) -> String {
    let mut out = String::with_capacity(value.len() + 2);
    out.push('"');
    for c in value.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

fn json_object(fields: &[(&str, String)]) -> String {
    let mut sorted: Vec<(&str, String)> = fields.to_vec();
    sorted.sort_by(|a, b| a.0.cmp(b.0));
    let body: Vec<String> = sorted
        .iter()
        .map(|(key, value)| format!("{}:{}", json_string(key), value))
        .collect();
    format!("{{{}}}", body.join(","))
}

fn json_array(items: &[String]) -> String {
    format!(
        "[{}]",
        items.iter().map(|item| json_string(item)).collect::<Vec<_>>().join(",")
    )
}

fn json_string_map(items: &BTreeMap<String, String>) -> String {
    let fields: Vec<(String, String)> = items
        .iter()
        .map(|(key, value)| (key.clone(), json_string(value)))
        .collect();
    let fields: Vec<(&str, String)> =
        fields.iter().map(|(k, v)| (k.as_str(), v.clone())).collect();
    json_object(&fields)
}

fn str_field<'a>(value: &'a JsonValue, key: &str) -> Result<&'a str, Diagnostic> {
    value
        .get(key)
        .and_then(JsonValue::as_str)
        .ok_or_else(|| bad(format!("bridge.json misses string field `{key}`")))
}

fn u32_field(value: &JsonValue, key: &str) -> Result<u32, Diagnostic> {
    value
        .get(key)
        .and_then(JsonValue::as_u64)
        .and_then(|n| u32::try_from(n).ok())
        .ok_or_else(|| bad(format!("bridge.json misses u32 field `{key}`")))
}

fn bool_field(value: &JsonValue, key: &str) -> Result<bool, Diagnostic> {
    value
        .get(key)
        .and_then(JsonValue::as_bool)
        .ok_or_else(|| bad(format!("bridge.json misses boolean field `{key}`")))
}

fn string_array(value: &JsonValue, key: &str) -> Result<Vec<String>, Diagnostic> {
    let items = value
        .get(key)
        .and_then(JsonValue::as_array)
        .ok_or_else(|| bad(format!("bridge.json misses array field `{key}`")))?;
    items
        .iter()
        .map(|item| {
            item.as_str()
                .map(str::to_string)
                .ok_or_else(|| bad(format!("bridge.json field `{key}` holds a non-string item")))
        })
        .collect()
}

fn string_map(value: &JsonValue, key: &str) -> Result<BTreeMap<String, String>, Diagnostic> {
    let obj = match value.get(key) {
        Some(JsonValue::Object(fields)) => fields,
        _ => return Err(bad(format!("bridge.json misses object field `{key}`"))),
    };
    let mut out = BTreeMap::new();
    for (name, item) in obj {
        let text = item.as_str().ok_or_else(|| {
            bad(format!("bridge.json field `{key}` entry `{name}` is not a string"))
        })?;
        out.insert(name.clone(), text.to_string());
    }
    Ok(out)
}

/// Hash of the request descriptors and the resolved Cargo lockfile. Descriptor
/// text is sorted so request order in the manifest never changes the identity.
pub fn bridge_upstream_digest(requests: &[RustGraphRequest], lock_digest: &str) -> String {
    let mut descriptors: Vec<String> = requests.iter().map(RustGraphRequest::descriptor).collect();
    descriptors.sort();
    let mut material = String::new();
    for descriptor in descriptors {
        material.push_str(&descriptor);
        material.push('\n');
    }
    material.push_str(lock_digest);
    material.push('\n');
    format!("{UPSTREAM_NAME}@sha256:{}", Sha256::hexdigest(material.as_bytes()))
}

/// Sorted, deterministic metadata for one canonical bridge.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BridgeMetadata {
    pub bridge_abi: u32,
    pub rnx_version: String,
    pub rustc_version: String,
    pub llvm_version: String,
    pub target: String,
    pub profile: String,
    pub lto: String,
    pub native_trace: bool,
    pub requests: Vec<String>,
    pub lock_digest: String,
    pub surface_digests: BTreeMap<String, String>,
    pub used_symbols: Vec<String>,
    pub native_libs: Vec<String>,
    pub layout_digest: String,
    pub upstream: String,
    pub layer_digests: BTreeMap<String, String>,
}

impl BridgeMetadata {
    pub fn canonical_bytes(&self) -> Vec<u8> {
        let mut requests = self.requests.clone();
        requests.sort();
        let mut used_symbols = self.used_symbols.clone();
        used_symbols.sort();
        let mut native_libs = self.native_libs.clone();
        native_libs.sort();
        json_object(&[
            ("schema", SCHEMA.to_string()),
            ("bridgeAbi", self.bridge_abi.to_string()),
            ("rnxVersion", json_string(&self.rnx_version)),
            ("rustcVersion", json_string(&self.rustc_version)),
            ("llvmVersion", json_string(&self.llvm_version)),
            ("target", json_string(&self.target)),
            ("profile", json_string(&self.profile)),
            ("lto", json_string(&self.lto)),
            ("nativeTrace", self.native_trace.to_string()),
            ("requests", json_array(&requests)),
            ("lockDigest", json_string(&self.lock_digest)),
            ("surfaceDigests", json_string_map(&self.surface_digests)),
            ("usedSymbols", json_array(&used_symbols)),
            ("nativeLibs", json_array(&native_libs)),
            ("layoutDigest", json_string(&self.layout_digest)),
            ("upstream", json_string(&self.upstream)),
            ("layerDigests", json_string_map(&self.layer_digests)),
        ])
        .into_bytes()
    }

    pub fn digest(&self) -> String {
        format!("sha256:{}", Sha256::hexdigest(&self.canonical_bytes()))
    }

    /// Target-independent identity of the inputs that produced every leg.
    /// This is what the index annotation compares across manifests.
    pub fn graph_digest(&self) -> String {
        let material = format!(
            "abi:{}\nrnx:{}\nrustc:{}\nllvm:{}\nupstream:{}\n",
            self.bridge_abi, self.rnx_version, self.rustc_version, self.llvm_version, self.upstream
        );
        format!("sha256:{}", Sha256::hexdigest(material.as_bytes()))
    }

    pub fn from_inputs(
        inputs: &BridgeInputs,
        lock_digest: &str,
        surface_digests: &BTreeMap<String, String>,
        layout_digest: &str,
        native_libs: &[String],
    ) -> Self {
        let mut requests: Vec<String> = inputs.requests.iter().map(|r| r.descriptor()).collect();
        requests.sort();
        let mut sorted_libs = native_libs.to_vec();
        sorted_libs.sort();
        Self {
            bridge_abi: BRIDGE_ABI_VERSION,
            rnx_version: env!("CARGO_PKG_VERSION").to_string(),
            rustc_version: inputs.rustc_version.clone(),
            llvm_version: inputs.llvm_version.clone(),
            target: inputs.host.clone(),
            profile: format!("{:?}", inputs.profile),
            lto: format!("{:?}", inputs.lto),
            native_trace: inputs.native_trace_enabled(),
            requests,
            lock_digest: lock_digest.to_string(),
            surface_digests: surface_digests.clone(),
            used_symbols: inputs.used_symbols.clone(),
            native_libs: sorted_libs,
            layout_digest: layout_digest.to_string(),
            upstream: bridge_upstream_digest(&inputs.requests, lock_digest),
            layer_digests: BTreeMap::new(),
        }
    }

    pub fn is_canonical(&self) -> bool {
        self.profile == "Release"
            && self.lto == "Off"
            && !self.native_trace
            && self.used_symbols.is_empty()
    }

    /// Names the first input that differs, ignoring layer digests and schema.
    pub fn mismatch(&self, expected: &Self) -> Option<&'static str> {
        if self.bridge_abi != expected.bridge_abi {
            Some("bridgeAbi")
        } else if self.rnx_version != expected.rnx_version {
            Some("rnxVersion")
        } else if self.rustc_version != expected.rustc_version {
            Some("rustcVersion")
        } else if self.llvm_version != expected.llvm_version {
            Some("llvmVersion")
        } else if self.target != expected.target {
            Some("target")
        } else if self.profile != expected.profile {
            Some("profile")
        } else if self.lto != expected.lto {
            Some("lto")
        } else if self.native_trace != expected.native_trace {
            Some("nativeTrace")
        } else if self.requests != expected.requests {
            Some("requests")
        } else if self.lock_digest != expected.lock_digest {
            Some("lockDigest")
        } else if self.surface_digests != expected.surface_digests {
            Some("surfaceDigests")
        } else if self.used_symbols != expected.used_symbols {
            Some("usedSymbols")
        } else if !expected.native_libs.is_empty() && self.native_libs != expected.native_libs {
            Some("nativeLibs")
        } else if !expected.layout_digest.is_empty() && self.layout_digest != expected.layout_digest {
            Some("layoutDigest")
        } else if self.upstream != expected.upstream {
            Some("upstream")
        } else {
            None
        }
    }

    pub fn parse(bytes: &[u8]) -> Result<Self, Diagnostic> {
        let value = parse_json(bytes).map_err(|_| bad("bridge.json is not valid JSON"))?;
        let schema = u32_field(&value, "schema")?;
        if schema != SCHEMA {
            return Err(bad(format!(
                "bridge.json has schema {schema}, expected {SCHEMA}"
            )));
        }
        let mut result = Self {
            bridge_abi: u32_field(&value, "bridgeAbi")?,
            rnx_version: str_field(&value, "rnxVersion")?.to_string(),
            rustc_version: str_field(&value, "rustcVersion")?.to_string(),
            llvm_version: str_field(&value, "llvmVersion")?.to_string(),
            target: str_field(&value, "target")?.to_string(),
            profile: str_field(&value, "profile")?.to_string(),
            lto: str_field(&value, "lto")?.to_string(),
            native_trace: bool_field(&value, "nativeTrace")?,
            requests: string_array(&value, "requests")?,
            lock_digest: str_field(&value, "lockDigest")?.to_string(),
            surface_digests: string_map(&value, "surfaceDigests")?,
            used_symbols: string_array(&value, "usedSymbols")?,
            native_libs: string_array(&value, "nativeLibs")?,
            layout_digest: str_field(&value, "layoutDigest")?.to_string(),
            upstream: str_field(&value, "upstream")?.to_string(),
            layer_digests: string_map(&value, "layerDigests")?,
        };
        result.requests.sort();
        result.used_symbols.sort();
        result.native_libs.sort();
        Ok(result)
    }
}

pub fn validate_bridge_metadata(
    bytes: &[u8],
    expected: &BridgeMetadata,
) -> Result<BridgeMetadata, Diagnostic> {
    let metadata = BridgeMetadata::parse(bytes)?;
    if !crate::rustdep::bridge_targets::is_supported(&metadata.target) {
        return Err(bad(format!(
            "bridge.json names target `{}`, which is not in the supported target list",
            metadata.target
        )));
    }
    if !oci::valid_upstream(&metadata.upstream) {
        return Err(bad(format!(
            "bridge.json has a malformed upstream `{}`",
            metadata.upstream
        )));
    }
    if !oci::is_artifact_digest(&metadata.lock_digest) {
        return Err(bad(
            "bridge.json has a malformed lockDigest (expected `sha256:<64 hex>`)",
        ));
    }
    let layout = metadata.layout_digest.as_str();
    if !layout.is_empty()
        && !oci::is_artifact_digest(layout)
        && !(layout.len() == 64 && layout.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)))
    {
        return Err(bad(
            "bridge.json has a malformed layoutDigest (expected a 64 hex build digest)",
        ));
    }
    if !metadata.is_canonical() {
        return Err(bad(
            "bridge.json is not the canonical release bridge (expected profile Release, lto Off, nativeTrace false, no usedSymbols)",
        ));
    }
    if let Some(field) = metadata.mismatch(expected) {
        return Err(bad(format!(
            "bridge.json field `{field}` does not match this project's resolved inputs"
        )));
    }
    Ok(metadata)
}

/// Expected canonical metadata derived from a committed lockfile and the
/// current manifest. No Rust toolchain is consulted, so a consumer with only
/// `rnx` installed can still validate a published bridge.
pub fn expected_from_graph(
    graph: &RustGraph,
    requests: &[RustGraphRequest],
    target: &str,
) -> BridgeMetadata {
    let inputs = BridgeInputs {
        requests: requests.to_vec(),
        rustc_version: graph.rustc_version.clone(),
        llvm_version: graph.llvm_version.clone(),
        host: target.to_string(),
        profile: BridgeProfile::Release,
        lto: LtoMode::Off,
        used_symbols: Vec::new(),
        native_trace: false,
        jobs: 0,
    };
    let mut metadata = BridgeMetadata::from_inputs(
        &inputs,
        &graph.cargo_lock_digest,
        &graph.surface_digests,
        "",
        &[],
    );
    metadata.layout_digest.clear();
    metadata.native_libs.clear();
    metadata
}

/// Cache key for a published canonical bridge, independent of the local
/// profile and LTO settings.
pub fn published_cache_key(graph: &RustGraph, requests: &[RustGraphRequest], target: &str) -> String {
    bridge::bridge_cache_key(&BridgeInputs {
        requests: requests.to_vec(),
        rustc_version: graph.rustc_version.clone(),
        llvm_version: graph.llvm_version.clone(),
        host: target.to_string(),
        profile: BridgeProfile::Release,
        lto: LtoMode::Off,
        used_symbols: Vec::new(),
        native_trace: false,
        jobs: 0,
    })
}

/// Select exactly one descriptor per bridge title for the full target triple.
pub fn select_bridge_descriptors<'a>(
    index: &'a oci::OciIndex,
    target: &str,
) -> Result<BTreeMap<&'a str, &'a oci::OciDescriptor>, Diagnostic> {
    let mut found = BTreeMap::new();
    for descriptor in &index.descriptors {
        if descriptor.kind != KIND
            || descriptor.role != ROLE
            || descriptor.target != target
            || !TITLES.contains(&descriptor.title.as_str())
        {
            continue;
        }
        if descriptor.os.is_none() || descriptor.architecture.is_none() {
            return Err(bad(format!(
                "descriptor `{}` for `{target}` has no platform; a rust-bridge layer must be arch specific",
                descriptor.digest
            )));
        }
        if found.insert(descriptor.title.as_str(), descriptor).is_some() {
            return Err(bad(format!(
                "index has duplicate `{}` descriptors for `{target}`",
                descriptor.title
            )));
        }
    }
    for title in TITLES {
        if !found.contains_key(title) {
            return Err(bad(format!(
                "index has no `{title}` descriptor for `{target}`"
            )));
        }
    }
    let upstream = found[TITLE_METADATA].upstream.clone();
    let generator = found[TITLE_METADATA].generator.clone();
    for (title, descriptor) in &found {
        if descriptor.upstream != upstream || descriptor.generator != generator {
            return Err(bad(format!(
                "descriptor `{title}` for `{target}` mixes upstream `{}` with `{upstream}` (or generator `{}` with `{generator}`); the index is not one build",
                descriptor.upstream, descriptor.generator
            )));
        }
    }
    Ok(found)
}

fn project_blob(root: &Path, digest: &str) -> Option<PathBuf> {
    let hex = digest.strip_prefix("sha256:")?;
    let path = oci::project_blob_path(root, hex);
    path.is_file().then_some(path)
}

fn global_blob_file(digest: &str) -> Option<PathBuf> {
    let hex = digest.strip_prefix("sha256:")?;
    let path = oci::global_blob_path(hex);
    path.is_file().then_some(path)
}

const HASH_BUF_BYTES: usize = 64 * 1024;

fn hash_file(path: &Path) -> std::io::Result<String> {
    use std::io::Read;
    let mut input = std::fs::File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; HASH_BUF_BYTES];
    loop {
        let read = input.read(&mut buf)?;
        if read == 0 {
            break;
        }
        hasher.update(&buf[..read]);
    }
    Ok(hex_of(&hasher.finish()))
}

fn stream_copy_hash(
    src: &Path,
    dsts: &[&Path],
    retain: Option<&mut Vec<u8>>,
) -> std::io::Result<String> {
    use std::io::{Read, Write};
    let mut input = std::fs::File::open(src)?;
    let mut outputs = Vec::with_capacity(dsts.len());
    for dst in dsts {
        outputs.push(std::fs::File::create(dst)?);
    }
    let mut hasher = Sha256::new();
    let mut retain = retain;
    let mut buf = vec![0u8; HASH_BUF_BYTES];
    loop {
        let read = input.read(&mut buf)?;
        if read == 0 {
            break;
        }
        let chunk = &buf[..read];
        hasher.update(chunk);
        if let Some(bytes) = retain.as_deref_mut() {
            bytes.extend_from_slice(chunk);
        }
        for output in &mut outputs {
            output.write_all(chunk)?;
        }
    }
    Ok(hex_of(&hasher.finish()))
}

fn write_blob_caches(root: &Path, digest: &str, bytes: &[u8]) -> Result<(), Diagnostic> {
    let hex = digest
        .strip_prefix("sha256:")
        .ok_or_else(|| bad(format!("bad blob digest `{digest}`")))?;
    for path in [oci::project_blob_path(root, hex), oci::global_blob_path(hex)] {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)
                .map_err(|e| bad(format!("cannot create `{}`: {e}", parent.display())))?;
        }
        if !path.exists() {
            std::fs::write(&path, bytes)
                .map_err(|e| bad(format!("cannot write `{}`: {e}", path.display())))?;
        }
    }
    Ok(())
}

pub fn bridge_marker_path(root: &Path, key: &str) -> PathBuf {
    bridge::bridge_dir(root, key).join("oci-bridge.json")
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BridgeMarker {
    pub metadata: BridgeMetadata,
    pub repo: String,
    pub index_digest: String,
}

impl BridgeMarker {
    pub fn canonical_bytes(&self) -> Vec<u8> {
        let metadata = String::from_utf8_lossy(&self.metadata.canonical_bytes()).into_owned();
        json_object(&[
            ("indexDigest", json_string(&self.index_digest)),
            ("metadata", json_string(&metadata)),
            ("repo", json_string(&self.repo)),
        ])
        .into_bytes()
    }

    pub fn parse(bytes: &[u8]) -> Result<Self, Diagnostic> {
        let value = parse_json(bytes).map_err(|_| bad("bridge cache marker is not valid JSON"))?;
        let encoded = str_field(&value, "metadata")?;
        let metadata = BridgeMetadata::parse(encoded.as_bytes())?;
        Ok(Self {
            metadata,
            repo: str_field(&value, "repo")?.to_string(),
            index_digest: str_field(&value, "indexDigest")?.to_string(),
        })
    }

    pub fn load(root: &Path, key: &str) -> Result<Self, Diagnostic> {
        let path = bridge_marker_path(root, key);
        let bytes = std::fs::read(&path)
            .map_err(|_| bad(format!("no published bridge marker at {}", path.display())))?;
        Self::parse(&bytes)
    }

    pub fn store(&self, root: &Path, key: &str) -> Result<(), Diagnostic> {
        let dir = bridge::bridge_dir(root, key);
        std::fs::create_dir_all(&dir)
            .map_err(|e| bad(format!("cannot create {}: {e}", dir.display())))?;
        std::fs::write(bridge_marker_path(root, key), self.canonical_bytes())
            .map_err(|e| bad(format!("cannot write bridge marker: {e}")))
    }
}

/// Check the local cache before any network call. `Ok(None)` means a local
/// build or a fetch is needed instead of failing the build.
pub fn ensure_cached_bridge(
    root: &Path,
    key: &str,
    repo: &str,
    pin: &str,
    expected: &BridgeMetadata,
) -> Result<Option<BridgeArtifact>, Diagnostic> {
    let marker = match BridgeMarker::load(root, key) {
        Ok(marker) => marker,
        Err(_) => return Ok(None),
    };
    if marker.repo != repo || marker.index_digest != pin {
        return Ok(None);
    }
    if marker.metadata.mismatch(expected).is_some() {
        return Ok(None);
    }
    let dir = bridge::bridge_dir(root, key);
    let static_path = dir.join(TITLE_STATIC);
    let shared_path = dir.join(TITLE_SHARED);
    let wrappers = dir.join(TITLE_WRAPPERS);
    if !static_path.is_file() || !shared_path.is_file() || !wrappers.is_file() {
        return Ok(None);
    }
    let mut static_sha256: Option<String> = None;
    for (title, path) in [
        (TITLE_STATIC, &static_path),
        (TITLE_SHARED, &shared_path),
        (TITLE_WRAPPERS, &wrappers),
    ] {
        let Some(want) = marker.metadata.layer_digests.get(title) else {
            return Ok(None);
        };
        let Ok(hex) = hash_file(path) else {
            return Ok(None);
        };
        let digest = format!("sha256:{hex}");
        if digest != *want {
            return Ok(None);
        }
        if title == TITLE_STATIC {
            static_sha256 = Some(digest);
        }
    }
    let Some(static_sha256) = static_sha256 else {
        return Ok(None);
    };
    Ok(Some(BridgeArtifact {
        static_path,
        shared_path,
        sha256: static_sha256,
        key: key.to_string(),
        native_libs: marker.metadata.native_libs.clone(),
        native_lib_paths: Vec::new(),
    }))
}

/// Fetch one digest-pinned bridge index and stage its layers into the bridge
/// cache. Every byte is hashed before it is used.
pub fn acquire_bridge(
    root: &Path,
    key: &str,
    repo: &str,
    pinned_digest: &str,
    expected: &BridgeMetadata,
) -> Result<BridgeArtifact, Diagnostic> {
    let dir = bridge::bridge_dir(root, key);
    let staging = dir.join(".oci-staging");
    let outcome = acquire_bridge_staged(root, key, repo, pinned_digest, expected, &dir, &staging);
    if outcome.is_err() {
        let _ = std::fs::remove_dir_all(&staging);
    }
    outcome
}

fn layout_component_is_safe(layout_digest: &str) -> bool {
    !layout_digest.is_empty()
        && layout_digest != "."
        && layout_digest != ".."
        && !layout_digest.contains(['/', '\\'])
        && !Path::new(layout_digest).is_absolute()
        && Path::new(layout_digest).components().count() == 1
        && matches!(
            Path::new(layout_digest).components().next(),
            Some(std::path::Component::Normal(name)) if name.to_str() == Some(layout_digest)
        )
}

// The layout directory only becomes visible by renaming a fully extracted
// staging directory, so an existing target is always a complete layout and
// a failed extraction leaves nothing behind under the builds root.
fn extract_wrappers_to_layout(
    wrappers: &[u8],
    builds: &Path,
    layout_digest: &str,
) -> Result<(), Diagnostic> {
    if layout_digest.is_empty() {
        return Ok(());
    }
    if !layout_component_is_safe(layout_digest) {
        return Err(bad(format!(
            "bridge.json has a malformed layoutDigest `{layout_digest}` (expected a single path component)"
        )));
    }
    std::fs::create_dir_all(builds)
        .map_err(|e| bad(format!("cannot create {}: {e}", builds.display())))?;
    let target = builds.join(layout_digest);
    if target.is_dir() {
        return Ok(());
    }
    let staged = build_layout::staging_path(builds, &format!(".{layout_digest}"));
    std::fs::create_dir_all(&staged)
        .map_err(|e| bad(format!("cannot create {}: {e}", staged.display())))?;
    if let Err(e) = oci::extract_pack_archive(wrappers, &staged) {
        let _ = std::fs::remove_dir_all(&staged);
        return Err(e);
    }
    if let Err(e) = build_layout::publish_dir(&staged, &target) {
        let _ = std::fs::remove_dir_all(&staged);
        return Err(e);
    }
    Ok(())
}

fn acquire_bridge_staged(
    root: &Path,
    key: &str,
    repo: &str,
    pinned_digest: &str,
    expected: &BridgeMetadata,
    dir: &Path,
    staging: &Path,
) -> Result<BridgeArtifact, Diagnostic> {
    let (index_bytes, served) = oci::fetch_index_at(repo, pinned_digest)?;
    if served != pinned_digest {
        return Err(bad(format!(
            "pinned index digest is {pinned_digest}, but the origin serves bytes hashing to {served}"
        )));
    }
    let index = oci::parse_index(repo, pinned_digest, &index_bytes, &served)?;
    let selected = select_bridge_descriptors(&index, &expected.target)?;

    std::fs::create_dir_all(dir).map_err(|e| bad(format!("cannot create {}: {e}", dir.display())))?;
    let _ = std::fs::remove_dir_all(staging);
    std::fs::create_dir_all(staging)
        .map_err(|e| bad(format!("cannot create {}: {e}", staging.display())))?;

    let mut layer_digests: BTreeMap<String, String> = BTreeMap::new();
    let mut metadata_bytes: Option<Vec<u8>> = None;
    for (title, descriptor) in &selected {
        let manifest_bytes = oci::fetch_manifest(repo, &descriptor.digest)?;
        let layers = oci::manifest_layer_digests(&manifest_bytes)?;
        if layers.len() != 1 {
            return Err(bad(format!(
                "manifest for `{title}` has {} layers, expected one",
                layers.len()
            )));
        }
        let digest = layers[0].clone();
        let staged = staging.join(title);
        let is_metadata = *title == TITLE_METADATA;
        let mut secured = false;
        if let Some(src) = project_blob(root, &digest) {
            let mut keep: Option<Vec<u8>> = is_metadata.then(Vec::new);
            match stream_copy_hash(&src, &[staged.as_path()], keep.as_mut()) {
                Ok(hex) if format!("sha256:{hex}") == digest => {
                    secured = true;
                    if is_metadata {
                        metadata_bytes = keep;
                    }
                }
                _ => {
                    let _ = std::fs::remove_file(&staged);
                }
            }
        }
        if !secured
            && let Some(src) = global_blob_file(&digest)
            && let Some(hex) = digest.strip_prefix("sha256:")
        {
            let project = oci::project_blob_path(root, hex);
            if let Some(parent) = project.parent() {
                let _ = std::fs::create_dir_all(parent);
            }
            let mut keep: Option<Vec<u8>> = is_metadata.then(Vec::new);
            match stream_copy_hash(&src, &[staged.as_path(), project.as_path()], keep.as_mut()) {
                Ok(copied) if format!("sha256:{copied}") == digest => {
                    secured = true;
                    if is_metadata {
                        metadata_bytes = keep;
                    }
                }
                _ => {
                    let _ = std::fs::remove_file(&staged);
                    let _ = std::fs::remove_file(&project);
                }
            }
        }
        if !secured {
            let bytes = oci::fetch_blob(repo, &digest)?;
            if format!("sha256:{}", Sha256::hexdigest(&bytes)) != digest {
                return Err(bad(format!("blob for `{title}` failed digest verification")));
            }
            if is_metadata {
                metadata_bytes = Some(bytes.clone());
            }
            write_blob_caches(root, &digest, &bytes)?;
            std::fs::write(&staged, &bytes)
                .map_err(|e| bad(format!("cannot stage `{title}`: {e}")))?;
        }
        layer_digests.insert((*title).to_string(), digest);
    }
    let metadata_bytes = metadata_bytes.ok_or_else(|| bad("no bridge.json layer"))?;
    let metadata = validate_bridge_metadata(&metadata_bytes, expected)?;
    let mut served_digests = layer_digests.clone();
    served_digests.remove(TITLE_METADATA);
    if metadata.layer_digests != served_digests {
        return Err(bad(
            "bridge.json layerDigests do not match the digests served by the index",
        ));
    }

    {
        let wrappers = std::fs::read(staging.join(TITLE_WRAPPERS))
            .map_err(|e| bad(format!("cannot read staged `{TITLE_WRAPPERS}`: {e}")))?;
        extract_wrappers_to_layout(
            &wrappers,
            &build_layout::builds_root(),
            &metadata.layout_digest,
        )?;
    }
    for title in TITLES {
        std::fs::rename(staging.join(title), dir.join(title))
            .map_err(|e| bad(format!("cannot stage `{title}`: {e}")))?;
    }
    let _ = std::fs::remove_dir_all(staging);
    if !metadata.layout_digest.is_empty() {
        let marker = dir.join("wrapper-layout");
        std::fs::write(&marker, &metadata.layout_digest)
            .map_err(|e| bad(format!("cannot write wrapper layout marker: {e}")))?;
    }

    let native_libs = metadata.native_libs.clone();
    BridgeMarker {
        metadata,
        repo: repo.to_string(),
        index_digest: pinned_digest.to_string(),
    }
    .store(root, key)?;

    Ok(BridgeArtifact {
        static_path: dir.join(TITLE_STATIC),
        shared_path: dir.join(TITLE_SHARED),
        sha256: layer_digests[TITLE_STATIC].clone(),
        key: key.to_string(),
        native_libs,
        native_lib_paths: Vec::new(),
    })
}

pub fn publish_bridge_stage(root: &Path, target: &str) -> PathBuf {
    root.join(".rnx-cache")
        .join("publish-bridge")
        .join(target)
        .join(ROLE)
}

/// Verify that an index carries exactly one canonical rust-bridge manifest per
/// required target and title, and that every digest below the index resolves.
/// With `manifests_dir` and `blobs_dir` supplied the check is fully offline.
pub fn verify_bridge_index(
    index_bytes: &[u8],
    asserted: &str,
    required: &[&str],
    manifests_dir: Option<&Path>,
    blobs_dir: Option<&Path>,
) -> Result<(), Diagnostic> {
    let index = oci::parse_index("verify", "pinned", index_bytes, asserted)?;
    let raw = parse_json(index_bytes).map_err(|_| bad("index is not valid JSON"))?;
    let entries = raw
        .get("manifests")
        .and_then(JsonValue::as_array)
        .ok_or_else(|| bad("index carries no manifests array"))?;

    let mut seen = BTreeSet::new();
    let mut upstream: Option<String> = None;
    let mut generator: Option<String> = None;
    let mut metadata_digest: Option<String> = None;
    for entry in entries {
        let ann = entry.get("annotations").ok_or_else(|| bad("descriptor has no annotations"))?;
        let role = ann
            .get("run.rasmalai.role")
            .and_then(JsonValue::as_str)
            .unwrap_or_default();
        let target = ann
            .get("run.rasmalai.target")
            .and_then(JsonValue::as_str)
            .unwrap_or_default();
        let title = ann
            .get("org.opencontainers.image.title")
            .and_then(JsonValue::as_str)
            .unwrap_or_default();
        let this_upstream = ann
            .get("run.rasmalai.upstream")
            .and_then(JsonValue::as_str)
            .unwrap_or_default();
        let this_generator = ann
            .get("run.rasmalai.generator")
            .and_then(JsonValue::as_str)
            .unwrap_or_default();
        let this_metadata = ann
            .get(METADATA_ANNOTATION)
            .and_then(JsonValue::as_str)
            .unwrap_or_default();
        if role == ROLE {
            if !crate::rustdep::bridge_targets::is_supported(target) {
                return Err(bad(format!("bridge descriptor names unsupported target `{target}`")));
            }
            if !seen.insert((target.to_string(), title.to_string())) {
                return Err(bad(format!("duplicate descriptor for `{target}` / `{title}`")));
            }
            if upstream.is_none() {
                upstream = Some(this_upstream.to_string());
                generator = Some(this_generator.to_string());
                metadata_digest = Some(this_metadata.to_string());
            } else if upstream.as_deref() != Some(this_upstream)
                || generator.as_deref() != Some(this_generator)
                || metadata_digest.as_deref() != Some(this_metadata)
            {
                return Err(bad(format!(
                    "descriptor `{target}` / `{title}` mixes upstream, generator or metadata digest with another leg"
                )));
            }
            if entry.get("platform").is_none() {
                return Err(bad(format!("descriptor `{title}` for `{target}` has no platform")));
            }
        }
    }
    let digest = metadata_digest.ok_or_else(|| bad("index has no rust-bridge descriptors"))?;
    if !oci::is_artifact_digest(&digest) {
        return Err(bad(format!("bad {METADATA_ANNOTATION} annotation `{digest}`")));
    }
    for target in required {
        let selected = select_bridge_descriptors(&index, target)?;
        if selected.len() != TITLES.len() {
            return Err(bad(format!("target `{target}` has {} bridge layers, expected {}", selected.len(), TITLES.len())));
        }
    }
    for target in &index.descriptors {
        if target.role == ROLE && !required.contains(&target.target.as_str()) {
            return Err(bad(format!(
                "index carries an unrequested bridge target `{}`", target.target
            )));
        }
    }

    let Some(manifests) = manifests_dir else {
        return Ok(());
    };
    let Some(blobs) = blobs_dir else {
        return Ok(());
    };
    let read_verified = |dir: &Path, digest: &str, label: &str| -> Result<Vec<u8>, Diagnostic> {
        let hex = digest
            .strip_prefix("sha256:")
            .ok_or_else(|| bad(format!("{label} has a bad digest `{digest}`")))?;
        let path = dir.join(hex);
        let bytes = std::fs::read(&path)
            .map_err(|e| bad(format!("cannot read {label} `{}`: {e}", path.display())))?;
        let served = format!("sha256:{}", Sha256::hexdigest(&bytes));
        if served != digest {
            return Err(bad(format!("{label} hashes to {served}, expected {digest}")));
        }
        Ok(bytes)
    };
    let mut metadata_by_target: BTreeMap<String, Vec<u8>> = BTreeMap::new();
    let mut digests_by_target: BTreeMap<String, BTreeMap<String, String>> = BTreeMap::new();
    for descriptor in &index.descriptors {
        if descriptor.role != ROLE {
            continue;
        }
        let manifest_bytes = read_verified(manifests, &descriptor.digest, "manifest")?;
        let manifest = parse_json(&manifest_bytes).map_err(|_| bad("manifest is not valid JSON"))?;
        let layers = oci::manifest_layer_digests(&manifest)?;
        if layers.len() != 1 {
            return Err(bad(format!("manifest for `{}` has {} layers", descriptor.title, layers.len())));
        }
        let layer = &layers[0];
        if descriptor.title != TITLE_METADATA {
            let hex = layer
                .strip_prefix("sha256:")
                .ok_or_else(|| bad(format!("blob has a bad digest `{layer}`")))?;
            let path = blobs.join(hex);
            let served_hex = hash_file(&path)
                .map_err(|e| bad(format!("cannot read blob `{}`: {e}", path.display())))?;
            let served = format!("sha256:{served_hex}");
            if served != *layer {
                return Err(bad(format!("blob hashes to {served}, expected {layer}")));
            }
            digests_by_target
                .entry(descriptor.target.clone())
                .or_default()
                .insert(descriptor.title.clone(), layer.clone());
            continue;
        }
        let bytes = read_verified(blobs, layer, "blob")?;
        let metadata = BridgeMetadata::parse(&bytes)?;
        if metadata.graph_digest() != digest {
            return Err(bad(format!(
                "{} has graph digest {}, but the descriptor annotation records {digest}",
                TITLE_METADATA,
                metadata.graph_digest()
            )));
        }
        if !metadata.is_canonical() || metadata.target != descriptor.target {
            return Err(bad(format!(
                "{} for `{}` is not the canonical bridge for that target",
                TITLE_METADATA, descriptor.target
            )));
        }
        metadata_by_target.insert(descriptor.target.clone(), bytes);
    }
    for (target, bytes) in &metadata_by_target {
        let metadata = BridgeMetadata::parse(bytes)?;
        let served = digests_by_target.get(target).cloned().unwrap_or_default();
        if metadata.layer_digests != served {
            return Err(bad(format!(
                "bridge.json layerDigests for `{target}` do not match the layers in this index"
            )));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::project::RustSource;
    use crate::rustdep::bridge::{BridgeProfile, LtoMode};
    use crate::rustdep::bridge_targets;
    use crate::rustdep::graph::RustGraphRequest;
    use std::path::PathBuf;

    fn metadata(target: &str) -> BridgeMetadata {
        BridgeMetadata {
            bridge_abi: BRIDGE_ABI_VERSION,
            rnx_version: env!("CARGO_PKG_VERSION").to_string(),
            rustc_version: "1.100.1".to_string(),
            llvm_version: "23.1".to_string(),
            target: target.to_string(),
            profile: "Release".to_string(),
            lto: "Off".to_string(),
            native_trace: false,
            requests: vec!["serde@registry+crates.io:1:default:block".to_string()],
            lock_digest: format!("sha256:{}", "11".repeat(32)),
            surface_digests: BTreeMap::new(),
            used_symbols: Vec::new(),
            native_libs: Vec::new(),
            layout_digest: "22".repeat(32),
            upstream: format!("rust-bridge@sha256:{}", "33".repeat(32)),
            layer_digests: BTreeMap::new(),
        }
    }

    #[test]
    fn metadata_round_trips_and_is_canonical() {
        let original = metadata("x86_64-unknown-linux-gnu");
        let bytes = original.canonical_bytes();
        let parsed = BridgeMetadata::parse(&bytes).unwrap();
        assert_eq!(parsed, original);
        assert!(parsed.is_canonical());
        assert_eq!(parsed.digest(), format!("sha256:{}", Sha256::hexdigest(&bytes)));
    }

    #[test]
    fn metadata_serialization_is_byte_stable() {
        let mut a = metadata("x86_64-unknown-linux-gnu");
        let mut b = metadata("x86_64-unknown-linux-gnu");
        a.requests = vec!["z@x:1:default:block".into(), "a@x:1:default:block".into()];
        b.requests = vec!["a@x:1:default:block".into(), "z@x:1:default:block".into()];
        assert_eq!(a.canonical_bytes(), b.canonical_bytes());
    }

    #[test]
    fn mismatch_names_the_changed_field() {
        let expected = metadata("x86_64-unknown-linux-gnu");
        let mut other = expected.clone();
        other.rustc_version = "1.99.0".to_string();
        assert_eq!(other.mismatch(&expected), Some("rustcVersion"));
        let mut other = expected.clone();
        other.native_trace = true;
        assert_eq!(other.mismatch(&expected), Some("nativeTrace"));
        assert!(!other.is_canonical());
    }

    #[test]
    fn upstream_digest_is_stable_across_request_order() {
        let request = |name: &str| RustGraphRequest {
            name: name.to_string(),
            cargo_name: name.to_string(),
            root: PathBuf::from("/tmp"),
            source: RustSource::Registry("crates.io".to_string()),
            version: Some("1".to_string()),
            features: Vec::new(),
            default_features: true,
            async_promise: false,
            main_class: None,
            opaque_paths: std::collections::BTreeMap::new(),
        };
        let lock = format!("sha256:{}", "44".repeat(32));
        let a = bridge_upstream_digest(&[request("a"), request("b")], &lock);
        let b = bridge_upstream_digest(&[request("b"), request("a")], &lock);
        assert_eq!(a, b);
        assert!(oci::valid_upstream(&a));
    }

    #[test]
    fn validate_rejects_non_canonical_metadata() {
        let expected = metadata("x86_64-unknown-linux-gnu");
        let mut served = expected.clone();
        served.lto = "Thin".to_string();
        let err = validate_bridge_metadata(&served.canonical_bytes(), &expected).unwrap_err();
        assert!(err.to_string().contains("canonical"));
    }

    fn wrappers_bytes() -> Vec<u8> {
        let dir = crate::scratch::dir("oci-bridge-wrappers");
        std::fs::write(dir.join("bridge.rnx"), "export fn ping(): Int { return 1; }\n").unwrap();
        oci::archive_pack_dir(&dir).unwrap()
    }

    fn assembled_matrix(targets: &[&str], mutate: impl Fn(&mut Vec<oci::AssembleInput>)) -> oci::Assembly {
        let mut inputs = Vec::new();
        let wrappers = wrappers_bytes();
        for target in targets {
            let mut meta = metadata(target);
            let mut layer_digests = BTreeMap::new();
            for title in [TITLE_STATIC, TITLE_SHARED] {
                layer_digests.insert(
                    title.to_string(),
                    format!("sha256:{}", Sha256::hexdigest(format!("{target}/{title}").as_bytes())),
                );
            }
            layer_digests.insert(
                TITLE_WRAPPERS.to_string(),
                format!("sha256:{}", Sha256::hexdigest(&wrappers)),
            );
            meta.layer_digests = layer_digests;
            for title in TITLES {
                let bytes = if title == TITLE_METADATA {
                    meta.canonical_bytes()
                } else if title == TITLE_WRAPPERS {
                    wrappers.clone()
                } else {
                    format!("{target}/{title}").into_bytes()
                };
                let mut annotations = BTreeMap::new();
                annotations.insert(METADATA_ANNOTATION.to_string(), meta.graph_digest());
                inputs.push(oci::AssembleInput {
                    role: ROLE.to_string(),
                    title: title.to_string(),
                    kind: KIND.to_string(),
                    target: (*target).to_string(),
                    platform: bridge_targets::platform(target),
                    generator: format!("{} {}", GENERATOR_NAME, env!("CARGO_PKG_VERSION")),
                    upstream: meta.upstream.clone(),
                    source: None,
                    bytes,
                    annotations,
                    layer_media_type: None,
                });
            }
        }
        mutate(&mut inputs);
        oci::assemble_index(&inputs).unwrap()
    }

    #[test]
    fn bridge_index_requires_the_full_target_matrix() {
        let all = bridge_targets::BRIDGE_TARGETS;
        let full = assembled_matrix(all, |_| {});
        verify_bridge_index(&full.index_bytes, &full.digest, all, None, None).unwrap();
        let partial = assembled_matrix(&all[..3], |_| {});
        assert!(verify_bridge_index(&partial.index_bytes, &partial.digest, all, None, None).is_err());
    }

    #[test]
    fn bridge_index_rejects_mixed_upstream_and_missing_platform() {
        let all = bridge_targets::BRIDGE_TARGETS;
        let mixed = assembled_matrix(&all[..2], |inputs| {
            inputs[4].upstream = format!("rust-bridge@sha256:{}", "ab".repeat(32));
        });
        assert!(verify_bridge_index(&mixed.index_bytes, &mixed.digest, &all[..2], None, None).is_err());
        let universal = assembled_matrix(&all[..2], |inputs| inputs[0].platform = None);
        assert!(verify_bridge_index(&universal.index_bytes, &universal.digest, &all[..2], None, None).is_err());
    }

    #[test]
    fn bridge_index_rejects_duplicate_layers() {
        let all = bridge_targets::BRIDGE_TARGETS;
        let duplicate = assembled_matrix(&all[..1], |inputs| {
            let mut extra = inputs[0].clone();
            extra.bytes.extend_from_slice(b"duplicate");
            inputs.push(extra);
        });
        assert!(verify_bridge_index(&duplicate.index_bytes, &duplicate.digest, &all[..1], None, None).is_err());
    }

    static ACQUIRE_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

    fn builds_entry_names(builds: &Path) -> Vec<String> {
        let mut names: Vec<String> = std::fs::read_dir(builds)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        names
    }

    #[test]
    fn acquire_bridge_stages_layers_and_warms_the_cache() {
        let _guard = ACQUIRE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let (_env_guard, _cache_home) = crate::fetch::testkit::isolate_cache("oci-bridge-acquire");
        let builds = build_layout::builds_root();
        std::fs::create_dir_all(&builds).unwrap();
        std::fs::write(builds.join("keep.txt"), "keep\n").unwrap();
        let target = "x86_64-unknown-linux-gnu";
        let assembly = assembled_matrix(&[target], |_| {});
        let files: BTreeMap<String, Vec<u8>> = assembly
            .manifests
            .iter()
            .chain(assembly.blobs.iter())
            .cloned()
            .collect();
        let origin = oci::testkit::start_origin(assembly.index_bytes.clone(), files);
        let metadata = metadata(target);
        let mut expected = metadata.clone();
        expected.layer_digests.clear();
        expected.native_libs.clear();
        let dir = crate::scratch::dir("oci-bridge-acquire");
        let key = "0123456789abcdef0123";
        let artifact = acquire_bridge(&dir, key, &origin.bare, &assembly.digest, &expected).unwrap();
        let staged = bridge::bridge_dir(&dir, key);
        assert!(staged.join(TITLE_STATIC).is_file());
        assert!(staged.join(TITLE_SHARED).is_file());
        assert!(staged.join(TITLE_WRAPPERS).is_file());
        assert_eq!(
            std::fs::read_to_string(staged.join("wrapper-layout")).unwrap(),
            expected.layout_digest
        );
        let layout_dir = builds.join(&expected.layout_digest);
        assert_eq!(
            std::fs::read_to_string(layout_dir.join("bridge.rnx")).unwrap(),
            "export fn ping(): Int { return 1; }\n"
        );
        assert!(!layout_dir.join(build_layout::BUILD_GENERATION_FILE).exists());
        assert!(!builds.join("bridge.rnx").exists());
        assert_eq!(std::fs::read_to_string(builds.join("keep.txt")).unwrap(), "keep\n");
        assert_eq!(
            builds_entry_names(&builds),
            vec![
                expected.layout_digest.clone(),
                "keep.txt".to_string(),
            ]
        );
        assert_eq!(artifact.key, key);
        let cached = ensure_cached_bridge(&dir, key, &origin.bare, &assembly.digest, &expected)
            .unwrap()
            .unwrap();
        assert_eq!(cached.sha256, artifact.sha256);
        let mut drifted = expected.clone();
        drifted.rustc_version = "1.99.0".to_string();
        assert!(ensure_cached_bridge(&dir, key, &origin.bare, &assembly.digest, &drifted)
            .unwrap()
            .is_none());
        assert!(ensure_cached_bridge(&dir, key, "other.example/repo", &assembly.digest, &expected)
            .unwrap()
            .is_none());
    }

    #[test]
    fn corrupt_cached_blob_is_rejected() {
        let _guard = ACQUIRE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let (_env_guard, _cache_home) = crate::fetch::testkit::isolate_cache("oci-bridge-corrupt");
        let target = "x86_64-unknown-linux-gnu";
        let assembly = assembled_matrix(&[target], |_| {});
        let files: BTreeMap<String, Vec<u8>> = assembly
            .manifests
            .iter()
            .chain(assembly.blobs.iter())
            .cloned()
            .collect();
        let origin = oci::testkit::start_origin(assembly.index_bytes.clone(), files);
        let mut expected = metadata(target);
        expected.layer_digests.clear();
        expected.native_libs.clear();
        let dir = crate::scratch::dir("oci-bridge-corrupt");
        let key = "0123456789abcdef0123";
        let good = acquire_bridge(&dir, key, &origin.bare, &assembly.digest, &expected).unwrap();
        let want = format!("{target}/{TITLE_STATIC}").into_bytes();
        let hex = Sha256::hexdigest(&want);
        let cached_blob = oci::project_blob_path(&dir, &hex);
        std::fs::write(&cached_blob, b"corrupt").unwrap();
        assert_ne!(std::fs::read(&cached_blob).unwrap(), want);
        let artifact = acquire_bridge(&dir, key, &origin.bare, &assembly.digest, &expected).unwrap();
        assert_eq!(artifact.sha256, good.sha256);
        assert_eq!(artifact.sha256, format!("sha256:{hex}"));
        let staged = bridge::bridge_dir(&dir, key);
        assert_eq!(std::fs::read(staged.join(TITLE_STATIC)).unwrap(), want);
        assert_eq!(std::fs::read(&cached_blob).unwrap(), want);
        let cached = ensure_cached_bridge(&dir, key, &origin.bare, &assembly.digest, &expected)
            .unwrap()
            .unwrap();
        assert_eq!(cached.sha256, artifact.sha256);
    }

    #[test]
    fn streaming_hash_and_copy_match_one_shot() {
        let dir = crate::scratch::dir("oci-bridge-hash-stream");
        for size in [0usize, 1, 65_535, 65_536, 65_537, 200_001] {
            let bytes: Vec<u8> = (0..size).map(|i| (i % 251) as u8).collect();
            let path = dir.join(format!("blob-{size}"));
            std::fs::write(&path, &bytes).unwrap();
            let want = Sha256::hexdigest(&bytes);
            assert_eq!(hash_file(&path).unwrap(), want, "size {size}");
            for dsts in 1..=2usize {
                let outs: Vec<PathBuf> = (0..dsts).map(|i| dir.join(format!("staged-{size}-{i}"))).collect();
                let refs: Vec<&Path> = outs.iter().map(PathBuf::as_path).collect();
                let mut retained: Option<Vec<u8>> = Some(Vec::new());
                let got = stream_copy_hash(&path, &refs, retained.as_mut()).unwrap();
                assert_eq!(got, want, "size {size}");
                assert_eq!(retained.unwrap(), bytes, "size {size}");
                for out in &outs {
                    assert_eq!(std::fs::read(out).unwrap(), bytes, "size {size}");
                }
            }
        }
    }

    #[test]
    fn failed_acquire_preserves_previous_bridge() {
        let _guard = ACQUIRE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let (_env_guard, _cache_home) =
            crate::fetch::testkit::isolate_cache("oci-bridge-acquire-atomic");
        let builds = build_layout::builds_root();
        std::fs::create_dir_all(&builds).unwrap();
        std::fs::write(builds.join("keep.txt"), "keep\n").unwrap();
        let target = "x86_64-unknown-linux-gnu";
        let assembly = assembled_matrix(&[target], |_| {});
        let files: BTreeMap<String, Vec<u8>> = assembly
            .manifests
            .iter()
            .chain(assembly.blobs.iter())
            .cloned()
            .collect();
        let origin = oci::testkit::start_origin(assembly.index_bytes.clone(), files);
        let mut expected = metadata(target);
        expected.layer_digests.clear();
        expected.native_libs.clear();
        let dir = crate::scratch::dir("oci-bridge-acquire-atomic");
        let key = "0123456789abcdef0123";
        let good = acquire_bridge(&dir, key, &origin.bare, &assembly.digest, &expected).unwrap();
        let staged = bridge::bridge_dir(&dir, key);
        let layout_dir = builds.join(&expected.layout_digest);
        let builds_before = builds_entry_names(&builds);
        let layout_before = std::fs::read(layout_dir.join("bridge.rnx")).unwrap();
        assert_eq!(
            builds_before,
            vec![expected.layout_digest.clone(), "keep.txt".to_string()]
        );
        let mut drifted = expected.clone();
        drifted.rustc_version = "1.99.0".to_string();
        assert!(acquire_bridge(&dir, key, &origin.bare, &assembly.digest, &drifted).is_err());
        assert!(!staged.join(".oci-staging").exists());
        assert_eq!(builds_entry_names(&builds), builds_before);
        assert_eq!(std::fs::read(layout_dir.join("bridge.rnx")).unwrap(), layout_before);
        assert_eq!(std::fs::read_to_string(builds.join("keep.txt")).unwrap(), "keep\n");
        assert!(!builds.join("bridge.rnx").exists());
        let still = ensure_cached_bridge(&dir, key, &origin.bare, &assembly.digest, &expected)
            .unwrap()
            .unwrap();
        assert_eq!(still.sha256, good.sha256);
        assert_eq!(
            std::fs::read(staged.join(TITLE_STATIC)).unwrap(),
            format!("{target}/{TITLE_STATIC}").into_bytes()
        );
    }

    fn partial_wrappers_bytes() -> Vec<u8> {
        let mut builder = tar::Builder::new(Vec::new());
        for (path, kind, link, data) in [
            ("bridge.rnx", tar::EntryType::Regular, None, b"partial\n".as_slice()),
            ("evil-link", tar::EntryType::Symlink, Some("bridge.rnx"), b"".as_slice()),
        ] {
            let mut header = tar::Header::new_gnu();
            header.set_size(data.len() as u64);
            header.set_mode(0o644);
            header.set_entry_type(kind);
            let bytes = header.as_mut_bytes();
            bytes[..path.len()].copy_from_slice(path.as_bytes());
            if let Some(link) = link {
                bytes[157..157 + link.len()].copy_from_slice(link.as_bytes());
            }
            header.set_cksum();
            builder.append(&header, data).unwrap();
        }
        builder.into_inner().unwrap()
    }

    #[test]
    fn extract_wrappers_lands_under_layout_only() {
        let root = crate::scratch::dir("oci-bridge-layout");
        let builds = root.join("builds");
        std::fs::create_dir_all(&builds).unwrap();
        std::fs::write(builds.join("keep.txt"), "keep\n").unwrap();
        std::fs::create_dir_all(builds.join("other-layout")).unwrap();
        std::fs::write(builds.join("other-layout/bridge.rnx"), "other\n").unwrap();
        let layout = "22".repeat(32);
        let wrappers = wrappers_bytes();
        extract_wrappers_to_layout(&wrappers, &builds, &layout).unwrap();
        let target = builds.join(&layout);
        assert_eq!(
            std::fs::read_to_string(target.join("bridge.rnx")).unwrap(),
            "export fn ping(): Int { return 1; }\n"
        );
        assert!(!target.join(build_layout::BUILD_GENERATION_FILE).exists());
        assert!(!builds.join("bridge.rnx").exists());
        assert_eq!(std::fs::read_to_string(builds.join("keep.txt")).unwrap(), "keep\n");
        assert_eq!(
            std::fs::read_to_string(builds.join("other-layout/bridge.rnx")).unwrap(),
            "other\n"
        );
        assert_eq!(
            builds_entry_names(&builds),
            vec![layout.clone(), "keep.txt".to_string(), "other-layout".to_string()]
        );
        extract_wrappers_to_layout(&wrappers, &builds, &layout).unwrap();
        assert_eq!(
            std::fs::read_to_string(target.join("bridge.rnx")).unwrap(),
            "export fn ping(): Int { return 1; }\n"
        );

        let missing_builds = root.join("missing-builds");
        extract_wrappers_to_layout(&wrappers, &missing_builds, "").unwrap();
        assert!(!missing_builds.exists());
    }

    #[test]
    fn extract_wrappers_rejects_unsafe_layout_digests() {
        let root = crate::scratch::dir("oci-bridge-layout-unsafe");
        let builds = root.join("builds");
        std::fs::create_dir_all(&builds).unwrap();
        std::fs::write(builds.join("keep.txt"), "keep\n").unwrap();
        let wrappers = wrappers_bytes();
        for digest in ["../escape", "a/b", "a\\b", ".", "..", "/absolute"] {
            assert!(
                extract_wrappers_to_layout(&wrappers, &builds, digest).is_err(),
                "digest {digest}"
            );
            assert_eq!(builds_entry_names(&builds), vec!["keep.txt".to_string()]);
        }
        assert!(!root.join("escape").exists());
        assert_eq!(std::fs::read_to_string(builds.join("keep.txt")).unwrap(), "keep\n");
    }

    #[test]
    fn extract_wrappers_partial_failure_leaves_no_trace() {
        let root = crate::scratch::dir("oci-bridge-layout-partial");
        let builds = root.join("builds");
        std::fs::create_dir_all(&builds).unwrap();
        std::fs::write(builds.join("keep.txt"), "keep\n").unwrap();
        let layout = "22".repeat(32);
        assert!(extract_wrappers_to_layout(&partial_wrappers_bytes(), &builds, &layout).is_err());
        assert_eq!(builds_entry_names(&builds), vec!["keep.txt".to_string()]);
        assert!(!builds.join(&layout).exists());
        assert_eq!(std::fs::read_to_string(builds.join("keep.txt")).unwrap(), "keep\n");
    }

    #[test]
    fn extract_wrappers_tolerates_existing_layout() {
        let root = crate::scratch::dir("oci-bridge-layout-concurrent");
        let builds = root.join("builds");
        let layout = "44".repeat(32);
        let winner = builds.join(&layout);
        std::fs::create_dir_all(&winner).unwrap();
        std::fs::write(winner.join("bridge.rnx"), "winner\n").unwrap();
        std::fs::write(builds.join("keep.txt"), "keep\n").unwrap();
        extract_wrappers_to_layout(&wrappers_bytes(), &builds, &layout).unwrap();
        assert_eq!(std::fs::read_to_string(winner.join("bridge.rnx")).unwrap(), "winner\n");
        assert_eq!(std::fs::read_to_string(builds.join("keep.txt")).unwrap(), "keep\n");
        assert!(!builds.join("bridge.rnx").exists());
        assert_eq!(
            builds_entry_names(&builds),
            vec![layout, "keep.txt".to_string()]
        );
    }

    #[test]
    fn from_inputs_uses_the_full_toolchain_identity() {
        let inputs = BridgeInputs {
            requests: Vec::new(),
            rustc_version: "1.100.1".to_string(),
            llvm_version: "23.1".to_string(),
            host: "x86_64-unknown-linux-gnu".to_string(),
            profile: BridgeProfile::Release,
            lto: LtoMode::Off,
            used_symbols: Vec::new(),
            native_trace: false,
            jobs: 0,
        };
        let lock = format!("sha256:{}", "55".repeat(32));
        let surfaces = BTreeMap::new();
        let built = BridgeMetadata::from_inputs(&inputs, &lock, &surfaces, &lock, &[]);
        assert_eq!(built.target, inputs.host);
        assert_eq!(built.lock_digest, lock);
        assert!(built.is_canonical());
    }
}
