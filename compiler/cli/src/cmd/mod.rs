pub(super) fn activate_target(
    root: &std::path::Path,
    requested: Option<&str>,
) -> Result<(sysroot::target::Target, Vec<String>), diagnostics::Diagnostic> {
    let loaded = match requested {
        Some(triple) => frontend::project::load_manifest_for_triple(root, Some(triple))
            .or_else(|_| frontend::project::load_manifest(root)),
        None => frontend::project::load_manifest(root),
    };
    let project_targets = match loaded {
        Ok(Some(manifest)) => manifest
            .project
            .map(|cfg| cfg.targets.clone())
            .unwrap_or_default(),
        Ok(None) => Vec::new(),
        Err(e) => return Err(e),
    };
    let target = sysroot::target::select_target(requested, &project_targets)
        .map_err(|e| diagnostics::Diagnostic::new(diagnostics::Code::E108, e.to_string()))?;
    sysroot::target::set_active_target(target.clone());
    frontend::project::set_evaluation_target_for_triple(&target.triple);
    Ok((target, project_targets))
}

pub(super) struct ResolvedPack {
    pub path: std::path::PathBuf,
    pub digest: Option<String>,
    pub pack: Option<sysroot::pack::Pack>,
}

pub(super) enum RuntimeBytes {
    Embedded,
    Packed(Vec<u8>),
}

pub(super) struct ResolvedRuntime {
    pub bytes: RuntimeBytes,
    pub sha256: String,
    pub abi: u32,
}

impl ResolvedRuntime {
    pub fn bytes(&self) -> &[u8] {
        match &self.bytes {
            RuntimeBytes::Embedded => runtime::archive::BYTES,
            RuntimeBytes::Packed(bytes) => bytes,
        }
    }

    pub fn archive_input(&self) -> linker::LinkInput {
        match &self.bytes {
            RuntimeBytes::Embedded => linker::LinkInput::ArchiveRefKnown {
                bytes: runtime::archive::BYTES,
                sha256: runtime::archive::SHA256,
            },
            RuntimeBytes::Packed(bytes) => linker::LinkInput::ArchiveBytes(bytes.clone()),
        }
    }

    pub fn external_input(&self) -> linker::LinkInput {
        match &self.bytes {
            RuntimeBytes::Embedded => linker::LinkInput::ArchiveRef(runtime::archive::BYTES),
            RuntimeBytes::Packed(bytes) => linker::LinkInput::ArchiveBytes(bytes.clone()),
        }
    }
}

fn pack_error(path: &std::path::Path, message: String) -> diagnostics::Diagnostic {
    diagnostics::Diagnostic::new(
        diagnostics::Code::E124,
        format!("target pack `{}`: {message}", path.display()),
    )
}

pub(super) fn resolve_runtime(
    pack: Option<&ResolvedPack>,
) -> Result<ResolvedRuntime, diagnostics::Diagnostic> {
    let embedded = || ResolvedRuntime {
        bytes: RuntimeBytes::Embedded,
        sha256: runtime::archive::SHA256.to_string(),
        abi: runtime::archive::ABI,
    };
    let Some(resolved) = pack else {
        return Ok(embedded());
    };
    let Some(manifest) = resolved.pack.as_ref() else {
        return Ok(embedded());
    };
    let file = manifest
        .resolve_file(&manifest.manifest.runtime.file)
        .map_err(|e| e.diagnostic())?;
    let bytes = std::fs::read(&file)
        .map_err(|e| pack_error(&resolved.path, format!("cannot read `{}`: {e}", file.display())))?;
    let sha256 = sysroot::pack::file_sha256(&file).map_err(|e| e.diagnostic())?;
    if let Some(expected) = manifest.manifest.runtime.sha256.as_deref()
        && expected != sha256
    {
        return Err(pack_error(
            &resolved.path,
            format!(
                "runtime archive `{}` hashes to {sha256}, but the manifest records {expected}",
                manifest.manifest.runtime.file
            ),
        ));
    }
    let actual = manifest.manifest.runtime.abi;
    if actual != runtime::archive::ABI {
        return Err(pack_error(
            &resolved.path,
            format!(
                "runtime ABI mismatch for target `{}`: expected {}, pack records {actual}",
                manifest.target.triple,
                runtime::archive::ABI
            ),
        ));
    }
    Ok(ResolvedRuntime {
        bytes: RuntimeBytes::Packed(bytes),
        sha256,
        abi: actual,
    })
}

pub(super) fn macho_link_inputs(
    pack: Option<&ResolvedPack>,
    runtime: &ResolvedRuntime,
    user: Vec<linker::LinkInput>,
) -> Result<Vec<linker::macho::MachInput>, diagnostics::Diagnostic> {
    let Some(bundle) = pack.and_then(|pack| pack.pack.as_ref()) else {
        return Err(diagnostics::Diagnostic::new(
            diagnostics::Code::E124,
            "a macOS target pack is required to link a Mach-O image",
        )
        .with_hint("run `rnx sysroot add aarch64-apple-darwin` or `x86_64-apple-darwin`"));
    };
    let read = |name: &str| -> Result<Vec<u8>, diagnostics::Diagnostic> {
        let path = bundle.resolve_file(name).map_err(|e| e.diagnostic())?;
        std::fs::read(&path).map_err(|e| {
            diagnostics::Diagnostic::new(
                diagnostics::Code::E124,
                format!(
                    "target pack `{}`: cannot read `{}`: {e}",
                    bundle.root.display(),
                    path.display()
                ),
            )
        })
    };
    let mut inputs = Vec::new();
    let link = &bundle.manifest.link;
    if !link.crt.is_empty() {
        let names = link.crt.get("static").ok_or_else(|| {
            diagnostics::Diagnostic::new(
                diagnostics::Code::E124,
                format!(
                    "target pack `{}`: link map has no `crt.static` entry",
                    bundle.root.display()
                ),
            )
        })?;
        for name in names {
            inputs.push(linker::macho::MachInput::Object(read(name)?));
        }
    }
    if let Some(names) = link.crt_end.get("static") {
        for name in names {
            inputs.push(linker::macho::MachInput::Object(read(name)?));
        }
    }
    for path in user {
        inputs.push(match path {
            linker::LinkInput::ObjectBytes(bytes) => linker::macho::MachInput::Object(bytes),
            linker::LinkInput::ObjectPath(path) => linker::macho::MachInput::ObjectPath(path),
            linker::LinkInput::ArchiveBytes(bytes) => linker::macho::MachInput::Library(bytes),
            linker::LinkInput::ArchiveRef(bytes) => {
                linker::macho::MachInput::Library(bytes.to_vec())
            }
            linker::LinkInput::ArchiveRefKnown { bytes, .. } => {
                linker::macho::MachInput::Library(bytes.to_vec())
            }
            linker::LinkInput::ArchivePath(path) => {
                linker::macho::MachInput::LibraryPath(path)
            }
            linker::LinkInput::Lib(name) => {
                return Err(diagnostics::Diagnostic::new(
                    diagnostics::Code::E108,
                    format!(
                        "native library `-l{name}` is not supported for Mach-O output; declare a .tbd stub in the target pack"
                    ),
                ));
            }
        });
    }
    for file in link.libs.values().flatten() {
        if file.ends_with(".tbd") {
            let bytes = read(file)?;
            let text = String::from_utf8_lossy(&bytes).into_owned();
            inputs.push(linker::macho::MachInput::Tbd(text, file.clone()));
        } else {
            inputs.push(linker::macho::MachInput::Library(read(file)?));
        }
    }
    if let Some(file) = link.builtins.as_deref() {
        inputs.push(linker::macho::MachInput::Library(read(file)?));
    }
    inputs.push(linker::macho::MachInput::Library(runtime.bytes().to_vec()));
    Ok(inputs)
}

pub(super) fn wasm_link_inputs(
    pack: Option<&ResolvedPack>,
    runtime: &ResolvedRuntime,
    user: Vec<linker::LinkInput>,
) -> Result<Vec<linker::wasm::WasmInput>, diagnostics::Diagnostic> {
    let Some(bundle) = pack.and_then(|pack| pack.pack.as_ref()) else {
        return Err(diagnostics::Diagnostic::new(
            diagnostics::Code::E124,
            "a WASI target pack is required to link a wasm module",
        )
        .with_hint(
            "run `rnx sysroot add --local <pack-dir> wasm32-unknown-wasi` with a pack built from compiler/runtime/wasi",
        ));
    };
    let read = |name: &str| -> Result<std::path::PathBuf, diagnostics::Diagnostic> {
        bundle.resolve_file(name).map_err(|e| e.diagnostic())
    };
    let mut inputs = Vec::new();
    for input in user {
        inputs.push(match input {
            linker::LinkInput::ObjectBytes(bytes) => linker::wasm::WasmInput::Object(bytes),
            linker::LinkInput::ObjectPath(path) => linker::wasm::WasmInput::ObjectPath(path),
            linker::LinkInput::ArchiveBytes(bytes) => linker::wasm::WasmInput::Archive(bytes),
            linker::LinkInput::ArchiveRef(bytes) => {
                linker::wasm::WasmInput::Archive(bytes.to_vec())
            }
            linker::LinkInput::ArchiveRefKnown { bytes, .. } => {
                linker::wasm::WasmInput::Archive(bytes.to_vec())
            }
            linker::LinkInput::ArchivePath(path) => linker::wasm::WasmInput::ArchivePath(path),
            linker::LinkInput::Lib(name) => {
                return Err(diagnostics::Diagnostic::new(
                    diagnostics::Code::E108,
                    format!(
                        "native library `-l{name}` is not supported for wasm output; declare an archive in the target pack"
                    ),
                ));
            }
        });
    }
    let link = &bundle.manifest.link;
    for group in [&link.crt, &link.crt_end] {
        for paths in group.values() {
            for name in paths {
                inputs.push(linker::wasm::WasmInput::ArchivePath(read(name)?));
            }
        }
    }
    for name in link.libs.values().flatten() {
        inputs.push(linker::wasm::WasmInput::ArchivePath(read(name)?));
    }
    if let Some(name) = link.builtins.as_deref() {
        inputs.push(linker::wasm::WasmInput::ArchivePath(read(name)?));
    }
    inputs.push(linker::wasm::WasmInput::Archive(runtime.bytes().to_vec()));
    Ok(inputs)
}

pub(super) fn pe_link_inputs(
    pack: Option<&ResolvedPack>,
    runtime: &ResolvedRuntime,
    user: Vec<linker::LinkInput>,
) -> Result<Vec<linker::pe::PeInput>, diagnostics::Diagnostic> {
    let Some(bundle) = pack.and_then(|pack| pack.pack.as_ref()) else {
        return Err(diagnostics::Diagnostic::new(
            diagnostics::Code::E124,
            "a PE target pack is required to link a PE image",
        )
        .with_hint("run `rnx sysroot add x86_64-pc-windows-gnu` or `rnx sysroot add x86_64-unknown-uefi`"));
    };
    let read = |name: &str| -> Result<Vec<u8>, diagnostics::Diagnostic> {
        let path = bundle.resolve_file(name).map_err(|e| e.diagnostic())?;
        std::fs::read(&path).map_err(|e| {
            diagnostics::Diagnostic::new(
                diagnostics::Code::E124,
                format!(
                    "target pack `{}`: cannot read `{}`: {e}",
                    bundle.root.display(),
                    path.display()
                ),
            )
        })
    };
    let mut inputs = Vec::new();
    let link = &bundle.manifest.link;
    if !link.crt.is_empty() {
        let names = link.crt.get("static").ok_or_else(|| {
            diagnostics::Diagnostic::new(
                diagnostics::Code::E124,
                format!(
                    "target pack `{}`: link map has no `crt.static` entry",
                    bundle.root.display()
                ),
            )
        })?;
        for name in names {
            inputs.push(linker::pe::PeInput::Object(read(name)?));
        }
    }
    if let Some(names) = link.crt_end.get("static") {
        for name in names {
            inputs.push(linker::pe::PeInput::Object(read(name)?));
        }
    }
    for path in user {
        inputs.push(match path {
            linker::LinkInput::ObjectBytes(bytes) => linker::pe::PeInput::Object(bytes),
            linker::LinkInput::ObjectPath(path) => linker::pe::PeInput::ObjectPath(path),
            linker::LinkInput::ArchiveBytes(bytes) => linker::pe::PeInput::Library(bytes),
            linker::LinkInput::ArchiveRef(bytes) => {
                linker::pe::PeInput::Library(bytes.to_vec())
            }
            linker::LinkInput::ArchiveRefKnown { bytes, .. } => {
                linker::pe::PeInput::Library(bytes.to_vec())
            }
            linker::LinkInput::ArchivePath(path) => linker::pe::PeInput::LibraryPath(path),
            linker::LinkInput::Lib(name) => {
                return Err(diagnostics::Diagnostic::new(
                    diagnostics::Code::E108,
                    format!(
                        "native library `-l{name}` is not supported for PE output; declare an import library in the target pack"
                    ),
                ));
            }
        });
    }
    for file in link.libs.values().flatten() {
        inputs.push(linker::pe::PeInput::Library(read(file)?));
    }
    if let Some(file) = link.builtins.as_deref() {
        inputs.push(linker::pe::PeInput::Library(read(file)?));
    }
    inputs.push(linker::pe::PeInput::Library(runtime.bytes().to_vec()));
    Ok(inputs)
}

fn load_pack(path: &std::path::Path) -> Result<sysroot::pack::Pack, diagnostics::Diagnostic> {
    sysroot::pack::Pack::load(path).map_err(|e| e.diagnostic())
}

pub(super) fn resolve_target_pack(
    root: &std::path::Path,
    target: &sysroot::target::Target,
    host: &str,
) -> Result<Option<ResolvedPack>, diagnostics::Diagnostic> {
    if let Some(custom) = frontend::sysroot::configured_root() {
        let pack = if sysroot::pack::read_manifest(&custom).is_ok() {
            Some(sysroot::pack::Pack::load(&custom).map_err(|e| {
                diagnostics::Diagnostic::new(
                    diagnostics::Code::E124,
                    format!("target pack `{}`: {e}", custom.display()),
                )
            })?)
        } else {
            sysroot::Sysroot::custom(custom.clone())
                .validate()
                .map_err(|e| {
                    diagnostics::Diagnostic::new(
                        diagnostics::Code::E124,
                        format!("target pack `{}`: {e}", custom.display()),
                    )
                })?;
            None
        };
        let digest = pack
            .as_ref()
            .map(|pack| pack.manifest.integrity.digest.clone());
        return Ok(Some(ResolvedPack {
            path: custom,
            digest,
            pack,
        }));
    }
    let store = sysroot::store::Store::default_store();
    let host_target = target.triple == host;
    let pin = frontend::deplock::ProjectDepLock::load(root)
        .ok()
        .flatten()
        .and_then(|lock| lock.sysroots.get(&target.triple).cloned());
    let mut pinned_pack: Option<sysroot::pack::Pack> = None;
    let installed = if let Some(pin) = pin {
        let (item, pack) = store
            .verify_digest_with_pack(&target.triple, &pin)
            .map_err(|e| {
                e.with_hint(format!(
                    "run `rnx sysroot add {}`, then `rnx lock` to record the installed digest",
                    target.triple
                ))
            })?;
        pinned_pack = Some(pack);
        Some(item)
    } else if host_target {
        // D23: the embedded archive is the host fast path. An installed but
        // unpinned host pack must not silently replace it.
        None
    } else {
        store.current(&target.triple)
    };
    if let Some(installed) = installed {
        let pack = match pinned_pack {
            Some(pack) => pack,
            None => load_pack(&installed.path)?,
        };
        return Ok(Some(ResolvedPack {
            path: installed.path,
            digest: Some(installed.digest),
            pack: Some(pack),
        }));
    }
    if host_target {
        return Ok(None);
    }
    if sysroot::store::fetch_disabled() {
        return Err(diagnostics::Diagnostic::new(
            diagnostics::Code::E124,
            format!("no target pack installed for `{}`", target.triple),
        )
        .with_hint(format!(
            "run `rnx sysroot add {}` (network access is disabled by --offline or CI)",
            target.triple
        )));
    }
    let bare = frontend::oci::sysroot_oci();
    let tag = frontend::oci::sysroot_tag(env!("CARGO_PKG_VERSION"), &target.triple);
    let download = frontend::oci::download_sysroot(&bare, &tag, &target.triple, None)?;
    let installed = store.install_from_dir_with_pack(&download.dir, Some(&download.digest));
    let _ = std::fs::remove_dir_all(&download.dir);
    let (installed, pack) = installed
        .map_err(|e| e.with_hint(format!("run `rnx sysroot add {}`", target.triple)))?;
    Ok(Some(ResolvedPack {
        path: installed.path,
        digest: Some(installed.digest),
        pack: Some(pack),
    }))
}

fn cwd_path() -> std::path::PathBuf {
    std::env::current_dir().unwrap_or_else(|_| std::path::PathBuf::from("."))
}

fn project_root_for_path(path: Option<&std::path::Path>) -> std::path::PathBuf {
    let start = match path {
        Some(p) if p.is_file() => p.parent().unwrap_or(std::path::Path::new(".")).to_path_buf(),
        Some(p) => p.to_path_buf(),
        None => cwd_path(),
    };
    frontend::project::find_project_root(&start).unwrap_or(start)
}

pub(super) fn target_selection_input(
    command: &cli::args::Command,
) -> Option<(std::path::PathBuf, Option<String>)> {
    match command {
        cli::args::Command::Build { path, target, .. } => {
            Some((project_root_for_path(path.as_deref()), target.clone()))
        }
        cli::args::Command::Run { path, .. } => {
            Some((project_root_for_path(path.as_deref()), None))
        }
        cli::args::Command::Check { paths, .. } => {
            let path = paths.first().map(std::path::PathBuf::as_path);
            Some((project_root_for_path(path), None))
        }
        cli::args::Command::Lower { input, target, .. } => {
            Some((project_root_for_path(Some(input.as_path())), target.clone()))
        }
        cli::args::Command::Lock { target: Some(target), .. } => {
            Some((project_root_for_path(None), Some(target.clone())))
        }
        _ => None,
    }
}

pub(super) fn resolve_context_root(dir: &std::path::Path) -> Option<std::path::PathBuf> {
    frontend::project::find_workspace_root(dir)
        .or_else(|| frontend::project::find_project_root(dir))
        .or_else(|| {
            if dir.join(frontend::project::MANIFEST_FILE).is_file() {
                Some(dir.to_path_buf())
            } else {
                None
            }
        })
}

fn parse_opt_level(s: &str) -> u8 {
    match s {
        "0" => 0,
        "1" => 1,
        _ => {
            eprintln!("opt level must be 0 or 1");
            std::process::exit(2);
        }
    }
}

fn open_browser(path: &std::path::Path) -> std::io::Result<()> {
    #[cfg(target_os = "macos")]
    let prog = "open";
    #[cfg(not(target_os = "macos"))]
    let prog = "xdg-open";
    std::process::Command::new(prog).arg(path).spawn().map(|_| ())
}

fn backend_name(backend: &cli::TestBackend) -> &'static str {
    match backend {
        cli::TestBackend::Interpreter => "interpreter",
        cli::TestBackend::Cranelift => "cranelift",
        cli::TestBackend::Llvm => "llvm",
    }
}

pub(super) fn with_status<T>(quiet: bool, label: &str, f: impl FnOnce() -> T) -> T {
    let theme = diagnostics::theme::AuraTheme::for_stream(diagnostics::theme::Stream::Stderr);
    let live = std::sync::Arc::new(std::sync::Mutex::new(cli::term::Live::new(quiet)));
    let ticker = (!quiet && cli::term::live_supported()).then(|| {
        let live = live.clone();
        let label = label.to_string();
        cli::term::Ticker::start(move |frame| {
            if let Ok(mut ui) = live.lock() {
                if ui.due() {
                    ui.set(vec![cli::term::row(
                    &theme,
                    cli::term::Mark::Running(frame),
                    &label,
                    "",
                    cli::term::width(),
                )]);
                    }
            }
        })
    });
    let out = f();
    drop(ticker);
    if let Ok(mut ui) = live.lock() {
        ui.finish();
    }
    out
}

fn bus_name(stage: &str) -> &str {
    match stage {
        "lex_parse" => "parse",
        "typecheck" => "typecheck",
        "syntax_expand" => "expand",
        "comptime_expand" => "comptime",
        "lower" => "lower",
        "opt_pipeline" => "opt",
        "verify" => "verify",
        "codegen" => "codegen",
        other => other,
    }
}

fn bus_detail(stage: &str) -> &str {
    match stage {
        "lex_parse" => "lex & parse sources",
        "typecheck" => "soundness & borrow analysis",
        "syntax_expand" => "syntax macro expansion",
        "comptime_expand" => "compile-time evaluation",
        "lower" => "LIR lowering",
        "opt_pipeline" => "optimization pipeline",
        "verify" => "IR verification",
        "codegen" => "native object emission",
        _ => "",
    }
}

mod add;
mod audit;
mod bridge;
mod bench;
mod bindgen;
mod build;
mod cache;
mod check;
mod completions;
mod cpufeatures;
#[cfg(feature = "dev")]
mod dev;
mod doc;
mod doctor;
mod explain;
pub(super) mod fetch;
pub(super) mod download;

mod fmt;
mod init;
#[allow(dead_code)]
pub(super) mod mesh_disc;
mod node;
mod outdated;
mod lint;
mod lock;
mod lower;
mod lsp;
pub(super) mod mesh_coord;
#[cfg(feature = "mcp")]
mod mcp;
mod pack;
mod permissions;
#[cfg(feature = "publish")]
mod publish;
#[cfg(feature = "publish")]
mod publish_bridge;
#[cfg(feature = "repl")]
mod repl;
mod run;
mod setup;
mod sysroots;
mod target;
mod task;
mod test;
mod timings;
mod trampoline;
mod unpack;
mod watch;
#[cfg(feature = "publish")]
mod unpublish;
mod update;
mod vendor;
mod x;

use self::add::run_add;
use self::audit::run_audit;
use self::bridge::run_bridge;
use self::bench::run_bench;
use self::bindgen::run_bindgen;
use self::build::run_build;
use self::cache::{run_cache, run_clean};
use self::check::run_check;
use self::completions::run_completions;
use self::cpufeatures::run_cpu_features;
#[cfg(feature = "dev")]
use self::dev::run_dev;
use self::doc::run_doc;
use self::doctor::run_doctor;
use self::explain::run_explain;
use self::fetch::run_fetch;
use self::download::run_download;
use self::fmt::run_fmt;
use self::init::run_init;
use self::lint::run_lint;
use self::lock::run_lock;
use self::lower::run_lower;
use self::lsp::run_lsp;
#[cfg(feature = "mcp")]
use self::mcp::run_mcp;
use self::pack::run_pack;
use self::permissions::run_permissions;
#[cfg(feature = "publish")]
use self::publish::run_publish;
#[cfg(feature = "publish")]
use self::publish_bridge::run_publish_bridge;
#[cfg(feature = "repl")]
use self::repl::run_repl;
use self::node::run_node;
use self::run::run_run;
use self::setup::run_setup;
use self::sysroots::run_sysroot;
use self::target::run_target;
use self::task::run_task;
use self::outdated::run_outdated;
use self::test::run_test;
use self::timings::run_timings;
use self::unpack::run_unpack;
use self::watch::run_watch;
#[cfg(feature = "publish")]
use self::unpublish::run_unpublish;
use self::update::run_update;
use self::vendor::run_vendor;
use self::x::run_x;

#[cfg(any(
    not(feature = "repl"),
    not(feature = "dev"),
    not(feature = "mcp"),
    not(feature = "publish")
))]
fn unavailable(command: &str, feature: &str) -> ! {
    eprintln!("error[E108]: `rnx {command}` is not compiled into this build");
    eprintln!("hint: rebuild rnx with the `{feature}` feature to enable it");
    std::process::exit(1);
}

pub(super) fn dispatch(
    command: cli::args::Command,
    verbose: bool,
    quiet: bool,
    no_color: bool,
    prefer: frontend::native::NativePrefer,
) {
    match command {
            cli::args::Command::Repl => {
                #[cfg(feature = "repl")]
                run_repl();
                #[cfg(not(feature = "repl"))]
                unavailable("repl", "repl");
            }
            cli::args::Command::Dev { path, entry, no_rerun, mcp, screenshot } => {
                #[cfg(feature = "dev")]
                run_dev(path, entry, no_rerun, mcp, screenshot, prefer);
                #[cfg(not(feature = "dev"))]
                {
                    let _ = (path, entry, no_rerun, mcp, screenshot);
                    unavailable("dev", "dev");
                }
            }
            cli::args::Command::Check {
                paths,
                package,
                json,
                expand_macros,
            } => {
                run_check(paths, package, json, expand_macros, verbose, quiet);
            }
            cli::args::Command::Lower {
                input,
                out,
                target,
                opt_level,
                entry,
            } => {
                run_lower(input, out, target, opt_level, entry, verbose, quiet);
            }
            cli::args::Command::Run {
                path,
                entry,
                package,
                context,
                locked,
                opt_level,
                backend,
                time_passes,
                trace,
                perf_map,
                cpu_versions,
                jobs,
                memory_cap,
                expand_macros,
                args: rest,
            } => {
                run_run(path, entry, package, context, locked, opt_level, backend, time_passes, trace, perf_map, jobs, memory_cap, expand_macros, verbose, rest, prefer, cpu_versions);
            }
            cli::args::Command::Explain { code } => {
                run_explain(code);
            }
            cli::args::Command::CpuFeatures => {
                run_cpu_features();
            }
            cli::args::Command::Build {
                path,
                entry,
                release,
                lib,
                lib_prefix,
                emit_obj,
                trampoline_archive,
                target: target_triple,
                locked,
                opt_level,
                time_passes,
                trace,
                debug,
                jobs,
                memory_cap,
                package,
                context,
                deny_perf_lints,
                show_perf_notes,
                fix,
                fix_force,
                fix_keep_backup,
                expand_macros,
                bench_harness,
                mesh,
                mesh_peers,
                cpu_versions,
            } => {
                if release && debug {
                    eprintln!("error: `--debug` and `--release` select opposite builds; `--release` is the default, so drop it");
                    std::process::exit(2);
                }
                run_build(path, entry, !debug, lib, lib_prefix, emit_obj, target_triple, locked, opt_level, time_passes, trace, debug, jobs, memory_cap, package, context, deny_perf_lints, show_perf_notes, fix, fix_force, fix_keep_backup, expand_macros, bench_harness, verbose, quiet, prefer, cpu_versions, mesh, mesh_peers, trampoline_archive);
            }
            cli::args::Command::Init { name } => {
                run_init(name);
            }
            cli::args::Command::Lsp => {
                run_lsp();
            }
            cli::args::Command::Lint {
                paths,
                package,
                sarif,
                json,
                deny_warnings,
                fix,
            } => {
                run_lint(paths, package, sarif, json, deny_warnings, fix);
            }
            cli::args::Command::Fmt { paths, check, diff } => {
                run_fmt(paths, check, diff);
            }
            cli::args::Command::Lock { package, target, pin_bridge } => {
                run_lock(package, target, pin_bridge, prefer, quiet);
            }
            cli::args::Command::Update { packages, major, package } => {
                run_update(packages, major, package, prefer, quiet);
            }
            cli::args::Command::Fetch { package } => {
                run_fetch(package, quiet);
            }
            cli::args::Command::Install { package } => {
                run_lock(package.clone(), None, None, prefer, quiet);
                run_fetch(package, quiet);
            }
            cli::args::Command::X { package, bin, yes, args } => {
                run_x(package, bin, yes, args);
            }
            cli::args::Command::Download { packages, local, registry } => {
                run_download(packages, local, registry, quiet);
            }
            cli::args::Command::Doctor { repair_std, registry } => {
                run_doctor(repair_std, registry, quiet);
            }
            cli::args::Command::Doc {
                package,
                open,
                no_deps,
                all,
                json,
                serve,
                out_dir,
                stdlib,
            } => {
                run_doc(package, open, no_deps, all, json, serve, out_dir, stdlib, quiet);
            }
            cli::args::Command::Pack {
                package,
                out_dir,
                gzip,
            } => {
                run_pack(package, out_dir, gzip);
            }
            cli::args::Command::Publish { registry, token, artifact, action } => {
                #[cfg(feature = "publish")]
                {
                    match action {
                        Some(cli::args::PublishAction::Bridge {
                            target,
                            stage_only,
                            verify_only,
                            pin,
                            repo,
                            push_url,
                            token: bridge_token,
                            username,
                            allow_partial,
                            dry_run,
                        }) => run_publish_bridge(
                            target,
                            stage_only,
                            verify_only,
                            pin,
                            repo,
                            push_url,
                            bridge_token,
                            token,
                            username,
                            allow_partial,
                            dry_run,
                        ),
                        None => run_publish(registry, token, artifact),
                    }
                }
                #[cfg(not(feature = "publish"))]
                {
                    let _ = (registry, token, artifact, action);
                    unavailable("publish", "publish");
                }
            }
            cli::args::Command::Unpublish { target, registry, token } => {
                #[cfg(feature = "publish")]
                run_unpublish(target, registry, token);
                #[cfg(not(feature = "publish"))]
                {
                    let _ = (target, registry, token);
                    unavailable("unpublish", "publish");
                }
            }
            cli::args::Command::Unpack { archive, out_dir } => {
                run_unpack(archive, out_dir);
            }
            cli::args::Command::Vendor { packages, dir } => {
                run_vendor(packages, dir);
            }
            cli::args::Command::Audit {
                path,
                json,
                export_manifest,
                licenses,
                deny_license,
                registry,
                sbom,
                sbom_out,
            } => {
                run_audit(path, json, export_manifest, licenses, deny_license, registry, sbom, sbom_out);
            }
            cli::args::Command::Watch { execute, watch_paths, debounce_ms, clear, once } => {
                run_watch(execute, watch_paths, debounce_ms, clear, once);
            }
            cli::args::Command::Timings { path, json, package, trace_out } => {
                run_timings(path, json, package, trace_out);
            }
            cli::args::Command::Outdated { package, json } => {
                run_outdated(package, json, prefer);
            }
            cli::args::Command::Add { package, path, accept_caps, accept_all_caps } => {
                run_add(package, path, accept_caps, accept_all_caps);
            }
            cli::args::Command::Bench {
                package,
                filter,
                jobs,
                memory_cap,
                write_result,
                compare,
                compare_tolerance_pct,
            } => {
                run_bench(
                    package,
                    filter,
                    jobs,
                    memory_cap,
                    verbose,
                    quiet,
                    write_result,
                    compare,
                    compare_tolerance_pct,
                );
            }
            cli::args::Command::Test {
                filter,
                package,
                project,
                list,
                json,
                skip,
                workspace,
                reporter,
                output_file,
                timeout,
                retries,
                rerun_failed,
                bail,
                max_failures,
                shuffle,
                shuffle_files,
                shuffle_tests,
                seed,
                update_snapshots,
                bench,
                watch,
                related,
                changed_since,
                coverage,
                coverage_threshold,
                coverage_threshold_per_file,
                opt_level,
                backend,
                exact,
                nocapture,
                jobs,
                memory_cap,
                cpu_versions,
            } => {
                run_test(filter, package, project, skip, list, json, opt_level, backend, exact, nocapture, jobs, memory_cap, verbose, quiet, no_color, cpu_versions, workspace, reporter, output_file, timeout, retries, rerun_failed, bail, max_failures, shuffle, shuffle_files, shuffle_tests, seed, update_snapshots, bench, watch, related, changed_since, coverage, coverage_threshold, coverage_threshold_per_file);
            }
            cli::args::Command::Task { name, package, all, explain, allow, force, watch } => {
                run_task(name, package, all, explain, allow, force, watch, prefer);
            }
            cli::args::Command::Setup { editor } => {
                run_setup(editor);
            }
            cli::args::Command::Bridge { action } => {
                run_bridge(action);
            }
            cli::args::Command::Permissions { path, json } => {
                run_permissions(path, json);
            }
            cli::args::Command::Completions { shell } => {
                run_completions(shell);
            }
            cli::args::Command::Mcp => {
                #[cfg(feature = "mcp")]
                run_mcp();
                #[cfg(not(feature = "mcp"))]
                unavailable("mcp", "mcp");
            }
            cli::args::Command::Node {
                probe,
                timeout_ms,
                json,
                listen,
                discovery_addr,
                storage,
                storage_dir,
                ram_limit_mb,
                idle_ttl,
                slots,
                name,
                token,
                insecure,
            } => {
                run_node(node::NodeOptions {
                    probe,
                    timeout_ms: timeout_ms.unwrap_or(1500),
                    json,
                    listen: listen.unwrap_or_else(|| "0.0.0.0:0".to_string()),
                    discovery_addr,
                    storage,
                    storage_dir,
                    ram_limit_mb,
                    idle_ttl_secs: idle_ttl.unwrap_or(600),
                    slots,
                    name,
                    token,
                    insecure,
                });
            }
            cli::args::Command::Bindgen {
                header,
                native_lib,
                pkg_name,
                out,
                target,
                prefix,
                skip,
                include,
                case,
                rename,
                upstream_name,
                check,
            } => {
                run_bindgen(header, native_lib, pkg_name, out, target, prefix, skip, include, case, rename, upstream_name, check);
            }
            cli::args::Command::Target { action } => {
                run_target(action);
            }
            cli::args::Command::Sysroot { action } => {
                run_sysroot(action);
            }
            cli::args::Command::Cache { action } => {
                run_cache(action);
            }
            cli::args::Command::Clean { package } => {
                run_clean(package);
            }
    }
}
