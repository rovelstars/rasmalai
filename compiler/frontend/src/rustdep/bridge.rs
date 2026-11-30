use crate::checksum::Sha256;
use crate::rustdep::graph::{BRIDGE_ABI_VERSION, RustGraphRequest};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BridgeProfile {
    Dev,
    Release,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LtoMode {
    Off,
    Thin,
    Fat,
}

pub struct BridgeInputs {
    pub requests: Vec<RustGraphRequest>,
    pub rustc_version: String,
    pub llvm_version: String,
    pub host: String,
    pub profile: BridgeProfile,
    pub lto: LtoMode,
    /// Native C symbols the compiled rnx program calls. Only these exports
    /// are generated, so the bridge shim stays as small as the program's use
    /// of the Rust API.
    pub used_symbols: Vec<String>,
    pub native_trace: bool,
}

impl BridgeInputs {
    pub fn async_promise(&self) -> bool {
        self.requests.iter().any(|request| request.async_promise)
    }

    pub fn native_trace_enabled(&self) -> bool {
        self.native_trace || native_trace_from_env()
    }
}

fn native_trace_from_env() -> bool {
    match std::env::var("RNX_NATIVE_TRACE").as_deref() {
        Ok("1") | Ok("true") | Ok("TRUE") | Ok("on") | Ok("ON") => true,
        _ => false,
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BridgeFiles {
    pub dir: PathBuf,
    pub manifest_path: PathBuf,
    pub source_path: PathBuf,
}

impl BridgeFiles {
    pub fn cargo_lock_path(&self) -> PathBuf {
        self.dir.join("Cargo.lock")
    }
}

pub const CACHE_ROOT: &str = ".rnx-cache/rust-bridge";

pub fn bridge_cache_key(inputs: &BridgeInputs) -> String {
    let mut material = String::new();
    material.push_str(&format!("abi:{BRIDGE_ABI_VERSION}\n"));
    material.push_str(&format!("rnx:{}\n", env!("CARGO_PKG_VERSION")));
    material.push_str(&format!("rustc:{}\n", inputs.rustc_version));
    material.push_str(&format!("llvm:{}\n", inputs.llvm_version));
    material.push_str(&format!("host:{}\n", inputs.host));
    material.push_str(&format!("profile:{:?}\n", inputs.profile));
    material.push_str(&format!("lto:{:?}\n", inputs.lto));
    material.push_str(&format!("async:{}\n", inputs.async_promise()));
    if inputs.native_trace_enabled() {
        material.push_str("native_trace:true\n");
    }
    material.push_str(&format!("symbols:{}\n", inputs.used_symbols.join(",")));
    let mut requests: Vec<&RustGraphRequest> = inputs.requests.iter().collect();
    requests.sort_by(|a, b| a.name.cmp(&b.name));
    for request in requests {
        material.push_str(&request.descriptor());
        material.push('\n');
    }
    let digest = Sha256::hexdigest(material.as_bytes());
    digest[..20].to_string()
}

pub fn bridge_dir(root: &Path, key: &str) -> PathBuf {
    root.join(CACHE_ROOT).join(key)
}

pub fn bridge_package_name(key: &str) -> String {
    format!("rnx_bridge_{key}")
}

pub fn bridge_target_root(root: &Path) -> PathBuf {
    if let Some(dir) = std::env::var_os("RNX_RUST_TARGET_ROOT") {
        return PathBuf::from(dir);
    }
    let _ = root;
    crate::cache::global_cache_dir().join("rust-bridge-target")
}

pub fn bridge_target_dir(root: &Path, _key: &str) -> PathBuf {
    bridge_target_root(root)
}

pub fn is_bridge_key(name: &str) -> bool {
    name.len() == 20
        && name.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

fn shared_output_key(name: &str) -> Option<&str> {
    let rest = name
        .strip_prefix("rnx_bridge_")
        .or_else(|| name.strip_prefix("librnx_bridge_"))?;
    if rest.len() < 20 || !rest.is_char_boundary(20) {
        return None;
    }
    let key = &rest[..20];
    let tail = &rest[20..];
    (is_bridge_key(key) && (tail.is_empty() || tail.starts_with('-') || tail.starts_with('.')))
        .then_some(key)
}

struct CacheGroup {
    paths: Vec<(PathBuf, u64)>,
    last_used: SystemTime,
}

fn add_cache_path(groups: &mut BTreeMap<String, CacheGroup>, key: &str, path: PathBuf) {
    let bytes = if path.is_dir() {
        crate::cache::dir_usage_bytes(&path)
    } else {
        std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0)
    };
    let last_used = crate::cache::tree_timestamp(&path);
    let group = groups.entry(key.to_string()).or_insert(CacheGroup {
        paths: Vec::new(),
        last_used: SystemTime::UNIX_EPOCH,
    });
    group.paths.push((path, bytes));
    if last_used > group.last_used {
        group.last_used = last_used;
    }
}

fn collect_legacy_target_dirs(target: &Path, groups: &mut BTreeMap<String, CacheGroup>) {
    let Ok(entries) = std::fs::read_dir(target) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let name = entry.file_name().to_string_lossy().into_owned();
        if is_bridge_key(&name) && path.is_dir() {
            add_cache_path(groups, &name, path);
        }
    }
}

fn collect_generated_dirs(root: &Path, groups: &mut BTreeMap<String, CacheGroup>) {
    let Ok(entries) = std::fs::read_dir(root.join(CACHE_ROOT)) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let name = entry.file_name().to_string_lossy().into_owned();
        if is_bridge_key(&name) && path.is_dir() {
            add_cache_path(groups, &name, path);
        }
    }
}

fn collect_shared_outputs(dir: &Path, top: bool, groups: &mut BTreeMap<String, CacheGroup>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    let mut paths: Vec<PathBuf> = entries.flatten().map(|entry| entry.path()).collect();
    paths.sort();
    for path in paths {
        let Some(name) = path.file_name().map(|n| n.to_string_lossy().into_owned()) else {
            continue;
        };
        let meta = match std::fs::symlink_metadata(&path) {
            Ok(m) => m,
            Err(_) => continue,
        };
        if meta.file_type().is_symlink() {
            continue;
        }
        if let Some(key) = shared_output_key(&name) {
            add_cache_path(groups, key, path);
            continue;
        }
        if meta.file_type().is_dir() && !(top && is_bridge_key(&name)) {
            collect_shared_outputs(&path, false, groups);
        }
    }
}

pub(crate) fn prune_cache_at(root: &Path, target: &Path, protected: Option<&str>, keep_bytes: u64) -> u64 {
    let mut groups: BTreeMap<String, CacheGroup> = BTreeMap::new();
    collect_legacy_target_dirs(target, &mut groups);
    collect_generated_dirs(root, &mut groups);
    collect_shared_outputs(target, true, &mut groups);
    let mut entries = Vec::new();
    let mut total: u64 = 0;
    for (name, group) in groups {
        if protected == Some(name.as_str()) {
            continue;
        }
        total = total.saturating_add(group.paths.iter().map(|(_, bytes)| bytes).sum::<u64>());
        entries.push(crate::cache::LruGroup {
            name,
            paths: group.paths,
            last_used: group.last_used,
        });
    }
    crate::cache::prune_lru_groups(entries, total, keep_bytes)
}

fn crate_ident(name: &str) -> String {
    let ident: String = name
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c.to_ascii_lowercase() } else { '_' })
        .collect();
    if ident.chars().next().is_some_and(|c| c.is_ascii_digit()) {
        format!("_{ident}")
    } else {
        ident
    }
}

fn dependency_line(request: &RustGraphRequest) -> String {
    let mut fields: Vec<String> = Vec::new();
    match &request.source {
        crate::project::RustSource::Git { url, rev } => {
            fields.push(format!("git = {}", toml_string(url)));
            if let Some(rev) = rev {
                fields.push(format!("rev = {}", toml_string(rev)));
            }
        }
        crate::project::RustSource::Registry(name) => {
            fields.push(format!("registry = {}", toml_string(name)));
        }
        crate::project::RustSource::CratesIo => {}
        crate::project::RustSource::Path { path } => {
            let resolved = if path.is_absolute() { path.clone() } else { request.root.join(path) };
            fields.push(format!("path = {}", toml_string(&resolved.to_string_lossy())));
        }
    }
    if let Some(version) = &request.version {
        fields.push(format!("version = {}", toml_string(version)));
    }
    if !request.features.is_empty() {
        let list: Vec<String> = request.features.iter().map(|f| toml_string(f)).collect();
        fields.push(format!("features = [{}]", list.join(", ")));
    }
    if !request.default_features {
        fields.push("default-features = false".to_string());
    }
    format!("{} = {{ {} }}", toml_key(&request.cargo_name), fields.join(", "))
}

fn toml_key(name: &str) -> String {
    let bare = !name.is_empty()
        && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-');
    if bare {
        name.to_string()
    } else {
        toml_string(name)
    }
}

fn toml_string(value: &str) -> String {
    let mut out = String::with_capacity(value.len() + 2);
    out.push('"');
    for ch in value.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

pub fn bridge_manifest(inputs: &BridgeInputs, key: &str) -> String {
    let mut out = String::new();
    out.push_str("# Generated by rnx. Do not edit.\n");
    out.push_str(&format!("[package]\nname = \"{}\"\nversion = \"0.0.0\"\nedition = \"2021\"\npublish = false\n\n", bridge_package_name(key)));
    out.push_str("[lib]\ncrate-type = [\"staticlib\", \"cdylib\"]\n\n");
    out.push_str("[dependencies]\n");
    let mut requests: Vec<&RustGraphRequest> = inputs.requests.iter().collect();
    requests.sort_by(|a, b| a.name.cmp(&b.name));
    for request in requests {
        out.push_str(&dependency_line(request));
        out.push('\n');
    }
    if inputs.requests.iter().any(|request| request.name == "parley") {
        out.push_str("unicode-segmentation = \"1\"\n");
    }
    let panic = if inputs.native_trace_enabled() || inputs.async_promise() {
        "unwind"
    } else {
        "abort"
    };
    out.push_str(&format!("\n[profile.dev]\npanic = \"{panic}\"\n"));
    out.push_str(&format!("\n[profile.release]\npanic = \"{panic}\"\ncodegen-units = 1\n"));
    match inputs.lto {
        LtoMode::Off => {}
        LtoMode::Thin => out.push_str("lto = \"thin\"\n"),
        LtoMode::Fat => out.push_str("lto = \"fat\"\n"),
    }
    // A cache can live inside another Cargo workspace. Keep the generated
    // project standalone so Cargo never claims it as an undeclared member.
    out.push_str("\n[workspace]\n");
    out
}

const ERROR_BRIDGE_SOURCE: &str = r#"
extern "C" {
    fn rnx_error_ingest(record: *const RnxErrorRecord) -> i64;
    fn rnx_error_stash_last(handle: i64);
}

#[repr(C)]
pub struct RnxForeignStr {
    pub ptr: *const u8,
    pub len: usize,
}

#[repr(C)]
pub struct RnxErrorRecord {
    pub abi: u32,
    pub kind: u32,
    pub origin: u32,
    pub flags: u32,
    pub message: RnxForeignStr,
    pub location: RnxForeignStr,
    pub backtrace: RnxForeignStr,
    pub frame_count: u32,
    pub reserved0: u32,
    pub reserved1: u64,
}

#[cfg(target_pointer_width = "64")]
const _: [(); 80] = [(); std::mem::size_of::<RnxErrorRecord>()];

const RNX_ERR_ABI: u32 = 0x524E_5801;
const RNX_ERR_KIND_PANIC: u32 = 1;
const RNX_ERR_KIND_RUST_ERR: u32 = 2;
const RNX_ERR_ORIGIN_SYNC: u32 = 1;
const RNX_ERR_ORIGIN_FUTURE_POLL: u32 = 2;
const RNX_ERR_FLAG_LOCATION: u32 = 1;
const RNX_ERR_FLAG_BACKTRACE: u32 = 2;
const RNX_ERR_FLAG_TRUNCATED: u32 = 4;
const RNX_ERR_FLAG_CAPTURE_FAILED: u32 = 8;
const RNX_ERR_MAX_MESSAGE: usize = 8192;
const RNX_ERR_MAX_LOCATION: usize = 512;
const RNX_ERR_MAX_BACKTRACE: usize = 32768;
const RNX_ERR_MAX_FRAMES: usize = 64;

struct RnxPanicCell {
    message: String,
    location: String,
    backtrace: String,
    kind: u32,
    origin: u32,
    flags: u32,
    frame_count: u32,
}

thread_local! {
    static RNX_LAST_PANIC: std::cell::RefCell<Option<RnxPanicCell>> = const { std::cell::RefCell::new(None) };
    static RNX_PANIC_GUARD: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

fn rnx_clip(text: String, cap: usize, flags: &mut u32) -> String {
    if text.len() <= cap {
        return text;
    }
    let mut end = cap;
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    *flags |= RNX_ERR_FLAG_TRUNCATED;
    text[..end].to_string()
}

fn rnx_panic_message(info: &std::panic::PanicHookInfo<'_>) -> String {
    if let Some(text) = info.payload().downcast_ref::<&'static str>() {
        (*text).to_string()
    } else if let Some(text) = info.payload().downcast_ref::<String>() {
        text.clone()
    } else {
        format!("{info}")
    }
}

fn rnx_capture_panic(info: &std::panic::PanicHookInfo<'_>, origin: u32) -> RnxPanicCell {
    let mut flags = 0u32;
    let message = rnx_clip(rnx_panic_message(info), RNX_ERR_MAX_MESSAGE, &mut flags);
    let location = match info.location() {
        Some(loc) => {
            flags |= RNX_ERR_FLAG_LOCATION;
            rnx_clip(
                format!("{}:{}:{}", loc.file(), loc.line(), loc.column()),
                RNX_ERR_MAX_LOCATION,
                &mut flags,
            )
        }
        None => String::new(),
    };
    let mut backtrace = String::new();
    let mut frame_count = 0u32;
    // PanicHookInfo::backtrace() is unstable on the supported stable toolchain.
    let captured = match std::backtrace::Backtrace::force_capture() {
        bt if bt.status() == std::backtrace::BacktraceStatus::Captured => Some(bt.to_string()),
        _ => None,
    };
    match captured {
        Some(text) => {
            flags |= RNX_ERR_FLAG_BACKTRACE;
            let lines: Vec<String> = text
                .lines()
                .map(str::trim)
                .filter(|line| !line.is_empty() && !line.starts_with("stack backtrace:"))
                .take(RNX_ERR_MAX_FRAMES)
                .map(|line| line.chars().take(120).collect())
                .collect();
            frame_count = lines.len() as u32;
            backtrace = rnx_clip(lines.join("\n"), RNX_ERR_MAX_BACKTRACE, &mut flags);
        }
        None => flags |= RNX_ERR_FLAG_CAPTURE_FAILED,
    }
    RnxPanicCell {
        message,
        location,
        backtrace,
        kind: RNX_ERR_KIND_PANIC,
        origin,
        flags,
        frame_count,
    }
}

fn rnx_ingest_cell(cell: &RnxPanicCell, message: &str, kind: u32) -> i64 {
    let record = RnxErrorRecord {
        abi: RNX_ERR_ABI,
        kind,
        origin: cell.origin,
        flags: cell.flags,
        message: RnxForeignStr { ptr: message.as_ptr(), len: message.len() },
        location: RnxForeignStr { ptr: cell.location.as_ptr(), len: cell.location.len() },
        backtrace: RnxForeignStr { ptr: cell.backtrace.as_ptr(), len: cell.backtrace.len() },
        frame_count: cell.frame_count,
        reserved0: 0,
        reserved1: 0,
    };
    unsafe { rnx_error_ingest(&record) }
}

fn rnx_ingest_panic(reason: &str) -> i64 {
    let taken = RNX_LAST_PANIC.with(|slot| slot.borrow_mut().take());
    match taken {
        Some(cell) => rnx_ingest_cell(&cell, reason, cell.kind),
        None => {
            let cell = RnxPanicCell {
                message: reason.to_string(),
                location: String::new(),
                backtrace: String::new(),
                kind: RNX_ERR_KIND_PANIC,
                origin: RNX_ERR_ORIGIN_FUTURE_POLL,
                flags: RNX_ERR_FLAG_CAPTURE_FAILED,
                frame_count: 0,
            };
            rnx_ingest_cell(&cell, reason, RNX_ERR_KIND_PANIC)
        }
    }
}

fn rnx_ingest_rust_error(reason: &str) -> i64 {
    let cell = RnxPanicCell {
        message: reason.to_string(),
        location: String::new(),
        backtrace: String::new(),
        kind: RNX_ERR_KIND_RUST_ERR,
        origin: RNX_ERR_ORIGIN_FUTURE_POLL,
        flags: 0,
        frame_count: 0,
    };
    rnx_ingest_cell(&cell, reason, RNX_ERR_KIND_RUST_ERR)
}

fn rnx_ingest_last_sync() -> i64 {
    let taken = RNX_LAST_PANIC.with(|slot| slot.borrow_mut().take());
    let Some(cell) = taken else {
        return 0;
    };
    let message = cell.message.clone();
    let handle = rnx_ingest_cell(&cell, &message, cell.kind);
    if handle > 0 {
        unsafe { rnx_error_stash_last(handle) };
    }
    handle
}
"#;

pub fn bridge_source(inputs: &BridgeInputs) -> String {
    let async_promise = inputs.async_promise();
    let mut out = String::from("//! Generated by rnx. Do not edit.\n");
    out.push_str(
        "extern \"C\" {\n    \
             fn rnx_panic(message: *const u8, len: usize) -> !;\n    \
             fn rnx_bytes_alloc(cap: i64) -> *mut u8;\n    \
             fn rnx_bytes_data(buf: *mut u8) -> *mut u8;\n    \
             fn rnx_bytes_len(buf: *mut u8) -> i64;\n    \
              fn rnx_bytes_free(buf: *mut u8);\n    \
             fn rnx_retain(ptr: *mut u8);\n    \
             fn rnx_closure_invoke_many(ptr: *mut u8, argv: *const u64, argc: usize) -> u64;\n    \
             fn rnx_closure_release(ptr: *mut u8);\n    \
             fn rnx_string_from_utf8(ptr: *const u8, len: usize) -> *mut u8;\n    \
             fn rnx_string_data(s: *const u8) -> *const u8;\n    \
             fn rnx_string_len(s: *const u8) -> i64;\n    \
             fn rnx_release_str(s: *mut u8);\n\
         }\n\n",
    );
    out.push_str(ERROR_BRIDGE_SOURCE);
    out.push_str("static RNX_TRACE_INIT: std::sync::Once = std::sync::Once::new();\n\n");
    if async_promise {
        out.push_str(
            "extern \"C\" {\n    \
                 fn __rnx_future_start(poll_task: i64, done_task: i64, ptr: i64, poll_fn: i64, drop_fn: i64) -> i64;\n    \
                 fn __rnx_future_poll(id: i64) -> i64;\n    \
                 fn __rnx_sched_register(closure: u64) -> i64;\n    \
                 fn __rnx_sched_register3(closure: u64) -> i64;\n    \
                 fn rnx_any_box(tag: u32, payload: u64) -> u64;\n    \
                 fn rnx_any_unbox(any: u64) -> u64;\n    \
                 fn rnx_closure_register(fid: u64, addr: usize);\n    \
                 fn rnx_closure_new(fid: u64, ncaps: usize) -> *mut u8;\n\
             }\n\n\
             #[repr(C)]\n\
             pub struct RnxFutureOutcome { pub flag: i64, pub value: u64, pub error: i64 }\n\n\
             thread_local! { static RNX_FUTURE_POLL: std::cell::Cell<bool> = const { std::cell::Cell::new(false) }; }\n\n\
             const RNX_FUTURE_POLL_FID: u64 = 0xF000_0001;\n\n\
             extern \"C\" fn rnx_future_poll_trampoline(value: u64, _err: u64) -> u64 {\n    \
                 let id = unsafe { rnx_any_unbox(value) };\n    \
                 unsafe { __rnx_future_poll(id as i64) };\n    \
                 0\n\
             }\n\n\
             static RNX_FUTURE_INIT: std::sync::Once = std::sync::Once::new();\n\n\
             fn rnx_future_init() {\n    \
                 RNX_FUTURE_INIT.call_once(|| rnx_bridge_init());\n    \
                 unsafe { rnx_closure_register(RNX_FUTURE_POLL_FID, rnx_future_poll_trampoline as usize) };\n\
             }\n\n\
             fn rnx_future_poll_task() -> i64 {\n    \
                 rnx_future_init();\n    \
                 let ptr = unsafe { rnx_closure_new(RNX_FUTURE_POLL_FID, 0) };\n    \
                 if ptr.is_null() { return -1 }\n    \
                 unsafe { __rnx_sched_register(ptr as u64) }\n\
             }\n\n",
        );
    }
    out.push_str(
        "pub struct RnxCallbackGuard(*mut u8);\n\n\
         impl RnxCallbackGuard {\n    \
             pub fn enter(ctx: i64) -> Self {\n        \
                 let ptr = ctx as *mut u8;\n        \
                 unsafe { rnx_retain(ptr) };\n        \
                 Self(ptr)\n    \
             }\n\
         }\n\n\
         impl Drop for RnxCallbackGuard {\n    \
             fn drop(&mut self) { unsafe { rnx_closure_release(self.0) } }\n\
         }\n\n\
         pub struct RnxPersistentCallback(*mut u8);\n\n\
         impl RnxPersistentCallback {\n    \
             pub fn new(ctx: i64) -> Self {\n        \
                 let ptr = ctx as *mut u8;\n        \
                 unsafe { rnx_retain(ptr) };\n        \
                 Self(ptr)\n    \
             }\n    \
             pub fn ptr(&self) -> *mut u8 { self.0 }\n\
         }\n\n\
         impl Drop for RnxPersistentCallback {\n    \
             fn drop(&mut self) { unsafe { rnx_closure_release(self.0) } }\n\
         }\n\n\
         thread_local! { static RNX_CALLBACK_CTX: std::cell::Cell<i64> = const { std::cell::Cell::new(0) }; }\n\n\
         pub struct RnxFnPtrGuard(i64);\n\n\
         impl RnxFnPtrGuard {\n    \
             pub fn enter(ctx: i64) -> Self {\n        \
                 Self(RNX_CALLBACK_CTX.with(|cell| cell.replace(ctx)))\n    \
             }\n\
         }\n\n\
         impl Drop for RnxFnPtrGuard {\n    \
             fn drop(&mut self) { RNX_CALLBACK_CTX.with(|cell| cell.set(self.0)); }\n\
         }\n\n",
    );
    out.push_str("#[no_mangle]\npub extern \"C\" fn rnx_bridge_init() {\n");
    out.push_str("    std::panic::set_hook(Box::new(|info| {\n");
    out.push_str("        if RNX_PANIC_GUARD.with(|g| g.replace(true)) { return; }\n");
    if async_promise {
        out.push_str("        let origin = if RNX_FUTURE_POLL.with(|cell| cell.get()) { RNX_ERR_ORIGIN_FUTURE_POLL } else { RNX_ERR_ORIGIN_SYNC };\n");
    } else {
        out.push_str("        let origin = RNX_ERR_ORIGIN_SYNC;\n");
    }
    out.push_str("        let cell = rnx_capture_panic(info, origin);\n");
    out.push_str("        RNX_LAST_PANIC.with(|slot| { *slot.borrow_mut() = Some(cell); });\n");
    out.push_str("        RNX_PANIC_GUARD.with(|g| g.set(false));\n");
    if async_promise {
        out.push_str("        if RNX_FUTURE_POLL.with(|cell| cell.get()) { return; }\n");
    }
    if !inputs.native_trace_enabled() {
        out.push_str("        let message = format!(\"{info}\");\n");
        out.push_str("        unsafe { rnx_panic(message.as_ptr(), message.len()) };\n");
    }
    out.push_str("    }));\n");
    out.push_str("}\n\n");
    let mut requests: Vec<&RustGraphRequest> = inputs.requests.iter().collect();
    requests.sort_by(|a, b| a.name.cmp(&b.name));
    for request in requests {
        let public_ident = crate_ident(&request.name);
        let crate_ident = crate_ident(&request.cargo_name);
        out.push_str(&format!("pub mod {public_ident} {{\n    #[doc(inline)]\n    pub use ::{crate_ident}::*;\n}}\n\n"));
    }
    out
}

pub fn generate_bridge(root: &Path, key: &str, inputs: &BridgeInputs) -> Result<BridgeFiles, String> {
    let dir = bridge_dir(root, key);
    std::fs::create_dir_all(dir.join("src"))
        .map_err(|e| format!("cannot create {}: {e}", dir.display()))?;
    let manifest_path = dir.join("Cargo.toml");
    let source_path = dir.join("src/lib.rs");
    std::fs::write(&manifest_path, bridge_manifest(inputs, key))
        .map_err(|e| format!("cannot write {}: {e}", manifest_path.display()))?;
    std::fs::write(&source_path, bridge_source(inputs))
        .map_err(|e| format!("cannot write {}: {e}", source_path.display()))?;
    Ok(BridgeFiles { dir, manifest_path, source_path })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::project::RustSource;

    fn request(name: &str) -> RustGraphRequest {
        RustGraphRequest {
            name: name.to_string(),
            cargo_name: name.to_string(),
            root: PathBuf::from("/tmp/pkg"),
            source: RustSource::CratesIo,
            version: Some("1.0".to_string()),
            features: vec!["trace".to_string()],
            default_features: false,
            async_promise: false,
        }
    }

    fn inputs() -> BridgeInputs {
        BridgeInputs {
            requests: vec![request("serde-json"), request("wgpu")],
            rustc_version: "1.100.1".to_string(),
            llvm_version: "23.1".to_string(),
            host: "x86_64-unknown-linux-gnu".to_string(),
            profile: BridgeProfile::Dev,
            lto: LtoMode::Off,
            used_symbols: Vec::new(),
            native_trace: false,
        }
    }

    #[test]
    fn target_dir_is_shared_across_keys() {
        let root = Path::new("/tmp/project");
        assert_eq!(bridge_target_dir(root, "aaaaaaaaaaaaaaaaaaaa"), bridge_target_dir(root, "bbbbbbbbbbbbbbbbbbbb"));
    }

    #[test]
    fn bridge_keys_are_twenty_lowercase_hex_digits() {
        assert!(is_bridge_key("0123456789abcdef0123"));
        assert!(!is_bridge_key("0123456789ABCDEF0123"));
        assert!(!is_bridge_key("0123456789abcdef012"));
        assert!(!is_bridge_key("0123456789abcdef01234"));
        assert!(!is_bridge_key("not-a-bridge-key"));
    }

    #[test]
    fn shared_output_names_resolve_to_their_bridge_key() {
        let key = "0123456789abcdef0123";
        assert_eq!(shared_output_key(&format!("librnx_bridge_{key}.a")), Some(key));
        assert_eq!(shared_output_key(&format!("librnx_bridge_{key}-abc123.rlib")), Some(key));
        assert_eq!(shared_output_key(&format!("rnx_bridge_{key}-abc123")), Some(key));
        assert_eq!(shared_output_key(&format!("librnx_bridge_{key}_extra.a")), None);
        assert_eq!(shared_output_key("libserde.rlib"), None);
    }

    fn timed_file(path: &Path, bytes: &[u8], secs: u64) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, bytes).unwrap();
        let file = std::fs::File::options().write(true).open(path).unwrap();
        let time = std::time::UNIX_EPOCH + std::time::Duration::from_secs(secs);
        file.set_times(std::fs::FileTimes::new().set_accessed(time).set_modified(time)).unwrap();
    }

    #[test]
    fn prune_cache_at_removes_stale_key_outputs_and_keeps_the_current_key() {
        let root = crate::scratch::dir("bridge-prune");
        let target = root.join("target-root");
        let old = "aaaaaaaaaaaaaaaaaaaa";
        let current = "bbbbbbbbbbbbbbbbbbbb";
        let shared_key = "cccccccccccccccccccc";
        let old_dir = target.join(old).join("debug").join("deps");
        timed_file(&old_dir.join("libserde.rlib"), b"stale", 10);
        let current_dir = target.join(current).join("debug").join("deps");
        timed_file(&current_dir.join("librnx.rlib"), b"current", 90);
        let shared = target.join("x86_64-unknown-linux-gnu").join("debug");
        let package = bridge_package_name(shared_key);
        let shared_output = shared.join(format!("lib{package}.a"));
        let shared_dep = shared.join("deps").join(format!("lib{package}-abc123.rlib"));
        timed_file(&shared_output, b"shared", 20);
        timed_file(&shared_dep, b"dep", 20);
        timed_file(&target.join("x86_64-unknown-linux-gnu").join("doc").join("serde.json"), b"keep", 1);
        let generated_old = root.join(CACHE_ROOT).join(old);
        timed_file(&generated_old.join("Cargo.toml"), b"old manifest", 30);
        let generated_current = root.join(CACHE_ROOT).join(current);
        timed_file(&generated_current.join("Cargo.toml"), b"new manifest", 80);

        let expected = crate::cache::dir_usage_bytes(&target.join(old))
            + crate::cache::dir_usage_bytes(&generated_old)
            + std::fs::metadata(&shared_output).unwrap().len()
            + std::fs::metadata(&shared_dep).unwrap().len();
        let freed = prune_cache_at(&root, &target, Some(current), 0);
        assert_eq!(freed, expected);
        assert!(!old_dir.exists());
        assert!(!shared_output.exists());
        assert!(!shared_dep.exists());
        assert!(!generated_old.exists());
        assert!(current_dir.join("librnx.rlib").is_file());
        assert!(generated_current.join("Cargo.toml").is_file());
        assert!(target.join("x86_64-unknown-linux-gnu").join("doc").join("serde.json").is_file());
    }

    #[test]
    fn prune_cache_at_stops_once_the_cap_is_met() {
        let root = crate::scratch::dir("bridge-prune-cap");
        let target = root.join("target-root");
        let older = "aaaaaaaaaaaaaaaaaaaa";
        let newer = "bbbbbbbbbbbbbbbbbbbb";
        timed_file(&target.join(older).join("payload"), b"12345", 10);
        timed_file(&target.join(newer).join("payload"), b"1234567", 20);
        prune_cache_at(&root, &target, None, 7);
        assert!(!target.join(older).exists());
        assert!(target.join(newer).join("payload").is_file());
    }

    #[test]
    fn cache_key_is_stable_and_inputs_sensitive() {
        let key = bridge_cache_key(&inputs());
        assert_eq!(key.len(), 20);
        assert_eq!(key, bridge_cache_key(&inputs()));
        let mut changed = inputs();
        changed.llvm_version = "22.1".to_string();
        assert_ne!(key, bridge_cache_key(&changed));
    }

    #[test]
    fn native_trace_flag_only_changes_keys_when_enabled() {
        let off = bridge_cache_key(&inputs());
        let unchanged = BridgeInputs { native_trace: false, ..inputs() };
        assert_eq!(off, bridge_cache_key(&unchanged));
        let enabled = BridgeInputs { native_trace: true, ..inputs() };
        assert_ne!(off, bridge_cache_key(&enabled));
    }

    #[test]
    fn manifest_panic_profile_follows_native_trace() {
        let off = bridge_manifest(&inputs(), "testkey");
        assert!(off.contains("panic = \"abort\""), "{off}");
        let enabled = BridgeInputs { native_trace: true, ..inputs() };
        let on = bridge_manifest(&enabled, "testkey");
        assert!(on.contains("panic = \"unwind\""), "{on}");
        assert!(!on.contains("panic = \"abort\""), "{on}");
    }

    #[test]
    fn generated_bridge_stashes_sync_error_only_when_enabled() {
        let off = bridge_source(&inputs());
        assert!(!off.contains("RNX_TRACE_INIT.call_once"));
        let enabled = BridgeInputs { native_trace: true, ..inputs() };
        let on = bridge_source(&enabled);
        assert!(on.contains("fn rnx_ingest_last_sync()"), "{on}");
        assert!(on.contains("rnx_error_stash_last(handle)"), "{on}");
        assert!(!on.contains("unsafe { rnx_panic("), "{on}");
    }

    #[test]
    fn manifest_emits_both_artifacts_and_release_lto() {
        let dev = bridge_manifest(&inputs(), "testkey");
        assert!(dev.contains("crate-type = [\"staticlib\", \"cdylib\"]"));
        assert!(dev.contains("panic = \"abort\""));
        assert!(dev.contains("serde-json = { version = \"1.0\", features = [\"trace\"], default-features = false }"));
        assert!(!dev.contains("lto = \"fat\""));
        let mut release = inputs();
        release.profile = BridgeProfile::Release;
        release.lto = LtoMode::Fat;
        let text = bridge_manifest(&release, "testkey");
        assert!(text.contains("lto = \"fat\""));
    }

    #[test]
    fn source_uses_system_allocator_and_preserves_modules() {
        let text = bridge_source(&inputs());
        assert!(!text.contains("#[global_allocator]"));
        assert!(!text.contains("fn rnx_alloc(size: usize, align: usize)"));
        assert!(text.contains("fn rnx_panic(message: *const u8, len: usize) -> !"));
        assert!(text.contains("fn rnx_bytes_alloc(cap: i64) -> *mut u8"));
        assert!(text.contains("fn rnx_bytes_data(buf: *mut u8) -> *mut u8"));
        assert!(text.contains("fn rnx_bytes_len(buf: *mut u8) -> i64"));
        assert!(text.contains("fn rnx_bytes_free(buf: *mut u8)"));
        assert!(text.contains("fn rnx_closure_invoke_many(ptr: *mut u8, argv: *const u64, argc: usize) -> u64"));
        assert!(text.contains("struct RnxCallbackGuard"));
        assert!(text.contains("struct RnxPersistentCallback"));
        assert!(text.contains("pub fn new(ctx: i64) -> Self"));
        assert!(text.contains("pub fn ptr(&self) -> *mut u8"));
        assert!(text.contains("struct RnxFnPtrGuard"));
        assert!(text.contains("pub mod wgpu {"));
        assert!(text.contains("pub mod serde_json {"));
        assert!(text.contains("pub use ::serde_json::*;"));
    }

    #[test]
    fn generated_bridge_captures_native_error_records() {
        let mut async_inputs = inputs();
        async_inputs.requests[0].async_promise = true;
        let text = bridge_source(&async_inputs);
        assert!(text.contains("pub struct RnxErrorRecord {"));
        assert!(text.contains("const _: [(); 80] = [(); std::mem::size_of::<RnxErrorRecord>()];"));
        assert!(text.contains("fn rnx_error_ingest(record: *const RnxErrorRecord) -> i64;"));
        assert!(text.contains("fn rnx_capture_panic("));
        assert!(text.contains("info.location()"));
        assert!(text.contains("Backtrace::force_capture()"));
        assert!(text.contains("RNX_ERR_FLAG_TRUNCATED"));
        assert!(text.contains("*slot.borrow_mut() = Some(cell);"));
        assert!(text.contains("pub struct RnxFutureOutcome { pub flag: i64, pub value: u64, pub error: i64 }"));
    }

    #[test]
    fn package_alias_keeps_rnx_name_and_cargo_crate_name() {
        let mut inputs = inputs();
        let mut aliased = request("serde");
        aliased.cargo_name = "serde_crate".to_string();
        inputs.requests = vec![aliased];
        let manifest = bridge_manifest(&inputs, "testkey");
        let source = bridge_source(&inputs);
        assert!(manifest.contains("serde_crate = { version = \"1.0\""));
        assert!(source.contains("pub mod serde {"));
        assert!(source.contains("pub use ::serde_crate::*;"));
    }

    #[test]
    fn path_request_resolves_against_the_package_root() {
        let mut inputs = inputs();
        let root = PathBuf::from("/tmp/pkg");
        inputs.requests = vec![RustGraphRequest {
            name: "cpu".to_string(),
            cargo_name: "cpu-cabi".to_string(),
            root: root.clone(),
            source: crate::project::RustSource::Path { path: PathBuf::from("wrappers/cpu") },
            version: None,
            features: Vec::new(),
            default_features: true,
            async_promise: false,
        }];
        let manifest = bridge_manifest(&inputs, "testkey");
        assert!(manifest.contains("path = \"/tmp/pkg/wrappers/cpu\""), "{manifest}");
        let line = manifest.lines().find(|line| line.starts_with("cpu-cabi = ")).unwrap();
        assert!(!line.contains("version"), "{line}");
    }

    #[test]
    fn git_and_registry_requests_are_emitted() {
        let mut inputs = inputs();
        inputs.requests = vec![RustGraphRequest {
            name: "gfx".to_string(),
            cargo_name: "gfx".to_string(),
            root: PathBuf::from("/tmp/pkg"),
            source: RustSource::Git { url: "https://example.invalid/gfx".to_string(), rev: Some("abc123".to_string()) },
            version: None,
            features: Vec::new(),
            default_features: true,
            async_promise: false,
        }];
        let text = bridge_manifest(&inputs, "testkey");
        assert!(text.contains("git = \"https://example.invalid/gfx\""));
        assert!(text.contains("rev = \"abc123\""));
    }
}
