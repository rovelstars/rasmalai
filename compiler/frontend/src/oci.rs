use crate::checksum::Sha256;
use crate::fetch::{parse_json, JsonValue};
use diagnostics::{Code, Diagnostic};
use flate2::read::GzDecoder;
use std::collections::{BTreeMap, BTreeSet};
use std::io::{Cursor, Read, Write};
use std::path::{Component, Path, PathBuf};

pub const OCI_INDEX_CAP: usize = 1024 * 1024;
pub const OCI_MANIFEST_CAP: usize = 1024 * 1024;
pub const OCI_BLOB_CAP: usize = 256 * 1024 * 1024;
pub const OCI_TOKEN_ENV: &str = "RNX_OCI_PUSH_TOKEN";
pub const OCI_USERNAME_ENV: &str = "RNX_OCI_PUSH_USERNAME";
pub const PUSH_URL_ENV: &str = "RNX_OCI_PUSH_URL";
const OCI_FETCH_WIDTH: usize = 8;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OciDescriptor {
    pub digest: String,
    pub role: String,
    pub title: String,
    pub kind: String,
    pub target: String,
    pub generator: String,
    pub upstream: String,
    pub os: Option<String>,
    pub architecture: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OciIndex {
    pub bare: String,
    pub tag: String,
    pub digest: String,
    pub descriptors: Vec<OciDescriptor>,
}

pub fn is_artifact_digest(value: &str) -> bool {
    value.len() == 71
        && value.starts_with("sha256:")
        && value.as_bytes()[7..]
            .iter()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(b))
}

pub fn oci_scheme(registry: &str) -> &'static str {
    let host = registry.split(':').next().unwrap_or(registry);
    if host == "localhost" || host == "127.0.0.1" || host == "::1" {
        "http"
    } else {
        "https"
    }
}

pub fn split_bare(bare: &str) -> Result<(String, String), Diagnostic> {
    crate::project::check_artifact_ref(bare).map_err(|e| Diagnostic::new(Code::E108, e))?;
    let slash = bare.find('/').unwrap_or(bare.len());
    Ok((bare[..slash].to_string(), bare[slash + 1..].to_string()))
}

fn manifest_url(bare: &str, reference: &str) -> Result<(String, String), Diagnostic> {
    let (registry, repo) = split_bare(bare)?;
    let scheme = oci_scheme(&registry);
    Ok((
        format!("{scheme}://{registry}/v2/{repo}/manifests/{reference}"),
        repo,
    ))
}

fn blob_url(bare: &str, digest: &str) -> Result<String, Diagnostic> {
    let (registry, repo) = split_bare(bare)?;
    let scheme = oci_scheme(&registry);
    Ok(format!("{scheme}://{registry}/v2/{repo}/blobs/{digest}"))
}

pub trait ArtifactTransport: Send + Sync {
    fn get(&self, url: &str, accept: &str, cap: usize, what: &str) -> Result<Vec<u8>, Diagnostic>;
}

static ARTIFACT_TRANSPORT: std::sync::Mutex<Option<std::sync::Arc<dyn ArtifactTransport>>> =
    std::sync::Mutex::new(None);

pub fn set_artifact_transport(transport: std::sync::Arc<dyn ArtifactTransport>) {
    let mut slot = ARTIFACT_TRANSPORT.lock().unwrap_or_else(|e| e.into_inner());
    *slot = Some(transport);
}

fn artifact_transport() -> std::sync::Arc<dyn ArtifactTransport> {
    {
        let slot = ARTIFACT_TRANSPORT.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(active) = slot.clone() {
            return active;
        }
    }
    std::sync::Arc::new(StdArtifactTransport)
}

fn http_get(url: &str, accept: &str, cap: usize, what: &str) -> Result<Vec<u8>, Diagnostic> {
    artifact_transport().get(url, accept, cap, what)
}

struct StdArtifactTransport;

#[cfg(target_arch = "wasm32")]
impl ArtifactTransport for StdArtifactTransport {
    fn get(&self, _url: &str, _accept: &str, _cap: usize, what: &str) -> Result<Vec<u8>, Diagnostic> {
        Err(Diagnostic::new(
            Code::E108,
            format!("artifact fetch is not available on this target ({what})"),
        ))
    }
}

#[cfg(not(target_arch = "wasm32"))]
impl ArtifactTransport for StdArtifactTransport {
    fn get(&self, url: &str, accept: &str, cap: usize, what: &str) -> Result<Vec<u8>, Diagnostic> {
        use std::io::{Read, Write};
        let rest = url.strip_prefix("http://").ok_or_else(|| {
            Diagnostic::new(
                Code::E108,
                format!("artifact origin unreachable ({what}: built-in transport needs http; https is served through the rnx CLI)"),
            )
        })?;
        let (authority, path) = match rest.find('/') {
            Some(i) => (&rest[..i], &rest[i..]),
            None => (rest, "/"),
        };
        let (host, port) = match authority.rsplit_once(':') {
            Some((h, p)) => match p.parse::<u16>() {
                Ok(n) => (h, n),
                Err(_) => (authority, 80),
            },
            None => (authority, 80),
        };
        if host.is_empty() {
            return Err(Diagnostic::new(Code::E108, format!("artifact origin unreachable ({what}: bad artifact url)")));
        }
        use std::net::ToSocketAddrs;
        let addr = format!("{host}:{port}");
        let target = addr
            .to_socket_addrs()
            .map_err(|e| Diagnostic::new(Code::E108, format!("artifact origin unreachable ({what}: {e})")))?
            .next()
            .ok_or_else(|| Diagnostic::new(Code::E108, format!("artifact origin unreachable ({what}: cannot resolve {addr})")))?;
        let mut stream = std::net::TcpStream::connect_timeout(&target, std::time::Duration::from_secs(5))
            .map_err(|e| Diagnostic::new(Code::E108, format!("artifact origin unreachable ({what}: {e})")))?;
        let _ = stream.set_read_timeout(Some(std::time::Duration::from_secs(30)));
        let _ = stream.set_write_timeout(Some(std::time::Duration::from_secs(30)));
        let request = format!("GET {path} HTTP/1.1\r\nHost: {host}\r\nAccept: {accept}\r\nUser-Agent: rnx\r\nConnection: close\r\n\r\n");
        stream
            .write_all(request.as_bytes())
            .map_err(|e| Diagnostic::new(Code::E108, format!("artifact origin unreachable ({what}: {e})")))?;
        let mut head = Vec::new();
        let mut byte = [0u8; 1];
        while !head.ends_with(b"\r\n\r\n") {
            match stream.read(&mut byte) {
                Ok(0) => break,
                Ok(_) => head.push(byte[0]),
                Err(e) => return Err(Diagnostic::new(Code::E108, format!("artifact origin unreachable ({what}: {e})"))),
            }
            if head.len() > 65536 {
                return Err(Diagnostic::new(Code::E108, format!("artifact origin unreachable ({what}: response header too large)")));
            }
        }
        let text = String::from_utf8_lossy(&head).into_owned();
        let mut lines = text.lines();
        let status_line = lines.next().unwrap_or_default();
        let status = status_line
            .split_whitespace()
            .nth(1)
            .and_then(|s| s.parse::<u16>().ok())
            .ok_or_else(|| Diagnostic::new(Code::E108, format!("artifact origin unreachable ({what}: bad status line)")))?;
        if !(200..300).contains(&status) {
            return Err(Diagnostic::new(
                Code::E108,
                format!("artifact origin unreachable ({what} answered HTTP {status})"),
            ));
        }
        let mut content_length = None;
        let mut chunked = false;
        for line in lines {
            if let Some((name, value)) = line.split_once(':') {
                match name.trim().to_ascii_lowercase().as_str() {
                    "content-length" => content_length = value.trim().parse::<usize>().ok(),
                    "transfer-encoding" => chunked = value.to_ascii_lowercase().contains("chunked"),
                    _ => {}
                }
            }
        }
        let mut body = Vec::new();
        if chunked {
            loop {
                let mut line = Vec::new();
                while !line.ends_with(b"\r\n") {
                    match stream.read(&mut byte) {
                        Ok(0) => break,
                        Ok(_) => line.push(byte[0]),
                        Err(e) => return Err(Diagnostic::new(Code::E108, format!("artifact origin unreachable ({what}: {e})"))),
                    }
                    if line.len() > 32 {
                        return Err(Diagnostic::new(Code::E108, format!("artifact origin unreachable ({what}: bad chunk size)")));
                    }
                }
                let size_text = String::from_utf8_lossy(&line).trim().to_string();
                let size_text = size_text.split(';').next().unwrap_or("").trim();
                let size = usize::from_str_radix(size_text, 16)
                    .map_err(|_| Diagnostic::new(Code::E108, format!("artifact origin unreachable ({what}: bad chunk size)")))?;
                if size == 0 {
                    break;
                }
                if body.len() + size > cap + 1 {
                    return Err(Diagnostic::new(Code::E108, format!("artifact {what} exceeds its size cap")));
                }
                let mut chunk = vec![0u8; size];
                let mut read = 0usize;
                while read < size {
                    match stream.read(&mut chunk[read..]) {
                        Ok(0) => break,
                        Ok(n) => read += n,
                        Err(e) => return Err(Diagnostic::new(Code::E108, format!("artifact origin unreachable ({what}: {e})"))),
                    }
                }
                body.extend_from_slice(&chunk[..read]);
            }
        } else if let Some(n) = content_length {
            if n > cap {
                return Err(Diagnostic::new(Code::E108, format!("artifact {what} exceeds its size cap")));
            }
            let mut rest = vec![0u8; n];
            let mut read = 0usize;
            while read < n {
                match stream.read(&mut rest[read..]) {
                    Ok(0) => break,
                    Ok(m) => read += m,
                    Err(e) => return Err(Diagnostic::new(Code::E108, format!("artifact origin unreachable ({what}: {e})"))),
                }
            }
            rest.truncate(read);
            body = rest;
        } else {
            stream
                .read_to_end(&mut body)
                .map_err(|e| Diagnostic::new(Code::E108, format!("artifact origin unreachable ({what}: {e})")))?;
            if body.len() > cap {
                return Err(Diagnostic::new(Code::E108, format!("artifact {what} exceeds its size cap")));
            }
        }
        Ok(body)
    }
}
/// Fetch the index by an exact reference. Installs pass the pinned digest so a
/// moved `latest` tag cannot change what an older version resolves to.
pub fn fetch_index_at(bare: &str, reference: &str) -> Result<(Vec<u8>, String), Diagnostic> {
    let (url, _) = manifest_url(bare, reference)?;
    let bytes = http_get(
        &url,
        "application/vnd.oci.image.index.v1+json, application/vnd.docker.distribution.manifest.list.v2+json",
        OCI_INDEX_CAP,
        "index",
    )?;
    let digest = format!("sha256:{}", Sha256::hexdigest(&bytes));
    Ok((bytes, digest))
}

fn role_allowed(kind: &str, role: &str) -> bool {
    match kind {
        "binary" => role == "runtime" || role == "wasm" || role == "rust-bridge",
        "bindings" => role == "bindgen",
        "media" => role == "media",
        "sysroot" => role == "sysroot",
        _ => false,
    }
}

fn admitted_roles(kind: &str) -> &'static str {
    match kind {
        "binary" => "runtime, wasm, rust-bridge",
        "bindings" => "bindgen",
        "sysroot" => "sysroot",
        "media" => "media",
        _ => "none",
    }
}

pub(crate) fn valid_name(value: &str) -> bool {
    !value.is_empty()
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'.' || b == b'_' || b == b'-')
}

pub fn valid_target(value: &str) -> bool {
    let parts: Vec<&str> = value.split('-').collect();
    (parts.len() == 3 || parts.len() == 4)
        && parts
            .iter()
            .all(|p| !p.is_empty() && p.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_'))
}

pub(crate) fn valid_generator(value: &str) -> bool {
    let Some((name, version)) = value.split_once(' ') else {
        return false;
    };
    if !valid_name(name) {
        return false;
    }
    let core = version.split(['-', '+']).next().unwrap_or_default();
    let nums: Vec<&str> = core.split('.').collect();
    nums.len() == 3
        && nums
            .iter()
            .all(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
}

pub(crate) fn valid_upstream(value: &str) -> bool {
    let Some((name, digest)) = value.rsplit_once('@') else {
        return false;
    };
    let name_ok = match name.strip_prefix('@') {
        Some(rest) => rest
            .split_once('/')
            .is_some_and(|(scope, pkg)| valid_name(scope) && valid_name(pkg)),
        None => valid_name(name),
    };
    name_ok && is_artifact_digest(digest)
}

pub fn valid_title(value: &str) -> bool {
    !value.is_empty()
        && value != "."
        && value != ".."
        && !value.contains('/')
        && !value.contains('\\')
}

pub(crate) fn valid_annotation_key(value: &str) -> bool {
    !value.is_empty()
        && !value.contains("..")
        && value.bytes().all(|b| {
            b.is_ascii_alphanumeric() || b == b'.' || b == b'_' || b == b'-' || b == b'/'
        })
}

fn check_descriptor(bare: &str, item: &JsonValue) -> Result<OciDescriptor, Diagnostic> {
    let bad = |msg: String| Diagnostic::new(Code::E108, msg);
    let obj = match item {
        JsonValue::Object(_) => item,
        _ => {
            return Err(bad(format!(
                "E108: artifact descriptor must be an object (ref `{bare}`)"
            )))
        }
    };
    let digest = obj
        .get("digest")
        .and_then(|d| d.as_str())
        .unwrap_or_default();
    if !is_artifact_digest(digest) {
        return Err(bad(format!(
            "E108: artifact descriptor carries a bad digest `{}` (ref `{bare}`; expected `sha256:<64 hex chars>`)",
            digest.chars().take(24).collect::<String>()
        )));
    }
    let ann = match obj.get("annotations") {
        Some(JsonValue::Object(_)) => obj.get("annotations").unwrap(),
        _ => {
            return Err(bad(format!(
                "E108: artifact descriptor {digest} carries no annotations (ref `{bare}`)"
            )));
        }
    };
    let str_field = |key: &str| ann.get(key).and_then(|v| v.as_str()).unwrap_or_default();
    let kind = str_field("run.rasmalai.kind");
    let role = str_field("run.rasmalai.role");
    let target = str_field("run.rasmalai.target");
    let generator = str_field("run.rasmalai.generator");
    let upstream = str_field("run.rasmalai.upstream");
    let title = str_field("org.opencontainers.image.title");
    if kind != "binary" && kind != "bindings" && kind != "media" && kind != "sysroot" {
        return Err(bad(format!(
            "E108: artifact descriptor {digest} carries a bad run.rasmalai.kind `{}` (ref `{bare}`; expected `binary`, `bindings`, `media` or `sysroot`)",
            if kind.is_empty() { "missing" } else { kind }
        )));
    }
    if !role_allowed(kind, role) {
        let admitted = admitted_roles(kind);
        return Err(bad(format!(
            "E108: artifact descriptor {digest} carries a bad run.rasmalai.role `{}` (ref `{bare}`; kind `{kind}` admits roles {admitted})",
            if role.is_empty() { "missing" } else { role }
        )));
    }
    if !valid_target(target) {
        return Err(bad(format!(
            "E108: artifact descriptor {digest} carries a bad run.rasmalai.target `{}` (ref `{bare}`; expected an arch-vendor-os-env triple)",
            if target.is_empty() { "missing" } else { target }
        )));
    }
    if !valid_generator(generator) {
        return Err(bad(format!(
            "E108: artifact descriptor {digest} carries a bad run.rasmalai.generator `{}` (ref `{bare}`; expected `<name> <semver>`)",
            if generator.is_empty() { "missing" } else { generator }
        )));
    }
    if !valid_upstream(upstream) {
        return Err(bad(format!(
            "E108: artifact descriptor {digest} carries a bad run.rasmalai.upstream `{}` (ref `{bare}`; expected `<name>@sha256:<hex>`)",
            if upstream.is_empty() { "missing" } else { upstream }
        )));
    }
    if !valid_title(title) {
        return Err(bad(format!(
            "E108: artifact descriptor {digest} carries a bad org.opencontainers.image.title `{}` (ref `{bare}`; expected a plain filename)",
            if title.is_empty() { "missing" } else { title }
        )));
    }
    let (os, architecture) = match obj.get("platform") {
        None => (None, None),
        Some(JsonValue::Object(_)) => {
            let plat = obj.get("platform").unwrap();
            let os = plat.get("os").and_then(|v| v.as_str()).unwrap_or_default();
            let architecture = plat
                .get("architecture")
                .and_then(|v| v.as_str())
                .unwrap_or_default();
            if os.is_empty() || architecture.is_empty() {
                return Err(bad(format!(
                    "E108: artifact descriptor {digest} carries a bad platform (ref `{bare}`; expected `os` and `architecture`)"
                )));
            }
            (Some(os.to_string()), Some(architecture.to_string()))
        }
        Some(_) => {
            return Err(bad(format!(
                "E108: artifact descriptor {digest} carries a bad platform (ref `{bare}`; expected `os` and `architecture`)"
            )));
        }
    };
    Ok(OciDescriptor {
        digest: digest.to_string(),
        role: role.to_string(),
        title: title.to_string(),
        kind: kind.to_string(),
        target: target.to_string(),
        generator: generator.to_string(),
        upstream: upstream.to_string(),
        os,
        architecture,
    })
}

pub fn parse_index(
    bare: &str,
    tag: &str,
    bytes: &[u8],
    asserted: &str,
) -> Result<OciIndex, Diagnostic> {
    let served = format!("sha256:{}", Sha256::hexdigest(bytes));
    if served != asserted {
        return Err(Diagnostic::new(
            Code::E108,
            format!("E108: artifact digest mismatch (asserted {asserted}, origin serves {served} for `{bare}`)"),
        ));
    }
    let doc = parse_json(bytes).map_err(|_| {
        Diagnostic::new(
            Code::E108,
            format!("E108: artifact index is not valid JSON (ref `{bare}`)"),
        )
    })?;
    let manifests = match doc.get("manifests").and_then(|m| m.as_array()) {
        Some(items) if !items.is_empty() => items,
        _ => {
            return Err(Diagnostic::new(
                Code::E108,
                format!("E108: artifact index carries no manifests (ref `{bare}`)"),
            ));
        }
    };
    let mut descriptors = Vec::new();
    for item in manifests {
        descriptors.push(check_descriptor(bare, item)?);
    }
    Ok(OciIndex {
        bare: bare.to_string(),
        tag: tag.to_string(),
        digest: served,
        descriptors,
    })
}

fn canonical_os(os: &str) -> &str {
    match os {
        "macos" | "darwin" => "darwin",
        "linux" => "linux",
        "windows" => "windows",
        other => other,
    }
}

fn canonical_arch(arch: &str) -> &str {
    match arch {
        "x86_64" => "amd64",
        "aarch64" => "arm64",
        "wasm32" => "wasm32",
        other => other,
    }
}

pub fn descriptor_matches(os: &str, arch: &str, descriptor: &OciDescriptor) -> bool {
    match (&descriptor.os, &descriptor.architecture) {
        (None, None) => true,
        (Some(o), Some(a)) => canonical_os(os) == o.as_str() && canonical_arch(arch) == a.as_str(),
        _ => false,
    }
}

pub fn select_for_host<'a>(index: &'a OciIndex, os: &str, arch: &str) -> Vec<&'a OciDescriptor> {
    let mut out: Vec<&OciDescriptor> = index
        .descriptors
        .iter()
        .filter(|d| descriptor_matches(os, arch, d))
        .collect();
    out.sort_by(|a, b| a.digest.cmp(&b.digest));
    out
}

pub fn select_for_host_titles<'a>(
    index: &'a OciIndex,
    os: &str,
    arch: &str,
    titles: &BTreeSet<String>,
) -> Vec<&'a OciDescriptor> {
    let mut out: Vec<&OciDescriptor> = index
        .descriptors
        .iter()
        .filter(|d| descriptor_matches(os, arch, d) && titles.contains(&d.title))
        .collect();
    out.sort_by(|a, b| a.digest.cmp(&b.digest));
    out
}

pub fn fetch_manifest(bare: &str, digest: &str) -> Result<JsonValue, Diagnostic> {
    let (url, _) = manifest_url(bare, digest)?;
    let bytes = http_get(
        &url,
        "application/vnd.oci.image.manifest.v1+json",
        OCI_MANIFEST_CAP,
        "manifest",
    )?;
    let served = format!("sha256:{}", Sha256::hexdigest(&bytes));
    if served != digest {
        return Err(Diagnostic::new(
            Code::E108,
            format!(
                "E108: artifact manifest mismatch (descriptor {digest}, origin serves {served})"
            ),
        ));
    }
    parse_json(&bytes).map_err(|_| {
        Diagnostic::new(
            Code::E108,
            format!("E108: artifact manifest is not valid JSON (digest {digest})"),
        )
    })
}

pub fn manifest_layer_digests(manifest: &JsonValue) -> Result<Vec<String>, Diagnostic> {
    let layers = match manifest.get("layers").and_then(|l| l.as_array()) {
        Some(layers) if !layers.is_empty() => layers,
        _ => {
            return Err(Diagnostic::new(
                Code::E108,
                "E108: artifact manifest carries no layers".to_string(),
            ));
        }
    };
    let mut out = Vec::new();
    for layer in layers {
        match layer.get("digest").and_then(|d| d.as_str()) {
            Some(digest) if is_artifact_digest(digest) => out.push(digest.to_string()),
            _ => {
                return Err(Diagnostic::new(
                    Code::E108,
                    "E108: artifact manifest layer carries a bad digest".to_string(),
                ));
            }
        }
    }
    Ok(out)
}

pub fn fetch_manifest_ref(bare: &str, reference: &str) -> Result<(Vec<u8>, String), Diagnostic> {
    let (url, _) = manifest_url(bare, reference)?;
    let bytes = http_get(
        &url,
        "application/vnd.oci.image.index.v1+json, application/vnd.oci.image.manifest.v1+json, application/vnd.docker.distribution.manifest.list.v2+json, application/vnd.docker.distribution.manifest.v2+json",
        OCI_MANIFEST_CAP,
        "manifest",
    )?;
    let digest = format!("sha256:{}", Sha256::hexdigest(&bytes));
    Ok((bytes, digest))
}

fn split_patch_ref(reference: &str) -> Result<(String, String), Diagnostic> {
    if reference.trim().is_empty() {
        return Err(Diagnostic::new(Code::E108, "patch OCI reference is empty"));
    }
    let (bare, tag) = if let Some((bare, digest)) = reference.rsplit_once('@') {
        (bare, digest.to_string())
    } else if let Some(pos) = reference.rfind(':') {
        let slash = reference.rfind('/').unwrap_or(0);
        if pos > slash {
            (&reference[..pos], reference[pos + 1..].to_string())
        } else {
            (reference, "latest".to_string())
        }
    } else {
        (reference, "latest".to_string())
    };
    split_bare(bare)?;
    Ok((bare.to_string(), tag))
}

fn extract_patch_layer(bytes: &[u8], dest: &Path) -> Result<(), Diagnostic> {
    let reader: Box<dyn Read> = if bytes.starts_with(&[0x1f, 0x8b]) {
        Box::new(GzDecoder::new(Cursor::new(bytes)))
    } else {
        Box::new(Cursor::new(bytes))
    };
    let mut archive = tar::Archive::new(reader);
    let entries = archive.entries().map_err(|e| {
        Diagnostic::new(Code::E108, format!("patch OCI layer is not a tar archive: {e}"))
    })?;
    for entry in entries {
        let mut entry = entry.map_err(|e| {
            Diagnostic::new(Code::E108, format!("patch OCI layer is unreadable: {e}"))
        })?;
        let path = entry.path().map_err(|e| {
            Diagnostic::new(Code::E108, format!("patch OCI layer has a bad entry path: {e}"))
        })?;
        if path.components().any(|c| {
            matches!(c, Component::ParentDir | Component::RootDir | Component::Prefix(_))
        }) {
            return Err(Diagnostic::new(
                Code::E108,
                format!("patch OCI layer entry `{}` escapes the extraction root", path.display()),
            ));
        }
        entry.unpack_in(dest).map_err(|e| {
            Diagnostic::new(Code::E108, format!("cannot extract patch OCI layer: {e}"))
        })?;
    }
    Ok(())
}

const STALE_PATCH_TMP: std::time::Duration = std::time::Duration::from_secs(24 * 60 * 60);

fn unique_patch_tmp_suffix() -> String {
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    format!("{}-{nanos}-{n}", std::process::id())
}

fn clear_stale_patch_tmps(cache: &Path) {
    let Ok(entries) = std::fs::read_dir(cache) else {
        return;
    };
    let now = std::time::SystemTime::now();
    for entry in entries.flatten() {
        let Some(name) = entry.file_name().to_str().map(str::to_string) else {
            continue;
        };
        if !name.starts_with(".tmp-") {
            continue;
        }
        let path = entry.path();
        let Ok(meta) = std::fs::symlink_metadata(&path) else {
            continue;
        };
        if !meta.file_type().is_dir() {
            continue;
        }
        let top = meta.modified().unwrap_or(std::time::SystemTime::UNIX_EPOCH);
        if now.duration_since(top).is_ok_and(|age| age <= STALE_PATCH_TMP) {
            continue;
        }
        let newest = sysroot::store::tree_newest_mtime(&path).unwrap_or(top);
        if now.duration_since(newest).is_ok_and(|age| age > STALE_PATCH_TMP) {
            let _ = std::fs::remove_dir_all(&path);
        }
    }
}

pub fn fetch_patch_artifact(
    reference: &str,
    cache: &Path,
    kind: &str,
) -> Result<PathBuf, Diagnostic> {
    let (bare, tag) = split_patch_ref(reference)?;
    let (bytes, digest) = fetch_manifest_ref(&bare, &tag)?;
    let hex = digest.strip_prefix("sha256:").unwrap_or(&digest);
    let dest = cache.join(format!(
        "{kind}-{hex}-{}-{}",
        std::env::consts::OS,
        std::env::consts::ARCH
    ));
    if dest.is_dir() {
        return Ok(dest);
    }
    let doc = parse_json(&bytes).map_err(|_| {
        Diagnostic::new(Code::E108, format!("patch manifest for `{reference}` is not valid JSON"))
    })?;
    let mut layers = Vec::new();
    if let Some(items) = doc.get("manifests").and_then(|m| m.as_array()) {
        let host_os = canonical_os(std::env::consts::OS);
        let host_arch = canonical_arch(std::env::consts::ARCH);
        let mut selected = Vec::new();
        for item in items {
            let platform = item.get("platform");
            let os = platform.and_then(|p| p.get("os")).and_then(|v| v.as_str());
            let arch = platform
                .and_then(|p| p.get("architecture"))
                .and_then(|v| v.as_str());
            let matches = match (os, arch) {
                (None, None) => true,
                (Some(os), Some(arch)) => os == host_os && arch == host_arch,
                _ => false,
            };
            if matches
                && let Some(digest) = item.get("digest").and_then(|v| v.as_str())
            {
                selected.push(digest.to_string());
            }
        }
        if selected.is_empty() {
            return Err(Diagnostic::new(
                Code::E108,
                format!(
                    "patch OCI artifact `{reference}` has no manifest for {host_os}/{host_arch}"
                ),
            ));
        }
        for digest in selected {
            let manifest = fetch_manifest(&bare, &digest)?;
            layers.extend(manifest_layer_digests(&manifest)?);
        }
    } else {
        layers = manifest_layer_digests(&doc)?;
    }
    if layers.is_empty() {
        return Err(Diagnostic::new(
            Code::E108,
            format!("patch OCI artifact `{reference}` carries no layers"),
        ));
    }
    clear_stale_patch_tmps(cache);
    let tmp = cache.join(format!(".tmp-{hex}-{}", unique_patch_tmp_suffix()));
    let _ = std::fs::remove_dir_all(&tmp);
    std::fs::create_dir_all(&tmp).map_err(|e| {
        Diagnostic::new(Code::E108, format!("cannot create `{}`: {e}", tmp.display()))
    })?;
    for layer in layers {
        let bytes = match fetch_blob(&bare, &layer) {
            Ok(bytes) => bytes,
            Err(e) => {
                let _ = std::fs::remove_dir_all(&tmp);
                return Err(e);
            }
        };
        if let Err(e) = extract_patch_layer(&bytes, &tmp) {
            let _ = std::fs::remove_dir_all(&tmp);
            return Err(e);
        }
    }
    if dest.is_dir() {
        let _ = std::fs::remove_dir_all(&tmp);
        return Ok(dest);
    }
    if dest.exists() {
        if let Err(e) = std::fs::remove_dir_all(&dest) {
            let _ = std::fs::remove_dir_all(&tmp);
            return Err(Diagnostic::new(
                Code::E108,
                format!("cannot replace `{}`: {e}", dest.display()),
            ));
        }
    }
    if let Some(parent) = dest.parent() {
        std::fs::create_dir_all(parent).map_err(|e| {
            let _ = std::fs::remove_dir_all(&tmp);
            Diagnostic::new(Code::E108, format!("cannot create `{}`: {e}", parent.display()))
        })?;
    }
    if let Err(e) = std::fs::rename(&tmp, &dest) {
        let _ = std::fs::remove_dir_all(&tmp);
        return Err(Diagnostic::new(
            Code::E108,
            format!("cannot move patch artifact into `{}`: {e}", dest.display()),
        ));
    }
    Ok(dest)
}

pub fn fetch_blob(bare: &str, digest: &str) -> Result<Vec<u8>, Diagnostic> {
    let url = blob_url(bare, digest)?;
    let bytes = http_get(&url, "application/octet-stream", OCI_BLOB_CAP, "blob")?;
    let served = format!("sha256:{}", Sha256::hexdigest(&bytes));
    if served != digest {
        return Err(Diagnostic::new(
            Code::E108,
            format!("E108: artifact blob mismatch (expected {digest}, origin serves {served})"),
        ));
    }
    Ok(bytes)
}

pub fn sysroot_oci() -> String {
    match std::env::var("RNX_SYSROOT_OCI") {
        Ok(value) if !value.trim().is_empty() => value.trim().to_string(),
        _ => "ghcr.io/rovelstars/rnx-sysroot".to_string(),
    }
}

pub fn sysroot_tag(version: &str, triple: &str) -> String {
    format!("rnx-{version}-{triple}")
}

#[derive(Debug, Clone)]
pub struct DownloadedSysroot {
    pub dir: PathBuf,
    pub digest: String,
    pub target: String,
    pub index_digest: String,
    pub manifest_digest: String,
}

fn pack_error(context: &str, err: Diagnostic) -> Diagnostic {
    let message = err.message.strip_prefix("E108: ").unwrap_or(&err.message);
    Diagnostic::new(Code::E124, format!("{context}: {message}"))
}

fn clean_extract_path(rel: &str, what: &str) -> Result<(), Diagnostic> {
    sysroot::pack::validate_rel_path(rel).map_err(|e| {
        Diagnostic::new(
            Code::E124,
            format!("target pack {what} `{rel}` is unsafe: {e}"),
        )
    })
}

pub fn extract_pack_archive(bytes: &[u8], dest: &Path) -> Result<(), Diagnostic> {
    let bad = |message: String| Diagnostic::new(Code::E124, message);
    let reader: Box<dyn Read> = if bytes.starts_with(&[0x1f, 0x8b]) {
        Box::new(GzDecoder::new(Cursor::new(bytes)))
    } else {
        Box::new(Cursor::new(bytes))
    };
    let mut archive = tar::Archive::new(reader);
    let entries = archive
        .entries()
        .map_err(|e| bad(format!("target pack archive is not a tar stream: {e}")))?;
    for entry in entries {
        let mut entry =
            entry.map_err(|e| bad(format!("target pack archive is unreadable: {e}")))?;
        let path = entry
            .path()
            .map_err(|e| bad(format!("target pack archive entry has a bad path: {e}")))?;
        let rel = path.to_string_lossy().replace('\\', "/");
        let kind = entry.header().entry_type();
        match kind {
            tar::EntryType::Regular | tar::EntryType::Continuous | tar::EntryType::Directory => {
                clean_extract_path(&rel, "archive entry")?;
            }
            tar::EntryType::Symlink => {
                return Err(bad(format!(
                    "target pack archive entry `{rel}` is a symlink; packs carry plain files only"
                )));
            }
            tar::EntryType::Link => {
                let target = entry
                    .link_name()
                    .map_err(|e| bad(format!("target pack archive entry `{rel}` has a bad link: {e}")))?
                    .map(|name| name.to_string_lossy().replace('\\', "/"));
                let Some(target) = target else {
                    return Err(bad(format!(
                        "target pack archive entry `{rel}` is a hardlink with no target"
                    )));
                };
                clean_extract_path(&target, "hardlink target")?;
            }
            tar::EntryType::XHeader
            | tar::EntryType::XGlobalHeader
            | tar::EntryType::GNULongName
            | tar::EntryType::GNULongLink => continue,
            other => {
                return Err(bad(format!(
                    "target pack archive entry `{rel}` has unsupported type `{other:?}`"
                )));
            }
        }
        entry.unpack_in(dest).map_err(|e| {
            bad(format!("cannot extract target pack archive entry `{rel}`: {e}"))
        })?;
    }
    Ok(())
}

pub fn download_sysroot(
    bare: &str,
    tag: &str,
    triple: &str,
    expected: Option<&str>,
) -> Result<DownloadedSysroot, Diagnostic> {
    let context = format!("target pack image `{bare}:{tag}`");
    let (index_bytes, index_digest) = fetch_manifest_ref(bare, tag)
        .map_err(|e| pack_error(&context, e))?;
    let index = parse_index(bare, tag, &index_bytes, &index_digest)
        .map_err(|e| pack_error(&context, e))?;
    let descriptor = index
        .descriptors
        .iter()
        .find(|descriptor| descriptor.role == "sysroot" && descriptor.target == triple)
        .ok_or_else(|| {
            Diagnostic::new(
                Code::E124,
                format!("{context} carries no `sysroot` manifest for target `{triple}`"),
            )
        })?
        .clone();
    let (manifest_bytes, manifest_digest) = fetch_manifest_ref(bare, &descriptor.digest)
        .map_err(|e| pack_error(&context, e))?;
    if manifest_digest != descriptor.digest {
        return Err(Diagnostic::new(
            Code::E124,
            format!(
                "{context}: manifest digest mismatch (descriptor {}, origin serves {manifest_digest})",
                descriptor.digest
            ),
        ));
    }
    let manifest = parse_json(&manifest_bytes)
        .map_err(|_| Diagnostic::new(Code::E124, format!("{context}: manifest is not valid JSON")))?;
    let layers = manifest_layer_digests(&manifest)
        .map_err(|e| pack_error(&context, e))?;
    if layers.len() != 1 {
        return Err(Diagnostic::new(
            Code::E124,
            format!(
                "{context}: expected one sysroot layer, found {}",
                layers.len()
            ),
        ));
    }
    let blob = fetch_blob(bare, &layers[0]).map_err(|e| pack_error(&context, e))?;
    let store = sysroot::store::Store::default_store();
    let dir = store
        .staging_dir()
        .map_err(|e| e.diagnostic())?;
    if let Err(e) = extract_pack_archive(&blob, &dir) {
        let _ = std::fs::remove_dir_all(&dir);
        return Err(e);
    }
    let pack = match sysroot::pack::Pack::load(&dir) {
        Ok(pack) => pack,
        Err(e) => {
            let _ = std::fs::remove_dir_all(&dir);
            return Err(e.diagnostic());
        }
    };
    if pack.target.triple != triple {
        let _ = std::fs::remove_dir_all(&dir);
        return Err(Diagnostic::new(
            Code::E124,
            format!(
                "{context}: pack target `{}` does not match requested `{triple}`",
                pack.target.triple
            ),
        ));
    }
    let digest = pack.manifest.integrity.digest.clone();
    if let Some(want) = expected
        && want != digest
    {
        let _ = std::fs::remove_dir_all(&dir);
        return Err(Diagnostic::new(
            Code::E124,
            format!("{context}: digest mismatch (expected {want}, pack is {digest})"),
        ));
    }
    Ok(DownloadedSysroot {
        dir,
        digest,
        target: pack.target.triple.clone(),
        index_digest,
        manifest_digest,
    })
}

pub fn archive_pack_dir(dir: &Path) -> Result<Vec<u8>, Diagnostic> {
    let files = sysroot::pack::pack_files(dir).map_err(|e| e.diagnostic())?;
    let mut tar = tar::Builder::new(Vec::new());
    for rel in files {
        let bytes = std::fs::read(dir.join(&rel)).map_err(|e| {
            Diagnostic::new(Code::E124, format!("cannot read `{rel}` for the pack archive: {e}"))
        })?;
        let mut header = tar::Header::new_gnu();
        header.set_size(bytes.len() as u64);
        header.set_mode(0o644);
        header.set_uid(0);
        header.set_gid(0);
        header.set_mtime(0);
        header.set_cksum();
        tar.append_data(&mut header, &rel, bytes.as_slice()).map_err(|e| {
            Diagnostic::new(Code::E124, format!("cannot add `{rel}` to the pack archive: {e}"))
        })?;
    }
    let tar_bytes = tar
        .into_inner()
        .map_err(|e| Diagnostic::new(Code::E124, format!("cannot finish the pack archive: {e}")))?;
    let mut encoder =
        flate2::GzBuilder::new().mtime(0).write(Vec::new(), flate2::Compression::best());
    encoder
        .write_all(&tar_bytes)
        .map_err(|e| Diagnostic::new(Code::E124, format!("cannot gzip the pack archive: {e}")))?;
    encoder
        .finish()
        .map_err(|e| Diagnostic::new(Code::E124, format!("cannot gzip the pack archive: {e}")))
}

#[derive(Debug, Clone, Default)]
pub struct AssembleInput {
    pub role: String,
    pub title: String,
    pub kind: String,
    pub target: String,
    pub platform: Option<(String, String)>,
    pub generator: String,
    pub upstream: String,
    pub source: Option<String>,
    pub bytes: Vec<u8>,
    pub annotations: BTreeMap<String, String>,
    pub layer_media_type: Option<String>,
}

#[derive(Debug, Clone)]
pub struct Assembly {
    pub index_bytes: Vec<u8>,
    pub digest: String,
    pub manifests: Vec<(String, Vec<u8>)>,
    pub blobs: Vec<(String, Vec<u8>)>,
}

pub fn platform_for_triple(triple: &str) -> Option<(String, String)> {
    let parts: Vec<&str> = triple.split('-').collect();
    if parts.len() < 3 || parts.len() > 4 || parts.iter().any(|p| p.is_empty()) {
        return None;
    }
    let arch = match parts[0] {
        "x86_64" => "amd64".to_string(),
        "aarch64" => "arm64".to_string(),
        "wasm32" => "wasm32".to_string(),
        other if valid_name(other) => other.to_string(),
        _ => return None,
    };
    let os = match parts[2] {
        "macos" | "darwin" => "darwin".to_string(),
        "linux" => "linux".to_string(),
        "windows" => "windows".to_string(),
        other if valid_name(other) => other.to_string(),
        _ => return None,
    };
    Some((os, arch))
}

fn json_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            _ => out.push(c),
        }
    }
    out
}

pub fn assemble_index(inputs: &[AssembleInput]) -> Result<Assembly, Diagnostic> {
    if inputs.is_empty() {
        return Err(Diagnostic::new(
            Code::E108,
            "cannot assemble an artifact image with no files (stage per-target blobs under `.rnx-cache/publish/` or declare `bindgen.outputs` first)",
        ));
    }
    let bad = |msg: String| Diagnostic::new(Code::E108, msg);
    let mut layers: Vec<(String, AssembleInput)> = Vec::with_capacity(inputs.len());
    for input in inputs {
        if !role_allowed(&input.kind, &input.role) {
            return Err(bad(format!(
                "cannot assemble `{}`: kind `{}` admits roles {}, not `{}`",
                input.title,
                input.kind,
                admitted_roles(&input.kind),
                input.role,
            )));
        }
        if !valid_target(&input.target) {
            return Err(bad(format!(
                "cannot assemble `{}`: bad target `{}` (expected an arch-vendor-os-env triple)",
                input.title, input.target,
            )));
        }
        if !valid_generator(&input.generator) {
            return Err(bad(format!(
                "cannot assemble `{}`: bad generator `{}` (expected `<name> <semver>`)",
                input.title, input.generator,
            )));
        }
        if !valid_upstream(&input.upstream) {
            return Err(bad(format!(
                "cannot assemble `{}`: bad upstream `{}` (expected `<name>@sha256:<hex>`)",
                input.title, input.upstream,
            )));
        }
        if !valid_title(&input.title) {
            return Err(bad(format!(
                "cannot assemble `{}`: bad title (expected a plain filename)",
                input.title,
            )));
        }
        if let Some((os, arch)) = &input.platform
            && (os.is_empty() || arch.is_empty())
        {
            return Err(bad(format!(
                "cannot assemble `{}`: bad platform (expected `os` and `architecture`)",
                input.title,
            )));
        }
        let hex = Sha256::hexdigest(&input.bytes);
        layers.push((format!("sha256:{hex}"), input.clone()));
    }
    layers.sort_by(|a, b| a.0.cmp(&b.0));
    let config_bytes = b"{}".to_vec();
    let config_digest = format!("sha256:{}", Sha256::hexdigest(&config_bytes));
    let mut blob_map: BTreeMap<String, Vec<u8>> = BTreeMap::new();
    blob_map.insert(config_digest.clone(), config_bytes);
    let mut descriptors: Vec<String> = Vec::with_capacity(layers.len());
    let mut manifests: Vec<(String, Vec<u8>)> = Vec::with_capacity(layers.len());
    for (blob_digest, input) in &layers {
        blob_map.insert(blob_digest.clone(), input.bytes.clone());
        let manifest_annotations = input
            .source
            .as_deref()
            .map(|source| {
                format!(
                    ", \"annotations\": {{\"org.opencontainers.image.source\": \"{}\"}}",
                    json_escape(source)
                )
            })
            .unwrap_or_default();
        let layer_media_type = input
            .layer_media_type
            .as_deref()
            .unwrap_or("application/vnd.oci.image.layer.v1.tar");
        let manifest = format!(
            "{{\"schemaVersion\": 2, \"mediaType\": \"application/vnd.oci.image.manifest.v1+json\", \"config\": {{\"mediaType\": \"application/vnd.oci.image.config.v1+json\", \"digest\": \"{config_digest}\", \"size\": 2}}, \"layers\": [{{\"mediaType\": \"{}\", \"digest\": \"{blob_digest}\", \"size\": {}}}]{} }}",
            json_escape(layer_media_type),
            input.bytes.len(),
            manifest_annotations
        );
        let manifest_digest = format!("sha256:{}", Sha256::hexdigest(manifest.as_bytes()));
        let platform = match &input.platform {
            Some((os, arch)) => format!(
                ", \"platform\": {{\"os\": \"{}\", \"architecture\": \"{}\"}}",
                json_escape(os),
                json_escape(arch)
            ),
            None => String::new(),
        };
        let mut ann: BTreeMap<&str, &str> = BTreeMap::new();
        ann.insert("org.opencontainers.image.title", &input.title);
        ann.insert("run.rasmalai.generator", &input.generator);
        ann.insert("run.rasmalai.kind", &input.kind);
        ann.insert("run.rasmalai.role", &input.role);
        ann.insert("run.rasmalai.target", &input.target);
        ann.insert("run.rasmalai.upstream", &input.upstream);
        if let Some(source) = input.source.as_deref() {
            ann.insert("org.opencontainers.image.source", source);
        }
        for (key, value) in &input.annotations {
            if !valid_annotation_key(key)
                || value.is_empty()
                || value.chars().any(char::is_control)
            {
                return Err(bad(format!(
                    "cannot assemble `{}`: bad extra annotation `{key}` (expected a plain key and a single-line value)",
                    input.title,
                )));
            }
            if let Some(standard) = ann.get(key.as_str()) {
                return Err(bad(format!(
                    "cannot assemble `{}`: extra annotation `{key}` conflicts with the standard annotation `{standard}`",
                    input.title,
                )));
            }
            ann.insert(key.as_str(), value.as_str());
        }
        let ann_json: Vec<String> = ann
            .iter()
            .map(|(k, v)| format!("\"{}\": \"{}\"", json_escape(k), json_escape(v)))
            .collect();
        descriptors.push(format!(
            "{{\"mediaType\": \"application/vnd.oci.image.manifest.v1+json\", \"digest\": \"{manifest_digest}\", \"size\": {}{}, \"annotations\": {{{}}}}}",
            manifest.as_bytes().len(),
            platform,
            ann_json.join(", ")
        ));
        manifests.push((manifest_digest, manifest.into_bytes()));
    }
    descriptors.sort();
    let annotations = inputs
        .iter()
        .find_map(|input| input.source.as_deref())
        .map(|source| {
            format!(
                ", \"annotations\": {{\"org.opencontainers.image.source\": \"{}\"}}",
                json_escape(source)
            )
        })
        .unwrap_or_default();
    let index = format!(
        "{{\"schemaVersion\": 2, \"manifests\": [{}]{annotations}}}",
        descriptors.join(", ")
    );
    let index_bytes = index.into_bytes();
    let digest = format!("sha256:{}", Sha256::hexdigest(&index_bytes));
    let blobs: Vec<(String, Vec<u8>)> = blob_map.into_iter().collect();
    Ok(Assembly { index_bytes, digest, manifests, blobs })
}

pub fn assembly_blob_hexes(assembly: &Assembly) -> BTreeSet<String> {
    let mut hexes = BTreeSet::new();
    for (digest, _) in assembly.blobs.iter().chain(assembly.manifests.iter()) {
        if let Some(hex) = digest.strip_prefix("sha256:") {
            hexes.insert(hex.to_string());
        }
    }
    hexes
}

fn artifact_file_path(
    pkg_dir: &Path,
    role: &str,
    title: &str,
    index: usize,
    layers: usize,
) -> Option<PathBuf> {
    linked_artifact_path(pkg_dir, role, title, index, layers)
}

pub fn project_artifact_cache(pkg_dir: &Path) -> PathBuf {
    pkg_dir.join(".rnx-cache").join("artifacts")
}

pub fn project_blob_path(pkg_dir: &Path, hex: &str) -> PathBuf {
    project_artifact_cache(pkg_dir).join("blobs").join(hex)
}

pub fn global_blob_path(hex: &str) -> PathBuf {
    crate::cache::global_cache_dir().join("artifacts").join(hex)
}

pub fn linked_artifact_path(
    pkg_dir: &Path,
    role: &str,
    title: &str,
    index: usize,
    layers: usize,
) -> Option<PathBuf> {
    if role.contains('/') || role.contains('\\') || role.is_empty() {
        return None;
    }
    let file = if layers == 1 {
        title.to_string()
    } else {
        format!("{title}.{index}")
    };
    let path = project_artifact_cache(pkg_dir).join(role).join(&file);
    if path
        .components()
        .any(|c| matches!(c, std::path::Component::ParentDir))
    {
        return None;
    }
    Some(path)
}

fn place_blob(pkg_dir: &Path, hex: &str, bytes: &[u8]) {
    for path in [project_blob_path(pkg_dir, hex), global_blob_path(hex)] {
        if path.is_file() {
            continue;
        }
        if let Some(parent) = path.parent()
            && std::fs::create_dir_all(parent).is_ok()
        {
            let _ = std::fs::write(&path, bytes);
        }
    }
}

fn cached_blob(pkg_dir: &Path, digest: &str) -> Option<Vec<u8>> {
    let hex = digest.strip_prefix("sha256:")?;
    let verify = |path: &Path| -> Option<Vec<u8>> {
        let bytes = std::fs::read(path).ok()?;
        if format!("sha256:{}", Sha256::hexdigest(&bytes)) != digest {
            let _ = std::fs::remove_file(path);
            return None;
        }
        Some(bytes)
    };
    let project = project_blob_path(pkg_dir, hex);
    if let Some(bytes) = verify(&project) {
        eprintln!("notice: using cached artifact blob {digest} (fetch skipped)");
        return Some(bytes);
    }
    let global = global_blob_path(hex);
    if let Some(bytes) = verify(&global) {
        eprintln!("notice: using cached artifact blob {digest} (fetch skipped)");
        if let Some(parent) = project.parent()
            && std::fs::create_dir_all(parent).is_ok()
        {
            let _ = std::fs::write(&project, &bytes);
        }
        return Some(bytes);
    }
    None
}

pub fn ensure_artifacts(
    pkg_dir: &Path,
    bare: &str,
    asserted: &str,
    os: &str,
    arch: &str,
) -> Result<usize, Diagnostic> {
    ensure_artifacts_titles(pkg_dir, bare, asserted, os, arch, None)
}

pub fn ensure_artifacts_titles(
    pkg_dir: &Path,
    bare: &str,
    asserted: &str,
    os: &str,
    arch: &str,
    titles: Option<&BTreeSet<String>>,
) -> Result<usize, Diagnostic> {
    let (bytes, _) = fetch_index_at(bare, asserted)?;
    let index = parse_index(bare, asserted, &bytes, asserted)?;
    let selected = match titles {
        Some(titles) => select_for_host_titles(&index, os, arch, titles),
        None => select_for_host(&index, os, arch),
    };
    if let Some(titles) = titles
        && selected.is_empty()
    {
        let listed: Vec<String> = titles.iter().cloned().collect();
        return Err(Diagnostic::new(
            Code::E108,
            format!(
                "artifact image `{bare}` has none of the required titles for {os}/{arch}: {}",
                listed.join(", ")
            ),
        ));
    }
    let manifests: Vec<(OciDescriptor, Vec<String>)> = selected
        .into_iter()
        .map(|d| {
            let manifest = fetch_manifest(bare, &d.digest)?;
            let layers = manifest_layer_digests(&manifest)?;
            Ok((d.clone(), layers))
        })
        .collect::<Result<Vec<_>, Diagnostic>>()?;
    let mut jobs: Vec<(OciDescriptor, String, usize, usize)> = Vec::new();
    for (descriptor, layers) in &manifests {
        for (i, digest) in layers.iter().enumerate() {
            jobs.push((descriptor.clone(), digest.clone(), i, layers.len()));
        }
    }
    let mut unique_digests: Vec<&String> = Vec::new();
    let mut seen_digests: BTreeSet<&String> = BTreeSet::new();
    for (_, digest, _, _) in &jobs {
        if seen_digests.insert(digest) {
            unique_digests.push(digest);
        }
    }
    let mut blobs: BTreeMap<String, Vec<u8>> = BTreeMap::new();
    let mut missing: Vec<String> = Vec::new();
    for digest in &unique_digests {
        match cached_blob(pkg_dir, digest) {
            Some(bytes) => {
                blobs.insert((*digest).clone(), bytes);
            }
            None => missing.push((*digest).clone()),
        }
    }
    let width = OCI_FETCH_WIDTH.min(missing.len().max(1));
    let next = std::sync::atomic::AtomicUsize::new(0);
    let slots: Vec<std::sync::Mutex<Option<Result<Vec<u8>, Diagnostic>>>> = (0..missing.len())
        .map(|_| std::sync::Mutex::new(None))
        .collect();
    std::thread::scope(|s| {
        for _ in 0..width {
            s.spawn(|| loop {
                let k = next.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                let Some(digest) = missing.get(k) else {
                    break;
                };
                let got = fetch_blob(bare, digest);
                let mut slot = slots[k].lock().unwrap_or_else(|e| e.into_inner());
                *slot = Some(got);
            });
        }
    });
    for (k, digest) in missing.iter().enumerate() {
        let mut slot = slots[k].lock().unwrap_or_else(|e| e.into_inner());
        match slot.take() {
            Some(Ok(bytes)) => {
                blobs.insert(digest.clone(), bytes);
            }
            Some(Err(e)) => return Err(e),
            None => {
                return Err(Diagnostic::new(
                    Code::E108,
                    format!("artifact blob {digest} was not fetched"),
                ));
            }
        }
    }
    for (digest, bytes) in &blobs {
        if let Some(hex) = digest.strip_prefix("sha256:")
            && !project_blob_path(pkg_dir, hex).is_file()
        {
            place_blob(pkg_dir, hex, bytes);
        }
    }
    let mut written = 0;
    for (descriptor, digest, i, total) in &jobs {
        let Some(bytes) = blobs.get(digest) else {
            return Err(Diagnostic::new(
                Code::E108,
                format!("artifact blob {digest} was not fetched"),
            ));
        };
        let Some(path) =
            artifact_file_path(pkg_dir, &descriptor.role, &descriptor.title, *i, *total)
        else {
            return Err(Diagnostic::new(
                Code::E108,
                format!(
                    "artifact descriptor {} names an unsafe path",
                    descriptor.digest
                ),
            ));
        };
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(|e| {
                Diagnostic::new(
                    Code::E108,
                    format!("cannot create `{}`: {e}", parent.display()),
                )
            })?;
        }
        let blob = digest.strip_prefix("sha256:").map(|hex| project_blob_path(pkg_dir, hex));
        let mut linked = false;
        if let Some(source) = blob.as_ref().filter(|b| b.is_file()) {
            let _ = std::fs::remove_file(&path);
            linked = std::fs::hard_link(source, &path).is_ok();
        }
        if !linked {
            std::fs::write(&path, bytes).map_err(|e| {
                Diagnostic::new(
                    Code::E108,
                    format!("cannot write `{}`: {e}", path.display()),
                )
            })?;
        }
        written += 1;
    }
    Ok(written)
}

#[cfg(test)]
pub(crate) mod testkit {
    use super::*;
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::sync::{Arc, Mutex};

    pub struct OciOrigin {
        pub bare: String,
        pub log: Arc<Mutex<Vec<String>>>,
    }

    pub fn start_origin(index: Vec<u8>, files: BTreeMap<String, Vec<u8>>) -> OciOrigin {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let bare = format!("{addr}/org/sqlite3");
        let files = Arc::new(files);
        let index = Arc::new(index);
        let log: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
        let seen = log.clone();
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(mut stream) = stream else {
                    continue;
                };
                let mut head = Vec::new();
                let mut byte = [0u8; 1];
                while !head.ends_with(b"\r\n\r\n") {
                    match stream.read(&mut byte) {
                        Ok(0) => break,
                        Ok(_) => head.push(byte[0]),
                        Err(_) => break,
                    }
                    if head.len() > 65536 {
                        break;
                    }
                }
                let text = String::from_utf8_lossy(&head).into_owned();
                let path = text
                    .lines()
                    .next()
                    .unwrap_or_default()
                    .split_whitespace()
                    .nth(1)
                    .unwrap_or_default()
                    .to_string();
                seen.lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .push(path.clone());
                let body: Option<Vec<u8>> = if path.ends_with("/manifests/latest") {
                    Some(index.to_vec())
                } else if path.contains("/manifests/") {
                    let digest = path.rsplit('/').next().unwrap_or_default().to_string();
                    if digest == format!("sha256:{}", Sha256::hexdigest(&index)) {
                        Some(index.to_vec())
                    } else {
                        files.get(&digest).cloned()
                    }
                } else if path.contains("/blobs/") {
                    let digest = path.rsplit('/').next().unwrap_or_default().to_string();
                    files.get(&digest).cloned()
                } else {
                    None
                };
                match body {
                    Some(bytes) => {
                        let head = format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: application/octet-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                            bytes.len()
                        );
                        let _ = stream.write_all(head.as_bytes());
                        let _ = stream.write_all(&bytes);
                    }
                    None => {
                        let _ = stream.write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
                    }
                }
                let _ = stream.flush();
            }
        });
        OciOrigin { bare, log }
    }
}

#[cfg(test)]
mod tests {
    use super::testkit::start_origin;
    use super::*;
    use std::collections::BTreeMap;

    const BLOB: &[u8] = b"fake native bytes";

    static BLOB_NONCE: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

    fn annotations(role: &str, kind: &str, title: &str) -> String {
        format!(
            "\"run.rasmalai.kind\": \"{kind}\", \"run.rasmalai.role\": \"{role}\", \
             \"run.rasmalai.target\": \"x86_64-unknown-linux-gnu\", \
             \"run.rasmalai.generator\": \"rnx-bindgen 0.1.0\", \
             \"run.rasmalai.upstream\": \"sqlite@sha256:{}\", \
             \"org.opencontainers.image.title\": \"{title}\"",
            "cd".repeat(32)
        )
    }

    fn descriptor_json(
        digest: &str,
        role: &str,
        kind: &str,
        title: &str,
        platform: Option<(&str, &str)>,
    ) -> String {
        let ann = annotations(role, kind, title);
        if let Some((os, arch)) = platform {
            format!(
                "{{\"digest\": \"{digest}\", \"platform\": {{\"os\": \"{os}\", \"architecture\": \"{arch}\"}}, \"annotations\": {{{ann}}}}}"
            )
        } else {
            format!("{{\"digest\": \"{digest}\", \"annotations\": {{{ann}}}}}")
        }
    }

    fn manifest_hex() -> String {
        "aa".repeat(32)
    }

    fn valid_index(manifest_digests: &[String]) -> Vec<u8> {
        let items: Vec<String> = manifest_digests
            .iter()
            .map(|d| {
                descriptor_json(
                    &format!("sha256:{d}"),
                    "runtime",
                    "binary",
                    "libfoo.so",
                    None,
                )
            })
            .collect();
        format!(
            "{{\"schemaVersion\": 2, \"manifests\": [{}]}}",
            items.join(", ")
        )
        .into_bytes()
    }

    #[test]
    fn upstream_accepts_scoped_package_names() {
        let digest = "ab".repeat(32);
        assert!(valid_upstream(&format!("@std/app@sha256:{digest}")));
        assert!(valid_upstream(&format!("sqlite@sha256:{digest}")));
        assert!(!valid_upstream(&format!("@std@sha256:{digest}")));
        assert!(!valid_upstream(&format!("@std/app@sha256:xyz")));
    }

    #[test]
    fn digest_spelling_is_lowercase_hex_only() {
        assert!(is_artifact_digest(&format!("sha256:{}", "ab".repeat(32))));
        assert!(!is_artifact_digest(&format!("sha256:{}", "AB".repeat(32))));
        assert!(!is_artifact_digest("sha256:xyz"));
        assert!(!is_artifact_digest(""));
    }

    #[test]
    fn scheme_is_plain_http_for_loopback_only() {
        assert_eq!(oci_scheme("127.0.0.1:8080"), "http");
        assert_eq!(oci_scheme("localhost"), "http");
        assert_eq!(oci_scheme("ghcr.io"), "https");
    }

    #[test]
    fn title_filter_downloads_only_requested_blobs() {
        let a = format!("sha256:{}", "aa".repeat(32));
        let b = format!("sha256:{}", "bb".repeat(32));
        let index = format!(
            "{{\"schemaVersion\": 2, \"manifests\": [{}, {}]}}",
            descriptor_json(&a, "runtime", "binary", "libcpu_cabi.so", Some(("linux", "amd64"))),
            descriptor_json(&b, "runtime", "binary", "libhost_cabi.so", Some(("linux", "amd64"))),
        )
        .into_bytes();
        let digest = format!("sha256:{}", Sha256::hexdigest(&index));
        let parsed = parse_index("example.invalid/org/app", "latest", &index, &digest).unwrap();
        assert_eq!(select_for_host(&parsed, "linux", "x86_64").len(), 2);
        let mut titles = BTreeSet::new();
        titles.insert("libcpu_cabi.so".to_string());
        let picked = select_for_host_titles(&parsed, "linux", "x86_64", &titles);
        assert_eq!(picked.len(), 1);
        assert_eq!(picked[0].title, "libcpu_cabi.so");
        assert_eq!(picked[0].digest, a);
    }

    #[test]
    fn parse_rejects_mismatched_digest() {
        let index = valid_index(&[manifest_hex()]);
        let err = parse_index(
            "example.invalid/org/x",
            "latest",
            &index,
            &format!("sha256:{}", "bb".repeat(32)),
        )
        .unwrap_err();
        assert_eq!(err.code, diagnostics::Code::E108);
        assert!(err.message.contains("digest mismatch"), "{}", err.message);
    }

    #[test]
    fn parse_rejects_role_kind_mismatch_and_bad_grammars() {
        let cases = vec![
            descriptor_json(
                &format!("sha256:{}", manifest_hex()),
                "bindgen",
                "binary",
                "libfoo.so",
                None,
            ),
            descriptor_json(
                &format!("sha256:{}", manifest_hex()),
                "runtime",
                "media",
                "libfoo.so",
                None,
            ),
            descriptor_json("not-a-digest", "runtime", "binary", "libfoo.so", None),
            descriptor_json(
                &format!("sha256:{}", manifest_hex()),
                "runtime",
                "binary",
                "../escape.so",
                None,
            ),
        ];
        for descriptor in cases {
            let index =
                format!("{{\"schemaVersion\": 2, \"manifests\": [{descriptor}]}}").into_bytes();
            let digest = format!("sha256:{}", Sha256::hexdigest(&index));
            let err = parse_index("example.invalid/org/x", "latest", &index, &digest).unwrap_err();
            assert_eq!(err.code, diagnostics::Code::E108, "{descriptor}");
            assert!(err.message.contains("E108"), "{}", err.message);
        }
    }

    #[test]
    fn platform_selection_prefers_universal_and_exact_match() {
        let linux_hex = "aa".repeat(32);
        let mac_hex = "bb".repeat(32);
        let items = format!(
            "{}, {}",
            descriptor_json(
                &format!("sha256:{linux_hex}"),
                "runtime",
                "binary",
                "linux.so",
                Some(("linux", "amd64"))
            ),
            descriptor_json(
                &format!("sha256:{mac_hex}"),
                "runtime",
                "binary",
                "mac.so",
                Some(("darwin", "arm64"))
            )
        );
        let index_bytes =
            format!("{{\"schemaVersion\": 2, \"manifests\": [{items}]}}").into_bytes();
        let digest = format!("sha256:{}", Sha256::hexdigest(&index_bytes));
        let index = parse_index("example.invalid/org/x", "latest", &index_bytes, &digest).unwrap();
        let linux: Vec<String> = select_for_host(&index, "linux", "x86_64")
            .iter()
            .map(|d| d.digest.clone())
            .collect();
        assert_eq!(linux, vec![format!("sha256:{linux_hex}")]);
        let mac: Vec<String> = select_for_host(&index, "macos", "aarch64")
            .iter()
            .map(|d| d.digest.clone())
            .collect();
        assert_eq!(mac, vec![format!("sha256:{mac_hex}")]);
        let universal_bytes = valid_index(&[manifest_hex()]);
        let universal_digest = format!("sha256:{}", Sha256::hexdigest(&universal_bytes));
        let universal = parse_index(
            "example.invalid/org/x",
            "latest",
            &universal_bytes,
            &universal_digest,
        )
        .unwrap();
        assert_eq!(select_for_host(&universal, "windows", "x86_64").len(), 1);
    }

    #[test]
    fn ensure_installs_blob_by_title_under_role_dir() {
        // Bytes are unique per run: the global blob cache is shared (and
        // restored across CI jobs), so fixed bytes could hit a warm cache
        // and skip the fetch this test asserts on.
        let blob: Vec<u8> = format!(
            "fake native bytes install {}-{}",
            std::process::id(),
            BLOB_NONCE.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        )
        .into_bytes();
        let blob_hash = Sha256::hexdigest(&blob);
        let manifest = format!(
            "{{\"schemaVersion\": 2, \"config\": {{\"digest\": \"sha256:{}\"}}, \"layers\": [{{\"digest\": \"sha256:{blob_hash}\"}}]}}",
            "cc".repeat(32)
        );
        let manifest_hash = Sha256::hexdigest(manifest.as_bytes());
        let index = valid_index(&[manifest_hash.clone()]);
        let digest = format!("sha256:{}", Sha256::hexdigest(&index));
        let mut files = BTreeMap::new();
        files.insert(format!("sha256:{manifest_hash}"), manifest.into_bytes());
        files.insert(format!("sha256:{blob_hash}"), blob.clone());
        let origin = start_origin(index, files);
        let dir = crate::scratch::dir("oci-install");
        let written = ensure_artifacts(&dir, &origin.bare, &digest, "linux", "x86_64").unwrap();
        assert_eq!(written, 1);
        let installed =
            std::fs::read(dir.join(".rnx-cache").join("artifacts").join("runtime").join("libfoo.so")).unwrap();
        assert_eq!(installed, blob);
        let gets: Vec<String> = origin.log.lock().unwrap().clone();
        assert!(
            gets.iter().any(|p| p.contains("/manifests/sha256:")),
            "{gets:?}"
        );
        assert!(
            gets.iter().any(|p| p.contains("/blobs/sha256:")),
            "{gets:?}"
        );
    }

    #[test]
    fn title_filter_fetches_only_the_requested_blob() {
        let nonce = BLOB_NONCE.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        let cpu = format!("cpu blob {nonce}");
        let host = format!("host blob {nonce}");
        let inputs = vec![
            AssembleInput {
                role: "runtime".to_string(),
                title: "libcpu_cabi.so".to_string(),
                kind: "binary".to_string(),
                target: "x86_64-unknown-linux-gnu".to_string(),
                platform: Some(("linux".to_string(), "amd64".to_string())),
                generator: "rnx-publish 0.3.2".to_string(),
                upstream: format!("app@sha256:{}", "ef".repeat(32)),
                source: None,
                bytes: cpu.into_bytes(),
                ..Default::default()
            },
            AssembleInput {
                role: "runtime".to_string(),
                title: "libhost_cabi.so".to_string(),
                kind: "binary".to_string(),
                target: "x86_64-unknown-linux-gnu".to_string(),
                platform: Some(("linux".to_string(), "amd64".to_string())),
                generator: "rnx-publish 0.3.2".to_string(),
                upstream: format!("app@sha256:{}", "ef".repeat(32)),
                source: None,
                bytes: host.into_bytes(),
                ..Default::default()
            },
        ];
        let assembly = assemble_index(&inputs).unwrap();
        let mut files = BTreeMap::new();
        for (digest, bytes) in &assembly.manifests {
            files.insert(digest.clone(), bytes.clone());
        }
        for (digest, bytes) in &assembly.blobs {
            files.insert(digest.clone(), bytes.clone());
        }
        let origin = start_origin(assembly.index_bytes.clone(), files);
        let dir = crate::scratch::dir("oci-title-filter");
        let titles: BTreeSet<String> = ["libcpu_cabi.so".to_string()].into_iter().collect();
        let written = ensure_artifacts_titles(
            &dir,
            &origin.bare,
            &assembly.digest,
            "linux",
            "x86_64",
            Some(&titles),
        )
        .unwrap();
        assert_eq!(written, 1);
        assert!(
            dir.join(".rnx-cache/artifacts/runtime/libcpu_cabi.so").is_file()
        );
        assert!(
            !dir.join(".rnx-cache/artifacts/runtime/libhost_cabi.so").is_file()
        );
        let gets = origin.log.lock().unwrap().clone();
        assert!(
            gets.iter().any(|p| p.as_str().ends_with(assembly.digest.as_str())),
            "the index is fetched by its pinned digest: {gets:?}"
        );
        let mut manifest_gets = 0;
        let mut blob_gets = 0;
        for path in &gets {
            let path = path.as_str();
            if path.contains("/manifests/sha256:") && !path.ends_with(assembly.digest.as_str()) {
                manifest_gets += 1;
            }
            if path.contains("/blobs/sha256:") {
                blob_gets += 1;
            }
        }
        assert_eq!(manifest_gets, 1, "{gets:?}");
        assert!(blob_gets <= 1, "{gets:?}");
    }

    #[test]
    fn ensure_rejects_corrupt_blob_bytes() {
        let manifest = format!(
            "{{\"schemaVersion\": 2, \"config\": {{\"digest\": \"sha256:{}\"}}, \"layers\": [{{\"digest\": \"sha256:{}\"}}]}}",
            "cc".repeat(32),
            "dd".repeat(32)
        );
        let manifest_hash = Sha256::hexdigest(manifest.as_bytes());
        let index = valid_index(&[manifest_hash.clone()]);
        let digest = format!("sha256:{}", Sha256::hexdigest(&index));
        let mut files = BTreeMap::new();
        files.insert(format!("sha256:{manifest_hash}"), manifest.into_bytes());
        files.insert(format!("sha256:{}", "dd".repeat(32)), b"tampered".to_vec());
        let origin = start_origin(index, files);
        let dir = crate::scratch::dir("oci-corrupt");
        let err = ensure_artifacts(&dir, &origin.bare, &digest, "linux", "x86_64").unwrap_err();
        assert_eq!(err.code, diagnostics::Code::E108);
        assert!(err.message.contains("blob mismatch"), "{}", err.message);
    }

    #[test]
    fn ensure_skips_fetch_for_cached_blobs() {
        let blob_hash = Sha256::hexdigest(BLOB);
        let manifest = format!(
            "{{\"schemaVersion\": 2, \"config\": {{\"digest\": \"sha256:{}\"}}, \"layers\": [{{\"digest\": \"sha256:{blob_hash}\"}}]}}",
            "cc".repeat(32)
        );
        let manifest_hash = Sha256::hexdigest(manifest.as_bytes());
        let index = valid_index(&[manifest_hash.clone()]);
        let digest = format!("sha256:{}", Sha256::hexdigest(&index));
        let mut files = BTreeMap::new();
        files.insert(format!("sha256:{manifest_hash}"), manifest.into_bytes());
        files.insert(format!("sha256:{blob_hash}"), BLOB.to_vec());
        let origin = start_origin(index, files);
        let dir = crate::scratch::dir("oci-shadow");
        let blob_path = project_blob_path(&dir, &blob_hash);
        std::fs::create_dir_all(blob_path.parent().unwrap()).unwrap();
        std::fs::write(&blob_path, BLOB).unwrap();
        let written = ensure_artifacts(&dir, &origin.bare, &digest, "linux", "x86_64").unwrap();
        assert_eq!(written, 1);
        let installed =
            std::fs::read(dir.join(".rnx-cache").join("artifacts").join("runtime").join("libfoo.so")).unwrap();
        assert_eq!(installed, BLOB);
        let gets: Vec<String> = origin.log.lock().unwrap().clone();
        assert!(
            gets.iter().any(|p| p.contains("/manifests/sha256:")),
            "{gets:?}"
        );
        assert!(
            !gets.iter().any(|p| p.contains("/blobs/sha256:")),
            "{gets:?}"
        );
    }

    fn assemble_input(role: &str, title: &str, kind: &str, target: &str) -> AssembleInput {
        AssembleInput {
            role: role.to_string(),
            title: title.to_string(),
            kind: kind.to_string(),
            target: target.to_string(),
            platform: platform_for_triple(target),
            generator: "rnx-bindgen 0.1.0".to_string(),
            upstream: format!("sqlite@sha256:{}", "cd".repeat(32)),
            source: None,
            bytes: format!("contents of {title}").into_bytes(),
            ..Default::default()
        }
    }

    #[test]
    fn assemble_index_accepts_the_rust_bridge_role_and_extra_annotations() {
        let mut input = assemble_input(
            "rust-bridge",
            "librnx_rust_bridge.a",
            "binary",
            "x86_64-unknown-linux-gnu",
        );
        input.annotations.insert(
            "run.rasmalai.bridge-metadata".to_string(),
            format!("sha256:{}", "ab".repeat(32)),
        );
        input.layer_media_type = Some("application/vnd.oci.image.layer.v1.tar+gzip".to_string());
        let assembly = assemble_index(&[input]).unwrap();
        let text = String::from_utf8_lossy(&assembly.index_bytes);
        assert!(text.contains("rust-bridge"));
        assert!(text.contains("bridge-metadata"));
        let manifest = String::from_utf8_lossy(&assembly.manifests[0].1);
        assert!(manifest.contains("application/vnd.oci.image.layer.v1.tar+gzip"));
        let index = parse_index("ref", "tag", &assembly.index_bytes, &assembly.digest).unwrap();
        assert_eq!(index.descriptors[0].role, "rust-bridge");
        assert!(index.descriptors[0].os.is_some());
        assert!(index.descriptors[0].architecture.is_some());
    }

    #[test]
    fn assemble_index_rejects_rust_bridge_role_under_wrong_kind() {
        let input = assemble_input(
            "rust-bridge",
            "librnx_rust_bridge.a",
            "bindings",
            "x86_64-unknown-linux-gnu",
        );
        let err = assemble_index(&[input]).unwrap_err();
        assert!(err.to_string().contains("admit"));
    }

    #[test]
    fn assemble_index_links_the_source_repository() {
        let mut input = assemble_input("sysroot", "sysroot.tar.gz", "sysroot", "x86_64-unknown-linux-musl");
        input.source = Some("https://github.com/rovelstars/rasmalai".to_string());
        let assembly = assemble_index(&[input]).unwrap();
        let index = String::from_utf8_lossy(&assembly.index_bytes);
        assert!(
            index.contains("org.opencontainers.image.source"),
            "{index}"
        );
        assert!(index.contains("https://github.com/rovelstars/rasmalai"), "{index}");
        let manifest = String::from_utf8_lossy(&assembly.manifests[0].1);
        assert!(
            manifest.contains("https://github.com/rovelstars/rasmalai"),
            "{manifest}"
        );
    }

    #[test]
    fn assemble_round_trips_through_parse_and_select() {
        let inputs = vec![
            assemble_input("runtime", "libfoo.so", "binary", "x86_64-unknown-linux-gnu"),
            assemble_input("bindgen", "foo.rnx", "bindings", "aarch64-apple-darwin"),
        ];
        let assembly = assemble_index(&inputs).unwrap();
        assert!(is_artifact_digest(&assembly.digest));
        let again = assemble_index(&inputs).unwrap();
        assert_eq!(assembly.index_bytes, again.index_bytes);
        assert_eq!(assembly.digest, again.digest);
        let index = parse_index("example.invalid/org/x", "latest", &assembly.index_bytes, &assembly.digest).unwrap();
        assert_eq!(index.descriptors.len(), 2);
        let linux: Vec<&str> = select_for_host(&index, "linux", "x86_64")
            .iter()
            .map(|d| d.title.as_str())
            .collect();
        assert_eq!(linux, vec!["libfoo.so"]);
        let mac: Vec<&str> = select_for_host(&index, "macos", "aarch64")
            .iter()
            .filter(|d| d.role == "bindgen")
            .map(|d| d.title.as_str())
            .collect();
        assert_eq!(mac, vec!["foo.rnx"]);
        let hexes = assembly_blob_hexes(&assembly);
        for (digest, _) in assembly.blobs.iter().chain(assembly.manifests.iter()) {
            assert!(hexes.contains(digest.strip_prefix("sha256:").unwrap()), "{hexes:?}");
        }
    }

    #[test]
    fn assemble_farm_matrix_of_two_linux_targets_round_trips() {
        let inputs = vec![
            assemble_input("runtime", "canary", "binary", "x86_64-unknown-linux-gnu"),
            assemble_input("runtime", "canary", "binary", "aarch64-unknown-linux-gnu"),
        ];
        let assembly = assemble_index(&inputs).unwrap();
        let again = assemble_index(&inputs).unwrap();
        assert_eq!(assembly.index_bytes, again.index_bytes);
        let index =
            parse_index("example.invalid/org/x", "latest", &assembly.index_bytes, &assembly.digest)
                .unwrap();
        assert_eq!(index.descriptors.len(), 2);
        let linux: Vec<&str> = select_for_host(&index, "linux", "x86_64")
            .iter()
            .map(|d| d.target.as_str())
            .collect();
        assert_eq!(linux, vec!["x86_64-unknown-linux-gnu"]);
        let arm: Vec<&str> = select_for_host(&index, "linux", "aarch64")
            .iter()
            .map(|d| d.target.as_str())
            .collect();
        assert_eq!(arm, vec!["aarch64-unknown-linux-gnu"]);
    }

    #[test]
    fn assemble_rejects_empty_and_bad_annotations() {
        let err = assemble_index(&[]).unwrap_err();
        assert_eq!(err.code, diagnostics::Code::E108);
        let mut bad_role = assemble_input("bindgen", "libfoo.so", "binary", "x86_64-unknown-linux-gnu");
        bad_role.role = "bindgen".to_string();
        let err = assemble_index(&[bad_role]).unwrap_err();
        assert_eq!(err.code, diagnostics::Code::E108);
        let mut bad_title = assemble_input("runtime", "../evil.so", "binary", "x86_64-unknown-linux-gnu");
        bad_title.title = "../evil.so".to_string();
        let err = assemble_index(&[bad_title]).unwrap_err();
        assert_eq!(err.code, diagnostics::Code::E108);
    }

    #[test]
    fn platform_mapping_covers_toolchain_triples() {
        assert_eq!(
            platform_for_triple("x86_64-unknown-linux-gnu"),
            Some(("linux".to_string(), "amd64".to_string()))
        );
        assert_eq!(
            platform_for_triple("aarch64-apple-darwin"),
            Some(("darwin".to_string(), "arm64".to_string()))
        );
        assert_eq!(
            platform_for_triple("x86_64-pc-windows-msvc"),
            Some(("windows".to_string(), "amd64".to_string()))
        );
        assert!(platform_for_triple("nope").is_none());
    }
    #[test]
    fn patch_oci_pulls_and_extracts_a_tar_layer() {
        let mut builder = tar::Builder::new(Vec::new());
        let data = b"hello patch";
        let mut header = tar::Header::new_gnu();
        header.set_size(data.len() as u64);
        header.set_mode(0o644);
        header.set_cksum();
        builder
            .append_data(&mut header, "hello.txt", &data[..])
            .unwrap();
        let layer = builder.into_inner().unwrap();
        let layer_hash = Sha256::hexdigest(&layer);
        let manifest = format!(
            "{{\"schemaVersion\":2,\"layers\":[{{\"digest\":\"sha256:{layer_hash}\"}}]}}"
        );
        let manifest_hash = Sha256::hexdigest(manifest.as_bytes());
        let index = format!(
            "{{\"schemaVersion\":2,\"manifests\":[{{\"digest\":\"sha256:{manifest_hash}\",\"platform\":{{\"os\":\"linux\",\"architecture\":\"amd64\"}}}}]}}"
        );
        let mut files = BTreeMap::new();
        files.insert(format!("sha256:{manifest_hash}"), manifest.into_bytes());
        files.insert(format!("sha256:{layer_hash}"), layer);
        let origin = start_origin(index.into_bytes(), files);
        let dir = std::env::temp_dir().join(format!("rnx-oci-patch-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let out = fetch_patch_artifact(&format!("{}:latest", origin.bare), &dir, "vendor")
            .unwrap();
        assert_eq!(std::fs::read(out.join("hello.txt")).unwrap(), data);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn ensure_fetches_a_shared_blob_once() {
        let nonce = BLOB_NONCE.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        let bytes = format!("shared blob {}-{nonce}", std::process::id()).into_bytes();
        let make_input = |title: &str| AssembleInput {
            role: "runtime".to_string(),
            title: title.to_string(),
            kind: "binary".to_string(),
            target: "x86_64-unknown-linux-gnu".to_string(),
            platform: Some(("linux".to_string(), "amd64".to_string())),
            generator: "rnx-bindgen 0.1.0".to_string(),
            upstream: format!("sqlite@sha256:{}", "cd".repeat(32)),
            source: None,
            bytes: bytes.clone(),
            annotations: BTreeMap::new(),
            layer_media_type: None,
        };
        let assembly =
            assemble_index(&[make_input("libfoo.so"), make_input("libbar.so")]).unwrap();
        assert_eq!(assembly.blobs.len(), 2, "config blob plus the shared layer blob");
        let mut files = BTreeMap::new();
        for (digest, body) in &assembly.manifests {
            files.insert(digest.clone(), body.clone());
        }
        for (digest, body) in &assembly.blobs {
            files.insert(digest.clone(), body.clone());
        }
        let origin = start_origin(assembly.index_bytes.clone(), files);
        let dir = crate::scratch::dir("oci-shared-blob");
        let written = ensure_artifacts(&dir, &origin.bare, &assembly.digest, "linux", "x86_64")
            .unwrap();
        assert_eq!(written, 2);
        let root = dir.join(".rnx-cache").join("artifacts").join("runtime");
        assert_eq!(std::fs::read(root.join("libfoo.so")).unwrap(), bytes);
        assert_eq!(std::fs::read(root.join("libbar.so")).unwrap(), bytes);
        let gets = origin.log.lock().unwrap().clone();
        let blob_gets = gets
            .iter()
            .filter(|p| p.contains("/blobs/sha256:"))
            .count();
        assert_eq!(blob_gets, 1, "{gets:?}");
    }

    fn patch_origin(layer: Vec<u8>, serve_layer: bool) -> testkit::OciOrigin {
        let layer_hash = Sha256::hexdigest(&layer);
        let manifest = format!(
            "{{\"schemaVersion\":2,\"layers\":[{{\"digest\":\"sha256:{layer_hash}\"}}]}}"
        );
        let manifest_hash = Sha256::hexdigest(manifest.as_bytes());
        let index = format!(
            "{{\"schemaVersion\":2,\"manifests\":[{{\"digest\":\"sha256:{manifest_hash}\",\"platform\":{{\"os\":\"linux\",\"architecture\":\"amd64\"}}}}]}}"
        );
        let mut files = BTreeMap::new();
        files.insert(format!("sha256:{manifest_hash}"), manifest.into_bytes());
        if serve_layer {
            files.insert(format!("sha256:{layer_hash}"), layer);
        }
        start_origin(index.into_bytes(), files)
    }

    fn patch_layer_bytes() -> Vec<u8> {
        let mut builder = tar::Builder::new(Vec::new());
        let mut header = tar::Header::new_gnu();
        header.set_size(11);
        header.set_mode(0o644);
        header.set_cksum();
        builder
            .append_data(&mut header, "hello.txt", &b"hello patch"[..])
            .unwrap();
        builder.into_inner().unwrap()
    }

    fn patch_tmp_names(cache: &Path) -> Vec<String> {
        let mut names = Vec::new();
        if let Ok(entries) = std::fs::read_dir(cache) {
            for entry in entries.flatten() {
                let name = entry.file_name().to_string_lossy().into_owned();
                if name.starts_with(".tmp-") {
                    names.push(name);
                }
            }
        }
        names.sort();
        names
    }

    #[test]
    fn patch_artifact_removes_tmp_when_blob_fetch_fails() {
        let origin = patch_origin(patch_layer_bytes(), false);
        let dir = crate::scratch::dir("oci-patch-blob-fails");
        let err = fetch_patch_artifact(&format!("{}:latest", origin.bare), &dir, "vendor")
            .unwrap_err();
        assert_eq!(err.code, diagnostics::Code::E108);
        assert!(
            patch_tmp_names(&dir).is_empty(),
            "failed patch fetch leaves no tmp dirs: {:?}",
            patch_tmp_names(&dir)
        );
    }

    #[cfg(unix)]
    fn set_patch_mtime(path: &Path, when: std::time::SystemTime) {
        std::fs::File::open(path)
            .unwrap()
            .set_modified(when)
            .unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn patch_artifact_sweeps_only_stale_tmp_dirs() {
        let origin = patch_origin(patch_layer_bytes(), true);
        let dir = crate::scratch::dir("oci-patch-stale-tmp");
        let now = std::time::SystemTime::now();
        let old = now - STALE_PATCH_TMP - std::time::Duration::from_secs(60);

        let orphan = dir.join(".tmp-deadbeef-1");
        std::fs::create_dir_all(&orphan).unwrap();
        std::fs::write(orphan.join("hello.txt"), b"stale").unwrap();
        set_patch_mtime(&orphan.join("hello.txt"), old);
        set_patch_mtime(&orphan, old);

        let live = dir.join(".tmp-livetmp-2");
        std::fs::create_dir_all(&live).unwrap();
        std::fs::write(live.join("hello.txt"), b"live").unwrap();
        set_patch_mtime(&live, old);

        let young = dir.join(".tmp-youngtmp-3");
        std::fs::create_dir_all(&young).unwrap();
        std::fs::write(young.join("hello.txt"), b"young").unwrap();

        let out =
            fetch_patch_artifact(&format!("{}:latest", origin.bare), &dir, "vendor").unwrap();
        assert_eq!(std::fs::read(out.join("hello.txt")).unwrap(), b"hello patch");
        assert!(!orphan.exists(), "stale tmp dir swept");
        assert!(live.is_dir(), "tmp dir with fresh nested writes kept");
        assert!(young.is_dir(), "young tmp dir kept");
        let leftovers = patch_tmp_names(&dir);
        assert_eq!(leftovers, vec![".tmp-livetmp-2", ".tmp-youngtmp-3"]);
    }

    fn tar_bytes(entries: Vec<(&str, tar::EntryType, Option<&str>, &[u8])>) -> Vec<u8> {
        let mut builder = tar::Builder::new(Vec::new());
        for (path, kind, link, data) in entries {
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
    fn pack_archive_extracts_plain_files() {
        let dir = crate::scratch::dir("pack-archive-ok");
        let bytes = tar_bytes(vec![
            ("sysroot.json", tar::EntryType::Regular, None, b"{}".as_slice()),
            ("lib/libc.a", tar::EntryType::Regular, None, b"libc".as_slice()),
        ]);
        extract_pack_archive(&bytes, &dir).unwrap();
        assert_eq!(std::fs::read(dir.join("lib/libc.a")).unwrap(), b"libc");
    }

    #[test]
    fn pack_archive_rejects_unsafe_entries() {
        let cases = vec![
            (
                "parent",
                tar_bytes(vec![("../escape", tar::EntryType::Regular, None, b"x".as_slice())]),
                "unsafe",
            ),
            (
                "absolute",
                tar_bytes(vec![("/etc/passwd", tar::EntryType::Regular, None, b"x".as_slice())]),
                "absolute",
            ),
            (
                "symlink",
                tar_bytes(vec![(
                    "link.a",
                    tar::EntryType::Symlink,
                    Some("libc.a"),
                    b"".as_slice(),
                )]),
                "symlink",
            ),
            (
                "hardlink",
                tar_bytes(vec![(
                    "hard.a",
                    tar::EntryType::Link,
                    Some("../escape.a"),
                    b"".as_slice(),
                )]),
                "unsafe",
            ),
            (
                "fifo",
                tar_bytes(vec![("pipe", tar::EntryType::Fifo, None, b"".as_slice())]),
                "unsupported type",
            ),
        ];
        for (tag, bytes, needle) in cases {
            let dir = crate::scratch::dir(&format!("pack-archive-{tag}"));
            let err = extract_pack_archive(&bytes, &dir).unwrap_err();
            assert_eq!(err.code, diagnostics::Code::E124, "{tag}");
            assert!(err.message.contains(needle), "{tag}: {}", err.message);
        }
    }

    #[test]
    fn parse_accepts_a_sysroot_image_and_keeps_role_checks() {
        let descriptor = descriptor_json(
            &format!("sha256:{}", manifest_hex()),
            "sysroot",
            "sysroot",
            "sysroot.tar.gz",
            None,
        );
        let index = format!("{{\"schemaVersion\": 2, \"manifests\": [{descriptor}]}}").into_bytes();
        let digest = format!("sha256:{}", Sha256::hexdigest(&index));
        let parsed = parse_index("example.invalid/rovelstars/rnx-sysroot", "rnx-0.2.1-x86_64-unknown-linux-gnu", &index, &digest).unwrap();
        assert_eq!(parsed.descriptors.len(), 1);
        assert_eq!(parsed.descriptors[0].kind, "sysroot");
        assert_eq!(parsed.descriptors[0].role, "sysroot");

        let bad = descriptor_json(
            &format!("sha256:{}", manifest_hex()),
            "runtime",
            "sysroot",
            "sysroot.tar.gz",
            None,
        );
        let index = format!("{{\"schemaVersion\": 2, \"manifests\": [{bad}]}}").into_bytes();
        let digest = format!("sha256:{}", Sha256::hexdigest(&index));
        let err = parse_index("example.invalid/rovelstars/rnx-sysroot", "latest", &index, &digest).unwrap_err();
        assert_eq!(err.code, diagnostics::Code::E108);
        assert!(err.message.contains("role"), "{}", err.message);
    }

    #[test]
    fn archive_pack_dir_is_deterministic_and_round_trips() {
        let dir = crate::scratch::dir("pack-archive-roundtrip");
        std::fs::write(dir.join("sysroot.json"), b"{}").unwrap();
        std::fs::create_dir_all(dir.join("lib")).unwrap();
        std::fs::write(dir.join("lib/libc.a"), b"libc").unwrap();
        let first = archive_pack_dir(&dir).unwrap();
        let second = archive_pack_dir(&dir).unwrap();
        assert_eq!(first, second);
        let dest = crate::scratch::dir("pack-archive-dest");
        extract_pack_archive(&first, &dest).unwrap();
        assert_eq!(std::fs::read(dest.join("lib/libc.a")).unwrap(), b"libc");
        assert_eq!(std::fs::read(dest.join("sysroot.json")).unwrap(), b"{}");
    }

}
