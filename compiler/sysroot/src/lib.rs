use std::path::{Path, PathBuf};

pub mod build;
pub mod cow;
pub mod pack;
pub mod store;
pub mod target;

pub use target::{select_target, Target, TargetError};

pub const ENV_VAR: &str = "RNX_SYSROOT";
pub const MANIFEST_FILE: &str = "sysroot.json";
pub const MANIFEST_VERSION: u64 = 1;
pub const PACK_MANIFEST_VERSION: u64 = pack::PACK_VERSION;
pub const SUPPORTED_TARGETS: &[&str] = &[
    "aarch64-apple-darwin",
    "aarch64-unknown-linux-gnu",
    "aarch64-unknown-linux-musl",
    "aarch64-unknown-none",
    "wasm32-unknown-wasi",
    "x86_64-apple-darwin",
    "x86_64-pc-windows-gnu",
    "x86_64-unknown-linux-gnu",
    "x86_64-unknown-linux-musl",
    "x86_64-unknown-none",
    "x86_64-unknown-uefi",
];

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Family {
    Gnu,
    Musl,
}

pub fn family_of(triple: &str) -> Option<Family> {
    match Target::parse(triple).ok()?.libc {
        target::Libc::Glibc => Some(Family::Gnu),
        target::Libc::Musl => Some(Family::Musl),
        _ => None,
    }
}

pub fn is_supported_target(triple: &str) -> bool {
    Target::parse(triple).is_ok()
}

pub fn link_map_for(triple: &str) -> Option<&'static target::LinkMap> {
    Target::all()
        .iter()
        .find(|target| target.triple == triple)
        .map(|target| &target.link)
}

pub fn target_declares_lib(triple: &str, lib: &str) -> bool {
    link_map_for(triple).is_some_and(|link| link.libs.contains_key(lib))
}

pub fn interp_for(triple: &str) -> Option<&'static str> {
    Target::all()
        .iter()
        .find(|target| target.triple == triple)?
        .loader
        .as_deref()
}

pub fn sys_lib_file(family: Family, lib: &str) -> Option<&'static str> {
    match (family, lib) {
        (Family::Gnu, "c") | (Family::Gnu, "pthread") | (Family::Gnu, "dl") => Some("libc.a"),
        (Family::Musl, "c") | (Family::Musl, "pthread") | (Family::Musl, "dl") => {
            Some("libc.a")
        }
        (_, "m") => Some("libm.a"),
        _ => None,
    }
}

pub fn shared_lib_file(family: Family, lib: &str) -> Option<&'static str> {
    match (family, lib) {
        (Family::Gnu, "c") | (Family::Gnu, "pthread") | (Family::Gnu, "dl") => {
            Some("libc.so.6")
        }
        (Family::Gnu, "m") => Some("libm.so.6"),
        (Family::Gnu, "gcc_s") => Some("libgcc_s.so.1"),
        _ => None,
    }
}

pub fn compiler_runtime_archives(family: Family, fully_static: bool) -> &'static [&'static str] {
    match (family, fully_static) {
        (Family::Gnu, true) | (Family::Musl, _) => &["libgcc.a", "libgcc_eh.a"],
        (Family::Gnu, false) => &["libgcc.a"],
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Manifest {
    pub version: u64,
    pub content_hash: Option<String>,
}

pub fn parse_manifest(body: &[u8]) -> Result<Manifest, String> {
    let value: serde_json::Value =
        serde_json::from_slice(body).map_err(|e| format!("{MANIFEST_FILE}: invalid JSON: {e}"))?;
    let version = value
        .get("version")
        .and_then(|v| v.as_u64())
        .ok_or_else(|| format!("{MANIFEST_FILE}: missing numeric `version`"))?;
    if version != MANIFEST_VERSION && version != PACK_MANIFEST_VERSION {
        return Err(format!(
            "{MANIFEST_FILE}: unsupported version {version}; expected {MANIFEST_VERSION} or {PACK_MANIFEST_VERSION}"
        ));
    }
    let content_hash = value
        .get("content_hash")
        .and_then(|v| v.as_str())
        .map(|s| s.to_string());
    Ok(Manifest { version, content_hash })
}

fn host_driver() -> String {
    let driver = std::env::var_os("RNX_CC")
        .or_else(|| std::env::var_os("CC"))
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| "cc".to_string());
    driver
}

fn host_root_uncached() -> PathBuf {
    if let Some(dir) = std::env::var(ENV_VAR).ok().filter(|s| !s.trim().is_empty()) {
        return PathBuf::from(dir);
    }
    let out = std::process::Command::new(host_driver())
        .arg("-print-sysroot")
        .output();
    match out {
        Ok(o) if o.status.success() => {
            let text = String::from_utf8_lossy(&o.stdout).trim().to_string();
            if text.is_empty() {
                PathBuf::from("/")
            } else {
                PathBuf::from(text)
            }
        }
        _ => PathBuf::from("/"),
    }
}

fn host_root_cached() -> PathBuf {
    static ROOT: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();
    ROOT.get_or_init(host_root_uncached).clone()
}

const HASH_BUF_BYTES: usize = 64 * 1024;

pub fn content_hash(root: &Path) -> String {
    use sha2::{Digest, Sha256};
    use std::io::Read;
    let mut files: Vec<(String, PathBuf)> = Vec::new();
    collect_payload(root, root, &mut files);
    files.sort_by(|a, b| a.0.cmp(&b.0));
    let mut hasher = Sha256::new();
    hasher.update(&(files.len() as u64).to_le_bytes());
    let mut buf = vec![0u8; HASH_BUF_BYTES];
    for (rel, path) in &files {
        let mut input = std::fs::File::open(path).ok();
        let len = input
            .as_ref()
            .and_then(|f| f.metadata().ok())
            .map(|m| m.len())
            .unwrap_or(0);
        hasher.update(&(rel.len() as u64).to_le_bytes());
        hasher.update(rel.as_bytes());
        hasher.update(&len.to_le_bytes());
        if let Some(input) = input.as_mut() {
            loop {
                match input.read(&mut buf) {
                    Ok(0) | Err(_) => break,
                    Ok(read) => hasher.update(&buf[..read]),
                }
            }
        }
    }
    let digest = hasher.finalize();
    let mut out = String::with_capacity(7 + digest.len() * 2);
    out.push_str("sha256:");
    for b in digest {
        out.push(char::from_digit((b >> 4) as u32, 16).unwrap_or('0'));
        out.push(char::from_digit((b & 0xf) as u32, 16).unwrap_or('0'));
    }
    out
}

fn collect_payload(root: &Path, dir: &Path, out: &mut Vec<(String, PathBuf)>) {
    let entries = match std::fs::read_dir(dir) {
        Ok(e) => e,
        Err(_) => return,
    };
    let mut paths: Vec<PathBuf> = entries.flatten().map(|e| e.path()).collect();
    paths.sort();
    for path in paths {
        let meta = match std::fs::symlink_metadata(&path) {
            Ok(m) => m,
            Err(_) => continue,
        };
        if meta.file_type().is_symlink() {
            continue;
        }
        if meta.file_type().is_dir() {
            collect_payload(root, &path, out);
            continue;
        }
        if !meta.file_type().is_file() {
            continue;
        }
        if path.file_name().and_then(|n| n.to_str()) == Some(MANIFEST_FILE) && path.parent() == Some(root) {
            continue;
        }
        let rel = match path.strip_prefix(root) {
            Ok(r) => r.to_string_lossy().replace('\\', "/"),
            Err(_) => continue,
        };
        out.push((rel, path));
    }
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
pub(crate) struct Stamp {
    pub(crate) newest: std::time::SystemTime,
    pub(crate) total_size: u64,
    pub(crate) files: u64,
    pub(crate) mix: u64,
}

fn stamp_mix(mix: &mut u64, bytes: &[u8]) {
    for &b in bytes {
        *mix = mix.wrapping_mul(1099511628211).wrapping_add(u64::from(b));
    }
}

fn collect_stamp(root: &Path, dir: &Path, stamp: &mut Stamp) {
    let entries = match std::fs::read_dir(dir) {
        Ok(e) => e,
        Err(_) => return,
    };
    let mut paths: Vec<PathBuf> = entries.flatten().map(|e| e.path()).collect();
    paths.sort();
    for path in paths {
        let meta = match std::fs::symlink_metadata(&path) {
            Ok(m) => m,
            Err(_) => continue,
        };
        if meta.file_type().is_symlink() {
            continue;
        }
        if meta.file_type().is_dir() {
            collect_stamp(root, &path, stamp);
            continue;
        }
        if !meta.file_type().is_file() {
            continue;
        }
        if path.file_name().and_then(|n| n.to_str()) == Some(MANIFEST_FILE) && path.parent() == Some(root) {
            continue;
        }
        let rel = match path.strip_prefix(root) {
            Ok(r) => r.to_string_lossy().replace('\\', "/"),
            Err(_) => continue,
        };
        let modified = meta.modified().unwrap_or(std::time::SystemTime::UNIX_EPOCH);
        let nanos = modified
            .duration_since(std::time::SystemTime::UNIX_EPOCH)
            .map(|d| d.as_nanos() as u64)
            .unwrap_or(0);
        stamp.newest = stamp.newest.max(modified);
        stamp.total_size = stamp.total_size.wrapping_add(meta.len());
        stamp.files += 1;
        stamp_mix(&mut stamp.mix, rel.as_bytes());
        stamp_mix(&mut stamp.mix, &meta.len().to_le_bytes());
        stamp_mix(&mut stamp.mix, &nanos.to_le_bytes());
    }
}

pub(crate) fn sysroot_stamp(root: &Path) -> Stamp {
    let mut stamp = Stamp {
        newest: std::time::SystemTime::UNIX_EPOCH,
        total_size: 0,
        files: 0,
        mix: 0xcbf29ce484222325,
    };
    collect_stamp(root, root, &mut stamp);
    stamp
}

static IDENTITY_MEMO: std::sync::Mutex<Option<(PathBuf, Stamp, String)>> =
    std::sync::Mutex::new(None);

#[derive(Clone, Debug)]
pub struct Sysroot {
    root: Option<PathBuf>,
}

impl Sysroot {
    pub fn host() -> Sysroot {
        Sysroot { root: None }
    }

    pub fn custom(root: PathBuf) -> Sysroot {
        Sysroot { root: Some(root) }
    }

    pub fn discover(explicit: Option<&Path>) -> Sysroot {
        if let Some(path) = explicit {
            if !path.as_os_str().is_empty() {
                return Sysroot::custom(path.to_path_buf());
            }
        }
        match std::env::var(ENV_VAR).ok().filter(|s| !s.trim().is_empty()) {
            Some(dir) => Sysroot::custom(PathBuf::from(dir)),
            None => Sysroot::host(),
        }
    }

    pub fn is_host(&self) -> bool {
        self.root.is_none()
    }

    pub fn root(&self) -> Option<&Path> {
        self.root.as_deref()
    }

    pub fn base_dir(&self) -> PathBuf {
        match &self.root {
            Some(root) => root.clone(),
            None => host_root_cached(),
        }
    }

    pub fn display_root(&self) -> String {
        self.base_dir().to_string_lossy().into_owned()
    }

    pub fn validate(&self) -> Result<Manifest, String> {
        match &self.root {
            None => Ok(Manifest {
                version: MANIFEST_VERSION,
                content_hash: None,
            }),
            Some(root) => {
                let body = std::fs::read(root.join(MANIFEST_FILE)).map_err(|e| {
                    format!("sysroot `{}` has no {MANIFEST_FILE}: {e}", root.display())
                })?;
                let manifest = parse_manifest(&body)?;
                if manifest.version == PACK_MANIFEST_VERSION {
                    let pack = pack::Pack::load(root).map_err(|e| e.to_string())?;
                    return Ok(Manifest {
                        version: manifest.version,
                        content_hash: Some(pack.manifest.integrity.digest.clone()),
                    });
                }
                Ok(manifest)
            }
        }
    }

    pub fn pack_manifest(&self) -> Option<pack::PackManifest> {
        let root = self.root.as_ref()?;
        pack::read_manifest(root).ok()
    }

    pub fn target_lib_dir(&self, triple: &str) -> Option<PathBuf> {
        let cand = self.base_dir().join("lib").join("rustlib").join(triple).join("lib");
        if cand.is_dir() {
            Some(cand)
        } else {
            None
        }
    }

    pub fn identity(&self) -> String {
        match &self.root {
            Some(root) => {
                if let Ok(pack) = pack::read_manifest(root) {
                    return pack.integrity.digest;
                }
                let stamp = sysroot_stamp(root);
                {
                    let memo = IDENTITY_MEMO.lock().unwrap_or_else(|e| e.into_inner());
                    if let Some((cached_root, cached_stamp, value)) = memo.as_ref()
                        && cached_root == root
                        && *cached_stamp == stamp
                    {
                        return value.clone();
                    }
                }
                let value = content_hash(root);
                {
                    let mut memo = IDENTITY_MEMO.lock().unwrap_or_else(|e| e.into_inner());
                    *memo = Some((root.clone(), stamp, value.clone()));
                }
                value
            }
            None => "host".to_string(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("rnx-sysroot-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn write_manifest(root: &Path, extra: &str) {
        let body = format!("{{\"version\": 1{extra}}}");
        std::fs::write(root.join(MANIFEST_FILE), body).unwrap();
    }

    #[test]
    fn family_classification_is_triple_driven() {
        assert_eq!(family_of("x86_64-unknown-linux-gnu"), Some(Family::Gnu));
        assert_eq!(family_of("aarch64-unknown-linux-gnu"), Some(Family::Gnu));
        assert_eq!(family_of("x86_64-unknown-linux-musl"), Some(Family::Musl));
        assert_eq!(family_of("x86_64-pc-windows-msvc"), None);
        assert_eq!(family_of("wasm32-unknown-unknown"), None);
    }

    #[test]
    fn supported_targets_match_the_descriptor_table() {
        let builtins: Vec<&str> = Target::all().iter().map(|t| t.triple.as_str()).collect();
        assert_eq!(SUPPORTED_TARGETS, builtins.as_slice());
        for triple in SUPPORTED_TARGETS {
            assert!(is_supported_target(triple));
        }
    }

    #[test]
    fn link_entries_are_exposed_per_target() {
        assert!(target_declares_lib("x86_64-unknown-linux-gnu", "c"));
        assert!(target_declares_lib("x86_64-unknown-linux-gnu", "m"));
        assert!(target_declares_lib("x86_64-unknown-linux-musl", "c"));
        assert!(target_declares_lib("aarch64-unknown-linux-gnu", "pthread"));
        assert!(!target_declares_lib("x86_64-unknown-none", "c"));
        assert!(!target_declares_lib("x86_64-unknown-none", "m"));
        assert!(!target_declares_lib("aarch64-unknown-none", "c"));
        assert!(!target_declares_lib("x86_64-pc-windows-msvc", "c"));
        let none = link_map_for("x86_64-unknown-none").expect("none descriptor");
        assert!(none.libs.is_empty());
        assert!(none.crt.is_empty());
        assert!(none.crt_end.is_empty());
        assert_eq!(none.builtins, None);
        let gnu = link_map_for("x86_64-unknown-linux-gnu").expect("gnu descriptor");
        assert!(gnu.libs.contains_key("c"));
        assert!(gnu.libs.contains_key("m"));
        assert!(link_map_for("x86_64-pc-windows-msvc").is_none());
    }

    #[test]
    fn loader_paths_are_baked_per_target() {
        assert_eq!(interp_for("x86_64-unknown-linux-gnu"), Some("/lib64/ld-linux-x86-64.so.2"));
        assert_eq!(interp_for("x86_64-unknown-linux-musl"), Some("/lib/ld-musl-x86_64.so.1"));
        assert_eq!(interp_for("aarch64-unknown-linux-gnu"), Some("/lib/ld-linux-aarch64.so.1"));
        assert_eq!(interp_for("x86_64-pc-windows-msvc"), None);
    }

    #[test]
    fn musl_never_selects_shared_objects() {
        assert_eq!(shared_lib_file(Family::Musl, "c"), None);
        assert_eq!(shared_lib_file(Family::Musl, "m"), None);
        assert_eq!(shared_lib_file(Family::Gnu, "c"), Some("libc.so.6"));
        assert_eq!(shared_lib_file(Family::Gnu, "m"), Some("libm.so.6"));
        assert_eq!(shared_lib_file(Family::Gnu, "gcc_s"), Some("libgcc_s.so.1"));
        assert_eq!(sys_lib_file(Family::Musl, "pthread"), Some("libc.a"));
        assert_eq!(sys_lib_file(Family::Gnu, "pthread"), Some("libc.a"));
        assert_eq!(sys_lib_file(Family::Musl, "m"), Some("libm.a"));
        assert_eq!(sys_lib_file(Family::Gnu, "rt"), None);
    }

    #[test]
    fn discovery_prefers_explicit_over_env_over_host() {
        let explicit = scratch("explicit");
        write_manifest(&explicit, "");
        let from_env = scratch("env");
        write_manifest(&from_env, "");
        unsafe { std::env::set_var(ENV_VAR, &from_env) };
        let found = Sysroot::discover(Some(&explicit));
        assert_eq!(found.root(), Some(explicit.as_path()));
        let found = Sysroot::discover(None);
        assert_eq!(found.root(), Some(from_env.as_path()));
        unsafe { std::env::remove_var(ENV_VAR) };
        let found = Sysroot::discover(None);
        assert!(found.is_host());
        let _ = std::fs::remove_dir_all(&explicit);
        let _ = std::fs::remove_dir_all(&from_env);
    }

    #[test]
    fn custom_sysroot_requires_a_versioned_manifest() {
        let root = scratch("manifest");
        let bad = Sysroot::custom(root.clone());
        assert!(bad.validate().is_err());
        std::fs::write(root.join(MANIFEST_FILE), "{\"version\": 999}").unwrap();
        assert!(bad.validate().is_err());
        std::fs::write(
            root.join(MANIFEST_FILE),
            "{\"version\": 1, \"std_version\": \"9.9.9\", \"targets\": [\"b\", \"a\", \"b\"]}",
        )
        .unwrap();
        let manifest = bad.validate().unwrap();
        assert_eq!(manifest.version, MANIFEST_VERSION);
        assert!(manifest.content_hash.is_none());
        assert!(bad.target_lib_dir("x86_64-unknown-linux-musl").is_none());
        std::fs::create_dir_all(
            root.join("lib").join("rustlib").join("x86_64-unknown-linux-musl").join("lib"),
        )
        .unwrap();
        assert!(bad.target_lib_dir("x86_64-unknown-linux-musl").is_some());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn identity_ignores_mtimes_and_manifest_itself() {
        let root = scratch("identity");
        write_manifest(&root, "");
        let payload = root.join("lib").join("a.a");
        std::fs::create_dir_all(payload.parent().unwrap()).unwrap();
        std::fs::write(&payload, b"bytes").unwrap();
        let first = Sysroot::custom(root.clone()).identity();
        assert!(first.starts_with("sha256:"));
        std::fs::write(root.join(MANIFEST_FILE), "{\"version\": 1, \"note\": \"changed\"}").unwrap();
        assert_eq!(Sysroot::custom(root.clone()).identity(), first);
        let later = std::time::SystemTime::now() + std::time::Duration::from_secs(3600);
        let _ = std::fs::File::options().write(true).open(&payload).map(|f| {
            f.set_modified(later).ok();
        });
        assert_eq!(Sysroot::custom(root.clone()).identity(), first);
        std::fs::write(&payload, b"other").unwrap();
        assert_ne!(Sysroot::custom(root.clone()).identity(), first);
        assert_eq!(Sysroot::host().identity(), "host");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn content_hash_matches_one_shot_construction() {
        use sha2::{Digest, Sha256};
        let root = scratch("content-hash-stream");
        write_manifest(&root, "");
        let small = b"bytes".to_vec();
        let big: Vec<u8> = (0..200_001usize).map(|i| (i % 251) as u8).collect();
        std::fs::write(root.join("a.txt"), &small).unwrap();
        let big_path = root.join("lib").join("big.a");
        std::fs::create_dir_all(big_path.parent().unwrap()).unwrap();
        std::fs::write(&big_path, &big).unwrap();
        let mut hasher = Sha256::new();
        hasher.update(&2u64.to_le_bytes());
        for (rel, bytes) in [("a.txt", &small), ("lib/big.a", &big)] {
            hasher.update(&(rel.len() as u64).to_le_bytes());
            hasher.update(rel.as_bytes());
            hasher.update(&(bytes.len() as u64).to_le_bytes());
            hasher.update(bytes);
        }
        let digest = hasher.finalize();
        let mut expected = String::from("sha256:");
        for b in digest {
            expected.push(char::from_digit((b >> 4) as u32, 16).unwrap());
            expected.push(char::from_digit((b & 0xf) as u32, 16).unwrap());
        }
        assert_eq!(content_hash(&root), expected);
        let _ = std::fs::remove_dir_all(&root);
    }

}
