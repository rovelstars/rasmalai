use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, MutexGuard};

use crate::mesh_proto::{
    Action, ChunkStore, OutputFile, CHUNK_BYTES, chunk_digests, sha256_hex,
    toolchain_digest_for,
};

static BUILD_ENV_LOCK: Mutex<()> = Mutex::new(());
static SCRATCH_SEQ: AtomicU64 = AtomicU64::new(0);

struct ScratchRoot(PathBuf);

impl ScratchRoot {
    fn create(action_id: u64) -> Result<ScratchRoot, String> {
        for _ in 0..64 {
            let seq = SCRATCH_SEQ.fetch_add(1, Ordering::Relaxed);
            let nanos = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos() as u64)
                .unwrap_or(0);
            let suffix = nanos ^ seq.wrapping_mul(0x9e37_79b9_7f4a_7c15);
            let dir = std::env::temp_dir().join(format!(
                "rnx-mesh-{}-{action_id}-{suffix:x}",
                std::process::id()
            ));
            match std::fs::create_dir(&dir) {
                Ok(()) => return Ok(ScratchRoot(dir)),
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(e) => {
                    return Err(format!(
                        "cannot create scratch dir `{}`: {e}",
                        dir.display()
                    ))
                }
            }
        }
        Err("cannot create a unique scratch dir".to_string())
    }
}

impl Drop for ScratchRoot {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

struct EnvGuard {
    key: &'static str,
    prev: Option<std::ffi::OsString>,
}

impl EnvGuard {
    fn set(key: &'static str, value: &Path) -> EnvGuard {
        let prev = std::env::var_os(key);
        unsafe {
            std::env::set_var(key, value);
        }
        EnvGuard { key, prev }
    }
}

impl Drop for EnvGuard {
    fn drop(&mut self) {
        unsafe {
            match &self.prev {
                Some(v) => std::env::set_var(self.key, v),
                None => std::env::remove_var(self.key),
            }
        }
    }
}

fn err_tail(message: String) -> String {
    const LIMIT: usize = 8 * 1024;
    if message.len() <= LIMIT {
        return message;
    }
    let mut start = message.len() - LIMIT;
    while start < message.len() && !message.is_char_boundary(start) {
        start += 1;
    }
    message[start..].to_string()
}

fn safe_rel(name: &str) -> Result<String, String> {
    let trimmed = name.strip_suffix('/').unwrap_or(name);
    if trimmed.is_empty() || trimmed.starts_with('/') || trimmed.contains('\\') {
        return Err(format!("unsafe rel path `{name}`"));
    }
    for part in trimmed.split('/') {
        if part.is_empty() || part == "." || part == ".." || part.contains('\0') {
            return Err(format!("unsafe rel path `{name}`"));
        }
    }
    Ok(trimmed.to_string())
}

pub fn execute_action(
    action: &crate::mesh_proto::Action,
    cas: &dyn crate::mesh_proto::ChunkStore,
) -> Result<Vec<crate::mesh_proto::OutputFile>, String> {
    run_action(action, cas).map_err(err_tail)
}

struct EvalTargetGuard {
    prev: frontend::config::ConfigTarget,
}

impl Drop for EvalTargetGuard {
    fn drop(&mut self) {
        frontend::config::set_evaluation_target(self.prev.clone());
    }
}

fn digest_prefix(digest: &str) -> String {
    digest.chars().take(16).collect()
}

fn run_action(
    action: &Action,
    cas: &dyn ChunkStore,
) -> Result<Vec<OutputFile>, String> {
    let expected = toolchain_digest_for(&action.target_triple);
    if action.toolchain_digest != expected {
        return Err(format!(
            "toolchain mismatch for target `{}`: action {} != worker {}",
            action.target_triple,
            digest_prefix(&action.toolchain_digest),
            digest_prefix(&expected)
        ));
    }

    let digests: Vec<String> = action.files.iter().map(|f| f.digest.clone()).collect();
    let missing = cas.missing(&digests);
    if !missing.is_empty() {
        let prefix: String = missing[0].chars().take(16).collect();
        return Err(format!(
            "missing {} chunk(s) from CAS; first missing: {prefix}",
            missing.len()
        ));
    }

    let scratch = ScratchRoot::create(action.id)?;
    let root = scratch.0.clone();

    for file in &action.files {
        let rel = safe_rel(&file.rel_path)?;
        let bytes = cas
            .get(&file.digest)
            .ok_or_else(|| format!("chunk `{}` vanished from CAS", file.digest))?;
        if sha256_hex(&bytes) != file.digest {
            return Err(format!(
                "chunk `{}` failed its integrity check for `{}`",
                file.digest, file.rel_path
            ));
        }
        let dest = root.join(&rel);
        if let Some(parent) = dest.parent()
            && std::fs::create_dir_all(parent).is_err()
        {
            return Err(format!("cannot create `{}`", parent.display()));
        }
        std::fs::write(&dest, &bytes)
            .map_err(|e| format!("cannot write `{}`: {e}", dest.display()))?;
    }

    std::fs::write(
        root.join(frontend::project::MANIFEST_FILE),
        action.manifest.as_bytes(),
    )
    .map_err(|e| format!("cannot write manifest: {e}"))?;

    let entry_rel = safe_rel(&action.entry_rel)?;
    if !root.join(&entry_rel).is_file() {
        return Err(format!(
            "entry file `{}` was not materialized from action files",
            action.entry_rel
        ));
    }

    let vendor_dir = match &action.vendor_rel {
        Some(rel) => {
            let rel = safe_rel(rel)?;
            let dir = root.join(&rel);
            if !dir.is_dir() {
                return Err(format!(
                    "vendor dir `{}` was not materialized from action files",
                    action.vendor_rel.as_deref().unwrap_or_default()
                ));
            }
            Some(dir)
        }
        None => None,
    };

    let cache_dir = root.join("cache");
    std::fs::create_dir_all(&cache_dir)
        .map_err(|e| format!("cannot create cache dir `{}`: {e}", cache_dir.display()))?;

    // RNX_VENDOR_DIR and RNX_CACHE_HOME are process-wide environment. The
    // node daemon must therefore treat env mutation as a serialized section:
    // concurrent slots queue on BUILD_ENV_LOCK instead of racing the vars.
    let _lock: MutexGuard<()> = BUILD_ENV_LOCK
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let _cache_guard = EnvGuard::set("RNX_CACHE_HOME", &cache_dir);
    let _vendor_guard = vendor_dir
        .as_ref()
        .map(|dir| EnvGuard::set("RNX_VENDOR_DIR", dir));

    let target = sysroot::target::Target::parse(&action.target_triple)
        .map_err(|e| format!("unsupported target `{}`: {e}", action.target_triple))?;
    sysroot::target::set_active_target(target);
    let _eval_guard = EvalTargetGuard {
        prev: frontend::config::evaluation_target(),
    };
    if !frontend::project::set_evaluation_target_for_triple(&action.target_triple) {
        return Err(format!(
            "unsupported evaluation target `{}`",
            action.target_triple
        ));
    }

    let report = frontend::products::precompile_scope(&root);
    let mut outputs = collect_outputs(action, cas)?;

    if outputs.is_empty() {
        return Err(if report.failures.is_empty() {
            format!(
                "target package `{}` produced no product files",
                action.target_pkg
            )
        } else {
            format!(
                "target package `{}` produced no product files; precompile failures: {}",
                action.target_pkg,
                report.failures.join("; ")
            )
        });
    }

    outputs.sort_by(|a, b| a.rel_path.cmp(&b.rel_path));
    Ok(outputs)
}

fn collect_outputs(
    action: &Action,
    cas: &dyn ChunkStore,
) -> Result<Vec<OutputFile>, String> {
    let products_root = frontend::products::products_root();
    let mut outputs = Vec::new();
    for path in frontend::products::product_files() {
        let Some(dir) = path.parent() else {
            continue;
        };
        let Some(lines) = frontend::products::manifest_lines(dir) else {
            continue;
        };
        if lines.first().map(String::as_str) != Some(action.target_pkg.as_str()) {
            continue;
        }
        let bytes = std::fs::read(&path)
            .map_err(|e| format!("cannot read product `{}`: {e}", path.display()))?;
        let chunks = chunk_digests(&bytes);
        for (index, digest) in chunks.iter().enumerate() {
            let start = index * CHUNK_BYTES;
            let end = (start + CHUNK_BYTES).min(bytes.len());
            cas.put(digest, &bytes[start..end])
                .map_err(|e| format!("cannot store output chunk {digest}: {e}"))?;
        }
        let rel_path = path
            .strip_prefix(&products_root)
            .map(|p| p.to_string_lossy().replace('\\', "/"))
            .unwrap_or_else(|_| {
                path.file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_default()
            });
        outputs.push(crate::mesh_proto::OutputFile {
            rel_path,
            chunks,
            size: bytes.len() as u64,
        });
    }
    Ok(outputs)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mesh_proto::{FileInput, RamCas, local_host_triple};

    const WIDGET_MAIN: &str = "export fn hello(): Int { return 42; }\n";
    const PRELUDE_MAIN: &str = "export fn hello(): Int { return 1; }\n\
         pub class Int {}\n\
         pub class Float {}\n\
         pub class FastFloat {}\n\
         pub class Bool {}\n\
         pub class String {}\n\
         pub class Char {}\n\
         pub class Array {}\n\
         pub class Map {}\n\
         pub class Set {}\n\
         pub class Date {}\n\
         pub class Error {}\n\
         pub class Any {}\n\
         pub class Void {}\n\
         pub class GenRef {}\n\
         pub enum Result<T, E> { Ok(T), Err(E) }\n\
         pub interface Iterator<T> { fn next(): T?; }\n";

    fn app_manifest() -> String {
        "export default {\n    project: {\n        name: \"app\",\n        version: \"0.1.0\"\n    },\n    entries: {\n        main: \"src/main.rnx\"\n    },\n    dependencies: {\n        \"@acme/widget\": { version: \"1.2.0\" }\n    }\n}\n"
            .to_string()
    }

    fn package_manifest(name: &str, version: &str) -> String {
        format!(
            "export default {{\n    project: {{\n        name: \"{name}\",\n        version: \"{version}\"\n    }},\n    entries: {{\n        main: \"src/main.rnx\"\n    }}\n}}\n"
        )
    }

    fn store_files(cas: &RamCas, files: &[(&str, &str)]) -> Vec<FileInput> {
        let mut inputs = Vec::new();
        for (rel, text) in files {
            let bytes = text.as_bytes();
            let digest = sha256_hex(bytes);
            cas.put(&digest, bytes).expect("store file blob");
            inputs.push(FileInput {
                rel_path: (*rel).to_string(),
                digest,
            });
        }
        inputs
    }

    fn sample_files() -> Vec<(&'static str, String)> {
        vec![
            (
                "src/main.rnx",
                "import { hello } from \"@acme/widget\";\nfn Main(): Int { return hello(); }\n"
                    .to_string(),
            ),
            (
                "vendor/@acme/widget/Project.config",
                package_manifest("@acme/widget", "1.2.0"),
            ),
            ("vendor/@acme/widget/src/main.rnx", WIDGET_MAIN.to_string()),
            (
                "vendor/prelude/Project.config",
                package_manifest("@std/prelude", "0.5.1"),
            ),
            ("vendor/prelude/src/main.rnx", PRELUDE_MAIN.to_string()),
        ]
    }

    fn sample_action(id: u64, files: Vec<FileInput>) -> Action {
        sample_action_for(id, files, &local_host_triple())
    }

    fn sample_action_for(id: u64, files: Vec<FileInput>, target_triple: &str) -> Action {
        Action {
            id,
            toolchain_digest: toolchain_digest_for(target_triple),
            target_triple: target_triple.to_string(),
            manifest: app_manifest(),
            entry_rel: "src/main.rnx".to_string(),
            vendor_rel: Some("vendor".to_string()),
            target_pkg: "@acme/widget".to_string(),
            files,
        }
    }

    fn execute_sample_action(cas: &RamCas, id: u64, triple: &str) -> Vec<OutputFile> {
        let owned: Vec<(&str, &str)> = sample_files()
            .into_iter()
            .map(|(rel, text)| {
                let leaked: &'static str = Box::leak(text.into_boxed_str());
                (rel, leaked)
            })
            .collect();
        let files = store_files(cas, &owned);
        let action = sample_action_for(id, files, triple);
        let outputs = execute_action(&action, cas)
            .unwrap_or_else(|e| panic!("sample action for `{triple}` executes: {e}"));
        assert!(!outputs.is_empty(), "expected at least one output file for `{triple}`");
        assert!(
            outputs
                .iter()
                .any(|o| o.rel_path.contains("widget")),
            "rel_path must contain target pkg name: {:?}",
            outputs.iter().map(|o| &o.rel_path).collect::<Vec<_>>()
        );
        for output in &outputs {
            let bytes = reassemble(cas, output);
            assert_eq!(bytes.len() as u64, output.size);
            assert!(!bytes.is_empty());
            assert!(
                bytes.starts_with(b"RNXDEP01"),
                "product bundle magic mismatch: {:?}",
                &bytes[..bytes.len().min(16)]
            );
        }
        assert!(
            scratch_dirs_for(id).is_empty(),
            "scratch root must be removed after success"
        );
        outputs
    }

    fn reassemble(cas: &RamCas, output: &OutputFile) -> Vec<u8> {
        let mut bytes = Vec::new();
        for digest in &output.chunks {
            bytes.extend_from_slice(&cas.get(digest).expect("output chunk stored"));
        }
        bytes
    }

    fn scratch_dirs_for(action_id: u64) -> Vec<PathBuf> {
        let prefix = format!("rnx-mesh-{}-{action_id}-", std::process::id());
        let mut dirs = Vec::new();
        if let Ok(entries) = std::fs::read_dir(std::env::temp_dir()) {
            for entry in entries.flatten() {
                if entry
                    .file_name()
                    .to_string_lossy()
                    .starts_with(prefix.as_str())
                {
                    dirs.push(entry.path());
                }
            }
        }
        dirs.sort();
        dirs
    }

    fn clean_scratch_dirs(action_id: u64) {
        for dir in scratch_dirs_for(action_id) {
            let _ = std::fs::remove_dir_all(dir);
        }
    }

    #[test]
    fn mesh_worker_executes_vendor_action() {
        let cas = RamCas::new(64 * 1024 * 1024);
        execute_sample_action(&cas, 910_001, &local_host_triple());
    }

    #[test]
    fn mesh_worker_switches_targets_in_one_process() {
        let cas = RamCas::new(64 * 1024 * 1024);
        let host = local_host_triple();
        let other = ["aarch64-unknown-linux-gnu", "x86_64-unknown-linux-gnu"]
            .into_iter()
            .find(|triple| *triple != host)
            .expect("a non-host linux triple");
        execute_sample_action(&cas, 910_006, &host);
        assert_eq!(sysroot::target::active_target().triple, host);
        execute_sample_action(&cas, 910_007, other);
        assert_eq!(sysroot::target::active_target().triple, other);
        execute_sample_action(&cas, 910_008, &host);
        assert_eq!(sysroot::target::active_target().triple, host);
    }

    #[test]
    fn mesh_worker_rejects_toolchain_mismatch() {
        let cas = RamCas::new(64 * 1024 * 1024);
        let mut action = sample_action(910_002, Vec::new());
        action.toolchain_digest = "0".repeat(64);
        let err = execute_action(&action, &cas).unwrap_err();
        assert!(err.contains("toolchain mismatch"), "{err}");
    }

    #[test]
    fn mesh_worker_rejects_cross_target_digest() {
        let cas = RamCas::new(64 * 1024 * 1024);
        let host = local_host_triple();
        let Some(other) = sysroot::target::accepted_triples()
            .into_iter()
            .find(|t| *t != host)
        else {
            return;
        };
        let mut action = sample_action(910_005, Vec::new());
        action.target_triple = other.to_string();
        let err = execute_action(&action, &cas).unwrap_err();
        assert!(err.contains("toolchain mismatch"), "{err}");
        assert!(err.contains(&other), "{err}");
    }

    #[test]
    fn mesh_worker_rejects_missing_chunks() {
        let cas = RamCas::new(64 * 1024 * 1024);
        let missing_digest = sha256_hex(b"not stored in the cas\n");
        let action = sample_action(
            910_003,
            vec![FileInput {
                rel_path: "src/main.rnx".to_string(),
                digest: missing_digest.clone(),
            }],
        );
        let err = execute_action(&action, &cas).unwrap_err();
        assert!(err.contains("missing 1"), "{err}");
        assert!(err.contains(&missing_digest[..16]), "{err}");
    }

    #[test]
    fn mesh_worker_rejects_path_traversal() {
        let cas = RamCas::new(64 * 1024 * 1024);
        let files = store_files(
            &cas,
            &[("../evil.rnx", "fn Main(): Int { return 0; }\n")],
        );
        let action = sample_action(910_004, files);
        clean_scratch_dirs(910_004);
        let _ = std::fs::remove_file(std::env::temp_dir().join("evil.rnx"));
        let err = execute_action(&action, &cas).unwrap_err();
        assert!(err.contains("unsafe rel path"), "{err}");
        assert!(!std::env::temp_dir().join("evil.rnx").exists());
        assert!(
            scratch_dirs_for(910_004).is_empty(),
            "scratch root must be removed after failure"
        );
    }
}
