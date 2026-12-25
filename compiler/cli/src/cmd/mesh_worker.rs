use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, MutexGuard};

use crate::mesh_proto::{
    install_sysroot_pack, Action, ChunkStore, OutputFile, TestJob, CHUNK_BYTES,
    SHARD_EVENTS_REL_PATH, chunk_digests, sha256_hex, shard_result_summary, toolchain_digest_for,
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

/// Execute one test shard (P2b part 2). Verifies the membership digest
/// before running anything, runs the frozen subset in-process, stores
/// the `__RNX_TEST_EVENT__` stream chunks in the CAS, and returns the
/// `shard-events` output plus its summary tail.
pub fn execute_test_job(
    action: &Action,
    job: &TestJob,
    cas: &dyn ChunkStore,
) -> Result<(OutputFile, String, bool), String> {
    // Digest verify first: recompute the P2a pocket digest from the
    // packed membership and the action's package.
    let recomputed = crate::mesh_proto::membership_digest_pocket(&action.target_pkg, &job.membership);
    if recomputed != job.membership_digest {
        return Err(format!(
            "membership digest mismatch: got {recomputed}, expected {}",
            job.membership_digest
        ));
    }
    // Materialize the action files (same as run_action), then run the
    // frozen subset under a stripped env.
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

    // Env strip: only the allowlist survives; secrets never ride along
    // (precedent shards.py:101-104, PLAN risk 3). Process-wide mutation
    // is serialized on BUILD_ENV_LOCK, like the build env guard.
    let saved: Vec<(std::ffi::OsString, std::ffi::OsString)> = std::env::vars_os().collect();
    let _lock: MutexGuard<()> = BUILD_ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    for (key, _value) in &saved {
        unsafe { std::env::remove_var(key) };
    }
    for key in &job.env_allowlist {
        if let Some((_, value)) = saved
            .iter()
            .find(|(k, _)| k.to_string_lossy() == *key)
        {
            unsafe { std::env::set_var(key, value) };
        }
    }
    for secret in ["RNX_MESH_TOKEN", "GITHUB_STEP_SUMMARY"] {
        unsafe { std::env::remove_var(secret) };
    }
    let mut removed_lto: Vec<std::ffi::OsString> = Vec::new();
    for (key, _) in &saved {
        if key.to_string_lossy().starts_with("RNX_RUST_LTO") {
            removed_lto.push(key.clone());
        }
    }
    for key in &removed_lto {
        unsafe { std::env::remove_var(&key) };
    }
    // Group the frozen membership by file (frozen order preserved) and
    // run each file's subset in-process through the test harness.
    let mut stream = String::new();
    let mut current_file: Option<String> = None;
    let mut current_names: Vec<String> = Vec::new();
    let mut saw_oom = false;
    let flush_file = |stream: &mut String, file: &str, names: &[String], saw_oom: &mut bool| -> Result<(), String> {
        let cfg = crate::CompileConfig::default();
        let mut profiler = frontend::profiler::PassProfiler::disabled();
        let (lowered, _p, _count) = crate::load_test_program_cfg_failure_skip_only(
            &root,
            None,
            false,
            1,
            &cfg,
            &[],
            Some(file),
            Some(names),
        )
        .map_err(|err| {
            err.into_diags()
                .iter()
                .map(|d| d.message.clone())
                .collect::<Vec<_>>()
                .join("; ")
        })?;
        let outcome = crate::run_test_harness_cfg(
            lowered,
            crate::TestBackend::Interpreter,
            &cfg,
            &mut profiler,
        );
        match outcome {
            crate::TestOutcome::Completed { output, .. } => {
                for line in output {
                    stream.push_str(&line);
                    stream.push('\n');
                }
                Ok(())
            }
            crate::TestOutcome::Compile(failure) => Err(
                failure
                    .into_diags()
                    .iter()
                    .map(|d| d.message.clone())
                    .collect::<Vec<_>>()
                    .join("; "),
            ),
            crate::TestOutcome::Runtime(message) => {
                // Exit 137 / OOM-kill surfaces as a fatal runtime message.
                let lower = message.to_ascii_lowercase();
                if lower.contains("oom")
                    || lower.contains("out of memory")
                    || lower.contains("cannot allocate")
                    || lower.contains("killed")
                {
                    *saw_oom = true;
                }
                Err(message)
            }
        }
    };
    for entry in &job.membership {
        let Some((file, name)) = entry.split_once("::") else {
            continue;
        };
        if current_file.as_deref() != Some(file) {
            if let Some(prev) = current_file.take() {
                flush_file(&mut stream, &prev, &current_names, &mut saw_oom)?;
                current_names.clear();
            }
            current_file = Some(file.to_string());
        }
        current_names.push(name.to_string());
    }
    if let Some(file) = current_file.take() {
        flush_file(&mut stream, &file, &current_names, &mut saw_oom)?;
    }

    // Restore the environment before storing the result.
    for (key, _) in &saved {
        unsafe { std::env::remove_var(key) };
    }
    for (key, value) in &saved {
        unsafe { std::env::set_var(key, value) };
    }
    drop(_lock);

    let (passed, failed, skipped) = count_stream_results(&stream);
    let summary = shard_result_summary(passed, failed, skipped, 0);
    let chunks = chunk_digests(stream.as_bytes());
    for (index, digest) in chunks.iter().enumerate() {
        let start = index * CHUNK_BYTES;
        let end = (start + CHUNK_BYTES).min(stream.len());
        cas.put(digest, stream[start..end].as_bytes())
            .map_err(|e| format!("cannot store event chunk {digest}: {e}"))?;
    }
    Ok((
        OutputFile {
            rel_path: SHARD_EVENTS_REL_PATH.to_string(),
            chunks,
            size: stream.len() as u64,
        },
        summary,
        saw_oom,
    ))
}

fn count_stream_results(stream: &str) -> (u32, u32, u32) {
    let mut passed = 0u32;
    let mut failed = 0u32;
    let mut skipped = 0u32;
    for line in stream.lines() {
        let Some(value) = parse_event_json(line) else { continue };
        match value.get("kind").and_then(|v| v.as_str()).unwrap_or("") {
            "test_pass" => passed += 1,
            "test_fail" => failed += 1,
            "test_skip" => skipped += 1,
            _ => {}
        }
    }
    (passed, failed, skipped)
}

fn parse_event_json(line: &str) -> Option<serde_json::Value> {
    let plain = crate::term::strip_ansi(line);
    let json = plain.strip_prefix(crate::test_runner::EVENT_PREFIX)?;
    serde_json::from_str(json).ok()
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
        let mismatch = format!(
            "toolchain mismatch for target `{}`: action {} != worker {}",
            action.target_triple,
            digest_prefix(&action.toolchain_digest),
            digest_prefix(&expected)
        );
        let store = sysroot::store::Store::default_store();
        match install_sysroot_pack(cas, &store, &action.target_triple, &action.toolchain_digest) {
            Ok(_) => {
                let after = toolchain_digest_for(&action.target_triple);
                if after != action.toolchain_digest {
                    return Err(format!(
                        "{mismatch}; sysroot pack installed but toolchain still differs (worker {})",
                        digest_prefix(&after)
                    ));
                }
            }
            Err(e) => return Err(format!("{mismatch}; {e}")),
        }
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
    use crate::mesh_proto::{
        install_sysroot_pack, seed_sysroot_pack, sysroot_pack_key, sysroot_pack_parts_from_dir,
        FileInput, RamCas, local_host_triple,
    };
    use std::collections::BTreeMap;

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

    fn dummy_pack_manifest(triple: &str) -> String {
        let target = sysroot::target::Target::parse(triple).unwrap();
        let capabilities: Vec<String> = target
            .capabilities
            .iter()
            .map(|c| format!("\"{}\"", c.as_str()))
            .collect();
        let tier = match target.tier.as_str() {
            "1" => 1,
            "2" => 2,
            _ => 3,
        };
        format!(
            "{{\"version\": 2, \"target\": \"{triple}\", \"arch\": \"{}\", \"os\": \"{}\", \"env\": \"{}\", \"object\": \"{}\", \"libc\": \"{}\", \"pointer_width\": {}, \"endian\": \"{}\", \"tier\": {tier}, \"capabilities\": [{}], \"cpu\": {{\"model\": \"generic\", \"features\": \"\"}}, \"loader\": null, \"kernel_min\": null, \"glibc_baseline\": null, \"prelude\": \"@std/prelude\", \"link\": {{\"search\": [\"lib/rustlib/{triple}/lib\"], \"crt\": {{\"static\": [\"crt1.o\"]}}, \"crt_end\": {{}}, \"libs\": {{}}, \"builtins\": null, \"runtime\": \"libruntime_native.a\"}}, \"runtime\": {{\"abi\": 1, \"file\": \"libruntime_native.a\", \"sha256\": null}}, \"integrity\": {{\"algorithm\": \"sha256\", \"digest\": \"sha256:{}\"}}}}",
            target.arch.as_str(),
            target.os.as_str(),
            target.env.as_str(),
            target.object.as_str(),
            target.libc.as_str(),
            target.pointer_width,
            target.endian.as_str(),
            capabilities.join(", "),
            "0".repeat(64),
        )
    }

    fn dummy_pack_dir(tag: &str, triple: &str, runtime: &[u8]) -> PathBuf {
        static SEQ: AtomicU64 = AtomicU64::new(0);
        let seq = SEQ.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "rnx-mesh-worker-pack-{tag}-{}-{seq}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        let lib = dir.join("lib").join("rustlib").join(triple).join("lib");
        std::fs::create_dir_all(&lib).unwrap();
        std::fs::write(lib.join("crt1.o"), b"crt1").unwrap();
        std::fs::write(lib.join("libruntime_native.a"), runtime).unwrap();
        std::fs::write(
            dir.join(sysroot::pack::MANIFEST_FILE),
            dummy_pack_manifest(triple),
        )
        .unwrap();
        let digest = sysroot::pack::Pack::digest(&dir).unwrap();
        let body = dummy_pack_manifest(triple).replace(&"0".repeat(64), &digest[7..]);
        std::fs::write(dir.join(sysroot::pack::MANIFEST_FILE), body).unwrap();
        dir
    }

    fn seed_dummy_pack(cas: &RamCas, triple: &str, toolchain: &str) -> String {
        let dir = dummy_pack_dir("seed", triple, b"runtime-bytes");
        let parts = sysroot_pack_parts_from_dir(&dir, toolchain).unwrap();
        let manifest: crate::mesh_proto::SysrootPackManifest =
            serde_json::from_slice(&parts.manifest).unwrap();
        let digest = manifest.pack_digest.clone();
        seed_sysroot_pack(cas, &parts).unwrap();
        let _ = std::fs::remove_dir_all(&dir);
        digest
    }

    struct TamperCas {
        inner: RamCas,
        tampered: BTreeMap<String, Vec<u8>>,
    }

    impl crate::mesh_proto::ChunkStore for TamperCas {
        fn have(&self, digest: &str) -> bool {
            self.inner.have(digest)
        }
        fn get(&self, digest: &str) -> Option<Vec<u8>> {
            match self.tampered.get(digest) {
                Some(bytes) => Some(bytes.clone()),
                None => self.inner.get(digest),
            }
        }
        fn put(&self, digest: &str, bytes: &[u8]) -> Result<(), String> {
            self.inner.put(digest, bytes)
        }
        fn stats(&self) -> (u64, u64) {
            self.inner.stats()
        }
    }

    #[test]
    fn mesh_worker_installs_sysroot_pack_on_demand() {
        let triple = "x86_64-unknown-linux-musl";
        let toolchain = "ab".repeat(32);
        let cas = RamCas::new(64 * 1024 * 1024);
        let pack_digest = seed_dummy_pack(&cas, triple, &toolchain);
        assert!(cas.have(&sysroot_pack_key(triple, &toolchain)));

        static SEQ: AtomicU64 = AtomicU64::new(0);
        let seq = SEQ.fetch_add(1, Ordering::Relaxed);
        let home = std::env::temp_dir().join(format!(
            "rnx-mesh-worker-home-{}-{seq}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&home);
        let store = sysroot::store::Store::at(&home);
        let installed = install_sysroot_pack(&cas, &store, triple, &toolchain)
            .expect("pack installs from the chunk store");
        assert_eq!(installed.digest, pack_digest);
        assert_eq!(installed.triple, triple);
        assert_eq!(store.current_digest(triple), Some(pack_digest.clone()));
        store.verify(triple).expect("installed pack verifies");
        let runtime = installed
            .path
            .join("lib/rustlib/x86_64-unknown-linux-musl/lib/libruntime_native.a");
        assert_eq!(std::fs::read(&runtime).unwrap(), b"runtime-bytes");
        assert!(installed
            .path
            .join(sysroot::pack::MANIFEST_FILE)
            .is_file());
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn mesh_worker_rejects_tampered_pack_chunk() {
        let triple = "x86_64-unknown-linux-musl";
        let toolchain = "cd".repeat(32);
        let dir = dummy_pack_dir("tamper", triple, b"runtime-bytes");
        let parts = sysroot_pack_parts_from_dir(&dir, &toolchain).unwrap();
        let _ = std::fs::remove_dir_all(&dir);
        let inner = RamCas::new(64 * 1024 * 1024);
        seed_sysroot_pack(&inner, &parts).unwrap();
        let victim = parts.chunks[0].0.clone();
        let mut tampered = BTreeMap::new();
        tampered.insert(victim.clone(), b"evil bytes".to_vec());
        let cas = TamperCas {
            inner,
            tampered,
        };

        static SEQ: AtomicU64 = AtomicU64::new(0);
        let seq = SEQ.fetch_add(1, Ordering::Relaxed);
        let home = std::env::temp_dir().join(format!(
            "rnx-mesh-worker-tamper-home-{}-{seq}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&home);
        let store = sysroot::store::Store::at(&home);
        let err = install_sysroot_pack(&cas, &store, triple, &toolchain).unwrap_err();
        assert!(err.contains("integrity check"), "{err}");
        assert!(err.contains(&victim), "{err}");
        assert!(store.list().is_empty(), "tampered pack must not install");
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn mesh_worker_reports_missing_sysroot_pack() {
        let cas = RamCas::new(64 * 1024 * 1024);
        let toolchain = "ef".repeat(32);
        let mut action = sample_action(910_009, Vec::new());
        action.toolchain_digest = toolchain.clone();
        let err = execute_action(&action, &cas).unwrap_err();
        assert!(err.contains("toolchain mismatch"), "{err}");
        assert!(err.contains("missing sysroot pack"), "{err}");
        assert!(
            err.contains(&sysroot_pack_key(&action.target_triple, &toolchain)),
            "{err}"
        );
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
