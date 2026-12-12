use crate::checksum::Sha256;
use crate::rustdep::bridge::{self, BridgeFiles, BridgeInputs, BridgeProfile, LtoMode};
use crate::rustdep::toolchain::{ToolchainInfo, find_tool};
use diagnostics::{Code, Diagnostic};
use std::path::{Path, PathBuf};
use std::process::Command;

pub const NATIVE_LIB_NAME: &str = "rnx_rust_bridge";

// Cargo locks the shared target directory only while it builds. Another
// bridge build can replace librnx_rust_bridge.a before this process copies it
// into its own key directory, and cache eviction must not touch a tree in use,
// so hold a lock across rustdoc, pruning, build and staging.
#[cfg(unix)]
struct TargetLock {
    fd: i32,
}

#[cfg(unix)]
impl TargetLock {
    fn acquire(dir: &Path) -> Result<Self, Diagnostic> {
        let fd = open_lock_file(dir)?;
        if unsafe { libc::flock(fd, libc::LOCK_EX) } != 0 {
            unsafe { libc::close(fd) };
            return Err(Diagnostic::new(Code::E108, "cannot lock bridge build target".to_string()));
        }
        Ok(Self { fd })
    }

    fn try_acquire(dir: &Path) -> Option<Self> {
        let fd = open_lock_file(dir).ok()?;
        if unsafe { libc::flock(fd, libc::LOCK_EX | libc::LOCK_NB) } != 0 {
            unsafe { libc::close(fd) };
            return None;
        }
        Some(Self { fd })
    }
}

#[cfg(unix)]
fn open_lock_file(dir: &Path) -> Result<i32, Diagnostic> {
    use std::os::unix::ffi::OsStrExt;
    let path = dir.join(".bridge-build.lock");
    let path = std::ffi::CString::new(path.as_os_str().as_bytes())
        .map_err(|e| Diagnostic::new(Code::E108, format!("invalid bridge lock path: {e}")))?;
    let fd = unsafe { libc::open(path.as_ptr(), libc::O_CREAT | libc::O_RDWR, 0o600) };
    if fd < 0 {
        return Err(Diagnostic::new(Code::E108, "cannot open bridge build lock".to_string()));
    }
    Ok(fd)
}

#[cfg(not(unix))]
struct TargetLock;

#[cfg(not(unix))]
impl TargetLock {
    fn acquire(_dir: &Path) -> Result<Self, Diagnostic> {
        Ok(Self)
    }

    fn try_acquire(_dir: &Path) -> Option<Self> {
        None
    }
}

pub fn prune_bridge_cache(root: &Path, protected: Option<&str>, keep_bytes: Option<u64>) -> u64 {
    let target = bridge::bridge_target_root(root);
    let Some(_lock) = TargetLock::try_acquire(&target) else {
        return 0;
    };
    let cap = keep_bytes.unwrap_or_else(|| crate::cache::effective_cap(&target, None));
    bridge::prune_cache_at(root, &target, protected, cap)
}

#[cfg(unix)]
impl Drop for TargetLock {
    fn drop(&mut self) {
        unsafe {
            libc::flock(self.fd, libc::LOCK_UN);
            libc::close(self.fd);
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BridgeArtifact {
    pub static_path: PathBuf,
    pub shared_path: PathBuf,
    pub sha256: String,
    pub key: String,
    pub native_libs: Vec<String>,
    pub native_lib_paths: Vec<PathBuf>,
}

fn windows_host_import(source: &Path, target_dir: &Path) -> Result<PathBuf, String> {
    let mut symbols: Vec<&str> = include_str!("../../../runtime/host_exports.txt")
        .lines()
        .map(str::trim)
        .filter(|name| !name.is_empty())
        .collect();
    symbols.sort();
    symbols.dedup();
    if symbols.is_empty() {
        return Err("empty host export list".to_string());
    }
    let def = source.join("rnx_host.def");
    let exports = symbols
        .iter()
        .map(|name| format!("    {name}"))
        .collect::<Vec<_>>()
        .join("\n");
    std::fs::write(&def, format!("LIBRARY rnx.exe\nEXPORTS\n{exports}\n"))
        .map_err(|e| format!("cannot write host import definition: {e}"))?;
    let lib = target_dir.join("rnx_host_import.lib");
    let mut last = String::new();
    for tool in ["dlltool", "x86_64-w64-mingw32-dlltool"] {
        match Command::new(tool)
            .args(["-d"])
            .arg(&def)
            .args(["-D", "rnx.exe", "-l"])
            .arg(&lib)
            .output()
        {
            Ok(out) if out.status.success() => return Ok(lib),
            Ok(out) => last = String::from_utf8_lossy(&out.stderr).trim().to_string(),
            Err(e) => last = e.to_string(),
        }
    }
    Err(format!("no usable dlltool: {last}"))
}

fn rustdoc_external_crates(target_dir: &Path, inputs: &BridgeInputs) -> std::collections::BTreeSet<String> {
    let mut names = std::collections::BTreeSet::new();
    let doc_dir = target_dir.join(&inputs.host).join("doc");
    for request in &inputs.requests {
        let candidates = [
            format!("{}.json", request.cargo_name),
            format!("{}.json", request.cargo_name.replace('-', "_")),
        ];
        let Some(text) = candidates
            .iter()
            .find_map(|name| std::fs::read_to_string(doc_dir.join(name)).ok())
        else {
            continue;
        };
        let Ok(value) = serde_json::from_str::<serde_json::Value>(&text) else {
            continue;
        };
        let Some(external) = value.get("external_crates").and_then(serde_json::Value::as_object) else {
            continue;
        };
        for info in external.values() {
            if let Some(name) = info.get("name").and_then(serde_json::Value::as_str) {
                names.insert(name.replace('-', "_"));
            }
        }
    }
    names
}

fn target_crate_versions(
    cargo: &Path,
    manifest: &Path,
    host: &str,
    target_dir: &Path,
) -> Result<std::collections::BTreeMap<String, std::collections::BTreeSet<String>>, Diagnostic> {
    let output = Command::new(cargo)
        .arg("metadata")
        .arg("--format-version")
        .arg("1")
        .arg("--filter-platform")
        .arg(host)
        .arg("--manifest-path")
        .arg(manifest)
        .env("CARGO_TARGET_DIR", target_dir)
        .output()
        .map_err(|e| Diagnostic::new(Code::E108, format!("cannot run cargo metadata for the Rust bridge: {e}")))?;
    if !output.status.success() {
        return Err(Diagnostic::new(
            Code::E108,
            format!(
                "cargo metadata failed for the generated Rust bridge: {}",
                String::from_utf8_lossy(&output.stderr).trim()
            ),
        ));
    }
    let value: serde_json::Value = serde_json::from_slice(&output.stdout)
        .map_err(|e| Diagnostic::new(Code::E108, format!("cannot parse cargo metadata for the Rust bridge: {e}")))?;
    let mut versions: std::collections::BTreeMap<String, std::collections::BTreeSet<String>> =
        std::collections::BTreeMap::new();
    if let Some(packages) = value.get("packages").and_then(|value| value.as_array()) {
        for package in packages {
            let Some(name) = package.get("name").and_then(|value| value.as_str()) else { continue };
            let Some(version) = package.get("version").and_then(|value| value.as_str()) else { continue };
            versions
                .entry(name.replace('-', "_"))
                .or_insert_with(std::collections::BTreeSet::new)
                .insert(version.to_string());
        }
    }
    Ok(versions)
}

pub fn build_bridge(
    root: &Path,
    key: &str,
    inputs: &BridgeInputs,
    toolchain: &ToolchainInfo,
) -> Result<BridgeArtifact, Diagnostic> {
    let target_dir = bridge::bridge_target_dir(root, key);
    std::fs::create_dir_all(&target_dir).map_err(|e| {
        Diagnostic::new(Code::E108, format!("cannot create Rust bridge target directory: {e}"))
    })?;
    let files = bridge::generate_bridge(root, key, inputs)
        .map_err(|e| Diagnostic::new(Code::E108, format!("cannot generate Rust bridge: {e}")))?;
    let (items, traits, defaults, dropped_by_module) = crate::rustdep::rustdoc::generate_rustdoc_json(root, key, inputs, toolchain)?;
    let opaque_paths: std::collections::BTreeMap<String, String> = inputs
        .opaque_paths_by_module()
        .into_values()
        .flatten()
        .collect();
    if let Some(diagnostic) = crate::rustdep::infer::check_call_site_bindings_with_opaques(
        root,
        &items,
        &opaque_paths,
    )
    .into_iter()
    .next()
    {
        return Err(diagnostic);
    }
    let monomorphs = crate::rustdep::infer::infer_monomorphs(&defaults, &items);
    let monomorphs = crate::rustdep::infer::infer_from_rnx_sources_with_opaques(
        root,
        &items,
        monomorphs,
        &opaque_paths,
    );
    let used: Option<std::collections::BTreeSet<String>> = if inputs.used_symbols.is_empty() {
        None
    } else {
        Some(inputs.used_symbols.iter().cloned().collect())
    };
    if let Some(diagnostic) = crate::rustdep::infer::rejected_rust_items_with_promise(&items, &traits, &monomorphs, used.as_ref(), inputs.async_promise()).into_iter().next() {
        return Err(diagnostic);
    }
    let externals = inputs.opaque_paths_by_module();
    let constructors = inputs.opaque_constructors_by_module();
    let methods = inputs.opaque_methods_by_module();
    let module_crates: std::collections::BTreeMap<String, String> = inputs
        .requests
        .iter()
        .map(|request| {
            (
                request.name.clone(),
                request.cargo_name.replace('-', "_"),
            )
        })
        .collect();
    let (exports, keep_symbols, unsupported) = crate::rustdep::rustdoc::c_exports_with_promise_methods(
        &items,
        &traits,
        &monomorphs,
        used.as_ref(),
        inputs.async_promise(),
        inputs.native_trace_enabled(),
        inputs.main_class(),
        &externals,
        &constructors,
        &methods,
        &crate::rustdep::rustdoc::declared_media_modules(&inputs.requests),
        &module_crates,
    );
    if !unsupported.is_empty() {
        let wrappers = files.dir.join("wrappers");
        let first = unsupported
            .first()
            .map(|item| format!("{}::{}", item.module_path.join("::"), item.name))
            .unwrap_or_default();
        let diagnostic = Diagnostic::new(
            Code::W110,
            format!(
                "rnx could not wrap {} exported Rust item(s), starting with `{}`; details are under {}",
                unsupported.len(),
                first,
                wrappers.display()
            ),
        )
        .with_file(wrappers.clone())
        .with_hint(format!(
            "open the `.unsupported.md` files under {} and adjust or remove the listed items",
            wrappers.display()
        ));
        let theme = diagnostics::theme::AuraTheme::active();
        let hook = diagnostics::tree_hook::TreeHook {
            title: format!("warning[{}]: {}", diagnostic.code, diagnostic.message),
            location: Some(wrappers.display().to_string()),
            context: Vec::new(),
            pointer_line: 0,
            pointer_col: 0,
            got: None,
            expected: None,
            footer: diagnostic.hint.as_deref().map(|hint| format!("hint: {hint}")),
            footer2: None,
            trace: Vec::new(),
            omitted_frames: 0,
        };
        eprint!("{}", diagnostics::tree_hook::render(&theme, &hook));
    }
    let source = std::fs::read_to_string(&files.source_path)
        .map_err(|e| Diagnostic::new(Code::E108, format!("cannot read bridge source: {e}")))?;
    let source = if exports.is_empty() { source } else { format!("{source}\n{exports}") };
    let roots = bridge::scan_path_roots(&source);
    let source = if roots.contains("alloc") { bridge::with_alloc_extern(&source) } else { source };
    std::fs::write(&files.source_path, &source)
        .map_err(|e| Diagnostic::new(Code::E108, format!("cannot write bridge source: {e}")))?;
    let mut declared: std::collections::BTreeSet<String> = std::collections::BTreeSet::new();
    for request in &inputs.requests {
        declared.insert(request.name.clone());
        declared.insert(request.name.replace('-', "_"));
        declared.insert(request.cargo_name.clone());
        declared.insert(request.cargo_name.replace('-', "_"));
    }
    let rustdoc_crates = rustdoc_external_crates(&target_dir, inputs);
    let external: std::collections::BTreeSet<String> = roots
        .into_iter()
        .filter(|root| !bridge::is_builtin_crate_root(root))
        .filter(|root| {
            let normalized = root.replace('-', "_");
            rustdoc_crates.contains(&normalized)
        })
        .filter(|root| !declared.contains(&root.replace('-', "_")))
        .collect();
    if !external.is_empty() {
        let lock_text = std::fs::read_to_string(files.cargo_lock_path())
            .map_err(|e| Diagnostic::new(Code::E108, format!("cannot read generated Cargo.lock: {e}")))?;
        let packages = bridge::parse_cargo_lock(&lock_text);
        let target_versions = target_crate_versions(&toolchain.cargo_path, &files.manifest_path, &inputs.host, &target_dir)?;
        let mut extra: std::collections::BTreeMap<String, String> = std::collections::BTreeMap::new();
        for root in &external {
            let (name, version) = bridge::resolve_lock_version(&packages, root, &declared, &target_versions).map_err(|e| {
                Diagnostic::new(Code::E108, e)
                    .with_hint("check the external crate paths emitted by the generated Rust bridge")
            })?;
            extra.insert(name, version);
        }
        let manifest = std::fs::read_to_string(&files.manifest_path)
            .map_err(|e| Diagnostic::new(Code::E108, format!("cannot read bridge manifest: {e}")))?;
        let merged = bridge::merge_dependencies(&manifest, &extra);
        std::fs::write(&files.manifest_path, merged)
            .map_err(|e| Diagnostic::new(Code::E108, format!("cannot write bridge manifest: {e}")))?;
    }
    let surface_digests = crate::rustdep::surface::generate_surfaces(key, &items, &traits, inputs)?;
    crate::rustdep::build_layout::ensure_layout(root, key, &surface_digests, &monomorphs, inputs, &items, &traits, &dropped_by_module)?;
    // Only the prune, Cargo build and staging need the shared-target lock.
    // Holding it across rustdoc serializes independent bridge builds.
    let _target_lock = TargetLock::acquire(&target_dir)?;
    let cap = crate::cache::effective_cap(&target_dir, None);
    bridge::prune_cache_at(root, &target_dir, Some(key), cap);
    let release = inputs.profile == BridgeProfile::Release;
    let mut command = Command::new(&toolchain.cargo_path);
    command
        .arg("build")
        .arg("--manifest-path")
        .arg(&files.manifest_path)
        .arg("--target")
        .arg(&inputs.host)
        .arg("--message-format=json-render-diagnostics")
        .env("CARGO_TARGET_DIR", &target_dir);
    if release {
        command.arg("--release");
    }
    let mut rustflags = String::new();
    if inputs.lto != LtoMode::Off {
        rustflags.push_str("-Clinker-plugin-lto");
    }
    if inputs.host.contains("apple-darwin") {
        if !rustflags.is_empty() {
            rustflags.push(' ');
        }
        // The bridge defers host runtime symbols such as rnx_panic to the
        // loading executable. Mach-O ld requires that intent to be explicit.
        rustflags.push_str("-Clink-arg=-Wl,-undefined,dynamic_lookup");
    }
    if inputs.host.contains("windows") {
        let import = windows_host_import(&files.dir, &target_dir).map_err(|e| {
            Diagnostic::new(Code::E108, format!("cannot stage Windows host import: {e}"))
        })?;
        if !rustflags.is_empty() {
            rustflags.push(' ');
        }
        rustflags.push_str(&format!("-Clink-arg={}", import.display()));
    }
    if !rustflags.is_empty() {
        command.env("RUSTFLAGS", rustflags);
    }
    let output = command
        .output()
        .map_err(|e| Diagnostic::new(Code::E108, format!("cannot run cargo build: {e}")))?;
    if !output.status.success() {
        let err = String::from_utf8_lossy(&output.stderr).trim().to_string();
        return Err(Diagnostic::new(
            Code::E108,
            format!("cargo could not build the Rust bridge: {}", if err.is_empty() { "non-zero exit status" } else { &err }),
        ));
    }
    let mut native_libs: Vec<String> = Vec::new();
    let mut native_lib_paths: Vec<PathBuf> = Vec::new();
    for line in String::from_utf8_lossy(&output.stdout).lines() {
        let Ok(msg) = serde_json::from_str::<serde_json::Value>(line) else { continue };
        if msg.get("reason").and_then(|r| r.as_str()) != Some("build-script-executed") {
            continue;
        }
        let Some(libs) = msg.get("linked_libs").and_then(|v| v.as_array()) else { continue };
        for lib in libs.iter().filter_map(|v| v.as_str()) {
            if let Some(name) = lib.strip_prefix("dylib=").or_else(|| lib.strip_prefix("static=")) {
                if !name.is_empty() {
                    native_libs.push(name.to_string());
                }
            } else if !lib.is_empty() && !lib.contains('=') {
                native_libs.push(lib.to_string());
            }
        }
        if let Some(paths) = msg.get("linked_paths").and_then(|v| v.as_array()) {
            for path in paths.iter().filter_map(|v| v.as_str()) {
                if let Some(dir) = path.strip_prefix("native=") {
                    let dir = PathBuf::from(dir);
                    if dir.is_absolute() {
                        native_lib_paths.push(dir);
                    }
                }
            }
        }
    }
    native_libs.sort();
    native_libs.dedup();
    native_lib_paths.sort();
    native_lib_paths.dedup();
    let profile_dir = if release { "release" } else { "debug" };
    let profile_target = target_dir.join(&inputs.host).join(profile_dir);
    let package = bridge::bridge_package_name(key);
    let static_path = profile_target.join(format!("lib{package}.a"));
    let shared_name = if inputs.host.contains("windows") {
        format!("{package}.dll")
    } else if inputs.host.contains("darwin") || inputs.host.contains("macos") {
        format!("lib{package}.dylib")
    } else {
        format!("lib{package}.so")
    };
    let shared_path = profile_target.join(shared_name);
    for path in [&static_path, &shared_path] {
        if !path.is_file() {
            return Err(Diagnostic::new(
                Code::E108,
                format!("cargo built no bridge artifact at {}", path.display()),
            ));
        }
    }
    let staged_static = files.dir.join(format!("lib{NATIVE_LIB_NAME}.a"));
    let static_path = if inputs.lto != LtoMode::Off {
        std::fs::copy(&static_path, &staged_static).map_err(|e| {
            Diagnostic::new(Code::E108, format!("cannot stage bridge archive: {e}"))
        })?;
        staged_static
    } else {
        internalize_rust_symbols(&static_path, &files.dir, &keep_symbols)?
    };
    let bridge_shared = files.dir.join(format!("lib{NATIVE_LIB_NAME}.so"));
    std::fs::copy(&shared_path, &bridge_shared).map_err(|e| {
        Diagnostic::new(Code::E108, format!("cannot stage bridge shared library: {e}"))
    })?;
    let linked_bytes = std::fs::read(&static_path)
        .map_err(|e| Diagnostic::new(Code::E108, format!("cannot read bridge artifact: {e}")))?;
    Ok(BridgeArtifact {
        static_path,
        shared_path,
        sha256: format!("sha256:{}", Sha256::hexdigest(&linked_bytes)),
        key: key.to_string(),
        native_libs,
        native_lib_paths,
    })
}

pub fn fingerprint(artifact: &BridgeArtifact, files: &BridgeFiles) -> String {
    format!("{}:{}:{}", files.manifest_path.display(), artifact.key, artifact.sha256)
}

fn keep_symbol(name: &str, keep_symbols: &[String], referenced: &std::collections::BTreeSet<String>) -> bool {
    if name.contains("__rustc")
        || name.contains("__rust_alloc")
        || name.contains("__rust_dealloc")
        || name.contains("__rust_realloc")
    {
        return false;
    }
    name.starts_with("rnx_")
        || keep_symbols.iter().any(|symbol| name.ends_with(symbol))
        || referenced.contains(name)
}

fn internalize_rust_symbols(
    static_path: &Path,
    dir: &Path,
    keep_symbols: &[String],
) -> Result<PathBuf, Diagnostic> {
    let nm = find_tool("llvm-nm")
        .or_else(|_| find_tool("nm"))
        .map_err(|e| Diagnostic::new(Code::E108, format!("cannot internalize Rust bridge symbols: {e}")))?;
    let objcopy = find_tool("objcopy")
        .or_else(|_| find_tool("llvm-objcopy"))
        .map_err(|e| Diagnostic::new(Code::E108, format!("cannot internalize Rust bridge symbols: {e}")))?;
    let listing = Command::new(&nm)
        .arg("-g")
        .arg("--defined-only")
        .arg("--format=posix")
        .arg(static_path)
        .output()
        .map_err(|e| Diagnostic::new(Code::E108, format!("cannot list bridge symbols: {e}")))?;
    if !listing.status.success() {
        return Err(Diagnostic::new(
            Code::E108,
            format!("cannot list bridge symbols: {}", String::from_utf8_lossy(&listing.stderr).trim()),
        ));
    }
    let referenced_listing = Command::new(&nm)
        .arg("-u")
        .arg("--format=posix")
        .arg(static_path)
        .output()
        .map_err(|e| Diagnostic::new(Code::E108, format!("cannot list undefined bridge symbols: {e}")))?;
    if !referenced_listing.status.success() {
        return Err(Diagnostic::new(
            Code::E108,
            format!("cannot list undefined bridge symbols: {}", String::from_utf8_lossy(&referenced_listing.stderr).trim()),
        ));
    }
    let referenced: std::collections::BTreeSet<String> = String::from_utf8_lossy(&referenced_listing.stdout)
        .lines()
        .filter_map(|line| line.split_whitespace().next().map(str::to_string))
        .collect();
    let mut keep: Vec<String> = Vec::new();
    for line in String::from_utf8_lossy(&listing.stdout).lines() {
        if line.trim_end().ends_with(':') {
            continue;
        }
        let mut fields = line.split_whitespace();
        let Some(name) = fields.next() else {
            continue;
        };
        if !keep_symbol(name, keep_symbols, &referenced) {
            continue;
        }
        if fields.next().is_some_and(|kind| kind.len() == 1 && kind.chars().all(|c| c.is_ascii_uppercase()))
            && !keep.contains(&name.to_string())
        {
            keep.push(name.to_string());
        }
    }
    let keep_path = dir.join("keep-symbols.txt");
    std::fs::write(&keep_path, keep.join("\n") + "\n")
        .map_err(|e| Diagnostic::new(Code::E108, format!("cannot write bridge symbol list: {e}")))?;
    let filtered = dir.join("librnx_rust_bridge_internal.a");
    let output = Command::new(&objcopy)
        .arg(format!("--keep-global-symbols={}", keep_path.display()))
        .arg(static_path)
        .arg(&filtered)
        .output()
        .map_err(|e| Diagnostic::new(Code::E108, format!("cannot internalize bridge symbols: {e}")))?;
    if !output.status.success() {
        return Err(Diagnostic::new(
            Code::E108,
            format!("cannot internalize bridge symbols: {}", String::from_utf8_lossy(&output.stderr).trim()),
        ));
    }
    Ok(filtered)
}

#[cfg(test)]
mod tests {
    use super::{TargetLock, keep_symbol};
    use std::collections::BTreeSet;

    #[test]
    fn internalization_keeps_symbols_referenced_by_other_objects() {
        let keep = vec!["rnx_probe_add_numbers".to_string()];
        let referenced: BTreeSet<String> = ["vello_common_helper".to_string()].into_iter().collect();
        assert!(keep_symbol("rnx_probe_add_numbers", &keep, &referenced));
        assert!(keep_symbol("vello_common_helper", &keep, &referenced));
        assert!(!keep_symbol("unused_rust_private", &keep, &referenced));
        assert!(!keep_symbol("__rust_alloc", &keep, &referenced));
    }

    #[test]
    fn target_lock_excludes_nonblocking_holders() {
        let dir = crate::scratch::dir("bridge-lock");
        let held = TargetLock::acquire(&dir).unwrap();
        assert!(TargetLock::try_acquire(&dir).is_none());
        drop(held);
        assert!(TargetLock::try_acquire(&dir).is_some());
    }
}
